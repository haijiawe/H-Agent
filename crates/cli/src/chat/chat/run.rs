//! The command entry point and its one-turn driver.

use super::*;

/// Run `agent-evolution chat`. Kept as a thin wrapper so the whole surface is testable.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    match run_inner(args, stdout, stderr) {
        Ok(code) => code,
        Err(code) => code,
    }
}

pub(super) fn run_inner(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    let mut opts = parse_chat_flags(args, stderr)?;

    // The daemon path is a different transport, not a different set of rules.
    // It validates its own supported subset before it touches the network.
    if !opts.daemon.is_empty() {
        return daemon::run(&opts, stdout, stderr);
    }

    if !opts.resume.is_empty() && !opts.fork.is_empty() {
        return Err(runtime_error_str(stderr, "--resume and --fork contradict each other: resume continues a session, fork copies it into a new one"));
    }
    if !opts.resume.is_empty() && !opts.session.is_empty() {
        return Err(runtime_error_str(
            stderr,
            &format!(
                "--resume {} already names the session: drop --session {}",
                opts.resume, opts.session
            ),
        ));
    }
    if !opts.resume.is_empty() && !valid_session_id(&opts.resume) {
        return Err(runtime_error_str(stderr, &format!("invalid --resume {:?}: use 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit", opts.resume)));
    }
    if opts.continue_latest
        && (!opts.resume.is_empty() || !opts.session.is_empty() || !opts.fork.is_empty())
    {
        return Err(runtime_error_str(
            stderr,
            "--continue chooses the session itself: drop --session, --resume or --fork",
        ));
    }
    if !opts.fork.is_empty() && !valid_session_id(&opts.fork) {
        return Err(runtime_error_str(stderr, &format!("invalid --fork {:?}: use 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit", opts.fork)));
    }
    if opts.retry_last {
        if opts.resume.is_empty() && !opts.continue_latest {
            return Err(runtime_error_str(
                stderr,
                "--retry-last needs --resume <id> or --continue: it retries a turn that already exists",
            ));
        }
        if !opts.fork.is_empty() || !opts.session.is_empty() {
            return Err(runtime_error_str(
                stderr,
                "--retry-last continues an existing session: drop --fork and --session",
            ));
        }
        if !opts.goal.is_empty() {
            return Err(runtime_error_str(
                stderr,
                "--retry-last runs exactly one turn: drop --goal",
            ));
        }
        if !opts.positionals.is_empty() {
            return Err(runtime_error_str(
                stderr,
                "--retry-last repeats the last user message: drop the prompt argument",
            ));
        }
    }
    let approve = approval_mode(&opts.approve)?;
    if approve == ApproveMode::Prompt && !std::io::stdin().is_terminal() {
        return Err(runtime_error_str(stderr, "--approve=prompt needs a terminal on stdin: use --approve=always to allow every tool call, or run agent-evolution chat in a terminal"));
    }
    opts.max_steps_cap = parse_max_steps(&opts.max_steps)?;
    opts.quote_seq = parse_quote(&opts.quote)?;

    let cfg = load_config()?;
    let prompt = if opts.retry_last {
        String::new()
    } else {
        let prompt = chat_prompt(&opts, stderr)?;
        if prompt.is_empty() {
            return Err(usage_error_str(
                stderr,
                "empty prompt: pass it as an argument or pipe it on stdin",
            ));
        }
        prompt
    };
    let sandbox = resolve_sandbox(&opts.sandbox, &cfg)?;
    // SSH flags are usage errors, so they must be judged before a missing model
    // turns the same command into a runtime error. `execute_turn` resolves them
    // again when it actually builds the tool set.
    let remote = match crate::remote::resolve(
        crate::remote::Flags {
            target: &opts.ssh,
            workspace: &opts.ssh_workspace,
            port: opts.ssh_port,
            identity: &opts.ssh_identity,
        },
        sandbox,
    ) {
        Ok(remote) => remote,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution chat: {err}");
            return Err(EXIT_USAGE);
        }
    };
    if opts.ssh_fs && remote.is_none() {
        return Err(usage_error_str(
            stderr,
            "--ssh-fs needs --ssh <target> and --ssh-workspace <dir>: it moves the file and reader tools onto that host",
        ));
    }
    if opts.ssh_sandbox && remote.is_none() {
        return Err(usage_error_str(
            stderr,
            "--ssh-sandbox needs --ssh <target> and --ssh-workspace <dir>: it confines the remote shell with bubblewrap there",
        ));
    }
    let model = resolve_model(&opts.model, &cfg)?;
    let workspace = workspace_dir()?;
    let workspace_str = workspace.to_string_lossy().to_string();
    // `--cache-friendly` is a cache-hygiene bundle, not a session selector: it
    // skips compaction and reports prefix drift, but it never appends a new
    // question to a session the operator did not name. Use `--continue` (or
    // `--resume`) when the same session is actually wanted.
    let continue_latest = opts.continue_latest;
    if continue_latest {
        match latest_session_for_workspace(&cfg.data_dir, &workspace_str) {
            Some(id) => {
                opts.resume = id.clone();
                let _ = writeln!(
                    stderr,
                    "agent-evolution chat: cache: continuing session {id} (newest in this workspace)"
                );
            }
            None => {
                return Err(runtime_error_str(
                    stderr,
                    "agent-evolution chat: --continue found no session in this workspace",
                ));
            }
        }
    }
    let session_id = if !opts.resume.is_empty() {
        opts.resume.clone()
    } else if !opts.session.is_empty() {
        if !valid_session_id(&opts.session) {
            return Err(runtime_error_str(stderr, &format!("invalid --session {:?}: use 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit", opts.session)));
        }
        opts.session.clone()
    } else {
        new_session_id().map_err(|e| runtime_error_str(stderr, &format!("{e}")))?
    };
    // `agent-evolution chat` is a resident host too: it can append turns, recover an open
    // one, and pursue a goal. Claim the same lease `agent-evolution web` claims so two
    // processes cannot advance one session at the same time. The guard lives
    // until this command returns, not merely until the first turn ends.
    let _lease = match SessionLease::acquire(std::path::Path::new(&cfg.data_dir), &session_id) {
        Ok(lease) => lease,
        Err(error) => return Err(runtime_error_str(stderr, error.message())),
    };
    if let Some(remote) = &remote {
        let result = if opts.ssh_fs {
            crate::remote::check_remote_workspace(remote)
        } else {
            crate::remote::check_shared_workspace(remote, &workspace)
        };
        if let Err(error) = result {
            return Err(runtime_error_str(
                stderr,
                &format!("remote workspace check: {error}"),
            ));
        }
    }

    let (prompt, turn_attempt, retry_of) = if opts.retry_last {
        retry_last_turn(&cfg, &session_id, stderr)?
    } else {
        (prompt, 0, 0)
    };
    // Quoting happens after the question is known and after the session is
    // resolved: the seq names a row in this session's own log, and a retry
    // repeats a question rather than answering one.
    let prompt = match opts.quote_seq {
        None => prompt,
        Some(_) if opts.retry_last => {
            return Err(runtime_error_str(
                stderr,
                "--retry-last repeats the last question: drop --quote",
            ))
        }
        Some(seq) => quote_prompt(&cfg, &session_id, seq, &prompt, stderr)?,
    };

    if opts.max_rounds.trim().is_empty() {
        // nothing to validate
    } else if opts.goal.is_empty() {
        return Err(usage_error_str(
            stderr,
            "--max-rounds only means something together with --goal",
        ));
    }

    let goal_rounds = parse_max_rounds(&opts.max_rounds)?;
    if opts.goal.trim().is_empty() {
        return execute_turn(
            &opts,
            &cfg,
            &prompt,
            &model,
            &session_id,
            sandbox,
            &workspace_str,
            approve,
            false,
            agent_evolution_agent::Cancel::default(),
            None,
            turn_attempt,
            retry_of,
            stdout,
            stderr,
        );
    }
    execute_goal(
        &opts,
        &cfg,
        &prompt,
        &model,
        &session_id,
        sandbox,
        &workspace_str,
        approve,
        goal_rounds,
        stdout,
        stderr,
    )
}

/// `--max-rounds` as a budget. Absent means `agent_evolution_goal::DEFAULT_MAX_ROUNDS`;
/// zero would be a goal that can never run a turn, so it is refused rather than
/// silently treated as "one".
pub(super) fn parse_max_rounds(raw: &str) -> std::result::Result<u32, i32> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(agent_evolution_goal::DEFAULT_MAX_ROUNDS);
    }
    match text.parse::<u32>() {
        Ok(0) => Err(usage_error_msg("--max-rounds must be at least 1")),
        Ok(rounds) => Ok(rounds),
        Err(_) => Err(usage_error_msg(&format!(
            "--max-rounds {text:?} is not a number"
        ))),
    }
}

/// `--max-steps` is deliberately allowed to be zero: the agent's loop treats a
/// finite budget as a guardrail, and an operator who says zero wants that
/// guardrail off for this turn. Absent stays `None`, so the agent keeps its
/// default rather than every ordinary chat becoming unbounded.
pub(super) fn parse_max_steps(raw: &str) -> std::result::Result<Option<usize>, i32> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<usize>() {
        Ok(steps) => Ok(Some(steps)),
        Err(_) => Err(usage_error_msg(&format!(
            "--max-steps {text:?} is not a number"
        ))),
    }
}

pub(super) fn runtime_error_str(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "agent-evolution chat: {message}");
    EXIT_FAILURE
}

pub(super) fn usage_error_str(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "agent-evolution chat: {message}");
    let _ = stderr.write_all(CHAT_USAGE.as_bytes());
    EXIT_USAGE
}

pub(super) fn chat_prompt(
    opts: &ChatOptions,
    stderr: &mut dyn Write,
) -> std::result::Result<String, i32> {
    if !opts.positionals.is_empty() {
        return Ok(opts.positionals.join(" "));
    }
    if !std::io::stdin().is_terminal() {
        let _ = stderr.write_all(CHAT_STDIN_HINT.as_bytes());
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| runtime_error_str(stderr, &format!("read stdin: {e}")))?;
    while buf.ends_with('\n') || buf.ends_with('\r') {
        buf.pop();
    }
    Ok(buf)
}
