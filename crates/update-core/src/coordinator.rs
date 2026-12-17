//! ============================================================================
//! File:        crates/update-core/src/coordinator.rs
//! Module:      update_core::coordinator
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Global application OTA update state machine
//!              (`UpdateCoordinator`) driving reception, staging, validation,
//!              and untrusted handoff preparation.
//! Notes:       Cooperatively yields between transport chunks via pure `core`.
//! ============================================================================

use core::future::poll_fn;
use core::task::Poll;

use boot_contracts::{UpdateError, UpdateOpState, UpdateRequest};
use system_ports::{CryptoPort, FlashPort, TransportPort};

use crate::staging::{ImageManager, SessionCore, StagingConfig};
use crate::verifier::ImageVerifier;

/// Fixed transport read buffer size per chunk.
const RX_CHUNK_SIZE: usize = 256;

/// Policy and target configuration injected into [`UpdateCoordinator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UpdateConfig {
    pub expected_target_id: u32,
    pub staging: StagingConfig,
}

/// Orchestrates update reception, candidate staging, advisory validation, and
/// untrusted boot handoff without ever touching trusted boot metadata.
pub struct UpdateCoordinator<'a> {
    config: UpdateConfig,
    public_key: &'a [u8],
    state: UpdateOpState,
    session: SessionCore,
    images: ImageManager,
}

impl<'a> UpdateCoordinator<'a> {
    /// Creates a new coordinator in [`UpdateOpState::Idle`].
    pub const fn new(config: UpdateConfig, public_key: &'a [u8]) -> Self {
        let images = ImageManager::new(config.staging);
        Self {
            config,
            public_key,
            state: UpdateOpState::Idle,
            session: SessionCore::new(),
            images,
        }
    }

    /// Returns the current application-level update operation state.
    pub const fn state(&self) -> UpdateOpState {
        self.state
    }

    /// Returns bytes staged so far in the current/last session.
    pub const fn bytes_received(&self) -> u32 {
        self.session.bytes_received()
    }

    /// Executes an entire OTA reception, staging, advisory verification, and
    /// untrusted handoff request preparation cycle.
    ///
    /// Returns the prepared [`UpdateRequest`] once in [`UpdateOpState::PendingBootEval`].
    /// The caller is responsible for initiating a controlled system reset.
    pub async fn run_update(
        &mut self,
        flash: &mut impl FlashPort,
        crypto: &mut impl CryptoPort,
        transport: &mut impl TransportPort,
        expected_total_bytes: u32,
    ) -> Result<UpdateRequest, UpdateError> {
        self.transition(UpdateOpState::Initiating)?;

        if let Err(err) = self
            .session
            .begin(flash, &self.images, expected_total_bytes)
        {
            self.fail();
            return Err(err);
        }

        self.transition(UpdateOpState::Receiving)?;

        let mut rx_buf = [0u8; RX_CHUNK_SIZE];
        loop {
            match transport.next_chunk(&mut rx_buf).await {
                Ok(0) => break,
                Ok(n) => {
                    self.transition(UpdateOpState::Staging)?;
                    if let Err(err) = self.session.push_bytes(flash, &self.images, &rx_buf[..n]) {
                        self.fail();
                        return Err(err);
                    }
                    self.transition(UpdateOpState::Receiving)?;
                    yield_once().await;
                }
                Err(err) => {
                    self.fail();
                    return Err(UpdateError::Transport(err));
                }
            }
        }

        self.transition(UpdateOpState::Staging)?;
        if let Err(err) = self.session.finish(flash, &self.images) {
            self.fail();
            return Err(err);
        }

        self.transition(UpdateOpState::Validating)?;
        let header = match ImageVerifier::verify_staged(
            flash,
            crypto,
            &self.config.staging,
            self.config.expected_target_id,
            expected_total_bytes,
            self.public_key,
        ) {
            Ok(h) => h,
            Err(err) => {
                self.fail();
                return Err(err);
            }
        };

        let request = UpdateRequest::activate_candidate(
            self.config.staging.staging_slot,
            header.image_size,
            header.sha256,
        );
        if let Err(err) = self.images.write_update_request(flash, &request) {
            self.fail();
            return Err(err);
        }

        self.transition(UpdateOpState::PendingBootEval)?;
        Ok(request)
    }

    fn transition(&mut self, next: UpdateOpState) -> Result<(), UpdateError> {
        if !self.state.can_transition_to(next) {
            return Err(UpdateError::InvalidStateTransition);
        }
        self.state = next;
        Ok(())
    }

    fn fail(&mut self) {
        self.state = UpdateOpState::UpdateFailed;
    }
}

/// Pure `core` cooperative yield so staging loops never starve user tasks.
async fn yield_once() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}
