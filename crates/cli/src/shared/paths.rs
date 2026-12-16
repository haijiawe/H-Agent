//! Shared path resolution for CLI commands.

use std::path::PathBuf;

/// The configured data directory, with an empty value meaning the current
/// directory.
pub(crate) fn configured_dir(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(trimmed)
    }
}
