//! `h-agent memory` — inspect, forget, or tidy the cross-session notebook.
//!
//! The store itself is `h_agent_server::memory_route`; this command is only the
//! operator's door into it. `list` and `forget` are the two operations the panel
//! already offers. `compact` is the one the panel cannot do safely in one shot:
//! it may retire several historical duplicates, so it has a `--dry-run` that
//! writes nothing and a real run that appends one forget row per retired entry.
//!
//! It never rewrites the file for `list`/`remember`/`forget`/`compact`; only the
//! explicit `purge` command physically removes forgotten/expired rows by
//! rewriting the log atomically, and it always offers `--dry-run` first.

use std::io::Write;
use std::path::PathBuf;

use h_agent_protocol::{memory_scope, MemoryKind, MemoryList, MemoryPurgeReport};
use h_agent_server::memory_route::{self, CompactReport, Problem};

use crate::{one_line, write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: h-agent memory <command> [flags]

commands:
  list                 show the live memories on one side
  remember <text>      append one memory (optional --ttl-seconds N)
  forget <id>          append a forget row for one memory
  compact              forget older near-duplicates, keeping one per fact
  purge                physically erase forgotten/expired entries from the log

flags:
  --scope global|project|session  which side to read, compact or purge (default: global)
  --workspace <path|id>   project workspace, or the session id with --scope session
  --ttl-seconds <n>       remember: entry expires after n seconds (1..=31536000)
  --kind fact|todo        remember: todo marks an unfinished item (default: fact)
  --dry-run               compact/purge: print the plan; write nothing
  --json                  machine-readable output
  -h, --help              this message

compact keeps one entry per fact. If the newer entry is only a shorter version
of an older one, the older, more detailed entry stays and the short one is
retired. Every retirement is a new forget row; the original entries are never
rewritten. --dry-run creates no directory and no lock file.

purge is destructive: it rewrites memory.jsonl without the forgotten/expired
entries and their forget markers, and renumbers the remaining rows densely.

exit codes: 0 ok, 1 runtime failure, 2 usage
";

#[derive(Debug, Default)]
struct Options {
    scope: String,
    workspace: String,
    ttl_seconds: Option<u64>,
    kind: Option<MemoryKind>,
    dry_run: bool,
    json: bool,
    positional: Vec<String>,
}

fn parse(args: &[String], command: &str, stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut options = Options {
        scope: memory_scope::GLOBAL.to_string(),
        ..Options::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') || arg == "-" {
            options.positional.push(arg.clone());
            index += 1;
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.trim_start_matches('-'), Some(value.to_string())),
            None => (arg.trim_start_matches('-'), None),
        };
        let takes_value = matches!(name, "scope" | "workspace" | "ttl-seconds" | "kind");
        let value = if let Some(value) = inline {
            Some(value)
        } else if takes_value && index + 1 < args.len() {
            index += 1;
            Some(args[index].clone())
        } else {
            None
        };
        match name {
            "json" => options.json = true,
            "dry-run" => options.dry_run = true,
            "scope" | "workspace" | "ttl-seconds" | "kind" => {
                let value = value.unwrap_or_else(|| {
                    let _ = writeln!(
                        stderr,
                        "h-agent memory {command}: flag needs an argument: --{name}"
                    );
                    let _ = stderr.write_all(USAGE.as_bytes());
                    String::new()
                });
                if value.is_empty() {
                    return Err(EXIT_USAGE);
                }
                match name {
                    "scope" => options.scope = value,
                    "workspace" => options.workspace = value,
                    "kind" => match MemoryKind::parse(&value) {
                        Some(MemoryKind::Todo) => options.kind = Some(MemoryKind::Todo),
                        Some(MemoryKind::Fact) => options.kind = None,
                        None => {
                            let _ = writeln!(
                                stderr,
                                "h-agent memory {command}: --kind must be 'fact' or 'todo'"
                            );
                            let _ = stderr.write_all(USAGE.as_bytes());
                            return Err(EXIT_USAGE);
                        }
                    },
                    _ => match value.parse::<u64>() {
                        Ok(seconds) if seconds >= 1 => options.ttl_seconds = Some(seconds),
                        _ => {
                            let _ = writeln!(
                                stderr,
                                "h-agent memory {command}: --ttl-seconds needs a positive integer"
                            );
                            let _ = stderr.write_all(USAGE.as_bytes());
                            return Err(EXIT_USAGE);
                        }
                    },
                }
            }
            other => {
                let _ = writeln!(stderr, "h-agent memory {command}: unknown flag --{other}");
                let _ = stderr.write_all(USAGE.as_bytes());
                return Err(EXIT_USAGE);
            }
        }
        index += 1;
    }
    Ok(options)
}

fn data_dir(stderr: &mut dyn Write, command: &str) -> Result<PathBuf, i32> {
    crate::goalcmd::data_dir(stderr, &format!("h-agent memory {command}"))
}

fn failure(command: &str, problem: Problem, stderr: &mut dyn Write) -> i32 {
    let (code, message) = match problem {
        Problem::Invalid(message) => (EXIT_USAGE, message),
        Problem::Unknown(id) => (EXIT_FAILURE, format!("no live memory has the id {id}")),
        Problem::Io(message) => (EXIT_FAILURE, format!("memory log: {message}")),
        Problem::Corrupt(message) => (EXIT_FAILURE, format!("memory log is unreadable: {message}")),
        Problem::Encode(message) => (EXIT_FAILURE, format!("memory row: {message}")),
    };
    let _ = writeln!(stderr, "h-agent memory {command}: {}", one_line(&message));
    if code == EXIT_USAGE {
        let _ = stderr.write_all(USAGE.as_bytes());
    }
    code
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    if command.starts_with('-') {
        let _ = writeln!(
            stderr,
            "h-agent memory: expected a command, got {command:?}"
        );
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    }
    let options = match parse(&args[1..], command, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if options.dry_run && command != "compact" && command != "purge" {
        let _ = writeln!(
            stderr,
            "h-agent memory {command}: --dry-run only applies to compact or purge"
        );
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    }
    if options.ttl_seconds.is_some() && command != "remember" {
        let _ = writeln!(
            stderr,
            "h-agent memory {command}: --ttl-seconds only applies to remember"
        );
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    }
    if options.kind.is_some() && command != "remember" {
        let _ = writeln!(
            stderr,
            "h-agent memory {command}: --kind only applies to remember"
        );
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    }
    match command {
        "list" => {
            if !options.positional.is_empty() {
                let _ = writeln!(stderr, "h-agent memory list: unexpected argument");
                let _ = stderr.write_all(USAGE.as_bytes());
                return EXIT_USAGE;
            }
            let dir = match data_dir(stderr, "list") {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match memory_route::report(&dir, &options.scope, &options.workspace) {
                Ok(list) if options.json => write_json(stdout, stderr, "memory list", &list),
                Ok(list) => {
                    print_list(stdout, &list);
                    EXIT_OK
                }
                Err(problem) => failure("list", problem, stderr),
            }
        }
        "remember" => {
            if options.positional.len() != 1 {
                let _ = writeln!(stderr, "h-agent memory remember: needs exactly one text");
                let _ = stderr.write_all(USAGE.as_bytes());
                return EXIT_USAGE;
            }
            let dir = match data_dir(stderr, "remember") {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match memory_route::remember_with_expiry(
                &dir,
                &options.scope,
                &options.workspace,
                &options.positional[0],
                h_agent_core::now_millis(),
                &memory_route::Provenance {
                    kind: options.kind,
                    ..memory_route::Provenance::default()
                },
                options.ttl_seconds,
            ) {
                Ok(entry) if options.json => write_json(stdout, stderr, "memory remember", &entry),
                Ok(entry) => {
                    match entry.expires_at {
                        Some(at) => {
                            let _ = writeln!(
                                stdout,
                                "remembered {} (#{}) expiresAt={at}",
                                entry.id, entry.seq
                            );
                        }
                        None => {
                            let _ = writeln!(stdout, "remembered {} (#{})", entry.id, entry.seq);
                        }
                    }
                    EXIT_OK
                }
                Err(problem) => failure("remember", problem, stderr),
            }
        }
        "forget" => {
            if options.positional.len() != 1 {
                let _ = writeln!(stderr, "h-agent memory forget: needs exactly one id");
                let _ = stderr.write_all(USAGE.as_bytes());
                return EXIT_USAGE;
            }
            let dir = match data_dir(stderr, "forget") {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match memory_route::forget(&dir, &options.positional[0], h_agent_core::now_millis()) {
                Ok(row) if options.json => write_json(stdout, stderr, "memory forget", &row),
                Ok(row) => {
                    let _ = writeln!(stdout, "forgot {} (#{})", row.forget, row.seq);
                    EXIT_OK
                }
                Err(problem) => failure("forget", problem, stderr),
            }
        }
        "compact" => {
            if !options.positional.is_empty() {
                let _ = writeln!(stderr, "h-agent memory compact: unexpected argument");
                let _ = stderr.write_all(USAGE.as_bytes());
                return EXIT_USAGE;
            }
            let dir = match data_dir(stderr, "compact") {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match memory_route::compact(
                &dir,
                &options.scope,
                &options.workspace,
                options.dry_run,
                h_agent_core::now_millis(),
            ) {
                Ok(report) if options.json => write_json(stdout, stderr, "memory compact", &report),
                Ok(report) => {
                    print_compact(stdout, &report);
                    EXIT_OK
                }
                Err(problem) => failure("compact", problem, stderr),
            }
        }
        "purge" => {
            if !options.positional.is_empty() {
                let _ = writeln!(stderr, "h-agent memory purge: unexpected argument");
                let _ = stderr.write_all(USAGE.as_bytes());
                return EXIT_USAGE;
            }
            let dir = match data_dir(stderr, "purge") {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match memory_route::purge(&dir, &options.scope, &options.workspace, options.dry_run) {
                Ok(report) if options.json => write_json(stdout, stderr, "memory purge", &report),
                Ok(report) => {
                    print_purge(stdout, &report);
                    EXIT_OK
                }
                Err(problem) => failure("purge", problem, stderr),
            }
        }
        other => {
            let _ = writeln!(stderr, "h-agent memory: unknown command {other:?}");
            let _ = stderr.write_all(USAGE.as_bytes());
            EXIT_USAGE
        }
    }
}

fn print_list(stdout: &mut dyn Write, list: &MemoryList) {
    let _ = writeln!(stdout, "{}", list.path);
    for entry in &list.entries {
        let marker = if entry.kind == Some(MemoryKind::Todo) {
            " [todo]"
        } else {
            ""
        };
        let _ = writeln!(
            stdout,
            "#{} {}{}  {}",
            entry.seq,
            entry.scope,
            marker,
            one_line(&entry.text)
        );
    }
    let _ = writeln!(
        stdout,
        "{} live {}",
        list.entries.len(),
        if list.entries.len() == 1 {
            "memory"
        } else {
            "memories"
        }
    );
}

fn print_compact(stdout: &mut dyn Write, report: &CompactReport) {
    let _ = writeln!(stdout, "{}", report.path);
    if report.forgotten.is_empty() {
        let _ = writeln!(
            stdout,
            "no near-duplicates ({} considered, {} kept)",
            report.considered, report.kept
        );
        return;
    }
    let verb = if report.dry_run {
        "would forget"
    } else {
        "forgot"
    };
    let _ = writeln!(
        stdout,
        "{} {} of {} ({} kept)",
        verb,
        report.forgotten.len(),
        report.considered,
        report.kept
    );
    for item in &report.forgotten {
        let _ = writeln!(
            stdout,
            "  #{} {}  -> keep #{} {}",
            item.seq,
            one_line(&item.text),
            item.kept_seq,
            one_line(&item.kept_text)
        );
    }
    if report.dry_run {
        let _ = writeln!(stdout, "dry run: no rows written");
    }
}

fn print_purge(stdout: &mut dyn Write, report: &MemoryPurgeReport) {
    let _ = writeln!(stdout, "{}", report.path);
    if report.removed == 0 {
        let _ = writeln!(stdout, "nothing to purge ({} rows kept)", report.kept);
        return;
    }
    let verb = if report.dry_run {
        "would purge"
    } else {
        "purged"
    };
    let _ = writeln!(
        stdout,
        "{} {} entries ({} rows removed, {} kept)",
        verb, report.removed, report.rows_removed, report.kept
    );
    if report.dry_run {
        let _ = writeln!(stdout, "dry run: no rows written");
    }
}

/// The JSON shape `--json` promises, kept here so the command's tests can pin it.
pub fn compact_json(report: &CompactReport) -> String {
    serde_json::to_string_pretty(report).unwrap_or_else(|error| format!("\"error\": {error:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-cmd-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn seed(data_dir: &std::path::Path, text: &str, seq: u64) {
        let row = serde_json::json!({
            "v": 1,
            "seq": seq,
            "id": format!("id-{seq}"),
            "ts": seq,
            "scope": "global",
            "workspace": "",
            "text": text
        });
        let file = data_dir.join("memory").join("memory.jsonl");
        fs::create_dir_all(file.parent().expect("parent")).expect("memory dir");
        let mut line = serde_json::to_string(&row).expect("row");
        line.push('\n');
        use std::io::Write as _;
        let mut handle = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .expect("open");
        handle.write_all(line.as_bytes()).expect("write");
    }

    #[test]
    fn usage_and_unknown_command_are_usage_errors() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&[], &mut out, &mut err), EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("usage: h-agent memory"));

        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["nope"]), &mut out, &mut err), EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("unknown command"));
    }

    #[test]
    fn parse_accepts_the_documented_flags() {
        let mut err = Vec::new();
        let options = parse(
            &args(&[
                "--scope",
                "project",
                "--workspace",
                "/tmp/project",
                "--dry-run",
                "--json",
            ]),
            "compact",
            &mut err,
        )
        .expect("parse");
        assert_eq!(options.scope, "project");
        assert_eq!(options.workspace, "/tmp/project");
        assert!(options.dry_run);
        assert!(options.json);
        assert!(err.is_empty());
    }

    #[test]
    fn kind_flag_accepts_fact_and_todo_and_rejects_anything_else() {
        let mut err = Vec::new();
        let todo = parse(&args(&["--kind", "todo"]), "remember", &mut err).expect("todo");
        assert_eq!(todo.kind, Some(MemoryKind::Todo));
        let mut err = Vec::new();
        let fact = parse(&args(&["--kind=fact"]), "remember", &mut err).expect("fact");
        assert_eq!(fact.kind, None);
        let mut err = Vec::new();
        assert!(matches!(
            parse(&args(&["--kind", "later"]), "remember", &mut err),
            Err(EXIT_USAGE)
        ));
        assert!(String::from_utf8_lossy(&err).contains("--kind must be 'fact' or 'todo'"));
    }

    #[test]
    fn human_compact_output_names_the_kept_entry() {
        let report = CompactReport {
            dry_run: true,
            considered: 2,
            kept: 1,
            forgotten: vec![memory_route::ForgottenMemory {
                id: "old".to_string(),
                seq: 1,
                text: "报告固定四段".to_string(),
                kept_id: "new".to_string(),
                kept_seq: 2,
                kept_text: "报告固定四段".to_string(),
            }],
            path: "memory.jsonl".to_string(),
        };
        let mut out = Vec::new();
        print_compact(&mut out, &report);
        let text = String::from_utf8(out).expect("utf8");
        assert!(text.contains("would forget 1 of 2 (1 kept)"), "{text}");
        assert!(text.contains("-> keep #2"), "{text}");
        assert!(text.contains("dry run: no rows written"), "{text}");
    }

    #[test]
    fn human_purge_output_reports_counts_and_dry_run() {
        let report = MemoryPurgeReport {
            scope: "global".to_string(),
            workspace: String::new(),
            dry_run: true,
            removed: 2,
            rows_removed: 3,
            kept: 4,
            path: "memory.jsonl".to_string(),
        };
        let mut out = Vec::new();
        print_purge(&mut out, &report);
        let text = String::from_utf8(out).expect("utf8");
        assert!(
            text.contains("would purge 2 entries (3 rows removed, 4 kept)"),
            "{text}"
        );
        assert!(text.contains("dry run: no rows written"), "{text}");
    }

    #[test]
    fn compact_json_has_the_documented_fields() {
        let dir = home("json");
        seed(&dir, "报告固定四段", 1);
        seed(&dir, "报告固定四段", 2);
        let report = memory_route::compact(&dir, memory_scope::GLOBAL, "", true, 3).expect("plan");
        let text = compact_json(&report);
        assert!(text.contains("\"dryRun\": true"), "{text}");
        assert!(text.contains("\"considered\": 2"), "{text}");
        assert!(text.contains("\"kept\": 1"), "{text}");
        assert!(text.contains("\"keptSeq\": 2"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
