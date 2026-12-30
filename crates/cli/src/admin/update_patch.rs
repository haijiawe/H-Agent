//! Binary delta patches for `h-agent update`.
//!
//! A patch is a short header (`HPATCH1\n`) followed by COPY (from the running
//! binary at a byte offset) and DATA (literal bytes) operations, ending with a
//! zero tag. Chunks are content-defined with a gear hash so an insertion or a
//! shifted rebuild resynchronises quickly instead of invalidating the suffix.
//! The installer always verifies the reconstructed bytes against the release
//! checksum (and release signature when configured) before installing.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use h_agent_core::sha256_hex;

use crate::{EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

const MAGIC: &[u8; 8] = b"HPATCH1\n";
const TAG_END: u8 = 0;
const TAG_COPY: u8 = 1;
const TAG_DATA: u8 = 2;
const CHUNK_MIN: usize = 1024;
const CHUNK_MAX: usize = 16 * 1024;
const CHUNK_MASK: u64 = 0xfff;
/// Patches larger than the asset itself are rejected by size in callers; this
/// ceiling only stops absurd files from being loaded into memory.
const MAX_PATCH_BYTES: usize = 256 << 20;
const MAX_OUTPUT_BYTES: usize = 256 << 20;

fn gear_table() -> [u64; 256] {
    let mut table = [0u64; 256];
    for (index, slot) in table.iter_mut().enumerate() {
        let mut z = (index as u64).wrapping_add(0x9e3779b97f4a7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        *slot = z ^ (z >> 31);
    }
    table
}

fn chunks(data: &[u8]) -> Vec<(usize, usize)> {
    let table = gear_table();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut hash = 0u64;
    for (index, byte) in data.iter().enumerate() {
        hash = (hash << 1).wrapping_add(table[*byte as usize]);
        let len = index + 1 - start;
        if len >= CHUNK_MIN && ((hash & CHUNK_MASK) == 0 || len >= CHUNK_MAX) {
            out.push((start, len));
            start = index + 1;
            hash = 0;
        }
    }
    if start < data.len() {
        out.push((start, data.len() - start));
    }
    out
}

fn digest(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

enum Op {
    Copy { offset: u64, len: u64 },
    Data(Vec<u8>),
}

struct Builder {
    ops: Vec<Op>,
}

impl Builder {
    fn new() -> Self {
        Self { ops: Vec::new() }
    }

    fn copy(&mut self, offset: u64, len: u64) {
        if let Some(Op::Copy {
            offset: prev_offset,
            len: prev_len,
        }) = self.ops.last_mut()
        {
            if *prev_offset + *prev_len == offset {
                *prev_len += len;
                return;
            }
        }
        self.ops.push(Op::Copy { offset, len });
    }

    fn data(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Some(Op::Data(prev)) = self.ops.last_mut() {
            prev.extend_from_slice(bytes);
            return;
        }
        self.ops.push(Op::Data(bytes.to_vec()));
    }
}

/// Build a delta patch that reconstructs `new` given `old`.
pub fn create_patch(old: &[u8], new: &[u8]) -> Result<Vec<u8>, String> {
    let mut index: HashMap<String, (usize, usize)> = HashMap::new();
    for (offset, len) in chunks(old) {
        index
            .entry(digest(&old[offset..offset + len]))
            .or_insert((offset, len));
    }
    let mut builder = Builder::new();
    for (offset, len) in chunks(new) {
        let slice = &new[offset..offset + len];
        if let Some((old_offset, old_len)) = index.get(&digest(slice)) {
            builder.copy(*old_offset as u64, *old_len as u64);
            debug_assert_eq!(*old_len, len);
        } else {
            builder.data(slice);
        }
    }
    let mut patch = Vec::new();
    patch.extend_from_slice(MAGIC);
    for op in &builder.ops {
        match op {
            Op::Copy { offset, len } => {
                patch.push(TAG_COPY);
                patch.extend_from_slice(&offset.to_le_bytes());
                patch.extend_from_slice(&len.to_le_bytes());
            }
            Op::Data(bytes) => {
                patch.push(TAG_DATA);
                patch.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
                patch.extend_from_slice(bytes);
            }
        }
    }
    patch.push(TAG_END);
    if patch.len() > MAX_PATCH_BYTES {
        return Err(format!(
            "delta patch is {} bytes; limit is {MAX_PATCH_BYTES}",
            patch.len()
        ));
    }
    Ok(patch)
}

fn malformed(message: &str) -> String {
    format!("invalid update patch: {message}")
}

fn read_u64(patch: &[u8], cursor: &mut usize) -> Result<u64, String> {
    if patch.len().saturating_sub(*cursor) < 8 {
        return Err(malformed("truncated integer"));
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&patch[*cursor..*cursor + 8]);
    *cursor += 8;
    Ok(u64::from_le_bytes(raw))
}

/// Apply a patch produced by [`create_patch`] to `old`.
pub fn apply_patch(old: &[u8], patch: &[u8]) -> Result<Vec<u8>, String> {
    if patch.len() > MAX_PATCH_BYTES {
        return Err(format!(
            "update patch is {} bytes; limit is {MAX_PATCH_BYTES}",
            patch.len()
        ));
    }
    if patch.len() < MAGIC.len() || &patch[..MAGIC.len()] != MAGIC {
        return Err(malformed("bad header"));
    }
    let mut cursor = MAGIC.len();
    let mut out: Vec<u8> = Vec::new();
    loop {
        if cursor >= patch.len() {
            return Err(malformed("missing end marker"));
        }
        let tag = patch[cursor];
        cursor += 1;
        match tag {
            TAG_END => {
                if cursor != patch.len() {
                    return Err(malformed("trailing bytes after end marker"));
                }
                return Ok(out);
            }
            TAG_COPY => {
                let offset = read_u64(patch, &mut cursor)?;
                let len = read_u64(patch, &mut cursor)?;
                let offset =
                    usize::try_from(offset).map_err(|_| malformed("copy offset overflow"))?;
                let len = usize::try_from(len).map_err(|_| malformed("copy length overflow"))?;
                let end = offset
                    .checked_add(len)
                    .ok_or_else(|| malformed("copy range overflow"))?;
                if end > old.len() {
                    return Err(malformed(&format!(
                        "copy {offset}+{len} exceeds old size {}",
                        old.len()
                    )));
                }
                if out.len().saturating_add(len) > MAX_OUTPUT_BYTES {
                    return Err(format!(
                        "reconstructed binary exceeds {MAX_OUTPUT_BYTES} bytes"
                    ));
                }
                out.extend_from_slice(&old[offset..end]);
            }
            TAG_DATA => {
                let len = read_u64(patch, &mut cursor)?;
                let len = usize::try_from(len).map_err(|_| malformed("data length overflow"))?;
                if patch.len().saturating_sub(cursor) < len {
                    return Err(malformed("truncated literal block"));
                }
                if out.len().saturating_add(len) > MAX_OUTPUT_BYTES {
                    return Err(format!(
                        "reconstructed binary exceeds {MAX_OUTPUT_BYTES} bytes"
                    ));
                }
                out.extend_from_slice(&patch[cursor..cursor + len]);
                cursor += len;
            }
            other => return Err(malformed(&format!("unknown opcode {other}"))),
        }
    }
}

pub fn run_patch_command(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let (Some(old_path), Some(new_path), Some(out_path)) = (args.first(), args.get(1), args.get(2))
    else {
        let _ = writeln!(stderr, "h-agent update: patch needs <old> <new> <out>");
        return EXIT_USAGE;
    };
    if args.len() != 3 {
        let _ = writeln!(
            stderr,
            "h-agent update: patch takes exactly <old> <new> <out>"
        );
        return EXIT_USAGE;
    }
    let old = match fs::read(old_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update: cannot read {old_path}: {error}");
            return EXIT_FAILURE;
        }
    };
    let new = match fs::read(new_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update: cannot read {new_path}: {error}");
            return EXIT_FAILURE;
        }
    };
    let patch = match create_patch(&old, &new) {
        Ok(patch) => patch,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update: {error}");
            return EXIT_FAILURE;
        }
    };
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(error) = fs::create_dir_all(parent) {
                let _ = writeln!(
                    stderr,
                    "h-agent update: cannot create {}: {error}",
                    parent.display()
                );
                return EXIT_FAILURE;
            }
        }
    }
    if let Err(error) = fs::write(out_path, &patch) {
        let _ = writeln!(stderr, "h-agent update: cannot write {out_path}: {error}");
        return EXIT_FAILURE;
    }
    let _ = writeln!(
        stdout,
        "patch: {old_path} -> {new_path}: {} bytes (old {}, new {})",
        patch.len(),
        old.len(),
        new.len()
    );
    EXIT_OK
}

#[cfg(test)]
#[path = "update_patch_test.rs"]
mod tests;
