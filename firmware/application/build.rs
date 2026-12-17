//! Configure linker scripts for the RP2350 firmware application across
//! standalone development (`0x1000_0000`), Slot A (`0x1004_0080`), and Slot B (`0x1022_0080`).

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

    println!("cargo:rerun-if-changed=build.rs");
}
