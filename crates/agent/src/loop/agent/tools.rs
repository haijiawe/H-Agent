//! Tool admission, the hook seams around it, and the shape of what comes back.

use h_agent_core::{Error, ErrorKind, Event, EventType, Result};
use h_agent_llm::{ContentPart, Message, ToolCall};
use serde_json::{json, Map, Value};

use crate::dispatch::Dispatch;
use crate::err::cancelled_error;
use crate::hooks::{Hooks, CODE_HOOK_ASK, CODE_HOOK_DENIED, CODE_HOOK_FAILED};
use crate::payload::{CODE_CANCELLED, CODE_SKIPPED, CONCLUDE_META, FINAL_ANSWER_META};
use crate::repeat::Decision;
use crate::tool::{
    EventLog, ToolAdmission, ToolInterceptor, ToolResult, CODE_TOOL_NOT_STARTED,
    CODE_TOOL_OUTCOME_UNKNOWN,
};

use super::*;

/// Adapter between the agent's pre-tool/post-tool hooks and the executor's
/// per-call middleware. It carries only the facts a hook needs (turn/step and
/// the log handle), so it can be moved into the executor and still record
/// `hook/rewrite` rows for calls nested inside `batch` and `run_script`.
pub(super) struct HookBridge {
    hooks: Hooks,
    tool_review: Option<crate::ToolReview>,
    log: Arc<dyn EventLog>,
    dispatch: Dispatch,
    session_id: String,
    turn: u32,
    step: u32,
}

impl HookBridge {
    fn record_rewrite(&self, call_id: &str, changed: &[String]) {
        if changed.is_empty() {
            return;
        }
        let mut ev = Event::new(
            self.session_id.clone(),
            EventType::HOOK_REWRITE,
            Some(json!({
                "phase": "post-tool",
                "hook": changed.join(","),
                "changed": changed.len(),
                "callId": call_id,
            })),
        );
        ev.turn = self.turn;
        ev.step = self.step;
        if self.log.append(&ev).is_ok() && !self.dispatch.is_empty() {
            let view = crate::dispatch::EventView::new(
                &EventType::HOOK_REWRITE,
                self.turn,
                self.step,
                ev.payload.as_ref(),
            );
            self.dispatch.emit(&view);
        }
    }
}

/// Resolve a pre-tool hook's synthetic result. `hook_ask` is the only code that
/// consults the approval surface; an allowed ask returns `None` so the call
/// proceeds to the executor (whose own policy/approval still runs). Every deny
/// or failure path returns a model-visible error result.
pub(super) fn resolve_pre_tool_result(
    review: Option<&crate::ToolReview>,
    call: &ToolCall,
    result: ToolResult,
) -> Option<ToolResult> {
    if result.code != CODE_HOOK_ASK {
        return Some(result);
    }
    let reason = result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("reason"))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(result.output.as_str())
        .to_string();
    let hook = result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("hook"))
        .and_then(Value::as_str)
        .unwrap_or("plugin");
    let deny = |code: &str, message: String| ToolResult {
        output: message,
        is_error: true,
        code: code.to_string(),
        meta: Some(json!({"hook": hook, "ask": true})),
        ..ToolResult::default()
    };
    let Some(review) = review else {
        return Some(deny(
            CODE_HOOK_DENIED,
            format!(
                "approval required ({reason}), but this session has no approval surface; \
                 the call was denied"
            ),
        ));
    };
    match review(&call.id, &call.name, &call.args, &reason) {
        Ok(true) => None,
        Ok(false) => Some(deny(
            CODE_HOOK_DENIED,
            format!("the user denied approval for {}: {reason}", call.name),
        )),
        Err(err) => Some(deny(
            CODE_HOOK_FAILED,
            format!(
                "approval for {} failed: {err}; the call was denied",
                call.name
            ),
        )),
    }
}

impl ToolInterceptor for HookBridge {
    fn before(&self, call: &ToolCall) -> Option<ToolResult> {
        match self.hooks.run_pre_tool(self.turn, self.step, call) {
            Ok(None) => None,
            Ok(Some(result)) => resolve_pre_tool_result(self.tool_review.as_ref(), call, result),
            Err(err) => Some(Agent::tool_hook_failure("pre-tool", &err)),
        }
    }

    fn after(&self, call: &ToolCall, result: ToolResult) -> ToolResult {
        let control = Agent::control_meta(&result);
        let original_code = result.code.clone();
        match self.hooks.run_post_tool(self.turn, self.step, call, result) {
            Ok((mut next, changed)) => {
                Agent::restore_control_meta(&mut next, &control, &original_code);
                self.record_rewrite(&call.id, &changed);
                Agent::mark_hook_rewrites(&mut next, &changed);
                next
            }
            Err(err) => Agent::tool_hook_failure("post-tool", &err),
        }
    }
}

impl Agent {
    /// True when the runner can run the hooks inside each call, including calls
    /// nested in `batch` and `run_script`. When false, aggregation tools stay
    /// refused while hooks are installed so a veto/redactor cannot be bypassed.
    pub(super) fn nested_hooks_covered(&self) -> bool {
        !self.opt.hooks.is_empty()
            && self
                .opt
                .tools
                .as_ref()
                .is_some_and(|runner| runner.supports_tool_interceptor())
    }

    pub(super) fn tool_interceptor(&self, turn: u32, step: u32) -> Arc<dyn ToolInterceptor> {
        Arc::new(HookBridge {
            hooks: self.opt.hooks.clone(),
            tool_review: self.opt.tool_review.clone(),
            log: Arc::clone(&self.opt.log),
            dispatch: self.opt.dispatch.clone(),
            session_id: self.opt.session_id.clone(),
            turn,
            step,
        })
    }
    /// A tool hook that crashed still owes the call a `tool/result`. `pre-tool`
    /// means the runner was never reached; `post-tool` means it ran but the
    /// decorator that may have been about to redact the output did not finish.
    pub(super) fn tool_hook_failure(phase: &str, error: &Error) -> ToolResult {
        let consequence = if phase == "pre-tool" {
            "the tool did not run"
        } else {
            "the tool output was withheld"
        };
        ToolResult {
            output: format!("{phase} hook failed: {}; {consequence}", error.message()),
            is_error: true,
            code: CODE_HOOK_FAILED.to_string(),
            meta: Some(json!({"hookError": error.message()})),
            ..ToolResult::default()
        }
    }

    /// Record which hooks rewrote a tool result in the result's own `meta`, so a
    /// reader of `tool/result` can see the output was decorated even before it
    /// follows the `hook/rewrite` row that names them.
    pub(super) fn mark_hook_rewrites(result: &mut ToolResult, changed: &[String]) {
        if changed.is_empty() {
            return;
        }
        let mut map = match result.meta.take() {
            Some(Value::Object(map)) => map,
            // Tool metas are objects by convention; a scalar is kept under its own
            // key rather than silently dropped.
            Some(other) => {
                let mut map = Map::new();
                map.insert("previous".into(), other);
                map
            }
            None => Map::new(),
        };
        map.insert("hookRewrites".into(), json!(changed));
        result.meta = Some(Value::Object(map));
    }

    /// The `meta` keys that steer the loop rather than describe a tool result.
    /// A tool may set them; a decorator may not, or a plugin could append
    /// `context/compressed` or `subagent/catalog` records and end a turn without
    /// the tool that owns those facts ever having run.
    const CONTROL_META_KEYS: [&'static str; 8] = [
        CONCLUDE_META,
        FINAL_ANSWER_META,
        CONTEXT_BLOCK_META,
        SUBAGENT_CATALOG_META,
        PROGRESS_META,
        SCRIPT_CALLS_META,
        SCRIPT_AGENTS_META,
        SCRIPT_RUN_META,
    ];

    pub(super) fn control_meta(result: &ToolResult) -> Map<String, Value> {
        let mut control = Map::new();
        if let Some(Value::Object(map)) = &result.meta {
            for key in Self::CONTROL_META_KEYS {
                if let Some(value) = map.get(key) {
                    control.insert(key.to_string(), value.clone());
                }
            }
        }
        control
    }

    /// Restore the loop-control fields a post-tool decorator was not allowed to
    /// change. `code: cancelled` is equally load-bearing: flipping it would let a
    /// plugin turn a cancelled tool into a normal one, or a normal one into a
    /// cancelled turn.
    pub(super) fn restore_control_meta(
        result: &mut ToolResult,
        control: &Map<String, Value>,
        original_code: &str,
    ) {
        let mut map = match result.meta.take() {
            Some(Value::Object(map)) => map,
            Some(other) => {
                let mut map = Map::new();
                map.insert("previous".into(), other);
                map
            }
            None => Map::new(),
        };
        for key in Self::CONTROL_META_KEYS {
            map.remove(key);
        }
        for (key, value) in control {
            map.insert(key.clone(), value.clone());
        }
        result.meta = if map.is_empty() {
            None
        } else {
            Some(Value::Object(map))
        };
        if result.code == CODE_CANCELLED || original_code == CODE_CANCELLED {
            result.code = original_code.to_string();
        }
    }

    /// Handle the loop-owned `exit_plan_mode` call while a planning turn runs.
    ///
    /// Approval is a human decision supplied by the host through
    /// [`Options::plan_review`]; without a reviewer the call fails closed. On
    /// approval the mode turns off for this turn and the rest of the run, and
    /// the `plan_mode` row is written before the tool result so a cold reader
    /// sees the same switch the live loop took.
    fn exit_plan(
        &self,
        call: &ToolCall,
        flags: &mut TurnFlags,
        turn: u32,
        step: u32,
    ) -> Result<ToolResult> {
        let plan = call
            .args
            .get("plan")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if plan.is_empty() {
            return Ok(ToolResult {
                output: format!(
                    "plan review: `{EXIT_PLAN_TOOL}` needs a non-empty `plan` string describing what should change, where, and in what order."
                ),
                is_error: true,
                code: CODE_PLAN_REVIEW.to_string(),
                ..Default::default()
            });
        }
        let Some(review) = self.opt.plan_review.as_ref() else {
            return Ok(ToolResult {
                output: format!(
                    "plan review: no plan reviewer is configured, so `{EXIT_PLAN_TOOL}` cannot be approved. Plan mode stays on; finish the plan in your reply."
                ),
                is_error: true,
                code: CODE_PLAN_REVIEW.to_string(),
                ..Default::default()
            });
        };
        match review(&call.id, plan) {
            Ok(PlanDecision::Approve) => {
                flags.plan = false;
                self.set_plan_mode(false);
                self.emit(turn, step, crate::payload::plan_mode(false, Some(true)))?;
                Ok(ToolResult {
                    output: "Plan approved. Plan mode is off; the full tool set is available. Continue with implementation.".to_string(),
                    ..Default::default()
                })
            }
            Ok(PlanDecision::KeepPlanning(reason)) => Ok(ToolResult {
                output: if reason.trim().is_empty() {
                    "Plan not approved. Plan mode stays on; revise the plan and call `exit_plan_mode` again when it is ready.".to_string()
                } else {
                    format!(
                        "Plan not approved. Plan mode stays on; revise the plan and call `exit_plan_mode` again: {}",
                        reason.trim()
                    )
                },
                is_error: true,
                code: CODE_PLAN_REVIEW.to_string(),
                ..Default::default()
            }),
            Err(err) => Ok(ToolResult {
                output: format!("plan review failed: {err}. Plan mode stays on."),
                is_error: true,
                code: CODE_PLAN_REVIEW.to_string(),
                ..Default::default()
            }),
        }
    }

    /// Write one tool call's result rows to the log and build the history
    /// message the model sees next. Returns the message, any media parts, and
    /// text entries a tool asked to place in the next-step inbox.
    fn record_tool_result(
        &self,
        turn: u32,
        step: u32,
        call: &ToolCall,
        res: ToolResult,
        advisory: Option<String>,
        cancelled: &mut bool,
    ) -> Result<(Message, Vec<ContentPart>, Vec<String>)> {
        // One question, two answers. The tool says whether its output can
        // carry an outsider's instruction, and the executor stamps that onto
        // the result, so the tool next to the code that reads is the source.
        // The name list stays as the fallback for a tool that cannot say —
        // an implementation that predates the method, or a name this crate
        // only ever sees as a string.
        let untrusted = res
            .meta
            .as_ref()
            .and_then(|meta| meta.get("untrusted"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || crate::untrusted::is_untrusted(&call.name);
        let mut m = Map::new();
        m.insert("callId".into(), json!(call.id));
        m.insert("tool".into(), json!(call.name));
        m.insert("ok".into(), json!(!res.is_error));
        m.insert("output".into(), json!(res.output));
        if res.is_error && !res.code.is_empty() {
            m.insert("code".into(), json!(res.code));
        }
        if res.truncated {
            m.insert("truncated".into(), json!(true));
        }
        if let Some(meta) = &res.meta {
            if meta.as_object().map(|o| !o.is_empty()).unwrap_or(true) {
                m.insert("meta".into(), meta.clone());
            }
        }
        // Mark the log row so a cold replay can rebuild the same trust
        // boundary. Without this the live copy was wrapped and the history
        // rebuilt after a restart was not, which made the boundary depend on
        // whether the process had restarted.
        if untrusted {
            let meta = m.entry("meta").or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(meta) = meta {
                meta.insert("untrusted".into(), Value::Bool(true));
            }
        }
        // A script's inner calls get their own pairs, and they are written
        // before the result that carries them: the calls happened first, and
        // a reader that follows `parent` reaches the script's own row last.
        // The tool ran them; only the loop may write them down.
        if let Some(meta) = &res.meta {
            for (called, done) in script_rows(meta.get(SCRIPT_CALLS_META)) {
                self.emit(turn, step, (EventType::TOOL_CALL, called))?;
                self.emit(turn, step, (EventType::TOOL_RESULT, done))?;
            }
            // The agents a script started are written before the script's own
            // result, for the same reason: they happened first, and a reader
            // following `parent` reaches the call that started them last.
            for row in agent_rows(meta.get(SCRIPT_AGENTS_META), &call.id) {
                self.emit(turn, step, (EventType::WORKFLOW_AGENT, row))?;
            }
            if let Some(row) = run_row(meta.get(SCRIPT_RUN_META), &call.id) {
                self.emit(turn, step, (EventType::WORKFLOW_RUN, row))?;
            }
        }
        self.emit(turn, step, (EventType::TOOL_RESULT, Value::Object(m)))?;
        // A tool may ask the loop to write a record it is not allowed to
        // write itself. `compress` is the only such tool today: it knows the
        // range and the summary, and the loop knows how to append.
        if let Some(meta) = &res.meta {
            if let Some(block) = meta
                .get(CONTEXT_BLOCK_META)
                .filter(|value| value.is_object())
            {
                self.emit(turn, step, (EventType::CONTEXT_COMPRESSED, block.clone()))?;
            }
            if let Some(row) = meta
                .get(SUBAGENT_CATALOG_META)
                .filter(|value| value.is_object())
            {
                self.emit(turn, step, (EventType::SUBAGENT_CATALOG, row.clone()))?;
            }
            if let Some(row) = meta.get(PROGRESS_META) {
                for row in progress_rows(row) {
                    self.emit(turn, step, (EventType::PROGRESS_UPDATE, row))?;
                }
            }
        }
        if res.code == CODE_CANCELLED {
            // The tool itself reported cancellation. Keep walking the batch:
            // the remaining results are already in hand, and returning here
            // used to leave them out of the log. `cancelled` is raised so the
            // turn still ends as cancelled once every record is written.
            *cancelled = true;
        }
        // Providers reject an empty tool message, so substitute a marker.
        let output = if res.output.is_empty() {
            if res.is_error && !res.code.is_empty() {
                format!("the tool failed with code {}", res.code)
            } else {
                "(no output)".to_string()
            }
        } else {
            res.output
        };
        // The log keeps what the tool produced; the model copy also carries
        // the advisory when this is the 3rd/5th/8th identical call. It was
        // decided before the call ran, because the guard counts requests, not
        // results. The next turn rebuilds history from the log and re-derives
        // the same text.
        let output = match advisory {
            Some(note) => format!("{output}\n\n{note}"),
            None => output,
        };
        let output = if untrusted {
            crate::untrusted::wrap(&call.name, output)
        } else {
            output
        };
        let message = Message::tool_result(&call.id, output);
        let parts = res.parts;
        let mut additional = Vec::new();
        if let Some(meta) = &res.meta {
            if let Some(rows) = meta.get("additionalContexts").and_then(Value::as_array) {
                for row in rows {
                    if let Some(text) = row
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| row.get("text").and_then(Value::as_str).map(str::to_string))
                    {
                        if !text.trim().is_empty() {
                            additional.push(text);
                        }
                    }
                }
            }
        }
        Ok((message, parts, additional))
    }

    pub(super) fn run_tools(
        &self,
        turn: u32,
        step: u32,
        calls: &[ToolCall],
        tools: &ToolAdmission,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
    ) -> Result<ToolStop> {
        // Calls the runner declares independent run together; every other call
        // is a barrier that runs alone. The split is by *consecutive* runs, so a
        // serial call between two reads keeps them from overlapping something
        // they might observe.
        //
        // Every slot starts empty and is filled by whoever ran that call, so a
        // step that stops early (a tool concluded the turn, or the user
        // cancelled) still has a place to record "this one never ran". A call
        // without a `tool/result` is an orphan in the log, and the pairing is a
        // contract readers rely on.
        let hooks_in_executor = tools.hooks_in_executor();
        let mut outcomes: Vec<Option<Result<ToolResult>>> =
            (0..calls.len()).map(|_| None).collect();
        let mut checkpoint_failure: Option<Error> = None;
        // Which call ended the turn, if any. Kept as an index so the leftover
        // records can name the call that did it instead of a bare "skipped".
        let mut concluded_by: Option<usize> = None;
        let mut final_answer: Option<String> = None;
        let mut cancelled = false;
        let mut next = 0;
        // The repeat guard is decided once per call, in call order, before
        // anything runs. Counting requests rather than executions is what lets a
        // replay of the log reach the same counts: a plan refusal and a hook veto
        // also leave a `tool/result`, so `annotate` counts them too.
        let mut advisories: Vec<Option<String>> = vec![None; calls.len()];
        let mut refused: Vec<Option<usize>> = vec![None; calls.len()];
        for (index, call) in calls.iter().enumerate() {
            match flags.repeats.observe(&call.name, &call.args) {
                Decision::Refuse(count) => refused[index] = Some(count),
                Decision::Advisory(note) => advisories[index] = Some(note),
                Decision::Silent => {}
            }
        }
        while next < calls.len() {
            if self.opt.cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            // A refused call still gets a result: a call without one is an
            // orphan, and the pairing is what readers rely on. It is not a
            // barrier either, so the reads around it can still overlap.
            if flags.plan && calls[next].name == EXIT_PLAN_TOOL {
                outcomes[next] = Some(Ok(self.exit_plan(&calls[next], flags, turn, step)?));
                next += 1;
                continue;
            }
            if flags.plan && !crate::plan_allows(&calls[next].name) {
                outcomes[next] = Some(Ok(plan_refusal(&calls[next].name)));
                next += 1;
                continue;
            }
            // The executor expands batch calls before the agent can see them, so a
            // batch would carry calls past the tool hooks. Refuse the wrapper rather
            // than let a plugin's veto/redactor be bypassed; a stale request can
            // still name it even when it is no longer advertised.
            if !self.opt.hooks.is_empty() && !hooks_in_executor {
                if calls[next].name == BATCH_TOOL {
                    outcomes[next] = Some(Ok(batch_refusal()));
                    next += 1;
                    continue;
                }
                if calls[next].name == SCRIPT_TOOL {
                    outcomes[next] = Some(Ok(script_refusal()));
                    next += 1;
                    continue;
                }
            }
            // The repeat guard's refusal comes after the two mode/policy
            // refusals: those say *why this turn* cannot run the call, which is
            // more useful than "you asked too often". The count was already
            // taken either way, so the log and a replay agree.
            if let Some(count) = refused[next] {
                outcomes[next] = Some(Ok(repeat_refusal(&calls[next].name, count)));
                next += 1;
                continue;
            }
            let mut end = tools.batch_end(calls, next);
            // A repeat refusal is decided per call, not a barrier for the reads
            // around it. Cut the group before the first refused call so the
            // normal branch below handles it; otherwise advancing past the
            // group would leave that call without a `tool/result` and turn the
            // whole step into an orphan error.
            if let Some(refused_at) = (next + 1..end).find(|index| refused[*index].is_some()) {
                end = refused_at;
            }
            // Vetoes are decided before any call in the group starts, so a hook
            // cannot observe a half-run batch. A vetoed call keeps its slot and
            // gets a result; it simply never reaches the runner.
            let mut allowed: Vec<usize> = Vec::with_capacity(end - next);
            for index in next..end {
                // A call the guard refused never reaches a hook: a veto on a call
                // that will not run is a decision about nothing.
                if refused[index].is_some() {
                    continue;
                }
                if self.opt.hooks.is_empty() || hooks_in_executor {
                    allowed.push(index);
                    continue;
                }
                match self.opt.hooks.run_pre_tool(turn, step, &calls[index]) {
                    Ok(None) => allowed.push(index),
                    Ok(Some(result)) => {
                        match resolve_pre_tool_result(
                            self.opt.tool_review.as_ref(),
                            &calls[index],
                            result,
                        ) {
                            Some(result) => outcomes[index] = Some(Ok(result)),
                            None => allowed.push(index),
                        }
                    }
                    Err(err) => {
                        outcomes[index] = Some(Ok(Self::tool_hook_failure("pre-tool", &err)));
                    }
                }
            }
            let group_calls: Vec<ToolCall> =
                allowed.iter().map(|index| calls[*index].clone()).collect();
            // Tool boundary: every call row in this group is on the device
            // before any tool body runs. A failed barrier means zero tools
            // start; the remaining calls still get recorded results so the
            // tail preserves call/result pairing, then the turn errors.
            if !group_calls.is_empty() {
                if let Err(err) = self.durability_checkpoint("tool-call") {
                    for slot in outcomes.iter_mut().skip(next) {
                        *slot = Some(Ok(ToolResult {
                            output: format!(
                                "not started: durable checkpoint failed before tool execution: {}",
                                err.message()
                            ),
                            is_error: true,
                            code: CODE_TOOL_NOT_STARTED.to_string(),
                            ..ToolResult::default()
                        }));
                    }
                    checkpoint_failure = Some(err);
                    break;
                }
            }
            let group = if group_calls.is_empty() {
                Vec::new()
            } else {
                tools.execute_batch(&group_calls, self.opt.max_parallel)
            };
            for (offset, result) in group.into_iter().enumerate() {
                let index = allowed[offset];
                let outcome = match result {
                    Ok(result) => {
                        if self.opt.hooks.is_empty() || hooks_in_executor {
                            Ok(result)
                        } else {
                            let control = Self::control_meta(&result);
                            let original_code = result.code.clone();
                            match self
                                .opt
                                .hooks
                                .run_post_tool(turn, step, &calls[index], result)
                            {
                                Ok((mut next_result, changed)) => {
                                    Self::restore_control_meta(
                                        &mut next_result,
                                        &control,
                                        &original_code,
                                    );
                                    self.record_tool_hook_rewrite(
                                        turn,
                                        step,
                                        &calls[index].id,
                                        &changed,
                                    );
                                    Self::mark_hook_rewrites(&mut next_result, &changed);
                                    Ok(next_result)
                                }
                                // A decorator that crashed may have been the one that
                                // would have redacted the output, so fail closed: the
                                // result is withheld and the code says why. The tool
                                // itself did run, and its side effect is not undone.
                                Err(err) => Ok(Self::tool_hook_failure("post-tool", &err)),
                            }
                        }
                    }
                    Err(err) => Err(err),
                };
                outcomes[index] = Some(outcome);
            }
            // A concluding call stops the *rest of the batch*. The group it was
            // in has already run — concurrency means we cannot take that back —
            // but nothing after it is dispatched.
            let stop_at = (next..end).find(|index| match &outcomes[*index] {
                Some(Ok(result)) => concluded(result),
                _ => false,
            });
            if let Some(index) = stop_at {
                concluded_by = Some(index);
                final_answer = match &outcomes[index] {
                    Some(Ok(result)) => result
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(FINAL_ANSWER_META))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    _ => None,
                };
                break;
            }
            next = end;
        }

        if cancelled || concluded_by.is_some() {
            let (code, why) = match concluded_by {
                Some(index) => (
                    CODE_SKIPPED,
                    format!(
                        "skipped: an earlier tool in this step concluded the turn (call id {})",
                        calls[index].id
                    ),
                ),
                None => (
                    CODE_CANCELLED,
                    "skipped: the turn was cancelled before this call ran".to_string(),
                ),
            };
            for slot in outcomes.iter_mut() {
                if slot.is_none() {
                    // `is_error` is true because the call did not produce what it
                    // promises; the code keeps "never ran" distinct from "failed".
                    *slot = Some(Ok(ToolResult {
                        output: why.clone(),
                        is_error: true,
                        code: code.to_string(),
                        truncated: false,
                        meta: None,
                        parts: Vec::new(),
                    }));
                }
            }
        }

        let mut msgs = Vec::with_capacity(calls.len());
        let mut parts: Vec<ContentPart> = Vec::new();
        let mut additional: Vec<String> = Vec::new();
        let mut first_failure: Option<Error> = checkpoint_failure;
        for (index, (call, slot)) in calls.iter().zip(outcomes).enumerate() {
            let res = match slot {
                Some(Ok(result)) => result,
                Some(Err(err)) => {
                    // The call was dispatched, but the runner failed before
                    // returning a result. Write a paired result so later
                    // history is not left with an orphan; the turn still ends
                    // with the original error below.
                    if first_failure.is_none() {
                        first_failure = Some(err);
                    }
                    ToolResult {
                        output: format!(
                            "tool call outcome is unknown: {}. Verify any side effects before retrying.",
                            first_failure
                                .as_ref()
                                .map(|e| e.message())
                                .unwrap_or("runner error")
                        ),
                        is_error: true,
                        code: CODE_TOOL_OUTCOME_UNKNOWN.to_string(),
                        ..ToolResult::default()
                    }
                }
                None => {
                    let err = Error::new(
                        ErrorKind::Refused,
                        format!("tool call {} was not dispatched", call.id),
                    );
                    if first_failure.is_none() {
                        first_failure = Some(err);
                    }
                    ToolResult {
                        output: "tool call was not started; retry it if it is still needed."
                            .to_string(),
                        is_error: true,
                        code: CODE_TOOL_NOT_STARTED.to_string(),
                        ..ToolResult::default()
                    }
                }
            };
            let (message, call_parts, call_additional) = self.record_tool_result(
                turn,
                step,
                call,
                res,
                advisories[index].take(),
                &mut cancelled,
            )?;
            msgs.push(message);
            parts.extend(call_parts);
            additional.extend(call_additional);
        }
        history.extend(msgs);
        // Tool-supplied extra context joins the next-step queue before any
        // batch failure is returned, so a partial batch does not lose it.
        if !additional.is_empty() {
            let mut pending = self.pending()?;
            for text in additional {
                let msg = crate::inbox::Msg::new(text)?;
                let ev = crate::inbox::enqueue(
                    &self.opt.session_id,
                    crate::inbox::Target::NextStep,
                    &pending,
                    &msg,
                );
                self.opt.log.append(&ev)?;
                self.emit_inbox_inserted(&msg);
                pending.next_step.push(msg);
            }
        }
        if let Some(err) = first_failure {
            return Err(err);
        }
        // A tool result can only be text in the chat-completions protocol, so
        // the bytes a tool hands back ride in on the next user turn. The log
        // recorded the path and the size; the bytes were never written there,
        // which is why the next turn can re-read them from disk.
        if !parts.is_empty() {
            history.push(
                Message::user(format!(
                    "[{} media part(s) returned by the tool call(s) above]",
                    parts.len()
                ))
                .with_parts(parts),
            );
        }
        if cancelled {
            // The records are on disk first; the outcome is still a cancelled
            // turn, which is what callers and the turn footer expect.
            return Err(cancelled_error());
        }
        Ok(ToolStop {
            concluded: concluded_by.is_some(),
            final_answer,
        })
    }
}
