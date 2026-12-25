//! Platform adapters. Only this crate touches OS clipboards, keychains, and mDNS.

#[cfg(target_os = "android")]
pub mod android;
pub mod clipboard;
pub mod config;
pub mod discovery;
pub mod net;
pub mod network;
pub mod pairing;
pub mod secrets;
pub mod session;
pub mod tray_icon;

/// Application identifier shared by the Tauri bundle and data-directory helpers.
pub const APP_IDENTIFIER: &str = "io.lanclip.desktop";
pub const KEYCHAIN_SERVICE: &str = "io.lanclip.desktop";
