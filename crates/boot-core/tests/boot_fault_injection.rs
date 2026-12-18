//! Host-based unit and power-loss fault-injection tests for `boot-core`.

use boot_contracts::{
    BootError, BootState, CryptoError, IMAGE_HEADER_MAGIC, IMAGE_HEADER_SIZE,
    IMAGE_HEADER_VERSION, ImageHeader, SemVer, SlotId, StorageError, SystemError,
    UPDATE_REQUEST_SIZE, UpdateRequest,
};
use boot_core::{
    BootManager, BootMetadataManager, BootMetadataState, BootOutcome, BootPolicy, FlashLayout,
    RecoveryReason,
};
use system_ports::{CryptoPort, FlashGeometry, FlashPort, ResetReason, Sha256Session, SystemControlPort};

const FLASH_SIZE: usize = 64 * 1024;
const ERASE_SIZE: u32 = 4096;
const WRITE_ALIGN: u32 = 256;

const TEST_LAYOUT: FlashLayout = FlashLayout {
    meta_a_offset: 0x0000,
    meta_b_offset: 0x1000,
    update_request_offset: 0x2000,
    slot_a_offset: 0x4000,
    slot_b_offset: 0x8000,
    slot_size: 16 * 1024,
};

const TEST_POLICY: BootPolicy = BootPolicy {
    expected_target_id: 0x2350_0001,
    expected_public_key_id: 1,
    slot_a_load_addr: 0x1004_0000,
    slot_b_load_addr: 0x1008_0000,
    max_trial_attempts: 3,
    trial_watchdog_ms: 5000,
};

const TEST_PUBKEY: [u8; 4] = [0xDE, 0xAD, 0xBE, 0xEF];

#[derive(Clone, Copy)]
enum FaultMode {
    None,
    FailOnErase(usize),
    TornProgramAfterBytes { op_index: usize, partial_bytes: usize },
}

struct FaultyFlash {
    mem: [u8; FLASH_SIZE],
    op_count: usize,
    fault: FaultMode,
}

impl FaultyFlash {
    fn new() -> Self {
        Self {
            mem: [0xFF; FLASH_SIZE],
            op_count: 0,
            fault: FaultMode::None,
        }
    }

    fn clear_fault(&mut self) {
        self.fault = FaultMode::None;
        self.op_count = 0;
    }

    fn install_image(&mut self, slot: SlotId, header: &ImageHeader, payload: &[u8]) {
        let base = TEST_LAYOUT.slot_offset(slot) as usize;
        for b in &mut self.mem[base..base + TEST_LAYOUT.slot_size as usize] {
            *b = 0xFF;
        }
        self.mem[base..base + IMAGE_HEADER_SIZE].copy_from_slice(&header.to_bytes());
        self.mem[base + IMAGE_HEADER_SIZE..base + IMAGE_HEADER_SIZE + payload.len()]
            .copy_from_slice(payload);
    }

    fn write_raw_request(&mut self, req: &UpdateRequest) {
        let base = TEST_LAYOUT.update_request_offset as usize;
        for b in &mut self.mem[base..base + ERASE_SIZE as usize] {
            *b = 0xFF;
        }
        self.mem[base..base + UPDATE_REQUEST_SIZE].copy_from_slice(&req.to_bytes());
    }
}

impl FlashPort for FaultyFlash {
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
        let idx = self.op_count;
        self.op_count += 1;

        if let FaultMode::FailOnErase(target) = self.fault {
            if idx == target {
                // Simulate interrupted erase leaving partial 0xFF / garbage at boundary.
                self.mem[offset as usize] = 0x00;
                return Err(StorageError::HardwareFault);
            }
        }

        let start = offset as usize;
        for b in &mut self.mem[start..start + len as usize] {
            *b = 0xFF;
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), StorageError> {
        self.geometry().validate_program(offset, data.len() as u32)?;
        let idx = self.op_count;
        self.op_count += 1;

        let start = offset as usize;
        if let FaultMode::TornProgramAfterBytes {
            op_index,
            partial_bytes,
        } = self.fault
        {
            if idx == op_index {
                let n = partial_bytes.min(data.len());
                for (dst, &src) in self.mem[start..start + n].iter_mut().zip(&data[..n]) {
                    *dst &= src;
                }
                return Err(StorageError::HardwareFault);
            }
        }

        for (dst, &src) in self.mem[start..start + data.len()].iter_mut().zip(data) {
            *dst &= src;
        }
        Ok(())
    }
}

/// Deterministic lightweight host crypto double: XOR-folded 256-bit digest + keyed signature.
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
        if public_key.len() < 4 {
            return Err(CryptoError::InvalidKey);
        }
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

fn build_signed_header(payload: &[u8], sec_ver: u32, patch: u16, load_addr: u32) -> ImageHeader {
    let mut crypto = MockCrypto;
    let payload_sha = crypto.sha256(payload).unwrap();
    let mut header = ImageHeader {
        magic: IMAGE_HEADER_MAGIC,
        header_version: IMAGE_HEADER_VERSION,
        flags: 0,
        image_size: payload.len() as u32,
        load_addr,
        version: SemVer::new(1, 0, patch),
        public_key_id: TEST_POLICY.expected_public_key_id,
        security_version: sec_ver,
        target_id: TEST_POLICY.expected_target_id,
        sha256: payload_sha,
        signature: [0; 64],
    };
    let prefix_digest = crypto.sha256(&header.signed_prefix_bytes()).unwrap();
    header.signature = sign_digest(&TEST_PUBKEY, &prefix_digest);
    header
}

struct MockSystem {
    recovery: bool,
    watchdog_armed_ms: Option<u32>,
}

impl MockSystem {
    fn new() -> Self {
        Self {
            recovery: false,
            watchdog_armed_ms: None,
        }
    }
}

impl SystemControlPort for MockSystem {
    fn reset_reason(&self) -> ResetReason {
        ResetReason::PowerOn
    }

    fn recovery_requested(&self) -> bool {
        self.recovery
    }

    fn arm_watchdog(&mut self, timeout_ms: u32) -> Result<(), SystemError> {
        self.watchdog_armed_ms = Some(timeout_ms);
        Ok(())
    }

    fn feed_watchdog(&mut self) -> Result<(), SystemError> {
        Ok(())
    }

    fn request_reset(&mut self) -> ! {
        panic!("request_reset called in host test")
    }
}

fn setup_confirmed_slot_a() -> (FaultyFlash, BootManager<'static>) {
    let mut flash = FaultyFlash::new();
    let mut meta = BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    meta.provision_initial(&mut flash, SlotId::SlotA, 1).unwrap();

    let payload_a = [0xA5u8; 512];
    let hdr_a = build_signed_header(&payload_a, 1, 0, 0x1004_0000);
    flash.install_image(SlotId::SlotA, &hdr_a, &payload_a);

    let mgr = BootManager::new(TEST_LAYOUT, TEST_POLICY, &TEST_PUBKEY);
    (flash, mgr)
}

#[test]
fn ping_pong_metadata_survives_power_loss_across_erase_and_torn_program() {
    let mut flash = FaultyFlash::new();
    let mut meta = BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    let initial = meta.provision_initial(&mut flash, SlotId::SlotA, 1).unwrap();

    // Cut power mid-erase of sector B (op 0).
    flash.clear_fault();
    flash.fault = FaultMode::FailOnErase(0);
    let next = BootMetadataState {
        boot_state: BootState::Trial,
        confirmed_slot: SlotId::SlotA,
        trial_slot: Some(SlotId::SlotB),
        trial_attempts_left: 3,
        anti_rollback_floor: 1,
        seq: initial.seq,
    };
    assert_eq!(
        meta.commit(&mut flash, initial.seq, next),
        Err(BootError::Storage(StorageError::HardwareFault))
    );

    // After reboot, sector A must be recovered intact.
    flash.clear_fault();
    let mut reboot_meta =
        BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    let recovered = reboot_meta.load(&flash).unwrap();
    assert_eq!(recovered, initial);

    // Cut power mid-program of sector B (op 1 = program after erase op 0), leaving torn commit sentinel.
    flash.fault = FaultMode::TornProgramAfterBytes {
        op_index: 1,
        partial_bytes: 20,
    };
    assert_eq!(
        reboot_meta.commit(&mut flash, recovered.seq, next),
        Err(BootError::Storage(StorageError::HardwareFault))
    );

    flash.clear_fault();
    let mut reboot_meta2 =
        BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    let recovered2 = reboot_meta2.load(&flash).unwrap();
    assert_eq!(recovered2, initial);

    // Complete commit without fault; sector B now becomes active (seq = 2).
    let committed = reboot_meta2.commit(&mut flash, recovered2.seq, next).unwrap();
    assert_eq!(committed.seq, 2);
    assert_eq!(committed.boot_state, BootState::Trial);
}

#[test]
fn full_ota_trial_to_confirmed_lifecycle_and_anti_rollback_advancement() {
    let (mut flash, mgr) = setup_confirmed_slot_a();
    let mut crypto = MockCrypto;
    let mut sys = MockSystem::new();

    // Stage signed SlotB image with security_version = 2.
    let payload_b = [0x5Bu8; 700];
    let hdr_b = build_signed_header(&payload_b, 2, 1, 0x1008_0000);
    flash.install_image(SlotId::SlotB, &hdr_b, &payload_b);

    // Untrusted request to activate SlotB.
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_b.image_size,
        hdr_b.sha256,
    ));

    // Boot 1: enters TRIAL (attempts 3 -> 2), arms watchdog, consumes request.
    let BootOutcome::Boot(target1) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected trial boot");
    };
    assert_eq!(target1.slot, SlotId::SlotB);
    assert_eq!(target1.state, BootState::Trial);
    assert!(!target1.rolled_back);
    assert_eq!(sys.watchdog_armed_ms, Some(TEST_POLICY.trial_watchdog_ms));

    // Boot 2 without confirmation: stays in TRIAL (attempts 2 -> 1), INV-06.
    let BootOutcome::Boot(target2) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected continued trial boot");
    };
    assert_eq!(target2.slot, SlotId::SlotB);
    assert_eq!(target2.state, BootState::Trial);

    // Replayed/stale ConfirmTrial with wrong `trial_seq` must NOT promote to CONFIRMED.
    let mut meta = BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    let current_state = meta.load(&flash).unwrap();
    assert_eq!(current_state.boot_state, BootState::Trial);

    flash.write_raw_request(&UpdateRequest::confirm_trial(
        SlotId::SlotB,
        current_state.seq - 1,
        hdr_b.image_size,
        hdr_b.sha256,
    ));
    let BootOutcome::Boot(still_trial) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected rejected stale confirm to stay in trial");
    };
    assert_eq!(still_trial.slot, SlotId::SlotB);
    assert_eq!(still_trial.state, BootState::Trial);

    // App passes self-test and submits ConfirmTrial bound to the active trial_seq.
    let active_trial_state = meta.load(&flash).unwrap();
    flash.write_raw_request(&UpdateRequest::confirm_trial(
        SlotId::SlotB,
        active_trial_state.seq,
        hdr_b.image_size,
        hdr_b.sha256,
    ));

    // Boot 4: promotes to CONFIRMED and advances anti-rollback floor to 2.
    let BootOutcome::Boot(target3) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected confirmed boot");
    };
    assert_eq!(target3.slot, SlotId::SlotB);
    assert_eq!(target3.state, BootState::Confirmed);
    assert!(!target3.rolled_back);

    let state = meta.load(&flash).unwrap();
    assert_eq!(state.anti_rollback_floor, 2);
    assert_eq!(state.confirmed_slot, SlotId::SlotB);
}

#[test]
fn trial_exhaustion_triggers_verified_rollback_to_confirmed_slot() {
    let (mut flash, mgr) = setup_confirmed_slot_a();
    let mut crypto = MockCrypto;
    let mut sys = MockSystem::new();

    let payload_b = [0x33u8; 400];
    let hdr_b = build_signed_header(&payload_b, 2, 1, 0x1008_0000);
    flash.install_image(SlotId::SlotB, &hdr_b, &payload_b);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_b.image_size,
        hdr_b.sha256,
    ));

    // Exhaust all 3 allowed trial attempts without confirming.
    for attempt in 0..3 {
        let BootOutcome::Boot(t) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
        else {
            panic!("expected trial boot on attempt {attempt}");
        };
        assert_eq!(t.slot, SlotId::SlotB);
        assert_eq!(t.state, BootState::Trial);
    }

    // Boot 4: attempts == 0 -> automatic verified rollback to SlotA!
    let BootOutcome::Boot(rolled) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected rollback to confirmed SlotA");
    };
    assert_eq!(rolled.slot, SlotId::SlotA);
    assert_eq!(rolled.state, BootState::Confirmed);
    assert!(rolled.rolled_back);

    // Anti-rollback floor must NOT have advanced during failed trial.
    let mut meta = BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    let state = meta.load(&flash).unwrap();
    assert_eq!(state.anti_rollback_floor, 1);
}

#[test]
fn rejects_downgrade_bad_signature_and_overlapping_trial_inv10() {
    let (mut flash, mgr) = setup_confirmed_slot_a();
    let mut crypto = MockCrypto;
    let mut sys = MockSystem::new();

    // Advance anti-rollback floor to 5 with an eligible SlotA image at security_version = 5.
    let payload_a5 = [0xA5u8; 512];
    let hdr_a5 = build_signed_header(&payload_a5, 5, 0, 0x1004_0000);
    flash.install_image(SlotId::SlotA, &hdr_a5, &payload_a5);
    let mut meta = BootMetadataManager::new(TEST_LAYOUT.meta_a_offset, TEST_LAYOUT.meta_b_offset);
    meta.provision_initial(&mut flash, SlotId::SlotA, 5).unwrap();

    // 1. Downgrade attempt (security_version = 4 < floor = 5) must stay on SlotA.
    let payload_old = [0x22u8; 300];
    let hdr_old = build_signed_header(&payload_old, 4, 0, 0x1008_0000);
    flash.install_image(SlotId::SlotB, &hdr_old, &payload_old);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_old.image_size,
        hdr_old.sha256,
    ));
    let BootOutcome::Boot(res) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected confirmed SlotA boot");
    };
    assert_eq!(res.slot, SlotId::SlotA);
    assert_eq!(res.state, BootState::Confirmed);

    // 2. Tampered signature must be rejected.
    let mut hdr_bad_sig = build_signed_header(&payload_old, 6, 1, 0x1008_0000);
    hdr_bad_sig.signature[0] ^= 0xFF;
    flash.install_image(SlotId::SlotB, &hdr_bad_sig, &payload_old);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_bad_sig.image_size,
        hdr_bad_sig.sha256,
    ));
    let BootOutcome::Boot(res2) = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected confirmed SlotA boot");
    };
    assert_eq!(res2.slot, SlotId::SlotA);

    // 3. Valid SlotB enters TRIAL, then an overlapping ActivateCandidate (INV-10) must be ignored.
    let hdr_good = build_signed_header(&payload_old, 6, 2, 0x1008_0000);
    flash.install_image(SlotId::SlotB, &hdr_good, &payload_old);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_good.image_size,
        hdr_good.sha256,
    ));
    let BootOutcome::Boot(trial_boot) =
        mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected trial boot");
    };
    assert_eq!(trial_boot.state, BootState::Trial);

    // Attempt to start a second trial while SlotB trial is unresolved.
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotA,
        512,
        [0x99; 32],
    ));
    let BootOutcome::Boot(still_trial) =
        mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap()
    else {
        panic!("expected continued trial boot");
    };
    assert_eq!(still_trial.slot, SlotId::SlotB);
    assert_eq!(still_trial.state, BootState::Trial);
}

#[test]
fn power_cut_sweep_across_boot_activation_never_bricks_device() {
    // Sweep every storage operation index across ActivateCandidate -> TRIAL boot.
    for cut_op in 0..8 {
        let (mut flash, mgr) = setup_confirmed_slot_a();
        let mut crypto = MockCrypto;
        let mut sys = MockSystem::new();

        let payload_b = [0x77u8; 400];
        let hdr_b = build_signed_header(&payload_b, 2, 1, 0x1008_0000);
        flash.install_image(SlotId::SlotB, &hdr_b, &payload_b);
        flash.write_raw_request(&UpdateRequest::activate_candidate(
            SlotId::SlotB,
            hdr_b.image_size,
            hdr_b.sha256,
        ));

        flash.fault = FaultMode::FailOnErase(cut_op);
        let _ = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys);

        // Power returns cleanly: device MUST boot an eligible verified slot (A or B), never fail!
        flash.clear_fault();
        let outcome = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap();
        match outcome {
            BootOutcome::Boot(t) => {
                assert!(t.slot == SlotId::SlotA || t.slot == SlotId::SlotB);
            }
            BootOutcome::RecoveryRequired(reason) => {
                panic!("power cut at op {cut_op} caused unrecoverable boot failure: {reason:?}");
            }
        }
    }
}

#[test]
fn enters_recovery_when_metadata_corrupted_or_hardware_recovery_asserted() {
    let (mut flash, mgr) = setup_confirmed_slot_a();
    let mut crypto = MockCrypto;
    let mut sys = MockSystem::new();

    sys.recovery = true;
    assert_eq!(
        mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap(),
        BootOutcome::RecoveryRequired(RecoveryReason::HardwareTrigger)
    );

    sys.recovery = false;
    // Wipe both metadata sectors.
    flash.erase(TEST_LAYOUT.meta_a_offset, ERASE_SIZE).unwrap();
    flash.erase(TEST_LAYOUT.meta_b_offset, ERASE_SIZE).unwrap();
    assert_eq!(
        mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap(),
        BootOutcome::RecoveryRequired(RecoveryReason::MetadataUnrecoverable)
    );
}

#[test]
fn rejects_slot_load_address_and_public_key_id_mismatches() {
    let (mut flash, mgr) = setup_confirmed_slot_a();
    let mut crypto = MockCrypto;
    let mut sys = MockSystem::new();

    // Valid image linked for SlotA (`0x1004_0000`) staged mistakenly into SlotB (`0x1008_0000`).
    let payload = [0x33u8; 200];
    let hdr_wrong_slot = build_signed_header(&payload, 2, 1, 0x1004_0000);
    flash.install_image(SlotId::SlotB, &hdr_wrong_slot, &payload);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_wrong_slot.image_size,
        hdr_wrong_slot.sha256,
    ));

    let outcome = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap();
    match outcome {
        BootOutcome::Boot(target) => assert_eq!(target.slot, SlotId::SlotA),
        other => panic!("expected SlotA fallback, got {other:?}"),
    }

    // Mismatched `public_key_id` re-signed under wrong key id must also be rejected.
    let mut hdr_wrong_key = ImageHeader {
        magic: IMAGE_HEADER_MAGIC,
        header_version: IMAGE_HEADER_VERSION,
        flags: 0,
        image_size: payload.len() as u32,
        load_addr: 0x1008_0000,
        version: SemVer::new(1, 0, 2),
        public_key_id: 99,
        security_version: 2,
        target_id: TEST_POLICY.expected_target_id,
        sha256: crypto.sha256(&payload).unwrap(),
        signature: [0; 64],
    };
    let digest = crypto.sha256(&hdr_wrong_key.signed_prefix_bytes()).unwrap();
    hdr_wrong_key.signature = sign_digest(&TEST_PUBKEY, &digest);
    flash.install_image(SlotId::SlotB, &hdr_wrong_key, &payload);
    flash.write_raw_request(&UpdateRequest::activate_candidate(
        SlotId::SlotB,
        hdr_wrong_key.image_size,
        hdr_wrong_key.sha256,
    ));

    let outcome = mgr.evaluate_boot(&mut flash, &mut crypto, &mut sys).unwrap();
    match outcome {
        BootOutcome::Boot(target) => assert_eq!(target.slot, SlotId::SlotA),
        other => panic!("expected SlotA fallback, got {other:?}"),
    }
}
