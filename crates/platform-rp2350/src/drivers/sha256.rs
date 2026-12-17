//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/sha256.rs
//! Module:      platform_rp2350::drivers::sha256
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: RP2350 hardware SHA-256 driver with atomic singleton
//!              ownership, sealed typestate, and `CryptoPort` implementation.
//! Notes:       Uses `critical_section` around shared `RESETS` access and
//!              bounded hardware polling loops.
//! ============================================================================

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};

use boot_contracts::CryptoError;
use defmt::{debug, trace, warn};
use embassy_rp::pac;
use system_ports::{CryptoPort, Sha256Session};

/// Global ownership flag enforcing a single active driver instance for the
/// RP2350 `SHA256` peripheral (not yet claimed by `embassy_rp::Peripherals`).
static SHA256_TAKEN: AtomicBool = AtomicBool::new(false);

/// Upper bound on hardware status polling loops to avoid silent infinite hangs.
const MAX_POLL_CYCLES: u32 = 100_000;

mod sealed {
    pub trait Sealed {}
}

/// Type-state marker indicating that the peripheral has not been enabled.
pub struct Disabled;

/// Type-state marker indicating that the peripheral is out of reset and ready.
pub struct Enabled;

impl sealed::Sealed for Disabled {}
impl sealed::Sealed for Enabled {}

/// Sealed trait restricting valid typestates for [`Sha256`].
pub trait Sha256State: sealed::Sealed {}
impl Sha256State for Disabled {}
impl Sha256State for Enabled {}

/// Non-`Copy` ownership token that releases `SHA256_TAKEN` on drop.
struct Sha256Ownership;

impl Drop for Sha256Ownership {
    fn drop(&mut self) {
        SHA256_TAKEN.store(false, Ordering::Release);
    }
}

/// Exclusive driver for the RP2350 hardware SHA-256 accelerator.
pub struct Sha256<State: Sha256State> {
    csr: pac::sha256::Sha256,
    ownership: Sha256Ownership,
    _state: PhantomData<State>,
}

/// Active streaming SHA-256 session borrowing exclusive access to [`Sha256`].
pub struct Hasher<'a> {
    sha256: &'a mut Sha256<Enabled>,
    cache: [u8; 4],
    count: u64,
    finalized: bool,
}

impl Sha256<Disabled> {
    /// Claims exclusive ownership of the RP2350 SHA-256 peripheral.
    ///
    /// Returns [`CryptoError::ResourceBusy`] if another [`Sha256`] instance
    /// is currently active.
    pub fn take() -> Result<Self, CryptoError> {
        if SHA256_TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(CryptoError::ResourceBusy);
        }

        Ok(Self {
            csr: pac::SHA256,
            ownership: Sha256Ownership,
            _state: PhantomData,
        })
    }

    /// Releases the SHA-256 peripheral from reset and configures it for use.
    pub fn enable(self) -> Result<Sha256<Enabled>, CryptoError> {
        let resets = pac::RESETS;

        // Protect read-modify-write on shared RESETS against interrupt preemption.
        critical_section::with(|_| {
            resets.reset().modify(|w| w.set_sha256(true));
            resets.reset().modify(|w| w.set_sha256(false));
        });

        let mut remaining = MAX_POLL_CYCLES;
        while !resets.reset_done().read().sha256() {
            if remaining == 0 {
                warn!("RP2350 SHA-256 reset_done timeout");
                return Err(CryptoError::HardwareFault);
            }
            remaining -= 1;
            core::hint::spin_loop();
        }

        arm_sha_core(self.csr);
        debug!("RP2350 SHA-256 accelerator enabled");

        Ok(Sha256 {
            csr: self.csr,
            ownership: self.ownership,
            _state: PhantomData,
        })
    }

    /// Releases the peripheral ownership token so it can be acquired again.
    pub fn free(self) {
        drop(self);
    }
}

impl Sha256<Enabled> {
    /// Puts the SHA-256 peripheral back into reset and transitions to [`Disabled`].
    pub fn disable(self) -> Sha256<Disabled> {
        critical_section::with(|_| {
            pac::RESETS.reset().modify(|w| w.set_sha256(true));
        });

        Sha256 {
            csr: self.csr,
            ownership: self.ownership,
            _state: PhantomData,
        }
    }

    /// Disables the peripheral and releases its singleton ownership token.
    pub fn free(self) {
        self.disable().free();
    }

    /// Starts a new streaming SHA-256 hashing session.
    pub fn start(&mut self) -> Result<Hasher<'_>, CryptoError> {
        arm_sha_core(self.csr);
        wait_until(|| self.csr.csr().read().wdata_rdy())?;
        trace!("Starting SHA-256 session");

        Ok(Hasher {
            sha256: self,
            cache: [0; 4],
            count: 0,
            finalized: false,
        })
    }

    /// Computes a one-shot SHA-256 digest over `data`.
    pub fn hash(&mut self, data: &[u8]) -> Result<[u8; 32], CryptoError> {
        let mut hasher = self.start()?;
        hasher.update(data)?;
        hasher.finalize()
    }
}

impl Hasher<'_> {
    /// Feeds a byte slice into the hardware SHA-256 engine.
    pub fn update(&mut self, input: &[u8]) -> Result<(), CryptoError> {
        for &byte in input {
            self.write_u8(byte)?;
        }
        Ok(())
    }

    /// Applies FIPS 180-4 padding, waits for completion, and returns the
    /// 32-byte digest.
    pub fn finalize(mut self) -> Result<[u8; 32], CryptoError> {
        trace!("Finalizing SHA-256 digest ({=u64} bytes)", self.count);
        let cache_idx = (self.count % 4) as usize;

        // Append mandatory 0x80 padding byte after the final message byte.
        self.cache[cache_idx] = 0x80;
        self.write_word(u32::from_be_bytes(self.cache))?;

        // Words already written to the current 16-word (512-bit) block.
        let words_in_block = ((self.count % 64) / 4) as usize + 1;
        let zeros = if words_in_block <= 14 {
            14 - words_in_block
        } else {
            (16 - words_in_block) + 14
        };

        for _ in 0..zeros {
            self.write_word(0)?;
        }

        let bit_count = self
            .count
            .checked_mul(8)
            .ok_or(CryptoError::BufferTooSmall)?;

        self.write_word((bit_count >> 32) as u32)?;
        self.write_word(bit_count as u32)?;

        let csr = &self.sha256.csr;
        if csr.csr().read().err_wdata_not_rdy() {
            warn!("RP2350 SHA-256 reported ERR_WDATA_NOT_RDY");
            return Err(CryptoError::HardwareFault);
        }

        wait_until(|| csr.csr().read().sum_vld())?;

        let words = [
            csr.sum0().read(),
            csr.sum1().read(),
            csr.sum2().read(),
            csr.sum3().read(),
            csr.sum4().read(),
            csr.sum5().read(),
            csr.sum6().read(),
            csr.sum7().read(),
        ];

        self.finalized = true;
        Ok(words_to_digest_bytes(words))
    }

    fn write_u8(&mut self, byte: u8) -> Result<(), CryptoError> {
        let idx = (self.count % 4) as usize;
        self.cache[idx] = byte;
        self.count += 1;

        if idx == 3 {
            self.write_word(u32::from_be_bytes(self.cache))?;
            self.cache = [0; 4];
        }
        Ok(())
    }

    fn write_word(&mut self, word: u32) -> Result<(), CryptoError> {
        wait_until(|| self.sha256.csr.csr().read().wdata_rdy())?;
        self.sha256.csr.wdata().write_value(word);
        Ok(())
    }
}

impl Drop for Hasher<'_> {
    fn drop(&mut self) {
        if !self.finalized {
            trace!("Resetting aborted SHA-256 session");
        }
        arm_sha_core(self.sha256.csr);
    }
}

impl Sha256Session for Hasher<'_> {
    fn update(&mut self, data: &[u8]) -> Result<(), CryptoError> {
        Hasher::update(self, data)
    }

    fn finalize(self) -> Result<[u8; 32], CryptoError> {
        Hasher::finalize(self)
    }
}

impl CryptoPort for Sha256<Enabled> {
    type Hasher<'a> = Hasher<'a>;

    fn start_sha256(&mut self) -> Result<Self::Hasher<'_>, CryptoError> {
        self.start()
    }

    fn verify_ecdsa_p256(
        &mut self,
        public_key: &[u8],
        digest: &[u8; 32],
        signature: &[u8; 64],
    ) -> Result<(), CryptoError> {
        crate::drivers::ecdsa::verify_p256_prehash(public_key, digest, signature)
    }
}

#[inline]
fn arm_sha_core(csr: pac::sha256::Sha256) {
    csr.csr().write(|w| {
        w.set_start(true);
        w.set_bswap(false);
        w.set_err_wdata_not_rdy(true);
    });
}

fn wait_until(mut ready: impl FnMut() -> bool) -> Result<(), CryptoError> {
    let mut remaining = MAX_POLL_CYCLES;
    while !ready() {
        if remaining == 0 {
            return Err(CryptoError::HardwareFault);
        }
        remaining -= 1;
        core::hint::spin_loop();
    }
    Ok(())
}

#[inline]
fn words_to_digest_bytes(words: [u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (dst, word) in out.chunks_exact_mut(4).zip(words.iter()) {
        dst.copy_from_slice(&word.to_be_bytes());
    }
    out
}
