//! The append-only event log.
//!
//! A session is a file. Every reader reconstructs state by replaying it, so
//! this module owns the two things replay cannot recover on its own: sequence
//! assignment (dense, one writer at a time) and crash repair (a torn final
//! line is truncated away before the file is opened for append again).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h_agent_core::event::FORMAT_VERSION;
use h_agent_core::{Error, ErrorKind, Event, Result};

/// How often the store calls `fsync`.
///
/// `sync_every <= 1` means every append: nothing is ever exposed to a device
/// crash except the line being written. A larger value groups the flushes, and
/// the guarantee becomes "durable before the turn is reported complete" rather
/// than "durable before `append` returns". Two costs disappear with it: the
/// device flush latency per event (measured 220-290 µs on this machine's NVMe)
/// and a wake-up of the filesystem journal per event.
///
/// What a grouped log still guarantees:
///
/// - **A process crash loses nothing.** Bytes accepted by `write` live in the
///   page cache, survive the process, and are visible to any reader that opens
///   the file. Only the device loses them.
/// - **A completed turn is on the device.** The agent calls
///   [`Store::sync`] after the turn's last record (`turn/end`), so a power cut
///   cannot take back a turn the operator was told about.
///
/// What it no longer guarantees: a power cut, a bug check or a kernel panic
/// can drop the records of a turn that had not finished, plus at most the last
/// [`SYNC_INTERVAL_MS`] of a long turn. Those turns were never reported as
/// complete, so no reader is told something false; the log is shorter, not
/// wrong.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub sync_every: usize,
    pub no_fsync: bool,
}

/// The shipped policy: one flush per 64 records, or after 200 ms of a turn,
/// whichever comes first. Chosen from the measured numbers (see the bench:
/// `session_append_fsync` against `session_append_grouped`): 64 keeps a long
/// tool-driven turn to a handful of flushes, and the interval bounds how much
/// of an unfinished turn a power cut can take.
pub const DEFAULT_SYNC_EVERY: usize = 64;

/// How long a pending record may wait for a companion before it is flushed on
/// its own. Only checked when another append arrives — there is no timer
/// thread — so the hard guarantee is the turn-end [`Store::sync`], and this is
/// the bound for a turn that keeps writing.
pub const SYNC_INTERVAL_MS: u64 = 200;

impl Default for Options {
    fn default() -> Self {
        Options {
            sync_every: DEFAULT_SYNC_EVERY,
            no_fsync: false,
        }
    }
}

impl Options {
    /// Flush after every append. For callers that must not lose an unfinished
    /// record to a device failure, such as a bulk import that a restart resumes
    /// from a byte offset.
    pub fn every_append() -> Options {
        Options {
            sync_every: 1,
            no_fsync: false,
        }
    }
}

/// The policy this process resolved at startup.
///
/// The store is opened in a dozen places — CLI verbs, the HTTP routes, the goal
/// fence — and none of them holds the `Config`. Threading it down would add an
/// argument to ten functions to move one value that cannot differ per caller:
/// one process has one operator, so one policy. `set_policy` runs once in
/// wiring; every later open asks [`configured`].
static POLICY: OnceLock<Options> = OnceLock::new();

/// Adopt `options` for every `Store` opened after this call.
///
/// Returns false when a policy was already set. First writer wins on purpose: a
/// test that opened a store before wiring ran keeps the built-in default rather
/// than changing behaviour halfway through.
pub fn set_policy(options: Options) -> bool {
    POLICY.set(options).is_ok()
}

/// The policy in force, which is the built-in grouped one until wiring says
/// otherwise.
pub fn configured() -> Options {
    POLICY.get().copied().unwrap_or_default()
}

/// Map the operator's `store.fsync` choice onto a policy.
///
/// `turn` is the default and means "durable when the turn is reported
/// complete"; `every` buys a device flush per record at roughly a fifteenth of
/// the append throughput (bench: `session_append_shipped`).
pub fn policy_for_fsync(every: bool) -> Options {
    if every {
        Options::every_append()
    } else {
        Options::default()
    }
}

struct Inner {
    file: Option<File>,
    path: PathBuf,
    seq: u64,
    /// Byte offset just past the last complete record this handle has seen.
    /// `append` compares it with the file length under the sidecar lock, so a
    /// cached handle notices another process's write without a full scan.
    known_len: u64,
    /// The writer state's generation when this handle last saw the file.
    seen_generation: u64,
    pending: usize,
    options: Options,
    /// When the last `sync_data` returned. Only read when the policy groups
    /// flushes; `append` compares it against [`SYNC_INTERVAL_MS`].
    last_sync: Instant,
    /// Reused for every encoded record. One session writes one file, so the
    /// buffer never needs to grow past the largest event and stops the encoder
    /// from allocating per append.
    line: Vec<u8>,
    /// A `write_all` returned an error after possibly writing some bytes. The
    /// handle refuses further appends: appending a whole new line behind the
    /// partial one would corrupt the middle of the log instead of its tail.
    /// Reopening the store rescans and truncates the partial tail.
    broken: bool,
}

/// The cross-process lock handle for one log, shared by every `Store` in this
/// process that opens the same path.
///
/// H-04 used to take and release this file lock on **every** append. That is
/// correct and costs a Windows lock/unlock syscall per event; the benchmark
/// measured 89k -> 9k events/s. Holding it for the lifetime of the writer is
/// what the Go tree did: one process writes a session, readers never lock, and
/// a second writer gets a clear `Conflict` instead of silently interleaving.
struct SharedWriter {
    file: File,
    state: Mutex<WriterState>,
}

#[derive(Default)]
struct WriterState {
    /// True once this process holds `file`'s lock. The state mutex is held for
    /// the whole append, so two `Store` handles in one process serialize on it
    /// instead of fighting over the same file handle.
    held: bool,
    /// Bumped after every successful append or exclusive transaction. A `Store`
    /// whose `seen_generation` is behind must rescan before assigning seq; a
    /// matching one knows the file has not changed since its last write.
    generation: u64,
}

/// `Path -> Weak<SharedWriter>`: a writer is dropped (and its file lock
/// released) when the last `Store` for that path goes away. A strong map would
/// keep the lock alive for the life of the process.
static WRITERS: OnceLock<Mutex<HashMap<PathBuf, Weak<SharedWriter>>>> = OnceLock::new();

/// An exclusive cross-process write guard for a session log.
///
/// The lock lives on a sidecar file (`<log>.lock`), not on the log itself:
/// Windows file locks are mandatory, and locking the log would deny readers
/// while an append is in flight. The guard keeps the process-wide writer state
/// mutex and marks this handle as holding it, so `append` from this handle does
/// not try to take the state mutex again.
pub struct StoreLock<'a> {
    store: &'a Store,
    _state: MutexGuard<'a, WriterState>,
}

impl Drop for StoreLock<'_> {
    fn drop(&mut self) {
        self.store.external_lock.store(false, Ordering::Release);
        // Any append performed under this guard changed the log. Bump the
        // generation so other handles rescan before their next seq.
        self._state.generation = self._state.generation.wrapping_add(1);
    }
}

/// An open session log. All methods take `&self` and serialise on one mutex:
/// two writers appending at once is the case where "dense seq" is decided.
pub struct Store {
    inner: Mutex<Inner>,
    external_lock: AtomicBool,
    writer: Arc<SharedWriter>,
}

impl Store {
    /// Open (or create) `path` without changing its bytes.
    ///
    /// Opening is a read operation: a torn final line is left in place for a
    /// writer to repair under the exclusive lock on its first append. A v2 log
    /// is someone else's truth; neither a reader nor a writer may shorten it.
    ///
    /// Only the tail is examined here, so a damaged line in the middle does not
    /// turn every open into a full scan. Readers surface the damage when they
    /// reach it; writers run `scan_for_write` under the lock before appending
    /// or repairing anything, which refuses malformed complete lines and any
    /// unsupported version anywhere in the file.
    pub fn open(path: impl AsRef<Path>, options: Options) -> Result<Store> {
        let path = path.as_ref().to_path_buf();
        let writer = shared_writer(&path)?;
        let state = writer
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (seq, good) = scan_log(&path)?;
        // `good` is the byte boundary of the last complete record; a torn tail
        // leaves `good < size` so the first writer append knows it must repair.
        let known_len = good.unwrap_or(0);
        let seen_generation = state.generation;
        drop(state);
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)?;
        // Session logs contain prompts, tool output and paths. On a shared Unix
        // host the default umask can make that group- or world-readable; pin the
        // file to the owner. Windows has no equivalent mode bits.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Store {
            inner: Mutex::new(Inner {
                file: Some(file),
                path,
                seq,
                known_len,
                seen_generation,
                pending: 0,
                options,
                last_sync: Instant::now(),
                line: Vec::new(),
                broken: false,
            }),
            external_lock: AtomicBool::new(false),
            writer,
        })
    }

    /// Append one record and return the sequence number assigned to it.
    ///
    /// The caller's `v`, `seq`, `ts` (when zero) and `id` (when empty) are
    /// overwritten: the log is the only place identity and order exist, and a
    /// caller that supplies them could supply them wrongly.
    pub fn append(&self, event: &Event) -> Result<u64> {
        self.with_writer(|inner| self.append_to(inner, event))
    }

    /// Append several records as one encoded write: either every line reaches
    /// the file in one `write_all`, or none of them is exposed as a complete
    /// record (a failed write is truncated back to the previous length).
    ///
    /// Used for log moves that need two rows to mean one operation (for
    /// example moving a queued message from `next-turn` to `next-step`).
    pub fn append_many(&self, events: &[Event]) -> Result<Vec<u64>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        self.with_writer(|inner| self.append_many_to(inner, events))
    }

    /// Serialize one write through the process-wide writer state and this
    /// handle's mutex, take the OS lock once, and bump the shared generation
    /// after any attempt that reached the write path.
    fn with_writer<T>(&self, write: impl FnOnce(&mut Inner) -> Result<T>) -> Result<T> {
        if self.external_lock.load(Ordering::Acquire) {
            // `lock_exclusive` already holds the process-wide writer state and
            // the sidecar lock. Re-taking either here would deadlock.
            let mut inner = self.lock();
            return write(&mut inner);
        }

        // Process-wide writer state first, this handle's mutex second. Every
        // append in the process shares the state mutex, so two `Store` handles
        // cannot assign the same seq; the OS lock is taken once and held until
        // the last `Store` for this path drops.
        let mut state = self
            .writer
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut inner = self.lock();
        let mut just_acquired = false;
        if !state.held {
            self.writer.file.try_lock().map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => Error::new(
                    ErrorKind::Conflict,
                    format!(
                        "store: {} is being written by another process; \
                         close that writer before appending",
                        inner.path.display()
                    ),
                ),
                std::fs::TryLockError::Error(error) => Error::new(
                    ErrorKind::Io,
                    format!("store: could not acquire write lock: {error}"),
                ),
            })?;
            state.held = true;
            just_acquired = true;
        }
        // While this process holds the OS lock, no other process can have
        // grown the file. Only a first acquisition or another same-process
        // handle's append (generation mismatch) needs a rescan. This is what
        // removes the per-event metadata scan from the batch path.
        if just_acquired || inner.seen_generation != state.generation {
            refresh_locked(&mut inner)?;
        }
        let result = write(&mut inner);
        // Bump after *any* attempt that reached the write path. A failed
        // `sync_data` can leave a complete line on disk while returning an
        // error, and a failed `write_all` can leave bytes behind; either way
        // other handles must rescan rather than trust their cached seq.
        state.generation = state.generation.wrapping_add(1);
        inner.seen_generation = state.generation;
        result
    }

    fn append_many_to(&self, inner: &mut Inner, events: &[Event]) -> Result<Vec<u64>> {
        if inner.broken {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!(
                    "store: {} has an incomplete append; reopen it before writing more",
                    inner.path.display()
                ),
            ));
        }
        let path = inner.path.clone();
        let Inner {
            file,
            seq,
            known_len,
            pending,
            options,
            last_sync,
            broken,
            ..
        } = inner;
        let file = file
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Conflict, "store: append after close"))?;

        let mut batch = Vec::new();
        let mut encoded = Vec::new();
        let mut seqs = Vec::with_capacity(events.len());
        let mut cursor = *seq;
        for event in events {
            let assigned_seq = cursor + 1;
            let ts = if event.ts == 0 {
                now_millis()?
            } else {
                event.ts
            };
            let generated;
            let id = if event.id.is_empty() {
                generated = h_agent_core::new_id()?;
                generated.as_str()
            } else {
                event.id.as_str()
            };
            crate::log::validate::event(event)?;
            let record = h_agent_core::event::RecordRef {
                v: FORMAT_VERSION,
                seq: assigned_seq,
                id,
                ts,
                session: &event.session,
                turn: event.turn,
                step: event.step,
                typ: &event.typ,
                payload: event.payload.as_ref(),
            };
            record.validate()?;
            record.write_into(&mut encoded)?;
            batch.extend_from_slice(&encoded);
            batch.push(b'\n');
            seqs.push(assigned_seq);
            cursor = assigned_seq;
        }
        if let Err(error) = file.write_all(&batch) {
            *broken = true;
            let _ = file.set_len(*known_len);
            let _ = truncate_log(&path, *known_len);
            return Err(error.into());
        }
        *seq = cursor;
        *known_len += batch.len() as u64;
        *pending += events.len();

        let due_by_count = options.sync_every <= 1 || *pending >= options.sync_every;
        let due_by_time = options.sync_every > 1
            && *pending > 0
            && last_sync.elapsed() >= Duration::from_millis(SYNC_INTERVAL_MS);
        if !options.no_fsync && (due_by_count || due_by_time) {
            if let Err(error) = confirm_sync(file, &path, cursor) {
                *broken = true;
                return Err(error);
            }
            *pending = 0;
            *last_sync = Instant::now();
        }
        Ok(seqs)
    }

    fn append_to(&self, inner: &mut Inner, event: &Event) -> Result<u64> {
        if inner.broken {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!(
                    "store: {} has an incomplete append; reopen it before writing more",
                    inner.path.display()
                ),
            ));
        }
        let path = inner.path.clone();
        let Inner {
            file,
            seq,
            known_len,
            pending,
            options,
            last_sync,
            line,
            broken,
            ..
        } = &mut *inner;
        let file = file
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Conflict, "store: append after close"))?;

        // The envelope is assigned here, on borrowed fields: cloning the event
        // to stamp four members cost more than writing them did.
        let assigned_seq = *seq + 1;
        let ts = if event.ts == 0 {
            now_millis()?
        } else {
            event.ts
        };
        let id = if event.id.is_empty() {
            std::borrow::Cow::Owned(h_agent_core::new_id()?)
        } else {
            std::borrow::Cow::Borrowed(event.id.as_str())
        };
        crate::log::validate::event(event)?;
        let record = h_agent_core::event::RecordRef {
            v: FORMAT_VERSION,
            seq: assigned_seq,
            id: &id,
            ts,
            session: &event.session,
            turn: event.turn,
            step: event.step,
            typ: &event.typ,
            payload: event.payload.as_ref(),
        };
        record.validate()?;
        record.write_into(line)?;
        // One write per record, newline included: the old path issued a second
        // `write_all` for this byte, and that syscall is a measurable share of
        // the no-fsync append path on a 4 KiB record.
        line.push(b'\n');
        if let Err(error) = file.write_all(line) {
            // `write_all` may have written a prefix before failing. Truncate
            // back to the last complete record when the platform allows it
            // (an append-mode handle cannot `set_len` on Windows), and in every
            // case stop this handle from appending behind the partial bytes.
            *broken = true;
            let _ = file.set_len(*known_len);
            let _ = truncate_log(&path, *known_len);
            return Err(error.into());
        }
        // Advance the counter only after the bytes are in the file: a failed
        // write that still bumped `seq` would leave a hole in the log.
        *seq = assigned_seq;
        *known_len += line.len() as u64;
        *pending += 1;

        // Two flush triggers, one condition. `sync_every <= 1` keeps the old
        // every-append behaviour and is checked first so a caller that asked
        // for durability never waits on the clock. Otherwise the count decides
        // in a burst and the interval decides in a turn that trickles.
        let due_by_count = options.sync_every <= 1 || *pending >= options.sync_every;
        let due_by_time = options.sync_every > 1
            && *pending > 0
            && last_sync.elapsed() >= Duration::from_millis(SYNC_INTERVAL_MS);
        if !options.no_fsync && (due_by_count || due_by_time) {
            if let Err(error) = confirm_sync(file, &path, record.seq) {
                *broken = true;
                return Err(error);
            }
            *pending = 0;
            *last_sync = Instant::now();
        }
        Ok(record.seq)
    }

    /// Call `f` for every record whose `seq` is at least `after_seq`.
    ///
    /// Reading and appending share the mutex, so a reader never observes the
    /// half-written line an appender is in the middle of emitting.
    pub fn read_from<F>(&self, after_seq: u64, mut f: F) -> Result<()>
    where
        F: FnMut(&Event) -> Result<()>,
    {
        let mut inner = self.lock();
        let file = inner
            .file
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Conflict, "store: read after close"))?;
        file.seek(SeekFrom::Start(0))?;
        // Line-at-a-time: the old implementation read the whole file into one
        // Vec before parsing and held every Event (and its payload) alive for
        // the caller. The callback only needs one record at a time, so this is
        // the same rule with bounded memory.
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            // A record without its newline is not a record: another process may
            // be midway through the append, or the file was torn.
            if line.last() != Some(&b'\n') {
                break;
            }
            line.pop();
            let Some(event) = parse_record(&line)? else {
                continue;
            };
            if event.seq >= after_seq {
                f(&event)?;
            }
        }
        Ok(())
    }

    /// Call `f` for every record stored at or after byte `offset`, and return
    /// the offset just past the last complete line consumed.
    ///
    /// `read_from` re-reads and re-parses the whole file. A resident process
    /// that folds the log once per turn needs only the tail, and at 100k events
    /// the difference is 1.8 s of work before the first byte reaches the model.
    ///
    /// A trailing partial line is **not** consumed: either another process is
    /// midway through its own append, or the file was torn and the next `open`
    /// will repair it. Returning the position before it is what lets the next
    /// call pick the line up whole instead of failing on half a record.
    pub fn read_after<F>(&self, offset: u64, mut f: F) -> Result<u64>
    where
        F: FnMut(&Event) -> Result<()>,
    {
        let mut inner = self.lock();
        let file = inner
            .file
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Conflict, "store: read after close"))?;
        let end = file.metadata()?.len();
        if end <= offset {
            return Ok(offset);
        }
        // Reads seek; writes do not care where the cursor is, because the file
        // is opened `append(true)` and every write goes to the end regardless.
        file.seek(SeekFrom::Start(offset))?;
        // `take` freezes the byte range visible to this read. A writer in
        // another process may append while we read; those bytes belong to the
        // next cursor, not this one.
        let mut reader = BufReader::new(file).take(end - offset);
        let mut line = Vec::new();
        let mut position = offset;
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            // Leave a trailing partial line for the next call. It is either an
            // in-flight append or a torn tail that `open` will repair.
            if line.last() != Some(&b'\n') {
                break;
            }
            position += read as u64;
            line.pop();
            let Some(event) = parse_record(&line)? else {
                continue;
            };
            f(&event)?;
        }
        Ok(position)
    }

    /// Byte position just past the last complete line.
    ///
    /// A trailing partial line is not a record, so the cursor stays before it
    /// and the next [`Store::read_after`] can pick it up whole once the writer
    /// finishes. This is a bounded backward scan, not a replay: it only looks
    /// for the last `\n` in the file.
    pub fn tail_offset(&self) -> Result<u64> {
        let mut inner = self.lock();
        let file = inner
            .file
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Conflict, "store: read after close"))?;
        let len = file.metadata()?.len();
        if len == 0 {
            return Ok(0);
        }

        // The common case is a complete final newline; one byte is enough.
        let mut last = [0u8; 1];
        file.seek(SeekFrom::Start(len - 1))?;
        file.read_exact(&mut last)?;
        if last[0] == b'\n' {
            return Ok(len);
        }

        let mut end = len;
        let mut buf = [0u8; 4096];
        while end > 0 {
            let start = end.saturating_sub(buf.len() as u64);
            let want = (end - start) as usize;
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut buf[..want])?;
            for i in (0..want).rev() {
                if buf[i] == b'\n' {
                    return Ok(start + i as u64 + 1);
                }
            }
            end = start;
        }
        Ok(0)
    }

    pub fn last_seq(&self) -> u64 {
        self.lock().seq
    }

    /// Take the cross-process write lock and refresh this handle's view of the
    /// log. The returned guard must be held across the whole read-decide-write
    /// sequence (goal CAS, for example); [`Store::append`] will not try to take
    /// the same lock again while the guard is alive.
    ///
    /// This blocks until another process releases its writer. Use it for a short
    /// read-decide-write transaction, not for a long-lived writer: a normal
    /// `Store` holds the lock for its lifetime after its first append.
    pub fn lock_exclusive(&self) -> Result<StoreLock<'_>> {
        self.exclusive(true)
    }

    /// Like [`Store::lock_exclusive`], but refuses immediately with `Conflict`
    /// when another process holds the writer, instead of waiting for it to
    /// finish. Used for short read-decide-write transactions that have a live
    /// alternative (for example, steering a running child's inbox).
    pub fn try_lock_exclusive(&self) -> Result<StoreLock<'_>> {
        self.exclusive(false)
    }

    fn exclusive(&self, wait: bool) -> Result<StoreLock<'_>> {
        let mut state = self
            .writer
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Writer state first, handle mutex second — the same order `append` uses.
        if !state.held {
            if wait {
                self.writer.file.lock().map_err(|error| {
                    Error::new(
                        ErrorKind::Conflict,
                        format!(
                            "store: could not lock {}: {error}; another process may be writing this session",
                            sidecar_path(&self.path()).display()
                        ),
                    )
                })?;
            } else {
                match self.writer.file.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => {
                        return Err(Error::new(
                            ErrorKind::Conflict,
                            format!(
                                "store: {} is being written by another process",
                                sidecar_path(&self.path()).display()
                            ),
                        ))
                    }
                    Err(std::fs::TryLockError::Error(error)) => {
                        return Err(Error::new(
                            ErrorKind::Conflict,
                            format!(
                                "store: could not lock {}: {error}; another process may be writing this session",
                                sidecar_path(&self.path()).display()
                            ),
                        ))
                    }
                }
            }
            state.held = true;
        }
        let mut inner = self.lock();
        if self.external_lock.load(Ordering::Acquire) {
            return Err(Error::new(
                ErrorKind::Conflict,
                "store: this handle already holds the exclusive write lock",
            ));
        }
        self.external_lock.store(true, Ordering::Release);
        if let Err(error) = refresh_locked(&mut inner) {
            self.external_lock.store(false, Ordering::Release);
            return Err(error);
        }
        drop(inner);
        Ok(StoreLock {
            store: self,
            _state: state,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.lock().path.clone()
    }

    /// Force the pending batch to disk. Safe to call when nothing is pending.
    ///
    /// This is the durability edge of the grouped policy: the agent calls it
    /// after the turn's last record, so "the turn is finished" and "the turn is
    /// on the device" become the same instant. A caller that reports a result
    /// to a user or another process should sync first.
    pub fn sync(&self) -> Result<()> {
        let mut inner = self.lock();
        let seq = inner.seq;
        let path = inner.path.clone();
        let pending = inner.pending;
        let no_fsync = inner.options.no_fsync;
        let Some(file) = inner.file.as_mut() else {
            // Closing is a flush point; a later sync has nothing to do and
            // should not turn ordinary teardown into an error.
            return Ok(());
        };
        if pending == 0 && !no_fsync {
            return Ok(());
        }
        confirm_sync(file, &path, seq)?;
        inner.pending = 0;
        inner.last_sync = Instant::now();
        Ok(())
    }

    /// Flush and close. Idempotent: a second close is a no-op, so teardown code
    /// may close defensively without carrying a flag.
    pub fn close(&self) -> Result<()> {
        let mut inner = self.lock();
        let seq = inner.seq;
        let path = inner.path.clone();
        let Some(handle) = inner.file.take() else {
            return Ok(());
        };
        if !inner.options.no_fsync {
            if let Err(error) = confirm_sync(&handle, &path, seq) {
                // Keep the handle so a caller that verified the record and
                // chose to retry the flush still can; the error itself says
                // the durability of `seq` is not yet confirmed.
                inner.file = Some(handle);
                return Err(error);
            }
            inner.last_sync = Instant::now();
        }
        inner.pending = 0;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A poisoned mutex means another thread panicked mid-operation. The
        // on-disk format is still the truth, so recover the guard rather than
        // turning every later call into a panic of its own.
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// A flush failed after bytes were written. The record exists in the file, so
/// the outcome is not "nothing happened"; say which seq is uncertain and tell
/// the caller to verify before retrying instead of inviting a duplicate write.
fn sync_uncertain(path: &Path, seq: u64, error: std::io::Error) -> Error {
    Error::new(
        ErrorKind::Io,
        format!(
            "store: records through seq {seq} were written to {} but their durability could not be confirmed: {error}; do not retry blindly — reopen the log and verify seq {seq} before writing or re-sending anything",
            path.display()
        ),
    )
    .with_source(error)
}

fn confirm_sync(file: &File, path: &Path, seq: u64) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_SYNC.with(|flag| flag.replace(false)) {
        return Err(sync_uncertain(
            path,
            seq,
            std::io::Error::other("injected sync failure"),
        ));
    }
    file.sync_data()
        .map_err(|error| sync_uncertain(path, seq, error))
}

#[cfg(test)]
thread_local! {
    /// Lets a unit test turn the next durability flush into a failure without
    /// changing the production API or the on-disk format.
    static FAIL_NEXT_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Parse one complete log line (newline already removed), skipping blank lines.
///
/// UTF-8 and JSON errors keep the same kind and wording the line-oriented
/// readers used before; only the allocation shape changed.
fn parse_record(line: &[u8]) -> Result<Option<Event>> {
    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(None);
    }
    let text = std::str::from_utf8(line)
        .map_err(|e| Error::new(ErrorKind::Json, format!("store: log is not UTF-8: {e}")))?;
    Ok(Some(Event::parse_line(text.trim())?))
}

/// Feed every complete record to `visit`, one at a time, refusing the whole
/// file when a record carries a version this build does not understand.
///
/// Two rules are deliberately different from a plain JSON scan:
///
/// - A trailing line without `\n` is torn, not a record. It is ignored so a
///   reader never applies half an append.
/// - A syntactically valid object without a recognised `v` is an unknown
///   version, not "foreign data". The freeze in `docs/contracts/events-v1.md`
///   says an unknown version is an error and the whole file must be refused.
///
/// Malformed JSON (a torn or foreign line) is skipped: the type is data, but a
/// version is a contract. Payload members are not validated here; callers that
/// need an [`Event`] use `Event::from_value`.
///
/// The scan deliberately cannot stop early. A record a caller does not need may
/// still carry an unknown version, and refusing to read the rest of the file
/// would turn a version error into a partial success. Callers that only need a
/// window keep their own bounded buffer instead of stopping the reader.
pub fn visit_values<F>(path: impl AsRef<Path>, mut visit: F) -> Result<()>
where
    F: FnMut(serde_json::Value) -> Result<()>,
{
    let path = path.as_ref();
    let mut reader = BufReader::new(File::open(path)?);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = reader.read_until(b'\n', &mut raw)?;
        if read == 0 {
            break;
        }
        if raw.last() != Some(&b'\n') {
            break;
        }
        let text = std::str::from_utf8(&raw).map_err(|error| {
            Error::new(ErrorKind::Json, format!("store: log is not UTF-8: {error}"))
        })?;
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => continue,
        };
        validate_record_version(&value, Some(path))?;
        visit(value)?;
    }
    Ok(())
}

/// The values whose `seq` is greater than `after`, in file order, stopping
/// after `limit` of them. The whole file is still scanned so a later record
/// cannot hide an unknown version; only the returned window is held in memory.
pub fn read_values_after(
    path: impl AsRef<Path>,
    after: u64,
    limit: usize,
) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    visit_values(path, |value| {
        if out.len() < limit {
            let seq = value.get("seq").and_then(serde_json::Value::as_u64);
            if seq.is_some_and(|seq| seq > after) {
                out.push(value);
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// The last `limit` values whose `seq` is less than `before`, in file order.
/// Memory is bounded by `limit`, not by the log.
pub fn read_values_before(
    path: impl AsRef<Path>,
    before: u64,
    limit: usize,
) -> Result<Vec<serde_json::Value>> {
    let mut out: std::collections::VecDeque<serde_json::Value> =
        std::collections::VecDeque::with_capacity(limit.min(1024));
    visit_values(path, |value| {
        if limit > 0 {
            let seq = value.get("seq").and_then(serde_json::Value::as_u64);
            if seq.is_some_and(|seq| seq < before) {
                if out.len() == limit {
                    out.pop_front();
                }
                out.push_back(value);
            }
        }
        Ok(())
    })?;
    Ok(out.into())
}

/// A cursor over a growing log, for a resident reader such as the WebSocket
/// tail. Unlike [`visit_values`], each call reads only bytes after the last
/// complete line, so a 25 ms poll does not re-parse the whole session.
pub struct Tail {
    file: File,
    path: PathBuf,
}

impl Tail {
    pub fn open(path: impl AsRef<Path>) -> Result<Tail> {
        let path = path.as_ref().to_path_buf();
        Ok(Tail {
            file: File::open(&path)?,
            path,
        })
    }

    /// Read records starting at `offset` and return the offset just past the
    /// last complete line. A trailing partial line is left for the next call.
    pub fn read_after(&mut self, offset: u64) -> Result<(Vec<serde_json::Value>, u64)> {
        let mut end = self.file.metadata()?.len();
        // A rotated or truncated log is not a tail any more. Start over rather
        // than seek past EOF and silently stop delivering events.
        let mut start_offset = offset;
        if end < start_offset {
            self.file = File::open(&self.path)?;
            start_offset = 0;
            end = self.file.metadata()?.len();
        }
        if end <= start_offset {
            return Ok((Vec::new(), start_offset));
        }
        self.file.seek(SeekFrom::Start(start_offset))?;
        let mut data = Vec::new();
        std::io::Read::by_ref(&mut self.file)
            .take(end - start_offset)
            .read_to_end(&mut data)?;

        let mut values = Vec::new();
        let mut position = start_offset;
        let mut start = 0usize;
        while let Some(relative) = data[start..].iter().position(|&byte| byte == b'\n') {
            let stop = start + relative;
            let text = &data[start..stop];
            start = stop + 1;
            position = start_offset + start as u64;
            if text.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue;
            }
            let line = std::str::from_utf8(text).map_err(|error| {
                Error::new(ErrorKind::Json, format!("store: log is not UTF-8: {error}"))
            })?;
            // A syntactically broken line is skipped: it was never a complete
            // record, and the next full scan will truncate it as a torn tail.
            // A *version* mismatch is different and must refuse the whole file
            // (see `validate_record_version` below): skipping a newer record would silently
            // change what this build believes the session did.
            let value: serde_json::Value = match serde_json::from_str(line.trim()) {
                Ok(value) => value,
                Err(_) => continue,
            };
            validate_record_version(&value, None)?;
            values.push(value);
        }
        Ok((values, position))
    }
}

/// How much of the end of the log the tail scan reads on its first attempt.
/// A record can be larger (payloads are unbounded), so the window doubles until
/// it holds a whole line.
const TAIL_WINDOW: u64 = 64 * 1024;

/// Result of the open-time scan: `(last_seq, byte offset after the last
/// complete record)`. A missing file is `(0, None)` and is created by the
/// caller; a file that exists but has no complete record is `(0, Some(0))`.
///
/// The scan starts at the end. Opening a 40 MiB log used to parse every record
/// into a `Value` to learn two numbers the last line already carries; that was
/// 40 ms per open on this machine, paid by every CLI command and by every HTTP
/// write that opens a store. The tail answers the same question: the last
/// complete record holds the highest `seq` (the numbers are dense and append
/// only), and everything after it is blank or torn.
///
/// The front scan remains for the case the tail cannot answer - a file whose
/// last complete record is itself unreadable. That is a damaged file, and a
/// byte-by-byte walk is the only honest way to find its last good prefix.
fn scan_log(path: &Path) -> Result<(u64, Option<u64>)> {
    match scan_tail(path)? {
        Some((last_seq, good)) => Ok((last_seq, Some(good))),
        None => scan_from_the_front(path),
    }
}

fn grow_window(window: u64, size: u64) -> u64 {
    window.saturating_mul(2).min(size)
}

/// `Some((last_seq, good))` when the end of the file settles the question,
/// `None` when the caller must walk the whole file.
fn scan_tail(path: &Path) -> Result<Option<(u64, u64)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        // A missing file is the caller's to create; the front scan says so.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let size = file.metadata()?.len();
    if size == 0 {
        return Ok(Some((0, 0)));
    }

    let mut window = TAIL_WINDOW;
    'window: loop {
        let start = size.saturating_sub(window);
        let mut buf = vec![0u8; (size - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf)?;

        // A record without its newline is a torn write; the good prefix stops
        // at the last newline, and everything past it is what `open` truncates.
        let region_end = if buf.last() == Some(&b'\n') {
            size
        } else if let Some(index) = buf.iter().rposition(|&byte| byte == b'\n') {
            start + index as u64 + 1
        } else if start > 0 {
            window = grow_window(window, size);
            continue 'window;
        } else {
            // One unterminated line and nothing else: nothing to salvage here.
            return Ok(None);
        };

        let body = &buf[..(region_end - start) as usize];
        let mut end = body.len();
        loop {
            if end == 0 {
                if start > 0 {
                    window = grow_window(window, size);
                    continue 'window;
                }
                // Blank lines all the way down: a valid, empty prefix.
                return Ok(Some((0, region_end)));
            }
            let line_end = end - 1;
            let line_start = body[..line_end]
                .iter()
                .rposition(|&byte| byte == b'\n')
                .map_or(0, |index| index + 1);
            let line = &body[line_start..line_end];
            if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                end = line_start;
                continue;
            }
            if line_start == 0 && start > 0 {
                // The record starts before the window; read more of it.
                window = grow_window(window, size);
                continue 'window;
            }
            let Ok(text) = std::str::from_utf8(line) else {
                return Ok(None);
            };
            return match scan_line(path, text.trim())? {
                Some(seq) => Ok(Some((seq, region_end))),
                None => Ok(None),
            };
        }
    }
}

/// The envelope checks every scan has always made, on one line. `Ok(None)`
/// means "the valid prefix ends before this line"; an unsupported version is
/// an error, because it must be refused before anything is truncated.
/// Refuse a record whose envelope version this build does not read. `path` is
/// named in the error when the caller has one; tail scans report the offset
/// only.
pub(super) fn validate_record_version(
    value: &serde_json::Value,
    path: Option<&Path>,
) -> Result<()> {
    let location = path
        .map(|path| format!(" in {}", path.display()))
        .unwrap_or_default();
    match value.get("v").and_then(serde_json::Value::as_u64) {
        Some(v) if v == FORMAT_VERSION as u64 => Ok(()),
        Some(v) => Err(Error::new(
            ErrorKind::UnsupportedVersion,
            format!(
                "store: unsupported event version v{v}{location}; this build reads v{FORMAT_VERSION}"
            ),
        )),
        None => Err(Error::new(
            ErrorKind::UnsupportedVersion,
            format!(
                "store: record without a version{location}; this build reads v{FORMAT_VERSION}"
            ),
        )),
    }
}

fn envelope_seq(tree: &serde_json::Value) -> Option<u64> {
    let seq = tree
        .get("seq")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let id = tree
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let session = tree
        .get("session")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let typ = tree
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let ts = tree
        .get("ts")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    if seq == 0 || id.is_empty() || session.is_empty() || typ.is_empty() || ts <= 0 {
        return None;
    }
    Some(seq)
}

fn scan_line(path: &Path, text: &str) -> Result<Option<u64>> {
    let tree: serde_json::Value = match serde_json::from_str(text) {
        Ok(tree) => tree,
        Err(_) => return Ok(None),
    };
    validate_record_version(&tree, Some(path))?;

    // Cheap envelope check: enough to know whether this line is a committed
    // event before trusting its seq. Payload members are deliberately not
    // inspected here.
    Ok(envelope_seq(&tree))
}

/// The original open-time scan: read the whole file, stop at the first line
/// that is not a committed record, truncate the rest. Kept for the damaged
/// files the tail scan refuses to judge, and used by nothing else.
fn scan_from_the_front(path: &Path) -> Result<(u64, Option<u64>)> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, None)),
        Err(e) => return Err(e.into()),
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;

    let mut last_seq = 0u64;
    let mut good = 0u64;
    let mut pos = 0usize;
    while pos < data.len() {
        // A record without a terminating newline is a torn write: the writer
        // died before it could commit the line, so it must not be parsed.
        let Some(relative) = data[pos..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let end = pos + relative + 1;
        let line = &data[pos..end - 1];
        pos = end;

        let Ok(text) = std::str::from_utf8(line) else {
            break;
        };
        let text = text.trim();
        if text.is_empty() {
            // Blank lines are harmless; count them as part of the valid
            // prefix so a file ending in "\n\n" does not look torn.
            good = pos as u64;
            continue;
        }

        match scan_line(path, text)? {
            Some(seq) => {
                last_seq = seq;
                good = pos as u64;
            }
            None => break,
        }
    }
    Ok((last_seq, Some(good)))
}

pub(crate) fn now_millis() -> Result<i64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("store: system clock is before the Unix epoch: {e}"),
        )
    })?;
    i64::try_from(elapsed.as_millis())
        .map_err(|_| Error::new(ErrorKind::Io, "store: system clock is out of range"))
}

/// The sidecar file every writer locks. It is deliberately not the log: on
/// Windows a file lock is mandatory, and locking the log would make concurrent
/// readers fail while an append is in flight.
fn sidecar_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    // `sessions/` is a contract: the server and its tests expect every entry
    // there to be a `.jsonl` log. Keep locks in `data/locks/` beside it.
    let lock_dir = if parent.file_name().is_some_and(|name| name == "sessions") {
        parent.parent().unwrap_or(parent).join("locks")
    } else {
        parent.join("locks")
    };
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".lock");
    lock_dir.join(name)
}

pub(crate) fn open_sidecar(path: &Path) -> Result<File> {
    let lock_path = sidecar_path(path);
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?)
}

/// The exclusive writer lock held for the duration of a log migration.
///
/// It is the same OS lock an active [`Store`] takes, so a migration and a live
/// writer cannot overlap. Unlike a `Store`, a migration is a one-shot operation
/// and refuses to wait: if a writer is alive, the caller gets `Conflict` and
/// the file is left untouched.
pub(crate) struct MigrationLock {
    file: File,
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub(crate) fn try_lock_migration(path: &Path) -> Result<MigrationLock> {
    let file = open_sidecar(path)?;
    match file.try_lock() {
        Ok(()) => Ok(MigrationLock { file }),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::new(
            ErrorKind::Conflict,
            format!(
                "migrate: {} has a live writer; close every open session before migrating",
                path.display()
            ),
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(Error::new(
            ErrorKind::Io,
            format!(
                "migrate: could not lock {} for migration: {e}",
                path.display()
            ),
        )),
    }
}

fn shared_writer(path: &Path) -> Result<Arc<SharedWriter>> {
    let registry = WRITERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = registry.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = map.get(path).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    // Drop the old weak entry before opening: two threads racing on first open
    // must end up sharing one handle, not holding two handles locked against
    // each other.
    map.remove(path);
    drop(map);

    let file = open_sidecar(path)?;

    let mut map = registry.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = map.get(path).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let writer = Arc::new(SharedWriter {
        file,
        state: Mutex::new(WriterState::default()),
    });
    map.insert(path.to_path_buf(), Arc::downgrade(&writer));
    Ok(writer)
}

fn truncate_log(path: &Path, good: u64) -> Result<()> {
    let truncate = OpenOptions::new().write(true).open(path)?;
    truncate.set_len(good)?;
    Ok(())
}

/// Validate the whole file and bring a cached handle up to date before it
/// assigns the next seq or truncates anything.
///
/// The check is deliberately not gated on file length: equal length is not
/// proof the bytes are the same file we inspected, and a future-version record
/// in the middle must be refused before any append or repair. Only the first
/// acquisition of the writer lock (or a same-process generation change) calls
/// this, so steady-state appends stay metadata-free.
fn refresh_locked(inner: &mut Inner) -> Result<()> {
    let path = inner.path.clone();
    let (seq, known_len, truncate_to) = scan_for_write(&path)?;
    // Only a trailing partial line with an otherwise valid prefix is repaired.
    // Complete malformed lines and unsupported versions refuse above and leave
    // every byte untouched.
    if let Some(good) = truncate_to {
        truncate_log(&path, good)?;
    }
    inner.seq = seq;
    inner.known_len = known_len;
    // A previous torn tail or partial append has now been cut back to the last
    // complete record, so this handle may append again.
    inner.broken = false;
    Ok(())
}

/// Inspect every complete line before a write, returning the last committed
/// seq, the byte boundary of the valid complete prefix, and an optional
/// truncation target for a provably torn final line.
///
/// Blank lines are harmless. A partial line without a newline is torn and may
/// be dropped only when every earlier complete line is valid. Any malformed
/// complete line, non-record envelope, or unsupported version refuses the whole
/// file without changing its bytes.
fn scan_for_write(path: &Path) -> Result<(u64, u64, Option<u64>)> {
    let mut file = File::open(path)?;
    let mut reader = BufReader::new(&mut file);
    let mut raw = Vec::new();
    let mut pos = 0u64;
    let mut good = 0u64;
    let mut last_seq = 0u64;
    let mut damage: Option<(u64, &'static str)> = None;
    let mut torn = false;

    loop {
        raw.clear();
        let read = reader.read_until(b'\n', &mut raw)?;
        if read == 0 {
            break;
        }
        if raw.last() != Some(&b'\n') {
            torn = true;
            break;
        }
        let line_start = pos;
        pos += read as u64;
        let body = &raw[..raw.len() - 1];
        if body.iter().all(|byte| byte.is_ascii_whitespace()) {
            good = pos;
            continue;
        }
        let Ok(text) = std::str::from_utf8(body) else {
            if damage.is_none() {
                damage = Some((line_start, "not UTF-8"));
            }
            continue;
        };
        let tree: serde_json::Value = match serde_json::from_str(text.trim()) {
            Ok(tree) => tree,
            Err(_) => {
                if damage.is_none() {
                    damage = Some((line_start, "malformed JSON"));
                }
                continue;
            }
        };
        validate_record_version(&tree, Some(path))?;
        match envelope_seq(&tree) {
            Some(seq) => {
                last_seq = seq;
                good = pos;
            }
            None => {
                if damage.is_none() {
                    damage = Some((line_start, "not a committed record"));
                }
            }
        }
    }

    if let Some((offset, reason)) = damage {
        return Err(Error::new(
            ErrorKind::Json,
            format!(
                "store: refusing to write {}: complete line at byte {offset} is {reason}; \
                 file left unchanged",
                path.display()
            ),
        ));
    }
    if torn {
        Ok((last_seq, good, Some(good)))
    } else {
        Ok((last_seq, pos, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_policy_groups_flushes() {
        let shipped = Options::default();
        assert_eq!(shipped.sync_every, DEFAULT_SYNC_EVERY);
        assert!(shipped.sync_every > 1, "the default must group");
        assert!(!shipped.no_fsync);
        assert_eq!(Options::every_append().sync_every, 1);
    }

    #[test]
    fn a_malformed_payload_is_refused_before_it_reaches_the_file() {
        let dir = std::env::temp_dir().join(format!(
            "agent-store-shape-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        let writer = Store::open(&path, Options::default()).expect("open writer");

        let bad = Event::new(
            "s1",
            h_agent_core::EventType::ASSISTANT_MESSAGE,
            Some(serde_json::json!({"text": 7, "stopReason": "end_turn"})),
        );
        let error = writer
            .append(&bad)
            .expect_err("bad payload must be refused");
        assert!(error.to_string().contains("assistant/message"), "{error}");

        writer
            .append(&Event::new(
                "s1",
                h_agent_core::EventType::ASSISTANT_MESSAGE,
                Some(serde_json::json!({"text": "ok", "stopReason": "end_turn"})),
            ))
            .expect("valid append");
        drop(writer);

        let lines: Vec<String> = std::fs::read_to_string(&path)
            .expect("read log")
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 1, "a refused record must not leave a row");
        let row: serde_json::Value = serde_json::from_str(&lines[0]).expect("json row");
        assert_eq!(row["seq"], 1, "a refused record must not consume a seq");
        assert_eq!(row["payload"]["text"], "ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_handle_reads_records_before_any_flush() {
        // The grouped policy moved `fsync`, not `write`. A reader that opens
        // the log while the writer is alive must see every appended record, or
        // "a process crash loses nothing" would be false.
        let dir = std::env::temp_dir().join(format!(
            "agent-store-grouped-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");

        let writer = Store::open(&path, Options::default()).expect("open writer");
        for _ in 0..3 {
            writer
                .append(&Event::new(
                    "s1",
                    h_agent_core::EventType::USER_MESSAGE,
                    None,
                ))
                .expect("append");
        }
        // No `sync` and no `close`: the bytes are in the file, not yet on the
        // device.
        let reader = Store::open(&path, Options::default()).expect("open reader");
        let mut seen = Vec::new();
        reader
            .read_from(0, |event| {
                seen.push(event.seq);
                Ok(())
            })
            .expect("read");
        assert_eq!(seen, vec![1, 2, 3]);

        drop(reader);
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_open_releases_its_repair_probe() {
        let dir = std::env::temp_dir().join(format!(
            "agent-store-probe-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v2.jsonl");
        std::fs::write(
            &path,
            br#"{"v":2,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}
"#,
        )
        .unwrap();

        let error = Store::open(&path, Options::default())
            .err()
            .expect("v2 must be refused");
        assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);

        // The failed open held a repair probe. It must have unlocked on the
        // error path, or every later writer would see a phantom conflict.
        let probe = open_sidecar(&path).unwrap();
        probe
            .try_lock()
            .expect("the failed open leaked the sidecar lock");
        let _ = probe.unlock();
        drop(path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_many_writes_dense_rows_in_order_and_keeps_one_batch_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "agent-store-batch-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        let writer = Store::open(&path, Options::default()).expect("open writer");

        let events = vec![
            Event::new(
                "s1",
                h_agent_core::EventType::H_AGENT_INBOX,
                Some(serde_json::json!({"target": "next-turn"})),
            ),
            Event::new(
                "s1",
                h_agent_core::EventType::H_AGENT_INBOX,
                Some(serde_json::json!({"target": "next-step"})),
            ),
        ];
        let seqs = writer.append_many(&events).expect("batch append");
        assert_eq!(seqs, vec![1, 2]);
        assert!(writer.append_many(&[]).expect("empty batch").is_empty());

        let next = writer
            .append(&Event::new("s1", h_agent_core::EventType::TURN_START, None))
            .expect("next append");
        assert_eq!(next, 3, "a batch advances the dense sequence counter");
        drop(writer);

        let rows: Vec<serde_json::Value> = std::fs::read_to_string(&path)
            .expect("read log")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json row"))
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["seq"], 1);
        assert_eq!(rows[1]["seq"], 2);
        assert_eq!(rows[1]["payload"]["target"], "next-step");
        assert_eq!(rows[2]["seq"], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_append_sync_reports_the_written_seq_as_uncertain() {
        let dir = std::env::temp_dir().join(format!(
            "agent-store-sync-append-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        let writer = Store::open(&path, Options::every_append()).expect("open writer");

        FAIL_NEXT_SYNC.with(|flag| flag.set(true));
        let error = writer
            .append(&Event::new(
                "s1",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({})),
            ))
            .expect_err("a failed flush must not report success");
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(error.to_string().contains("seq 1"), "{error}");
        assert!(
            error.to_string().contains("do not retry blindly"),
            "{error}"
        );

        // The complete line is already in the file; that is exactly why the
        // result is uncertain rather than retryable as "nothing happened".
        let rows = std::fs::read_to_string(&path).expect("log exists");
        assert_eq!(rows.lines().count(), 1, "the record was written once");
        let next = writer.append(&Event::new("s1", h_agent_core::EventType::TURN_START, None));
        let error = next.expect_err("a handle with an unconfirmed flush must not append behind it");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        drop(writer);

        let reopened = Store::open(&path, Options::default()).expect("reopen");
        let mut seen = Vec::new();
        reopened
            .read_from(0, |event| {
                seen.push(event.seq);
                Ok(())
            })
            .expect("verify log");
        assert_eq!(
            seen,
            vec![1],
            "verification finds the uncertain record once"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_close_sync_names_the_seq_and_keeps_the_handle_for_verified_retry() {
        let dir = std::env::temp_dir().join(format!(
            "agent-store-sync-close-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        let writer = Store::open(&path, Options::default()).expect("open writer");
        let seq = writer
            .append(&Event::new(
                "s1",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({})),
            ))
            .expect("batched append");
        assert_eq!(seq, 1);

        FAIL_NEXT_SYNC.with(|flag| flag.set(true));
        let error = writer
            .close()
            .expect_err("a failed close flush must not look like success");
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(error.to_string().contains("seq 1"), "{error}");
        assert!(
            error.to_string().contains("could not be confirmed"),
            "{error}"
        );

        // The handle is still usable for a deliberate retry after the caller
        // verified what was written; a successful close finishes the flush.
        writer.close().expect("retry close");
        let rows = std::fs::read_to_string(&path).expect("log exists");
        assert_eq!(rows.lines().count(), 1, "retry must not duplicate the row");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
