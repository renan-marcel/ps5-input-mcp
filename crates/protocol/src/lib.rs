//! Shared `#![no_std]` protocol, DualSense HID state block builder, ASCII command
//! parser, and HTTP/MCP routing built on `renan-marcel/ps5-mcp-core`.
#![cfg_attr(not(feature = "std"), no_std)]

pub use ps5_mcp_core::auth;
pub use ps5_mcp_core::{PIN_LEN, PIN_LOCKOUT_MS, PIN_MAX_TRIES};

pub mod command;
pub mod http;
pub mod mcp_json;
pub mod pad;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 9096;
pub const DEFAULT_ELFLDR_PORT: u16 = 9021;

/// Maximum duration for a single blocking `PRESS`, `STICK`, or `TRIGGER` hold (ms).
pub const MAX_HOLD_MS: u32 = 10_000;
/// Minimum duration for a blocking hold (ms).
pub const MIN_HOLD_MS: u32 = 10;
/// Default tap hold duration when omitted (ms).
pub const DEFAULT_HOLD_MS: u32 = 80;
/// Safety deadman timer: auto-releases held inputs if idle for this many ms.
pub const DEADMAN_TIMEOUT_MS: u64 = 30_000;
