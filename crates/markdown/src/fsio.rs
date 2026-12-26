//! Filesystem access behind a seam, so every refusal branch is testable.
//!
//! Loaders read from a directory the user owns: permission errors, an
//! unreadable subdirectory and an absent root are normal states, not
//! programming errors. Production uses [`RealFs`]; tests inject a fake that
//! fails named paths so those branches are exercised on any host.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::text::{describe_io, display};

/// The largest Markdown definition a loader takes unchanged (1 MiB).
///
/// A prompt is content, not data: a file over the cap is refused by the loader,
/// never silently truncated, because a truncated prompt is a prompt nobody
/// reviewed.
pub const MAX_FILE_BYTES: usize = 1 << 20;

/// A directory entry as seen by the loader's walker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// File name, not a full path.
    pub name: String,
    /// True when the entry itself is a directory.
    pub is_dir: bool,
    /// True when the entry is a symbolic link.
    pub is_symlink: bool,
}

/// The only metadata the walkers need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    /// True when the target is a directory (symlinks are followed).
    pub is_dir: bool,
}

/// Everything a loader needs from the filesystem.
pub trait Fs {
    /// `stat`-style metadata, following symlinks.
    fn metadata(&self, path: &Path) -> io::Result<Meta>;
    /// One directory listing, unsorted.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>>;
    /// Open a file for reading.
    fn open(&self, path: &Path) -> io::Result<File>;
    /// Resolve a path to a canonical form, failing if it cannot be resolved.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }
}

/// The real, standard-library filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

impl Fs for RealFs {
    fn metadata(&self, path: &Path) -> io::Result<Meta> {
        fs::metadata(path).map(|info| Meta {
            is_dir: info.is_dir(),
        })
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for item in fs::read_dir(path)? {
            let item = item?;
            let kind = item.file_type()?;
            entries.push(Entry {
                name: item.file_name().to_string_lossy().into_owned(),
                is_dir: kind.is_dir(),
                is_symlink: kind.is_symlink(),
            });
        }
        Ok(entries)
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        File::open(path)
    }
}

/// Why a capped file read failed, with the action and path already in hand.
#[derive(Debug)]
pub struct ReadFailure {
    action: &'static str,
    path: PathBuf,
    error: io::Error,
}

impl ReadFailure {
    /// The deterministic refusal sentence: `open <path>: <reason>`.
    pub fn message(&self) -> String {
        format!(
            "{} {}: {}",
            self.action,
            display(&self.path),
            describe_io(&self.error)
        )
    }
}

/// Read at most `cap + 1` bytes and report whether more remained.
///
/// The extra byte is a sentinel only: it is never part of the returned buffer,
/// so a caller that sees `true` refuses the file instead of parsing half of it.
pub fn read_capped(fs: &dyn Fs, path: &Path, cap: usize) -> Result<(Vec<u8>, bool), ReadFailure> {
    let file = fs.open(path).map_err(|error| ReadFailure {
        action: "open",
        path: path.to_path_buf(),
        error,
    })?;
    let mut data = Vec::new();
    let mut limited = file.take(cap as u64 + 1);
    limited
        .read_to_end(&mut data)
        .map_err(|error| ReadFailure {
            action: "read",
            path: path.to_path_buf(),
            error,
        })?;
    if data.len() > cap {
        data.truncate(cap);
        Ok((data, true))
    } else {
        Ok((data, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct FakeFs {
        open_errors: Vec<(String, io::ErrorKind)>,
    }

    impl Fs for FakeFs {
        fn metadata(&self, path: &Path) -> io::Result<Meta> {
            RealFs.metadata(path)
        }

        fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
            RealFs.read_dir(path)
        }

        fn open(&self, path: &Path) -> io::Result<File> {
            let text = display(path);
            for (suffix, kind) in &self.open_errors {
                if text.ends_with(suffix) {
                    return Err(io::Error::from(*kind));
                }
            }
            RealFs.open(path)
        }
    }

    #[test]
    fn open_failure_names_the_action_path_and_reason() {
        let fs = FakeFs {
            open_errors: vec![("/x.md".to_string(), io::ErrorKind::PermissionDenied)],
        };
        let err = read_capped(&fs, Path::new("roster/x.md"), MAX_FILE_BYTES).expect_err("refuse");
        assert_eq!(err.message(), "open roster/x.md: permission denied");
    }

    #[test]
    fn a_file_past_the_cap_is_reported_as_truncated() {
        let dir = std::env::temp_dir().join(format!("h-agent-markdown-cap-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("big.md");
        let mut file = File::create(&path).expect("create file");
        file.write_all(&vec![b'x'; MAX_FILE_BYTES + 1])
            .expect("write file");
        let (data, truncated) = read_capped(&RealFs, &path, MAX_FILE_BYTES).expect("read");
        assert!(truncated);
        assert_eq!(data.len(), MAX_FILE_BYTES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_under_the_cap_is_not_reported_as_truncated() {
        let dir =
            std::env::temp_dir().join(format!("h-agent-markdown-capok-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("small.md");
        fs::write(&path, b"---\n---\nbody\n").expect("write file");
        let (data, truncated) = read_capped(&RealFs, &path, MAX_FILE_BYTES).expect("read");
        assert!(!truncated);
        assert_eq!(data, b"---\n---\nbody\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
