//! ============================================================================
//! File:        crates/system-ports/src/crypto.rs
//! Module:      system_ports::crypto
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Cryptographic SHA-256 streaming and ECDSA P-256 signature
//!              verification port traits (`CryptoPort`, `Sha256Session`).
//! Notes:       Enforces exclusive session borrowing via `&mut self` lifetimes.
//! ============================================================================

use boot_contracts::CryptoError;

/// Streaming SHA-256 session borrowing exclusive access to the digest engine.
pub trait Sha256Session {
    /// Feeds a chunk of message bytes into the active SHA-256 session.
    fn update(&mut self, data: &[u8]) -> Result<(), CryptoError>;

    /// Finalizes padding and returns the 32-byte SHA-256 digest.
    fn finalize(self) -> Result<[u8; 32], CryptoError>;
}

/// Synchronous cryptographic primitives exposed to verification components.
pub trait CryptoPort {
    /// Streaming SHA-256 session type bound to `&mut self`.
    type Hasher<'a>: Sha256Session
    where
        Self: 'a;

    /// Begins a new streaming SHA-256 calculation.
    fn start_sha256(&mut self) -> Result<Self::Hasher<'_>, CryptoError>;

    /// Computes a one-shot SHA-256 digest over `data`.
    fn sha256(&mut self, data: &[u8]) -> Result<[u8; 32], CryptoError> {
        let mut hasher = self.start_sha256()?;
        hasher.update(data)?;
        hasher.finalize()
    }

    /// Verifies an ECDSA P-256 signature (`r || s`, 64 bytes) over a 32-byte digest.
    fn verify_ecdsa_p256(
        &mut self,
        public_key: &[u8],
        digest: &[u8; 32],
        signature: &[u8; 64],
    ) -> Result<(), CryptoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHasher<'a>(&'a mut usize);

    impl Sha256Session for MockHasher<'_> {
        fn update(&mut self, data: &[u8]) -> Result<(), CryptoError> {
            *self.0 += data.len();
            Ok(())
        }

        fn finalize(self) -> Result<[u8; 32], CryptoError> {
            let mut out = [0u8; 32];
            out[0] = (*self.0 & 0xFF) as u8;
            Ok(out)
        }
    }

    struct MockCrypto {
        fed_bytes: usize,
    }

    impl CryptoPort for MockCrypto {
        type Hasher<'a> = MockHasher<'a>;

        fn start_sha256(&mut self) -> Result<Self::Hasher<'_>, CryptoError> {
            self.fed_bytes = 0;
            Ok(MockHasher(&mut self.fed_bytes))
        }

        fn verify_ecdsa_p256(
            &mut self,
            _public_key: &[u8],
            _digest: &[u8; 32],
            _signature: &[u8; 64],
        ) -> Result<(), CryptoError> {
            Ok(())
        }
    }

    #[test]
    fn default_one_shot_sha256_delegates_to_streaming_session() {
        let mut crypto = MockCrypto { fed_bytes: 0 };
        let digest = crypto.sha256(b"hello").expect("mock hash succeeds");
        assert_eq!(digest[0], 5);
    }
}
