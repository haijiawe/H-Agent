//! Filesystem seam and capped reads, adapted to this crate's refusal type.

use std::path::Path;

use crate::error::{Error, ErrorKind, Result};

#[cfg(test)]
pub(crate) use h_agent_markdown::fsio::{Entry, Meta};
pub(crate) use h_agent_markdown::fsio::{Fs, RealFs, MAX_FILE_BYTES};

/// Read at most `MAX_FILE_BYTES + 1` bytes and report whether more remained.
///
/// A roster file over the cap is refused, never truncated: a truncated prompt
/// is a prompt nobody reviewed.
pub(crate) fn read_capped(fs: &dyn Fs, path: &Path) -> Result<(Vec<u8>, bool)> {
    h_agent_markdown::fsio::read_capped(fs, path, MAX_FILE_BYTES)
        .map_err(|err| Error::new(ErrorKind::Unreadable, err.message()))
}
