//! Rebuildable byte offsets and a validated prefix for reading event windows.
//!
//! `visit_values` is the correctness reference: every complete record is
//! parsed and its envelope version checked before a caller sees a window. That
//! is the right rule, but paying it on every page of a large session turns
//! pagination into O(log size) per page.
//!
//! [`EventLogIndex`] keeps the result of that validation for a verified prefix
//! of one append-only log:
//!
//! - `validated_len` is the byte offset just past the last complete line whose
//!   version was checked (a trailing torn line is not included);
//! - small head and tail anchors let a later call tell an append from a
//!   rewrite or truncation without re-reading the prefix;
//! - one span (`seq`, byte range) per record that carries a numeric `seq`, so
//!   a window can seek to the records it needs instead of reading the whole
//!   file again;
//! - the distinct event types seen across the verified prefix.
//!
//! Nothing here is a second source of truth. If the file is missing, shorter,
//! or its anchors do not match, the index is discarded and rebuilt from byte
//! zero. If a later record carries an unsupported version, the call fails with
//! the same `UnsupportedVersion` error `visit_values` produces and the bad
//! line is never folded into the verified prefix. The cache can be dropped at
//! any time; rebuilding it is always safe.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use h_agent_core::{Error, ErrorKind, Result};
use serde_json::Value;

use super::store::validate_record_version;

/// How many bytes at each end of the verified prefix are compared before it is
/// reused. Large enough to notice a rewrite or truncation cheaply, small
/// enough that a cache hit is a fixed cost rather than a second scan.
const ANCHOR_BYTES: usize = 64;

#[derive(Clone, Copy)]
struct Span {
    seq: u64,
    start: u64,
    /// Exclusive end, including the line's trailing newline.
    end: u64,
}

/// One page of `(seq, value)` records plus the distinct types across the log.
pub type EventWindow = (Vec<(u64, Value)>, Vec<String>);

/// A rebuildable index over one append-only session log.
#[derive(Default)]
pub struct EventLogIndex {
    path: Option<PathBuf>,
    validated_len: u64,
    head_anchor: Vec<u8>,
    tail_anchor: Vec<u8>,
    spans: Vec<Span>,
    /// True while stored spans are in strictly increasing `seq` order, which is
    /// what makes the binary-search bounds below valid. Any duplicate or
    /// out-of-order seq turns it off and falls back to scanning span metadata.
    ascending: bool,
    types: BTreeSet<String>,
    /// Bytes consumed by the current `window` call (including the one-time
    /// validation scan). Kept for measurement tests and diagnostics; it is not
    /// part of the cache's correctness.
    bytes_read: u64,
}

impl EventLogIndex {
    pub fn new() -> Self {
        Self {
            ascending: true,
            ..Self::default()
        }
    }

    /// Read one filtered window plus the distinct event types across the whole
    /// log, using the verified prefix when it still matches the file.
    ///
    /// Semantics match scanning the whole file with [`super::store::visit_values`]:
    /// malformed complete lines are skipped, a trailing line without a newline
    /// is ignored, and any complete record with an unknown version refuses the
    /// whole call.
    pub fn window<F>(
        &mut self,
        path: &Path,
        after: Option<u64>,
        before: Option<u64>,
        limit: usize,
        matches: F,
    ) -> Result<EventWindow>
    where
        F: Fn(&Value) -> bool,
    {
        self.bytes_read = 0;
        self.refresh(path)?;
        let types = self.types.iter().cloned().collect();
        if limit == 0 {
            return Ok((Vec::new(), types));
        }
        let mut file = File::open(path)?;
        let records = if let Some(before) = before {
            self.read_before(&mut file, path, before, limit, &matches)?
        } else {
            let after = after.unwrap_or(0);
            self.read_after(&mut file, path, after, limit, &matches)?
        };
        Ok((records, types))
    }

    /// Bytes consumed by the most recent [`Self::window`] call.
    pub fn bytes_scanned(&self) -> u64 {
        self.bytes_read
    }

    /// Number of valid `seq` spans currently indexed.
    pub fn indexed_records(&self) -> usize {
        self.spans.len()
    }

    fn reset(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        self.validated_len = 0;
        self.head_anchor.clear();
        self.tail_anchor.clear();
        self.spans.clear();
        self.types.clear();
        self.ascending = true;
    }

    fn refresh(&mut self, path: &Path) -> Result<()> {
        let same_path = self.path.as_deref() == Some(path);
        if !same_path {
            self.reset(path);
        }
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        if same_path && !self.prefix_intact(&mut file, len)? {
            self.reset(path);
        }

        let start = self.validated_len;
        let outcome = if len > start {
            self.scan_from(path, &mut file, start)
        } else {
            Ok(())
        };
        // Keep the anchors synchronized with whatever prefix was accepted even
        // when a later line failed: the next call must resume at that bad line
        // rather than distrust the whole prefix. An unchanged hot call skips
        // this second pair of reads because its existing anchors still match.
        let anchors = if self.validated_len != start
            || (self.validated_len > 0 && self.tail_anchor.is_empty())
        {
            self.capture_anchors(&mut file)
        } else {
            Ok(())
        };
        outcome?;
        anchors
    }

    /// Compare the stored head/tail anchors with the file. A length below the
    /// verified prefix is always a rebuild. For a longer file these small reads
    /// distinguish an append from a rewrite or truncation without touching the
    /// bytes in between.
    fn prefix_intact(&mut self, file: &mut File, len: u64) -> Result<bool> {
        if len < self.validated_len {
            return Ok(false);
        }
        if !self.head_anchor.is_empty() {
            let bytes = self.read_range(file, 0, self.head_anchor.len())?;
            if bytes != self.head_anchor {
                return Ok(false);
            }
        }
        if !self.tail_anchor.is_empty() {
            if self.validated_len < self.tail_anchor.len() as u64 {
                return Ok(false);
            }
            let start = self.validated_len - self.tail_anchor.len() as u64;
            let bytes = self.read_range(file, start, self.tail_anchor.len())?;
            if bytes != self.tail_anchor {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn scan_from(&mut self, path: &Path, file: &mut File, start: u64) -> Result<()> {
        file.seek(SeekFrom::Start(start))?;
        let mut raw = Vec::new();
        let mut pos = start;
        let mut outcome = Ok(());
        let mut reader = BufReader::new(&*file);
        loop {
            raw.clear();
            let read = match reader.read_until(b'\n', &mut raw) {
                Ok(read) => read,
                Err(error) => {
                    outcome = Err(error.into());
                    break;
                }
            };
            if read == 0 {
                break;
            }
            self.bytes_read += read as u64;
            if raw.last() != Some(&b'\n') {
                // Trailing torn line: not a record yet, so leave it outside the
                // verified prefix for a later call to finish.
                break;
            }
            let end = pos + read as u64;
            let text = match std::str::from_utf8(&raw) {
                Ok(text) => text,
                Err(error) => {
                    outcome = Err(Error::new(
                        ErrorKind::Json,
                        format!("store: log is not UTF-8: {error}"),
                    ));
                    break;
                }
            };
            let text = text.trim();
            if text.is_empty() {
                pos = end;
                self.validated_len = end;
                continue;
            }
            let value: Value = match serde_json::from_str(text) {
                Ok(value) => value,
                Err(_) => {
                    // Same rule as `visit_values`: malformed JSON is skipped,
                    // but the line still counts as part of the verified prefix.
                    pos = end;
                    self.validated_len = end;
                    continue;
                }
            };
            if let Err(error) = validate_record_version(&value, Some(path)) {
                outcome = Err(error);
                break;
            }
            if let Some(kind) = value.get("type").and_then(Value::as_str) {
                self.types.insert(kind.to_string());
            }
            if let Some(seq) = value.get("seq").and_then(Value::as_u64) {
                if self.spans.last().is_some_and(|last| seq <= last.seq) {
                    self.ascending = false;
                }
                self.spans.push(Span {
                    seq,
                    start: pos,
                    end,
                });
            }
            pos = end;
            self.validated_len = end;
        }
        outcome
    }

    fn capture_anchors(&mut self, file: &mut File) -> Result<()> {
        if self.validated_len == 0 {
            self.head_anchor.clear();
            self.tail_anchor.clear();
            return Ok(());
        }
        let want = self.validated_len.min(ANCHOR_BYTES as u64) as usize;
        let tail_start = self.validated_len - want as u64;
        let head = self.read_range(file, 0, want)?;
        let tail = self.read_range(file, tail_start, want)?;
        self.head_anchor = head;
        self.tail_anchor = tail;
        Ok(())
    }

    fn read_range(&mut self, file: &mut File, start: u64, len: usize) -> Result<Vec<u8>> {
        let mut bytes = vec![0u8; len];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut bytes)?;
        self.bytes_read += len as u64;
        Ok(bytes)
    }

    fn read_after<F>(
        &mut self,
        file: &mut File,
        path: &Path,
        after: u64,
        limit: usize,
        matches: &F,
    ) -> Result<Vec<(u64, Value)>>
    where
        F: Fn(&Value) -> bool,
    {
        let mut out = Vec::new();
        if self.ascending {
            let mut index = self.spans.partition_point(|span| span.seq <= after);
            while index < self.spans.len() && out.len() < limit {
                let span = self.spans[index];
                index += 1;
                if let Some((seq, value)) = self.read_span(file, path, span)? {
                    if matches(&value) {
                        out.push((seq, value));
                    }
                }
            }
            return Ok(out);
        }
        for index in 0..self.spans.len() {
            if out.len() >= limit {
                break;
            }
            let span = self.spans[index];
            if span.seq <= after {
                continue;
            }
            if let Some((seq, value)) = self.read_span(file, path, span)? {
                if matches(&value) {
                    out.push((seq, value));
                }
            }
        }
        Ok(out)
    }

    fn read_before<F>(
        &mut self,
        file: &mut File,
        path: &Path,
        before: u64,
        limit: usize,
        matches: &F,
    ) -> Result<Vec<(u64, Value)>>
    where
        F: Fn(&Value) -> bool,
    {
        let mut out = Vec::new();
        if self.ascending {
            let mut index = self.spans.partition_point(|span| span.seq < before);
            while index > 0 && out.len() < limit {
                index -= 1;
                let span = self.spans[index];
                if let Some((seq, value)) = self.read_span(file, path, span)? {
                    if matches(&value) {
                        out.push((seq, value));
                    }
                }
            }
            out.reverse();
            return Ok(out);
        }
        for index in (0..self.spans.len()).rev() {
            if out.len() >= limit {
                break;
            }
            let span = self.spans[index];
            if span.seq >= before {
                continue;
            }
            if let Some((seq, value)) = self.read_span(file, path, span)? {
                if matches(&value) {
                    out.push((seq, value));
                }
            }
        }
        out.reverse();
        Ok(out)
    }

    fn read_span(
        &mut self,
        file: &mut File,
        path: &Path,
        span: Span,
    ) -> Result<Option<(u64, Value)>> {
        let len = span.end.saturating_sub(span.start);
        let Ok(len) = usize::try_from(len) else {
            return Ok(None);
        };
        let mut bytes = vec![0u8; len];
        file.seek(SeekFrom::Start(span.start))?;
        file.read_exact(&mut bytes)?;
        self.bytes_read += len as u64;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(None);
        };
        let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
            return Ok(None);
        };
        validate_record_version(&value, Some(path))?;
        let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
            return Ok(None);
        };
        if seq != span.seq {
            // The bytes at the indexed offset no longer describe the record the
            // prefix verified. Treat it as unreadable rather than returning a
            // record under the wrong seq; the next refresh will rebuild if the
            // anchors notice the change.
            return Ok(None);
        }
        Ok(Some((seq, value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-index-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn record(seq: u64, kind: &str) -> String {
        format!(
            r#"{{"v":1,"seq":{seq},"id":"e{seq}","ts":{seq},"session":"s","type":"{kind}","payload":{{}}}}"#
        )
    }

    /// Reference implementation of the old full-scan window: every call walks
    /// the whole log through `visit_values`, so the index must match it exactly.
    fn reference_window<F>(
        path: &Path,
        after: Option<u64>,
        before: Option<u64>,
        limit: usize,
        matches: F,
    ) -> Result<EventWindow>
    where
        F: Fn(&Value) -> bool,
    {
        let mut types = BTreeSet::new();
        let mut out: Vec<(u64, Value)> = Vec::new();
        if let Some(before) = before {
            let mut window: std::collections::VecDeque<(u64, Value)> =
                std::collections::VecDeque::new();
            super::super::store::visit_values(path, |value| {
                if let Some(kind) = value.get("type").and_then(Value::as_str) {
                    types.insert(kind.to_string());
                }
                let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
                    return Ok(());
                };
                if limit == 0 || seq >= before || !matches(&value) {
                    return Ok(());
                }
                if window.len() == limit {
                    window.pop_front();
                }
                window.push_back((seq, value));
                Ok(())
            })?;
            out = window.into();
            return Ok((out, types.into_iter().collect()));
        }
        let after = after.unwrap_or(0);
        super::super::store::visit_values(path, |value| {
            if let Some(kind) = value.get("type").and_then(Value::as_str) {
                types.insert(kind.to_string());
            }
            if out.len() >= limit {
                return Ok(());
            }
            let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
                return Ok(());
            };
            if seq > after && matches(&value) {
                out.push((seq, value));
            }
            Ok(())
        })?;
        Ok((out, types.into_iter().collect()))
    }

    #[test]
    fn windows_match_a_full_scan_for_pages_and_filters() {
        let dir = scratch("equivalence");
        let path = dir.join("session.jsonl");
        let mut text = String::new();
        for seq in 1..=50 {
            let kind = if seq % 3 == 0 {
                "assistant/message"
            } else {
                "turn/start"
            };
            text.push_str(&record(seq, kind));
            text.push('\n');
            if seq == 10 {
                // A malformed complete line is skipped by both implementations.
                text.push_str("not json\n");
            }
            if seq == 20 {
                // A blank line is skipped as well.
                text.push('\n');
            }
        }
        // A torn trailing line without a newline is ignored until completed.
        text.push_str(r#"{"v":1,"seq":51,"type":"tool/result""#);
        fs::write(&path, text).expect("write");

        let mut index = EventLogIndex::new();
        let cases: &[(Option<u64>, Option<u64>, usize, bool)] = &[
            (None, None, 10, false),
            (Some(0), None, 5, false),
            (Some(10), None, 10, false),
            (Some(25), None, 7, true),
            (None, Some(30), 8, false),
            (None, Some(3), 5, true),
            (Some(50), None, 10, false),
            (Some(50), None, 0, false),
            (None, Some(51), 0, false),
        ];
        for &(after, before, limit, filtered) in cases {
            let predicate = |value: &Value| {
                if filtered {
                    value.get("type").and_then(Value::as_str) == Some("assistant/message")
                } else {
                    true
                }
            };
            let expected = reference_window(&path, after, before, limit, predicate).expect("ref");
            let actual = index
                .window(&path, after, before, limit, predicate)
                .expect("indexed");
            assert_eq!(
                actual.0, expected.0,
                "records for {after:?}/{before:?}/{limit}"
            );
            assert_eq!(
                actual.1, expected.1,
                "types for {after:?}/{before:?}/{limit}"
            );
        }

        // Completing the torn line makes it a record the next call sees.
        let mut completed = fs::read_to_string(&path).expect("read");
        completed.push_str(",\"payload\":{}}\n");
        fs::write(&path, &completed).expect("complete");
        let expected = reference_window(&path, Some(50), None, 10, |_| true).expect("ref");
        let actual = index
            .window(&path, Some(50), None, 10, |_| true)
            .expect("indexed");
        assert_eq!(actual, expected);
        assert_eq!(actual.0.len(), 1);
        assert_eq!(actual.0[0].0, 51);
    }

    #[test]
    fn unknown_versions_are_refused_even_after_a_cached_prefix() {
        let dir = scratch("future");
        let path = dir.join("session.jsonl");
        let mut text = String::new();
        for seq in 1..=20 {
            text.push_str(&record(seq, "turn/start"));
            text.push('\n');
        }
        fs::write(&path, &text).expect("write");

        let mut index = EventLogIndex::new();
        assert_eq!(
            index
                .window(&path, Some(0), None, 10, |_| true)
                .expect("initial")
                .0
                .len(),
            10
        );

        let mut with_future = text.clone();
        with_future.push_str(r#"{"v":2,"seq":21,"type":"turn/start","payload":{}}"#);
        with_future.push('\n');
        fs::write(&path, &with_future).expect("append future");

        let error = index
            .window(&path, Some(0), None, 10, |_| true)
            .expect_err("future version must refuse the call");
        assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
        assert_eq!(fs::read_to_string(&path).expect("read"), with_future);

        // After the future record is removed again, the prefix resumes from the
        // bad line and the cached spans still answer correctly.
        fs::write(&path, &text).expect("restore");
        let (records, types) = index
            .window(&path, Some(0), None, 10, |_| true)
            .expect("recovered");
        assert_eq!(records.len(), 10);
        assert_eq!(types, vec!["turn/start".to_string()]);
    }

    #[test]
    fn appends_extend_the_prefix_and_rewrites_rebuild_it() {
        let dir = scratch("append");
        let path = dir.join("session.jsonl");
        let mut text = String::new();
        for seq in 1..=200 {
            text.push_str(&record(seq, "turn/start"));
            text.push('\n');
        }
        fs::write(&path, &text).expect("write");

        let mut index = EventLogIndex::new();
        let (first, _) = index
            .window(&path, Some(0), None, 20, |_| true)
            .expect("cold");
        assert_eq!(first.len(), 20);
        let cold_bytes = index.bytes_scanned();
        assert!(cold_bytes >= text.len() as u64);

        // Hot page: verification anchors + only the records handed back.
        let (hot, _) = index
            .window(&path, Some(150), None, 5, |_| true)
            .expect("hot");
        assert_eq!(
            hot.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![151, 152, 153, 154, 155]
        );
        let hot_bytes = index.bytes_scanned();
        assert!(
            hot_bytes < cold_bytes / 4,
            "hot={hot_bytes} cold={cold_bytes}"
        );

        // Appending a few records only scans the new tail plus anchors.
        let mut appended = text.clone();
        for seq in 201..=205 {
            appended.push_str(&record(seq, "assistant/message"));
            appended.push('\n');
        }
        fs::write(&path, &appended).expect("append");
        let (tail, types) = index
            .window(&path, Some(200), None, 5, |_| true)
            .expect("append read");
        assert_eq!(
            tail.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![201, 202, 203, 204, 205]
        );
        assert_eq!(
            types,
            vec!["assistant/message".to_string(), "turn/start".to_string()]
        );
        assert!(
            index.bytes_scanned() < cold_bytes,
            "incremental read rescanned the log"
        );

        // Same-length rewrite of the first record changes the head anchor, so
        // the prefix is rebuilt instead of serving stale offsets.
        let rewritten = appended.replacen(&record(1, "turn/start"), &record(1, "turn/break"), 1);
        assert_eq!(rewritten.len(), appended.len());
        fs::write(&path, &rewritten).expect("rewrite");
        let (again, types) = index
            .window(&path, Some(0), None, 1, |_| true)
            .expect("rewrite read");
        assert_eq!(again.len(), 1);
        assert!(again[0].1.get("type").and_then(Value::as_str) == Some("turn/break"));
        assert!(types.contains(&"turn/break".to_string()));

        // Truncation discards spans that no longer exist in the file.
        let shorter: String = rewritten
            .lines()
            .take(10)
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(&path, shorter).expect("truncate");
        let (records, since_last) = {
            let (records, types) = index
                .window(&path, Some(0), None, 50, |_| true)
                .expect("truncated");
            assert_eq!(records.len(), 10);
            assert_eq!(records.last().map(|(seq, _)| *seq), Some(10));
            (records, types)
        };
        assert_eq!(records.len(), 10);
        assert!(since_last.contains(&"turn/break".to_string()));
        assert_eq!(index.indexed_records(), 10);
    }

    #[test]
    fn large_log_paging_scans_bounded_bytes() {
        let dir = scratch("large");
        for count in [10_000usize, 100_000, 1_000_000] {
            let path = dir.join(format!("session-{count}.jsonl"));
            let mut file = std::io::BufWriter::new(File::create(&path).expect("create"));
            for seq in 1..=count as u64 {
                let kind = if seq % 5 == 0 {
                    "assistant/message"
                } else {
                    "turn/start"
                };
                writeln!(
                    file,
                    r#"{{"v":1,"seq":{seq},"type":"{kind}","payload":{{}}}}"#
                )
                .expect("write line");
            }
            file.flush().expect("flush");
            drop(file);
            let file_len = fs::metadata(&path).expect("metadata").len();

            let mut index = EventLogIndex::new();
            let (cold, types) = index
                .window(&path, Some(0), None, 100, |_| true)
                .expect("cold page");
            let cold_bytes = index.bytes_scanned();
            assert_eq!(cold.len(), 100);
            assert_eq!(cold[0].0, 1);
            assert_eq!(cold[99].0, 100);
            assert_eq!(types.len(), 2);
            assert!(
                cold_bytes < file_len + 100 * 128 + 512,
                "cold scan read {cold_bytes} bytes for a {file_len}-byte log"
            );

            let middle = count as u64 / 2;
            let (hot, _) = index
                .window(&path, Some(middle), None, 100, |_| true)
                .expect("hot page");
            let hot_bytes = index.bytes_scanned();
            assert_eq!(hot.len(), 100);
            assert_eq!(hot[0].0, middle + 1);
            assert_eq!(hot[99].0, middle + 100);
            assert!(
                hot_bytes < file_len / 10,
                "hot page read {hot_bytes} bytes for a {file_len}-byte log"
            );

            let (back, _) = index
                .window(&path, None, Some(middle), 100, |_| true)
                .expect("backward page");
            let back_bytes = index.bytes_scanned();
            assert_eq!(back.len(), 100);
            assert_eq!(back[0].0, middle - 100);
            assert_eq!(back[99].0, middle - 1);
            assert!(
                back_bytes < file_len / 10,
                "backward page read {back_bytes} bytes for a {file_len}-byte log"
            );

            let (empty, _) = index
                .window(&path, Some(count as u64), None, 0, |_| true)
                .expect("tail probe");
            let tail_bytes = index.bytes_scanned();
            assert!(empty.is_empty());
            assert_eq!(tail_bytes, ANCHOR_BYTES as u64 * 2);

            eprintln!(
                "S06 index count={count} file_bytes={file_len} cold_bytes={cold_bytes} hot_bytes={hot_bytes} back_bytes={back_bytes} tail_probe_bytes={tail_bytes}"
            );
            drop(index);
            let _ = fs::remove_file(&path);
        }
    }
}
