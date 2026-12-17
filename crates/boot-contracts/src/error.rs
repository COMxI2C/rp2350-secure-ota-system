//! ============================================================================
//! File:        crates/boot-contracts/src/error.rs
//! Module:      boot_contracts::error
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Explicit error taxonomy for boot, storage, cryptography,
//!              transport, and system control across trust domains.
//! Notes:       Separates recoverable faults from fatal faults (`ErrorSeverity`).
//! ============================================================================

/// Severity classification separating recoverable failures from fatal faults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ErrorSeverity {
    /// Operation failed, but the system remains in a safe or recoverable state.
    Recoverable,
    /// Persistent or hardware invariant violated; requires recovery or halt.
    Fatal,
}

/// Errors reported by `FlashPort` implementations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum StorageError {
    /// Requested offset or length exceeds the partition or device boundary.
    OutOfBounds,
    /// Offset or buffer length does not satisfy alignment/granularity rules.
    Unaligned,
    /// Underlying read operation failed.
    ReadFailed,
    /// Underlying program operation failed.
    WriteFailed,
    /// Underlying erase operation failed.
    EraseFailed,
    /// Stored metadata or record failed integrity verification.
    CorruptedData,
    /// Hardware controller reported an unexpected fault or timeout.
    HardwareFault,
}

impl StorageError {
    /// Classifies whether the storage fault is recoverable or fatal.
    pub const fn severity(self) -> ErrorSeverity {
        match self {
            Self::OutOfBounds | Self::Unaligned | Self::ReadFailed | Self::CorruptedData => {
                ErrorSeverity::Recoverable
            }
            Self::WriteFailed | Self::EraseFailed | Self::HardwareFault => ErrorSeverity::Fatal,
        }
    }
}

/// Errors reported by `CryptoPort` implementations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CryptoError {
    /// Computed digest did not match the expected value.
    DigestMismatch,
    /// Signature verification failed against the authorized key.
    InvalidSignature,
    /// Public key format or key selection is invalid.
    InvalidKey,
    /// Output or scratch buffer is smaller than required.
    BufferTooSmall,
    /// Peripheral resource is already owned by another session.
    ResourceBusy,
    /// Requested cryptographic primitive is not supported by this backend.
    Unsupported,
    /// Hardware accelerator timed out or reported an internal error.
    HardwareFault,
}

/// Errors reported by `SystemControlPort` implementations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SystemError {
    /// Watchdog could not be armed or serviced within constraints.
    WatchdogFault,
    /// Requested reset mechanism is unavailable in this context.
    ResetUnavailable,
    /// Requested transition is invalid for the current control state.
    InvalidState,
}

/// Errors reported by `TransportPort` implementations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum TransportError {
    /// Peer disconnected or link dropped during transfer.
    Disconnected,
    /// Operation timed out waiting for transport readiness or payload data.
    Timeout,
    /// Received malformed frame, header, or unexpected byte count.
    InvalidFrame,
    /// Underlying I/O bus or network stack fault.
    IoFault,
    /// Session was explicitly aborted or canceled.
    Aborted,
}

/// High-level errors emitted by the Trusted Boot Domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BootError {
    Storage(StorageError),
    Crypto(CryptoError),
    System(SystemError),
    /// Image header magic, size, target ID, or layout is invalid.
    InvalidImageHeader,
    /// Candidate security version violates monotonic anti-rollback policy.
    RollbackRejected,
    /// No eligible firmware image exists to boot.
    NoBootableImage,
    /// Persistent boot metadata could not be recovered.
    MetadataUnrecoverable,
    /// Attempted an illegal lifecycle state transition.
    InvalidStateTransition,
}

impl From<StorageError> for BootError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

impl From<CryptoError> for BootError {
    fn from(err: CryptoError) -> Self {
        Self::Crypto(err)
    }
}

impl From<SystemError> for BootError {
    fn from(err: SystemError) -> Self {
        Self::System(err)
    }
}

/// High-level errors emitted by the Application OTA Middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum UpdateError {
    Storage(StorageError),
    Crypto(CryptoError),
    Transport(TransportError),
    /// Candidate image exceeds staging region capacity.
    ImageTooLarge,
    /// Session state machine rejected the requested operation.
    InvalidStateTransition,
    /// Application or system policy denied starting/committing an update now.
    PolicyRejected,
}

impl From<StorageError> for UpdateError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

impl From<CryptoError> for UpdateError {
    fn from(err: CryptoError) -> Self {
        Self::Crypto(err)
    }
}

impl From<TransportError> for UpdateError {
    fn from(err: TransportError) -> Self {
        Self::Transport(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_error_severity_separates_recoverable_and_fatal() {
        assert_eq!(StorageError::OutOfBounds.severity(), ErrorSeverity::Recoverable);
        assert_eq!(StorageError::CorruptedData.severity(), ErrorSeverity::Recoverable);
        assert_eq!(StorageError::EraseFailed.severity(), ErrorSeverity::Fatal);
        assert_eq!(StorageError::HardwareFault.severity(), ErrorSeverity::Fatal);
    }

    #[test]
    fn boot_error_conversions_preserve_cause() {
        let b: BootError = CryptoError::InvalidSignature.into();
        assert_eq!(b, BootError::Crypto(CryptoError::InvalidSignature));

        let u: UpdateError = TransportError::Timeout.into();
        assert_eq!(u, UpdateError::Transport(TransportError::Timeout));
    }
}
