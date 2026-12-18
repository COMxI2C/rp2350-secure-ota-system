//! ============================================================================
//! File:        crates/platform-rp2350/src/transports/mod.rs
//! Module:      platform_rp2350::transports
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.2.0
//! Description: Platform communication adapters implementing `system_ports::TransportPort`.
//! Notes:       Requires `ota-https` feature (built over `embassy_net::Stack` + `embedded-tls`).
//! ============================================================================

pub mod http;
pub mod sntp;
