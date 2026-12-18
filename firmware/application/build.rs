//! Configure linker scripts and optional local Wi-Fi provisioning (`OTA-NFR-003`)
//! for `rp2350-ota-application` across `standalone`, `slot-a`, and `slot-b`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    let workspace_root = manifest_dir.join("../..");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set"));

    println!("cargo:rustc-link-search={}", out_dir.display());

    let standalone = env::var_os("CARGO_FEATURE_STANDALONE").is_some();
    let slot_a = env::var_os("CARGO_FEATURE_SLOT_A").is_some();
    let slot_b = env::var_os("CARGO_FEATURE_SLOT_B").is_some();

    let count = usize::from(standalone) + usize::from(slot_a) + usize::from(slot_b);
    assert_eq!(
        count, 1,
        "Enable exactly one placement feature on rp2350-ota-application: `standalone`, `slot-a`, or `slot-b`"
    );

    let memory_x = if slot_a {
        manifest_dir.join("memory_slot_a.x")
    } else if slot_b {
        manifest_dir.join("memory_slot_b.x")
    } else {
        manifest_dir.join("memory_standalone.x")
    };

    fs::copy(&memory_x, out_dir.join("memory.x")).expect("Failed to copy selected memory.x");
    println!("cargo:rerun-if-changed={}", memory_x.display());

    let riscv_x = workspace_root.join("rp235x_riscv.x");
    fs::copy(&riscv_x, out_dir.join("rp235x_riscv.x")).expect("Failed to copy rp235x_riscv.x");
    println!("cargo:rerun-if-changed={}", riscv_x.display());

    if env::var_os("CARGO_FEATURE_WIFI").is_some() {
        emit_wifi_config(&workspace_root, &out_dir);
    }
    if env::var_os("CARGO_FEATURE_OTA").is_some() {
        emit_pubkey_config(&workspace_root, &out_dir);
    }
    println!("cargo:rerun-if-changed=build.rs");
}

fn emit_wifi_config(workspace_root: &Path, out_dir: &Path) {
    println!("cargo:rerun-if-env-changed=OTA_WIFI_SSID");
    println!("cargo:rerun-if-env-changed=OTA_WIFI_PASS");
    println!("cargo:rerun-if-env-changed=OTA_MANIFEST_URL");
    println!("cargo:rerun-if-env-changed=OTA_POLL_INTERVAL_SECS");

    let env_file = workspace_root.join(".env.wifi");
    println!("cargo:rerun-if-changed={}", env_file.display());

    let (mut ssid, mut pass, mut manifest_url, mut poll_secs) = if env_file.exists() {
        let content = fs::read_to_string(&env_file).expect("Failed reading .env.wifi");
        parse_env_wifi(&content)
    } else {
        (None, None, None, None)
    };

    if let Ok(env_ssid) = env::var("OTA_WIFI_SSID") {
        ssid = Some(env_ssid);
    }
    if let Ok(env_pass) = env::var("OTA_WIFI_PASS") {
        pass = Some(env_pass);
    }
    if let Ok(env_url) = env::var("OTA_MANIFEST_URL") {
        manifest_url = Some(env_url);
    }
    if let Ok(env_poll) = env::var("OTA_POLL_INTERVAL_SECS") {
        poll_secs = Some(env_poll);
    }

    let (configured, ssid_val, pass_val) = match ssid {
        Some(s) if !s.trim().is_empty() => (true, s, pass.unwrap_or_default()),
        _ => {
            println!(
                "cargo:warning=No .env.wifi or OTA_WIFI_SSID configured; Wi-Fi NetworkManager will remain idle until provisioned"
            );
            (false, String::new(), String::new())
        }
    };
    let manifest_val = manifest_url.unwrap_or_default();
    let poll_interval: u64 = poll_secs
        .as_deref()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(15);

    let generated = format!(
        "pub const WIFI_CONFIGURED: bool = {configured};\n\
         pub const WIFI_SSID: &str = {ssid_val:?};\n\
         pub const WIFI_PASS: &str = {pass_val:?};\n\
         pub const OTA_MANIFEST_URL: &str = {manifest_val:?};\n\
         pub const OTA_POLL_INTERVAL_SECS: u64 = {poll_interval};\n"
    );
    fs::write(out_dir.join("wifi_config.rs"), generated).expect("Failed writing wifi_config.rs");
}

fn parse_env_wifi(
    content: &str,
) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let mut ssid = None;
    let mut pass = None;
    let mut manifest_url = None;
    let mut poll_secs = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val
            .trim()
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| {
                val.trim()
                    .strip_prefix('\'')
                    .and_then(|v| v.strip_suffix('\''))
            })
            .unwrap_or_else(|| val.trim())
            .to_string();

        match key {
            "OTA_WIFI_SSID" => ssid = Some(val),
            "OTA_WIFI_PASS" => pass = Some(val),
            "OTA_MANIFEST_URL" => manifest_url = Some(val),
            "OTA_POLL_INTERVAL_SECS" => poll_secs = Some(val),
            _ => {}
        }
    }

    (ssid, pass, manifest_url, poll_secs)
}

fn emit_pubkey_config(workspace_root: &Path, out_dir: &Path) {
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
            "cargo:warning=No .keys/dev-p256.pub or OTA_SIGNING_PUBKEY_HEX found; advisory ImageVerifier will reject candidates until provisioned"
        );
        ([0u8; 65], false)
    };

    let mut generated = format!(
        "pub const OTA_SIGNING_PUBKEY_CONFIGURED: bool = {configured};\npub const OTA_SIGNING_PUBKEY: [u8; 65] = [\n    "
    );
    for (idx, byte) in key_bytes.iter().enumerate() {
        generated.push_str(&format!("0x{byte:02x}, "));
        if (idx + 1) % 12 == 0 {
            generated.push_str("\n    ");
        }
    }
    generated.push_str("\n];\n");
    fs::write(out_dir.join("pubkey.rs"), generated).expect("Failed writing pubkey.rs");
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
    assert_eq!(
        out[0], 0x04,
        "Uncompressed SEC1 P-256 key must begin with 0x04"
    );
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
