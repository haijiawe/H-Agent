//! The goal loop: keep opening turns until the goal ends.

use super::*;

/// Run turns until the goal ends.
///
/// Each round is a complete turn: the store is opened and closed inside
/// `execute_turn`, so there is exactly one writer at a time and a crash between
/// rounds leaves a log that folds correctly (the goal is in it).
#[allow(clippy::too_many_arguments)]
pub(super) fn execute_goal(
    opts: &ChatOptions,
    cfg: &Config,
    prompt: &str,
    model: &str,
    session_id: &str,
    sandbox: SandboxMode,
    workspace: &str,
    approve: ApproveMode,
    max_rounds: u32,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    let log = session_log_path(cfg, session_id);
    let existing = goalcmd::open_goal(&log)
        .map_err(|e| runtime_error_str(stderr, &format!("read goal: {}", one_line(e.message()))))?;
    let mut goal = match existing {
        Some(goal) if goal.is_open() => {
            if goal.text != opts.goal.trim() {
                let _ = writeln!(
                    stderr,
                    "haijiawe chat: session {session_id} already pursues {:?}; end it with `haijiawe goal end` before starting another",
                    goal.text
                );
                return Ok(EXIT_FAILURE);
            }
            let _ = writeln!(
                stderr,
                "haijiawe chat: continuing goal {} round {}/{max_rounds}",
                goal.id,
                goal.rounds + 1
            );
            goal
        }
        Some(goal) => {
            let _ = writeln!(
                stderr,
                "haijiawe chat: session {session_id} already finished its goal ({}); start a new session or `haijiawe goal start`",
                goal.status.as_str()
            );
            return Ok(EXIT_FAILURE);
        }
        None => {
            let started = goalcmd::start_goal(&log, session_id, opts.goal.trim(), max_rounds)
                .map_err(|e| {
                    runtime_error_str(stderr, &format!("record goal: {}", one_line(e.message())))
                })?;
            let _ = writeln!(
                stderr,
                "haijiawe chat: goal {} recorded in session {session_id}",
                started.id
            );
            started
        }
    };

    let mut round_prompt = prompt.to_string();
    // A pause is a request to stop, not a crash: the handler only flips a flag,
    // and the loop below turns it into a `goal/ended{reason:"cancelled"}` before
    // the next round starts. `ctrlc` may already be installed by another caller
    // (or a second goal in one process); if so we keep the first handler, which
    // is the one this run's token is not, so a failed install is not fatal.
    let pause = haijiawe_agent::Cancel::default();
    {
        let pause = pause.clone();
        let _ = ctrlc::set_handler(move || pause.cancel_with(haijiawe_agent::Cause::User));
    }
    loop {
        // Before a round begins, honour a pause that arrived during the last one.
        // The round in flight has already stopped (execute_turn returned
        // cancelled); starting another would be exactly the "keeps running after
        // being told to stop" the operator is trying to avoid.
        if pause.is_cancelled() {
            goalcmd::cancel_open_goal(&log, session_id, Some("paused by operator")).map_err(
                |e| runtime_error_str(stderr, &format!("record goal: {}", one_line(e.message()))),
            )?;
            let _ = writeln!(
                stderr,
                "haijiawe chat: goal {} paused; ended as cancelled",
                goal.id
            );
            return Ok(EXIT_INTERRUPTED);
        }
        let before_offset = if log.exists() {
            Store::open(&log, haijiawe_session::store::configured())
                .and_then(|store| store.tail_offset())
                .unwrap_or(0)
        } else {
            0
        };
        let reservation = haijiawe_goal::Reservation {
            goal_id: goal.id.clone(),
            revision: goal.revision,
            round: goal.rounds,
        };
        let code = execute_turn(
            opts,
            cfg,
            &round_prompt,
            model,
            session_id,
            sandbox,
            workspace,
            approve,
            true,
            pause.clone(),
            Some(reservation),
            0,
            0,
            stdout,
            stderr,
        )?;
        // A cancelled or failed turn is not a decision about the goal: the
        // operator or the provider stopped, and guessing a verdict would write a
        // conclusion nobody reached. A cancel in particular still ends the goal,
        // so a resumed session does not think it is mid-round.
        if code != EXIT_OK {
            if code == EXIT_INTERRUPTED {
                goalcmd::cancel_open_goal(&log, session_id, Some("paused by operator")).map_err(
                    |e| {
                        runtime_error_str(
                            stderr,
                            &format!("record goal: {}", one_line(e.message())),
                        )
                    },
                )?;
                let _ = writeln!(
                    stderr,
                    "haijiawe chat: goal {} paused; ended as cancelled",
                    goal.id
                );
            }
            return Ok(code);
        }

        let mut this_round = Vec::new();
        let mut folded = haijiawe_goal::GoalFold::from_goal(goal.clone());
        if log.exists() {
            let store = Store::open(&log, haijiawe_session::store::configured()).map_err(|e| {
                runtime_error_str(stderr, &format!("read goal: {}", one_line(e.message())))
            })?;
            // A repaired or truncated log is not the prefix the cursor came
            // from; read it whole once rather than silently skipping events.
            let start = if store.tail_offset().map_err(|e| {
                runtime_error_str(stderr, &format!("read goal: {}", one_line(e.message())))
            })? < before_offset
            {
                0
            } else {
                before_offset
            };
            if start == 0 {
                this_round.clear();
                folded = haijiawe_goal::GoalFold::new();
            }
            store
                .read_after(start, |event| {
                    this_round.push(event.clone());
                    folded.push(event);
                    Ok(())
                })
                .map_err(|e| {
                    runtime_error_str(stderr, &format!("read goal: {}", one_line(e.message())))
                })?;
        }
        let verdict = goalcmd::round_verdict(&this_round);

        goal = folded.finish().unwrap_or(goal);

        if let Some((reason, note)) = verdict {
            goalcmd::end_goal(&log, session_id, &goal, reason, note.as_deref()).map_err(|e| {
                runtime_error_str(stderr, &format!("record goal: {}", one_line(e.message())))
            })?;
            let _ = writeln!(
                stderr,
                "haijiawe chat: goal {} ended as {} after {} round(s)",
                goal.id,
                reason.as_str(),
                goal.rounds + 1
            );
            return Ok(EXIT_OK);
        }

        match goal.next_action() {
            haijiawe_goal::Action::Continue { round } => {
                // Open the round only if no other entry advanced this goal since
                // we folded it. Two `haijiawe chat --goal` processes on one session
                // both reach here with the same revision; the loser must not run
                // a second turn for work the winner is already doing.
                match goalcmd::append_continued_at(&log, session_id, &goal, round) {
                    Ok(haijiawe_goal::CasOutcome::Written(revision)) => {
                        goal.revision = revision;
                        goal.rounds = round;
                        let _ = writeln!(
                            stderr,
                            "haijiawe chat: goal {} round {}/{max_rounds}",
                            goal.id,
                            round + 1
                        );
                        round_prompt = haijiawe_goal::continuation_prompt(&goal);
                    }
                    Ok(haijiawe_goal::CasOutcome::Stale { expected, found }) => {
                        // Another entry already opened this round. We stop here
                        // rather than double-run; it owns the goal now.
                        let _ = writeln!(
                            stderr,
                            "haijiawe chat: goal {} was advanced by another entry (expected revision {expected}, found {found}); not opening round {}",
                            goal.id,
                            round + 1
                        );
                        return Ok(EXIT_OK);
                    }
                    Err(e) => {
                        return Err(runtime_error_str(
                            stderr,
                            &format!("record goal: {}", one_line(e.message())),
                        ));
                    }
                }
            }
            haijiawe_goal::Action::Stop { reason } => {
                goalcmd::end_goal(&log, session_id, &goal, reason, None).map_err(|e| {
                    runtime_error_str(stderr, &format!("record goal: {}", one_line(e.message())))
                })?;
                let _ = writeln!(
                    stderr,
                    "haijiawe chat: goal {} ended as {} after {} round(s)",
                    goal.id,
                    reason.as_str(),
                    goal.rounds + 1
                );
                return Ok(EXIT_OK);
            }
        }
    }
}
