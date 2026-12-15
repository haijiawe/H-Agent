//! `repo_map`: a bounded, read-only structural sketch of the workspace.
//!
//! This is a heuristic index, not a semantic one. It extracts definition-shaped
//! lines with regular expressions and ranks them by how often their names occur
//! in the files it actually read. That is enough for an agent to find the likely
//! entry points without pretending to be a compiler; the result says `heuristic`
//! and reports exactly what was skipped or cut.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use regex::Regex;
use serde_json::json;

use crate::contract::{
    Call, Result, Tool, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE, ERR_BAD_ARGS,
};
use crate::truncate::{truncate, Limits};

const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_SCAN_BYTES: u64 = 64 << 20;
const DEFAULT_FILES: usize = 200;
const MAX_FILES: usize = 1000;
const DEFAULT_SYMBOLS: usize = 200;
const MAX_SYMBOLS: usize = 2000;
const DEFAULT_OUTPUT_BYTES: i64 = 16 << 10;
const BUDGET: Duration = Duration::from_secs(20);
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "bin",
    ".haijiawe",
    "dist",
    "build",
    ".cache",
    "vendor",
];

/// One definition line. `kind` is the keyword that introduced it, so a reader
/// can tell a `struct` from a `fn` without opening the file.
#[derive(Debug, Clone)]
struct Symbol {
    file: String,
    line: usize,
    kind: String,
    name: String,
    score: u64,
}

#[derive(Debug, Default)]
struct Scan {
    symbols: Vec<Symbol>,
    references: HashMap<String, usize>,
    files_scanned: usize,
    files_skipped: usize,
    bytes_read: u64,
    deadline_hit: bool,
}

/// The tool. It holds only limits; every call scans a fresh view.
pub struct RepoMapTool {
    limits: Limits,
}

impl RepoMapTool {
    pub fn new(limits: Limits) -> Self {
        Self { limits }
    }
}

impl Tool for RepoMapTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "repo_map".into(),
            description: "Map definitions in the workspace without changing anything. Reads source files, extracts function/class/type/module definitions heuristically, and ranks them by name frequency and proximity to focus. Use it to find entry points before opening files; it is approximate and reports what it skipped or truncated.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Directory to start at, relative to the workspace. Defaults to the workspace root."},
                    "focus": {"type": "string", "description": "Optional path fragment or symbol name to rank nearby definitions first."},
                    "maxFiles": {"type": "integer", "description": "Maximum files to show (1-1000). Defaults to 200."},
                    "maxSymbols": {"type": "integer", "description": "Maximum symbols to show (1-2000). Defaults to 200."},
                    "maxBytes": {"type": "integer", "description": "Maximum output bytes. Defaults to 16384 and never exceeds the turn's tool budget."}
                }
            }),
        }
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn timeout(&self) -> Option<Duration> {
        Some(BUDGET)
    }

    fn call(&self, call: Call) -> Result {
        let root = match call.args.get("path").and_then(|value| value.as_str()) {
            Some(raw) if !raw.trim().is_empty() => match crate::path::resolve(&call.workspace, raw)
            {
                Ok(path) => path,
                Err(error) => return path_error(raw, error),
            },
            _ => match crate::path::resolve(&call.workspace, ".") {
                Ok(path) => path,
                Err(error) => return path_error(".", error),
            },
        };
        if !root.is_dir() {
            return Result::error(ERR_BAD_ARGS, "repo_map: path must name a directory");
        }
        let focus = call
            .args
            .get("focus")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let max_files = clamp_int(call.args.get("maxFiles"), DEFAULT_FILES, 1, MAX_FILES);
        let max_symbols = clamp_int(call.args.get("maxSymbols"), DEFAULT_SYMBOLS, 1, MAX_SYMBOLS);
        let max_bytes = clamp_int(
            call.args.get("maxBytes"),
            DEFAULT_OUTPUT_BYTES as usize,
            256,
            i64::MAX as usize,
        ) as i64;
        let max_bytes = if self.limits.max_bytes > 0 {
            max_bytes.min(self.limits.max_bytes)
        } else {
            max_bytes
        };

        let mut scan = Scan::default();
        scan_tree(&call.workspace, &root, &focus, &call, &mut scan);

        let mut symbols = std::mem::take(&mut scan.symbols);
        for symbol in &mut symbols {
            let refs = scan.references.get(&symbol.name).copied().unwrap_or(0);
            let focus_bonus = focus_score(&symbol.file, &symbol.name, &focus);
            // References dominate; the bonus only breaks ties in a way a human
            // would also use ("the thing I named is probably the thing I mean").
            symbol.score = (refs.min(500) as u64) + focus_bonus;
        }
        symbols.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| left.file.cmp(&right.file))
                .then_with(|| left.line.cmp(&right.line))
                .then_with(|| left.name.cmp(&right.name))
        });
        let total_symbols = symbols.len();
        symbols.truncate(max_symbols);

        // Group after ranking so the output is file-first while the cut is
        // global: a small file with the second-best symbol still appears.
        let mut files: Vec<(String, u64, Vec<Symbol>)> = Vec::new();
        for symbol in symbols {
            if let Some((_, _, list)) = files.iter_mut().find(|(file, _, _)| file == &symbol.file) {
                list.push(symbol);
                continue;
            }
            let score = symbol.score;
            let file = symbol.file.clone();
            files.push((file, score, vec![symbol]));
        }
        files.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let total_files = files.len();
        files.truncate(max_files);

        let mut out = String::new();
        let mut shown_symbols = 0usize;
        for (file, score, list) in &files {
            out.push_str(file);
            if *score > 0 {
                out.push_str(&format!("  [score {score}]"));
            }
            out.push('\n');
            for symbol in list {
                out.push_str(&format!(
                    "  L{} {} {}\n",
                    symbol.line, symbol.kind, symbol.name
                ));
                shown_symbols += 1;
            }
        }
        if out.is_empty() {
            out.push_str("repo_map: no definitions found\n");
        }
        let header = format!(
            "repo map (heuristic): {} symbol(s) in {} file(s) shown; {} file(s) scanned, {} skipped, {} byte(s) read{}\n",
            shown_symbols,
            files.len(),
            scan.files_scanned,
            scan.files_skipped,
            scan.bytes_read,
            if scan.deadline_hit { ", deadline reached" } else { "" }
        );
        if !focus.is_empty() {
            out = format!("focus: {focus}\n{header}{out}");
        } else {
            out = format!("{header}{out}");
        }
        let lim = Limits {
            max_bytes,
            max_lines: self.limits.max_lines,
        };
        let (output, truncated) = truncate(&out, lim);
        let mut result = Result::ok(output)
            .with_meta("heuristic", json!(true))
            .with_meta("symbols", json!(shown_symbols))
            .with_meta("symbolsTotal", json!(total_symbols))
            .with_meta("files", json!(files.len()))
            .with_meta("filesTotal", json!(total_files))
            .with_meta("filesScanned", json!(scan.files_scanned))
            .with_meta("filesSkipped", json!(scan.files_skipped))
            .with_meta("bytesRead", json!(scan.bytes_read))
            .with_meta("deadlineReached", json!(scan.deadline_hit))
            .with_meta(
                "truncated",
                json!(truncated || shown_symbols < total_symbols || files.len() < total_files),
            );
        if truncated {
            result.truncated = true;
        }
        result
    }
}

fn path_error(raw: &str, error: crate::path::PathError) -> Result {
    if crate::path::is_outside(&error) {
        Result::error(
            CODE_OUTSIDE_WORKSPACE,
            format!("repo_map: path {raw:?} is outside the workspace"),
        )
    } else if matches!(&error, crate::path::PathError::Io(err) if err.kind() == io::ErrorKind::NotFound)
    {
        Result::error(CODE_NOT_FOUND, format!("repo_map: path {raw:?} not found"))
    } else {
        Result::error(CODE_IO_ERROR, format!("repo_map: path {raw:?}: {error}"))
    }
}

fn clamp_int(value: Option<&serde_json::Value>, default: usize, min: usize, max: usize) -> usize {
    value
        .and_then(|value| value.as_u64())
        .map(|value| (value as usize).clamp(min, max))
        .unwrap_or(default)
}

fn focus_score(file: &str, name: &str, focus: &str) -> u64 {
    if focus.is_empty() {
        return 0;
    }
    let file_lower = file.to_ascii_lowercase();
    let name_lower = name.to_ascii_lowercase();
    if file_lower.contains(focus) || name_lower.contains(focus) {
        500
    } else if focus.contains('/') && file_lower.starts_with(focus) {
        400
    } else if file_lower.split('/').any(|part| part.contains(focus)) {
        200
    } else {
        0
    }
}

fn scan_tree(workspace: &str, root: &Path, focus: &str, call: &Call, scan: &mut Scan) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if deadline(call) {
            scan.deadline_hit = true;
            return;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => {
                scan.files_skipped += 1;
                continue;
            }
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        for path in paths {
            if deadline(call) {
                scan.deadline_hit = true;
                return;
            }
            let file_type = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata.file_type(),
                Err(_) => {
                    scan.files_skipped += 1;
                    continue;
                }
            };
            if file_type.is_symlink() {
                // A symlink can point outside the workspace even when its name
                // looks local. The map is not the place to follow it.
                scan.files_skipped += 1;
                continue;
            }
            if file_type.is_dir() {
                if is_skipped_dir(&path) {
                    scan.files_skipped += 1;
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !file_type.is_file() || !is_source(&path) {
                continue;
            }
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    scan.files_skipped += 1;
                    continue;
                }
            };
            if metadata.len() > MAX_FILE_BYTES || scan.bytes_read + metadata.len() > MAX_SCAN_BYTES
            {
                scan.files_skipped += 1;
                continue;
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => {
                    scan.files_skipped += 1;
                    continue;
                }
            };
            scan.bytes_read += bytes.len() as u64;
            if bytes.iter().take(512).any(|byte| *byte == 0) {
                scan.files_skipped += 1;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                scan.files_skipped += 1;
                continue;
            };
            let rel = crate::path::rel(workspace, &path)
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            scan.files_scanned += 1;
            scan_file(&rel, text, &path, focus, scan);
        }
    }
}

fn deadline(call: &Call) -> bool {
    call.remaining().is_some_and(|left| left.is_zero())
}

fn is_skipped_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SKIPPED_DIRS.contains(&name))
}

fn is_source(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "go"
            | "java"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
            | "cs"
            | "rb"
    )
}

fn scan_file(rel: &str, text: &str, path: &Path, _focus: &str, scan: &mut Scan) {
    for pattern in definition_patterns(path) {
        for (index, line) in text.lines().enumerate() {
            let Some(captures) = pattern.regex.captures(line) else {
                continue;
            };
            let Some(name) = captures.get(pattern.name_group) else {
                continue;
            };
            let name = name.as_str().to_string();
            if name.is_empty() || is_control_word(&name) {
                continue;
            }
            let kind = match pattern.fixed_kind {
                Some(kind) => kind.to_string(),
                None => captures
                    .get(pattern.kind_group)
                    .map(|value| value.as_str().to_string())
                    .unwrap_or_else(|| "def".to_string()),
            };
            // A keyword line and a function-shaped line can both match the same
            // name; keep one definition per line.
            if scan
                .symbols
                .iter()
                .any(|symbol| symbol.file == rel && symbol.line == index + 1 && symbol.name == name)
            {
                continue;
            }
            scan.symbols.push(Symbol {
                file: rel.to_string(),
                line: index + 1,
                kind,
                name,
                score: 0,
            });
        }
    }
    if let Ok(identifier) = Regex::new(r"[A-Za-z_][A-Za-z0-9_]*") {
        for found in identifier.find_iter(text) {
            *scan
                .references
                .entry(found.as_str().to_string())
                .or_insert(0) += 1;
        }
    }
}

fn is_control_word(word: &str) -> bool {
    matches!(
        word,
        "if" | "for"
            | "while"
            | "switch"
            | "return"
            | "sizeof"
            | "catch"
            | "new"
            | "delete"
            | "throw"
            | "case"
            | "else"
            | "do"
            | "try"
            | "typeof"
            | "await"
    )
}

struct DefinitionPattern {
    regex: Regex,
    kind_group: usize,
    name_group: usize,
    fixed_kind: Option<&'static str>,
}

fn definition_patterns(path: &Path) -> Vec<DefinitionPattern> {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return Vec::new();
    };
    let extension = extension.to_ascii_lowercase();
    let mut patterns = Vec::new();
    let mut add =
        |pattern: &str, kind_group: usize, name_group: usize, fixed_kind: Option<&'static str>| {
            if let Ok(regex) = Regex::new(pattern) {
                patterns.push(DefinitionPattern {
                    regex,
                    kind_group,
                    name_group,
                    fixed_kind,
                });
            }
        };
    match extension.as_str() {
        "rs" => add(
            r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+)?(fn|struct|enum|trait|impl|mod|type|union)\s+([A-Za-z_][A-Za-z0-9_]*)",
            1,
            2,
            None,
        ),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => add(
            r"(?m)^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?(class|function|interface|type|const|let|var|enum)\s+([A-Za-z_$][A-Za-z0-9_$]*)",
            1,
            2,
            None,
        ),
        "py" => add(
            r"(?m)^\s*(?:async\s+)?(def|class)\s+([A-Za-z_][A-Za-z0-9_]*)",
            1,
            2,
            None,
        ),
        "go" => add(
            r"(?m)^\s*(func|type)\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)",
            1,
            2,
            None,
        ),
        "rb" => add(
            r"(?m)^\s*(def|class|module)\s+([A-Za-z_][A-Za-z0-9_?!]*)",
            1,
            2,
            None,
        ),
        _ => {
            add(
                r"(?m)^\s*(?:(?:public|private|protected|internal|static|final|abstract|sealed|virtual|override|async|native|synchronized|readonly|extern|inline|constexpr|typedef)\s+)*(class|interface|enum|record|struct|namespace|union|type)\s+([A-Za-z_][A-Za-z0-9_]*)",
                1,
                2,
                None,
            );
            add(
                r"(?m)^\s*(?:[A-Za-z_][A-Za-z0-9_:<>\[\],.*& ]*?)\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(",
                0,
                1,
                Some("fn"),
            );
        }
    }
    patterns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-repomap-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn call(dir: &Path, args: serde_json::Value) -> Call {
        Call {
            id: "map-1".into(),
            name: "repo_map".into(),
            args,
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn three_languages_and_skipped_directories_are_visible_in_the_map() {
        let dir = scratch("languages");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn alpha() {}\nstruct Beta;\n").unwrap();
        fs::write(
            dir.join("src/app.py"),
            "def gamma():\n    pass\nclass Delta:\n    pass\n",
        )
        .unwrap();
        fs::write(dir.join("src/app.ts"), "export function epsilon() {}\n").unwrap();
        fs::write(dir.join("target/hidden.rs"), "fn must_not_appear() {}\n").unwrap();
        fs::write(dir.join("src/blob.rs"), b"fn before\0fn after\n").unwrap();

        let result = RepoMapTool::new(Limits::default()).call(call(&dir, json!({})));
        assert!(!result.is_error, "{}", result.output);
        for name in ["alpha", "Beta", "gamma", "Delta", "epsilon"] {
            assert!(
                result.output.contains(name),
                "missing {name}: {}",
                result.output
            );
        }
        assert!(
            !result.output.contains("must_not_appear"),
            "{}",
            result.output
        );
        assert!(
            !result.output.contains("after"),
            "binary data must be skipped"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn focus_ranks_the_named_symbol_before_a_more_mentioned_one() {
        let dir = scratch("focus");
        fs::write(dir.join("a.rs"), "fn wanted() {}\nfn other() {}\n").unwrap();
        fs::write(
            dir.join("b.rs"),
            "fn repeated() { repeated; repeated; repeated; }\n",
        )
        .unwrap();
        let result =
            RepoMapTool::new(Limits::default()).call(call(&dir, json!({"focus": "wanted"})));
        assert!(!result.is_error, "{}", result.output);
        let wanted = result.output.find("wanted").expect("wanted");
        let repeated = result.output.find("repeated").expect("repeated");
        assert!(
            wanted < repeated,
            "focus must outrank references: {}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn byte_budget_truncates_with_a_marker_and_meta() {
        let dir = scratch("budget");
        let mut text = String::new();
        for index in 0..40 {
            text.push_str(&format!("fn symbol_{index}() {{}}\n"));
        }
        fs::write(dir.join("many.rs"), text).unwrap();
        let result = RepoMapTool::new(Limits::default())
            .call(call(&dir, json!({"maxBytes": 256, "maxSymbols": 40})));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.truncated);
        assert_eq!(result.meta["truncated"], true);
        assert!(result.output.contains("[truncated:"), "{}", result.output);
        assert!(result.output.len() <= 256 + 80, "{}", result.output.len());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_outside_root_is_refused_before_scanning() {
        let dir = scratch("outside");
        let result =
            RepoMapTool::new(Limits::default()).call(call(&dir, json!({"path": "../elsewhere"})));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_OUTSIDE_WORKSPACE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_declares_a_budget_but_is_not_a_writer() {
        assert!(RepoMapTool::new(Limits::default()).parallel_safe());
        assert_eq!(RepoMapTool::new(Limits::default()).timeout(), Some(BUDGET));
    }
}
