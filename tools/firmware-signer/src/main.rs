//! ============================================================================
//! File:        tools/firmware-signer/src/main.rs
//! Module:      firmware_signer
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Host CLI tool to generate ECDSA P-256 development keys and
//!              package/verify canonical 128-byte `ImageHeader` + payload binary
//!              images for the RP2350 Secure OTA System (`SEC-ADR-01`).
//! Notes:       Enforces Low-S canonical signatures matching the bootloader.
//! ============================================================================

use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process;

use boot_contracts::{
    IMAGE_HEADER_MAGIC, IMAGE_HEADER_SIZE, IMAGE_HEADER_VERSION, ImageHeader, SemVer,
};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::scalar::IsHigh;
use sha2::{Digest, Sha256};

const DEFAULT_TARGET_ID: u32 = 0x2350_0001;
const DEFAULT_KEY_ID: u16 = 1;
const SLOT_A_LOAD_ADDR: u32 = 0x1004_0080;
const SLOT_B_LOAD_ADDR: u32 = 0x1022_0080;

fn main() {
    if let Err(err) = run() {
        eprintln!("firmware-signer error: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        return Err("missing subcommand".into());
    }

    match args[1].as_str() {
        "keygen" => cmd_keygen(&args[2..]),
        "sign" => cmd_sign(&args[2..]),
        "verify" => cmd_verify(&args[2..]),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            Err(format!("unknown subcommand '{other}'"))
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage:
  firmware-signer keygen [--out-dir <dir>]
  firmware-signer sign --input <app.bin> --output <out.ota.bin> --key <priv.key> --slot <a|b> \\
                       --version <M.m.p> --sec-ver <n> [--key-id <id>] [--target-id <hex|dec>] [--load-addr <hex|dec>]
  firmware-signer verify --input <app.ota.bin> --pubkey <pub.hex>"
    );
}

fn cmd_keygen(args: &[String]) -> Result<(), String> {
    let out_dir = find_flag_value(args, "--out-dir")?.unwrap_or_else(|| ".keys".into());
    let dir = Path::new(&out_dir);
    fs::create_dir_all(dir).map_err(|e| format!("failed to create '{}': {e}", dir.display()))?;

    let signing_key = generate_p256_signing_key()?;
    let verifying_key = signing_key.verifying_key();
    let priv_hex = encode_hex(&signing_key.to_bytes());
    let pub_bytes = verifying_key.to_sec1_point(false);
    let pub_hex = encode_hex(pub_bytes.as_bytes());

    let priv_path = dir.join("dev-p256.key");
    let pub_path = dir.join("dev-p256.pub");
    fs::write(&priv_path, format!("{priv_hex}\n"))
        .map_err(|e| format!("failed writing '{}': {e}", priv_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&priv_path, fs::Permissions::from_mode(0o600));
    }
    fs::write(&pub_path, format!("{pub_hex}\n"))
        .map_err(|e| format!("failed writing '{}': {e}", pub_path.display()))?;

    println!("Generated ECDSA P-256 keypair:");
    println!("  Private key: {} (gitignored)", priv_path.display());
    println!("  Public key : {} (65B uncompressed SEC1)", pub_path.display());
    println!("  Public hex : {pub_hex}");
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<(), String> {
    let input_path = require_flag(args, "--input")?;
    let output_path = require_flag(args, "--output")?;
    let key_path = require_flag(args, "--key")?;
    let slot = require_flag(args, "--slot")?;
    let version_str = require_flag(args, "--version")?;
    let sec_ver_str = require_flag(args, "--sec-ver")?;

    let key_id = match find_flag_value(args, "--key-id")? {
        Some(v) => parse_u16(&v)?,
        None => DEFAULT_KEY_ID,
    };
    let target_id = match find_flag_value(args, "--target-id")? {
        Some(v) => parse_u32(&v)?,
        None => DEFAULT_TARGET_ID,
    };
    let default_load_addr = match slot.to_ascii_lowercase().as_str() {
        "a" | "slot-a" | "slota" => SLOT_A_LOAD_ADDR,
        "b" | "slot-b" | "slotb" => SLOT_B_LOAD_ADDR,
        other => return Err(format!("invalid --slot '{other}' (expected 'a' or 'b')")),
    };
    let load_addr = match find_flag_value(args, "--load-addr")? {
        Some(v) => parse_u32(&v)?,
        None => default_load_addr,
    };

    let version = parse_semver(&version_str)?;
    let security_version = parse_u32(&sec_ver_str)?;

    let key_hex = fs::read_to_string(&key_path)
        .map_err(|e| format!("failed reading key '{}': {e}", key_path))?;
    let key_bytes = decode_hex(key_hex.trim())?;
    let signing_key = SigningKey::from_slice(&key_bytes)
        .map_err(|e| format!("invalid P-256 private key scalar: {e}"))?;

    let raw_input = fs::read(&input_path)
        .map_err(|e| format!("failed reading input '{}': {e}", input_path))?;
    let payload = if raw_input.starts_with(b"\x7fELF") {
        extract_elf32_flash_image(&raw_input, load_addr)?
    } else {
        raw_input
    };
    if payload.is_empty() {
        return Err("payload binary cannot be empty".into());
    }

    let signed_image = package_signed_image(
        &signing_key,
        &payload,
        load_addr,
        version,
        key_id,
        security_version,
        target_id,
    )?;

    fs::write(&output_path, &signed_image)
        .map_err(|e| format!("failed writing '{}': {e}", output_path))?;

    println!(
        "Signed OTA image written to {output_path} ({} header + {} payload = {} bytes)",
        IMAGE_HEADER_SIZE,
        payload.len(),
        signed_image.len()
    );
    println!(
        "  version={}.{}.{} sec_ver={} key_id={} target_id=0x{target_id:08x} load_addr=0x{load_addr:08x}",
        version.major, version.minor, version.patch, security_version, key_id
    );
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let input_path = require_flag(args, "--input")?;
    let pub_path = require_flag(args, "--pubkey")?;

    let image = fs::read(&input_path)
        .map_err(|e| format!("failed reading '{}': {e}", input_path))?;
    let pub_hex = fs::read_to_string(&pub_path)
        .map_err(|e| format!("failed reading '{}': {e}", pub_path))?;
    let pub_bytes = decode_hex(pub_hex.trim())?;

    let header = verify_packaged_image(&image, &pub_bytes)?;
    println!("Verified OTA image '{}':", input_path);
    println!(
        "  magic=0x{:08x} hdr_ver={} size={} load_addr=0x{:08x}",
        header.magic, header.header_version, header.image_size, header.load_addr
    );
    println!(
        "  version={}.{}.{} sec_ver={} key_id={} target_id=0x{:08x}",
        header.version.major,
        header.version.minor,
        header.version.patch,
        header.security_version,
        header.public_key_id,
        header.target_id
    );
    Ok(())
}

fn package_signed_image(
    signing_key: &SigningKey,
    payload: &[u8],
    load_addr: u32,
    version: SemVer,
    public_key_id: u16,
    security_version: u32,
    target_id: u32,
) -> Result<Vec<u8>, String> {
    let image_size = u32::try_from(payload.len()).map_err(|_| "payload exceeds u32::MAX")?;
    let payload_digest: [u8; 32] = Sha256::digest(payload).into();

    let mut header = ImageHeader {
        magic: IMAGE_HEADER_MAGIC,
        header_version: IMAGE_HEADER_VERSION,
        flags: 0,
        image_size,
        load_addr,
        version,
        public_key_id,
        security_version,
        target_id,
        sha256: payload_digest,
        signature: [0u8; 64],
    };

    let prefix_digest: [u8; 32] = Sha256::digest(header.signed_prefix_bytes()).into();
    let raw_sig: Signature = signing_key
        .sign_prehash(&prefix_digest)
        .map_err(|e| format!("ECDSA P-256 signing failed: {e}"))?;
    let canonical_sig = raw_sig.normalize_s();
    header.signature.copy_from_slice(&canonical_sig.to_bytes());

    let mut out = Vec::with_capacity(IMAGE_HEADER_SIZE + payload.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(payload);

    // Self-verify packaged output using the exact Low-S rules enforced on target.
    let pub_bytes = signing_key.verifying_key().to_sec1_point(false);
    verify_packaged_image(&out, pub_bytes.as_bytes())?;
    Ok(out)
}

fn verify_packaged_image(image: &[u8], public_key: &[u8]) -> Result<ImageHeader, String> {
    if image.len() <= IMAGE_HEADER_SIZE {
        return Err("image too small to contain header and payload".into());
    }
    let raw_hdr: &[u8; IMAGE_HEADER_SIZE] = image[..IMAGE_HEADER_SIZE]
        .try_into()
        .map_err(|_| "invalid header slice")?;
    let header = ImageHeader::from_bytes(raw_hdr);
    header
        .validate_structure(header.target_id)
        .map_err(|e| format!("invalid image header structure: {e:?}"))?;

    let payload = &image[IMAGE_HEADER_SIZE..];
    if payload.len() != header.image_size as usize {
        return Err(format!(
            "payload length {} does not match header.image_size {}",
            payload.len(),
            header.image_size
        ));
    }

    let computed_payload: [u8; 32] = Sha256::digest(payload).into();
    if computed_payload != header.sha256 {
        return Err("payload SHA-256 mismatch".into());
    }

    let verifying_key = VerifyingKey::from_sec1_bytes(public_key)
        .map_err(|e| format!("invalid SEC1 public key: {e}"))?;
    let sig = Signature::from_slice(&header.signature)
        .map_err(|e| format!("invalid ECDSA r||s signature encoding: {e}"))?;
    if bool::from(sig.s().is_high()) {
        return Err("non-canonical high-S ECDSA signature rejected".into());
    }

    let prefix_digest: [u8; 32] = Sha256::digest(header.signed_prefix_bytes()).into();
    verifying_key
        .verify_prehash(&prefix_digest, &sig)
        .map_err(|_| "ECDSA P-256 signature verification failed".to_string())?;

    Ok(header)
}

/// Extracts a flat Flash binary from a 32-bit little-endian ARM ELF (`PT_LOAD` LMAs).
fn extract_elf32_flash_image(elf: &[u8], expected_base: u32) -> Result<Vec<u8>, String> {
    if elf.len() < 52 || &elf[0..4] != b"\x7fELF" {
        return Err("not a valid ELF header".into());
    }
    if elf[4] != 1 || elf[5] != 1 {
        return Err("expected 32-bit little-endian ELF (ELF32 LSB)".into());
    }
    let e_machine = u16::from_le_bytes([elf[18], elf[19]]);
    if e_machine != 0x28 {
        return Err(format!("expected ARM ELF machine 0x28, found 0x{e_machine:04x}"));
    }

    let phoff = u32::from_le_bytes([elf[28], elf[29], elf[30], elf[31]]) as usize;
    let phentsize = u16::from_le_bytes([elf[42], elf[43]]) as usize;
    let phnum = u16::from_le_bytes([elf[44], elf[45]]) as usize;
    if phentsize < 32 {
        return Err("ELF program header entry size < 32".into());
    }

    struct Segment<'a> {
        paddr: u32,
        bytes: &'a [u8],
    }

    let mut segments = Vec::new();
    let mut min_paddr = u32::MAX;
    let mut max_end = 0u32;

    for idx in 0..phnum {
        let off = phoff
            .checked_add(idx * phentsize)
            .ok_or("ELF program header table overflow")?;
        if off + 32 > elf.len() {
            return Err("truncated ELF program header table".into());
        }
        let ph = &elf[off..off + 32];
        let p_type = u32::from_le_bytes([ph[0], ph[1], ph[2], ph[3]]);
        if p_type != 1 {
            // Skip non-PT_LOAD headers (e.g. ARM.exidx, attributes).
            continue;
        }
        let p_offset = u32::from_le_bytes([ph[4], ph[5], ph[6], ph[7]]) as usize;
        let p_paddr = u32::from_le_bytes([ph[12], ph[13], ph[14], ph[15]]);
        let p_filesz = u32::from_le_bytes([ph[16], ph[17], ph[18], ph[19]]) as usize;
        if p_filesz == 0 {
            continue;
        }
        let end_in_elf = p_offset
            .checked_add(p_filesz)
            .ok_or("ELF segment offset overflow")?;
        if end_in_elf > elf.len() {
            return Err("ELF PT_LOAD segment extends past end of file".into());
        }
        let end_paddr = p_paddr
            .checked_add(p_filesz as u32)
            .ok_or("ELF physical address overflow")?;

        min_paddr = min_paddr.min(p_paddr);
        max_end = max_end.max(end_paddr);
        segments.push(Segment {
            paddr: p_paddr,
            bytes: &elf[p_offset..end_in_elf],
        });
    }

    if segments.is_empty() {
        return Err("ELF contains no non-empty PT_LOAD segments".into());
    }
    if min_paddr != expected_base {
        return Err(format!(
            "ELF base physical address 0x{min_paddr:08x} does not match expected load_addr 0x{expected_base:08x}"
        ));
    }

    let total_len = (max_end - min_paddr) as usize;
    let mut flat = vec![0xFFu8; total_len];
    for seg in segments {
        let start = (seg.paddr - min_paddr) as usize;
        flat[start..start + seg.bytes.len()].copy_from_slice(seg.bytes);
    }
    Ok(flat)
}

fn generate_p256_signing_key() -> Result<SigningKey, String> {
    let mut rng_file = fs::File::open("/dev/urandom")
        .map_err(|e| format!("failed opening /dev/urandom: {e}"))?;
    let mut buf = [0u8; 32];
    for _ in 0..16 {
        rng_file
            .read_exact(&mut buf)
            .map_err(|e| format!("failed reading entropy: {e}"))?;
        if let Ok(key) = SigningKey::from_slice(&buf) {
            return Ok(key);
        }
    }
    Err("exhausted attempts generating valid P-256 scalar".into())
}

fn find_flag_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            let val = iter
                .next()
                .ok_or_else(|| format!("missing value for {flag}"))?;
            return Ok(Some(val.clone()));
        }
    }
    Ok(None)
}

fn require_flag(args: &[String], flag: &str) -> Result<String, String> {
    find_flag_value(args, flag)?.ok_or_else(|| format!("missing required flag {flag}"))
}

fn parse_semver(s: &str) -> Result<SemVer, String> {
    let mut parts = s.split('.');
    let major = parts
        .next()
        .ok_or_else(|| format!("invalid semver '{s}'"))?
        .parse::<u16>()
        .map_err(|_| format!("invalid major version in '{s}'"))?;
    let minor = parts
        .next()
        .ok_or_else(|| format!("invalid semver '{s}'"))?
        .parse::<u16>()
        .map_err(|_| format!("invalid minor version in '{s}'"))?;
    let patch = parts
        .next()
        .ok_or_else(|| format!("invalid semver '{s}'"))?
        .parse::<u16>()
        .map_err(|_| format!("invalid patch version in '{s}'"))?;
    if parts.next().is_some() {
        return Err(format!("invalid semver '{s}' (expected M.m.p)"));
    }
    Ok(SemVer::new(major, minor, patch))
}

fn parse_u16(s: &str) -> Result<u16, String> {
    let val = parse_u32(s)?;
    u16::try_from(val).map_err(|_| format!("value '{s}' exceeds u16::MAX"))
}

fn parse_u32(s: &str) -> Result<u32, String> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex u32 '{s}'"))
    } else {
        s.parse::<u32>()
            .map_err(|_| format!("invalid decimal u32 '{s}'"))
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("hex string length must be even".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex character '{}'", b as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_signing_key() -> SigningKey {
        SigningKey::from_slice(&[0x2Au8; 32]).unwrap()
    }

    #[test]
    fn sign_and_verify_enforces_low_s_and_rejects_high_s_malleability() {
        let key = test_signing_key();
        let pub_sec1 = key.verifying_key().to_sec1_point(false);
        let payload = b"RP2350 signed firmware test payload";

        let mut image = package_signed_image(
            &key,
            payload,
            SLOT_A_LOAD_ADDR,
            SemVer::new(0, 3, 0),
            DEFAULT_KEY_ID,
            1,
            DEFAULT_TARGET_ID,
        )
        .unwrap();

        let verified = verify_packaged_image(&image, pub_sec1.as_bytes()).unwrap();
        assert_eq!(verified.load_addr, SLOT_A_LOAD_ADDR);
        assert_eq!(verified.public_key_id, DEFAULT_KEY_ID);

        // Construct the mathematically valid ECDSA twin (r, n - s), which has high-S.
        let low_sig = Signature::from_slice(&image[64..128]).unwrap();
        assert!(!bool::from(low_sig.s().is_high()));
        let high_s_neg = -low_sig.s();
        let malleable_sig =
            Signature::from_scalars(low_sig.r().to_bytes(), high_s_neg.to_bytes()).unwrap();
        assert!(bool::from(malleable_sig.s().is_high()));

        // Verify the mathematical twin actually verifies against raw `p256` without Low-S check,
        // proving our explicit policy guard catches a real malleability vector!
        let prefix_digest: [u8; 32] = Sha256::digest(verified.signed_prefix_bytes()).into();
        key.verifying_key()
            .verify_prehash(&prefix_digest, &malleable_sig)
            .unwrap();

        image[64..128].copy_from_slice(&malleable_sig.to_bytes());
        let err = verify_packaged_image(&image, pub_sec1.as_bytes()).unwrap_err();
        assert!(err.contains("high-S"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_tampered_metadata_or_payload() {
        let key = test_signing_key();
        let pub_sec1 = key.verifying_key().to_sec1_point(false);
        let payload = b"original-slot-a-binary";

        let image = package_signed_image(
            &key,
            payload,
            SLOT_A_LOAD_ADDR,
            SemVer::new(1, 0, 0),
            DEFAULT_KEY_ID,
            2,
            DEFAULT_TARGET_ID,
        )
        .unwrap();

        // Flip load_addr byte (covered by signed_prefix_bytes 0..64).
        let mut tampered_addr = image.clone();
        tampered_addr[13] ^= 0x01;
        assert!(verify_packaged_image(&tampered_addr, pub_sec1.as_bytes()).is_err());

        // Flip payload byte.
        let mut tampered_payload = image;
        tampered_payload[IMAGE_HEADER_SIZE + 2] ^= 0xFF;
        assert!(verify_packaged_image(&tampered_payload, pub_sec1.as_bytes()).is_err());
    }
}
