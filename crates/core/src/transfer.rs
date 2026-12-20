//! Transfer helpers that need to be shared by the app and tests.

use crate::model::{FileKind, FileManifest};

/// Number of file payloads (directories are recreated from the manifest and need no chunks).
pub fn file_payload_count(manifest: &FileManifest) -> u32 {
    manifest
        .entries
        .iter()
        .filter(|e| matches!(e.kind, FileKind::File { .. }))
        .count() as u32
}

/// Acknowledgement bytes are cumulative across every file in a manifest.
pub fn clamp_progress(done: u64, total: u64) -> u64 {
    done.min(total)
}
