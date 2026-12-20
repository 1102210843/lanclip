//! Platform-independent protocol, cryptography, file rules and progress state for LanClip.

pub mod crypto;
pub mod files;
pub mod inbox;
pub mod model;
pub mod progress;
pub mod protocol;
pub mod transfer;

pub use model::*;

/// Protocol version carried by every session hello.
pub const PROTOCOL_VERSION: u16 = 1;
/// TCP port used when available. A temporary port is shown when occupied.
pub const DEFAULT_PORT: u16 = 45873;
/// Clipboard text limit in UTF-8 bytes.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// Entries per file clipboard event.
pub const MAX_FILE_ENTRIES: usize = 10_000;
/// Default inbox quota, configurable by the user.
pub const DEFAULT_INBOX_QUOTA: u64 = 20 * 1024 * 1024 * 1024;
