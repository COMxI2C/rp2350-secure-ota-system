//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/ecdsa.rs
//! Module:      platform_rp2350::drivers::ecdsa
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Pure `#![no_std]` ECDSA P-256 prehash verifier with strict
//!              canonical Low-S enforcement over fixed 64-byte `r || s`.
//! Notes:       `p256::NistP256` sets `NORMALIZE_S = false`, so this adapter
//!              explicitly rejects malleable high-S signatures.
//! ============================================================================

use boot_contracts::CryptoError;
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::elliptic_curve::scalar::IsHigh;

/// Expected fixed raw ECDSA P-256 signature length (`r || s`, big-endian).
pub const ECDSA_P256_SIGNATURE_LEN: usize = 64;
/// Compressed SEC1 P-256 public key length (`0x02`/`0x03 || X`).
pub const ECDSA_P256_COMPRESSED_KEY_LEN: usize = 33;
/// Uncompressed SEC1 P-256 public key length (`0x04 || X || Y`).
pub const ECDSA_P256_UNCOMPRESSED_KEY_LEN: usize = 65;

/// Verifies a prehashed 32-byte `digest` against an uncompressed/compressed SEC1
/// `public_key` and canonical Low-S 64-byte big-endian `r || s` `signature`.
pub fn verify_p256_prehash(
    public_key: &[u8],
    digest: &[u8; 32],
    signature: &[u8; ECDSA_P256_SIGNATURE_LEN],
) -> Result<(), CryptoError> {
    if public_key.len() != ECDSA_P256_UNCOMPRESSED_KEY_LEN
        && public_key.len() != ECDSA_P256_COMPRESSED_KEY_LEN
    {
        return Err(CryptoError::InvalidKey);
    }

    let key = VerifyingKey::from_sec1_bytes(public_key).map_err(|_| CryptoError::InvalidKey)?;
    let sig = Signature::from_slice(signature).map_err(|_| CryptoError::InvalidSignature)?;

    // Reject malleable high-S signatures even though `p256::NistP256::NORMALIZE_S` is false.
    if bool::from(sig.s().is_high()) {
        return Err(CryptoError::InvalidSignature);
    }

    key.verify_prehash(digest, &sig)
        .map_err(|_| CryptoError::InvalidSignature)
}
