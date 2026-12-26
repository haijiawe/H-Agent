//! Filesystem seam and capped reads, adapted to this crate's error type.

use std::path::Path;

use crate::error::{Error, ErrorKind, Result};

use crate::util::trim_incomplete_rune;
pub(crate) use h_agent_markdown::fsio::{Entry, Fs, Meta, RealFs, MAX_FILE_BYTES};

/// Maximum bytes read from a `SKILL.md` (1 MiB), matching the Go oracle.
pub(crate) const MAX_SKILL_BYTES: usize = MAX_FILE_BYTES;
/// The single file this crate discovers.
pub(crate) const SKILL_FILE_NAME: &str = "SKILL.md";

/// Read at most `MAX_SKILL_BYTES + 1` bytes and report truncation.
///
/// The extra byte is only a sentinel: when present it is discarded together
/// with any incomplete UTF-8 rune at the cap, exactly as the Go reader does.
pub(crate) fn read_capped(fs: &dyn Fs, path: &Path) -> Result<(Vec<u8>, bool)> {
    let (data, truncated) = h_agent_markdown::fsio::read_capped(fs, path, MAX_SKILL_BYTES)
        .map_err(|err| Error::new(ErrorKind::Io, err.message()))?;
    if truncated {
        Ok((trim_incomplete_rune(&data).to_vec(), true))
    } else {
        Ok((data, false))
    }
}
