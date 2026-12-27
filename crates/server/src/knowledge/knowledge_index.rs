//! The project knowledge index: one lexical search over workspace docs, skill
//! instructions and past session transcripts.
//!
//! There is no derived index file on disk: every call reads bounded slices of
//! the three sources and ranks passages with the same scorer as memory recall
//! ([`crate::memory_recall`]), so `matchedTerms` means the same thing in both
//! places and an edited or deleted document is reflected on the next call.
//! The repository is never pushed into a prompt: the model asks a question and
//! gets back a handful of cited passages.
//!
//! Every hit carries where it came from, so an answer can name its evidence:
//! `source` is `docs`, `skills` or `sessions`; `reference` is the workspace
//! relative path, the skill's `SKILL.md` path, or the session id; `line` is the
//! 1-based line in that file (for sessions, the JSONL record line).
//!
//! One broken or oversized input is a note, never a failed search: a session
//! log with a torn line or a document that is not UTF-8 is skipped and counted
//! in `notes` while the other sources still answer.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use h_agent_core::error::ErrorKind;
use h_agent_core::{Event, EventType};
use serde::Serialize;
use serde_json::Value;

use crate::memory_recall;
use crate::server::{session_title, valid_session_id};

/// Hits a search returns when the caller does not ask for a number.
pub const DEFAULT_LIMIT: usize = 8;
/// Hard ceiling for one search, so a broad query cannot flood a context window.
pub const MAX_LIMIT: usize = 20;

/// Which collection a hit came from. Declaration order is also the tie-break
/// order for equal scores (docs, then skills, then sessions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeSource {
    Docs,
    Skills,
    Sessions,
}

impl KnowledgeSource {
    /// Every source, in the order equal-score hits are listed.
    pub const ALL: [KnowledgeSource; 3] = [Self::Docs, Self::Skills, Self::Sessions];

    /// Parse the tool spelling (`docs`, `skills`, `sessions`), case-insensitive.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "docs" => Some(Self::Docs),
            "skills" => Some(Self::Skills),
            "sessions" => Some(Self::Sessions),
            _ => None,
        }
    }

    /// The spelling used in tool arguments, results and citations.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Docs => "docs",
            Self::Skills => "skills",
            Self::Sessions => "sessions",
        }
    }
}

/// One skill's `SKILL.md`, already read by the caller.
///
/// The CLI owns skill discovery (`h_agent_skill::scan`), path expansion and
/// the size cap; this module only searches what it is handed and keeps the
/// given path and line numbers so a citation points at the real file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDoc {
    pub name: String,
    pub path: String,
    pub text: String,
}

/// One ranked passage with the anchor needed to cite it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeHit {
    pub source: KnowledgeSource,
    /// Workspace-relative path (docs), `SKILL.md` path (skills), or session id.
    pub reference: String,
    /// Section heading, file name, skill name or session title.
    pub title: String,
    /// 1-based line number in `reference` (JSONL record line for sessions).
    pub line: u64,
    pub snippet: String,
    pub score: u64,
    pub matched_terms: Vec<String>,
}

/// How many inputs of each source were actually read for one search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scanned {
    pub docs: u64,
    pub skills: u64,
    pub sessions: u64,
}

/// The complete answer to one knowledge search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeReport {
    pub query: String,
    pub terms: Vec<String>,
    pub sources: Vec<String>,
    pub scanned: Scanned,
    pub hits: Vec<KnowledgeHit>,
    /// True when hits were dropped or a source stopped at its read cap.
    pub truncated: bool,
    pub notes: Vec<String>,
}

/// One search over the selected collections.
pub struct Request<'a> {
    pub workspace: &'a Path,
    pub data_dir: &'a Path,
    pub skills: &'a [SkillDoc],
    /// Empty means every source.
    pub sources: &'a [KnowledgeSource],
    /// `0` means [`DEFAULT_LIMIT`]; values above [`MAX_LIMIT`] are clamped.
    pub limit: usize,
}

/// Markdown/text extensions the docs source treats as documentation.
const DOC_EXTENSIONS: &[&str] = &["md", "mdx", "markdown", "txt", "rst"];
/// Directories that hold build output or third-party trees, never project docs.
const SKIPPED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "coverage",
    "vendor",
    "venv",
    "__pycache__",
];
/// Read caps: enough for a normal repository, bounded for a giant one.
const MAX_DOC_FILES: usize = 1000;
const MAX_DOC_BYTES: u64 = 512 * 1024;
const MAX_SESSION_FILES: usize = 200;
const MAX_SESSION_BYTES: u64 = 8 * 1024 * 1024;
/// Longest passage one hit may cover, in characters.
const PASSAGE_CHARS: usize = 1200;
/// Context kept on each side of the match inside a snippet.
const SNIPPET_PAD: usize = 90;
/// Directory under the data dir that holds session logs.
const SESSIONS_DIR: &str = "sessions";

/// Search the requested collections and return the top `limit` hits.
pub fn search(request: &Request<'_>, query: &str) -> KnowledgeReport {
    let query = query.trim();
    let terms = memory_recall::terms(query);
    let mut chosen: Vec<KnowledgeSource> = Vec::new();
    let wanted: &[KnowledgeSource] = if request.sources.is_empty() {
        &KnowledgeSource::ALL
    } else {
        request.sources
    };
    for source in wanted {
        if !chosen.contains(source) {
            chosen.push(*source);
        }
    }
    chosen.sort();
    let limit = match request.limit {
        0 => DEFAULT_LIMIT,
        value => value.min(MAX_LIMIT),
    };
    let mut report = KnowledgeReport {
        query: query.to_string(),
        terms: terms.clone(),
        sources: chosen
            .iter()
            .map(|source| source.as_str().to_string())
            .collect(),
        scanned: Scanned::default(),
        hits: Vec::new(),
        truncated: false,
        notes: Vec::new(),
    };
    if terms.is_empty() {
        if !query.is_empty() {
            report
                .notes
                .push("query has no searchable terms (single CJK characters are ignored)".into());
        }
        return report;
    }

    let mut outcomes = Vec::new();
    for source in &chosen {
        let outcome = match source {
            KnowledgeSource::Docs => search_docs(request.workspace, &terms),
            KnowledgeSource::Skills => search_skills(request.skills, &terms),
            KnowledgeSource::Sessions => search_sessions(request.data_dir, &terms),
        };
        match source {
            KnowledgeSource::Docs => report.scanned.docs = outcome.scanned,
            KnowledgeSource::Skills => report.scanned.skills = outcome.scanned,
            KnowledgeSource::Sessions => report.scanned.sessions = outcome.scanned,
        }
        outcomes.push(outcome);
    }
    let mut hits = Vec::new();
    for outcome in outcomes {
        report.notes.extend(outcome.notes);
        report.truncated |= outcome.truncated;
        hits.extend(outcome.hits);
    }
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.reference.cmp(&b.reference))
            .then_with(|| a.line.cmp(&b.line))
    });
    if hits.len() > limit {
        hits.truncate(limit);
        report.truncated = true;
    }
    report.hits = hits;
    report
}

/// What one source contributed to a combined search.
struct Outcome {
    hits: Vec<KnowledgeHit>,
    scanned: u64,
    truncated: bool,
    notes: Vec<String>,
}

impl Outcome {
    fn new() -> Self {
        Self {
            hits: Vec::new(),
            scanned: 0,
            truncated: false,
            notes: Vec::new(),
        }
    }
}

fn search_docs(workspace: &Path, terms: &[String]) -> Outcome {
    let mut outcome = Outcome::new();
    if workspace.as_os_str().is_empty() {
        return outcome;
    }
    if !workspace.is_dir() {
        outcome.notes.push(format!(
            "docs: workspace {} is not a directory",
            workspace.display()
        ));
        return outcome;
    }
    let (files, capped) = collect_docs(workspace);
    if capped {
        outcome.truncated = true;
        outcome.notes.push(format!(
            "docs: stopped after {MAX_DOC_FILES} files; narrow the query or read the file directly"
        ));
    }
    let mut skipped = 0u64;
    for path in files {
        let Some(text) = read_capped(&path, MAX_DOC_BYTES) else {
            skipped += 1;
            continue;
        };
        outcome.scanned += 1;
        let reference = relative_ref(workspace, &path);
        let file_title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        for passage in passages(&text, PASSAGE_CHARS) {
            let title = if passage.heading.is_empty() {
                file_title.as_str()
            } else {
                passage.heading.as_str()
            };
            if let Some(hit) = score_passage(
                KnowledgeSource::Docs,
                &reference,
                title,
                passage.line,
                &passage.text,
                terms,
            ) {
                outcome.hits.push(hit);
            }
        }
    }
    if skipped > 0 {
        outcome.notes.push(format!(
            "docs: skipped {skipped} file(s) over {MAX_DOC_BYTES} bytes or not UTF-8"
        ));
    }
    outcome
}

fn search_skills(skills: &[SkillDoc], terms: &[String]) -> Outcome {
    let mut outcome = Outcome::new();
    for skill in skills {
        outcome.scanned += 1;
        for passage in passages(&skill.text, PASSAGE_CHARS) {
            let title = if passage.heading.is_empty() {
                skill.name.clone()
            } else {
                format!("{} — {}", skill.name, passage.heading)
            };
            if let Some(hit) = score_passage(
                KnowledgeSource::Skills,
                &skill.path,
                &title,
                passage.line,
                &passage.text,
                terms,
            ) {
                outcome.hits.push(hit);
            }
        }
    }
    outcome
}

fn search_sessions(data_dir: &Path, terms: &[String]) -> Outcome {
    let mut outcome = Outcome::new();
    if data_dir.as_os_str().is_empty() {
        return outcome;
    }
    let root = data_dir.join(SESSIONS_DIR);
    if !root.is_dir() {
        return outcome;
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) => {
            outcome.notes.push(format!(
                "sessions: could not list {}: {error}",
                root.display()
            ));
            return outcome;
        }
    };
    let mut files: Vec<(i64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if !valid_session_id(id) {
            continue;
        }
        let path = entry.path();
        // Not following links keeps the search inside the data dir.
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let seconds = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
            .unwrap_or(0);
        files.push((seconds, id.to_string(), path));
    }
    // Newest-active first, id breaks ties: a stable order for equal seconds.
    files.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    if files.len() > MAX_SESSION_FILES {
        outcome.truncated = true;
        outcome.notes.push(format!(
            "sessions: only the {MAX_SESSION_FILES} most recently active logs were searched"
        ));
        files.truncate(MAX_SESSION_FILES);
    }
    let mut unreadable = 0u64;
    for (_, id, path) in files {
        match scan_session(&id, &path, terms) {
            Ok(hits) => {
                outcome.scanned += 1;
                outcome.hits.extend(hits);
            }
            Err(_) => unreadable += 1,
        }
    }
    if unreadable > 0 {
        outcome.notes.push(format!(
            "sessions: skipped {unreadable} log(s) that could not be read"
        ));
    }
    outcome
}

/// Every message of one session log that matches `terms`, anchored to the
/// JSONL line it was read from.
fn scan_session(id: &str, path: &Path, terms: &[String]) -> Result<Vec<KnowledgeHit>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_SESSION_BYTES {
        return Err(format!(
            "is {} bytes, above the {MAX_SESSION_BYTES} byte read cap",
            metadata.len()
        ));
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut meta = h_agent_session::SessionMeta::default();
    let mut first_message: Option<String> = None;
    let mut messages: Vec<(u64, String)> = Vec::new();
    let mut saw_event = false;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let raw = line.map_err(|error| error.to_string())?;
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let event = match Event::from_value(record) {
            Ok(event) => event,
            Err(error) if error.kind() == ErrorKind::UnsupportedVersion => {
                return Err(format!(
                    "is not a log this build can read: {}",
                    crate::diagnostic::short(&error.to_string())
                ));
            }
            Err(_) => continue,
        };
        saw_event = true;
        let _ = meta.apply(&event);
        let typ = event.typ.as_str();
        if typ != EventType::USER_MESSAGE.0 && typ != EventType::ASSISTANT_MESSAGE.0 {
            continue;
        }
        let text = h_agent_runtime::session::payload_str(event.payload.as_ref(), &["text"]);
        if text.is_empty() {
            continue;
        }
        if typ == EventType::USER_MESSAGE.0 && first_message.is_none() {
            let folded = session_title(&text);
            if !folded.is_empty() {
                first_message = Some(folded);
            }
        }
        messages.push((index as u64 + 1, text));
    }
    if !saw_event {
        return Err("holds no event this build can read".to_string());
    }
    let title = meta.display_title(first_message.as_deref());
    let title = if title.is_empty() {
        id.to_string()
    } else {
        title
    };
    let mut hits = Vec::new();
    for (line, text) in messages {
        for piece in char_windows(text.trim(), PASSAGE_CHARS) {
            if let Some(hit) =
                score_passage(KnowledgeSource::Sessions, id, &title, line, &piece, terms)
            {
                hits.push(hit);
            }
        }
    }
    Ok(hits)
}

/// Candidate documentation files under `workspace`, sorted for a stable scan.
///
/// Hidden directories and build/vendor trees are skipped, as are symbolic
/// links (following one could leave the workspace). `capped` says whether the
/// file limit stopped the walk before every directory was visited.
fn collect_docs(workspace: &Path) -> (Vec<PathBuf>, bool) {
    let mut out = Vec::new();
    let mut stack = vec![workspace.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            let kind = metadata.file_type();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if name.starts_with('.') || SKIPPED_DIRS.contains(&name) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !kind.is_file() || !is_doc(&path) {
                continue;
            }
            if out.len() >= MAX_DOC_FILES {
                out.sort();
                return (out, true);
            }
            out.push(path);
        }
    }
    out.sort();
    (out, false)
}

fn is_doc(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    let lower = extension.to_ascii_lowercase();
    DOC_EXTENSIONS.contains(&lower.as_str())
}

fn read_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// `path` relative to `root` with forward slashes, so a citation is stable
/// across platforms.
fn relative_ref(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// One searchable block of a document: where it starts and which heading it
/// falls under.
struct Passage {
    line: u64,
    heading: String,
    text: String,
}

/// Split `text` into passages of at most `max_chars` characters.
///
/// A heading line closes the previous passage and becomes the next passage's
/// heading (the heading line itself is not repeated in the body). Blank lines
/// separate paragraphs in the source but do not force a split: grouping a few
/// short paragraphs keeps a hit's snippet in its own section.
fn passages(text: &str, max_chars: usize) -> Vec<Passage> {
    let mut out: Vec<Passage> = Vec::new();
    let mut heading = String::new();
    let mut buffer = String::new();
    let mut buffer_chars = 0usize;
    let mut start = 0u64;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index as u64 + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(title) = markdown_heading(trimmed) {
            if !buffer.is_empty() {
                push_passage(&mut out, &mut buffer, &mut buffer_chars, start, &heading);
            }
            heading = title;
            continue;
        }
        for piece in char_windows(trimmed, max_chars) {
            let piece_chars = piece.chars().count();
            if !buffer.is_empty() && buffer_chars + piece_chars + 1 > max_chars {
                push_passage(&mut out, &mut buffer, &mut buffer_chars, start, &heading);
            }
            if buffer.is_empty() {
                start = line_no;
            } else {
                buffer.push('\n');
                buffer_chars += 1;
            }
            buffer.push_str(&piece);
            buffer_chars += piece_chars;
        }
    }
    if !buffer.is_empty() {
        push_passage(&mut out, &mut buffer, &mut buffer_chars, start, &heading);
    }
    out
}

fn push_passage(
    out: &mut Vec<Passage>,
    buffer: &mut String,
    buffer_chars: &mut usize,
    line: u64,
    heading: &str,
) {
    let text = buffer.trim().to_string();
    if !text.is_empty() {
        out.push(Passage {
            line,
            heading: heading.to_string(),
            text,
        });
    }
    buffer.clear();
    *buffer_chars = 0;
}

/// The title of an ATX markdown heading (`## Title`), if `line` is one.
fn markdown_heading(line: &str) -> Option<String> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let title = rest.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.to_string())
    }
}

/// `line` cut into windows of at most `max_chars` characters.
fn char_windows(line: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        return vec![line.to_string()];
    }
    chars
        .chunks(max_chars)
        .map(|chunk| chunk.iter().collect())
        .collect()
}

/// Score one passage; `None` when no term matched its text or title.
fn score_passage(
    source: KnowledgeSource,
    reference: &str,
    title: &str,
    line: u64,
    text: &str,
    terms: &[String],
) -> Option<KnowledgeHit> {
    let body_score = memory_recall::score(text, terms);
    let title_score = memory_recall::score(title, terms);
    let score = body_score + title_score;
    if score == 0 {
        return None;
    }
    let combined = format!("{title}\n{text}");
    let focus = if body_score > 0 { text } else { title };
    Some(KnowledgeHit {
        source,
        reference: reference.to_string(),
        title: title.to_string(),
        line,
        snippet: snippet_for(focus, terms),
        score: score as u64,
        matched_terms: memory_recall::matched_terms(&combined, terms),
    })
}

/// A single-line excerpt around the earliest match of any term, with `…`
/// where text was cut.
fn snippet_for(text: &str, terms: &[String]) -> String {
    let lowered = text.to_lowercase();
    let mut found: Option<(usize, usize)> = None;
    for term in terms {
        if let Some(byte) = lowered.find(term.as_str()) {
            let at = lowered[..byte].chars().count();
            let width = term.chars().count();
            if found.is_none_or(|(best, _)| at < best) {
                found = Some((at, width));
            }
        }
    }
    let (at, width) = found.unwrap_or((0, 0));
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(SNIPPET_PAD);
    let end = (at + width + SNIPPET_PAD).min(chars.len());
    let cut: String = chars[start..end].iter().collect();
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(&cut.split_whitespace().collect::<Vec<_>>().join(" "));
    if end < chars.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-knowledge-index-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_session(data_dir: &Path, id: &str, lines: &[Value]) {
        let sessions = data_dir.join("sessions");
        fs::create_dir_all(&sessions).expect("sessions dir");
        let mut text = String::new();
        for (index, payload) in lines.iter().enumerate() {
            let record = json!({
                "v": 1,
                "seq": index as u64 + 1,
                "id": format!("{:032x}", index + 1),
                "ts": 1_794_787_200_000i64 + index as i64,
                "session": id,
                "turn": 1,
                "type": payload["type"],
                "payload": payload["payload"],
            });
            text.push_str(&serde_json::to_string(&record).expect("encode"));
            text.push('\n');
        }
        fs::write(sessions.join(format!("{id}.jsonl")), text).expect("write log");
    }

    #[test]
    fn passages_keep_heading_and_line_numbers() {
        let text =
            "# Build\n\nThe build uses MSVC.\n\n## Deploy\n\nDeploy on Fridays is forbidden.\n";
        let list = passages(text, PASSAGE_CHARS);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].heading, "Build");
        assert_eq!(list[0].line, 3);
        assert!(list[0].text.contains("MSVC"));
        assert_eq!(list[1].heading, "Deploy");
        assert_eq!(list[1].line, 7);
    }

    #[test]
    fn long_paragraphs_are_cut_on_character_boundaries() {
        let text = "测试".repeat(20);
        let list = passages(&text, 10);
        assert!(list.len() > 1);
        for passage in &list {
            assert!(passage.text.chars().count() <= 10, "{}", passage.text);
        }
    }

    #[test]
    fn docs_skills_and_sessions_all_answer_with_a_citable_anchor() {
        let dir = scratch("all");
        let workspace = dir.join("project");
        let data_dir = dir.join("data");
        fs::create_dir_all(workspace.join("docs")).expect("workspace");
        fs::create_dir_all(workspace.join("node_modules")).expect("node_modules");
        fs::write(
            workspace.join("docs/guide.md"),
            "# Compiler\n\nThe Windows build uses MSVC.\n",
        )
        .expect("doc");
        fs::write(
            workspace.join("node_modules/ignored.md"),
            "MSVC in node_modules",
        )
        .expect("ignored");
        write_session(
            &data_dir,
            "session-1",
            &[
                json!({"type": "user/message", "payload": {"text": "why does MSVC fail?"}}),
                json!({"type": "assistant/message", "payload": {"text": "Set up the MSVC toolchain."}}),
            ],
        );
        let skills = vec![SkillDoc {
            name: "build-helper".to_string(),
            path: "/skills/build-helper/SKILL.md".to_string(),
            text: "# When to use\n\nUse when the MSVC linker is missing.\n".to_string(),
        }];
        let report = search(
            &Request {
                workspace: &workspace,
                data_dir: &data_dir,
                skills: &skills,
                sources: &[],
                limit: DEFAULT_LIMIT,
            },
            "MSVC",
        );
        assert_eq!(report.sources, vec!["docs", "skills", "sessions"]);
        assert_eq!(report.scanned.docs, 1);
        assert_eq!(report.scanned.skills, 1);
        assert_eq!(report.scanned.sessions, 1);
        let docs = report
            .hits
            .iter()
            .find(|hit| hit.source == KnowledgeSource::Docs)
            .expect("docs hit");
        assert_eq!(docs.reference, "docs/guide.md");
        assert_eq!(docs.title, "Compiler");
        assert_eq!(docs.line, 3);
        assert!(docs.snippet.contains("MSVC"));
        assert_eq!(docs.matched_terms, vec!["msvc"]);
        let skills_hit = report
            .hits
            .iter()
            .find(|hit| hit.source == KnowledgeSource::Skills)
            .expect("skills hit");
        assert_eq!(skills_hit.reference, "/skills/build-helper/SKILL.md");
        assert_eq!(skills_hit.line, 3);
        let session_hits: Vec<&KnowledgeHit> = report
            .hits
            .iter()
            .filter(|hit| hit.source == KnowledgeSource::Sessions)
            .collect();
        assert_eq!(session_hits.len(), 2);
        let session = session_hits
            .iter()
            .find(|hit| hit.line == 2)
            .expect("assistant message hit");
        assert_eq!(session.reference, "session-1");
        assert!(session.snippet.contains("MSVC toolchain"));
        assert_eq!(session.title, "why does MSVC fail?");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_and_limit_narrow_the_answer_and_report_truncation() {
        let dir = scratch("narrow");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(
            workspace.join("README.md"),
            "# A\n\nthe build flag\n\n# B\n\nthe build script\n\n# C\n\nthe build step\n",
        )
        .expect("readme");
        let request = Request {
            workspace: &workspace,
            data_dir: &dir,
            skills: &[],
            sources: &[KnowledgeSource::Docs],
            limit: 2,
        };
        let report = search(&request, "build");
        assert_eq!(report.hits.len(), 2);
        assert!(report.truncated);
        assert_eq!(report.sources, vec!["docs"]);
        assert_eq!(report.scanned.skills, 0);
        let only_sessions = search(
            &Request {
                workspace: &workspace,
                data_dir: &dir,
                skills: &[],
                sources: &[KnowledgeSource::Sessions],
                limit: 2,
            },
            "build",
        );
        assert!(only_sessions.hits.is_empty());
        assert_eq!(only_sessions.scanned.docs, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_single_cjk_character_is_not_a_search_term_and_says_so() {
        let dir = scratch("cjk");
        let report = search(
            &Request {
                workspace: &dir,
                data_dir: &dir,
                skills: &[],
                sources: &[KnowledgeSource::Docs],
                limit: DEFAULT_LIMIT,
            },
            "中",
        );
        assert!(report.hits.is_empty());
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("no searchable terms")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_session_log_is_skipped_while_the_healthy_one_still_matches() {
        let dir = scratch("torn");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        write_session(
            &dir,
            "healthy",
            &[json!({"type": "user/message", "payload": {"text": "remember the deploy freeze"}})],
        );
        let sessions = dir.join("sessions");
        fs::write(sessions.join("broken.jsonl"), "not json\n").expect("broken log");
        let report = search(
            &Request {
                workspace: &workspace,
                data_dir: &dir,
                skills: &[],
                sources: &[KnowledgeSource::Sessions],
                limit: DEFAULT_LIMIT,
            },
            "deploy freeze",
        );
        assert_eq!(report.scanned.sessions, 1);
        assert_eq!(report.hits.len(), 1);
        assert_eq!(report.hits[0].reference, "healthy");
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("skipped 1 log")));
        let _ = fs::remove_dir_all(&dir);
    }
}
