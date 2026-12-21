//! `h-agent team`: run a team definition from the roster, or list the teams.
//!
//! A team in the roster is documentation — a coordinator, a list of members and
//! each member's duty — and this command turns it into a dispatch: one worker
//! per member, each on its own subagent session, all sharing one board. The
//! roster is the same scanner the `expert` and `team` tools use, so a team that
//! runs here is a team a turn could also run.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use crate::one_line;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent team <command> [flags]

Run a team of workers or list the teams the roster holds. A worker is one
subagent session; the members share a task board under <dataDir>/teams so their
results are one report rather than N transcripts.

commands:
  list                 every team in the roster, with its members
  run <slug>           dispatch the named team over a fresh board
  view <board>         describe an existing board directory and its journal
  workflow <file>      run a saved workflow document over its own board

flags:
  --json               machine-readable output
  --data-dir <dir>     data directory (default: the h home's configured dataDir)
  --root <dir>         roster root; may be repeated (default: the configured
                       expert roots, then <dataDir>/experts)
  --max-parallel <n>   override the configured bound for this dispatch
  --board <name>       write into <dataDir>/teams/<name> instead of a stamped
                       directory; the name must be new
  --model <name>       model for the workers (default: whatever the provider reads)
  --tools <spec>       which builtin tools the workers get: `read-only` (the
                       default: fs_read, fs_glob, fs_grep, repo_map, read_pdf,
                       read_image, office_read, data_inspect, data_query), `none`, or a comma-separated
                       list of builtin names (fs_read, fs_write, fs_edit, ...)
  --cancel-file <path> stop before starting further workers once this file exists;
                       a running worker is allowed to finish
  --resume             run into an existing --board, skipping completed tasks
  --pull               for run: let workers claim further ready board tasks while they run
  --lease-ms <MS>      for run: lease each claimed task for MS milliseconds and renew it while running
  -h, --help           this message

stdout: the listing or the report. Diagnostics go to stderr.

`workflow <file>` reads a JSON document with v, name and steps (each step has an
id and either a prompt or nested steps, plus an optional needs list). A nested
step may declare `maxParallel` to cap concurrent workers inside its nested
workflow; its board lives under <board>/nested/<step id> and is resumed
independently. It refuses an unknown field, a
dependency on a step that does not exist, or a ring of steps, then runs one level
at a time. A step may declare `retries` (extra attempts after failure) or
`when: always` (run after an earlier level failed). A step whose board task is
already completed is not re-run, so a second run retries only what failed. Its
board is <dataDir>/teams/<workflow name> unless --board names it.

exit codes: 0 ok, 1 failure, 2 usage
";

const VALUE_FLAGS: &[&str] = &[
    "data-dir",
    "root",
    "max-parallel",
    "model",
    "board",
    "cancel-file",
    "tools",
];

#[derive(Debug, Default)]
struct Options {
    json: bool,
    data_dir: String,
    roots: Vec<String>,
    max_parallel: usize,
    board: String,
    model: String,
    cancel_file: String,
    /// `--tools`: `read-only`, `none`, or a comma-separated builtin allow-list.
    /// Empty means "not given": workers default to `read-only`.
    tools: String,
    resume: bool,
    pull: bool,
    lease_ms: Option<u64>,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let reordered = crate::reorder_flags(args, VALUE_FLAGS);
    let Some(command) = crate::command_after_flags(&reordered, VALUE_FLAGS) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let opt = match parse(&reordered, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    // A board projection needs no roster: it describes files that already
    // exist. Handling it before the scan means a broken roster cannot stop an
    // operator from looking at a board.
    if command == "view" {
        return view(&opt, &reordered, stdout, stderr);
    }
    // A workflow file is its own roster, so it is not scanned for experts either:
    // a broken expert directory must not stop a saved plan from running.
    if command == "workflow" {
        return workflow_run(&opt, &reordered, stdout, stderr);
    }

    let roots = resolve_roots(&opt);
    let sets = match scan_roots(&roots, stderr) {
        Ok(sets) => sets,
        Err(code) => return code,
    };

    match command.as_str() {
        "list" => list(&sets, &roots, opt.json, stdout, stderr),
        "run" => run_team(&opt, &sets, &reordered, stdout, stderr),
        other => {
            let _ = writeln!(stderr, "h-agent team: unknown command {other:?}\n\n{USAGE}");
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        // Positionals belong to the dispatch arm (`h-agent team run <slug>`); reading
        // them as flags made every concrete invocation a usage error.
        if !arg.starts_with('-') {
            i += 1;
            continue;
        }
        let name = arg.trim_start_matches('-');
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (name.to_string(), None),
        };
        let mut take = |index: &mut usize| -> std::result::Result<String, i32> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => {
                    *index += 1;
                    match args.get(*index) {
                        Some(value) => Ok(value.clone()),
                        None => {
                            let _ = writeln!(stderr, "h-agent team: --{name} needs a value");
                            Err(EXIT_USAGE)
                        }
                    }
                }
            }
        };
        match name.as_str() {
            "json" if inline.is_none() => opt.json = true,
            "resume" if inline.is_none() => opt.resume = true,
            "pull" if inline.is_none() => opt.pull = true,
            "data-dir" => opt.data_dir = take(&mut i)?,
            "root" => opt.roots.push(take(&mut i)?),
            "model" => opt.model = take(&mut i)?,
            "board" => opt.board = take(&mut i)?,
            "cancel-file" => opt.cancel_file = take(&mut i)?,
            "tools" => opt.tools = take(&mut i)?,
            "lease-ms" => {
                let raw = take(&mut i)?;
                match raw.parse::<u64>() {
                    Ok(value) if value > 0 => opt.lease_ms = Some(value),
                    _ => {
                        let _ = writeln!(
                            stderr,
                            "h-agent team: --lease-ms wants a positive number, got {raw:?}"
                        );
                        return Err(EXIT_USAGE);
                    }
                }
            }
            "max-parallel" => {
                let raw = take(&mut i)?;
                match raw.parse::<usize>() {
                    Ok(value) if value > 0 => opt.max_parallel = value,
                    _ => {
                        let _ = writeln!(
                            stderr,
                            "h-agent team: --max-parallel wants a positive number, got {raw:?}"
                        );
                        return Err(EXIT_USAGE);
                    }
                }
            }
            "" => {}
            other => {
                let _ = writeln!(stderr, "h-agent team: unknown flag --{other}");
                return Err(EXIT_USAGE);
            }
        }
        i += 1;
    }
    Ok(opt)
}

fn resolve_roots(opt: &Options) -> Vec<PathBuf> {
    let cfg = config_for(opt);
    crate::roots::resolve(&opt.roots, &opt.data_dir, cfg.expert_roots(), "experts")
}

fn config_for(opt: &Options) -> h_agent_config::Config {
    let mut cfg = h_agent_config::default_path()
        .ok()
        .and_then(|path| h_agent_config::Config::load(&path).ok())
        .unwrap_or_default();
    // `--data-dir` overrides the config for this run, which is what makes
    // `h-agent team run --data-dir X` land its board under X rather than under
    // whichever home the config names.
    if !opt.data_dir.trim().is_empty() {
        cfg.data_dir = opt.data_dir.trim().to_string();
    }
    crate::adopt_store_policy(&cfg);
    cfg
}

fn data_dir(opt: &Options) -> PathBuf {
    let cfg = config_for(opt);
    crate::paths::configured_dir(&cfg.data_dir)
}

/// Give the team's subagent runner a builtin tool surface, narrowed by
/// `--tools` with the same grammar (and the same read-only default) as
/// `h-agent subagent`. Without it a team worker runs with no tools at all: it
/// cannot even read the files its duty names, so it can only answer from the
/// prompt. The registry is built whole and narrowed by `tool_filter` so a
/// worker's own descriptor allow-list still decides when it is resumed.
fn apply_worker_tools(
    sub: &mut h_agent_subagent::Options,
    opt: &Options,
    workspace: &str,
    dir: &std::path::Path,
) -> std::result::Result<(), String> {
    let spec = if opt.tools.trim().is_empty() {
        "read-only"
    } else {
        opt.tools.trim()
    };
    if spec == "none" {
        sub.tools = None;
        sub.tool_filter = Some(h_agent_subagent::tools::filter(Vec::new()));
        return Ok(());
    }
    let allow = h_agent_subagent::tools::allow_list(spec, dir)?;
    sub.tools = Some(h_agent_subagent::tools::builtin_runner(
        workspace, dir, sub.limits,
    ));
    sub.tool_filter = Some(h_agent_subagent::tools::filter(allow));
    Ok(())
}

fn scan_roots(
    roots: &[PathBuf],
    stderr: &mut dyn Write,
) -> std::result::Result<Vec<h_agent_experts::Set>, i32> {
    let mut sets = Vec::new();
    for root in roots {
        match h_agent_experts::scan(root) {
            Ok(set) => sets.push(set),
            Err(err) => {
                let _ = writeln!(stderr, "h-agent team: {}: {err}", root.display());
                return Err(EXIT_FAILURE);
            }
        }
    }
    Ok(sets)
}

/// Describe an existing board directory: its tasks, which are ready, what each
/// is waiting on, and what the leads journalled. This is the reader that turns
/// the board and journal files into something a person can look at.
fn view(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let positionals = crate::positional::positional(args, "view", VALUE_FLAGS);
    let Some(dir) = positionals.first().copied() else {
        let _ = writeln!(stderr, "h-agent team: view needs a board directory");
        return EXIT_USAGE;
    };
    let path = std::path::Path::new(dir);
    if !path.is_dir() {
        let _ = writeln!(stderr, "h-agent team: no such board directory: {dir}");
        return EXIT_FAILURE;
    }
    let view = match h_agent_team::project(path) {
        Ok(view) => view,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent team: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    if opt.json {
        let tasks: Vec<serde_json::Value> = view
            .tasks
            .iter()
            .map(|task| {
                serde_json::json!({
                    "id": task.id,
                    "subject": task.subject,
                    "status": task.status.as_str(),
                    "owner": task.owner,
                    "revision": task.revision,
                    "ready": task.is_ready(),
                    "waitingOn": task.waiting_on,
                    "missing": task.missing,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "board": view.board,
            "revision": view.revision,
            "counts": {
                "total": view.counts.total(),
                "pending": view.counts.pending,
                "inProgress": view.counts.in_progress,
                "completed": view.counts.completed,
            },
            "tasks": tasks,
            "leads": view.leads.iter().map(|(lead, count)| serde_json::json!({"lead": lead, "entries": count})).collect::<Vec<_>>(),
            "problems": view.problems,
        });
        let _ = writeln!(stdout, "{payload}");
        return EXIT_OK;
    }
    let _ = write!(stdout, "{}", view.render());
    EXIT_OK
}

fn list(
    sets: &[h_agent_experts::Set],
    roots: &[PathBuf],
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let teams: Vec<&h_agent_experts::Team> = sets.iter().flat_map(|set| set.teams()).collect();
    if json {
        let entries: Vec<serde_json::Value> = teams
            .iter()
            .map(|team| {
                serde_json::json!({
                    "slug": team.slug,
                    "name": team.name,
                    "description": team.description,
                    "coordinator": team.coordinator,
                    "members": team.members.iter().map(|member| serde_json::json!({
                        "expert": member.expert,
                        "duty": member.duty,
                    })).collect::<Vec<_>>(),
                    "path": team.path.to_string_lossy(),
                })
            })
            .collect();
        return crate::write_json(
            stdout,
            stderr,
            "team list",
            &serde_json::json!({
                "roots": roots.iter().map(|root| root.to_string_lossy()).collect::<Vec<_>>(),
                "teams": entries,
            }),
        );
    }
    if teams.is_empty() {
        let _ = writeln!(
            stdout,
            "no teams under {}",
            roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        return EXIT_OK;
    }
    let _ = writeln!(stdout, "{:<24} {:<10} members", "team", "coordinator");
    for team in &teams {
        let _ = writeln!(
            stdout,
            "{:<24} {:<10} {}",
            team.slug,
            team.coordinator,
            one_line(&format!("{} member(s)", team.members.len()))
        );
        for member in &team.members {
            let _ = writeln!(
                stdout,
                "  - {:<20} {}",
                member.expert,
                one_line(&member.duty)
            );
        }
    }
    EXIT_OK
}

fn run_team(
    opt: &Options,
    sets: &[h_agent_experts::Set],
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let positionals = crate::positional::positional(args, "run", VALUE_FLAGS);
    let Some(slug) = positionals.first().copied() else {
        return usage(stderr, "run needs a team slug");
    };
    let Some(team) = sets.iter().find_map(|set| set.team(slug)) else {
        let _ = writeln!(
            stderr,
            "h-agent team: no team named {slug:?}; known: {}",
            known(sets)
        );
        return EXIT_FAILURE;
    };

    // A member's prompt is its expert's brief, plus what this team expects of it.
    // The duty is the difference between "summon the reviewer" and "summon the
    // reviewer and check the concurrency story", and a worker that did not get it
    // would be doing a different job than the roster says.
    let mut prompts: Vec<(String, String)> = Vec::new();
    for member in &team.members {
        let mut brief = match sets
            .iter()
            .find_map(|set| h_agent_experts::prompt_for(set, &member.expert))
        {
            Some(brief) => brief,
            None => {
                let _ = writeln!(
                    stderr,
                    "h-agent team: member {:?} is not summonable (the roster names it, the scanner refused it)",
                    member.expert
                );
                return EXIT_FAILURE;
            }
        };
        brief.push_str(&format!(
            "\n\nYour duty in the team {:?}: {}",
            team.slug, member.duty
        ));
        let name = worker_name(&member.expert, prompts.len());
        prompts.push((name, brief));
    }

    // One provider and one runner for the whole dispatch: the workers share the
    // model and the data directory, and a per-worker provider would multiply the
    // TLS handshakes for no gain.
    let cfg = config_for(opt);
    let (provider, _label) = match crate::build_provider(&cfg) {
        Ok(provider) => provider,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent team: no LLM provider: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let workspace = workspace_dir();
    let model = if opt.model.trim().is_empty() {
        cfg.model.clone()
    } else {
        opt.model.trim().to_string()
    };
    if model.trim().is_empty() {
        // The subagent's own message ("Model is required") names the symptom but not
        // the fix, and it arrives with the crate prefix stacked on ours. Say what to
        // do while we still know we are the team command.
        let _ = writeln!(
            stderr,
            "h-agent team: no model configured: pass --model <name> or set \"model\" in config.json"
        );
        return EXIT_FAILURE;
    }
    let dir = data_dir(opt);
    let mut sub = h_agent_subagent::Options::new(
        Arc::clone(&provider),
        dir.clone(),
        workspace.clone(),
        model,
    );
    sub.max_depth = cfg.subagent.max_depth.max(1) as usize;
    if let Err(message) = apply_worker_tools(&mut sub, opt, &workspace, &dir) {
        let _ = writeln!(stderr, "h-agent team: --tools: {message}");
        return EXIT_USAGE;
    }
    let runner = match h_agent_subagent::Runner::new(sub) {
        Ok(runner) => Arc::new(runner),
        Err(err) => {
            let _ = writeln!(stderr, "h-agent team: subagent: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let workers = crate::bridges::SubagentWorkers::new(Arc::clone(&runner), workspace);

    // A board per run, named after the team and the moment: two runs of the same
    // team are two dispatches, and sharing one board would let the second claim
    // the first's completed tasks. `--board` names it instead, because the web
    // panel starts the process and must be able to point at the directory before
    // the first line is written.
    let stamp = crate::epoch_stamp(now_secs());
    let board_name = if opt.board.trim().is_empty() {
        if opt.resume {
            let _ = writeln!(stderr, "h-agent team: --resume needs an existing --board");
            return EXIT_USAGE;
        }
        format!("{slug}-{stamp}")
    } else {
        let name = opt.board.trim();
        if !h_agent_team::valid_name(name) {
            let _ = writeln!(
                stderr,
                "h-agent team: --board {name:?} is not a usable directory name"
            );
            return EXIT_USAGE;
        }
        let exists = crate::bridges::team_root(&data_dir(opt))
            .join(name)
            .exists();
        if exists && !opt.resume {
            let _ = writeln!(stderr, "h-agent team: board {name:?} already exists");
            return EXIT_FAILURE;
        }
        if !exists && opt.resume {
            let _ = writeln!(stderr, "h-agent team: board {name:?} does not exist");
            return EXIT_FAILURE;
        }
        name.to_string()
    };
    let board_root = crate::bridges::team_root(&data_dir(opt)).join(board_name);
    let board = match h_agent_team::Board::open(&board_root) {
        Ok(board) => board,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent team: open board {}: {err}",
                board_root.display()
            );
            return EXIT_FAILURE;
        }
    };

    let parallel = if opt.max_parallel > 0 {
        opt.max_parallel
    } else if cfg.team.max_parallel > 0 {
        cfg.team.max_parallel as usize
    } else {
        h_agent_team::DEFAULT_MAX_PARALLEL
    };

    // A board task per member, named after the worker, so the report counts
    // claimed/completed rather than only reporting that a process exited zero.
    // The id is the worker name because that is how the dispatcher binds a claim
    // to a worker: one name, one task, no lookup table.
    for (index, (name, _)) in prompts.iter().enumerate() {
        if opt.resume {
            // A resumed board already has its rows. Re-adding would fail, and a
            // completed row must stay completed: this dispatch exists to retry
            // the tasks that are still pending.
            if board.task(name).is_some() {
                continue;
            }
        }
        let mut task = h_agent_team::NewTask::new(team.members[index].duty.clone());
        task.description = format!("{} on team {}", team.members[index].expert, team.slug);
        let task = match board.add_task(task.id(name)) {
            Ok(task) => task,
            Err(err) => {
                let _ = writeln!(stderr, "h-agent team: add task {name:?}: {err}");
                return EXIT_FAILURE;
            }
        };
        let _ = task;
    }
    let completed: std::collections::BTreeSet<String> = if opt.resume {
        board
            .tasks()
            .into_iter()
            .filter(|task| task.status == h_agent_team::Status::Completed)
            .map(|task| task.id)
            .collect()
    } else {
        std::collections::BTreeSet::new()
    };
    let mut plan = h_agent_team::Plan::new(&board_root).max_parallel(parallel);
    if let Some(ms) = opt.lease_ms {
        plan = plan.task_lease_ms(ms);
    }
    for (name, prompt) in &prompts {
        if completed.contains(name) {
            continue;
        }
        plan = plan.worker(
            h_agent_team::WorkerSpec::new(name, prompt)
                .task(name)
                .pull(opt.pull),
        );
    }

    // The cancel file is the cross-process half of the handle: a supervisor
    // starts this dispatch with `--cancel-file`, then writes the file to stop
    // workers that have not started yet. A worker already inside its runner is
    // left to finish, because the runner owns that process.
    if !opt.cancel_file.trim().is_empty() {
        let stop = plan.cancel_handle();
        let path = PathBuf::from(opt.cancel_file.trim());
        std::thread::spawn(move || {
            use std::sync::atomic::Ordering;
            while !stop.load(Ordering::SeqCst) {
                if path.exists() {
                    stop.store(true, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
    }

    let report = h_agent_team::run::run(&plan, &board, &workers);
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "team run",
            &serde_json::json!({
                "team": slug,
                "board": board_root.to_string_lossy(),
                "parallel": parallel,
                "cancelFile": opt.cancel_file,
                "report": report,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "{}: {} worker(s), {} task(s) completed, {} failed",
        slug,
        report.workers.len(),
        report.tasks.completed,
        report.tasks.failed
    );
    for worker in &report.workers {
        let _ = writeln!(
            stdout,
            "  - {:<20} {:<6} {}",
            worker.name,
            if worker.ok { "ok" } else { "failed" },
            one_line(&worker.note)
        );
    }
    if !report.problems.is_empty() {
        let _ = writeln!(stdout, "problems:");
        for problem in &report.problems {
            let _ = writeln!(stdout, "  - {problem}");
        }
    }
    let _ = writeln!(stdout, "board: {}", board_root.display());
    if report.ok() {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

/// `team workflow <file>`: a saved plan, run over a board named after it.
///
/// The board is the resume key, which is why its name is the workflow's name and
/// the stamp a `run` uses is absent: the second invocation must find the first
/// invocation's completed rows, and a new directory per run would lose them.
fn workflow_run(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let positionals = crate::positional::positional(args, "workflow", VALUE_FLAGS);
    let Some(path) = positionals.first().copied() else {
        return usage(stderr, "workflow needs a file");
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent team: cannot read {path}: {error}");
            return EXIT_FAILURE;
        }
    };
    let workflow = match h_agent_team::Workflow::parse(&bytes) {
        Ok(workflow) => workflow,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent team: {path}: {}", error.message());
            return EXIT_FAILURE;
        }
    };

    let name = if opt.board.trim().is_empty() {
        workflow.name.clone()
    } else {
        opt.board.trim().to_string()
    };
    if !h_agent_team::valid_name(&name) {
        return usage(
            stderr,
            &format!("--board {name:?} is not a usable directory name"),
        );
    }
    let board_root = crate::bridges::team_root(&data_dir(opt)).join(&name);
    let board = match h_agent_team::Board::open(&board_root) {
        Ok(board) => board,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent team: open board {}: {err}",
                board_root.display()
            );
            return EXIT_FAILURE;
        }
    };
    if board_root.join(h_agent_team::BOARD_FILE).exists() {
        // Not an error and not silent: the point of a saved plan is that a second
        // run continues the first one, so say that is what is happening.
        let _ = writeln!(
            stderr,
            "h-agent team: continuing on the existing board {}; completed steps are not re-run",
            board_root.display()
        );
    }

    let cfg = config_for(opt);
    let (provider, _label) = match crate::build_provider(&cfg) {
        Ok(provider) => provider,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent team: no LLM provider: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let workspace = workspace_dir();
    let model = if opt.model.trim().is_empty() {
        cfg.model.clone()
    } else {
        opt.model.trim().to_string()
    };
    if model.trim().is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent team: no model configured: pass --model <name> or set \"model\" in config.json"
        );
        return EXIT_FAILURE;
    }
    let dir = data_dir(opt);
    let mut sub = h_agent_subagent::Options::new(
        Arc::clone(&provider),
        dir.clone(),
        workspace.clone(),
        model,
    );
    sub.max_depth = cfg.subagent.max_depth.max(1) as usize;
    if let Err(message) = apply_worker_tools(&mut sub, opt, &workspace, &dir) {
        let _ = writeln!(stderr, "h-agent team: --tools: {message}");
        return EXIT_USAGE;
    }
    let runner = match h_agent_subagent::Runner::new(sub) {
        Ok(runner) => Arc::new(runner),
        Err(err) => {
            let _ = writeln!(stderr, "h-agent team: subagent: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let workers = crate::bridges::SubagentWorkers::new(Arc::clone(&runner), workspace);

    let parallel = if opt.max_parallel > 0 {
        opt.max_parallel
    } else if cfg.team.max_parallel > 0 {
        cfg.team.max_parallel as usize
    } else {
        h_agent_team::DEFAULT_MAX_PARALLEL
    };

    let report =
        match h_agent_team::run_workflow(&workflow, &board, &board_root, &workers, parallel) {
            Ok(report) => report,
            Err(err) => {
                let _ = writeln!(stderr, "h-agent team: {}", err.message());
                return EXIT_FAILURE;
            }
        };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "team workflow",
            &serde_json::json!({
                "workflow": workflow.name,
                "file": path,
                "board": board_root.to_string_lossy(),
                "parallel": parallel,
                "report": report,
            }),
        );
    }
    let done = report.steps.iter().filter(|step| step.ok).count();
    let _ = writeln!(
        stdout,
        "{}: {} level(s), {} of {} step(s) done, {} not started",
        report.name,
        report.levels,
        done,
        report.steps.len() + report.skipped.len(),
        report.skipped.len()
    );
    for step in &report.steps {
        let _ = writeln!(
            stdout,
            "  - {:<20} {:<6} {}{}",
            step.id,
            if step.ok { "ok" } else { "failed" },
            if step.resumed { "resumed: " } else { "" },
            one_line(&step.note)
        );
    }
    for skipped in &report.skipped {
        let _ = writeln!(
            stdout,
            "  - {:<20} {:<6} {}",
            skipped.id, "skipped", skipped.why
        );
    }
    if !report.problems.is_empty() {
        let _ = writeln!(stdout, "problems:");
        for problem in &report.problems {
            let _ = writeln!(stdout, "  - {problem}");
        }
    }
    let _ = writeln!(stdout, "board: {}", board_root.display());
    if report.ok() {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn worker_name(expert: &str, index: usize) -> String {
    // Worker names become file names, so they are constrained rather than
    // inherited from the roster's vocabulary.
    let mut name = expert
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    while name.starts_with('.') || name.starts_with('-') {
        name.remove(0);
    }
    if name.is_empty() {
        name = format!("worker-{index}");
    }
    if !h_agent_team::valid_name(&name) {
        name = format!("worker-{index}");
    }
    name
}

fn known(sets: &[h_agent_experts::Set]) -> String {
    let mut names: Vec<String> = sets
        .iter()
        .flat_map(|set| set.teams().iter().map(|team| team.slug.clone()))
        .collect();
    names.sort();
    if names.is_empty() {
        return "none".to_string();
    }
    names.join(", ")
}

fn now_secs() -> i64 {
    h_agent_core::now_millis() / 1000
}

/// The workspace the workers see: the directory `h-agent team run` was typed in.
fn workspace_dir() -> String {
    match std::env::current_dir() {
        Ok(path) => path.to_string_lossy().to_string(),
        Err(_) => ".".to_string(),
    }
}

fn usage(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent team: {message}\n\n{USAGE}");
    EXIT_USAGE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn the_usage_names_every_command() {
        for command in ["list", "run"] {
            assert!(USAGE.contains(command), "usage must name {command}");
        }
        assert!(USAGE.contains("--board"));
    }

    #[test]
    fn a_board_flag_is_kept_for_the_dispatch() {
        let mut err = Vec::new();
        let opt = parse(
            &args(&[
                "run",
                "reviewers",
                "--board",
                "reviewers-20261203-120000",
                "--max-parallel",
                "2",
                "--cancel-file",
                "reports/teams/reviewers.cancel",
            ]),
            &mut err,
        )
        .expect("parse");
        assert_eq!(opt.board, "reviewers-20261203-120000");
        assert_eq!(opt.max_parallel, 2);
        assert_eq!(opt.cancel_file, "reports/teams/reviewers.cancel");
    }

    #[test]
    fn a_resume_flag_is_kept_for_the_retry() {
        let mut err = Vec::new();
        let opt = parse(
            &args(&[
                "run",
                "reviewers",
                "--board",
                "reviewers-20261203-120000",
                "--resume",
            ]),
            &mut err,
        )
        .expect("parse");
        assert!(opt.resume);
        assert_eq!(opt.board, "reviewers-20261203-120000");
    }

    #[test]
    fn a_pull_flag_is_kept_for_the_dispatch() {
        let mut err = Vec::new();
        let opt = parse(&args(&["run", "reviewers", "--pull"]), &mut err).expect("parse");
        assert!(opt.pull);
    }

    struct NoProvider;

    impl h_agent_llm::Provider for NoProvider {
        fn stream(
            &self,
            _req: &h_agent_llm::Request,
        ) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
            Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                "unused",
            ))
        }
    }

    fn bare_subagent_options() -> h_agent_subagent::Options {
        h_agent_subagent::Options::new(
            Arc::new(NoProvider),
            std::env::temp_dir(),
            ".".to_string(),
            "test-model".to_string(),
        )
    }

    #[test]
    fn a_tools_flag_is_kept_for_the_workers() {
        let mut err = Vec::new();
        let opt = parse(
            &args(&["workflow", "plan.json", "--tools", "fs_read,fs_grep"]),
            &mut err,
        )
        .expect("parse");
        assert_eq!(opt.tools, "fs_read,fs_grep");
    }

    #[test]
    fn team_workers_get_the_read_only_tools_by_default() {
        let mut sub = bare_subagent_options();
        let opt = Options::default();
        apply_worker_tools(&mut sub, &opt, ".", &std::env::temp_dir()).expect("default tools");
        assert!(
            sub.tools.is_some(),
            "a worker without a registry has no tools at all"
        );
        let allow = sub
            .tool_filter
            .as_ref()
            .and_then(|filter| filter.allow.clone())
            .expect("allow-list");
        let expect: Vec<String> = h_agent_subagent::tools::READ_ONLY
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        assert_eq!(allow, expect);
    }

    #[test]
    fn team_workers_tools_none_means_no_tools() {
        let mut sub = bare_subagent_options();
        let opt = Options {
            tools: "none".to_string(),
            ..Options::default()
        };
        apply_worker_tools(&mut sub, &opt, ".", &std::env::temp_dir()).expect("none");
        assert!(sub.tools.is_none());
        assert_eq!(
            sub.tool_filter.as_ref().and_then(|f| f.allow.clone()),
            Some(Vec::new())
        );
    }

    #[test]
    fn an_unknown_worker_tool_is_refused() {
        let mut sub = bare_subagent_options();
        let opt = Options {
            tools: "fs_teleport".to_string(),
            ..Options::default()
        };
        let error = apply_worker_tools(&mut sub, &opt, ".", &std::env::temp_dir()).unwrap_err();
        assert!(error.contains("fs_teleport"), "{error}");
    }

    #[test]
    fn a_lease_flag_keeps_the_millisecond_budget() {
        let mut err = Vec::new();
        let opt =
            parse(&args(&["run", "reviewers", "--lease-ms", "2500"]), &mut err).expect("parse");
        assert_eq!(opt.lease_ms, Some(2500));
    }

    #[test]
    fn an_unknown_command_is_a_usage_error() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["nope"]), &mut out, &mut err);
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("unknown command"));
    }

    #[test]
    fn worker_names_survive_the_rosters_vocabulary() {
        // A slug the roster allows but a file name does not.
        assert_eq!(worker_name("ベース", 3), "worker-3");
        assert_eq!(worker_name(".hidden", 0), "hidden");
        assert_eq!(worker_name("rust-reviewer", 0), "rust-reviewer");
    }

    #[test]
    fn listing_no_teams_is_success() {
        let set = h_agent_experts::Set::empty();
        let dir = std::env::temp_dir().join(format!(
            "agent-team-cmd-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_default()
        ));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = list(&[set], &[dir], false, &mut out, &mut err);
        assert_eq!(code, EXIT_OK);
        assert!(String::from_utf8_lossy(&out).contains("no teams under"));
    }
}

#[test]
fn view_needs_a_board_directory() {
    let opt = Options::default();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = view(&opt, &["view".to_string()], &mut out, &mut err);
    assert_eq!(code, EXIT_USAGE);
    assert!(String::from_utf8_lossy(&err).contains("board directory"));
}

#[test]
fn view_of_a_directory_that_does_not_exist_is_a_failure() {
    let opt = Options::default();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = view(
        &opt,
        &["view".to_string(), "no-such-board-dir-xyz".to_string()],
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_FAILURE);
    assert!(String::from_utf8_lossy(&err).contains("no such board directory"));
}

#[test]
fn view_describes_an_empty_board() {
    let dir = std::env::temp_dir().join(format!("agent-team-view-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create");
    let opt = Options::default();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = view(
        &opt,
        &["view".to_string(), dir.to_string_lossy().into_owned()],
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("0 task(s)"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_usage_names_view() {
    assert!(USAGE.contains("view <board>"), "usage must mention view");
}
