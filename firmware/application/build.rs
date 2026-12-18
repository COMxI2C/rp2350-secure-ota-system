//! Configure linker scripts and optional local Wi-Fi provisioning (`OTA-NFR-003`)
//! for `rp2350-ota-application` across `standalone`, `slot-a`, and `slot-b`.

use std::env;
use std::fs;
use std::path::PathBuf;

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

    emit_wifi_config(&workspace_root, &out_dir);
    println!("cargo:rerun-if-changed=build.rs");
}

fn emit_wifi_config(workspace_root: &PathBuf, out_dir: &PathBuf) {
    println!("cargo:rerun-if-env-changed=OTA_WIFI_SSID");
    println!("cargo:rerun-if-env-changed=OTA_WIFI_PASS");
    println!("cargo:rerun-if-env-changed=OTA_MANIFEST_URL");

    let env_file = workspace_root.join(".env.wifi");
    println!("cargo:rerun-if-changed={}", env_file.display());

    let (mut ssid, mut pass, mut manifest_url) = if env_file.exists() {
        let content = fs::read_to_string(&env_file).expect("Failed reading .env.wifi");
        parse_env_wifi(&content)
    } else {
        (None, None, None)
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

    let generated = format!(
        "pub const WIFI_CONFIGURED: bool = {configured};\n\
         pub const WIFI_SSID: &str = {ssid_val:?};\n\
         pub const WIFI_PASS: &str = {pass_val:?};\n\
         pub const OTA_MANIFEST_URL: &str = {manifest_val:?};\n"
    );
    fs::write(out_dir.join("wifi_config.rs"), generated).expect("Failed writing wifi_config.rs");
}

fn parse_env_wifi(content: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut ssid = None;
    let mut pass = None;
    let mut manifest_url = None;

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
            _ => {}
        }
    }

    (ssid, pass, manifest_url)
}
