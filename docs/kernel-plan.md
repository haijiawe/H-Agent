# Kernel plan: our own shape, not a port

This is the working plan for closing the gap between this tree and the reference
harness. It is a plan about *how we build*, not about what somebody else built:
the reference's file names appear below only where we are deliberately going a
different way.

Measured against the reference's kernel (940 source files, 173 361 lines), this
tree covers 60 of 103 mechanisms by symbol, 16 partially, and 27 not at all. The
number is a starting point, not a scoreboard: several of the 27 are things we
should never build, and a few of the 16 are places where our version is smaller
because it is doing something else.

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
   `agent-evolution-exec-helper`.

A consequence worth stating as a rule, because we broke it once already: **no
module ships without a call site and a test that fails when the call site is
removed.** The PTC engine passed five tests and was unreachable for a week; the
tests were honest, the wiring was missing, and nothing in the gate noticed.

## What we are deliberately not building

| Reference mechanism | Our answer | Why |
|---|---|---|
| Context providers as nine independent packages | One pure function in `crates/context/src/sources.rs` | A registry makes the prompt a function of load order. One function makes it a function of (prompt, workspace, clock). |
| `@file` with a search index and a URI scheme for sessions | `@path` read at request time; `session://` planned as a **fold of the log**, not a file read | The log already is the index. A URI that points at a file we wrote would be a second copy. |
| PTC as a resident Node worker with RPC, REPL and `vm` module hooks | `rquickjs` in the loop process, 20 s wall, 64 MiB heap, one `run_script` | A REPL is a second way to run code with a second set of permissions. We want one. |
| Six subagent backends (ACP, Claude Code, Codex, DSH SDK, …) | Two: in-process and `ProcessBackend` (our own binary in worker mode) | Each foreign backend is a wire to maintain and a permission model we do not control. Add one when a real user needs it, behind the existing `Backend` trait. |
| Workflow as a first-class DSL with a guest realm | Nothing yet | `team` (board, task graph, mailbox) plus `goal` already express multi-agent work. A third vocabulary needs two concrete cases we cannot express today. |
| TypeScript type generation for script bindings | Schema-derived functions, validated host-side | We have one scripting language and one host. Generating types for a language nobody here writes is a compiler we would own forever. |

## Phase 0 — landed with this commit: prompt-side context

**What.** `crates/context/src/sources.rs`: `Limits`, `Need`, `Segment`, `Refusal`,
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

`wait_agent` and `list_agents` are the two tools the reference has and we do not.
Our shape: both read the child log and the lease file that already exists
(`crates/subagent/src/lifecycle/lock.rs`), so neither needs a control plane:

- `list_agents` renders one row per child from `subagent/*` events plus the lease.
- `wait_agent` waits on the child log's tail with the parent's deadline, and
  returns the child's `turn/end` rather than a summary we invented.

Acceptance: a test that starts a child, waits on it, and proves the parent's
deadline (not a fixed timeout) ends the wait; a test that a waited-on child that
already finished returns immediately.

## Phase 3 — PTC depth without a second runtime

1. **Typed helpers from schema.** Already there (`tools.read_file({path})` with
   host-side validation). Next: name the argument in the error and list the
   expected shape — done; what remains is defaults and enums in the description.
2. **Output ledger.** `scriptCalls` already records one pair per inner call. Add
   per-script totals (`scriptWallMs`, `bytes`) to the same meta, so a cost reader
   does not have to sum rows.
3. **Long scripts.** Do not add a worker. A script that needs more than the wall
   clock should use the `job` tool; that is what it is for.

## Phase 4 — jobs, schedule, workflow

- **Jobs**: a ring buffer over the existing `JobManager` (bounded output per job,
  oldest dropped, with a `dropped` count in the result). The reference's pump is
  the same idea in another process; ours is already a thread.
- **Schedule**: `delivery-history` is the piece worth taking — one row per fire in
  the log, so "did it run" is a fold, not a guess.
- **Workflow**: nothing until two concrete cases exist. Recorded here so the gap
  is a decision, not an oversight.

## Phase 5 — polish where the reference is simply further along

Compaction's region model (our summariser replaces; theirs names regions),
`session/query` tools beyond `session_trace`, and skill discovery for
office/workspace-dependency roots.

## Acceptance, per phase

- The gate (`pwsh -File check.ps1`) is green, including `cargo test`.
- A test exercises the real seam: the loop, the log, or the tool — never only the
  helper the seam calls.
- Every new switch is off by default and its doc says what happens when it is on
  and the prerequisites are missing.
- Anything refused is visible: a code, a size, or a next action.

## Where this leaves the coverage number

Phase 0 moved nothing in the 58/103 count (it closed a "no" that was not on the
list: no prompt-side context at all). Phase 1's two provider-side items do move
it: `session-reference` and `latest-reminder` are now ours, so the tally reads
60 present / 16 partial / 27 absent, with the caveat that `session-reference`
here is the reference and the fold, not the reference's spill and pagination.
Phases 2–3 add roughly six mechanisms; 4 about eight; the rest are "won't do" and
should be deleted from the count rather than chased.