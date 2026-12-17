//! ============================================================================
//! File:        crates/boot-core/src/crc32.rs
//! Module:      boot_core::crc32
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Deterministic IEEE 802.3 CRC-32 checksum without lookup tables
//!              for persistent boot metadata integrity validation.
//! Notes:       Minimizes flash footprint in the Trusted Boot Domain.
//! ============================================================================

/// Computes standard IEEE 802.3 CRC-32 (`0xEDB88320` reflected polynomial)
/// without lookup tables to keep Trusted Boot Domain flash footprint minimal.
pub const fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    let mut i = 0;
    while i < data.len() {
        crc ^= data[i] as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        i += 1;
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_standard_ieee_crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
    }
}
