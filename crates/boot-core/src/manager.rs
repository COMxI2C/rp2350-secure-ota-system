//! ============================================================================
//! File:        crates/boot-core/src/manager.rs
//! Module:      boot_core::manager
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Boot policy orchestration (`BootManager`) and verified fallback
//!              recovery (`RecoveryManager`) enforcing INV-05..INV-10.
//! Notes:       Treats `UpdateRequest` as untrusted input; persists decremented
//!              trial attempts before execution handoff.
//! ============================================================================

use boot_contracts::{
    BootError, BootState, SlotId, UPDATE_REQUEST_SIZE, UpdateRequest, UpdateRequestKind,
};
use system_ports::{FlashPort, SystemControlPort};

use crate::layout::{BootPolicy, FlashLayout};
use crate::metadata::{BootMetadataManager, BootMetadataState};
use crate::verifier::{BootEligible, BootVerification, CandidateImage};

/// Reasons the Boot Manager enters recovery instead of jumping to an application slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RecoveryReason {
    /// External hardware recovery trigger was asserted at startup.
    HardwareTrigger,
    /// Neither metadata sector contained a valid committed record.
    MetadataUnrecoverable,
    /// No verified confirmed or trial image satisfied boot eligibility.
    NoEligibleImage,
}

/// Verified execution target authorized by [`BootManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootTarget {
    pub slot: SlotId,
    pub state: BootState,
    pub load_addr: u32,
    pub rolled_back: bool,
    pub candidate: CandidateImage<BootEligible>,
}

/// Result of Trusted Boot Domain startup evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootOutcome {
    /// Authorized jump target verified by `BootVerification`.
    Boot(BootTarget),
    /// Device must enter authenticated recovery without booting application slots.
    RecoveryRequired(RecoveryReason),
}

/// Recovery coordinator restoring fallback execution when trials fail.
pub struct RecoveryManager;

impl RecoveryManager {
    /// Persistently reverts `TRIAL` back to the previously `CONFIRMED` slot and
    /// independently re-verifies that confirmed image before authorizing boot.
    pub fn rollback_to_confirmed(
        flash: &mut impl FlashPort,
        crypto: &mut impl system_ports::CryptoPort,
        metadata: &mut BootMetadataManager,
        state: BootMetadataState,
        layout: &FlashLayout,
        policy: &BootPolicy,
        public_key: &[u8],
    ) -> Result<BootOutcome, BootError> {
        let next = BootMetadataState {
            boot_state: BootState::Confirmed,
            confirmed_slot: state.confirmed_slot,
            trial_slot: None,
            trial_attempts_left: 0,
            anti_rollback_floor: state.anti_rollback_floor,
            seq: state.seq,
        };
        let committed = metadata.commit(flash, state.seq, next)?;

        match BootVerification::verify_slot(
            flash,
            crypto,
            layout,
            policy,
            committed.anti_rollback_floor,
            public_key,
            committed.confirmed_slot,
        ) {
            Ok(candidate) => Ok(BootOutcome::Boot(BootTarget {
                slot: committed.confirmed_slot,
                state: BootState::Confirmed,
                load_addr: candidate.header().load_addr,
                rolled_back: true,
                candidate,
            })),
            Err(_) => Ok(BootOutcome::RecoveryRequired(
                RecoveryReason::NoEligibleImage,
            )),
        }
    }
}

/// Sole component authorized to evaluate persistent boot policy and authorize
/// firmware execution handoff.
pub struct BootManager<'a> {
    layout: FlashLayout,
    policy: BootPolicy,
    public_key: &'a [u8],
}

impl<'a> BootManager<'a> {
    /// Creates a new `BootManager` with explicit layout, policy, and root public key.
    pub const fn new(layout: FlashLayout, policy: BootPolicy, public_key: &'a [u8]) -> Self {
        Self {
            layout,
            policy,
            public_key,
        }
    }

    /// Evaluates recovery inputs, persistent metadata, untrusted update requests,
    /// and image verification to return an authorized [`BootOutcome`].
    pub fn evaluate_boot(
        &self,
        flash: &mut impl FlashPort,
        crypto: &mut impl system_ports::CryptoPort,
        sys: &mut impl SystemControlPort,
    ) -> Result<BootOutcome, BootError> {
        self.layout.validate(&flash.geometry())?;

        if sys.recovery_requested() {
            return Ok(BootOutcome::RecoveryRequired(
                RecoveryReason::HardwareTrigger,
            ));
        }

        let mut meta_mgr =
            BootMetadataManager::new(self.layout.meta_a_offset, self.layout.meta_b_offset);

        let mut state = match meta_mgr.load(flash) {
            Ok(s) => s,
            Err(BootError::MetadataUnrecoverable) => {
                return Ok(BootOutcome::RecoveryRequired(
                    RecoveryReason::MetadataUnrecoverable,
                ));
            }
            Err(e) => return Err(e),
        };

        state = self.process_untrusted_request(flash, crypto, &mut meta_mgr, state)?;

        match state.boot_state {
            BootState::Trial => {
                let Some(trial_slot) = state.trial_slot else {
                    return RecoveryManager::rollback_to_confirmed(
                        flash,
                        crypto,
                        &mut meta_mgr,
                        state,
                        &self.layout,
                        &self.policy,
                        self.public_key,
                    );
                };

                if state.trial_attempts_left == 0 {
                    return RecoveryManager::rollback_to_confirmed(
                        flash,
                        crypto,
                        &mut meta_mgr,
                        state,
                        &self.layout,
                        &self.policy,
                        self.public_key,
                    );
                }

                // Persist decremented attempt count BEFORE transferring execution.
                let decremented = BootMetadataState {
                    trial_attempts_left: state.trial_attempts_left - 1,
                    ..state
                };
                let committed = meta_mgr.commit(flash, state.seq, decremented)?;

                match BootVerification::verify_slot(
                    flash,
                    crypto,
                    &self.layout,
                    &self.policy,
                    committed.anti_rollback_floor,
                    self.public_key,
                    trial_slot,
                ) {
                    Ok(candidate) => {
                        sys.arm_watchdog(self.policy.trial_watchdog_ms)?;
                        Ok(BootOutcome::Boot(BootTarget {
                            slot: trial_slot,
                            state: BootState::Trial,
                            load_addr: candidate.header().load_addr,
                            rolled_back: false,
                            candidate,
                        }))
                    }
                    Err(_) => RecoveryManager::rollback_to_confirmed(
                        flash,
                        crypto,
                        &mut meta_mgr,
                        committed,
                        &self.layout,
                        &self.policy,
                        self.public_key,
                    ),
                }
            }
            BootState::Confirmed => {
                match BootVerification::verify_slot(
                    flash,
                    crypto,
                    &self.layout,
                    &self.policy,
                    state.anti_rollback_floor,
                    self.public_key,
                    state.confirmed_slot,
                ) {
                    Ok(candidate) => Ok(BootOutcome::Boot(BootTarget {
                        slot: state.confirmed_slot,
                        state: BootState::Confirmed,
                        load_addr: candidate.header().load_addr,
                        rolled_back: false,
                        candidate,
                    })),
                    Err(_) => Ok(BootOutcome::RecoveryRequired(
                        RecoveryReason::NoEligibleImage,
                    )),
                }
            }
            BootState::Recovery | BootState::BootFailed => Ok(BootOutcome::RecoveryRequired(
                RecoveryReason::NoEligibleImage,
            )),
        }
    }

    fn process_untrusted_request(
        &self,
        flash: &mut impl FlashPort,
        crypto: &mut impl system_ports::CryptoPort,
        meta_mgr: &mut BootMetadataManager,
        state: BootMetadataState,
    ) -> Result<BootMetadataState, BootError> {
        let mut raw = [0u8; UPDATE_REQUEST_SIZE];
        flash.read(self.layout.update_request_offset, &mut raw)?;

        if raw.iter().all(|&b| b == 0xFF) {
            return Ok(state);
        }

        let req = UpdateRequest::from_bytes(&raw);
        let Some((kind, req_slot)) = req.parse_pending() else {
            // Corrupted or stale non-blank descriptor must be consumed safely.
            consume_request(flash, self.layout.update_request_offset)?;
            return Ok(state);
        };

        let next_state = match kind {
            UpdateRequestKind::ActivateCandidate => {
                // INV-10 & INV-04: Never activate a new trial while another trial is
                // unresolved, and never target the confirmed fallback slot.
                if state.boot_state != BootState::Confirmed || req_slot == state.confirmed_slot {
                    state
                } else {
                    match BootVerification::verify_slot(
                        flash,
                        crypto,
                        &self.layout,
                        &self.policy,
                        state.anti_rollback_floor,
                        self.public_key,
                        req_slot,
                    ) {
                        Ok(candidate)
                            if candidate.header().image_size == req.image_size
                                && candidate.header().sha256 == req.expected_sha256 =>
                        {
                            let trial = BootMetadataState {
                                boot_state: BootState::Trial,
                                confirmed_slot: state.confirmed_slot,
                                trial_slot: Some(req_slot),
                                trial_attempts_left: self.policy.max_trial_attempts,
                                anti_rollback_floor: state.anti_rollback_floor,
                                seq: state.seq,
                            };
                            meta_mgr.commit(flash, state.seq, trial)?
                        }
                        _ => state,
                    }
                }
            }
            UpdateRequestKind::ConfirmTrial => {
                // INV-06 & INV-09: Only confirm an active matching TRIAL bound to
                // the exact metadata generation (`trial_seq == state.seq`).
                if state.boot_state != BootState::Trial
                    || state.trial_slot != Some(req_slot)
                    || req.trial_seq != state.seq
                {
                    state
                } else {
                    match BootVerification::verify_slot(
                        flash,
                        crypto,
                        &self.layout,
                        &self.policy,
                        state.anti_rollback_floor,
                        self.public_key,
                        req_slot,
                    ) {
                        Ok(candidate)
                            if candidate.header().image_size == req.image_size
                                && candidate.header().sha256 == req.expected_sha256 =>
                        {
                            let new_floor = state
                                .anti_rollback_floor
                                .max(candidate.header().security_version);
                            let confirmed = BootMetadataState {
                                boot_state: BootState::Confirmed,
                                confirmed_slot: req_slot,
                                trial_slot: None,
                                trial_attempts_left: 0,
                                anti_rollback_floor: new_floor,
                                seq: state.seq,
                            };
                            meta_mgr.commit(flash, state.seq, confirmed)?
                        }
                        _ => state,
                    }
                }
            }
        };

        consume_request(flash, self.layout.update_request_offset)?;
        Ok(next_state)
    }
}

fn consume_request(flash: &mut impl FlashPort, offset: u32) -> Result<(), BootError> {
    let erase_size = flash.geometry().erase_size;
    flash.erase(offset, erase_size)?;
    Ok(())
}
