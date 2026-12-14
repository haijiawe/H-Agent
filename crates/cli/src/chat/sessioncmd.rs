//! `agent-evolution session`: commands that operate on a session log without running a
//! turn. `fork` is a rewrite-free copy and says nothing about a provider, a model
//! or stdin; `list`/`show`/`export` read the same logs without a provider either.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use agent_evolution_core::{Error, ErrorKind, EventType, SessionId};
use agent_evolution_session::{fork, ForkOptions, Projection, SessionView, Snapshot};

use crate::{one_line, reorder_flags};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: agent-evolution session <command> [flags]
Try 'agent-evolution session <command> --help' for one command.

Commands:
  list [--json] [--no-index]
                       list sessions in the data directory, newest first
  show <id> [--json]   print one session's projection
  format <id> [--json] report the log's format version and event classes
  migrate <old-dir> [flags]  one-way import of a retired v0..v4 tree as a v1 log
  export <id> [--out <path>]  copy the raw JSONL log to stdout or a file
  fork <parentId>      copy a session up to one of its seqs into a new session
  archive <sessionId>  record that the session starts no new work

`format` is read-only: it opens the log and reports the version every row
claims, the number of rows, and how many rows are durable, live or capability.
A foreign format is reported as an error, not guessed at. `migrate` is a thin
alias for `agent-evolution import <old-dir>`: it reads one retired v0..v4 tree
and writes one new v1 log; it never rewrites the source in place.

Flags for list:
  --json            print one JSON array instead of columns
  --no-index        read the logs directly (the index is a cache; this is the
                    path it is checked against)

Flags for show:
  --json            print one JSON object with the view and the snapshot

Flags for export:
  --out <path>      write the log here instead of stdout (overwrites)

Flags for fork:
  --at <seq>        last record to copy (default: the parent's last turn/end,
                    so a fork never starts mid-turn and never inherits an open turn)
  --id <newId>      id for the copy (default: a new timestamped id)
  --json            print one JSON object instead of the new session id

Flags for archive:
  --reason <text>   why, kept in the record so a later reader is not guessing
  --json            print one JSON object instead of a sentence
";

/// Flags of `fork` that consume the next argument.
const VALUE_FLAGS: &[&str] = &["at", "id"];

#[derive(Debug, Default)]
struct Options {
    at: u64,
    at_set: bool,
    new_id: String,
    json: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(first) = args.first() else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    match first.as_str() {
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(USAGE.as_bytes());
            EXIT_OK
        }
        "list" => run_list(&args[1..], stdout, stderr),
        "show" => run_show(&args[1..], stdout, stderr),
        "format" => run_format(&args[1..], stdout, stderr),
        "migrate" => crate::importcmd::run(&args[1..], stdout, stderr),
        "export" => run_export(&args[1..], stdout, stderr),
        "fork" => run_fork(&args[1..], stdout, stderr),
        "archive" => run_archive(&args[1..], stdout, stderr),
        other => {
            // Naming the word it did not recognise, because a typo'd subcommand is
            // the common case and "unknown command" alone leaves the operator
            // guessing which of their words was wrong.
            let _ = writeln!(
                stderr,
                "agent-evolution session: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

/// Lists the logs in `<dataDir>/sessions`, newest first.
///
/// The SQLite index answers this when it is current, because folding every log
/// to print a list of twenty gets slower with every session ever created. The
/// index is a cache, not a truth: a missing, stale or unusable one is rebuilt
/// from the logs (or skipped, with `--no-index`), and the answer is then the
/// same rows the projection would have produced — `SessionView` is built once in
/// `agent_evolution_session`, and both paths go through it.
fn run_list(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut json = false;
    let mut use_index = true;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--no-index" => use_index = false,
            other => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session list: unknown argument {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
        }
    }
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session list: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let sessions = data_dir.join("sessions");
    if !sessions.is_dir() {
        if json {
            let _ = writeln!(stdout, "[]");
        }
        return EXIT_OK;
    }

    let mut indexed: Option<Vec<SessionView>> = None;
    if use_index {
        match list_from_index(&data_dir) {
            Ok(rows) => indexed = Some(rows),
            Err(reason) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session list: {reason}; reading the logs instead"
                );
            }
        }
    }
    let mut broken = false;
    let mut rows = match indexed {
        Some(rows) => rows,
        None => match list_from_logs(&data_dir, &sessions, stderr) {
            Ok((rows, any_broken)) => {
                broken = any_broken;
                rows
            }
            Err(code) => return code,
        },
    };
    rows.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.id.cmp(&a.id))
    });

    if json {
        return match serde_json::to_string(&rows) {
            Ok(line) => {
                let _ = writeln!(stdout, "{line}");
                if broken {
                    EXIT_FAILURE
                } else {
                    EXIT_OK
                }
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session list: report: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    }

    if let Err(err) = writeln!(stdout, "id\tupdated\tstatus\ttitle") {
        let _ = writeln!(
            stderr,
            "agent-evolution session list: write: {}",
            one_line(&err.to_string())
        );
        return EXIT_FAILURE;
    }
    for row in &rows {
        if let Err(err) = writeln!(
            stdout,
            "{}\t{}\t{}\t{}",
            row.id,
            utc_stamp(row.updated_at),
            row.status,
            row.title
        ) {
            let _ = writeln!(
                stderr,
                "agent-evolution session list: write: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    }
    if broken {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

/// The rows the index already knows, rebuilding it first when it is behind.
///
/// `Err` means "do not answer from the index" and carries the reason to print:
/// no index file, a file that is not an index, a rebuild that failed, or an
/// index that covers fewer sessions than the directory holds (rebuild skips a
/// log it cannot read, and a list that silently hid that log would be lying by
/// omission). Every one of those falls back to reading the logs, which is the
/// truth, so nothing is lost but speed.
fn list_from_index(data_dir: &Path) -> Result<Vec<SessionView>, String> {
    use agent_evolution_store::Store;

    let db = data_dir.join("index.db");
    if !db.exists() {
        // Build it once, here, rather than making the operator remember a second
        // command before the first one gets fast.
        let store = Store::open(agent_evolution_store::Options {
            path: db.clone(),
            now: None,
        })
        .map_err(|err| format!("cannot open {}: {err}", db.display()))?;
        store
            .rebuild(data_dir)
            .map_err(|err| format!("cannot build {}: {err}", db.display()))?;
        return page_through(&store);
    }

    let store = Store::open(agent_evolution_store::Options {
        path: db.clone(),
        now: None,
    })
    .map_err(|err| format!("{} is not a usable index ({err})", db.display()))?;
    if store
        .is_stale(data_dir)
        .map_err(|err| format!("cannot compare {} with the logs: {err}", db.display()))?
    {
        store
            .rebuild(data_dir)
            .map_err(|err| format!("cannot refresh {}: {err}", db.display()))?;
    }
    let rows = page_through(&store)?;
    // A rebuild skips a log it cannot read instead of failing the whole index.
    // The fingerprint still counted that log, so "rows < logs" is exactly the
    // signal that this index is hiding a session — and a list is the wrong place
    // to be quiet about one.
    let expected = store
        .recorded()
        .map_err(|err| format!("cannot read what {} was built from: {err}", db.display()))?
        .map(|fingerprint| fingerprint.count)
        .unwrap_or(0);
    let indexed = store
        .stats()
        .map(|stats| stats.sessions)
        .unwrap_or_else(|_| i64::try_from(rows.len()).unwrap_or(i64::MAX));
    if indexed < expected {
        return Err(format!(
            "the index holds {indexed} of {expected} session logs"
        ));
    }
    Ok(rows)
}

/// Every row in the index, following the keyset cursor to the end.
fn page_through(store: &agent_evolution_store::Store) -> Result<Vec<SessionView>, String> {
    use agent_evolution_store::Query;

    let mut rows = Vec::new();
    let mut cursor = String::new();
    loop {
        let (page, next) = store
            .list(Query {
                limit: 200,
                cursor,
                status: String::new(),
                workspace: String::new(),
            })
            .map_err(|err| format!("cannot read the index: {err}"))?;
        for row in page {
            rows.push(SessionView {
                id: row.id,
                title: row.title,
                created_at: row.created_at,
                updated_at: row.updated_at,
                status: row.status,
                last_seq: row.last_seq,
                turns: u32::try_from(row.turns).unwrap_or(u32::MAX),
                workspace: row.workspace,
                model: row.model,
                archived: row.archived,
            });
        }
        if next.is_empty() {
            return Ok(rows);
        }
        cursor = next;
    }
}

/// The pre-index path: fold every log through the projection. It is the
/// authority the index is checked against, and still the answer when the index
/// cannot be used.
fn list_from_logs(
    data_dir: &Path,
    sessions: &Path,
    stderr: &mut dyn Write,
) -> Result<(Vec<SessionView>, bool), i32> {
    let mut paths: Vec<PathBuf> = match fs::read_dir(sessions) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .collect(),
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session list: read {}: {err}",
                sessions.display()
            );
            return Err(EXIT_FAILURE);
        }
    };
    paths.sort();

    let mut rows = Vec::new();
    let mut broken = false;
    for path in paths {
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if SessionId::parse(id).is_err() {
            continue;
        }
        match read_session(data_dir, id) {
            Ok((view, _)) => rows.push(view),
            Err(message) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session list: {}: {}",
                    path.display(),
                    one_line(&message)
                );
                broken = true;
            }
        }
    }
    Ok((rows, broken))
}

/// Prints one session's view and projection. `--json` is the full snapshot so a
/// script can read messages without reparsing the raw append-only log.
fn run_show(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut json = false;
    let mut id: Option<String> = None;
    let mut after_double_dash = false;
    for arg in args {
        if after_double_dash {
            if id.is_some() {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session show: one session id at a time\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            id = Some(arg.clone());
            continue;
        }
        match arg.as_str() {
            "--" => after_double_dash = true,
            "--json" => json = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session show: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if id.is_some() {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session show: one session id at a time\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
                id = Some(other.to_string());
            }
        }
    }
    let Some(raw_id) = id else {
        let _ = writeln!(
            stderr,
            "agent-evolution session show: needs a session id\n\n{USAGE}"
        );
        return EXIT_USAGE;
    };
    let id = match SessionId::parse(raw_id.clone()) {
        Ok(id) => id.as_str().to_string(),
        Err(_) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session show: {raw_id:?} is not a usable session id\n\n{USAGE}"
            );
            return EXIT_USAGE;
        }
    };
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session show: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let (view, snapshot) = match read_session(&data_dir, &id) {
        Ok(pair) => pair,
        Err(message) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session show: {}",
                one_line(&message)
            );
            return EXIT_FAILURE;
        }
    };

    if json {
        #[derive(serde::Serialize)]
        struct ShowDoc<'a> {
            #[serde(flatten)]
            view: &'a SessionView,
            snapshot: &'a Snapshot,
        }
        let doc = ShowDoc {
            view: &view,
            snapshot: &snapshot,
        };
        return match serde_json::to_string(&doc) {
            Ok(line) => {
                let _ = writeln!(stdout, "{line}");
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session show: report: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    }

    let mut render = || -> std::io::Result<()> {
        writeln!(stdout, "id: {}", view.id)?;
        writeln!(stdout, "title: {}", view.title)?;
        writeln!(
            stdout,
            "status: {}  turns: {}  lastSeq: {}",
            view.status, view.turns, view.last_seq
        )?;
        writeln!(
            stdout,
            "created: {}  updated: {}",
            utc_stamp(view.created_at),
            utc_stamp(view.updated_at)
        )?;
        if !view.model.is_empty() {
            writeln!(stdout, "model: {}", view.model)?;
        }
        if !view.workspace.is_empty() {
            writeln!(stdout, "workspace: {}", view.workspace)?;
        }
        if view.archived {
            writeln!(stdout, "archived: true")?;
        }
        for message in &snapshot.messages {
            writeln!(
                stdout,
                "  #{:<5} {:<10} {}",
                message.seq,
                message.kind,
                clip(&message.text, 160)
            )?;
        }
        Ok(())
    };
    match render() {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session show: write: {}",
                one_line(&err.to_string())
            );
            EXIT_FAILURE
        }
    }
}

/// Copies the exact JSONL bytes. No projection and no rewrite, because export
/// is the path an operator uses when they want the log as evidence.
/// Reports the on-disk format without projecting or repairing it. This is the
/// read-only half of migration: an operator can see whether a log is v1 and
/// what kinds of rows it carries before deciding to import or archive it.
fn run_format(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut json = false;
    let mut id: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session format: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if id.is_some() {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session format: one session id at a time\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
                id = Some(other.to_string());
            }
        }
    }
    let Some(raw_id) = id else {
        let _ = writeln!(
            stderr,
            "agent-evolution session format: needs a session id\n\n{USAGE}"
        );
        return EXIT_USAGE;
    };
    let id = match SessionId::parse(raw_id.clone()) {
        Ok(id) => id.as_str().to_string(),
        Err(_) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: {raw_id:?} is not a usable session id\n\n{USAGE}"
            );
            return EXIT_USAGE;
        }
    };
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let path = data_dir.join("sessions").join(format!("{id}.jsonl"));
    let body = match fs::read_to_string(&path) {
        Ok(body) => body,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: read {}: {}",
                path.display(),
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };
    let mut version: Option<u64> = None;
    let mut counts: BTreeMap<String, (Option<&'static str>, u64)> = BTreeMap::new();
    let mut rows = 0u64;
    for (line_number, line) in body.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session format: line {}: {}",
                    line_number + 1,
                    one_line(&err.to_string())
                );
                return EXIT_FAILURE;
            }
        };
        let Some(v) = value.get("v").and_then(serde_json::Value::as_u64) else {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: line {}: no \"v\" member",
                line_number + 1
            );
            return EXIT_FAILURE;
        };
        if let Some(expected) = version {
            if expected != v {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session format: line {}: version {v} after version {expected}",
                    line_number + 1
                );
                return EXIT_FAILURE;
            }
        } else {
            version = Some(v);
        }
        let typ = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if typ.is_empty() {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: line {}: no \"type\" member",
                line_number + 1
            );
            return EXIT_FAILURE;
        }
        let class = EventType::class_for(typ).map(|class| class.as_str());
        let entry = counts.entry(typ.to_string()).or_insert((class, 0));
        entry.1 += 1;
        rows += 1;
    }
    let Some(version) = version else {
        let _ = writeln!(
            stderr,
            "agent-evolution session format: {} has no records",
            path.display()
        );
        return EXIT_FAILURE;
    };
    let class_count = |wanted: &str| -> u64 {
        counts
            .values()
            .filter(|(class, _)| *class == Some(wanted))
            .map(|(_, count)| *count)
            .sum()
    };
    let unknown: u64 = counts
        .values()
        .filter(|(class, _)| class.is_none())
        .map(|(_, count)| *count)
        .sum();
    let rows_by_class = [
        ("durable", class_count("durable")),
        ("live", class_count("live")),
        ("capability", class_count("capability")),
    ];

    if json {
        let types: Vec<serde_json::Value> = counts
            .iter()
            .map(|(typ, (class, count))| {
                serde_json::json!({
                    "type": typ,
                    "class": class,
                    "count": count,
                })
            })
            .collect();
        let doc = serde_json::json!({
            "session": id,
            "path": path,
            "version": version,
            "events": rows,
            "classes": {
                "durable": class_count("durable"),
                "live": class_count("live"),
                "capability": class_count("capability"),
                "unknown": unknown,
            },
            "types": types,
        });
        return match serde_json::to_string(&doc) {
            Ok(line) => {
                let _ = writeln!(stdout, "{line}");
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session format: report: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    }

    let mut write = || -> std::io::Result<()> {
        writeln!(stdout, "session: {id}")?;
        writeln!(stdout, "file: {}", path.display())?;
        writeln!(stdout, "version: {version}")?;
        writeln!(stdout, "events: {rows}")?;
        for (class, count) in rows_by_class {
            writeln!(stdout, "{class}: {count}")?;
        }
        writeln!(stdout, "unknown: {unknown}")?;
        for (typ, (class, count)) in &counts {
            writeln!(stdout, "{}  {count}\t{typ}", class.unwrap_or("unknown"))?;
        }
        Ok(())
    };
    match write() {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session format: write: {}",
                one_line(&err.to_string())
            );
            EXIT_FAILURE
        }
    }
}

fn run_export(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut id: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--out" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session export: --out needs a value\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                };
                out = Some(PathBuf::from(value));
                index += 1;
            }
            other if other.starts_with("--out=") => {
                out = Some(PathBuf::from(&other["--out=".len()..]));
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session export: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if id.is_some() {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session export: one session id at a time\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
                id = Some(other.to_string());
            }
        }
    }
    let Some(raw_id) = id else {
        let _ = writeln!(
            stderr,
            "agent-evolution session export: needs a session id\n\n{USAGE}"
        );
        return EXIT_USAGE;
    };
    let id = match SessionId::parse(raw_id.clone()) {
        Ok(id) => id.as_str().to_string(),
        Err(_) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session export: {raw_id:?} is not a usable session id\n\n{USAGE}"
            );
            return EXIT_USAGE;
        }
    };
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session export: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let source = data_dir.join("sessions").join(format!("{id}.jsonl"));
    if !source.is_file() {
        let _ = writeln!(
            stderr,
            "agent-evolution session export: no such session log: {}",
            source.display()
        );
        return EXIT_FAILURE;
    }

    let target = match out {
        Some(path) => path,
        None => {
            return match fs::read(&source) {
                Ok(bytes) => match stdout.write_all(&bytes) {
                    Ok(()) => EXIT_OK,
                    Err(err) => {
                        let _ = writeln!(
                            stderr,
                            "agent-evolution session export: write: {}",
                            one_line(&err.to_string())
                        );
                        EXIT_FAILURE
                    }
                },
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session export: read {}: {err}",
                        source.display()
                    );
                    EXIT_FAILURE
                }
            };
        }
    };
    if same_file(&source, &target) {
        let _ = writeln!(
            stderr,
            "agent-evolution session export: refusing to overwrite the source log\n\n{USAGE}"
        );
        return EXIT_USAGE;
    }
    match fs::copy(&source, &target) {
        Ok(bytes) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session export: exported {id} to {} ({bytes} bytes)",
                target.display()
            );
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session export: copy to {}: {err}",
                target.display()
            );
            EXIT_FAILURE
        }
    }
}

/// One reader for all three read commands. The server and index also fold through
/// `SessionView`, so the title/status/turn rules cannot fork here.
fn read_session(data_dir: &Path, id: &str) -> Result<(SessionView, Snapshot), String> {
    let path = data_dir.join("sessions").join(format!("{id}.jsonl"));
    if !path.is_file() {
        return Err(format!("no such session log: {}", path.display()));
    }
    let store =
        agent_evolution_session::Store::open(&path, agent_evolution_session::store::configured())
            .map_err(|err| format!("open {}: {}", path.display(), one_line(err.message())))?;
    let snapshot = Projection::from_store(&store)
        .map_err(|err| format!("read {}: {}", path.display(), one_line(err.message())))?;
    let meta = fs::metadata(&path).map_err(|err| format!("stat {}: {err}", path.display()))?;
    let updated = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    let created = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(updated);
    let archived = agent_evolution_subagent::archive::is_archived(data_dir, id).unwrap_or(false);
    let view = SessionView::from_snapshot(&snapshot, created, updated, archived);
    Ok((view, snapshot))
}

fn utc_stamp(ms: i64) -> String {
    let (year, month, day, hour, minute, second) = crate::civil_from_epoch(ms / 1000);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn clip(text: &str, limit: usize) -> String {
    let folded = one_line(text);
    if folded.chars().count() <= limit {
        return folded;
    }
    let mut out: String = folded.chars().take(limit).collect();
    out.push('…');
    out
}

/// True when `target` names the same file as `source`, including a path that
/// does not exist yet but resolves to the same parent and file name.
fn same_file(source: &Path, target: &Path) -> bool {
    let Ok(source) = fs::canonicalize(source) else {
        return false;
    };
    if let Ok(target) = fs::canonicalize(target) {
        return source == target;
    }
    let absolute = if target.is_absolute() {
        target.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(target),
            Err(_) => return false,
        }
    };
    let Some(parent) = absolute.parent() else {
        return false;
    };
    let Some(name) = absolute.file_name() else {
        return false;
    };
    match fs::canonicalize(parent) {
        Ok(parent) => parent.join(name) == source,
        Err(_) => false,
    }
}

/// Records that a session starts no new work.
///
/// This is the only writer of `session/archived`. It is idempotent on purpose: an
/// operator who re-runs it after a failure asked for the same state, and writing
/// a second record would only make `is_archived` do more work for the same
/// answer.
fn run_archive(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut id: Option<String> = None;
    let mut reason = String::new();
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--json" => json = true,
            "--reason" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session archive: --reason needs a value\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                };
                reason = value.clone();
                index += 1;
            }
            other if other.starts_with("--reason=") => {
                reason = other["--reason=".len()..].to_string();
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session archive: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if id.is_some() {
                    let _ = writeln!(
                        stderr,
                        "agent-evolution session archive: one session id at a time\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
                id = Some(other.to_string());
            }
        }
    }
    let Some(id) = id else {
        let _ = writeln!(
            stderr,
            "agent-evolution session archive: needs a session id\n\n{USAGE}"
        );
        return EXIT_USAGE;
    };

    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session archive: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let path = data_dir.join("sessions").join(format!("{id}.jsonl"));
    if !path.is_file() {
        // Named, not silent: "archived" for a session that does not exist would
        // let a typo turn into a confident claim.
        let _ = writeln!(
            stderr,
            "agent-evolution session archive: no such session log: {}",
            path.display()
        );
        return EXIT_FAILURE;
    }
    let store = match agent_evolution_session::Store::open(
        &path,
        agent_evolution_session::store::configured(),
    ) {
        Ok(store) => store,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session archive: open {}: {}",
                path.display(),
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let already = agent_evolution_subagent::archive::is_archived(&data_dir, &id).unwrap_or(false);
    if !already {
        let event = agent_evolution_core::Event::new(
            &id,
            agent_evolution_core::EventType::SESSION_ARCHIVED,
            Some(agent_evolution_subagent::archive::payload(&reason)),
        );
        if let Err(err) = store.append(&event) {
            let _ = writeln!(
                stderr,
                "agent-evolution session archive: append: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    }

    if json {
        let doc = serde_json::json!({
            "session": id,
            "archived": true,
            "already": already,
            "reason": reason.trim(),
        });
        return match serde_json::to_string(&doc) {
            Ok(line) => {
                let _ = writeln!(stdout, "{line}");
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session archive: report: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    }
    let note = if already { " (already archived)" } else { "" };
    if let Err(err) = writeln!(stdout, "archived {id}{note}") {
        let _ = writeln!(
            stderr,
            "agent-evolution session archive: write: {}",
            one_line(&err.to_string())
        );
        return EXIT_FAILURE;
    }
    EXIT_OK
}

/// Copies a parent log into a new session id and prints that id, so a shell can
/// do `child=$(agent-evolution session fork "$parent")`. Every diagnostic, including the
/// summary of what was copied, goes to stderr.
fn run_fork(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let (opt, parent) = match parse(args, stderr) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let new_id = if opt.new_id.trim().is_empty() {
        match crate::new_session_id() {
            Ok(id) => id,
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session fork: {}",
                    one_line(err.message())
                );
                return EXIT_FAILURE;
            }
        }
    } else {
        opt.new_id.trim().to_string()
    };

    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution session fork: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    // The sessions directory is deliberately not created here: a fork can only
    // succeed when the parent log already exists in it, so creating it would only
    // ever be the first symptom of a mistyped id.
    let sessions = data_dir.join("sessions");
    let options = ForkOptions {
        parent_path: sessions.join(format!("{parent}.jsonl")),
        target_path: sessions.join(format!("{new_id}.jsonl")),
        target_id: new_id.clone(),
        at: opt.at,
    };

    let result = match fork(options) {
        Ok(result) => result,
        Err(err) => {
            let message = describe_fork_error(&err, &parent, &new_id);
            let _ = writeln!(
                stderr,
                "agent-evolution session fork: {}",
                one_line(&message)
            );
            // A missing parent or a bad cut is the caller's mistake, not a
            // runtime failure: exit 2 tells a script not to retry it as-is.
            return if is_usage_error(&err) {
                EXIT_USAGE
            } else {
                EXIT_FAILURE
            };
        }
    };

    if opt.json {
        let doc = ForkDoc {
            parent: result.parent_id.clone(),
            session: result.session_id.clone(),
            at_seq: result.forked_at_seq,
            events: result.events,
            bytes: result.bytes,
        };
        return match serde_json::to_string(&doc) {
            Ok(line) => {
                let _ = writeln!(stdout, "{line}");
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session fork: report: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    }

    if let Err(err) = writeln!(stdout, "{}", result.session_id) {
        let _ = writeln!(
            stderr,
            "agent-evolution session fork: write session id: {}",
            one_line(&err.to_string())
        );
        return EXIT_FAILURE;
    }
    // The summary is stderr so stdout stays a bare id. An operator who asked for
    // the id still gets told which record the copy stops at, which is the one fact
    // that makes the fork reproducible.
    let _ = writeln!(
        stderr,
        "agent-evolution session fork: forked {} at seq {} into {} ({} events, {} bytes)",
        result.parent_id, result.forked_at_seq, result.session_id, result.events, result.bytes
    );
    EXIT_OK
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<(Options, String), i32> {
    let ordered = reorder_flags(args, VALUE_FLAGS);
    let mut opt = Options::default();
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;

    while i < ordered.len() {
        let arg = ordered[i].clone();
        i += 1;
        if arg == "--" {
            rest.extend(ordered[i..].iter().cloned());
            break;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (arg.clone(), None),
        };
        // Anything that is not a flag is a positional argument. Matching flags by
        // name alone would report every positional as an unknown flag.
        if !name.starts_with('-') {
            rest.push(arg);
            continue;
        }
        match name.as_str() {
            "-h" | "--help" => rest.push(arg),
            "--json" => opt.json = true,
            "--at" | "--id" => {
                let value = match inline {
                    Some(value) => value,
                    None => match ordered.get(i) {
                        Some(next) => {
                            i += 1;
                            next.clone()
                        }
                        None => {
                            let _ = writeln!(
                                stderr,
                                "agent-evolution session fork: {name} needs a value\n\n{USAGE}"
                            );
                            return Err(EXIT_USAGE);
                        }
                    },
                };
                if name == "--at" {
                    match value.trim().parse::<u64>() {
                        Ok(at) => {
                            opt.at = at;
                            opt.at_set = true;
                        }
                        Err(_) => {
                            let _ = writeln!(
                                stderr,
                                "agent-evolution session fork: --at {value:?} is not a record number\n"
                            );
                            return Err(EXIT_USAGE);
                        }
                    }
                } else {
                    opt.new_id = value;
                }
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution session fork: unknown flag {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
        }
    }

    // `--at 0` is not "the first record": record numbers are dense from 1, so zero
    // means the caller forgot a value. Falling back to the default cut would fork
    // a different point than the one asked for.
    if opt.at_set && opt.at == 0 {
        let _ = writeln!(
            stderr,
            "agent-evolution session fork: --at 0 names no record: seqs are dense from 1\n"
        );
        return Err(EXIT_USAGE);
    }
    if !opt.new_id.trim().is_empty() && !valid_session_id(opt.new_id.trim()) {
        let _ = writeln!(
            stderr,
            "agent-evolution session fork: --id {:?} is not a usable session id\n",
            opt.new_id.trim()
        );
        return Err(EXIT_USAGE);
    }
    match rest.len() {
        1 => Ok((opt, rest.remove(0))),
        many => {
            let _ = writeln!(
                stderr,
                "agent-evolution session fork: expected exactly one parent session id, got {many}\n\n{USAGE}"
            );
            Err(EXIT_USAGE)
        }
    }
}

fn valid_session_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Turns a fork error into one sentence that names the ids the operator used, so
/// "not found" is never ambiguous about *what* was not found.
fn describe_fork_error(err: &Error, parent: &str, new_id: &str) -> String {
    let text = err.message();
    // `agent_evolution_session::fork` reports a missing parent as "fork parent log does not
    // exist"; naming the id turns that into something an operator can act on.
    if text.contains("does not exist") || text.contains("no session log at") {
        return format!("no session {parent} in this data directory ({text})");
    }
    if text.contains("already exists") {
        return format!("session {new_id} already exists; pass --id to fork under another name");
    }
    text.to_string()
}

/// Which fork failures are the caller's mistake rather than a runtime failure.
fn is_usage_error(err: &Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::NotFound | ErrorKind::Invalid | ErrorKind::Conflict
    )
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ForkDoc {
    parent: String,
    session: String,
    at_seq: u64,
    events: usize,
    bytes: u64,
}

/// The parent log path a fork reads, exposed so a caller can report it without
/// rebuilding the layout.
pub fn parent_path(data_dir: &std::path::Path, parent_id: &str) -> PathBuf {
    data_dir.join("sessions").join(format!("{parent_id}.jsonl"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn unknown_subcommand_names_the_word() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["frok"]), &mut out, &mut err);
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("\"frok\""));
    }

    #[test]
    fn session_help_goes_to_stdout() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["--help"]), &mut out, &mut err), EXIT_OK);
        assert!(String::from_utf8_lossy(&out).contains("agent-evolution session <command>"));
        assert!(err.is_empty());
    }

    #[test]
    fn migrate_is_the_import_verb() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&args(&["migrate", "--help"]), &mut out, &mut err),
            EXIT_OK
        );
        assert!(String::from_utf8_lossy(&out).contains("agent-evolution import"));
        assert!(err.is_empty());
    }

    #[test]
    fn at_zero_names_no_record() {
        let mut err = Vec::new();
        let code = parse(&args(&["s1", "--at", "0"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("dense from 1"));
    }

    #[test]
    fn requires_exactly_one_parent() {
        let mut err = Vec::new();
        assert_eq!(parse(&args(&[]), &mut err).unwrap_err(), EXIT_USAGE);
        let mut err = Vec::new();
        assert_eq!(parse(&args(&["a", "b"]), &mut err).unwrap_err(), EXIT_USAGE);
    }

    #[test]
    fn lifts_flags_written_after_the_parent_id() {
        let mut err = Vec::new();
        let (opt, parent) = parse(&args(&["s1", "--at", "7", "--json"]), &mut err).expect("parse");
        assert_eq!(parent, "s1");
        assert_eq!(opt.at, 7);
        assert!(opt.at_set);
        assert!(opt.json);
    }

    #[test]
    fn rejects_an_unusable_new_id() {
        let mut err = Vec::new();
        let code = parse(&args(&["s1", "--id", "../x"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
    }

    /// The usage is the only place an operator can discover `archive`, so it has
    /// to name it; a command that exists but is undocumented is a command nobody
    /// runs.
    #[test]
    fn session_help_names_archive() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["--help"]), &mut out, &mut err), EXIT_OK);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("archive <sessionId>"), "{text}");
        assert!(text.contains("--reason <text>"), "{text}");
    }

    #[test]
    fn archive_without_a_session_id_is_a_usage_error() {
        let mut err = Vec::new();
        assert_eq!(
            run(&args(&["archive"]), &mut Vec::new(), &mut err),
            EXIT_USAGE
        );
        let text = String::from_utf8_lossy(&err);
        assert!(text.contains("needs a session id"), "{text}");
    }

    #[test]
    fn archive_refuses_an_unknown_flag() {
        let mut err = Vec::new();
        assert_eq!(
            run(
                &args(&["archive", "s-1", "--bogus"]),
                &mut Vec::new(),
                &mut err
            ),
            EXIT_USAGE
        );
        assert!(
            String::from_utf8_lossy(&err).contains("unknown flag \"--bogus\""),
            "{}",
            String::from_utf8_lossy(&err)
        );
    }

    #[test]
    fn archive_takes_one_session_at_a_time() {
        let mut err = Vec::new();
        assert_eq!(
            run(&args(&["archive", "s-1", "s-2"]), &mut Vec::new(), &mut err),
            EXIT_USAGE
        );
        assert!(
            String::from_utf8_lossy(&err).contains("one session id at a time"),
            "{}",
            String::from_utf8_lossy(&err)
        );
    }

    #[test]
    fn a_missing_parent_is_a_usage_error() {
        let dir = std::env::temp_dir().join(format!("agent-evolution-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sessions")).expect("temp dir");
        let sessions = dir.join("sessions");

        let err = fork(ForkOptions {
            parent_path: parent_path(&dir, "nope"),
            target_path: sessions.join("child.jsonl"),
            target_id: "child".to_string(),
            at: 0,
        })
        .expect_err("missing parent");
        assert!(is_usage_error(&err), "kind = {:?}", err.kind());
        let described = describe_fork_error(&err, "nope", "child");
        assert!(described.contains("no session nope"), "{described}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
