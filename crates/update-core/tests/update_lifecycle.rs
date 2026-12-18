//! Host-based lifecycle and fault tests for `update-core`.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use boot_contracts::{
    CryptoError, IMAGE_HEADER_MAGIC, IMAGE_HEADER_SIZE, IMAGE_HEADER_VERSION, ImageHeader,
    SemVer, SlotId, StorageError, TransportError, UPDATE_REQUEST_SIZE, UpdateError, UpdateOpState,
    UpdateRequest, UpdateRequestKind,
};
use system_ports::{CryptoPort, FlashGeometry, FlashPort, Sha256Session, TransportPort};
use update_core::{ApplicationConfirmation, StagingConfig, UpdateConfig, UpdateCoordinator};

const FLASH_SIZE: usize = 64 * 1024;
const ERASE_SIZE: u32 = 4096;
const WRITE_ALIGN: u32 = 256;
const CONFIRMED_SLOT_A_OFFSET: u32 = 0x4000;
const STAGING_SLOT_B_OFFSET: u32 = 0x8000;
const UPDATE_REQ_OFFSET: u32 = 0x2000;
const SLOT_SIZE: u32 = 16 * 1024;
const TARGET_ID: u32 = 0x2350_0001;
const PUBKEY: [u8; 4] = [0xDE, 0xAD, 0xBE, 0xEF];

struct ProtectedFlash {
    mem: [u8; FLASH_SIZE],
    confirmed_snapshot: [u8; SLOT_SIZE as usize],
    erase_log: Vec<(u32, u32)>,
}

impl ProtectedFlash {
    fn new() -> Self {
        let mut mem = [0xFF; FLASH_SIZE];
        // Seed confirmed firmware in SlotA to assert INV-04 preservation.
        for (i, b) in mem[CONFIRMED_SLOT_A_OFFSET as usize..CONFIRMED_SLOT_A_OFFSET as usize + 1024]
            .iter_mut()
            .enumerate()
        {
            *b = (i & 0xFF) as u8;
        }
        let mut confirmed_snapshot = [0xFF; SLOT_SIZE as usize];
        confirmed_snapshot.copy_from_slice(
            &mem[CONFIRMED_SLOT_A_OFFSET as usize..CONFIRMED_SLOT_A_OFFSET as usize + SLOT_SIZE as usize],
        );
        Self {
            mem,
            confirmed_snapshot,
            erase_log: Vec::new(),
        }
    }

    fn assert_confirmed_intact(&self) {
        let current = &self.mem
            [CONFIRMED_SLOT_A_OFFSET as usize..CONFIRMED_SLOT_A_OFFSET as usize + SLOT_SIZE as usize];
        assert_eq!(current, &self.confirmed_snapshot[..]);
    }
}

impl FlashPort for ProtectedFlash {
    fn geometry(&self) -> FlashGeometry {
        FlashGeometry {
            base_addr: 0x1000_0000,
            total_size: FLASH_SIZE as u32,
            erase_size: ERASE_SIZE,
            write_align: WRITE_ALIGN,
            read_align: 1,
        }
    }

    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), StorageError> {
        self.geometry().validate_read(offset, buf.len() as u32)?;
        let start = offset as usize;
        buf.copy_from_slice(&self.mem[start..start + buf.len()]);
        Ok(())
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), StorageError> {
        self.geometry().validate_erase(offset, len)?;
        self.erase_log.push((offset, len));
        let start = offset as usize;
        for b in &mut self.mem[start..start + len as usize] {
            *b = 0xFF;
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), StorageError> {
        self.geometry().validate_program(offset, data.len() as u32)?;
        let start = offset as usize;
        for (dst, &src) in self.mem[start..start + data.len()].iter_mut().zip(data) {
            *dst &= src;
        }
        Ok(())
    }
}

struct MockHasher {
    state: [u8; 32],
    pos: usize,
}

impl Sha256Session for MockHasher {
    fn update(&mut self, data: &[u8]) -> Result<(), CryptoError> {
        for &b in data {
            let idx = self.pos % 32;
            self.state[idx] = self.state[idx].wrapping_add(b ^ ((self.pos as u8).wrapping_mul(31)));
            self.pos += 1;
        }
        Ok(())
    }

    fn finalize(mut self) -> Result<[u8; 32], CryptoError> {
        self.state[31] ^= (self.pos & 0xFF) as u8;
        Ok(self.state)
    }
}

struct MockCrypto;

impl CryptoPort for MockCrypto {
    type Hasher<'a> = MockHasher;

    fn start_sha256(&mut self) -> Result<Self::Hasher<'_>, CryptoError> {
        Ok(MockHasher {
            state: [0x5A; 32],
            pos: 0,
        })
    }

    fn verify_ecdsa_p256(
        &mut self,
        public_key: &[u8],
        digest: &[u8; 32],
        signature: &[u8; 64],
    ) -> Result<(), CryptoError> {
        let expected = sign_digest(public_key, digest);
        if signature == &expected {
            Ok(())
        } else {
            Err(CryptoError::InvalidSignature)
        }
    }
}

fn sign_digest(public_key: &[u8], digest: &[u8; 32]) -> [u8; 64] {
    let mut sig = [0u8; 64];
    for (i, byte) in sig.iter_mut().enumerate() {
        *byte = digest[i % 32] ^ public_key[i % public_key.len()];
    }
    sig
}

struct ChunkedTransport<'a> {
    data: &'a [u8],
    offset: usize,
    max_chunk: usize,
    fail_after_bytes: Option<usize>,
}

impl TransportPort for ChunkedTransport<'_> {
    async fn next_chunk(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        if let Some(limit) = self.fail_after_bytes {
            if self.offset >= limit {
                return Err(TransportError::Disconnected);
            }
        }
        let remaining = self.data.len().saturating_sub(self.offset);
        let n = remaining.min(buf.len()).min(self.max_chunk);
        buf[..n].copy_from_slice(&self.data[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}

fn block_on_ready<F: Future>(fut: F) -> F::Output {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(
        |p| RawWaker::new(p, &VTABLE),
        |_| {},
        |_| {},
        |_| {},
    );
    // SAFETY: No-op stateless waker; null pointer is never dereferenced.
    let waker = unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(fut);

    for _ in 0..10_000 {
        if let Poll::Ready(out) = pinned.as_mut().poll(&mut cx) {
            return out;
        }
    }
    panic!("future did not finish within bounded poll budget");
}

fn test_config() -> UpdateConfig {
    UpdateConfig {
        expected_target_id: TARGET_ID,
        staging: StagingConfig {
            staging_slot: SlotId::SlotB,
            staging_offset: STAGING_SLOT_B_OFFSET,
            staging_max_size: SLOT_SIZE,
            update_request_offset: UPDATE_REQ_OFFSET,
        },
    }
}

fn build_framed_image(payload: &[u8], tamper_signature: bool) -> Vec<u8> {
    let mut crypto = MockCrypto;
    let payload_sha = crypto.sha256(payload).unwrap();
    let mut header = ImageHeader {
        magic: IMAGE_HEADER_MAGIC,
        header_version: IMAGE_HEADER_VERSION,
        flags: 0,
        image_size: payload.len() as u32,
        load_addr: 0x1008_0000,
        version: SemVer::new(1, 2, 0),
        public_key_id: 1,
        security_version: 2,
        target_id: TARGET_ID,
        sha256: payload_sha,
        signature: [0; 64],
    };
    let prefix_digest = crypto.sha256(&header.signed_prefix_bytes()).unwrap();
    header.signature = sign_digest(&PUBKEY, &prefix_digest);
    if tamper_signature {
        header.signature[0] ^= 0xFF;
    }

    let mut framed = Vec::with_capacity(IMAGE_HEADER_SIZE + payload.len());
    framed.extend_from_slice(&header.to_bytes());
    framed.extend_from_slice(payload);
    framed
}

#[test]
fn stages_unaligned_image_verifies_and_prepares_handoff_preserving_confirmed_slot() {
    let payload = vec![0x42u8; 300]; // 128 + 300 = 428 bytes (non-multiple of 256)
    let framed = build_framed_image(&payload, false);

    let mut flash = ProtectedFlash::new();
    let mut crypto = MockCrypto;
    let mut transport = ChunkedTransport {
        data: &framed,
        offset: 0,
        max_chunk: 37,
        fail_after_bytes: None,
    };
    let mut coord = UpdateCoordinator::new(test_config(), &PUBKEY);

    let req = block_on_ready(coord.run_update(
        &mut flash,
        &mut crypto,
        &mut transport,
        framed.len() as u32,
    ))
    .unwrap();

    assert_eq!(coord.state(), UpdateOpState::PendingBootEval);
    assert_eq!(coord.bytes_received(), framed.len() as u32);
    assert_eq!(
        req.parse_pending(),
        Some((UpdateRequestKind::ActivateCandidate, SlotId::SlotB))
    );
    flash.assert_confirmed_intact();

    // Verify request was persisted in update_request_offset.
    let mut raw_req = [0u8; UPDATE_REQUEST_SIZE];
    flash.read(UPDATE_REQ_OFFSET, &mut raw_req).unwrap();
    assert_eq!(UpdateRequest::from_bytes(&raw_req), req);
}

#[test]
fn truncated_or_failed_transport_rejects_without_writing_handoff_request() {
    let payload = vec![0x11u8; 300];
    let framed = build_framed_image(&payload, false);

    let mut flash = ProtectedFlash::new();
    let mut crypto = MockCrypto;

    // Case 1: EOF early (truncated transfer, INV-01)
    let mut truncated = ChunkedTransport {
        data: &framed[..250],
        offset: 0,
        max_chunk: 64,
        fail_after_bytes: None,
    };
    let mut coord = UpdateCoordinator::new(test_config(), &PUBKEY);
    let err = block_on_ready(coord.run_update(
        &mut flash,
        &mut crypto,
        &mut truncated,
        framed.len() as u32,
    ))
    .unwrap_err();
    assert_eq!(err, UpdateError::Transport(TransportError::InvalidFrame));
    assert_eq!(coord.state(), UpdateOpState::UpdateFailed);

    // UpdateRequest sector must remain blank (erased 0xFF).
    let mut raw_req = [0u8; UPDATE_REQUEST_SIZE];
    flash.read(UPDATE_REQ_OFFSET, &mut raw_req).unwrap();
    assert!(raw_req.iter().all(|&b| b == 0xFF));
    flash.assert_confirmed_intact();

    // Case 2: Transport drops mid-transfer
    let mut dropped = ChunkedTransport {
        data: &framed,
        offset: 0,
        max_chunk: 50,
        fail_after_bytes: Some(150),
    };
    let mut coord2 = UpdateCoordinator::new(test_config(), &PUBKEY);
    let err2 = block_on_ready(coord2.run_update(
        &mut flash,
        &mut crypto,
        &mut dropped,
        framed.len() as u32,
    ))
    .unwrap_err();
    assert_eq!(err2, UpdateError::Transport(TransportError::Disconnected));
    assert_eq!(coord2.state(), UpdateOpState::UpdateFailed);
    flash.assert_confirmed_intact();
}

#[test]
fn rejects_invalid_signature_and_submits_trial_confirmation_safely() {
    let payload = vec![0x99u8; 300];
    let bad_framed = build_framed_image(&payload, true);

    let mut flash = ProtectedFlash::new();
    let mut crypto = MockCrypto;
    let mut transport = ChunkedTransport {
        data: &bad_framed,
        offset: 0,
        max_chunk: 128,
        fail_after_bytes: None,
    };
    let mut coord = UpdateCoordinator::new(test_config(), &PUBKEY);

    let err = block_on_ready(coord.run_update(
        &mut flash,
        &mut crypto,
        &mut transport,
        bad_framed.len() as u32,
    ))
    .unwrap_err();
    assert_eq!(
        err,
        UpdateError::Crypto(boot_contracts::CryptoError::InvalidSignature)
    );
    assert_eq!(coord.state(), UpdateOpState::UpdateFailed);

    let mut raw_req = [0u8; UPDATE_REQUEST_SIZE];
    flash.read(UPDATE_REQ_OFFSET, &mut raw_req).unwrap();
    assert!(raw_req.iter().all(|&b| b == 0xFF));
    flash.assert_confirmed_intact();

    // Verify ApplicationConfirmation writes ConfirmTrial descriptor without touching SlotA.
    let confirm_req = ApplicationConfirmation::submit_confirmation(
        &mut flash,
        &test_config().staging,
        SlotId::SlotB,
        3,
        300,
        [0x77; 32],
    )
    .unwrap();
    assert_eq!(
        confirm_req.parse_pending(),
        Some((UpdateRequestKind::ConfirmTrial, SlotId::SlotB))
    );
    flash.assert_confirmed_intact();
}

#[test]
fn erases_staging_sectors_incrementally_on_demand() {
    let payload = vec![0x42u8; 9_000];
    let framed = build_framed_image(&payload, false);

    // 1. Complete 3-sector transfer must issue three bounded 4 KiB sector erases, not one bulk erase.
    let mut flash = ProtectedFlash::new();
    let mut crypto = MockCrypto;
    let mut transport = ChunkedTransport {
        data: &framed,
        offset: 0,
        max_chunk: 512,
        fail_after_bytes: None,
    };
    let mut coord = UpdateCoordinator::new(test_config(), &PUBKEY);
    let _req = block_on_ready(coord.run_update(
        &mut flash,
        &mut crypto,
        &mut transport,
        framed.len() as u32,
    ))
    .unwrap();
    assert_eq!(
        &flash.erase_log[..3],
        &[
            (STAGING_SLOT_B_OFFSET, ERASE_SIZE),
            (STAGING_SLOT_B_OFFSET + ERASE_SIZE, ERASE_SIZE),
            (STAGING_SLOT_B_OFFSET + 2 * ERASE_SIZE, ERASE_SIZE),
        ]
    );

    // 2. Early disconnect at 1 KiB must erase only sector 0 and leave sectors 1..2 untouched.
    let mut flash_abort = ProtectedFlash::new();
    let mut dropped = ChunkedTransport {
        data: &framed,
        offset: 0,
        max_chunk: 256,
        fail_after_bytes: Some(1024),
    };
    let mut coord_abort = UpdateCoordinator::new(test_config(), &PUBKEY);
    let err = block_on_ready(coord_abort.run_update(
        &mut flash_abort,
        &mut crypto,
        &mut dropped,
        framed.len() as u32,
    ))
    .unwrap_err();
    assert_eq!(err, UpdateError::Transport(TransportError::Disconnected));
    assert_eq!(
        flash_abort.erase_log,
        vec![(STAGING_SLOT_B_OFFSET, ERASE_SIZE)]
    );
}
