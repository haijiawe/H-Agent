//! The ten measurements. All session work goes through h-agent-core and
//! h-agent-session; everything else is std plus the workspace's JSON door.
//!
//! A "phase" is one timing sample. `value` is the fastest phase, and
//! `p50`/`p95` are computed over all phases (see `stats`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h_agent_core::{Error, ErrorKind, Event, EventType};
use h_agent_session::{Options, Projection, Store};
use serde_json::json;

use crate::baseline::MetricRow;
use crate::gate::{default_ceiling, default_floor, default_tolerance};
use crate::platform;
use crate::stats::{self, Stat};

pub const VERSION_RUNS: usize = 20;
pub const FSYNC_APPENDS: usize = 200;
pub const BATCH_APPENDS: usize = 2000;
pub const BATCH_SYNC_EVERY: usize = 100;
pub const LOG_EVENTS: usize = 10_000;
pub const RECORD_BYTES: usize = 3800;
pub const PHASES: usize = 20;
pub const RT_PHASES: usize = 20;
pub const RT_OPS_PER_PHASE: usize = 1000;
/// Each metric is measured in two independent child processes and the better
/// result is kept. A single run where the desktop's antivirus, indexer or
/// installer stalls every file read is environment noise, not a H
/// regression; a real regression shows up in both attempts.
pub const ATTEMPTS: usize = 2;
pub const RUNTIME_BUDGET: Duration = Duration::from_secs(60);

fn make_event(session: &str) -> Event {
    let text = "x".repeat(RECORD_BYTES);
    let mut event = Event::new(
        session,
        EventType::USER_MESSAGE,
        Some(json!({ "text": text })),
    );
    // Event::new leaves id/ts for Store::append to fill. The codec benchmark
    // parses a canonical line directly, so it needs an already-valid event.
    event.id = "bench-event".to_string();
    event.ts = 1;
    event
}

fn temp_dir(tag: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("agent-bench-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("bench: cannot create temp dir {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Build `h-agent-cli` and return the exact executable path cargo reports.
/// Guessing `target/release/h` would break under a custom CARGO_TARGET_DIR
/// (this repository uses an ASCII target dir outside the source tree).
pub fn find_agent_binary(root: &Path) -> Result<PathBuf, String> {
    let mut command = Command::new("cargo");
    command
        .args([
            "build",
            "--release",
            "-p",
            "h-agent-cli",
            "--message-format=json",
        ])
        .current_dir(root);
    // Network policy belongs to the caller, not to the harness: a hosted
    // runner starts with an empty registry and must be allowed to download,
    // while the offline development box sets `H_AGENT_BENCH_OFFLINE=1`. Passing
    // `--offline` unconditionally is how the first bench workflow died with
    // "failed to download aho-corasick ... --offline was specified".
    if matches!(
        std::env::var("H_AGENT_BENCH_OFFLINE").as_deref(),
        Ok("1") | Ok("true")
    ) {
        command.arg("--offline");
    }
    let output = command
        .output()
        .map_err(|e| format!("bench: cannot run cargo build h-agent-cli: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "bench: cargo build h-agent-cli failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("reason").and_then(|v| v.as_str()) != Some("compiler-artifact") {
            continue;
        }
        if let Some(path) = value.get("executable").and_then(|v| v.as_str()) {
            if !path.is_empty() && Path::new(path).is_file() {
                return Ok(PathBuf::from(path));
            }
        }
    }
    Err("bench: cargo build did not report a h executable".to_string())
}

/// 20 cold `h-agent --version` launches, one per phase. One unrecorded launch
/// first lets Windows Defender scan a freshly built binary; without it the
/// first run after every rebuild reported 9–10 ms and failed a 6.4 ms baseline.
/// Unit: ms (lower better).
pub fn version_startup(binary: &Path) -> Result<Stat, String> {
    let warm = Command::new(binary)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("bench: warm up h --version: {e}"))?;
    if !warm.status.success() {
        return Err(format!("bench: warm-up h --version exited {}", warm.status));
    }
    let mut samples = Vec::with_capacity(VERSION_RUNS);
    for _ in 0..VERSION_RUNS {
        let elapsed_ms = stats::measure_phase(|| {
            let output = Command::new(binary)
                .arg("--version")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| format!("bench: launch h --version: {e}"))?;
            if !output.status.success() {
                return Err(format!("bench: h --version exited {}", output.status));
            }
            Ok(())
        })?;
        samples.push(elapsed_ms);
    }
    Ok(stats::make_stat(&samples, "ms"))
}

/// Append-only throughput with a fresh log per phase. A `sync_every` of 1
/// means one fsync per event; 100 batches them. Unit: events/sec (higher).
fn append_throughput(
    tag: &str,
    sync_every: usize,
    count: usize,
    no_fsync: bool,
) -> Result<Stat, String> {
    let dir = temp_dir(tag)?;
    let session = format!("bench-{tag}");
    let mut samples = Vec::with_capacity(PHASES);
    for phase in 0..PHASES {
        let path = dir.join(format!("{tag}-{phase}.jsonl"));
        let elapsed_ms = stats::measure_phase(|| {
            let store = Store::open(
                &path,
                Options {
                    sync_every,
                    no_fsync,
                },
            )
            .map_err(|e| format!("bench: open {}: {e}", path.display()))?;
            for _ in 0..count {
                store
                    .append(&make_event(&session))
                    .map_err(|e| format!("bench: append: {e}"))?;
            }
            store.close().map_err(|e| format!("bench: close: {e}"))?;
            if store.last_seq() != count as u64 {
                return Err(format!(
                    "bench: expected {count} events, got {}",
                    store.last_seq()
                ));
            }
            Ok(())
        })?;
        samples.push(count as f64 / (elapsed_ms / 1000.0));
        let _ = fs::remove_file(&path);
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "events/sec"))
}

pub fn session_append_fsync() -> Result<Stat, String> {
    append_throughput("fsync", 1, FSYNC_APPENDS, false)
}

pub fn session_append_batch() -> Result<Stat, String> {
    append_throughput("batch", BATCH_SYNC_EVERY, BATCH_APPENDS, false)
}

/// The policy the binary actually ships (`Options::default()`), measured on the
/// same workload as the two above.
///
/// Why a third row: `session_append_fsync` and `session_append_batch` measure
/// two knobs a caller may pass. Neither answers "what does a real session
/// cost", and a change to the default would otherwise move the product without
/// moving a single number the gate watches. This row is that number: it must
/// stay near the batched one, and the gate fails if it drifts back toward the
/// per-event rate.
pub fn session_append_shipped() -> Result<Stat, String> {
    let options = h_agent_session::Options::default();
    append_throughput(
        "shipped",
        options.sync_every,
        BATCH_APPENDS,
        options.no_fsync,
    )
}

/// One `Store::open` on the 10,000 × 4 KiB log, per phase. Unit: milliseconds.
///
/// `session_replay_10k` includes the open, but its floor was set while the open
/// still walked the whole file — putting that walk back costs 40 ms and the
/// floor would not notice, because 148k events/sec is still above 100k. This
/// row is what notices: ~0.4 ms with the tail scan, ~40 ms without it.
pub fn session_open_10k() -> Result<Stat, String> {
    let dir = temp_dir("open")?;
    let path = dir.join("log.jsonl");
    make_big_log(&path, "bench-open")?;
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            let store = Store::open(
                &path,
                Options {
                    sync_every: usize::MAX,
                    no_fsync: true,
                },
            )
            .map_err(|e| format!("bench: open: {e}"))?;
            if store.last_seq() != LOG_EVENTS as u64 {
                return Err(format!("bench: open reported {} records", store.last_seq()));
            }
            Ok(())
        })?;
        samples.push(elapsed_ms);
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "ms"))
}

/// Decompose `session_append_batch` into its three candidate costs.
///
/// Same event size, same fresh-file-per-phase discipline as the gate metric; the
/// only variable is how often bytes reach the device. If `no-fsync` is near the
/// batched number, the gap is encoding/allocation, not the disk. If per-event
/// fsync collapses while batched stays high, the device's flush latency is the
/// dominant term and a slower baseline is an environment fact, not a code
/// regression. Diagnostic only: never written to the baseline, never gated.
pub fn append_profile() -> Result<Vec<(&'static str, Stat)>, String> {
    Ok(vec![
        (
            "profile-nofsync",
            append_throughput("profile-nofsync", usize::MAX, BATCH_APPENDS, true)?,
        ),
        (
            "profile-batch100",
            append_throughput("profile-batch100", BATCH_SYNC_EVERY, BATCH_APPENDS, false)?,
        ),
        (
            "profile-fsync1",
            append_throughput("profile-fsync1", 1, BATCH_APPENDS, false)?,
        ),
    ])
}

/// Write one 10k × 4KB log once, then time reopen+replay per phase.
fn make_big_log(path: &Path, session: &str) -> Result<(), String> {
    let store = Store::open(
        path,
        Options {
            sync_every: 1000,
            no_fsync: false,
        },
    )
    .map_err(|e| format!("bench: open big log: {e}"))?;
    for _ in 0..LOG_EVENTS {
        store
            .append(&make_event(session))
            .map_err(|e| format!("bench: append big log: {e}"))?;
    }
    store
        .close()
        .map_err(|e| format!("bench: close big log: {e}"))?;
    if store.last_seq() != LOG_EVENTS as u64 {
        return Err(format!("bench: big log has {} events", store.last_seq()));
    }
    Ok(())
}

/// Write a 10k-event log shaped like one finished turn: mostly 4KiB user
/// messages, with usage on every hundredth event, an approval request/decision
/// pair, and one no-approver tool result. The mix is what makes the fold touch
/// every branch instead of only the `turn != wanted` fast path.
fn make_turn_facts_log(path: &Path, session: &str, turn: u32) -> Result<(), String> {
    let store = Store::open(
        path,
        Options {
            sync_every: 1000,
            no_fsync: false,
        },
    )
    .map_err(|e| format!("bench: open turn-facts log: {e}"))?;
    for index in 0..LOG_EVENTS {
        let mut event = if index % 100 == 10 {
            let mut event = Event::new(
                session,
                EventType::ASSISTANT_MESSAGE,
                Some(json!({
                    "text": "answer",
                    "usage": {"inputTokens": 2, "outputTokens": 1}
                })),
            );
            event.id = format!("bench-turn-{index}");
            event.ts = 1;
            event
        } else if index % 100 == 20 {
            let mut event = Event::new(
                session,
                EventType::APPROVAL_REQUEST,
                Some(json!({
                    "approvalId": format!("a-{index}"),
                    "callId": format!("c-{index}"),
                    "tool": "fs_read"
                })),
            );
            event.id = format!("bench-turn-{index}");
            event.ts = 1;
            event
        } else if index % 100 == 21 {
            let mut event = Event::new(
                session,
                EventType::APPROVAL_DECISION,
                Some(json!({
                    "approvalId": format!("a-{}", index - 1),
                    "decision": "allow"
                })),
            );
            event.id = format!("bench-turn-{index}");
            event.ts = 1;
            event
        } else if index % 100 == 30 {
            let mut event = Event::new(
                session,
                EventType::TOOL_RESULT,
                Some(json!({
                    "tool": "fs_write",
                    "callId": format!("c-{index}"),
                    "ok": false,
                    "code": "no_approver"
                })),
            );
            event.id = format!("bench-turn-{index}");
            event.ts = 1;
            event
        } else {
            let mut event = make_event(session);
            event.id = format!("bench-turn-{index}");
            event
        };
        event.turn = turn;
        store
            .append(&event)
            .map_err(|e| format!("bench: append turn-facts log: {e}"))?;
    }
    store
        .close()
        .map_err(|e| format!("bench: close turn-facts log: {e}"))?;
    if store.last_seq() != LOG_EVENTS as u64 {
        return Err(format!(
            "bench: turn-facts log has {} events",
            store.last_seq()
        ));
    }
    Ok(())
}

/// 10,000 events folded into one turn's usage, approvals and no-approver flag
/// by the shipped `h_agent_agent::turn_facts` path. Unit: events/sec.
pub fn session_turn_facts_10k() -> Result<Stat, String> {
    let dir = temp_dir("turn-facts")?;
    let path = dir.join("log.jsonl");
    make_turn_facts_log(&path, "bench-turn-facts", 1)?;
    let store = Store::open(
        &path,
        Options {
            sync_every: usize::MAX,
            no_fsync: true,
        },
    )
    .map_err(|e| format!("bench: reopen turn-facts log: {e}"))?;
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            let facts = h_agent_agent::turn_facts(&store, 1, "no_approver");
            if facts.usage.input_tokens != 200
                || facts.usage.output_tokens != 100
                || facts.approvals.len() != 100
                || !facts.ask_denied
            {
                return Err(format!(
                    "bench: turn facts are wrong (usage {} / {}, approvals {}, denied {})",
                    facts.usage.input_tokens,
                    facts.usage.output_tokens,
                    facts.approvals.len(),
                    facts.ask_denied
                ));
            }
            Ok(())
        })?;
        samples.push(LOG_EVENTS as f64 / (elapsed_ms / 1000.0));
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "events/sec"))
}

/// 10,000 events read back through h-agent-session in phase. Unit: events/sec.
pub fn session_replay_10k() -> Result<Stat, String> {
    let dir = temp_dir("replay")?;
    let path = dir.join("log.jsonl");
    make_big_log(&path, "bench-replay")?;
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            let store = Store::open(
                &path,
                Options {
                    sync_every: usize::MAX,
                    no_fsync: true,
                },
            )
            .map_err(|e| format!("bench: reopen replay log: {e}"))?;
            let mut seen = 0usize;
            store
                .read_from(0, |event| {
                    if event.seq != seen as u64 + 1 {
                        return Err(Error::new(
                            ErrorKind::Invalid,
                            format!("bench: seq gap at {seen}"),
                        ));
                    }
                    seen += 1;
                    Ok(())
                })
                .map_err(|e| format!("bench: replay: {e}"))?;
            if seen != LOG_EVENTS {
                return Err(format!("bench: replayed {seen} events"));
            }
            Ok(())
        })?;
        samples.push(LOG_EVENTS as f64 / (elapsed_ms / 1000.0));
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "events/sec"))
}

/// Same 10k log folded by `Projection::from_store`, the shipped resume path.
/// The store is opened once, outside the phases; each phase streams the log
/// through `Store::read_from` without keeping the parsed events alive.
pub fn session_projection_10k() -> Result<Stat, String> {
    let dir = temp_dir("projection")?;
    let path = dir.join("log.jsonl");
    make_big_log(&path, "bench-projection")?;
    let store = Store::open(
        &path,
        Options {
            sync_every: usize::MAX,
            no_fsync: true,
        },
    )
    .map_err(|e| format!("bench: reopen projection log: {e}"))?;
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            let snapshot =
                Projection::from_store(&store).map_err(|e| format!("bench: project: {e}"))?;
            if snapshot.last_seq != LOG_EVENTS as u64
                || snapshot.counters.messages != LOG_EVENTS
                || snapshot.counters.skipped != 0
                || snapshot.counters.duplicates != 0
            {
                return Err(format!(
                    "bench: projection mismatch (last_seq={}, messages={}, skipped={}, duplicates={})",
                    snapshot.last_seq,
                    snapshot.counters.messages,
                    snapshot.counters.skipped,
                    snapshot.counters.duplicates
                ));
            }
            Ok(())
        })?;
        samples.push(LOG_EVENTS as f64 / (elapsed_ms / 1000.0));
    }
    store
        .close()
        .map_err(|e| format!("bench: close projection log: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "events/sec"))
}

/// The cold-start `Agent::pending` path over the same 10k log: a fresh
/// `InboxCursor` folds every `agent/inbox` row once, without constructing an
/// agent or a provider. A resident agent keeps that cursor and only reads the
/// tail, which is why this is the worst case for the queue.
pub fn session_inbox_10k() -> Result<Stat, String> {
    let dir = temp_dir("inbox")?;
    let path = dir.join("log.jsonl");
    make_big_log(&path, "bench-inbox")?;
    let store = Store::open(
        &path,
        Options {
            sync_every: usize::MAX,
            no_fsync: true,
        },
    )
    .map_err(|e| format!("bench: reopen inbox log: {e}"))?;
    let mut samples = Vec::with_capacity(PHASES);
    for _ in 0..PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            let inbox = h_agent_agent::InboxCursor::new()
                .pending(&store)
                .map_err(|e| format!("bench: fold pending: {e}"))?;
            if !inbox.is_empty() {
                return Err("bench: a log of user messages produced pending work".to_string());
            }
            Ok(())
        })?;
        samples.push(LOG_EVENTS as f64 / (elapsed_ms / 1000.0));
    }
    store
        .close()
        .map_err(|e| format!("bench: close inbox log: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    Ok(stats::make_stat(&samples, "events/sec"))
}

/// 5 phases × 1,000 canonical marshal + parse operations on one 4KB event.
/// Unit: ns/op (lower better).
pub fn event_roundtrip() -> Result<Stat, String> {
    let event = make_event("bench-roundtrip");
    let mut samples = Vec::with_capacity(RT_PHASES);
    for _ in 0..RT_PHASES {
        let elapsed_ms = stats::measure_phase(|| {
            for _ in 0..RT_OPS_PER_PHASE {
                let line = event
                    .canonical()
                    .map_err(|e| format!("bench: canonical: {e}"))?;
                let back =
                    Event::parse_line(&line).map_err(|e| format!("bench: parse_line: {e}"))?;
                if back.typ != event.typ || back.session != event.session {
                    return Err("bench: roundtrip changed the event".to_string());
                }
            }
            Ok(())
        })?;
        samples.push(elapsed_ms * 1_000_000.0 / RT_OPS_PER_PHASE as f64);
    }
    Ok(stats::make_stat(&samples, "ns/op"))
}

fn row(name: &str, unit: &str, stat: Stat) -> MetricRow {
    MetricRow {
        name: name.to_string(),
        unit: unit.to_string(),
        value: stat.value,
        samples: stat.samples,
        p50: stat.p50,
        p95: stat.p95,
        tolerance: default_tolerance(name),
        floor: default_floor(name),
        ceiling: default_ceiling(name, platform::os()),
    }
}

/// Name and unit of every metric, in the order a run reports them.
pub const METRICS: [(&str, &str); 12] = [
    ("version_startup", "ms"),
    ("session_append_fsync", "events/sec"),
    ("session_append_batch", "events/sec"),
    ("session_append_shipped", "events/sec"),
    ("session_open_10k", "ms"),
    ("session_replay_10k", "events/sec"),
    ("session_projection_10k", "events/sec"),
    ("session_inbox_10k", "events/sec"),
    ("session_turn_facts_10k", "events/sec"),
    ("event_roundtrip", "ns/op"),
    ("agent_loop_tools", "ms/turn"),
    ("team_dispatch_four", "ms/dispatch"),
];

/// Measure exactly one metric. This is the child half of process isolation:
/// each metric runs in a fresh `h-agent-bench`, so a previous metric's writes,
/// page cache or disk queue cannot decide this one's number.
///
/// `H_AGENT_BENCH_BINARY` is set by the parent to the path it already built;
/// when run by hand, `version_startup` falls back to building it.
pub fn run_metric(name: &str, root: &Path) -> Result<MetricRow, String> {
    let unit = METRICS
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, unit)| *unit)
        .ok_or_else(|| {
            format!(
                "bench: unknown metric {name:?}; want one of {}",
                METRICS
                    .iter()
                    .map(|(candidate, _)| *candidate)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    let stat = match name {
        "version_startup" => {
            let binary = match std::env::var_os("H_AGENT_BENCH_BINARY") {
                Some(path) if Path::new(&path).is_file() => PathBuf::from(path),
                _ => find_agent_binary(root)?,
            };
            version_startup(&binary)?
        }
        "session_append_fsync" => session_append_fsync()?,
        "session_append_batch" => session_append_batch()?,
        "session_append_shipped" => session_append_shipped()?,
        "session_open_10k" => session_open_10k()?,
        "session_replay_10k" => session_replay_10k()?,
        "session_projection_10k" => session_projection_10k()?,
        "session_inbox_10k" => session_inbox_10k()?,
        "session_turn_facts_10k" => session_turn_facts_10k()?,
        "event_roundtrip" => event_roundtrip()?,
        "agent_loop_tools" => crate::workload::agent_loop_tools()?,
        "team_dispatch_four" => crate::workload::team_dispatch_four()?,
        _ => unreachable!("the name came from METRICS"),
    };
    Ok(row(name, unit, stat))
}

/// Run every metric, each in its own child process, skipping any that would
/// exceed the 60s budget.
///
/// Why child processes: before this, `session_append_fsync` ran immediately
/// before `session_append_batch` in one process. A process boundary removes the
/// previous metric's page cache and disk queue from the next one's number. It
/// does not remove the SSD's own burst cache, which is why the batch floor in
/// `gate` is part of the same change.
pub fn run_all(root: &Path) -> Result<Vec<MetricRow>, String> {
    // Build once here, outside every metric's clock; the children inherit the
    // path and never pay for `cargo build` inside a measurement.
    let binary = find_agent_binary(root)?;
    let executable = std::env::current_exe()
        .map_err(|e| format!("bench: cannot resolve the bench executable: {e}"))?;
    let started = Instant::now();
    let mut rows = Vec::with_capacity(METRICS.len());

    for (name, unit) in METRICS {
        if started.elapsed() >= RUNTIME_BUDGET {
            eprintln!("bench: skip {name}: 60s runtime budget exhausted");
            continue;
        }
        let mut best: Option<MetricRow> = None;
        for attempt in 0..ATTEMPTS {
            if attempt > 0 && started.elapsed() >= RUNTIME_BUDGET {
                break;
            }
            let row = run_metric_child(&executable, name, &binary, root)?;
            best = Some(match best {
                Some(current) if is_better(&row, &current, unit) => row,
                Some(current) => current,
                None => row,
            });
        }
        if let Some(row) = best {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn run_metric_child(
    executable: &Path,
    name: &str,
    binary: &Path,
    root: &Path,
) -> Result<MetricRow, String> {
    let output = Command::new(executable)
        .arg("-metric")
        .arg(name)
        .env("H_AGENT_BENCH_BINARY", binary)
        .current_dir(root)
        .output()
        .map_err(|e| format!("bench: cannot launch the {name} child: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "bench: {name} child exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| format!("bench: {name} child printed no JSON row"))?;
    serde_json::from_str(line.trim())
        .map_err(|e| format!("bench: {name} child printed bad JSON: {e}"))
}

fn is_better(candidate: &MetricRow, current: &MetricRow, unit: &str) -> bool {
    if stats::higher_is_better(unit) {
        candidate.value > current.value
    } else {
        candidate.value < current.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_the_go_oracle() {
        assert_eq!(VERSION_RUNS, 20);
        assert_eq!(FSYNC_APPENDS, 200);
        assert_eq!(BATCH_APPENDS, 2000);
        assert_eq!(BATCH_SYNC_EVERY, 100);
        assert_eq!(LOG_EVENTS, 10_000);
        assert_eq!(RECORD_BYTES, 3800);
        assert_eq!(PHASES, 20);
        assert_eq!(RT_PHASES, 20);
        assert_eq!(RT_OPS_PER_PHASE, 1000);
        assert_eq!(ATTEMPTS, 2);
        assert_eq!(RUNTIME_BUDGET, Duration::from_secs(60));
    }

    #[test]
    fn generated_event_is_roughly_4kb_and_roundtrips() {
        let event = make_event("test");
        let line = event.canonical().unwrap();
        assert!(line.len() >= RECORD_BYTES);
        assert!(line.len() < RECORD_BYTES + 200);
        let back = Event::parse_line(&line).unwrap();
        assert_eq!(back.session, "test");
        assert_eq!(back.typ, EventType::USER_MESSAGE.0);
    }

    #[test]
    fn small_append_run_uses_the_real_session_store() {
        let dir = temp_dir("append-smoke").unwrap();
        let path = dir.join("small.jsonl");
        let store = Store::open(
            &path,
            Options {
                sync_every: 1,
                no_fsync: false,
            },
        )
        .unwrap();
        for _ in 0..5 {
            store.append(&make_event("smoke")).unwrap();
        }
        store.close().unwrap();
        assert_eq!(store.last_seq(), 5);
        let events = read_all_count(&path);
        assert_eq!(events, 5);
        // The sidecar lock file stays open until the last Store for this path
        // drops; on Windows removing the directory before that fails.
        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }

    fn read_all_count(path: &Path) -> usize {
        let store = Store::open(
            path,
            Options {
                sync_every: usize::MAX,
                no_fsync: true,
            },
        )
        .unwrap();
        let mut count = 0;
        store
            .read_from(0, |_| {
                count += 1;
                Ok(())
            })
            .unwrap();
        count
    }

    #[test]
    fn unknown_metric_is_rejected_before_any_measurement() {
        let error = run_metric("not_a_metric", Path::new(".")).unwrap_err();
        assert!(error.contains("unknown metric"), "{error}");
    }

    #[test]
    fn row_carries_the_metric_tolerance() {
        let stat = Stat {
            value: 1.0,
            p50: 1.0,
            p95: 1.1,
            samples: 20,
        };
        assert_eq!(
            row("session_append_fsync", "events/sec", stat.clone()).tolerance,
            0.35
        );
        assert_eq!(row("event_roundtrip", "ns/op", stat).tolerance, 0.10);
    }
}
