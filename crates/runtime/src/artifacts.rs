//! Read-only artifact manifest for reproducible delivery (G10 pilot).
//!
//! A delivered file is more than a path: the manifest links every artifact to
//! the recorded steps that produced or handed it over (`present` results, write
//! tool results, uploaded blobs), a content-digest version of the bytes now on
//! disk, and the acceptance evidence that verified a specific version. It stores
//! references and digests, never file bodies or tool output text.
//!
//! The projection is recomputed from session events, the workspace and the blob
//! store. A file modified after it was presented or verified keeps its history
//! but is marked [`ArtifactState::Changed`], and a previous acceptance verdict
//! becomes [`VerificationStatus::Stale`]: an old verification is never applied
//! to different bytes. A path that disappeared is [`ArtifactState::Missing`].
//! When a body cannot be inspected (no blob store configured, unreadable file)
//! the state is [`ArtifactState::Unknown`] instead of guessing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use h_agent_session::{is_valid_name, Blobs, Event, EventType};
use serde_json::{Map, Value};

use crate::acceptance::{CompletionReport, Outcome};

/// Tool results whose success means a workspace file was produced or changed.
///
/// Read-only tools can also carry `meta.path`; listing them would turn a list of
/// deliverables into a list of everything the model looked at. `present` is
/// handled separately because its result is a handoff, not a write.
const PRODUCER_TOOLS: &[&str] = &[
    "fs_write",
    "fs_edit",
    "fs_apply_patch",
    "office_write",
    "office_edit",
    "office_merge",
    "office_split",
    "chart",
    "environment",
];

/// How an artifact generation entered the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArtifactOrigin {
    /// A successful `present` handoff to the operator.
    Present,
    /// A successful file-producing tool result.
    Tool,
    /// An uploaded attachment body in the session blob store.
    Blob,
    /// A path named by acceptance evidence.
    Acceptance,
}

impl ArtifactOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactOrigin::Present => "present",
            ArtifactOrigin::Tool => "tool",
            ArtifactOrigin::Blob => "blob",
            ArtifactOrigin::Acceptance => "acceptance",
        }
    }
}

/// Whether the recorded artifact can still be read as the version it claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactState {
    /// The body exists and matches the newest recorded size and acceptance
    /// digest, when one was recorded.
    Ready,
    /// The body exists but no longer matches the recorded version.
    Changed,
    /// The path or blob is no longer present.
    Missing,
    /// The body could not be inspected.
    Unknown,
}

impl ArtifactState {
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactState::Ready => "ready",
            ArtifactState::Changed => "changed",
            ArtifactState::Missing => "missing",
            ArtifactState::Unknown => "unknown",
        }
    }
}

/// A content-addressed version of the bytes now on disk or in the blob store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactVersion {
    pub bytes: u64,
    pub digest: String,
}

/// One recorded step that produced or handed off the artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactGeneration {
    pub origin: ArtifactOrigin,
    /// Session log sequence number; zero for acceptance-only evidence.
    pub seq: u64,
    pub turn: u32,
    pub step: u32,
    pub call_id: Option<String>,
    pub tool: Option<String>,
    /// Size the producing tool reported, when it reported one.
    pub recorded_bytes: Option<u64>,
}

/// One acceptance check that named this artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactCheck {
    pub name: String,
    pub passed: bool,
}

/// Whether the acceptance evidence still applies to the current bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationStatus {
    /// The report verified this artifact and the current digest matches the
    /// digest recorded in its evidence.
    Verified,
    /// The report verified a different version. The old verdict does not apply
    /// to the bytes on disk now.
    Stale,
    /// The report exists but did not verify the artifact (failed, partial, or
    /// unverified).
    NotVerified,
}

impl VerificationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            VerificationStatus::Verified => "verified",
            VerificationStatus::Stale => "stale",
            VerificationStatus::NotVerified => "not_verified",
        }
    }
}

/// Digest-backed acceptance summary. Details that may quote file content are
/// deliberately not copied; only check names and pass/fail are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactVerification {
    pub status: VerificationStatus,
    pub outcome: Outcome,
    pub verified_digest: Option<String>,
    pub verified_bytes: Option<u64>,
    pub checks: Vec<ArtifactCheck>,
    pub passed_checks: usize,
    pub total_checks: usize,
    pub unverified: usize,
}

/// One file or blob in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactEntry {
    /// Stable address: `file:<workspace-relative-path>` or `blob:<blob-id>`.
    pub reference: String,
    pub path: Option<String>,
    pub blob: Option<String>,
    pub state: ArtifactState,
    pub version: Option<ArtifactVersion>,
    pub generations: Vec<ArtifactGeneration>,
    pub verification: Option<ArtifactVerification>,
}

impl ArtifactEntry {
    /// A citation that pins the version when one could be read.
    pub fn locator(&self) -> String {
        match &self.version {
            Some(version) => format!("{}@{}", self.reference, version.digest),
            None => format!("{}@{}", self.reference, self.state.as_str()),
        }
    }
}

/// Deterministic, read-only projection of delivered artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactManifest {
    pub workspace: PathBuf,
    pub entries: Vec<ArtifactEntry>,
}

impl ArtifactManifest {
    /// Recompute the manifest from the log, the current workspace, the optional
    /// blob store and an optional acceptance report.
    pub fn collect(
        workspace: &Path,
        events: &[Event],
        blobs: Option<&Blobs>,
        report: Option<&CompletionReport>,
    ) -> Self {
        let mut pending: BTreeMap<String, Pending> = BTreeMap::new();
        let call_paths = tool_call_paths(events);

        for event in events {
            match event.typ.as_str() {
                t if t == EventType::TOOL_RESULT.as_str() => {
                    for observation in result_observations(workspace, event, &call_paths) {
                        pending
                            .entry(observation.reference.clone())
                            .or_insert_with(|| Pending::from_observation(&observation))
                            .push(observation.generation);
                    }
                }
                t if t == EventType::USER_MESSAGE.as_str() => {
                    for observation in attachment_observations(event) {
                        pending
                            .entry(observation.reference.clone())
                            .or_insert_with(|| Pending::from_observation(&observation))
                            .push(observation.generation);
                    }
                }
                _ => {}
            }
        }

        if let Some(report) = report {
            for evidence in &report.evidence {
                let Some(path) = normalize_relative(&evidence.path) else {
                    continue;
                };
                let observation = Observation {
                    reference: format!("file:{path}"),
                    path: Some(path),
                    blob: None,
                    generation: ArtifactGeneration {
                        origin: ArtifactOrigin::Acceptance,
                        seq: 0,
                        turn: 0,
                        step: 0,
                        call_id: None,
                        tool: None,
                        recorded_bytes: Some(evidence.bytes),
                    },
                };
                pending
                    .entry(observation.reference.clone())
                    .or_insert_with(|| Pending::from_observation(&observation))
                    .push(observation.generation);
            }
        }

        let mut entries = Vec::with_capacity(pending.len());
        for (reference, mut item) in pending {
            item.generations.sort_by_key(|generation| {
                let seq = if generation.seq == 0 {
                    u64::MAX
                } else {
                    generation.seq
                };
                (seq, generation.origin)
            });
            item.generations.dedup();

            let (version, initial_state) = if let Some(blob) = &item.blob {
                blob_version(blob, blobs)
            } else if let Some(path) = &item.path {
                file_version(workspace, path)
            } else {
                (None, ArtifactState::Unknown)
            };

            let verification = item
                .path
                .as_deref()
                .and_then(|path| verification_for(report, path, version.as_ref()));

            let state = final_state(
                &item.generations,
                version.as_ref(),
                verification.as_ref(),
                initial_state,
            );

            entries.push(ArtifactEntry {
                reference,
                path: item.path,
                blob: item.blob,
                state,
                version,
                generations: item.generations,
                verification,
            });
        }

        Self {
            workspace: workspace.to_path_buf(),
            entries,
        }
    }

    pub fn entries(&self) -> &[ArtifactEntry] {
        &self.entries
    }

    /// Resolve the stable address used in [`ArtifactEntry::reference`].
    pub fn find(&self, reference: &str) -> Option<&ArtifactEntry> {
        self.entries
            .iter()
            .find(|entry| entry.reference == reference)
    }

    /// Resolve a locator (`file:<path>@<digest>` / `blob:<id>@<digest>`) or a
    /// plain reference. The digest must be the current version, or `None` is
    /// returned so a stale citation cannot silently point at new bytes.
    pub fn find_locator(&self, locator: &str) -> Option<&ArtifactEntry> {
        let (reference, expected) = match locator.rsplit_once('@') {
            Some((reference, expected)) => (reference, Some(expected)),
            None => (locator, None),
        };
        let entry = self.find(reference)?;
        if let Some(expected) = expected {
            let matches = entry
                .version
                .as_ref()
                .map(|version| version.digest == expected)
                .unwrap_or(false)
                || (entry.version.is_none() && entry.state.as_str() == expected);
            if !matches {
                return None;
            }
        }
        Some(entry)
    }

    pub fn missing(&self) -> Vec<&ArtifactEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.state == ArtifactState::Missing)
            .collect()
    }

    pub fn changed(&self) -> Vec<&ArtifactEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.state == ArtifactState::Changed)
            .collect()
    }

    pub fn verified(&self) -> Vec<&ArtifactEntry> {
        self.entries
            .iter()
            .filter(|entry| {
                entry
                    .verification
                    .as_ref()
                    .map(|verification| verification.status == VerificationStatus::Verified)
                    .unwrap_or(false)
            })
            .collect()
    }
}

struct Pending {
    path: Option<String>,
    blob: Option<String>,
    generations: Vec<ArtifactGeneration>,
}

impl Pending {
    fn from_observation(observation: &Observation) -> Self {
        Self {
            path: observation.path.clone(),
            blob: observation.blob.clone(),
            generations: Vec::new(),
        }
    }

    fn push(&mut self, generation: ArtifactGeneration) {
        self.generations.push(generation);
    }
}

struct Observation {
    reference: String,
    path: Option<String>,
    blob: Option<String>,
    generation: ArtifactGeneration,
}

fn tool_call_paths(events: &[Event]) -> BTreeMap<String, String> {
    let mut paths = BTreeMap::new();
    for event in events {
        if event.typ != EventType::TOOL_CALL.as_str() {
            continue;
        }
        let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
            continue;
        };
        let Some(call_id) = payload.get("callId").and_then(Value::as_str) else {
            continue;
        };
        let Some(path) = payload
            .get("args")
            .and_then(Value::as_object)
            .and_then(|args| args.get("path"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        paths.insert(call_id.to_string(), path.to_string());
    }
    paths
}

fn result_observations(
    workspace: &Path,
    event: &Event,
    call_paths: &BTreeMap<String, String>,
) -> Vec<Observation> {
    let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
        return Vec::new();
    };
    if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        return Vec::new();
    }
    let Some(tool) = payload.get("tool").and_then(Value::as_str) else {
        return Vec::new();
    };
    let call_id = payload
        .get("callId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let meta = payload.get("meta").and_then(Value::as_object);

    let (origin, mut raw_paths) = if tool == "present" {
        // A remote handoff names a path on another machine; reading a local
        // path with the same spelling would be a false artifact.
        if meta
            .map(|map| map.contains_key("remoteTarget"))
            .unwrap_or(false)
        {
            return Vec::new();
        }
        let mut paths = Vec::new();
        if let Some(path) = meta.and_then(|map| map.get("path")).and_then(Value::as_str) {
            paths.push(path.to_string());
        }
        if paths.is_empty() {
            if let Some(path) = call_id.as_deref().and_then(|id| call_paths.get(id)) {
                paths.push(path.clone());
            }
        }
        (ArtifactOrigin::Present, paths)
    } else if PRODUCER_TOOLS.contains(&tool) {
        let mut paths = Vec::new();
        if let Some(path) = meta.and_then(|map| map.get("path")).and_then(Value::as_str) {
            paths.push(path.to_string());
        }
        if let Some(files) = meta
            .and_then(|map| map.get("files"))
            .and_then(Value::as_array)
        {
            for file in files {
                if let Some(path) = file.get("path").and_then(Value::as_str) {
                    paths.push(path.to_string());
                }
            }
        }
        if paths.is_empty() {
            if let Some(path) = call_id.as_deref().and_then(|id| call_paths.get(id)) {
                paths.push(path.clone());
            }
        }
        (ArtifactOrigin::Tool, paths)
    } else {
        return Vec::new();
    };

    let recorded_bytes = meta.and_then(recorded_bytes);
    let mut observations = Vec::new();
    let mut seen = BTreeSet::new();
    raw_paths.retain(|path| seen.insert(path.clone()));
    for raw in raw_paths {
        let Some(path) = workspace_relative(workspace, &raw) else {
            continue;
        };
        observations.push(Observation {
            reference: format!("file:{path}"),
            path: Some(path),
            blob: None,
            generation: ArtifactGeneration {
                origin,
                seq: event.seq,
                turn: event.turn,
                step: event.step,
                call_id: call_id.clone(),
                tool: Some(tool.to_string()),
                recorded_bytes,
            },
        });
    }
    observations
}

fn attachment_observations(event: &Event) -> Vec<Observation> {
    let Some(attachments) = event
        .payload
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|payload| payload.get("attachments"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut observations = Vec::new();
    let mut seen = BTreeSet::new();
    for attachment in attachments {
        let Some(attachment) = attachment.as_object() else {
            continue;
        };
        let Some(blob) = attachment.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_name(blob) || !seen.insert(blob.to_string()) {
            continue;
        }
        observations.push(Observation {
            reference: format!("blob:{blob}"),
            path: None,
            blob: Some(blob.to_string()),
            generation: ArtifactGeneration {
                origin: ArtifactOrigin::Blob,
                seq: event.seq,
                turn: event.turn,
                step: event.step,
                call_id: None,
                tool: None,
                recorded_bytes: attachment.get("bytes").and_then(Value::as_u64),
            },
        });
    }
    observations
}

fn recorded_bytes(meta: &Map<String, Value>) -> Option<u64> {
    meta.get("bytes")
        .or_else(|| meta.get("size"))
        .and_then(Value::as_u64)
}

fn file_version(workspace: &Path, relative: &str) -> (Option<ArtifactVersion>, ArtifactState) {
    let full = workspace.join(relative);
    let metadata = match fs::metadata(&full) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return (None, ArtifactState::Missing)
        }
        Err(_) => return (None, ArtifactState::Unknown),
    };
    if !metadata.is_file() {
        return (None, ArtifactState::Missing);
    }
    let root = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    if let Ok(canonical) = fs::canonicalize(&full) {
        if !canonical.starts_with(&root) {
            return (None, ArtifactState::Unknown);
        }
    }
    match digest_file(&full) {
        Ok((bytes, digest)) => (
            Some(ArtifactVersion { bytes, digest }),
            ArtifactState::Ready,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (None, ArtifactState::Missing),
        Err(_) => (None, ArtifactState::Unknown),
    }
}

fn blob_version(blob: &str, blobs: Option<&Blobs>) -> (Option<ArtifactVersion>, ArtifactState) {
    let Some(blobs) = blobs else {
        return (None, ArtifactState::Unknown);
    };
    let Ok(path) = blobs.path_for(blob) else {
        return (None, ArtifactState::Unknown);
    };
    if !path.is_file() {
        return (None, ArtifactState::Missing);
    }
    match digest_file(&path) {
        Ok((bytes, digest)) => (
            Some(ArtifactVersion { bytes, digest }),
            ArtifactState::Ready,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (None, ArtifactState::Missing),
        Err(_) => (None, ArtifactState::Unknown),
    }
}

fn verification_for(
    report: Option<&CompletionReport>,
    path: &str,
    version: Option<&ArtifactVersion>,
) -> Option<ArtifactVerification> {
    let report = report?;
    let evidence = report
        .evidence
        .iter()
        .find(|evidence| normalize_relative(&evidence.path).as_deref() == Some(path))?;
    let checks: Vec<ArtifactCheck> = report
        .checks
        .iter()
        .filter(|check| check_target_path(&check.name).as_deref() == Some(path))
        .map(|check| ArtifactCheck {
            name: check.name.clone(),
            passed: check.passed,
        })
        .collect();
    // Evidence also records source files the checks read. Only a path named by
    // an acceptance check carries a verification summary for this artifact.
    if checks.is_empty() {
        return None;
    }
    let matches = version
        .map(|version| version.digest == evidence.digest && version.bytes == evidence.bytes)
        .unwrap_or(false);
    let status = match report.outcome {
        Outcome::Verified if matches => VerificationStatus::Verified,
        Outcome::Verified => VerificationStatus::Stale,
        _ => VerificationStatus::NotVerified,
    };
    let passed_checks = checks.iter().filter(|check| check.passed).count();
    Some(ArtifactVerification {
        status,
        outcome: report.outcome,
        verified_digest: Some(evidence.digest.clone()),
        verified_bytes: Some(evidence.bytes),
        total_checks: checks.len(),
        passed_checks,
        checks,
        unverified: report.unverified.len(),
    })
}

fn check_target_path(name: &str) -> Option<String> {
    let (_, target) = name.split_once(':')?;
    normalize_relative(target)
}

fn final_state(
    generations: &[ArtifactGeneration],
    version: Option<&ArtifactVersion>,
    verification: Option<&ArtifactVerification>,
    initial: ArtifactState,
) -> ArtifactState {
    if initial != ArtifactState::Ready {
        return initial;
    }
    let Some(version) = version else {
        return ArtifactState::Unknown;
    };
    if let Some(recorded) = generations
        .iter()
        .filter(|generation| generation.recorded_bytes.is_some())
        .max_by_key(|generation| generation.seq)
        .and_then(|generation| generation.recorded_bytes)
    {
        if recorded != version.bytes {
            return ArtifactState::Changed;
        }
    }
    if let Some(verification) = verification {
        if let Some(bytes) = verification.verified_bytes {
            if bytes != version.bytes {
                return ArtifactState::Changed;
            }
        }
        if let Some(digest) = verification.verified_digest.as_deref() {
            if digest != version.digest {
                return ArtifactState::Changed;
            }
        }
    }
    ArtifactState::Ready
}

/// Normalize a workspace-relative path for storage in the manifest.
fn normalize_relative(raw: &str) -> Option<String> {
    let raw = raw.trim().replace('\\', "/");
    if raw.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ if part.contains(':') => return None,
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Turn a path recorded by a tool into a workspace-relative one. Absolute
/// paths outside the workspace and paths containing `..` are refused.
fn workspace_relative(workspace: &Path, raw: &str) -> Option<String> {
    let raw = strip_verbatim(raw.trim());
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(&raw);
    if path.is_absolute() || path.has_root() {
        let workspace_abs = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        let target_abs = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(&raw));
        let workspace_text = normalized_absolute(&workspace_abs);
        let target_text = normalized_absolute(&target_abs);
        let relative = strip_prefix_path(&target_text, &workspace_text)?;
        normalize_relative(relative)
    } else {
        normalize_relative(&raw)
    }
}

fn strip_verbatim(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => text.to_string(),
    }
}

fn normalized_absolute(path: &Path) -> String {
    let text = strip_verbatim(&path.to_string_lossy()).replace('\\', "/");
    let collapsed: Vec<&str> = text
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let joined = collapsed.join("/");
    if text.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

fn strip_prefix_path<'a>(candidate: &'a str, root: &str) -> Option<&'a str> {
    let root = root.trim_end_matches('/');
    if root.is_empty() || candidate.len() <= root.len() {
        return None;
    }
    let (head, rest) = candidate.split_at(root.len());
    let same = if cfg!(windows) {
        head.eq_ignore_ascii_case(root)
    } else {
        head == root
    };
    if !same {
        return None;
    }
    rest.strip_prefix('/')
}

/// Streaming content digest, the same FNV-1a variant `acceptance::digest_bytes`
/// uses for evidence, so the manifest and acceptance compare the same string.
fn digest_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = fs::File::open(path)?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut bytes = 0u64;
    let mut buffer = [0u8; 8192];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        for byte in &buffer[..read] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    let mut out = String::with_capacity(16);
    let mut remaining = hash;
    for _ in 0..16 {
        use std::fmt::Write as _;
        let _ = write!(out, "{:x}", remaining & 0xf);
        remaining >>= 4;
    }
    Ok((bytes, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acceptance::{Acceptance, TaskLimits, TaskSpec};
    use h_agent_session::Event;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "h-agent-artifacts-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, relative: &str, body: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("parent");
            }
            fs::write(path, body).expect("write fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn event(seq: u64, turn: u32, step: u32, typ: EventType, payload: Value) -> Event {
        let mut event = Event::new("s", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event.step = step;
        event
    }

    fn present_event(seq: u64, absolute: &Path, size: u64) -> Event {
        event(
            seq,
            1,
            2,
            EventType::TOOL_RESULT,
            json!({
                "callId": "p1",
                "tool": "present",
                "ok": true,
                "output": "SECRET-TOOL-OUTPUT must not appear",
                "meta": {"path": absolute.to_string_lossy(), "size": size},
            }),
        )
    }

    fn ledger(root: &Path) -> TaskSpec {
        write_file(root, "warehouse.csv", "sku,count\nA-1,5\nB-2,3\n");
        write_file(root, "store.csv", "sku,count\nA-1,2\nB-2,3\n");
        let report = crate::acceptance::reconcile_files(
            &root.join("warehouse.csv"),
            &root.join("store.csv"),
        )
        .expect("recompute");
        write_file(
            root,
            "reconcile.json",
            &serde_json::to_string(&report).expect("json"),
        );
        TaskSpec {
            goal: "reconcile".to_string(),
            limits: TaskLimits::default(),
            deliverables: vec!["reconcile.json".to_string()],
            acceptances: vec![
                Acceptance::Exists {
                    path: "reconcile.json".to_string(),
                },
                Acceptance::NonEmpty {
                    path: "reconcile.json".to_string(),
                },
                Acceptance::Reconcile {
                    warehouse: "warehouse.csv".to_string(),
                    store: "store.csv".to_string(),
                    report: "reconcile.json".to_string(),
                },
            ],
        }
    }

    fn write_file(root: &Path, relative: &str, body: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent");
        }
        fs::write(path, body).expect("write fixture");
    }

    #[test]
    fn events_present_and_acceptance_link_into_one_locatable_entry() {
        let dir = TempDir::new("join");
        let spec = ledger(&dir.path);
        let report = spec.judge(&dir.path);
        assert!(report.is_verified(), "{report:?}");
        let size = fs::metadata(dir.path.join("reconcile.json"))
            .expect("meta")
            .len();
        let chart_body = "<svg></svg>\n";
        dir.write("reports/trend.svg", chart_body);
        let events = vec![
            event(
                1,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "w1", "tool": "fs_write", "args": {"path": "reconcile.json"}}),
            ),
            event(
                2,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({
                    "callId": "w1",
                    "tool": "fs_write",
                    "ok": true,
                    "output": "SECRET-TOOL-OUTPUT must not appear",
                    "meta": {"path": "reconcile.json", "bytes": size},
                }),
            ),
            present_event(3, &dir.path.join("reconcile.json"), size),
            event(
                4,
                1,
                2,
                EventType::TOOL_RESULT,
                json!({
                    "callId": "c1",
                    "tool": "chart",
                    "ok": true,
                    "meta": {"path": "reports/trend.svg", "bytes": chart_body.len()},
                }),
            ),
        ];

        let manifest = ArtifactManifest::collect(&dir.path, &events, None, Some(&report));
        let entry = manifest
            .find("file:reconcile.json")
            .expect("reconcile entry");
        assert_eq!(entry.state, ArtifactState::Ready);
        assert_eq!(
            entry
                .generations
                .iter()
                .map(|generation| generation.origin)
                .collect::<Vec<_>>(),
            vec![
                ArtifactOrigin::Tool,
                ArtifactOrigin::Present,
                ArtifactOrigin::Acceptance
            ]
        );
        assert_eq!(entry.generations[0].seq, 2);
        assert_eq!(entry.generations[0].tool.as_deref(), Some("fs_write"));
        assert_eq!(entry.generations[1].seq, 3);
        assert_eq!(entry.generations[1].call_id.as_deref(), Some("p1"));
        let verification = entry.verification.as_ref().expect("verification");
        assert_eq!(verification.status, VerificationStatus::Verified);
        assert_eq!(verification.outcome, Outcome::Verified);
        assert_eq!(verification.total_checks, 3);
        assert_eq!(verification.passed_checks, 3);
        assert!(verification
            .checks
            .iter()
            .any(|check| check.name == "reconcile:reconcile.json" && check.passed));
        let locator = entry.locator();
        assert!(manifest.find_locator(&locator).is_some());
        assert!(manifest
            .find_locator("file:reconcile.json@0000000000000000")
            .is_none());
        assert_eq!(manifest.verified().len(), 1);
        assert!(manifest.changed().is_empty());
        assert!(manifest.missing().is_empty());

        let chart = manifest
            .find("file:reports/trend.svg")
            .expect("chart entry");
        assert_eq!(chart.generations[0].tool.as_deref(), Some("chart"));
        assert!(chart.verification.is_none());

        let serialized = format!("{manifest:?}");
        assert!(!serialized.contains("SECRET-TOOL-OUTPUT"), "{serialized}");
        assert!(!serialized.contains("SECRET-TOOL"), "{serialized}");
    }

    #[test]
    fn changed_or_missing_bytes_invalidate_the_old_acceptance() {
        let dir = TempDir::new("stale");
        let spec = ledger(&dir.path);
        let report = spec.judge(&dir.path);
        let events = vec![present_event(
            1,
            &dir.path.join("reconcile.json"),
            fs::metadata(dir.path.join("reconcile.json"))
                .expect("meta")
                .len(),
        )];

        let first = ArtifactManifest::collect(&dir.path, &events, None, Some(&report));
        assert_eq!(first.missing().len(), 0);
        assert_eq!(first.verified().len(), 1);
        assert_eq!(
            first.find("file:reconcile.json").expect("entry").state,
            ArtifactState::Ready
        );

        // Rewriting the file changes the digest: old verification is stale, and
        // the manifest does not treat the previous verdict as covering it.
        let original = fs::read_to_string(dir.path.join("reconcile.json")).expect("read");
        dir.write("reconcile.json", &format!("{original}\n"));
        let changed = ArtifactManifest::collect(&dir.path, &events, None, Some(&report));
        let entry = changed.find("file:reconcile.json").expect("entry");
        assert_eq!(entry.state, ArtifactState::Changed);
        assert_eq!(
            entry.verification.as_ref().expect("verification").status,
            VerificationStatus::Stale
        );
        assert_eq!(changed.changed().len(), 1);
        assert!(changed.verified().is_empty());
        assert!(changed.find_locator(&entry.locator()).is_some());

        fs::remove_file(dir.path.join("reconcile.json")).expect("remove");
        let missing = ArtifactManifest::collect(&dir.path, &events, None, Some(&report));
        let entry = missing.find("file:reconcile.json").expect("entry");
        assert_eq!(entry.state, ArtifactState::Missing);
        assert!(entry.version.is_none());
        assert_eq!(
            entry.verification.as_ref().expect("verification").status,
            VerificationStatus::Stale
        );
        assert_eq!(missing.missing().len(), 1);
        assert!(missing.find_locator(&entry.locator()).is_some());
    }

    #[test]
    fn blobs_are_listed_without_body_and_unknown_is_not_reported_missing() {
        let dir = TempDir::new("blobs");
        let blob_root = dir.path.join("blobs");
        let blobs = Blobs::new(&blob_root);
        let id = blobs.put(b"SECRET-BLOB-BODY").expect("put");
        let events = vec![event(
            7,
            2,
            1,
            EventType::USER_MESSAGE,
            json!({
                "text": "see attachment",
                "attachments": [{"kind": "image", "id": id, "name": "shot.png", "bytes": 16}]
            }),
        )];

        let manifest = ArtifactManifest::collect(&dir.path, &events, Some(&blobs), None);
        let entry = manifest.find(&format!("blob:{id}")).expect("blob entry");
        assert_eq!(entry.state, ArtifactState::Ready);
        assert_eq!(entry.generations[0].origin, ArtifactOrigin::Blob);
        assert_eq!(entry.generations[0].seq, 7);
        assert_eq!(
            entry.version.as_ref().expect("version").bytes,
            "SECRET-BLOB-BODY".len() as u64
        );
        assert!(!format!("{manifest:?}").contains("SECRET-BLOB-BODY"));

        // Without a blob store the body cannot be inspected: unknown, not missing.
        let unread = ArtifactManifest::collect(&dir.path, &events, None, None);
        assert_eq!(
            unread.find(&format!("blob:{id}")).expect("entry").state,
            ArtifactState::Unknown
        );

        fs::remove_file(blobs.path_for(&id).expect("path")).expect("remove");
        let missing = ArtifactManifest::collect(&dir.path, &events, Some(&blobs), None);
        assert_eq!(
            missing.find(&format!("blob:{id}")).expect("entry").state,
            ArtifactState::Missing
        );
    }

    #[test]
    fn producer_falls_back_to_call_arguments_and_ignores_readers_or_failures() {
        let dir = TempDir::new("fallback");
        dir.write("out/deck.pptx", "pptx");
        let events = vec![
            event(
                1,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "w1", "tool": "office_write", "args": {"path": "out/deck.pptx"}}),
            ),
            event(
                2,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "w1", "tool": "office_write", "ok": true, "output": "ok"}),
            ),
            event(
                3,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "r1", "tool": "fs_read", "ok": true, "output": "text"}),
            ),
            event(
                4,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "r2", "tool": "lsp", "ok": true, "meta": {"path": "out/deck.pptx"}}),
            ),
            event(
                5,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "w2", "tool": "fs_write", "ok": false, "meta": {"path": "broken.txt"}}),
            ),
        ];
        let manifest = ArtifactManifest::collect(&dir.path, &events, None, None);
        assert_eq!(manifest.entries().len(), 1);
        let entry = manifest.find("file:out/deck.pptx").expect("entry");
        assert_eq!(entry.state, ArtifactState::Ready);
        assert_eq!(entry.generations[0].tool.as_deref(), Some("office_write"));
        assert_eq!(entry.generations[0].call_id.as_deref(), Some("w1"));
    }

    #[test]
    fn paths_outside_the_workspace_do_not_enter_the_manifest() {
        let dir = TempDir::new("outside");
        let sibling = dir.path.with_extension("outside.txt");
        fs::write(&sibling, "secret").expect("sibling");
        let events = vec![
            event(
                1,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({
                    "callId": "p1",
                    "tool": "present",
                    "ok": true,
                    "meta": {"path": sibling.to_string_lossy(), "size": 6},
                }),
            ),
            event(
                2,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({
                    "callId": "w1",
                    "tool": "fs_write",
                    "ok": true,
                    "meta": {"path": "../outside.txt", "bytes": 6},
                }),
            ),
            event(
                3,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({
                    "callId": "p2",
                    "tool": "present",
                    "ok": true,
                    "meta": {
                        "path": "remote/report.md",
                        "size": 6,
                        "remoteTarget": "user@host"
                    },
                }),
            ),
        ];
        let manifest = ArtifactManifest::collect(&dir.path, &events, None, None);
        assert!(manifest.entries().is_empty(), "{manifest:?}");
        let _ = fs::remove_file(sibling);
    }

    #[test]
    fn a_report_without_tool_events_still_lists_evidence() {
        let dir = TempDir::new("report-only");
        let spec = ledger(&dir.path);
        let report = spec.judge(&dir.path);
        let manifest = ArtifactManifest::collect(&dir.path, &[], None, Some(&report));
        let entry = manifest
            .find("file:reconcile.json")
            .expect("report evidence entry");
        assert_eq!(entry.state, ArtifactState::Ready);
        assert_eq!(entry.generations[0].origin, ArtifactOrigin::Acceptance);
        assert_eq!(
            entry.verification.as_ref().expect("verification").status,
            VerificationStatus::Verified
        );
        // Source tables are evidence too, but no acceptance check names them.
        let source = manifest
            .find("file:warehouse.csv")
            .expect("source evidence");
        assert!(source.verification.is_none());
    }

    #[test]
    fn streaming_digest_matches_acceptance_digest() {
        let dir = TempDir::new("digest");
        let body = b"reproducible delivery\n";
        dir.write("a.txt", "reproducible delivery\n");
        let (bytes, digest) = digest_file(&dir.path.join("a.txt")).expect("digest");
        assert_eq!(bytes, body.len() as u64);
        assert_eq!(digest, crate::acceptance::digest_bytes(body));
    }
}
