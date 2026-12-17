//! ============================================================================
//! File:        crates/boot-contracts/src/lifecycle.rs
//! Module:      boot_contracts::lifecycle
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Explicit lifecycle state enums and transition guards for the
//!              Application OTA Middleware and Trusted Boot Domain.
//! Notes:       State names align with the TDS dual-state update lifecycle.
//! ============================================================================

/// Logical firmware slot identifier for A/B image management.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SlotId {
    SlotA = 0,
    SlotB = 1,
}

impl SlotId {
    /// Returns the complementary inactive/alternate slot.
    pub const fn other(self) -> Self {
        match self {
            Self::SlotA => Self::SlotB,
            Self::SlotB => Self::SlotA,
        }
    }
}

/// Application-level update operation states owned by `UpdateCoordinator`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum UpdateOpState {
    Idle = 0,
    Initiating = 1,
    Receiving = 2,
    Staging = 3,
    Validating = 4,
    PendingBootEval = 5,
    UpdateFailed = 6,
}

impl UpdateOpState {
    /// Validates whether a transition from `self` to `next` is permitted by
    /// the application update lifecycle.
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle, Self::Initiating)
                | (Self::Initiating, Self::Receiving | Self::UpdateFailed)
                | (Self::Receiving, Self::Staging | Self::UpdateFailed)
                | (
                    Self::Staging,
                    Self::Receiving | Self::Validating | Self::UpdateFailed
                )
                | (Self::Validating, Self::PendingBootEval | Self::UpdateFailed)
                | (Self::UpdateFailed, Self::Idle | Self::Initiating)
        )
    }
}

/// Boot and recovery states owned exclusively by the Trusted Boot Domain.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BootState {
    Confirmed = 0,
    Trial = 1,
    Recovery = 2,
    BootFailed = 3,
}

impl BootState {
    /// Validates whether a transition from `self` to `next` is permitted by
    /// the trusted boot policy.
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Confirmed, Self::Trial | Self::Recovery)
                | (Self::Trial, Self::Confirmed | Self::Recovery)
                | (
                    Self::Recovery,
                    Self::Confirmed | Self::Trial | Self::BootFailed
                )
        )
    }
}

/// Security trust states assigned to a firmware image during evaluation.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FirmwareTrustState {
    Received = 0,
    IntegrityVerified = 1,
    AuthenticityVerified = 2,
    Eligible = 3,
    TrialBoot = 4,
    Confirmed = 5,
    Rejected = 6,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_alternation_is_involutive() {
        assert_eq!(SlotId::SlotA.other(), SlotId::SlotB);
        assert_eq!(SlotId::SlotB.other(), SlotId::SlotA);
        assert_eq!(SlotId::SlotA.other().other(), SlotId::SlotA);
    }

    #[test]
    fn update_op_state_rejects_illegal_jumps() {
        assert!(UpdateOpState::Idle.can_transition_to(UpdateOpState::Initiating));
        assert!(!UpdateOpState::Idle.can_transition_to(UpdateOpState::PendingBootEval));
        assert!(!UpdateOpState::Receiving.can_transition_to(UpdateOpState::PendingBootEval));
        assert!(UpdateOpState::Validating.can_transition_to(UpdateOpState::PendingBootEval));
        assert!(UpdateOpState::UpdateFailed.can_transition_to(UpdateOpState::Idle));
    }

    #[test]
    fn boot_state_prevents_bypassing_trial_or_leaving_boot_failed() {
        assert!(BootState::Confirmed.can_transition_to(BootState::Trial));
        assert!(BootState::Trial.can_transition_to(BootState::Confirmed));
        assert!(BootState::Trial.can_transition_to(BootState::Recovery));
        assert!(!BootState::BootFailed.can_transition_to(BootState::Confirmed));
    }
}
