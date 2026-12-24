//! Shared `#![no_std]` protocol, DualSense HID state block builder, PIN auth guard,
//! ASCII command parser, and HTTP request/route parser used by `ps5-inputd` (PS5 payload).
#![cfg_attr(not(feature = "std"), no_std)]

pub mod auth;
pub mod command;
pub mod http;
pub mod mcp_json;
pub mod pad;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 9096;
pub const DEFAULT_ELFLDR_PORT: u16 = 9021;

pub const PIN_LEN: usize = 6;
pub const PIN_MAX_TRIES: u32 = 5;
pub const PIN_LOCKOUT_MS: u64 = 30_000;

/// Maximum duration for a single blocking `PRESS`, `STICK`, or `TRIGGER` hold (ms).
pub const MAX_HOLD_MS: u32 = 10_000;
/// Minimum duration for a blocking hold (ms).
pub const MIN_HOLD_MS: u32 = 10;
/// Default tap hold duration when omitted (ms).
pub const DEFAULT_HOLD_MS: u32 = 80;
/// Safety deadman timer: auto-releases held inputs if idle for this many ms.
pub const DEADMAN_TIMEOUT_MS: u64 = 30_000;
