# Kernel plan: our own shape, not a port

This is the working plan for closing the gap between this tree and the reference
harness. It is a plan about *how we build*, not about what somebody else built:
the reference's file names appear below only where we are deliberately going a
different way.

Measured against the reference's kernel (940 source files, 173 361 lines), an
early pass counted 103 mechanisms and read 58 present / 16 partial / 29 absent by
symbol. **That ratio is withdrawn.** The 103-row enumeration was never written
down, so "62 of 103" cannot be reproduced from this tree by anyone — including
us — and a number nobody can re-derive is worse than no number. What replaces it:

- [`agent-gaps.md`](agent-gaps.md) is the ledger. It is itemised, each row names
  what is missing and what it costs, and it is the thing to update.
- This file is the plan: each phase below says what landed, and each "not
  building" row says why. Phases 0–5 and the kept parts of Phase 6 are
  delivered; the job log ring, nested workflow steps, step-level
  `maxParallel`, and the consumed-work projection are all landed. What remains
  below is either a deliberate non-goal or an environment-limited validation,
  not an unimplemented kernel feature.

## Three properties decide every design here

1. **The log is the only truth.** Anything the model saw must be replayable from
   the session log on a machine that never saw the process. A feature that
   renders context into a request without leaving a trace is not finished, no
   matter how well it works.
2. **Fail closed, and say what did not happen.** A refused read, a skipped step,
   an unavailable tool: each one is a row the model can act on. The failure mode
   we refuse is the silent one — a feature that looks enabled and reads nothing.
3. **One binary, one process model.** A second runtime has to earn its keep with
   a capability we cannot get otherwise. Node was not chosen here; `rquickjs` is
   in-process, and where we need another process we already have
   `h-agent-exec-helper`.

A consequence worth stating as a rule, because we broke it once already: **no
module ships without a call site and a test that fails when the call site is
removed.** The PTC engine passed five tests and was unreachable for a week; the
tests were honest, the wiring was missing, and nothing in the gate noticed.

## What we are deliberately not building

| Reference mechanism | Our answer | Why |
|---|---|---|
| Context providers as nine independent packages | One pure function in `crates/context/src/sources/mod.rs` | A registry makes the prompt a function of load order. One function makes it a function of (prompt, workspace, clock). |
| `@file` with a search index and a URI scheme for sessions | `@path` read at request time; `session://` planned as a **fold of the log**, not a file read | The log already is the index. A URI that points at a file we wrote would be a second copy. |
| PTC as a resident Node worker with RPC, REPL and `vm` module hooks | `rquickjs` in the loop process, 20 s wall, 64 MiB heap, one `run_script` | A REPL is a second way to run code with a second set of permissions. We want one. |
| Other clients' subagent backends (ACP, Claude Code, Codex, DSH SDK) | Removed on 2026-12-17: only in-process and `ProcessBackend` (our own binary in worker mode) remain; `subagent.providers[].protocol` accepts empty/`jsonl` only | Delegation runs our own child agents; foreign wires and permission models were maintenance and trust surface without being our own capability |
| Workflow as a first-class DSL with a guest realm | `team workflow` document: `steps` with `needs`, nested `steps`, step-level `maxParallel`, bounded `retries`/`timeoutMs`, `onFailure` and `when`; no guest realm, no dynamic branching | A workflow is a document refused before work starts; a script that decides next steps from earlier output is `run_script` or a model reading the board. A third DSL and guest realm are deliberately not built. |
| TypeScript type generation for script bindings | `web/src/api/protocol.d.ts`, derived from `crates/protocol/src/protocol/mod.rs` by a test, checked in, gate-enforced | The UI keeps its own hand-maintained `core/protocol.ts` (constants, copy, `check-protocol` parity). The generated view is for client authors who speak the wire without building the UI, and it cannot rot: the gate compares it to the Rust shapes. |

## Phase 0 — landed with this commit: prompt-side context

**What.** `crates/context/src/sources/mod.rs`: `Limits`, `Need`, `Segment`, `Refusal`,
one `render` function. Two sources today: the clock (`time`), and `@path`
references read from the user's message.

**How it reaches the model.** The loop renders the block once per turn and pushes
it as a `system` message — the same seam `PLAN_BRIEF` and `CONTEXT_BRIEF` already
use. Transient: it shapes the request, it does not become history. Rendered once,
not per step, so the cached prefix does not move inside a turn.

**Why there and not in the prompt string.** The string is built before the turn's
message exists (`Options::system`), and the resident host builds it once per
session. The loop is the first place that holds both the workspace and the
message.

**What it records.** Nothing new: the block rides in the request, and
`request/context` already carries `systemFingerprint` over what was sent. A
digest per segment is inside the block, so two runs that disagree can be told
apart by `sha256:` line rather than by re-reading files. Recording the block
itself as an event is Phase 1 — see below.

**What it refuses.** Missing file, path outside the workspace, symlink, directory,
over the per-file cap, over the total cap, more than ten references: each is a row
in the block with the reason and the size. File contents are escaped and wrapped
in `<context-file>`; a file cannot close the element early.

**Switches.** `[context] promptTime`, `utcOffsetMinutes`, `promptReferences`,
`referenceMaxBytes`, `referenceTotalBytes`, `sessionReferences`, `sessionMaxBytes`,
`remindLatestAfter`. All off by default; with them off `Options::sources` is `None`
and the loop does not walk the message list.

**Tests.** Nine in the module (grammar, containment, caps, dedupe, escaping,
time formatting, inert default) and three at the loop seam
(`crates/agent/tests/context_sources.rs`): a real file reaches the request, a
missing one is reported, and the switch being off changes nothing.

**Known boundary, and where it went.** The first cut of this phase sent the
block without recording it, so a replay on a machine with a different clock
would render a different time line and nothing could tell the two apart.
`request/context` now carries `contextParts` (`[{id, bytes, digest}]`) and
`contextRefused`, so the block is named on the row that describes the request:
the file segment re-renders to the same digest, the time segment does not, and
that difference is the record. Bodies stay out of the log — a copied file body
would be a second truth.

## Phase 1 — make context replayable, then finish the missing providers

1. **Record the block.** *Done.* One `request/context` member: `contextParts`
   (`[{id, bytes, digest}]`) plus `contextRefused` (count), written when the
   block is non-empty. The payload member addition landed with `events-v1.md`
   and its `.zh.md` in the same commit, because those tables are the contract.
   The bodies stay out of the log: they are derivable from the digests and the
   files, and a copied file body would be a second truth.
2. **`session://` reference.** *Done.* `session://<id>` and
   `session://<id>#<from>-<to>` in a user message become one more segment in the
   same block. Parsing lives in `crates/context` (`session_refs`), because it is
   grammar; reading lives behind a closure the host hands the loop
   (`Options::session_reader`), because the loop must not learn that a session is
   `data_dir/sessions/<id>.jsonl`. The CLI reader folds the log — `user/message`
   and `assistant/message` rows in seq order, nothing else — so a range of a
   session is exact by construction and a fork is a different range over the same
   records. A reference with no reader attached, a malformed range, a missing
   log, and an empty range are four different refusals, each named in the block.
   The text rides in `<context-session>`, escaped the same way files are.
3. **`latest-reminder`.** *Done, in our shape.* Not a provider and not a second
   message: `Options::remind_latest_after` restates the turn's last
   `user/message`, shortened to 400 characters with a `…`, once the step count
   reaches the threshold. Derived from history we already hold, so it costs a
   clone and no new authority. `[context] remindLatestAfter` is the switch; zero
   is off and the loop sends exactly what it sent before.
4. **Time zones.** `utcOffsetMinutes` stays the only way to state one. A
   timezone database is a dependency we have not asked for.

## Phase 2 — subagent control, as log commands

*Done.* `wait_agent` and `list_agents` were the two tools the reference has and
we did not. Neither needs a control plane, because a child is a log and the log
already carries everything: `session/start` names its `parent` and `depth`,
`turn/end` means it settled, `session/end` means it is done. So:

- `list_agents` scans `<data_dir>/sessions` for logs whose head names this session
  as parent, reads each one's tail window, and renders `id | status | turns |
  last`. A stranger's child is never listed as ours. Newest first, capped at 20
  rows with the cap stated when it bites. No registry, so nothing goes stale and
  nothing has to be rebuilt after a restart.
- `wait_agent` polls one child's tail and returns the child's own terminal record
  (`turn/end` or `session/end`) plus its last assistant text — never a summary we
  invented. A child that already settled returns at once.
- The budget is the caller's: `Call::deadline` when the executor set one, the
  call's `timeoutMs` otherwise (default 120 s, capped at 900 s). Running out is
  `wait_timeout` with the last status it saw and how long it waited.
- Both are read-only (`parallel_safe`), gated by the same allow-list as
  `subagent`, and registered from the same runner: no parent session, no tools.

Acceptance, realised as four tests in `crates/subagent/src/tool/control.rs`: a
finished child is waited on and returns at once; a child that never settles is
ended by the call's 300 ms deadline, not by its requested 60 s; the listing shows
this session's child and hides another session's; a parent id and a missing child
are refused by name.

## Phase 3 — PTC depth without a second runtime

1. **Typed helpers from schema.** *Done.* `tools.read_file({path})` with
   host-side validation; the error names the argument and shows a call that
   would work. Two things the schema knows and the message used to leave out are
   now part of the check: an `enum` is enforced (the refusal lists the allowed
   values, and a value outside them is refused here rather than one layer down),
   and the "this tool accepts" listing spells out defaults — `limit = 2000` — so
   optional is not confusable with unset. What is *not* done is deriving the
   function signature itself from the schema: a generated JavaScript signature
   would be a second, weaker copy of the check the host already runs.
2. **Output ledger.** *Done.* `scriptCalls` records one row per inner call, and
   the same meta now carries the totals a cost reader would otherwise recompute:
   `scriptCallCount`, `scriptBytes` (sum of the inner calls' output bytes, counted
   before each row's 1 KiB log cut, and each row carries its own `bytes`), and
   `scriptWallMs`. The three always agree with the rows: a test sums the rows and
   compares.
3. **Long scripts.** Do not add a worker. A script that needs more than the wall
   clock should use the `job` tool; that is what it is for.

## Phase 4 — jobs, schedule, workflow

- **Jobs**: *done — the log is a ring now.* A job's log keeps the **newest**
  bytes: it grows to twice the 8 MiB cap, then the file is rotated in place down
  to the cap, and `logDropped` counts exactly what fell off the front (in
  `output`'s meta, in `status`'s meta, and in both texts — never a bare
  `logTruncated` flag). Offsets stay monotone and stay *logical*: `output(from,
  next)` addresses the log's whole life, so a cursor taken before a rotation
  still points at the same bytes, and a request below the front is clamped and
  says so (`the first N byte(s) fell off the front; this window starts at M`)
  instead of silently handing back different bytes. `meta.bytes` is the end of
  that logical space, `meta.kept` the bytes still on disk. A log left by an older
  writer that kept the head is rotated once on recovery, so the invariant holds
  for every record this process reports. Two caps in the code: `MAX_LOG_BYTES`
  (what a reader can reach back) and `LOG_ROTATE_AT` (2×, so the rewrite is
  amortised to one copy per cap-worth of output).
- **Schedule**: `delivery-history` is done, as an append-only `deliveries.jsonl`
  beside `tasks.json` — one row per fire (`taskId`, the occurrence `atMs`, the
  firing `firedMs`, the `session` the turn opened, `ok`, `code`), capped at 200
  rows with the oldest dropped. `tasks.json` keeps its format: `runs` and
  `lastRunMs` say *how many* and *how recently*, never *which occurrences fired*,
  and rewriting that file to hold history would be a migration for a fact that
  belongs in a side file. `schedule history [--id] [--limit] [--json]` reads it;
  a row that cannot be written is printed to stderr and the exit code keeps its
  meaning (the tick reports, it does not swallow). Nothing joins these rows to
  the log by itself: `session` is the join key, and the log is still the truth
  about what the turn did.
- **Workflow**: *done as a document, not a script.* `team workflow <file>` reads a
  `v: 1` document of `steps` (`id`, `prompt`, optional `needs`, `worker`,
  `retries`, `timeoutMs`, `when`, `onFailure`), including **nested steps**
  (`steps`) with an optional step-level `maxParallel`, validates the whole tree
  — version, unique ids per scope, non-empty prompts on leaves, every `needs`
  naming a step in the same scope, no self-dependency, no ring, no two steps in
  the same layer sharing a worker name, bounded nesting depth and total steps —
  and only then dispatches level by level. A nested step runs as a composite
  worker on its own board under `<root>/nested/<id>`; its report is carried as
  JSON in the parent step's output, and re-running resumes completed inner
  steps too. The reason it is a document: every one of those refusals happens
  *before* a worker runs, which is not true of a script, where the same mistakes
  surface after work has started. Re-running over an existing board resumes: a
  step the board already holds as `Completed` is not re-dispatched and its report
  says so. A failed level skips the rest with the level that failed named in
  `why`.

## Phase 5 — polish where the reference is simply further along

Compaction's region model, `session/query` beyond `session_trace`, and skill
discovery for workspace-dependent roots — all three are in, each in this tree's
own shape rather than the reference's:

- **Regions.** `crates/session/src/history/regions.rs` partitions a folded range
  into at most twelve **bands** (consecutive turns merged, so the size is a
  constant, not a function of how long the session ran), and
  `compaction/summary` now carries them as an optional `regions` array: `from`,
  `to`, `turns: [first, last]`, `events`, `tools`, and two facts the log can
  prove — `failed` (an `error` event, or a `turn/end` with `reason` error /
  cancelled / interrupted) and `open` (no `turn/end` at all). A reader a day
  later can tell that turn 3 was the failed build instead of only that seq 12..40
  is gone. Descriptive only: a reader that ignores it loses the map, never the
  summary.
- **`session_find`.** The text half of the same log: a substring search over the
  payloads the record actually holds (not over a rendering), returning the field
  it was found in and a window around the match, so "where did this error come
  from" costs one call instead of a page hunt. Case-insensitive by default;
  `type`, `turn` and `from` narrow it; the answer says when the limit stopped it.
  It stays a pure reader: same fixed log, same version refusal, same policy.
  that used to cost a page per call: events by type, tool calls by name with
  failures, codes and output bytes, turns, steps, and the usage the assistant
  messages reported. It refuses an unsupported event version before counting and
  counts an unknown type under its own name rather than dropping it — an
  aggregate that quietly discarded rows would be a confident wrong answer.
  `session_trace` stays the row reader; this is the counter.
- **Workspace skill roots.** `skills.workspaceRoots` (default `false`) appends
  `<workspace>/.agents/skills` and `<workspace>/.skills` after the configured
  roots, and only when the directory exists. Off by default because a skill is
  instructions: a cloned repository must not be able to add one by containing a
  directory. On, the build notes name every root it added. The tree's own
  `skills/office` stays undiscovered by design — where the install lives is a
  guess, so the operator points `skills.roots` at it.

## Acceptance, per phase

- The gate (`pwsh -File check.ps1`) is green, including `cargo test`.
- A test exercises the real seam: the loop, the log, or the tool — never only the
  helper the seam calls.
- Every new switch is off by default and its doc says what happens when it is on
  and the prerequisites are missing.
- Anything refused is visible: a code, a size, or a next action.

## What is actually done, phase by phase

- **Phase 0** — prompt-side context: `@path` reads, a clock source, and a refusal
  row for every way a read can fail.
- **Phase 1** — `session://` references folded from the log, and
  `latest-reminder`; both recorded as `contextParts` / `contextRefused` so the
  request is replayable.
- **Phase 2** — `list_agents` and `wait_agent`, as folds of child logs.
- **Phase 3** — schema-derived `tools.<name>(args)` with host-side validation that
  enforces enums, names the argument, shows a call that would work and spells out
  defaults; the per-script ledger (`scriptCallCount` / `scriptBytes` /
  `scriptWallMs`, and a `bytes` per row).
- **Phase 4** — the job log as a ring (`logDropped`, logical offsets, in-place
  rotation at 2× the cap), `deliveries.jsonl` plus `schedule history` for
  schedules.
- **Phase 5** — compaction `regions` (bounded bands), `session_summary` and
  `session_find`, and opt-in workspace skill roots.

**Phase 6 — the three long-running refusals, each answered in its own dialect.**
`team workflow <file>` runs a saved *document* of steps rather than a script,
because a document can be refused before work starts (unknown field, a `needs`
that names no step, a ring) while a script's failures all happen after it has
begun; nested steps and step-level `maxParallel` keep that shape without
turning it into a second orchestration language. `market` verifies Ed25519
signatures against `trusted-keys.json` before it reads a tarball, because
authenticity is a question about the index and asking it after unpacking is too
late. Foreign subagent backends (including the earlier ACP experiment) were
removed on 2026-12-17: only the in-process agent and `ProcessBackend` remain,
and configuration naming any other protocol is skipped with a note.

Three query shapes over the same log now exist and each answers a different
question: `session_trace` (rows), `session_summary` (counts), `session_find`
(text). They share one reader, one refusal set, and one policy: read-only,
allowed in every mode, `not_found` rather than an empty answer.

## What is not done, and what each one is waiting for

| Item | State | Waiting for |
|---|---|---|
| Job log as a ring (keep newest, drop oldest) | done | — (offsets kept their meaning by staying logical; see Phase 4) |
| Workflow DSL | done as a document, not a script | — (nested steps, step-level `maxParallel`, bounded `retries`/`timeoutMs`, `when`, `onFailure`, and resume over nested boards are implemented; dynamic branching and a guest-realm DSL are deliberate non-goals) |
| Foreign subagent backends (ACP, Codex, DSH SDK) | removed 2026-12-17 | Only this tree's in-process agent and `ProcessBackend` worker remain; configuration naming any other protocol is skipped with a note |
| Third-party ACP agent / ACP `fs`+`terminal` | removed 2026-12-17 | The ACP client was removed together with the other foreign subagent backends; no ACP wire or tool requests remain in this tree |
| Market package versions and signatures | done | version resolution is exact-or-`*` (`*` only when one version exists), and a signature is checked against `<root>/trusted-keys.json` or `--trusted-keys`; a keyring that lists an unknown key id is refused, not skipped |
| Compaction beyond bands | not planned | nothing has asked for it; the map is enough to read a fold |
| Consumed-work projection | done | `h_agent_agent::consumed::{ConsumedWork, TurnWork, fold_consumed_work}` mirrors `foldConsumedWork`; `crates/subagent` already consumes it for `stopReason` and canceled inputs |
| Browser E2E, live model eval, strict bench | optional, not in the default gate | `check.ps1 -Browser` needs an installed browser; `-EvalGate` needs provider credentials/network; `-Bench` hits DLL-injection startup noise in this sandbox (see `docs/ops/bench.md`); real FFmpeg/ASR live tests remain ignored without the external engines |
| TypeScript view of the wire types | done as a derived file | `web/src/api/protocol.d.ts` is generated from `crates/protocol/src/protocol/mod.rs` by `crates/protocol/tests/typescript.rs` and compared on every gate run; an unmappable field stops the generator instead of being dropped. The UI's own `core/protocol.ts` stays hand-maintained and is covered by `check-protocol` |
