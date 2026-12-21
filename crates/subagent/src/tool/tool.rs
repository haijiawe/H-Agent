//! The `subagent` tool and its depth-limited sibling.
//!
//! Both tools are always advertised: at the depth limit the model still sees
//! `subagent`, but its call always returns `depth_exceeded` with the reason in
//! `Meta`. Unregistering it would leave the model guessing why it vanished.

use std::sync::Arc;

use h_agent_agent::Cancel;
use h_agent_core::Error;
use h_agent_llm::ToolSpec;
use h_agent_tool::{Call, Result as ToolResult, Tool, CODE_CANCELLED, ERR_BAD_ARGS};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::child::ChildRun;
use crate::options::Canceller;
use crate::runner::Runner;

/// Wire name of the delegation tool.
pub const TOOL_NAME: &str = "subagent";
/// Code returned when the child failed inside its loop. A failure that stops
/// the delegation *before* the child runs carries a more specific code from
/// [`crate::error_code`] instead; this one remains the catch-all for a child
/// that started and then failed.
pub const CODE_FAILED: &str = "subagent_failed";
/// Code returned by the depth-limited tool on every call.
pub const CODE_DEPTH_EXCEEDED: &str = "depth_exceeded";
/// Code returned when a schema was required but the child finished without
/// calling `structured_output`. This is a failure, never a success.
pub const CODE_BAD_OUTPUT: &str = "bad_output";

const DESCRIPTION: &str = "Delegate a self-contained, small task to a child agent. By default the child starts with a fresh context and does not see this conversation; set inherit:\"fork\" only when the child must continue from this conversation's completed turns (a one-time snapshot, not a live link). Attach a `brief` handoff sheet (what you already did and found, files to start from, constraints, dead ends, what done looks like) so the child does not re-read or re-try your work; set `receipt:true` to get the handoff receipt back as structured JSON (answer, evidence, tried, open, next). Use only for independent research you can specify from scratch or work that genuinely needs the existing context; do NOT delegate tasks you can do directly, or tasks requiring approval (children fail closed and cannot ask).";

/// The tool's JSON Schema. A fresh tree on every call so a caller cannot
/// mutate a cached schema and poison later requests.
pub fn tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {
                "type": "string",
                "description": "Fully specified task; the child has no other context."
            },
            "system": {
                "type": "string",
                "description": "Optional system prompt for this child only."
            },
            "model": {
                "type": "string",
                "description": "Optional model override for this child only."
            },
            "schema": {
                "type": "object",
                "description": "Optional JSON schema (subset: type/required/properties/items). When present the child must finish by calling structured_output with arguments that satisfy it; the result comes back structured."
            },
            "receipt": {
                "type": "boolean",
                "description": "Shortcut for the built-in handoff receipt schema: the child must finish by submitting {answer, evidence:[{file,line,note}], tried, open, next}, and the result comes back as that JSON. Use it whenever you need to know what the child concluded and on what evidence, so you can decide the next step. Cannot be combined with `schema`."
            },
            "brief": crate::brief::schema(),
            "continuable": {
                "type": "boolean",
                "description": "Create the child continuable: it stays resumable by its session id after it settles, so you can send it more work later with resume (foreground or background). Defaults to false (one-shot). Set true for long or multi-step work that may be interrupted, so the same session can continue instead of starting over. The result of a continuable child ends with a bracketed line carrying its session id and the resume spelling to use."
            },
            "label": {
                "type": "string",
                "description": "Optional short label recorded on a continuable child's descriptor."
            },
            "resume": {
                "type": "string",
                "description": "Resume this continuable child (its session id) with `prompt` instead of starting a new one. The child must have been created with continuable:true and not have ended; its schema is fixed from creation, so `schema` may not be set here. Combine with background:true to run this turn asynchronously and get its answer as a later message."
            },
            "background": {
                "type": "boolean",
                "description": "Start the child and return immediately with its session id instead of waiting for its answer. The answer arrives later as a message containing the same session id, so you can keep working, steer it with send_message, or resume it later. With resume set, continues that session asynchronously. A `schema` or `receipt` applies to the background child too: its later settlement message carries the structured result (or says the receipt was missing)."
            },
            "tools": {
                "type": "array",
                "items": {"type": "string"},
                "description": "Optional allow-list of tool names for this child. Omit to inherit the parent surface; an empty array means the child may call no tools. A single [\"read-only\"] grants the read-only set (fs_read, fs_glob, fs_grep, repo_map, read_pdf, read_image, office_read, data_inspect, data_query) and [\"none\"] grants no tools. A tool outside the list is not advertised and cannot be called."
            },
            "persona": {
                "type": "string",
                "description": "Optional persona name recorded on the child descriptor. Use the slug when delegating to a roster expert; the `tools` field, not this string, is what restricts the child."
            },
            "isolate": {
                "type": "boolean",
                "description": "Run the child in a fresh git worktree and branch, for a child that may write. The parent tree must be clean; otherwise the call fails before the child starts. Use this whenever two children could write the same files."
            },
            "inherit": {
                "type": "string",
                "enum": ["fresh", "fork"],
                "description": "What the child starts with. fresh (default): a new context that sees only `prompt`. fork: copy this conversation's completed turns up to the last turn/end into the child as a one-time initial snapshot; later parent turns do not enter the child, and the child keeps its own tools and limits."
            }
        },
        "required": ["prompt"],
        "additionalProperties": false
    })
}

/// The advertised tool spec.
pub fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_string(),
        description: DESCRIPTION.to_string(),
        schema: tool_schema(),
    }
}

/// Strict argument shape. `deny_unknown_fields` is the Rust equivalent of Go's
/// `DisallowUnknownFields`: a typo like `modle` is rejected before any log is
/// written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegateArgs {
    pub prompt: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub model: String,
    /// Optional per-call result schema; overrides `Options::structured_schema`.
    #[serde(default)]
    pub schema: Option<Value>,
    /// Require the built-in handoff receipt (`crate::receipt::schema()`).
    /// Mutually exclusive with `schema`.
    #[serde(default)]
    pub receipt: bool,
    /// Optional handoff sheet rendered under `prompt` as the child's first
    /// user message. See [`crate::brief`].
    #[serde(default)]
    pub brief: Option<Value>,
    /// When true the child is created continuable: its log is left open (no
    /// `session/end`) so a later `Runner::resume` can append another turn.
    #[serde(default)]
    pub continuable: bool,
    /// Optional label stored on a continuable child's descriptor.
    #[serde(default)]
    pub label: String,
    /// When set, resume this existing continuable child (its session id) with
    /// `prompt` instead of creating a new child.
    #[serde(default)]
    pub resume: String,
    /// When true, start the child and return at once. Its answer arrives later
    /// as a `next-turn` message on this session's log, so the caller does not
    /// have to wait for it (and does not lose it if it stops paying attention).
    #[serde(default)]
    pub background: bool,
    /// Optional allow-list for this child. `Some([])` means no tools.
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    /// Persona name recorded on the child descriptor (informational).
    #[serde(default)]
    pub persona: String,
    /// Run in a fresh worktree; fails on a dirty parent tree.
    #[serde(default)]
    pub isolate: bool,
    /// Starting context: `fresh` (default) or `fork` from the parent log.
    #[serde(default)]
    pub inherit: Option<String>,
}

impl DelegateArgs {
    /// Decode from a tool call, mapping any parse failure to `bad_args`.
    pub fn decode(call: &Call) -> std::result::Result<Self, ToolResult> {
        let value = if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        };
        serde_json::from_value(value.clone()).map_err(|e| {
            ToolResult::error(ERR_BAD_ARGS, format!("subagent: invalid arguments: {e}"))
        })
    }
}

/// A runner's normal delegation tool.
pub(crate) struct DelegateTool {
    pub(crate) runner: Arc<Runner>,
}

impl Tool for DelegateTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        spec()
    }

    fn call(&self, call: Call) -> ToolResult {
        let args = match DelegateArgs::decode(&call) {
            Ok(a) => a,
            Err(e) => return e,
        };
        if args.prompt.trim().is_empty() {
            return ToolResult::error(ERR_BAD_ARGS, "subagent: prompt must not be empty");
        }
        if args.receipt && args.schema.is_some() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "subagent: receipt and schema are mutually exclusive; receipt is the built-in handoff receipt schema",
            );
        }
        // A brief is rendered under the prompt (both for a fresh child and for a
        // resume turn, where it is this turn's handoff); the prompt stays the
        // task itself and is required even when a brief is given.
        let brief = match &args.brief {
            Some(value) => match crate::brief::Brief::parse(value) {
                Ok(brief) => brief,
                Err(error) => {
                    return ToolResult::error(ERR_BAD_ARGS, format!("subagent: {error}"));
                }
            },
            None => crate::brief::Brief::default(),
        };
        let prompt = brief.render(&args.prompt);

        // A resume continues an existing continuable child's log. It shares the
        // cancellation and pool paths with a fresh delegation, but it cannot
        // change the schema (that was fixed when the child was created) and it
        // writes no new catalog row (the child already has one).
        if !args.resume.trim().is_empty() {
            if args.schema.is_some() || args.receipt {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "subagent: resume cannot set schema or receipt; the schema is fixed when the child is created",
                );
            }
            if args.tools.is_some() || !args.persona.trim().is_empty() {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "subagent: resume cannot change tools or persona; both are fixed when the child is created",
                );
            }
            if args.inherit.is_some() {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "subagent: resume cannot set inherit; the child's starting history is fixed when it is created",
                );
            }
            if args.background {
                let id = args.resume.trim().to_string();
                return match self.runner.spawn_resume(
                    &id,
                    &prompt,
                    &args.system,
                    &args.model,
                ) {
                    Ok(()) => ToolResult::ok(
                        "subagent: resumed in the background; this turn's answer will arrive as a message in a later turn.",
                    )
                    .with_meta("background", json!(true))
                    .with_meta("sessionId", json!(id)),
                    Err(e) => result(ChildRun::default(), Some(e), false),
                };
            }
            let canceller = &self.runner.options().canceller;
            if canceller.is_cancelled() {
                return cancelled_result("");
            }
            let cancel = Cancel::default();
            canceller.register(call.id.clone(), cancel.clone());
            let unregister = UnregisterGuard {
                canceller,
                call_id: call.id.clone(),
            };
            if !self.runner.acquire(&cancel) {
                return cancelled_result("");
            }
            let release = ReleaseGuard {
                sem: self.runner.semaphore(),
            };
            let run = self
                .runner
                .resume(args.resume.trim(), &prompt, &args.system, &args.model);
            drop(release);
            drop(unregister);
            return match run {
                Ok(out) => {
                    // The schema was fixed when the child was created; a resumed
                    // turn that never submits `structured_output` owes one just
                    // like the first turn did.
                    let expects = out.structured_required;
                    result(out, None, expects)
                }
                Err(e) => {
                    if h_agent_agent::is_cancelled(&e) {
                        cancelled_result("")
                    } else {
                        result(ChildRun::default(), Some(e), false)
                    }
                }
            };
        }

        // A per-call schema (or the receipt shortcut) overrides whatever the
        // runner was built with. The effective schema drives both the child's
        // terminal tool and how this result is shaped (a missing submission
        // becomes `bad_output`).
        let schema = if args.receipt {
            Some(crate::receipt::schema())
        } else {
            args.schema
                .clone()
                .or_else(|| self.runner.options().structured_schema.clone())
        };

        let canceller = &self.runner.options().canceller;
        if canceller.is_cancelled() {
            return cancelled_result("");
        }

        let inherit = match args.inherit.as_deref() {
            None => crate::descriptor::Inherit::Fresh,
            Some(text) => match crate::descriptor::Inherit::parse(text.trim()) {
                Some(value) => value,
                None => {
                    return ToolResult::error(
                        ERR_BAD_ARGS,
                        format!("subagent: inherit must be \"fresh\" or \"fork\", got {text:?}"),
                    )
                }
            },
        };

        let ctx = crate::runner::CallContext {
            cancel: Cancel::default(),
            parent_session_id: String::new(),
            workspace: if call.workspace.is_empty() {
                self.runner.options().workspace.clone()
            } else {
                call.workspace.clone()
            },
            tool_filter: args
                .tools
                .clone()
                .map(|allow| crate::tools::filter(crate::tools::resolve_tool_names(&allow))),
            persona: if args.persona.trim().is_empty() {
                None
            } else {
                Some(args.persona.trim().to_string())
            },
            isolate: args.isolate,
            inherit,
            steering: None,
        };

        // A background delegation returns before the child has said anything.
        // Its result arrives later as a `next-turn` message on the parent log,
        // which is the only place it can arrive: this call is long gone by then.
        // A schema (or receipt) travels with the child all the same: the
        // settlement notice quotes the structured result, or says it was due
        // and not submitted.
        if args.background {
            let label = if args.label.trim().is_empty() {
                None
            } else {
                Some(args.label.clone())
            };
            let mode = if args.continuable {
                crate::descriptor::Mode::Continuable
            } else {
                crate::descriptor::Mode::OneShot
            };
            return match self.runner.spawn_prepared(
                ctx,
                &prompt,
                &args.system,
                &args.model,
                schema.clone(),
                mode,
                label,
            ) {
                Ok(started) => {
                    let mut text = if started.id.is_empty() {
                        "subagent: started in the background; its answer will arrive as a message in a later turn.".to_string()
                    } else if mode == crate::descriptor::Mode::Continuable {
                        format!(
                            "subagent: started in the background as session {} (continuable). Its answer will arrive as a message in a later turn; steer or resume this same session with its id.",
                            started.id
                        )
                    } else {
                        format!(
                            "subagent: started in the background as session {} (one-shot). Its answer will arrive as a message in a later turn.",
                            started.id
                        )
                    };
                    if schema.is_some() {
                        text.push_str(" A structured result is required; the settlement message carries it, or says it was missing.");
                    }
                    let mut out = ToolResult::ok(text)
                        .with_meta("background", json!(true))
                        .with_meta("mode", json!(mode.as_str()))
                        .with_meta(
                            "resumable",
                            json!(mode == crate::descriptor::Mode::Continuable),
                        );
                    if !started.id.is_empty() {
                        out = out.with_meta("sessionId", json!(started.id));
                    }
                    if !started.model.is_empty() {
                        out = out.with_meta("model", json!(started.model));
                    }
                    if let Some(name) = &started.name {
                        out = out.with_meta("name", json!(name));
                    }
                    if let Some(catalog) = &started.catalog {
                        out = out.with_meta(crate::catalog::CATALOG_META, catalog.clone());
                    }
                    if let Some(worktree) = &started.worktree {
                        out = out.with_meta("worktree", json!(worktree));
                    }
                    if let Some(branch) = &started.worktree_branch {
                        out = out.with_meta("worktreeBranch", json!(branch));
                    }
                    out
                }
                Err(e) => result(ChildRun::default(), Some(e), false),
            };
        }

        let cancel = Cancel::default();
        canceller.register(call.id.clone(), cancel.clone());
        let unregister = UnregisterGuard {
            canceller,
            call_id: call.id.clone(),
        };

        if !self.runner.acquire(&cancel) {
            return cancelled_result("");
        }
        let release = ReleaseGuard {
            sem: self.runner.semaphore(),
        };

        if cancel.is_cancelled() || canceller.is_cancelled() {
            return cancelled_result("");
        }

        let ctx = crate::runner::CallContext {
            cancel: cancel.clone(),
            parent_session_id: String::new(),
            workspace: if call.workspace.is_empty() {
                self.runner.options().workspace.clone()
            } else {
                call.workspace.clone()
            },
            tool_filter: args
                .tools
                .clone()
                .map(|allow| crate::tools::filter(crate::tools::resolve_tool_names(&allow))),
            persona: if args.persona.trim().is_empty() {
                None
            } else {
                Some(args.persona.trim().to_string())
            },
            isolate: args.isolate,
            inherit,
            steering: None,
        };

        let mode = if args.continuable {
            crate::descriptor::Mode::Continuable
        } else {
            crate::descriptor::Mode::OneShot
        };
        let label = if args.label.trim().is_empty() {
            None
        } else {
            Some(args.label.as_str())
        };
        let run = self.runner.run_child(
            &ctx,
            &prompt,
            &args.system,
            &args.model,
            schema.clone(),
            mode,
            label,
        );
        let out = match run {
            Ok(out) => out,
            Err(e) => {
                if h_agent_agent::is_cancelled(&e) {
                    return cancelled_result("");
                }
                return result(ChildRun::default(), Some(e), schema.is_some());
            }
        };

        // Both guards drop here: release the serial slot, then unregister.
        drop(release);
        drop(unregister);
        result(out, None, schema.is_some())
    }
}

/// A tool advertised at the depth limit. It never delegates; it explains why.
pub(crate) struct DepthExceeded {
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl Tool for DepthExceeded {
    fn spec(&self) -> ToolSpec {
        spec()
    }

    fn call(&self, _call: Call) -> ToolResult {
        ToolResult::error(
            CODE_DEPTH_EXCEEDED,
            format!(
                "subagent: delegation depth limit reached (this session is at depth {}, the limit is {}). Do the task here instead of delegating it.",
                self.depth, self.max_depth
            ),
        )
        .with_meta("depth", json!(self.depth))
        .with_meta("maxDepth", json!(self.max_depth))
    }
}

/// Shape the child's outcome into a tool result. A setup failure carries the
/// specific code [`crate::error_code::from_error`] derives from its cause, so a
/// caller can tell a missing provider from a closed log; a failure inside the
/// child's loop is `subagent_failed`; cancellation has its own code; a required
/// structured result that never arrived is `bad_output` (a failure); empty text
/// without a schema is a success that says what happened, not a failure.
pub(crate) fn result(
    out: ChildRun,
    setup_error: Option<Error>,
    expects_structured: bool,
) -> ToolResult {
    let mut meta = serde_json::Map::new();
    meta.insert("steps".into(), json!(out.steps));
    meta.insert("turns".into(), json!(out.turns));
    meta.insert("stopReason".into(), json!(out.stop_reason()));
    meta.insert("mode".into(), json!(out.mode.as_str()));
    // Only an open child log can be resumed; a one-shot child writes
    // `session/end`, and a setup failure never created a session at all.
    meta.insert(
        "resumable".into(),
        json!(out.mode == crate::descriptor::Mode::Continuable && !out.id.is_empty()),
    );
    if out.canceled_inputs > 0 {
        meta.insert("canceledInputs".into(), json!(out.canceled_inputs));
    }
    if !out.usage.is_empty() {
        meta.insert("usage".into(), json!(out.usage));
    }
    if !out.id.is_empty() {
        meta.insert("sessionId".into(), json!(out.id));
    }
    if !out.model.is_empty() {
        meta.insert("model".into(), json!(out.model));
    }
    if let Some(v) = &out.structured {
        meta.insert("structured".into(), v.clone());
    }
    // The catalog row the parent loop must append. A tool never writes the
    // parent log; it hands the loop a payload through `Result.meta`, exactly as
    // `compress` hands it `contextBlock`.
    if let Some(catalog) = &out.catalog {
        meta.insert(crate::catalog::CATALOG_META.into(), catalog.clone());
    }
    if let Some(name) = &out.name {
        meta.insert("name".into(), json!(name));
    }
    if let Some(worktree) = &out.worktree {
        meta.insert("worktree".into(), json!(worktree));
    }
    if let Some(branch) = &out.worktree_branch {
        meta.insert("worktreeBranch".into(), json!(branch));
    }
    let worktree_note = match (&out.worktree, &out.worktree_diff) {
        (Some(path), Some(diff)) => Some(format!(
            "\n\n[isolated worktree: {path}\nreview branch: {}\n{diff}]",
            out.worktree_branch.as_deref().unwrap_or("(unknown)")
        )),
        (Some(path), None) => Some(format!("\n\n[isolated worktree: {path}]")),
        _ => None,
    };

    let mut r = if let Some(e) = setup_error {
        // The setup failure keeps its cause: the code names the condition so a
        // caller can branch on it, and the message keeps the detail.
        let code = crate::error_code::from_error(&e);
        ToolResult::error(
            code.as_str(),
            format!("subagent setup failed: {}", e.message()),
        )
    } else if out.cancelled {
        let detail = match out.mode {
            crate::descriptor::Mode::Continuable => "session kept; task did not finish",
            crate::descriptor::Mode::OneShot => "one-shot session ended; task did not finish",
        };
        ToolResult::error(
            CODE_CANCELLED,
            format!(
                "subagent: cancelled (child {}; {detail}). {}",
                out.id,
                crate::continuation::settlement_guidance("aborted", out.mode, &out.id)
            ),
        )
    } else if let Some(e) = &out.error {
        let guidance = crate::continuation::settlement_guidance("aborted", out.mode, &out.id);
        ToolResult::error(
            CODE_FAILED,
            format!(
                "subagent failed: {} (session {}, {} steps). {}",
                e.message(),
                out.id,
                out.steps,
                guidance
            ),
        )
    } else if expects_structured && out.structured.is_none() {
        // A schema was supplied, so free text is not an acceptable answer even
        // though the child ran fine. This is the whole point of the contract.
        let guidance = crate::continuation::settlement_guidance("completed", out.mode, &out.id);
        ToolResult::error(
            CODE_BAD_OUTPUT,
            format!(
                "subagent: the child finished without calling structured_output, but a schema was required (session {}). {}",
                out.id, guidance
            ),
        )
    } else if let Some(v) = &out.structured {
        ToolResult::ok(serde_json::to_string(v).unwrap_or_else(|_| v.to_string()))
    } else if out.text.trim().is_empty() {
        ToolResult::ok(format!(
            "the child finished without any text; its session is {}",
            out.id
        ))
    } else {
        ToolResult::ok(out.text.clone())
    };
    if r.code.is_empty() {
        // A successful result is the child's own words (or its structured
        // receipt); neither carries the session id the parent needs to come
        // back to it. A continuable child therefore always gets its id and the
        // resume spelling appended, and a child that stopped short of
        // finishing (stop reason other than completed) is named incomplete —
        // the same guidance the background settlement notice carries. A
        // completed one-shot child gets nothing: its guidance is empty.
        let guidance =
            crate::continuation::settlement_guidance(out.stop_reason(), out.mode, &out.id);
        if !guidance.is_empty() {
            r.output.push_str("\n\n[");
            r.output.push_str(&guidance);
            r.output.push(']');
        }
    }
    if out.structured.is_none() {
        if let Some(note) = worktree_note {
            r.output.push_str(&note);
        }
    }
    r.meta = meta;
    r
}

/// A cancellation result with no session attached (cancelled before start).
pub(crate) fn cancelled_result(_reason: &str) -> ToolResult {
    ToolResult::error(
        CODE_CANCELLED,
        "subagent: cancelled before the child started",
    )
}

/// Remove a per-call cancel token on every exit path.
struct UnregisterGuard<'a> {
    canceller: &'a Canceller,
    call_id: String,
}

impl Drop for UnregisterGuard<'_> {
    fn drop(&mut self) {
        self.canceller.unregister(&self.call_id);
    }
}

/// Release the serial slot on every exit path, including early returns.
struct ReleaseGuard<'a> {
    sem: &'a crate::runner::Semaphore,
}

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.sem.release();
    }
}
