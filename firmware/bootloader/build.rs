//! Configure linker script and embed the trusted ECDSA P-256 verifying key
//! for `rp2350-ota-bootloader`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    let workspace_root = manifest_dir.join("../..");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set"));

    println!("cargo:rustc-link-search={}", out_dir.display());

    let memory_x = manifest_dir.join("memory.x");
    fs::copy(&memory_x, out_dir.join("memory.x")).expect("Failed to copy bootloader memory.x");
    println!("cargo:rerun-if-changed={}", memory_x.display());

    let riscv_x = workspace_root.join("rp235x_riscv.x");
    fs::copy(&riscv_x, out_dir.join("rp235x_riscv.x")).expect("Failed to copy rp235x_riscv.x");
    println!("cargo:rerun-if-changed={}", riscv_x.display());

    println!("cargo:rerun-if-env-changed=OTA_SIGNING_PUBKEY_HEX");
    let local_pub = workspace_root.join(".keys/dev-p256.pub");
    println!("cargo:rerun-if-changed={}", local_pub.display());

    let (key_bytes, configured) = if let Ok(env_hex) = env::var("OTA_SIGNING_PUBKEY_HEX") {
        (decode_65b_sec1_hex(env_hex.trim()), true)
    } else if local_pub.exists() {
        let content = fs::read_to_string(&local_pub).expect("Failed reading .keys/dev-p256.pub");
        (decode_65b_sec1_hex(content.trim()), true)
    } else {
        println!(
            "cargo:warning=No .keys/dev-p256.pub or OTA_SIGNING_PUBKEY_HEX found; bootloader will fail-closed on ECDSA verification until provisioned"
        );
        ([0u8; 65], false)
    };

    let mut generated = format!(
        "pub const BOOT_SIGNING_PUBKEY_CONFIGURED: bool = {configured};\npub const BOOT_SIGNING_PUBKEY: [u8; 65] = [\n    "
    );
    for (idx, byte) in key_bytes.iter().enumerate() {
        generated.push_str(&format!("0x{byte:02x}, "));
        if (idx + 1) % 12 == 0 {
            generated.push_str("\n    ");
        }
    }
    generated.push_str("\n];\n");
    fs::write(out_dir.join("pubkey.rs"), generated).expect("Failed writing pubkey.rs");
    println!("cargo:rerun-if-changed=build.rs");
}

fn decode_65b_sec1_hex(hex: &str) -> [u8; 65] {
    assert_eq!(
        hex.len(),
        130,
        "Expected 65-byte uncompressed SEC1 P-256 hex public key (130 hex chars)"
    );
    let mut out = [0u8; 65];
    let bytes = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[2 * i]);
        let lo = hex_nibble(bytes[2 * i + 1]);
        *slot = (hi << 4) | lo;
    }
    assert_eq!(out[0], 0x04, "Uncompressed SEC1 P-256 key must begin with 0x04");
    out
}

fn hex_nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("Invalid hex character '{}' in public key", c as char),
    }
}
