<!--
Porting note (Rust tree). This document was frozen while the Go implementation
was the reference, so its code samples are Go. The behaviour it pins — the event
envelope, the CLI surface, the HTTP/WS API, the crate surfaces — is what the Rust
crates implement, and the language neutral conformance corpora under
tests/conformance/cases/ are what proves it. Read Go signatures as history:
the Rust signatures live in the crates' README.md files.
-->
# agent event format, version 1

> 中文全文：[events-v1.zh.md](events-v1.zh.md)（事件格式契约的完整翻译）。英文原文是规范；两者冲突时以本文件为准，并回去修译文。

> **中文导读。** 这份契约管一件事：`<dataDir>/sessions/<会话 id>.jsonl` 里每一行长什么样、
> 什么算合法、什么必须拒绝。任何语言的实现只靠这份文本就该能读写本树的事件日志。
>
> 怎么读：§1–§3 讲一条日志是什么、信封长什么样（`v`/`seq`/`id`/`ts`/`session`/`turn`/`step`/`type`/`payload`）、
> 以及三条不变式——**只追加**、**`seq` 必须稠密递增**、**未知 `type` 是数据而未知 `v` 是错误**；
> §4 是类型目录（一张表定全）；后面各节逐类解释载荷。
>
> 几个术语：`seq` 是这条日志内的行号，从 1 开始不能跳号；`payload` 的形状由本契约描述，
> 但**不强制**读者校验（见 [AGENTS.md](../../AGENTS.md) 法则 2）；「稠密」指去掉任何一行都会
> 让后面的 `seq` 出现缺口。
>
> 改动时必须同步五处，少一处就会有东西对不上：
> ① `crates/core/src/contract/event.rs`——加常量**并且**加进 `EventType::ALL`；
> ② 本文 §4 的表格行；③ `tests/conformance/cases/events/` 下一条用例；
> ④ `crates/core/tests/contract.rs`——它逐字核对本表与 `ALL` 的集合差、拼写出来的数字、
> 以及 `docs/README.md` 里的语料计数，漏改会红；
> ⑤ `docs/README.md` 与本文开头的数字。
> 这五处是 `AGENTS.md`「我要加东西」表里事件类型那一行的完整版。

Status: **normative for the v1 on disk format.** This document is written so that
a reimplementation in any language (Rust, TypeScript, Go, ...) can read and write
`H-Agent` session logs without looking at Go source. Where this document and the Go
code disagree, the code and `tests/conformance/` are the truth and this document
is the bug.

Machine readable companion: `tests/conformance/cases/events/*.json`. Every rule
in this document that can be stated as input/output has at least one case there.
A conforming implementation is one that passes every case, plus the fixture rules
in [§11](#11 conformance suite).

The key words MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119.

   

## 1. What a log is

A session log is a file at `<dataDir>/sessions/<sessionId>.jsonl` — one flat file
per session, not a directory per session. If a session ever needs sidecar files
(an index, a lock, blobs), they go in `<dataDir>/sessions/<sessionId>/` and the
log itself stays at the flat `.jsonl` path.

  Encoding: UTF 8, no BOM.
  Format: **JSON Lines** — one JSON value per line, each line terminated by a
  single `\n` (LF, `0x0A`). `\r\n` is not written; readers MAY accept and strip
  a trailing `\r` before parsing.
  Each line holds exactly one **event** (the envelope, §2, plus its payload).
  The file is **append only** (§5). It is the single source of truth for a
  session: no projection, cache or index may be treated as authoritative.
  An empty file is a valid log (a session that has not started yet). A missing
  file is treated as an empty log by a reader that is allowed to create it.
  Blank lines (zero bytes between newlines, or only whitespace) are ignored by
  readers and MUST NOT be written by writers. They neither advance `seq` nor
  produce an event.

   

## 2. The envelope

Every event is a JSON object with exactly these members. Unknown members may
also be present (§6).

| Field | JSON type | Required | Nullable | Type / range | Meaning |
|     |     |     |     |     |     |
| `v` | number (integer) | yes | no | must be `1` | Format version of this record. |
| `seq` | number (integer) | yes | no | `1 .. 2^64 1` | Position in the log. Dense, ascending, starts at 1. |
| `id` | string | yes | no | non empty | Event identity. Writers use 32 lowercase hex chars (128 random bits). Readers MUST only require non empty and unique per log. |
| `ts` | number (integer) | yes | no | `> 0` | Wall clock time of the event, **Unix epoch milliseconds, UTC**. |
| `session` | string | yes | no | non empty | Session id this event belongs to. Readers MUST accept any non empty string up to the length the filesystem allows; the two shapes writers mint today are `s_` + 26 lowercase Crockford base32 chars (`internal/server`, 128 random bits) and `<YYYYMMDD HHMMSS> <6 lowercase hex>` (`cmd/forge`, e.g. `20260101 120000 a1b2c3`). |
| `turn` | number (integer) | no | no | `1 .. 2^32 1` | Turn number within the session. Omitted (not `0`) when the event is not part of a turn. |
| `step` | number (integer) | no | no | `1 .. 2^32 1` | Step number within the turn. Omitted when not applicable; SHOULD NOT appear without `turn` (readers do not reject it). |
| `type` | string | yes | no | non empty | Event type, `namespace/name` (§4). |
| `payload` | any JSON value | no | yes | valid JSON | Type specific body. v1 writers SHOULD use an object. Omitted when there is nothing to carry. |

Notes that implementations get wrong:

  `v`, `seq` and `ts` are **JSON numbers, integers, no fraction and no
  exponent**. Write `1`, never `1.0` or `1e0`. `seq` is an unsigned 64 bit
  integer: a JavaScript implementation must use `BigInt` for `seq` (values above
  `2^53` lose precision as `number`).
  `turn` and `step` are omitted when zero. `"turn": 0` and `"step": 0` are not
  written; a reader that sees them MUST treat them as absent (Go's decoder
  leaves the field at zero, which is exactly this rule). `error_` cases exist for
  every other required field, not for a zero turn.
  No envelope field is nullable. An explicit `null` in `v`, `id`, `ts`,
  `session` or `type` is a validation error, not "absent": a null `v`
  deserialises as 0 and therefore fails the version check; null `id`/`session`/
  `type` are empty strings; null `ts` is 0. A reader that models these fields as
  `Option` must reject `null` rather than coerce it. `payload: null` is the one
  accepted null (§3.6).
  Unknown members in the envelope are **ignored**, and MAY be dropped when the
  event is re encoded (§6).

### Example of a complete event

```json
{"v":1,"seq":7,"id":"708192a3b4c5d6e7f801122334455667","ts":1794787203302,"session":"s_01jya7c9q3r5t7v9w1x3y5z7ab","turn":1,"step":2,"type":"assistant/message","payload":{"text":"Added a retry wrapper with exponential backoff and jitter.","stopReason":"end_turn"}}
```

   

## 3. Invariants

A log is **valid** when every record satisfies all of the following. A reader
MUST reject a log that violates them and MUST NOT silently repair it
(exception: the torn tail in §8).

1. **`v == 1`.** Any other value is an unsupported version (§9).
2. **`seq` starts at 1** and is **dense and ascending**: record *n* has
   `seq == n`. No gaps, no repeats, no reordering. `seq` is assigned by the
   writer at append time and never reused.
3. **`id` is non empty** and **unique within the log**. `id` is random, so two
   independent logs may share ids; uniqueness is per log.
4. **`ts > 0`.** Timestamps are epoch milliseconds. They are **not** required to
   be monotonic: a clock step backwards is possible and must not fail a read.
   `seq`, not `ts`, defines order.
5. **`session` is non empty** and **identical for every record in a log.** One
   file holds exactly one session. The Go store derives the session from the
   file path and does not re check each record, so a mismatch means the file was
   merged or hand edited: the fixture test rejects it, and a reader SHOULD treat
   it as corruption rather than as two interleaved sessions.
6. **`type` is non empty.** Writers MUST use `namespace/name` in lowercase
   (`^[a z][a z0 9 ]*(/[a z][a z0 9 ]*)+$`, optionally deeper, e.g.
   `tool/call`, `future/step/heartbeat`). Readers MUST NOT reject an event for a
   `type` that does not match that shape — only an empty one is invalid. Unknown
   types are accepted (§6).
7. **`payload`, if present, is valid JSON.** Its shape depends on `type` and is
   not validated by the v1 reader (§4).
8. **The record is a JSON object.** A top level array, string, number or boolean
   is not an envelope.

Validation error identities that a conforming implementation must be able to
report, and the substrings the conformance cases match on:

### Rejection diagnostics

| Condition | Stable diagnostic substring | Go message today |
|     |     |     |
| Not parseable as JSON (torn line, trailing garbage) | `invalid JSON` | `invalid JSON: record is not a JSON value` |
| Parses, but is not an object with the v1 members | `does not match the v1 envelope` | `record does not match the v1 envelope: ...` |
| `v` present but not 1 | `unsupported event version` | `session: unsupported event version %d (want %d)` |
| `id` empty/missing/null | `empty id` | `session: event has empty id` |
| `session` empty/missing/null | `empty session` | `session: event has empty session` |
| `type` empty/missing/null | `empty type` | `session: event has empty type` |
| `ts` missing, zero or negative | `empty ts` | `session: event has empty ts` |
| `seq` gap / wrong position | `not dense` | `record %d: event seq %d is not dense (want %d)` |
| same `id` twice in one log | `duplicate event id` | `duplicate event id %q (first seen at record %d)` |

The Go messages are informative, not normative: an implementation MUST surface
the condition, and the substring above is what the conformance suite asserts.

   

## 4. Event types

The v1 type catalogue is **open**. These fifty-three types have producers in `H-Agent` today:

| `type` | Emitted when | Payload members in current producers |
|     |     |     |
| `session/start` | a session is created | `workspace`, `model`, `profile`, `startedBy`, optional `workbench` (the capability pack in force, §4.0.14), optional `approve` (the approval mode in force, §4.0.21), optional `system` (only when a system prompt is configured), `systemBytes` + `systemTruncated` when that prompt exceeded 128 KiB and was clipped; a forked session's head also carries `forkedFrom`, `forkedAtSeq`, `forkedAt` (§4.1) |
| `session/system` | a resident loop records the pack prompt an HTTP-created `session/start` could not know | `system` (clipped body), `systemBytes` (full length), `systemFingerprint`, `systemTruncated`, optional `workbench` (§4.0.17) |
| `session/end` | a **terminal** session finishes (a child session has one; a resumable one does not — see below) | `reason` (`completed` \| `aborted`), `turns` |
| `session/archived` | the operator declared that this session starts no new work | optional `reason` |
| `session/renamed` | the operator renamed the session | `title` (§4.0.18) |
| `session/titled` | the model proposed a title for the session, after a completed turn | `title`, optional `model`, optional `usage`, optional `revision` (§4.0.28) |
| `turn/start` | a user turn begins | `number` (the 1 based turn number; absent in older logs, where a reader falls back to arrival order), optional `attempt` (1 based; absent means the first attempt), optional `retryOf` (the earlier turn this one repeats) |
| `turn/end` | a turn finishes | `reason` (`completed` \| `cancelled` \| `blocked` \| `error` \| `interrupted`), `steps`, optional `cancelledBy` (free form; the loop writes a cause word, imported logs carry the old implementation's words) |
| `turn/outline` | the model said what a finished turn amounted to | `turn`, `points` (one to three strings), optional `model`, optional `usage` (§4.0.29) |
| `step/start` | one model call begins inside a turn | `index` (0 based within the turn), `model` |
| `step/end` | one model call finished | `index`, `reason` (`end_turn` \| `tool_use` \| `cancelled` \| `max_tokens` \| `error`) |
| `llm/call` | a request is about to be sent | `model`, `messages` (count), `tools` (names), optional `temperature`, `maxTokens`, optional `purpose` (`turn-labels` when the request is the label call, §4.0.28) |
| `user/message` | user input is accepted (at turn start, or mid turn by a surface that supports steering — the surface writes this row when it takes the input in, and the loop only puts the text in front of the model at the next step boundary, never a second row) | `text`, `attachments` (array), optional `steering` (`true` for a mid-turn row), optional `idempotencyKey` (the HTTP key that accepted this prompt), optional `plan` (`true`; a retry reads it and stays read-only), optional `quoteSeq` (the seq this message answers, §4.0.30) |
| `assistant/message` | model output for a step | `text`, `stopReason` (`end_turn` \| `tool_use` \| `cancelled` \| `max_tokens` \| `error`), optional `partial`, optional `interrupted` (`true` when a cancelled stream left partial content), optional `reasoning` (§4.0.15), optional `stream` (§4.0.25), `usage` (`inputTokens`/`outputTokens`/`cacheReadTokens`/`cacheWriteTokens`, optional `uncachedInputTokens` — §4.0.15), `durationMs`, optional `firstTokenMs` (§4.0.20) |
| `tool/call` | a tool is about to run | `callId`, `tool`, `args` (object), optional `parent` (the `run_script` call whose script made this one — §4.0.27) |
| `tool/result` | a tool finished | `callId`, `tool`, `ok` (bool), `output`, optional `code` (when `ok` is false), `truncated`, `meta` (free form tool facts: `exitCode`, `bytes`, `durationMs`, …; `read_image` puts `imagePath`/`mediaType`/`bytes` here — §4.0.2), optional `parent` (§4.0.27) |
| `approval/request` | a tool needs consent | `approvalId`, `callId`, `tool`, `args`, `reason`, optional `timeoutMs` (host deadline; the HTTP host appends a `timeout` deny unless held, api.md §4.7), optional `kind` (`question` when the tool is `ask_user` and the answer is the decision's `note`), optional `timed` (`true` for a question that outlives its foreground wait), optional `waitMs` (how long the foreground waited before returning pending) |
| `approval/decision` | the user answered | `approvalId`, `callId`, `decision` (`allow` \| `deny`), `decidedBy`, optional `note` |
| `compaction/summary` | history is compacted | `summary`, `replaces` (`{from,to}` seq range), optional `regions` (bounded map of the folded range — §5.1), optional `meta` (`{model?, usage?}`) |
| `error` | the harness failed a step | `message`, optional `code`, `retryable`, `category` (`retryable` \| `configuration` \| `terminal`), `nextAction` |
| `goal/created` | a goal begins: keep working until it is done or blocked | `goalId`, `text`, `maxRounds`, optional `revision` (u64) |
| `goal/continued` | a continuation round is opened by the harness, not by a person | `goalId`, `round`, optional `revision` (u64) |
| `goal/ended` | the goal stops | `goalId`, `reason` (`complete` | `blocked` | `cancelled` | `exhausted`), optional `note`, optional `revision` (u64) |
| `context/compressed` | a seq range is replaced, for this window only, by a summary the model can name | `blockId`, `from`, `to` (inclusive seq), `summary`, optional `messages`, optional `surfaceOp` (§4.0.3) |
| `hook/rewrite` | a hook changed what the provider is about to receive or what a tool result says (§4.0.4) | `phase` (`pre-step` \| `request` \| `post-tool`), `hook` (the names that changed something, comma separated), `changed` (how many hooks did), optional `callId` (`post-tool` only) |
| `subagent/catalog` | the loop records that this session started a child (§4.0.5) | `version` (3), `childId`, `mode` (`one shot` \| `continuable`), optional `label`, optional `name` |
| `subagent/descriptor` | a child session records how it was created, once, inside its first turn (§4.0.5) | `version` (3), `mode`, `provider`, optional `label`, optional `agentProvider` \| `agentModel` \| `agentReasoningEffort` \| `persona` \| `toolFilter` |
| `compaction/start` | a compaction transaction opens, before the summarizer runs (§4.0.6) | `from`, `to` (the seq range the transaction intends to fold) |
| `compaction/end` | the transaction closes | `ok` (bool), optional `reason` (`empty` \| `error` \| `already compacted`) |
| `compaction/summary-error` | a summary could not be produced, so the history stays visible (§4.0.6) | `reason` (`empty` \| `error`), `message`, optional `meta` (`{model?, usage?}`) |
| `compaction/prune` | the loop shortened old tool results for a request, after preparing it and before the model sees it (§4.0.6) | `items` (`[{seq,callId,output,bytesBefore,bytesAfter}]`), `bytesSaved` |
| `request/header` | the loop names a request it is about to send (§4.0.7) | `reason` (`initial` \| `series` \| `change` \| `resume`), `model`, `messages` (count), `tools` (names) |
| `request/context` | the loop names what a request actually carries (§4.0.9) | optional `provider`, `model`, `messages` (count), `tools` (count), optional `temperature`, optional `maxTokens`, optional `contextWindow`, optional `estimatedTokens`, optional `compactAtTokens`, optional `stop`, `systemBytes`, `systemFingerprint`, optional `toolsFingerprint`, optional `toolsBytes`, optional `pruned`, optional `prunedBytes`, optional `pruneBlocked`, optional `contextParts`, optional `contextRefused`, optional `cacheMode`, optional `cacheScope`, optional `cacheRewrite` |
| `assistant/attempt` | a provider attempt that did **not** become the visible answer (§4.0.7) | `attempt` (0 based), `outcome` (`retry` \| `error` \| `cancelled`), `retryable` (bool), optional `message`, optional `code`, optional `durationMs`, optional `firstTokenMs`, optional `usage`, optional `stream` (§4.0.25) |
| `agent/inbox` | one change to the durable input queues (§4.0.8) | `target` (`next turn` \| `next step`), `start`, `removed`, `inserted` (`[{id,text}]`), optional `outcome` (`canceled` when the removal is a discard rather than a claim) |
| `agent/status` | a resident loop entered or left a phase (§4.0.8) | `phase` (`running` \| `maintenance` \| `idle`) |
| `file/write` | a person saved a buffer through the editor (§4.0.10) | `path` (workspace relative), `bytes`, `sha256` |
| `file/revert` | a person put a file back to its committed bytes (§4.0.11) | `path` (workspace relative), `bytes`, `sha256` |
| `terminal/run` | a person ran a shell command from the IDE terminal (§4.0.12) | `command`, `cwd` (workspace relative) |
| `terminal/end` | a command from `terminal/run` ended, was cancelled, or never reaped a status (§4.0.12) | `command`, `cwd`, `exitCode`, `durationMs`, `cancelled`, `stdoutTail`, `stderrTail`, optional `message` |
| `workbench/switch` | the session changed which capability pack it runs (§4.0.14) | `workbench` (slug now in force), optional `from` (the slug before it) |
| `session/approve` | the approval mode in force changed (§4.0.22) | `approve` (mode now in force), optional `from` (the mode before it) |
| `sandbox/mode` | the sandbox mode in force changed (§4.0.23) | `sandbox` (mode now in force), optional `from` (the mode before it), optional `preset`, optional `confirm` |
| `command/run` | a slash command of the surface was accepted and recorded (§4.0.16) | `command` (canonical text), `name` (bare command name), `outcome` (`handled`) |
| `feedback/record` | an operator rated one assistant message (§4.0.24) | `targetSeq` (seq of the assistant row), `rating` (`like`/`dislike`), optional `note`, `idempotencyKey` |
| `progress/update` | the model reported how far a long task has got (§4.0.19) | `text` (one line, at most 512 bytes), optional `percent` (0–100) |
| `image/offload` | the loop withheld one image from a request because the image budget was exhausted (§4.0.26) | `seq` (source record), `part` (index inside its parts list), `mediaType`, `bytes`, `reason` (`image_budget`) |
| `workflow/agent` | one agent a `run_script` script started finished (§4.0.31) | `parent` (the `run_script` call), `index` (its position in the batch, 0 based), `name`, `ok` (bool), optional `ms`, optional `bytes`, optional `note` |
| `workflow/run` | a `run_script` script that started at least one agent closed (§4.0.32) | `parent` (the `run_script` call), `agents` (how many it started), `failed` (how many came back not ok), `ok` (bool), optional `ms`, optional `stopReason` (`completed`/`cancelled`/`timeout`/`error`/`limit`), optional `phases` (`[{name, detail?}]`, at most 128), optional `logs` (`[{level, message}]`, at most 128), optional `droppedProgress` (number of progress events over the cap) |
| `system/message` | a run used a system body other than the configured prompt (§4.0.33) | `message` (the body, clipped to 128 KiB), `bytes` (its length before clipping), `truncated` (bool) |
| `developer/message` | the tool set moved between two requests (§4.0.34) | `added` (names that entered, in request order), `removed` (names that left, in the previous order) |
| `model/selection` | the session now runs a different model (§4.0.35) | `model`, optional `from` (the model it left) |
| `plan/mode` | the session switched between planning and doing (§4.0.36) | `active` (bool), `from` (the value it left; null when none was recorded) |

### 4.0 Event classes

The table above says what producers write. This table says what a **client** may
do with a row. The class is not a storage rule: every class is appended to the
same log, and the log remains the only truth.

| `type` | class |
| --- | --- |
| `session/start` | durable |
| `session/system` | durable |
| `session/end` | durable |
| `session/archived` | durable |
| `session/renamed` | durable |
| `session/titled` | durable |
| `turn/start` | durable |
| `turn/end` | durable |
| `turn/outline` | durable |
| `user/message` | durable |
| `assistant/message` | durable |
| `tool/call` | durable |
| `tool/result` | durable |
| `approval/request` | durable |
| `approval/decision` | durable |
| `compaction/summary` | durable |
| `error` | durable |
| `goal/created` | durable |
| `goal/continued` | durable |
| `goal/ended` | durable |
| `context/compressed` | durable |
| `subagent/catalog` | durable |
| `subagent/descriptor` | durable |
| `compaction/start` | durable |
| `compaction/end` | durable |
| `compaction/summary-error` | durable |
| `compaction/prune` | durable |
| `agent/inbox` | durable |
| `file/write` | durable |
| `file/revert` | durable |
| `terminal/run` | durable |
| `terminal/end` | durable |
| `workbench/switch` | durable |
| `session/approve` | durable |
| `sandbox/mode` | durable |
| `command/run` | durable |
| `feedback/record` | durable |
| `image/offload` | durable |
| `workflow/agent` | durable |
| `workflow/run` | durable |
| `system/message` | durable |
| `developer/message` | durable |
| `model/selection` | durable |
| `plan/mode` | durable |
| `step/start` | live |
| `step/end` | live |
| `llm/call` | live |
| `request/header` | live |
| `request/context` | live |
| `assistant/attempt` | live |
| `agent/status` | live |
| `progress/update` | live |
| `hook/rewrite` | capability |

**durable** — a fact a reader folds to reconstruct the session. Ignoring it
changes what the client believes happened.

**live** — process telemetry. It is useful to an observer and for diagnosis, but
a client may ignore it without changing the transcript it presents.

**capability** — a row produced by an installed capability. A host that did not
install that capability may ignore it without claiming the session did less.
`hook/rewrite` is the only capability row this build writes today.

An unknown type has no class. A reader must treat it as data (skip and count),
not assign it a class by guessing.

An `error` written by this build carries `category` and `nextAction`; a reader of
old logs derives the class from `code` and `retryable` (the CLI does) instead of
refusing the row. `category` never reverses `retryable`: a retryable error can
still need a narrower action, and a terminal one must not be retried unchanged.

The optional `revision` on the three `goal/*` payloads is the version a
multi writer continuation uses to decide, *before it writes*, whether it is still
the one advancing the goal: a writer reads the log's latest `revision` and
appends `goal/continued` (carrying `revision + 1`) only when its local copy still
matches — otherwise it is `Stale` and writes nothing, so two entrants cannot
double run one goal. **Any `goal/*` event that omits `revision` reads as `0`** —
old logs have none, and a reader must not refuse them for it. `goal/created`
writes `0`, `goal/continued` writes the incremented value, `goal/ended` writes the
version it stops at, and `fold` never lets the value go backwards.

**Exactly one `approval/decision` per `approvalId`, written by whoever decided.** `approval/request` is always written by the agent loop — only it knows the turn and the step the consent belongs to. The decision is written by the surface that produced the answer: the CLI approvers answer inside the loop (`  approve=always`, `  approve=prompt`), so the loop records them; the browser answers over HTTP, so the request handler appends the decision *before* it replies — the consent has to be in the log before a 200 is sent, or a restart between the click and the response would lose the answer the log exists to preserve. An approver that records its own decision declares that with `tool.DecisionRecorder`, and the loop then writes only the request. Two writers would turn one click into two records and leave an audit unable to say how many times a human was asked. A *timeout* is recorded as a `deny`, never as a human decision: the approver loop writes it when its own wait gives up, and the HTTP host writes it (`decidedBy: "timeout"`) when a request's `timeoutMs` passes unanswered and unheld. "Nobody answered" is the absence of a decision, not a decision by anyone.

`timeoutMs` on `approval/request` names a host-owned deadline. The HTTP host arms a timer when the request is appended; if the deadline passes with no decision and no hold, it appends the same `deny` with `decidedBy: "timeout"`. `POST /api/sessions/{id}/approvals/{approvalId}` with `decision: "hold"` (api.md §4.7) raises a hold flag and cancels that timer without appending an event; the request stays pending and can still be answered later. A hold that arrives before the arm leaves its flag raised, so the timer never starts. Interacting with the approval card holds a timed request once.

A question is a consent request that is waiting for words instead of a yes or no: `ask_user` writes `approval/request` with `kind: "question"`, and the answer travels back in the decision's `note`. The dialog, the routing and the exactly-one-decision rule are therefore the same machinery — a second pair of events would only be the same block under another name. A decision with `decision: "allow"` and no note answers nothing, which is why the surfaces refuse to submit an empty answer. A `timed: true` question also carries `waitMs`: the tool waits that long, then returns a normal pending result while the request stays answerable (it is not auto-denied by `timeoutMs` and survives its turn ending). Answering it after the tool returned delivers the note as a new user message (`source: "question-reply"`) on the next turn; answering while the tool is still waiting resumes that call instead, never both.

`decidedBy` names **who** answered, not which binary wrote the record: `user` when a human answered at the HTTP surface (the browser is the user, not the process), the approver's own `Name()` for CLI approvers (`flag:  approve=always`, `prompt`), and one of `timeout` | `cancelled` | `error` when nobody answered and the loop recorded the deny. A reader that needs provenance ("was this a human or the default?") reads this field; a reader that needs the code path reads the event's neighbours.

The three "nobody answered" words are kept apart because they are different
facts, and the loop is the only writer that can tell them apart:

| value | when | what an operator should conclude |
|     |     |     |
| `timeout` | the deadline passed — nobody was at the keyboard | the question was reasonable, the human was absent |
| `cancelled` | the turn was cancelled while the question was open | the human *withdrew* the request; nothing was denied on the merits |
| `error` | the approver itself failed (I/O error, closed pipe) | a bug or a broken surface, not a policy decision |

A writer MUST NOT name the approver in this case: a payload saying
`decidedBy: "web"` next to `note: "no answer: context canceled"` contradicts
itself, and an audit that cannot tell "the human said no" from "the human walked
away" has lost the only thing it was for.

**`turn/start` has more than one producer, on purpose.** Whichever surface owns the turn intake writes it: the agent loop for a CLI turn, the HTTP layer for an API turn (which must open the turn before the runner is asked to run it, so `POST /api/sessions/{id}/messages` can answer with the prompt's `seq` synchronously). Readers must not assume which surface wrote a given `turn/start`, and must not infer CLI versus API from it.

**A retry is a new turn, not a rewritten one.** Retrying a turn that ended in `error` or `cancelled` opens the next turn number and records `attempt` (1 based; absent means the first attempt) and `retryOf` (the earlier turn number it repeats). The original rows stay untouched: a retry never edits the failed turn into a success. A reader that wants "how many times was this question tried" follows `retryOf` back; a reader that ignores both fields still sees a normal, unique turn.

**`session/end` belongs to terminal sessions only.** A resumable session file is **resumable**: `h-agent chat   session X` appends turn 2 to the same log, and a later process may append turn 3. So "the session ended" is not a fact the harness can observe for those — the process exiting is an operator event, not a domain event. Writing `session/end` when a process detaches would be a lie the next process has to contradict. Readers must therefore treat absence of `session/end` as normal, and must not use it to decide whether a resumable session is complete.

A process that dies **inside** a turn leaves a `turn/start` with no `turn/end`. That is not corruption: it is the honest record of a turn that never finished, and the reader's own projection sees a `running` turn. The next process to resume the log closes it by **appending** repair records (§5 forbids the rewrite that would otherwise be tempting): a `tool/result` for every call with no result (`ok=false`, `code="abandoned"`), a `step/end` for every step with no end, and a `turn/end` with `reason="interrupted"`. Each repair row carries `"synthetic": true`, so a reader can tell a recovery fact from something a model or tool actually produced. `interrupted` says the host disappeared; nobody cancelled the work. A fork cut inside a turn closes the copied tail the same way; its rows also say `synthetic: true`, and no parent byte changes. `POST /api/sessions/{id}/retry` does the same for a turn whose runner is gone; when the runner is still alive it refuses with `409` instead of closing a live turn. Older logs may have recorded the same situation as `reason="cancelled"` with `cancelledBy="cli:recovery"`; both spellings mean "the process died with this turn open", and a reader MUST accept either. No model output is invented: an assistant message that was never written stays absent, and a `tool/result` repair states that the real outcome is unknown rather than claiming the call succeeded. That text also tells the model how to decide: repeat a read-only or idempotent call, and verify external state or ask the operator before repeating one with side effects.

The one producer is a **child session created by the `subagent` tool**: nobody can resume it (its id is returned in a tool result, not chosen by a user), so it is terminal by construction, and it writes `session/end` once with `reason` `completed` or `aborted` and the turn count it ran. A reader that wants "is this subtree finished" can rely on that; a reader that wants "is this conversation finished" still cannot.

**`session/archived` is a declaration, not a lifecycle event.** It says the
operator decided this session starts no new work; it does not say the session is
finished, unreadable, or deletable. Three consequences follow, and all three are
deliberate:

  **At most once, and idempotent.** The only writer is `h-agent session archive`,
  which reads the log first and writes nothing if the record is already there. A
  second run reports `already archived` rather than appending a duplicate, so a
  reader never has to decide which of two records wins.
  **A missing log is not an archived session.** `is_archived` answers `false`
  when the file does not exist, because the archive record lives in the session's
  own log: an archived session always has one. Answering `true` would make a
  typo in a session id look like a policy decision.
  **It refuses new work at the doors, not inside a turn.** The check runs when a
  subagent is started and when a `continuable` child is resumed, walking the
  `session/start` `parent` chain hop by hop. A turn already running keeps its
  approval and its cancel token: stopping it mid flight is `cancel`, a different
  verb with a different record.

The refusal names the session that is archived — which may be an ancestor rather
than the one asked about — because that is the only entity an operator can act on.

**``turn/end.cancelledBy`` says who stopped a turn.** It is written only when
``reason`` is ``cancelled`` and the writer knows why, and it is **free form**:
imported v0 logs carry the old implementation's words, and the loop writes one
of ``user``, ``parent``, ``timeout``, ``hook``, ``disposed``, ``unknown``. A
reader MUST treat an unrecognised value as data (rule 2) — the member's job is
to make "the operator pressed stop" distinguishable from "the owner was
disposed", and that job does not require a closed vocabulary. A turn that ends
``interrupted`` has no ``cancelledBy``: no person stopped it, the host died.

``unknown`` is not silence. A token raised without a stated cause reports
``unknown`` deliberately: the turn really was cancelled, and refusing to say so
would leave the one row that explains the turn short a field.
**`turn/end.reason` and `step/end.reason` are different vocabularies, on purpose.**
A turn and a step answer different questions, so they do not share a word list:

  **`turn/end.reason` — what became of the whole turn:** `completed` \|
  `cancelled` \| `blocked` \| `error` \| `interrupted`. `blocked` is written when
  a pre-step hook rejects the turn before any step opens; the claimed input is
  consumed and no error row is written. A step that ran out of tokens
  (`max_tokens`) or ended because the model asked for tools (`tool_use`) is part
  of a turn that **completed**: the model did what it could and the turn was not
  a failure. `interrupted` is written only by a recovery or fork that closes a
  turn a dead host (or a mid-turn cut) left open; the loop never writes it. A
  writer MUST NOT copy a step level reason into `turn/end`.
  **`step/end.reason` — why one model call stopped:** `end_turn` \| `tool_use` \|
  `cancelled` \| `max_tokens` \| `error` \| `interrupted`. The last value is
  written only by a synthetic repair closing a step whose host disappeared;
  `assistant/message.stopReason` uses the same list minus `interrupted`, because
  a stream that fails after emitting text legitimately leaves partial output
  behind (see `partial`).

A reader branching on `turn/end.reason == "completed"` therefore counts a turn
whose last step ended `end_turn`, `tool_use` or `max_tokens` as successful; it
must not look for `end_turn` in `turn/end`. Conversely, "did the model stop
because it wants a tool?" is a `step/end` (or `stopReason`) question, never a
`turn/end` one. This asymmetry is load bearing: collapsing the two lists is what
made successful turns invisible to readers that expected `completed`.

`step/start`, `step/end` and `llm/call` were added in M1. Adding a type is an
**additive** change: a v1 reader that has never heard of `step/start` must skip
it and keep reading (see §6), so their arrival did not bump the format version.
`llm/call` records the *shape* of the request — model, message count, tool names,
sampling knobs — and deliberately **not** the prompt text: the prompt is already
in the log as the `user/message` / `assistant/message` / `tool/result` records it
was built from, so storing it twice would double the log for no gain.

**Payload schemas are descriptive, not yet enforced.** No v1 reader validates a
payload; a writer that adds a member is compatible, and a reader MUST NOT reject
an event because its payload is unexpected. This table records what the writers
emit so a reimplementation can render them; it becomes normative only when a
schema registry lands.

Tool output and subprocess output are capped (64 KB tool result, 1 MiB exec) and
oversized payload text is truncated before it is appended, with `truncated: true`
recorded. A reader must not assume payloads are small.

### 4.0.1 `user/message` attachments

An element of `attachments` is a **reference**, never a body:

| member | type | when |
|     |     |     |
| `kind` | `file` \| `image` \| `audio` \| `video` \| `diff` | always |
| `id` | 32 hex characters | when the sender uploaded bytes; names a file in `<dataDir>/blobs/` |
| `mediaType` | string | when the sender declared one |
| `name` | string | when the sender named the file |
| `path` | string | for `kind:"file"`: a workspace relative path |
| `bytes` | number | always; the decoded size, `0` for `kind:"file"` |

A body is fetched with `GET /api/sessions/{id}/attachments/{id}` (api.md §4.11).
It is not in the log, and this is deliberate: every reader of the log pays for
its size — projection, fork, the index, and every `GET /events` page, which
returns whole event lines — the log is append only so a mistake could never be
deleted, and a fork copies events verbatim so one screenshot costs twice its
bytes. A reader that needs pixels must ask the server, and may assume `id` is
absent (a `kind:"file"` attachment has no body at all). An `image`, `audio` or
`video` reference is turned into a model-facing content part when the turn is
built; `diff` stays text the model may read.

### 4.0.2 `tool/result` images

A tool that answers with pixels cannot put them in `output`: a tool message is
text on every chat completions wire. `read_image` therefore writes the facts and
keeps the bytes out of the log, exactly as an attachment does:

| member of `meta` | type | when |
|     |     |     |
| `imagePath` | string | a workspace relative path the tool read, or an absolute path after an approved outside-workspace escalation |
| `outsideWorkspace` | boolean | present and `true` only when the operator approved reading that absolute path |
| `mediaType` | string | one of `image/png`, `image/jpeg`, `image/gif`, `image/webp`, `image/bmp`, `image/tiff`, `image/x icon` |
| `bytes` | number | the file size at the moment it was read |

The bytes reach the model once, as a follow up `user` message the loop builds
from `Result.parts`; they are never in the log. A later turn re reads the file
the path names, which means an image stays visible for the rest of the session at
the cost of one small metadata row per read — and that if the file is deleted or
replaced by text, the image is simply gone. An absolute `imagePath` is only
followed when the result also carries `outsideWorkspace:true`: that flag is
written by the host after the approval, never supplied by the model. A reader
must tolerate a tool message with no `meta` at all: most tools have nothing
structured to say.

### 4.0.3 `context/compressed` blocks

`compaction/summary` is one way: the oldest complete history is replaced and the
replaced records are never read again. `context/compressed` is the other shape —
a range the model chose to stop paying for, which it can still name, restore and
search.

The event adds no envelope member and no version bump, so a v1 reader that has
never heard of blocks keeps reading the log and simply shows the uncompressed
history: the safe direction. What it carries is an address, not a copy.

| member | type | meaning |
|     |     |     |
| `blockId` | string | 32 lowercase hex characters; the name the model hands back |
| `from` | number | first `seq` the block hides, inclusive, at least 1 |
| `to` | number | last `seq` the block hides, inclusive, not before `from` |
| `summary` | string | what the model reads instead; 1 byte to 8 KiB |
| `messages` | number, optional | how many projected messages fell in the range when the block was made — a diagnostic, never an address |
| `surfaceOp` | object, optional | how the block is surfaced: absent means `hide`; `{"op":"replace","startSeq":N,"endSeq":M}` stands a summary message in for the range instead of leaving a silent gap |

`surfaceOp` is the one optional member that changes what the model *sees* rather
than how the block is described. It is absent in every block written before the
field existed, and absent means **hide** — the historic behaviour — so a reader
that ignores it reads the log exactly as it always did. When present, `op` must
be `"replace"` (an unknown op is an error, not a silent `hide`: the writer meant
to surface something, and losing it quietly is worse than failing), and
`startSeq`/`endSeq` are inclusive and must fall inside `[from..to]` — a summary
for a range the block does not cover is a claim the ledger cannot answer on
restore. There is still no begin/summary/commit trio: the block is one event, so
it is atomic by construction (a half written block cannot be observed).

Four invariants, each of which a writer must check before appending:

1. **Ranges are seq ranges.** Seq numbers survive replay, re forking and a
   different reader; a message index survives none of the three.
2. **No two blocks overlap.** Overlap would hide one record twice and give
   "restore" two answers. Touching ranges (`[1..5]`, `[6..9]`) are fine.
3. **A block id is unique within a log**, and is 32 hex characters, so it is a
   key and never a path.
4. **The range must already be closed by the log.** A pointer to a future
   record is not an address; the writer checks this, because only it knows how
   far the log has been written.

Restoring a block is a **read**, never a rewrite: the originals are still in the
log a few records earlier, so `decompress` returns them from the same file. The
log therefore never shrinks, and a block is never edited — a block that was a
mistake is still there, and the way to stop paying for it is to restore it.

### 4.0.4 `hook/rewrite` records

A hook is an extension point that may change what the provider receives, or what a
tool result says, without changing the log it was derived from. Three rewrite
phases exist: `pre-step` (the message list about to be sent), `request` (the fully
built request, after tools are attached), and `post-tool` (a tool result, after the
tool ran and before `tool/result` is written). A hook returns either "unchanged"
or a rewritten value; the loop resolves hooks in installation order, each later
hook seeing earlier changes.

A fourth phase, `request error`, does **not** rewrite and is **not** recorded here:
after a request attempt fails and the transport policy would give up, a hook may
answer only "retry or not" (`HookOutcome::Retry`). It changes nothing durable, so
there is no `hook/rewrite` row for it — the retry it forces shows up as the next
`llm/call`.

`hook/rewrite` is the audit record. Every phase that actually changed something
writes exactly one row, naming the hooks that changed it:

| Member | Type | Meaning |
|     |     |     |
| `phase` | string | `pre-step`, `request`, or `post-tool`. |
| `hook` | string | The names of the hooks that changed something, comma separated. |
| `changed` | integer | How many hooks did. |
| `callId` | string | (`post-tool` only) the tool call whose result was rewritten. |

The inert case is silent: a step where no hook changed anything writes no
`hook/rewrite`. This is what lets a reader say "the log had no rewrite" and mean
it — the loop cannot rewrite what the provider sees without leaving a row. The
record does **not** carry the before/after text. Logging the difference would put
the very bytes a hook may have redacted back into the log, defeating the hook.
The row asserts *that* a rewrite happened and *who* did it; the content is
recoverable only by re running the same hooks over the same prefix, which is the
same footing `context/compressed` stands on.

A `post-tool` rewrite is also reflected in `tool/result.meta.hookRewrites`, which
lists the same hook names. That is a second reading of the same fact, not a
second truth: the output in `tool/result` is already the rewritten value, and the
pre-rewrite bytes are never recorded.

A hook may not change the model id (the loop restores it after the call) and may
not append events itself — the loop is the only writer. A `pre-step` or `request`
hook that fails is not swallowed: the step ends `error` with `code: hook_failed`,
so a broken extension is loud rather than silently absent. A `pre-tool` or
`post-tool` hook that fails still leaves a `tool/result` with `code: hook_failed`:
the call never started, or its output was withheld. The distinction is deliberate
— a tool side effect may already have happened, and a `tool/call` without a
`tool/result` is an orphan.

### 4.0.5 `subagent/catalog` and `subagent/descriptor` records

A subagent is a child session with a durable identity, so a later turn can name
it again after a restart. Two rows record that identity, and each has exactly one
writer:

  `subagent/catalog` is written **on the parent log** by the loop, once per child
  it starts, when the child's tool result comes back. The `subagent` tool never
  writes it — it hands the loop a payload through `Result.meta["subagentCatalog"]`,
  the same channel `compress` uses for `contextBlock`, because the loop is the
  parent log's only writer.
  `subagent/descriptor` is written **on the child's own log** by the child's
  runner, once, inside its first turn, right after `session/start`. It is
  log only: it never enters the model's history and survives compaction.

| Member | Type | Meaning |
|     |     |     |
| `version` | integer | `3`. A reader that does not know this version folds to "no descriptor", not an error. |
| `childId` | string | (`catalog` only) the child session id. |
| `mode` | string | `one shot` or `continuable`. |
| `provider` | string | (`descriptor` only) the backend that ran the child. |
| `label` | string | optional, human facing. |
| `name` | string | (`catalog` only) the child's durable sibling name, e.g. `agent 2`; see below. |
| `agentProvider` / `agentModel` / `agentReasoningEffort` / `persona` / `toolFilter` | optional | (`descriptor`, `continuable` only) the composition the child was created with. |

**Names.** A child's name is unique among its siblings, matches
`^[a z][a z0 9 ]{0,31}$`, and is never `lead` (the root's name). When the caller
does not ask for one, the runner picks the first free `agent N`. The name lives in
the catalog row; the tool also echoes it in `Result.meta["name"]` for the model's
eyes, but the log row is the source of truth.

**Folding.** A catalog is the ordered list of its rows (a bad row is skipped, not
fatal — unknown types are data). A descriptor fold reads the **first**
`subagent/descriptor` on the log and ignores later ones; a version it does not
know folds to `None` rather than throwing, so an old reader meeting a future
descriptor degrades instead of refusing the log.

**One shot vs continuable.** A `one shot` child is terminal: when its run
finishes it writes `session/end`, and nothing may append to it again. A
`continuable` child never writes `session/end` at rest — its last `turn/end` is
the resting state — so a later `Runner::resume(childId, prompt, …)` may append
another turn to the same log, driven entirely by the durable log rather than by
any in memory activation. Resuming a one shot child, a child that already wrote
`session/end`, or an id not shaped like a child id fails before a single event is
written. This is what lets a child survive a restart: the log carries it, not a
live process.

### 4.0.6 `compaction/start`, `compaction/end` and `compaction/summary-error`

A compaction is not one append: the summarizer runs between deciding a range and
writing the summary, and a process can die in that gap. Three additive rows turn
it into an inspectable transaction on the same append only log:

  `compaction/start{from,to}` opens the transaction **before** the summarizer is
  asked for text. The seq range it names is the plan's range.
  `compaction/summary` (the existing record) lands the summary when one is
  produced.
  `compaction/end{ok,reason?}` closes the transaction. `ok:true` means a summary
  landed; `ok:false` records a round that folded nothing (`reason` is `empty`,
  `error`, or `already compacted` when a concurrent compactor won the range).
  `compaction/summary-error{reason,message}` records a summary that could not be
  produced (provider error, or empty output). It replaces nothing.

**A failed compaction hides nothing.** When the summarizer errors or returns only
whitespace, the writer records `summary error` + `end{ok:false}` and appends no
`compaction/summary`; the covered events stay visible to the model. This is the
one place where "give the model more" is the safe direction: an empty summary
would otherwise become the permanent record of what those events said.

**Orphans are detectable, not silent.** A `compaction/start` with no following
`compaction/end` is a compaction that died in flight; `open_compaction()` reports
its seq. A reader that trusts a half written range would treat a partial summary
as the whole story, so the bracket exists precisely to make that state visible.

**A prune is a surface operation, not an edit.** `compaction/prune{items,
bytesSaved}` records the exact tool-result replacements a prune pass applied
before a request was sent. Each item names the `seq` of the existing
`tool/result`, the `callId` it belongs to, the replacement `output`, and the
byte lengths before and after. The original row keeps its full output; the
projection applies the replacement while folding, so replay sends the model the
same shortened history the process used. A prune item that names a missing
`seq`, a non-tool message, or a `callId` that does not match is malformed and
fails the fold rather than guessing.

### 4.0.7 `request/header` and `assistant/attempt`

A turn's provider traffic has two shapes a reader needs and that the answer alone
does not carry: *why* a request exists, and *which attempts failed on the way*.
Two additive rows record them.

  `request/header{reason,model,messages,tools}` is written once per request the
  loop builds, **before** `llm/call`. `reason` is `initial` for the first request
  of a turn, `resume` when the loop adopts a turn the HTTP layer already recorded,
  `change` when the tool set differs from the previous request, `series` for every
  later step of the same run. The message bodies are deliberately absent: they are
  already on earlier rows, and copying them would make this row as large as the
  request itself.
  `assistant/attempt{attempt,outcome,retryable,message?,code?,durationMs?,firstTokenMs?,usage?,stream?}`
  is written for every provider attempt that did **not** become the visible answer.
  `outcome` is `retry` (the loop will try again), `error` (it will not), or
  `cancelled`. `attempt` is 0 based within the step. `durationMs` is this attempt's
  own wall time; `firstTokenMs` is measured from this attempt's start, not from the
  turn's first byte, so a retry's wait does not inflate the successful attempt's
  decode latency. `usage` is this attempt's own consumption, not a running total.
  `stream` is this attempt's timed fragments, including those received before the
  failure (§4.0.25); a reader can replay how far the attempt got, not only where
  it stopped.
  `assistant/message.usage` remains the step total and therefore includes the
  failed attempts that preceded the visible one; subtract the attempt rows to
  recover the visible attempt's share, and do not add them on top of the message.

**The successful attempt writes no `assistant/attempt` row.** It is the single
`assistant/message` the step already records, so a reader that folds only
`assistant/message` sees exactly the answer it saw before these rows existed —
these two types are diagnostics, not history. That is also why neither is ever
fed back to the provider.

Before `assistant/attempt` existed, a turn that failed twice and succeeded on the
third try looked identical to one clean call. That is the difference between "the
provider was fine" and "the provider was fine on the third try", and it was not
recoverable from the log.

### 4.0.9 `request/context`

`request/header` answers *why* a request exists. `request/context` answers *what
it carried*, which is the question you ask when two runs over the same log
disagree about an answer.

  `request/context{provider?,model,messages,tools,temperature?,maxTokens?,contextWindow?,estimatedTokens?,compactAtTokens?,stop?,systemBytes,systemFingerprint,toolsFingerprint?,toolsBytes?,pruned?,prunedBytes?,pruneBlocked?,contextParts?,contextRefused?,cacheMode?,cacheScope?,cacheRewrite?}`
  is written once per request, immediately after `request/header` and again
  before `llm/call`.

Every member is a scalar or a digest:

| Member | Meaning |
|     |     |
| `provider` | The authority the request went to (`api.example.test:8443`). Absent when the caller did not name one — an unnamed endpoint is omitted, never guessed. |
| `model` | The model id the request named. |
| `messages` | How many messages went out. |
| `tools` | How many tool specs went out (a count, not names: `request/header` already carries the names). |
| `temperature`, `maxTokens`, `stop` | Present only when actually configured. A default the loop applies is not reported as a caller choice. |
| `contextWindow` | The model context window the operator stated for token-based compaction and for the pre-flight ceiling. Absent when nobody stated one: the loop does not infer a window from the model id, and a reader must not treat absence as a zero-sized window. If the estimated input plus its `maxTokens` reserve exceeds this window, the loop attempts one compaction of older turns and rebuilds the request once. If the retried request still exceeds the window, or nothing is compactable, it is not sent and the turn ends with `context_overflow`. |
| `estimatedTokens` | The loop's conservative input estimate: three ASCII bytes per token, one token per non-ASCII character, and images at the configured image rate. Present only when token-based compaction is configured. This is an upper bound, not the provider's own count; it exists so a reader can see how close the request came without re-running the estimator against a log. |
| `compactAtTokens` | The input-token line at which the loop compacts at the next turn boundary. Present only when token-based compaction is configured. |
| `systemBytes` | Byte length of the system block this request led with, after any hook rewrite. `0` when it led with none. |
| `systemFingerprint` | 16 lowercase hex characters: FNV 1a 64 of that same block. A hook that rewrites the prompt moves this value — deliberately: the digest describes the wire, while `session/system` records what was configured. |
| `toolsFingerprint` | 16 lowercase hex characters: FNV 1a 64 over the tool table in request order — each spec's name, description and canonically serialised parameter schema. Absent when the request carried no tools, and absent from rows written before this member existed. It exists because a name list cannot see an edited description, and that edit rewrites a cached prefix exactly as adding a tool does. |
| `toolsBytes` | Byte length of the tool table this request carried, in the same canonical serialisation the fingerprint hashes. Absent when the request carried no tools, and absent from rows written before this member existed. |
| `pruned` | How many tool results this request shortened. Absent means none were: the history went out as the log folded it. The number describes the wire — no `tool/result` record changes, and the log keeps every byte. |
| `prunedBytes` | Bytes those results would have carried untrimmed, minus what they did carry. At least 1 whenever `pruned` is present, because a trim that would not save bytes is not applied. |
| `pruneBlocked` | `true` when a trim was configured but the line's cache policy forbids rewriting history, so the history went out whole. A refusal is reported here rather than looking like a trim that found nothing. |
| `contextParts` | The prompt-side context block this request carried, one object per segment: `id` (`time`, `file:<path as written>`, or `session://<id>` with an optional `#<from>-<to>`), `bytes`, and `digest` (12 lowercase hex characters of the segment's SHA-256). Absent when the turn contributed none. The bodies stay out of the log: a copied file body would be a second truth, and the digest is what tells "the same block" from "a block with the same shape". |
| `contextRefused` | How many references the block refused (missing, outside the workspace, a symlink, a directory, over a cap). Absent when none were refused. The block itself names each one with its reason and size; this member is the count a reader can sort by without parsing prose. |
| `cacheMode`, `cacheScope`, `cacheRewrite` | The policy this request was actually built under: `automatic`/`explicit`/`unknown`, `shared`/`account`/`unknown`, and whether a history rewrite was allowed. Absent from rows written before these members existed, where a reader falls back to its own table for `provider`. They exist because an operator's declaration lives in `config.json`, and a log must keep its meaning on a machine that never saw that file. |

**The system prompt itself is never repeated here.** It is already on
`session/start`; copying it per step would make this row the largest in the log
for the smallest amount of new information. Both members describe the block **as
sent**: a `pre-step` or `request` hook may rewrite it, and when that happens this
row and `session/system` disagree on purpose — one says what went out, the other
says what was configured. The fingerprint is a change detector,
not a security boundary: an adversary who can choose the prompt already writes
the log. Its definition is frozen (`h_agent_core::digest::fingerprint`) because
these values are written down and compared later — a digest that moved with a
compiler upgrade would make every stored fingerprint a lie.

Two rows together are the difference between "the answer changed" and "the
request changed", which is what a comparison between two runs needs.
### 4.1 Forked logs

A fork (`h-agent chat   fork`, `h-agent session fork`) creates a **new** session whose
log is a copy of a prefix of another session's log. A forked log is an ordinary
v1 log: it satisfies every invariant in §3, its `seq` runs densely from `1`, and
every record carries the child's session id. A reader needs no fork awareness to
project it — the child's turns are simply the copied ones, and the next turn is
one greater than the last copied turn.

The copy is **verbatim** with exactly two envelope changes per copied record:

1. `session` becomes the child's id;
2. `seq` is renumbered from `1`, in the original order.

`v`, `id`, `ts`, `turn`, `step`, `type` and `payload` are copied unchanged, so a
reader can still correlate a copied record with the one in the parent, and a
reader that checks uniqueness within one log (§9) stays honest.

The **head** record is the parent's own `session/start`, copied the same way, with
three payload members added:

| Member | Type | Meaning |
|     |     |     |
| `forkedFrom` | string | The parent's session id (the immediate parent only: a fork of a fork names its own parent). |
| `forkedAtSeq` | integer | The parent's highest copied `seq`, i.e. the cut. |
| `forkedAt` | integer | When the copy was made, unix milliseconds (all cross package times are ms). |

Copying the parent's `session/start` rather than synthesising a fresh one is
deliberate: that record already carries the workspace, model, profile, `startedBy`
and system prompt facts the copied turns were produced under, and a synthesised
head would silently drop them — and every member a future producer adds. Adding
members to a payload is a compatible change (§6), so the head stays readable by a
v1 reader that has never heard of `forkedFrom`.

If the parent has **no** `session/start` (a hand written or legacy log), the fork
prepends a head of its own: a `session/start` carrying `forkedFrom`, `forkedAtSeq`
and `forkedAt`, plus `workspace`, `model` and `profile` folded from the copied
prefix so the child does not claim to have been created in an unknown directory.
It never invents facts the parent did not have: a member that cannot be folded is
left out.

The **cut** is the last `turn/end` in the parent by default. A caller may cut
inside a turn; the child closes the inherited tail with the synthetic repairs
described in §4.0.7 before it starts its own turn. An explicit cut must name an
existing parent record. The parent log is opened read only for the whole
operation: its bytes do not change, and a torn tail in the parent is neither
read as an event nor truncated.

   

### 4.0.8 `agent/inbox` and `agent/status`

Two rows let a session carry work that has not been answered yet, and let a
reader see a loop that was between turns.

`agent/inbox{target,start,removed,inserted}` is one change to the durable input
queues. The payload is a **splice**: `start` and `removed` address the slice
taken out of the existing queue, and `inserted` is what replaces it. One shape
covers every operation, so a reader never has to know which verb the writer had
in mind:

| operation | row |
|     |     |
| append | `{target, start: len, removed: 0, inserted: [{id, text}]}` |
| claim the head | `{target, start: 0, removed: 1, inserted: []}` |
| clear | `{target, start: 0, removed: len, inserted: []}` |

An inserted message may also carry `source`, `at`, `plan`, and `attachments`
when the writer recorded them; readers that do not know those members keep the
message's `id` and `text`.

`target` is `next turn` (deliver as the prompt of a fresh turn) or `next step`
(deliver before the agent's next model call). Both queues are folded out of
these rows, which is the point: an in process deque would be a second copy of
the truth, and a message that was accepted would die with the process. The
envelope carries `turn = 0` and `step = 0` because a queued message belongs to
no turn yet.

A splice that does not fit the queue it names (`start` past the end, or
`removed` reaching past the end) is **skipped, not clamped**. Clamping would
silently delete a message the writer did not mean to delete, and a reader that
loses prompts is worse than one that misses an update. An unknown `target` is
skipped for the same reason: putting a message in the other queue changes when
the model sees it, which is not a decision a reader gets to make.

`agent/status{phase}` records a resident loop entering or leaving a phase:
`running`, `maintenance` or `idle`. It is written **only** for a maintenance
window, not for ordinary turns. A turn already says everything about itself; two
extra rows per turn would be a diagnostic in every log for no reader's benefit.
A maintenance window is the opposite case: without these rows an unexplained gap
between two turns is indistinguishable from a slow provider.

A background child reports through the same queues: when it settles, its notice
is appended as a `next turn` message, so a parent that was restarted between
delegating and settling still finds the answer. The notice is prose, not a tool
result, which is why a background delegation cannot also ask for a schema.

Both rows are log only. Neither ever enters model history: the queues decide
*when* a message reaches the model, and the message itself is still a
`user/message` row.

### 4.0.10 `file/write`

`file/write{path, bytes, sha256}` records that **a person** saved a buffer through
the editor. `path` is workspace relative and never absolute; `bytes` is the size
of what was written, including zero; `sha256` is the digest of the bytes written,
lowercase hex, so a later reader can ask whether the file still matches what was
saved.

It is not a `tool/call`, and the difference is the reason the type exists. The
tool channel is a conversation: `tool/call` is what the loop asked a tool to do
and `tool/result` is the answer it gave the model. A human saving a file has no
model in the loop, and recording it as a tool call would make the transcript
claim the agent wrote a file it never touched — a reader cannot tell that apart
from the agent actually writing it.

What the row buys is the ability to explain a disagreement. The log says the
agent read `main.rs` and saw X; the disk says Y; without this row the only
hypothesis available is a bug. With it, a reader can say when the file changed
and by whose hand. That is law 1 applied to the workspace: after a restart the
file is the only surviving evidence, and evidence without a timestamp is a
rumour.

Two consequences worth stating:

  The projection **ignores** it and model history never sees it. It is a fact
  about the workspace, not about the conversation; putting it in front of the
  model would spend tokens on something no tool result depends on.
  A write that the harness refuses (read only mode, a path outside the
  workspace, a stale `expectedSha256`) appends **nothing**, because no file
  changed. A row that describes a write which did not happen is worse than a
  missing row.

### 4.0.11 `file/revert`

`file/revert{path, bytes, sha256}` records that **a person** put a file back to
the bytes git has committed for it, discarding a working tree change. The payload
has the same three members as §4.0.10, and `sha256` is again the digest of the
bytes now on disk, so a reader can still match the row against the file after the
fact.

It is a separate type from `file/write` for the reason `file/write` is separate
from `tool/call`: the two rows describe different acts even though both move
bytes. `file/write` says a person wrote this buffer; `file/revert` says a person
threw an edit away and asked for the committed version. A reader asking "who
changed this file last, and did they mean to" cannot answer it from a log that
spells both acts the same way.

Three consequences:

  The projection **ignores** it and model history never sees it, exactly as in
  §4.0.10. It is a fact about the workspace, not about the conversation.
  A revert only succeeds for a path with a committed version. An untracked file
  is refused and **not deleted**, a repository that is not there is refused, and
  a refusal appends **nothing** — reverting to a version that does not exist is
  deletion wearing a reassuring name.
  It restores both the index and the working tree, so a staged edit is discarded
  too. Doing it by half would leave the diff list and the disk disagreeing.

### 4.0.12 `terminal/run` and `terminal/end`

A person typing into the IDE terminal is a person, not the model, so these are
not `tool/call` and `tool/result` — the same reason §4.0.10 gives for
`file/write`. One `terminal/run` per command that is accepted, one
`terminal/end` per command that actually started. A command refused before it
runs — an empty line, a working directory that leaves the workspace, a second
command while one is live, a command that cannot be recorded — writes neither
row: a record that says what ran must not describe something that did not.

`terminal/run{command, cwd}` is written **before** the command runs, so a process
that dies mid-command has already said what it was running. `command` is the line
as the person typed it, trimmed. `cwd` is the workspace-relative directory it
runs in, with the workspace root written as `.`.

`terminal/end{command, cwd, exitCode, durationMs, cancelled, stdoutTail, stderrTail, message?}`
closes it, and it is written even when the socket has already gone - a command with no
ending is a hole in the log. `command` and `cwd` are repeated so the row stands on its
own: a reader that joins by sequence is the exception, not the norm. `exitCode` is `-1`
when no status was obtained - it never started, or it was killed without producing one -
and `message` then says why, so a reader must not read `-1` as an ordinary exit.
`cancelled` is true when a person pressed stop, or when closing the panel killed the
process tree. `stdoutTail` and `stderrTail` are the last **4 KiB** of each stream, kept
apart because interleaving them back into one string loses who said what. They exist so
a person can still answer "what did it actually say" after a restart, and they are
deliberately bounded: one row per output chunk would turn a build into a log, and full
output belongs to the terminal panel - that is a view, not the source of truth.

These two rows are the reason a terminal is allowed to exist here at all. A channel that
can run arbitrary commands without writing them down first would be the one hole in this
project's single source of truth - see `docs/decisions/14-adr-terminal.md`.

### 4.0.13 `tool/result` line changes

Tools that write files — `fs_write`, `fs_edit`, `fs_apply_patch` — say in `meta` which lines they touched.
This is a fact about one tool call, not the workspace's diff against git, and it is not
a replacement for `file/write`: to find out what a file looks like now, read the file.

| `meta` member | type | when |
|     |     |     |
| `path` | string | the workspace-relative path this tool wrote; `fs_apply_patch` sets it only when the patch touched one file |
| `files` | array | `fs_apply_patch` only: one `{path, change, lines}` entry per file; `change` is `add`, `update` or `delete` |
| `added`, `removed` | number | `fs_apply_patch` only: totals across every file in the patch |
| `lines` | object | only when the new text **and** the old text it replaced are both readable and comparable |
| `lines.added`, `lines.removed` | number | how many lines went in and came out |
| `lines.ranges` | array of `{from,to}` | contiguous changed runs in the **new** text, 1-based, inclusive, merged, at most 200; absent when none are left (a pure deletion) |
| `lines.coarse` | boolean | the file was too large to align line by line, so one span covers the change; `ranges` then names the whole remaining body |
| `lines.cut` | boolean | the comparison stopped at its cap, so these ranges are a prefix of the truth, not all of it |

Three rules, the first of which is why a reader must always tolerate "absent":

1. **Absent beats wrong.** The old text could not be read — a new file, a binary, a
   non-UTF-8 encoding — or either side exceeded 20,000 lines. Then `path` may be
   present while `lines` is absent, and the reader shows nothing rather than a guess.
2. **A write that changed no byte claims no lines.** Storing a file back unchanged is
   not a change, and a trailing newline appearing or disappearing does not move a
   line. Neither reports `lines`.
3. **The ranges describe the new text.** They answer "where do I look in this file
   now", which is what an editor marking lines and a list that jumps to a line both
   need. Where the text used to be is the log's business (`file/write` carries the
   whole content).

A tool result carries the `turn` of the event envelope it happened in — `0` when it
is outside a turn — so a reader can group these claims by turn and answer "what did
the agent touch this turn". That grouping is a **view**: nothing is written about it,
and while a turn is still running its ending does not hold yet.

### 4.0.14 `workbench/switch`

A workbench is a capability pack: a system prompt, the tools it may reach, and the
dock pages it opens. Which workbench a session is running is a fact about that
session, so it is a row here rather than a flag on a process — after a restart only
the log can say which tools the next turn may reach for.

| member | type | when |
|     |     |     |
| `workbench` | string | the slug in force now; non-empty, `^[a-z0-9][a-z0-9-]{0,63}$` |
| `from` | string | optional; the slug in force before this row |

Three rules:

1. **The last row wins.** A reader folds the optional `workbench` on `session/start`
   first, then every `workbench/switch` in order. Switching twice in one session is
   two rows, not an edit of the first.
2. **Absent is not `general`.** A log with neither member was written either before
   workbenches existed or by a producer that did not record one. The reader reports
   an empty string and the **process** applies its own default; a reader that invents
   `general` claims knowledge the log does not hold.
3. **The row lands before the answer.** A switch that answered 200 without appending
   would be lost by a restart between the click and the response, so the route
   appends first. A refused switch — an unknown slug, or a turn already running —
   appends nothing.

A turn that is already running keeps the tools and prompt it started with: the new
pack takes effect on the **next** turn, because a tool set that changed mid-call
would leave the transcript claiming calls that were never offered. This row lives
only in the log and never enters model history; the model receives the pack prompt in
the next request's system prompt, and `request/context` already carries that prompt's
fingerprint, so a reader can tell which request was the first under the new pack
without a second copy of the prompt in the log.

### 4.0.15 `assistant/message`: reasoning and the usage split

Two optional members answer questions the frozen members could not.

| member | type | when |
|     |     |     |
| `reasoning` | string | the provider streamed thinking for this step; absent otherwise |
| `usage.uncachedInputTokens` | integer, `>= 0` | the decoder can compute which part of `usage.inputTokens` did **not** hit the cache |

**Thinking is not the answer.** It is recorded verbatim as the provider sent it and is
never folded into `text`: a reader that folds only `text` must still see the answer
that existed before this member, and a surface that shows the answer must not start
leaking the model's draft. The loop never puts this text back in front of the model —
it is a record of what happened, not part of the conversation.

Retrying after reasoning has already streamed is refused for the same reason as
retrying after text has: the second attempt would append the same thinking again, and
the log would claim the model thought twice.

**What is wanted is the split, not the total.** `inputTokens` keeps whatever the
provider calls "the input count", because rewriting a frozen member would make old
logs mean something new. The two big APIs disagree about that number: the
chat-completions dialect defines `prompt_tokens` as hit plus miss, while the Messages
dialect's `input_tokens` never included cache reads. So the split is computed only
**where the dialect is still known** — in the SSE decoder — and travels separately.

Three rules follow:

1. **Absent is not zero.** When the provider reported no input count the member is
   absent, and a reader must say "not reported" rather than "all uncached". Zero is
   written only when it is a fact (every input token hit the cache).
2. **Cache writes take no part in the subtraction.** No dialect seen here counts them
   in the input total; if one ever does, this member errs high and never low.
3. **It is a split of `inputTokens`, not a bill.** `usage.total()` is still a coarse
   upper bound (it may double-count hits); for a number that reconciles, use
   `uncachedInputTokens + cacheReadTokens + cacheWriteTokens + outputTokens`.

### 4.0.16 `command/run`

A slash command is a command **of the surface**, not a message: no model reads it,
and the composer applies its effect locally. That is exactly why the act needs a row.
Without it, a reader after a restart sees the effect (the next message in plan mode,
or a help card) and not what asked for it; with it, the transcript can draw command
nodes as something that came from the log rather than a hint that only lived in a
process.

| member | type | when |
|     |     |     |
| `command` | string | canonical text, `/plan` or `/help`; non-empty and at most 64 bytes |
| `name` | string | the command name without the slash, `plan` or `help` |
| `outcome` | string | `handled`; this vocabulary stays open for future refusal rows |
| `idempotencyKey` | string | optional; the key that makes this append replayable |

Three rules:

1. **Only a recognised command becomes a row.** An unknown slash word is refused in
   the composer and **appends nothing**: it did not become a command, so it may not
   borrow this type's name. The same holds when the command line cannot be appended —
   the surface keeps the draft rather than applying an action the log never saw.
2. **This row lives only in the log.** Like `file/write` and `terminal/run`, it never
   enters model history. A model must not receive `/plan` as an instruction; a replay
   that put it back would change what the next turn was asked to do.
3. **A replay key appends once.** The HTTP door answers a replay with the row it
   already wrote. Reusing a key that named a different act is refused, because one
   key returning two bodies makes neither trustworthy.

### 4.0.17 `session/system`

`session/start` may carry the initial system prompt, but an HTTP-created session
does not: the server writes the head before a resident loop exists, and it does not
know which capability pack the next turn will use. The loop therefore appends this
one row before its first `request/context`, so the body the model actually received
is on the log instead of only its size and fingerprint.

| member | type | when |
|     |     |     |
| `system` | string | the body after the same 128 KiB clipping `session/start` uses; non-empty |
| `systemBytes` | number | byte length of the **full** prompt, before clipping |
| `systemFingerprint` | string | FNV-1a of the full prompt, the same value `request/context` reports |
| `systemTruncated` | boolean | whether `system` is a clipped prefix |
| `workbench` | string | optional; the capability pack in force when the prompt was built |

Rules:

1. **At most one per prompt.** A reader takes the last `session/system` (or
   `session/start.system`) before a `request/context` row. A CLI log that already
   has `session/start.system` must not get a duplicate row for the same prompt.
2. **A workbench switch starts a new prompt.** The new loop writes a fresh
   `session/system` before its first request; a reader must not pair the old body
   with the new fingerprint, and should fall back to "body not logged" only until
   that new row arrives.
3. **Log-only.** It is setup metadata, not a message: it never enters model history,
   and it is not a replacement for `request/context`'s per-request
   provider/model/tool facts.



### 4.0.18 `session/renamed`

The title of a session is folded from the log, never stored separately (§3.4 of
`api.md`). A rename is therefore a **new fact**, not an edit: it appends one row,
and every reader folds it the same way.

| member | type | when |
|     |     |     |
| `title` | string | the name the operator chose; the same clipping rule as a folded first message — collapse whitespace, trim, keep 60 Unicode characters, append one `…` when anything was cut |

Rules:

1. **The last rename wins.** A session renamed twice shows the second title. The
   fold is `last session/renamed` if one exists, otherwise the first non-empty
   `user/message` — so a rename never erases the message that named the session
   in the first place, and a session that was never renamed keeps its title.
2. **A blank title is refused at the door, not folded away.** The writer rejects
   an empty or whitespace-only `title` rather than appending a row that a reader
   would have to ignore; a row that cannot name the session has no reason to exist.
3. **It does not change what the session is.** A renamed session keeps its id, its
   log, its turns and its archive state. This is a label, not a lifecycle event.
4. **The index follows the log.** The SQLite `title` column is rebuilt from the
   log, so a rename that is only applied in memory would come back wrong after a
   restart; the rebuild path folds the same rule.

### 4.0.19 `progress/update`

A long task can say where it has got to without spending a message the model
must answer. The `progress` tool hands one line to the loop; the loop appends
this row after the tool's `tool/result`. It is a fact for the operator, not an
instruction to the model.

| member | type | when |
|     |     |     |
| `text` | string | one line, non-empty and at most 512 bytes; the writer clips a longer line and ends it with `…` |
| `percent` | integer | optional, 0–100; absent when the work has no countable end |

Rules:

1. **A tool result is the only producer.** The loop reads
   `meta.progress` from a finished call and writes the row itself; the tool
   cannot append events, and a `post-tool` hook cannot forge or erase this
   member. A missing or blank `text` writes no row; a `percent` outside 0–100
   is dropped while the text still writes, rather than written as a number the
   contract cannot describe.
2. **It never enters model history.** The model receives the tool result that
   confirms the update, not a second copy of its own sentence. A replay that
   put `progress/update` rows into the prompt would change what the next turn
   was asked to do.
3. **The last row is the current state.** Readers draw the newest one and keep
   the older rows as history; nothing is rewritten when progress moves.
4. **An unknown member is data.** As everywhere in §4, a reader renders what it
   understands and never rejects a log because a payload grew.

### 4.0.20 `assistant/message`: first-token timing

`firstTokenMs` is the number of milliseconds from the request start to the first
non-empty output delta — visible text, reasoning, or a tool-call fragment. It is
optional because a clock with millisecond resolution cannot measure a first token
that arrives in the same millisecond as the request start, and a cancelled or
failed stream may produce no output delta at all.

The member exists so a reader can derive a decode window without guessing:
`durationMs - firstTokenMs` is the time spent producing output, and output tokens
divided by that window is the decode speed. **Absent is not zero.** A reader that
finds no `firstTokenMs` MUST leave TTFT and decode speed blank; using the whole
`durationMs` instead would silently include queueing and time-to-first-token in a
number labelled "decode".

The writer records the first delta of the attempt whose output the message
carries. A retry that began before any output resets the measurement, so the
number describes the visible answer rather than an abandoned attempt.

> **Provenance note (2026-11-26).** Sections 4.0.13 onward and §5-§11 of this file
> were lost by an editing accident and reconstructed from `events-v1.zh.md`, which was
> undamaged. Code fences, headings and table rows were restored from the translation
> and match it byte for byte; the English prose in those sections is a faithful
> re-render rather than the original wording. `check-translations.cjs` and
> `cargo test -p h-agent-core --test contract` both pass. Treat the rules and the
> payload tables as authoritative (they were reproduced exactly); treat the sentence
> shapes from §5 onward as paraphrase.

### 4.0.21 `session/start.approve`

`approve` is optional text naming the approval mode the session began under. The
values this tree writes are `never`, `web` and `always`; a reader that does not
know a value MUST leave the mode blank rather than guessing a looser one.

The member records a decision, not a live switch. It is folded once from
`session/start`; a change afterwards is its own `session/approve` row (§4.0.22),
folded in order after it, and a later change of the process flag does not rewrite
history. **Absent means the log did not record one**, and the process that starts
the next turn decides. A reader MUST NOT read absence as `always` or as `never`:
both would claim a decision nobody wrote down.

The HTTP server only accepts a mode the process exposed at startup, so a create
can narrow the `--approve` flag but never widen it — and the same list bounds
every `session/approve` row written on its own. A permission preset (§4.0.23)
bundles the approval knob with a sandbox knob; when it widens the sandbox it
requires an explicit confirmation, and that confirmation is what authorises the
wider value. A process that starts with a stricter flag than an old log records
runs that session at the stricter cap until a new permission decision is written.

### 4.0.22 `session/approve`

`session/start.approve` says how a session began; `session/approve` says it
changed. The row exists so a restart cannot resurrect the old mode: the runner
folds the latest value before every turn and rebuilds its resident host when it
differs, exactly as it does for `workbench/switch`.

| member | type | when |
|     |     |     |
| `approve` | string | the mode now in force; non-empty, one of the values this process exposes at startup (`never`, `web`, `always` here) |
| `from` | string | optional; the mode in force before this row, absent when the log recorded none |
| `idempotencyKey` | string | optional; the key that makes this append replayable |

Three rules:

1. **The last row wins.** A fold reads `session/start.approve` and then every
   `session/approve` in `seq` order. An empty value is not a mode and is ignored
   rather than erasing the decision already in force; a value a reader does not
   know is surfaced as "not recorded", never guessed as a looser mode.
2. **A row records the decision that was made.** A writer may only name a mode
   the process exposed at startup — the same list `POST /create` accepts — unless
   it is writing the approval half of a permission preset (§4.0.23), whose wider
   value has already passed the explicit confirmation gate. Within that list the
   direction is free: a session may tighten to `never` and later return to `web`
   while the process still allows it.
3. **It is log-only and applies from the next turn.** Like `file/write`, the row
   never enters model history: the model must not receive "the approval mode
   changed" as an instruction. A turn in flight keeps the approver it started
   with — a mid-step change would let one tool call be judged by two policies —
   and the next turn is built under the new mode.

### 4.0.23 `sandbox/mode`

`session/start.sandbox` says which containment a session began under;
`sandbox/mode` says it changed. The row exists for the same reason as
`session/approve`: the runner folds the latest value before every turn, rebuilds
its resident host when it differs, and installs the enforcer for that mode on
the next turn's tool set. A restart cannot resurrect the old containment.

| member | type | when |
|     |     |     |
| `sandbox` | string | the mode now in force; non-empty (`read-only`, `workspace-write`, `full-access` here) |
| `from` | string | optional; the mode in force before this row, absent when the log recorded none |
| `preset` | string | optional; the permission preset that produced this change (`read-only`, `workspace-write`, `danger-full-access`, …) |
| `confirm` | bool | optional; true when the change passed the risk gate that Full access requires |
| `idempotencyKey` | string | optional; the key that makes this append replayable |

Four rules:

1. **The last row wins.** A fold reads `session/start.sandbox` and then every
   `sandbox/mode` in `seq` order. An empty value names no containment and is
   ignored rather than erasing the mode in force; a value a reader does not know
   is surfaced as "not recorded", never guessed as the loosest mode.
2. **Full access requires an explicit confirmation.** A preset that enters the
   no-sandbox state — in this tree `danger-full-access` — is written only after the
   caller answered the risk gate with `confirm: true`. The route refuses it
   without that answer (`400`), so no stray request can quietly grant full access.
   Moving between `read-only` and `workspace-write` needs no confirmation, and
   neither does tightening.
3. **The preset writes both knobs, in order.** A switch appends `sandbox/mode`
   first and `session/approve` second, and only for knobs whose value actually
   changed. A selection that changes neither appends nothing and answers `200`.
   One `idempotencyKey` covers both rows.
4. **It is log-only and applies from the next turn.** Like `file/write`, the row
   never enters model history: the model must not receive "the sandbox changed"
   as an instruction. A turn in flight keeps the containment it started with;
   the next turn is built under the new mode.

### 4.0.24 `feedback/record`

An operator's verdict on one assistant message, written by the HTTP feedback
route (§4.91 of `api.md`). It is an operator note, not model history: no turn
starts, and the agent loop never reads the row.

| member | type | when |
|     |     |     |
| `targetSeq` | number | seq of the `assistant/message` row being rated; must exist and be an assistant row |
| `rating` | string | `like` or `dislike`; no other word is written |
| `note` | string | optional free text, at most the command cap |
| `idempotencyKey` | string | optional; the key that makes this append replayable |

1. **The target is a message, not a turn.** A like names the exact assistant row,
   so a later answer does not inherit an earlier verdict.
2. **The row is not model input.** It is for the operator and for later analysis;
   a rebuild of the next prompt must not include it.
3. **A replay appends once.** The same `idempotencyKey` returns the first row's
   seq and writes nothing; reusing the key for another act is refused.

### 4.0.25 `assistant/message` and `assistant/attempt`: timed stream records

`stream` is an optional array on both rows. It is the provider stream as it
arrived, compressed into runs: every fragment's arrival time, not only the
concatenated answer. The successful attempt writes it on `assistant/message`; a
failed attempt writes what it managed to receive on `assistant/attempt`. An
absent member means the writer received no timed fragment; an empty array says
the same thing and is never written.

| record type | members | meaning |
|     |     |     |
| `text-chunks` | `time0`, `index`, `dt`, `texts` | consecutive visible-text deltas |
| `reasoning-chunks` | `time0`, `index`, `dt`, `texts` | consecutive reasoning deltas |
| `tool-call-chunks` | `time0`, `index`, `dt`, `id`, `name`, `args` | consecutive argument fragments of one tool call |
| `tool-call-delta` | `time`, `index`, `id`, `name`, `argumentsDelta` | a tool-call fragment that could not form a run (empty id or name) |
| `usage` | `time`, `usage` | provider usage as it arrived (§3) |
| `finish` | `time`, `stopReason` | the provider's stop reason as it arrived |

1. **A run reconstructs every boundary.** For a `text-chunks` or
   `reasoning-chunks` run, `texts.len() == dt.len() + 1`; fragment `i` arrived at
   `time0 + sum(dt[0..i])`. `tool-call-chunks` has the same shape over `args`.
   A reader MUST NOT use the concatenation alone when the timing is what it
   needs.
2. **A run only continues while the kind continues.** A reasoning delta breaks a
   text run, and a different tool call id, index or name starts a new run. Raw
   records cover usage, the finish reason, and fragments that have no run form.
3. **The member is evidence, not history.** A rebuild of the next prompt uses
   `text`, `reasoning` and the tool calls, exactly as before this member existed.
   A reader that does not know a record type MUST leave it unrendered; it never
   rejects the row because the stream grew a variant.
4. **The timing is the writer's clock, not wall time.** `time0` and `dt` are
   milliseconds on the same clock that produced `durationMs` and `firstTokenMs`.
   They order fragments within one attempt; they do not order events across
   attempts or sessions.

### 4.0.26 `image/offload`

One image the loop withheld from a request because the request's image budget
was exhausted. The source record keeps its bytes: this row is the fact that the
model did **not** see that part, not a deletion.

| member | type | when |
|     |     |     |
| `seq` | number | seq of the `user/message` or `tool/result` row that owns the image |
| `part` | number | zero-based index of the image inside that record's parts list |
| `mediaType` | string | the image's media type, copied from the part |
| `bytes` | number | decoded byte length of the image part |
| `reason` | string | `image_budget`; no other word is written today |

1. **Newest images win.** A request over budget drops the oldest image first,
   then the next oldest, until both the image count and byte caps fit. The byte
   cap is measured in **what the request carries**, which is base64: every
   dialect this tree speaks inlines images as base64 text, so the same image
   costs `ceil(bytes / 3) * 4` on the wire. A cap expressed in decoded bytes
   would let a request grow a third past the route limit it was chosen to fit.
   An image that alone exceeds the byte cap is dropped too; no provider is sent
   bytes it already said it cannot take. `bytes` in this row stays the decoded
   length, because that is the fact about the source record.
2. **The model is told, not lied to.** Each dropped part is replaced by a text
   marker naming its `seq`, `part`, media type and byte count. The model can ask
   to re-read the source instead of assuming the image was empty.
3. **A row is written once per part.** A replay reads the existing rows and
   renders the same markers; it never appends a second row for the same
   `(seq, part)` and never sends the image again.
4. **The source stays addressable.** Because the original record is untouched,
   a reader can still find the image and a tool can still read it from its blob
   or path. Offloading changes one request, not the log.

### 4.0.27 `run_script`: the calls a script made

A `run_script` call runs a JavaScript program whose statements are tool calls.
Every one of those calls is a real tool call: it goes through the same policy,
approval and bounding as a handwritten one, and it is written down as its own
`tool/call` + `tool/result` pair. An inner call with no row did not happen, and a
restart that lost those rows would report a script that did work as one that did
nothing.

| member | type | when |
|     |     |     |
| `parent` | string | on both rows of an inner call: the `callId` of the `run_script` call whose script made it |

1. **The pair is complete and adjacent.** The loop writes the child's `tool/call`
   immediately followed by its `tool/result`, then the next child, and only then
   the script's own `tool/result`. A reader never sees a child call without its
   result waiting somewhere later in the log.
2. **The tool does not write these rows.** The tool returns them in
   `script result.meta.scriptCalls`; the loop is still the only writer (§5). A
   hook cannot forge or erase the key — it is control state, like `meta.conclude`.
3. **A child is not a model message.** The child rows carry a `callId` no
   assistant message declared, so history projection drops them: the model sees
   the script's result, not a second conversation it never had.
4. **`parent` is additive.** A row without it is an ordinary top-level call;
   readers that do not know the member read the log exactly as before.

### 4.0.28 `session/titled`: a title the model proposed

A label the model offered for the whole session, asked for once after a
completed turn. It is a **guess**, and the contract keeps it apart from
`session/renamed` (§4.0.18), which is someone deciding.

| member | type | when |
|     |     |     |
| `title` | string | always; non-empty, at most 60 Unicode characters |
| `model` | string | when the writer knows which model was asked |
| `usage` | object | when the provider reported usage for the call (§3) |
| `from` | array of u64 | when the turn has rows to read; the seqs it was written from, in order |
| `revision` | u64 | when the writer supports title refresh; monotonically increasing per session |

1. **A rename outranks a title.** Resolution order is: the last `session/renamed`,
   then the last `session/titled`, then the first non-empty `user/message` text.
   Readers resolve it in one place; a projection that folded a title into
   `renamed_to` would erase who decided.
2. **One call, no tools, no retries.** A second call for a label costs the same
   and can disagree with the first. A refusal writes no row at all: a session
   with no title is honest, a session with an empty one is not.
3. **The highest revision wins.** A `session/titled` row carries `revision`
   (incrementing per session); a row at or below the revision already folded is
   stale and ignored, so a slow refresh cannot overwrite a newer title. Rows
   without `revision` are legacy and keep last-write-wins while advancing the
   revision floor. A rename always outranks any generated title.
4. **Off by default.** A turn that spends a second request on a label is the
   operator's decision (`session.titles`), not the loop's. `session.titleRefresh`
   re-titles after every completed turn from all human prompts so far; a manual
   regeneration (`POST /api/sessions/{id}/title`) asks again until a rename
   exists (409) or there is nothing to title.
5. **It says what it read.** `from` names the seqs the title is a reading of:
   the turn's first `user/message` and the last `assistant/message` of that turn,
   in that order, with an absent member simply left out (a cancelled turn that
   never answered is a title over its prompt alone). A reader can then check the
   guess against its input instead of trusting it, and an imported log that
   carries no `from` is not reported as having read seq 0.
6. **The request is on the record too.** The label is a request like any other,
   so one `llm/call` row is written **before** it is sent, with
   `purpose: "turn-labels"`, `messages: 2`, and no tools. A session that spent a
   request on a label and got nothing back holds that row and no `session/titled`,
   which is the honest shape of "asked, answered nothing useful".

### 4.0.29 `turn/outline`: what the turn amounted to

Up to three lines the model wrote about one finished turn. It is **not** a
projection: `trace` already derives what happened from the rows, and this is the
model's own sentence about it. The two are allowed to disagree, and a reader can
tell them apart by the event type.

| member | type | when |
|     |     |     |
| `turn` | number | always; zero means "the row's own turn" |
| `points` | array of string | always; one to three non-empty lines |
| `model` | string | when the writer knows which model was asked |
| `usage` | object | when the provider reported usage for the call (§3) |

1. **A claim, labelled as one.** Nothing downstream may treat an outline as
   evidence: it describes a turn, it does not record it.
2. **The newest row for a turn is the one in force.** A second outline for the
   same turn replaces the first instead of appending a second opinion.
3. **A row with no points says nothing** and is refused by the writer; a reader
   counts such a row as skipped rather than storing an empty claim.
4. **Off by default**, together with `session/titled`: one extra model call per
   turn is a cost the operator opts into (`session.outlines`).

### 4.0.30 `user/message`: `quoteSeq`

| member | type | when |
|     |     |     |
| `quoteSeq` | number | when this message answers an earlier row |

1. **A reference, not a copy.** The member holds the `seq` of the row being
   answered. Pasting the quoted text into the payload would create a second,
   editable copy that could silently disagree with the row it names.
2. **Absent means "not a reply".** A message without `quoteSeq` is exactly the
   message this contract described before the member existed, so old logs and
   old readers are unaffected.
3. **The reader resolves it.** Whoever renders the message looks the seq up and
   prints the quotation; a writer records the reference and nothing else.
4. **An unknown seq is refused by whoever asked for it.** The CLI fails before
   the turn starts when `--quote` names no row with text, rather than sending an
   empty quotation the model cannot tell from a missing one.

### 4.0.31 `workflow/agent`: an agent a script started

| member | type | when |
|     |     |     |
| `parent` | string | always — the `run_script` call whose script started it |
| `index` | number | always — its position in the batch, 0 based |
| `name` | string | always — the label the script gave it |
| `ok` | bool | always — whether the agent finished its work |
| `ms` | number | when the runner timed it |
| `bytes` | number | when the runner knows how large the answer was |
| `note` | string | when the agent failed, or when the runner had something to say |

1. **One row per agent, not one per script.** A script that starts four agents
   writes four rows, so a reader can tell four children from one child with four
   times the work. `index` is what lets it pair a row with the spec the script
   wrote, in the order it wrote them.
2. **`parent` comes from the call, not the row.** The loop fills it from the
   `run_script` call it is recording, so a tool cannot claim a parent that is not
   the call it ran inside.
3. **`ok` is about the agent's work, not about the start.** An agent that ran and
   answered badly is `ok: false` with a `note`; an agent that never started is not
   a row at all — the tool refuses the call, and the script sees a JavaScript
   exception it may catch. That distinction is the whole reason the row exists.
4. **The row is written before the script's own `tool/result`**, because the
   agents ran first: a reader that follows `parent` from a child row reaches the
   call that started it last.
5. **No background.** An agent started here lives exactly as long as the tool
   call that started it. A script cannot ask for `background`, because nothing
   would be left to record it: the call would end and the child would keep
   running with no row in this log to say so. The alternative is `agents([...])`
   (a batch, synchronous join) or the `subagent` tool's own `background: true`,
   whose result returns as a next-turn message.

### 4.0.32 `workflow/run`: the script that started them

| member | type | when |
|     |     |     |
| `parent` | string | always — the `run_script` call |
| `agents` | number | always — how many agents it started |
| `failed` | number | always — how many came back not `ok` |
| `ok` | bool | always — whether all of them were `ok` |
| `ms` | number | when the tool timed the batch |
| `stopReason` | string | when the script bridge reported one — `completed`, `cancelled`, `timeout`, `error` or `limit` |
| `phases` | array of `{name, detail?}` | when the script called `phase(...)`; at most 128 entries, oldest kept |
| `logs` | array of `{level, message}` | when the script called `log(...)`; at most 128 entries, oldest kept |
| `droppedProgress` | number | when progress events beyond the 128 cap were dropped |

1. **One closing row, only when agents ran.** A script that started none writes
   neither this row nor a `workflow/agent`, so "no row" means "no orchestration"
   rather than "zero agents". A reader that wants a count takes `agents`.
2. **It is a summary and cannot disagree.** `failed` and `ok` are what the rows
   before it say; a reader that doubts them can fold the `workflow/agent` rows
   itself and get the same answer. The row exists so a client that only wants
   "did this script fan out" does not have to walk the children.
3. **Two rows, not four.** A script runs inside one tool call, so "the batch
   started" and "the batch ended" would land at the same instant with the same
   facts; this contract writes only what it can tell apart — each agent's row, and
   one row for the batch.
4. **Script progress is additive.** `stopReason`, `phases`, `logs` and
   `droppedProgress` are optional members introduced by the PTC script bridge;
   older logs omit them and a reader that does not know them ignores them. The
   same information is on the tool result's `meta.scriptRun` even when no agent
   started, because the tool row is where a script without fan-out is described.

### 4.0.33 `system/message`: the prompt a run actually used

`session/system` names the prompt the session was created with, and it stays
true. This row is the exception: a run that was handed a different body
(`Agent::run_with_system`, which is how a host rebuilt against another workbench
passes its prompt) records that body here, once, with the `turn` that used it.

| member | type | when |
|     |     |     |
| `message` | string | always — the body, clipped to 128 KiB |
| `bytes` | number | always — the body's length before clipping |
| `truncated` | bool | always — whether the clip dropped anything |

1. **Per run, not a rewrite.** The session's prompt is whatever `session/system`
   says; this row describes one run. A later run without an override uses the
   configured body again, and no row is written for it.
2. **Once per distinct body, per process.** A host that passes the same body
   every turn would otherwise write a row per turn saying nothing changed. After
   a restart the first run with an override writes one row that repeats a body
   the log already holds — a true statement about that run, not a correction.
3. **Clipped like `session/system`, and it says so.** The cap is the same 128 KiB
   and the same reason: one accidental megabyte must not become one event.

### 4.0.34 `developer/message`: the tools that came and went

`request/header` already answers *that* the tool set moved (`reason: "change"`).
This row answers *how*, so a reader does not have to diff two header rows.

| member | type | when |
|     |     |     |
| `added` | array of string | always — names that entered, in request order |
| `removed` | array of string | always — names that left, in the previous set's order |

1. **Only on a change.** Written in the same step as the `request/header` whose
   reason is `change`, and only when at least one list is non-empty. `initial`
   and `resume` are not changes: the first request of a turn introduced the whole
   set, and nothing left.
2. **It is a record, not an injected message.** This build's request shape has
   four roles (system, user, assistant, tool) and no developer role, so nothing
   here is sent to the model. The model is told by the `tools` array it receives
   on every request; the row exists so a person reading the log can say which
   tool appeared without comparing two JSON arrays by eye.
3. **Both lists are the difference, not the state.** They are empty when the set
   is the same. A reader that wants the set in force takes it from the header row
   of the same step, which lists every name it sent.

### 4.0.35 `model/selection`: the session now runs another model

`session/start` names the model the session was born with, and
`request/header` names one per request. Neither is the boundary. A resident host
can be rebuilt against another model between turns (the web admin switch), and
this row is that moment, written once rather than once per turn.

| member | type | when |
|     |     |     |
| `model` | string | always — the model now in force |
| `from` | string | when the session recorded a model to leave |

1. **Session-scoped: `turn` and `step` are absent.** Which model a session runs
   is not a property of a turn, so the row carries no turn number, exactly like
   `session/approve` and `sandbox/mode`.
2. **Once per distinct change.** The row is written by the first turn that finds
   the model different from the one the projection holds, and the projection
   folds this row back into the snapshot, so the rest of that model's turns write
   nothing.
3. **`session/start` is not amended.** The birth model and the current model are
   two facts; folding this row forward is what makes a snapshot answer "what runs
   now" without erasing "what it ran first".

### 4.0.36 `plan/mode`: planning instead of doing

Plan mode narrows what the model is offered (the writing tools are withheld) and
refuses a call it makes anyway. It was held in memory only, so a replay could not
tell a read-only turn from one that was allowed to write.

| member | type | when |
|     |     |     |
| `active` | bool | always — whether planning is in force |
| `from` | bool \| null | always — the value being left; null when none was recorded |

1. **Session-scoped: `turn` and `step` are absent.** The mode is read once at a
   turn boundary and outlives the turn, exactly like `session/approve` and
   `sandbox/mode`. The row is written *before* that turn's `turn/start`, so
   ordering — not a member — is what ties the mode to the turn it governed.
2. **Written on a move, and on the way out.** A session that never entered plan
   mode writes nothing (`None` is not `Some(false)`); turning it off after a
   recorded `true` must be written, or the log goes on claiming a read-only
   session.
3. **`null` is a fact, not a hole.** `from: null` says "the log had no earlier
   value", which is why the member is present rather than omitted: a reader can
   distinguish a first switch from a switch back.

## 5. Append only, never rewrite

1. Records are **only appended**, at the end, one line each. An existing record is
   never edited, reordered, renumbered or deleted.
2. State is derived from the log; it is never written back into it. A correction is a
   **new event**, not an edit.
3. Compaction appends a `compaction/summary` event describing an earlier batch of `seq`
   values. It does not remove them.
4. `seq` values are dense for the whole life of a log. If a log appears to have a gap,
   that is corruption: report it, do not renumber.
5. The **only** non-append write allowed is truncating a torn tail back to the last
   complete record during recovery (§8). It never deletes a complete record.

A writer MUST `fsync` before reporting success, or else state the durability window it
accepts. `H-Agent` fsyncs on every append by default, with an opt-out (`SyncEvery`,
`NoFsync`) used only by benchmarks and tests.

### 5.1 Compaction (`compaction/summary`)

Compaction shortens what a reader renders without touching what the log holds. It
appends **one** event and nothing else:

```json
{"summary":"turns 1 2: the agent read a.txt and answered.","replaces":{"from":2,"to":13},"regions":[{"from":2,"to":7,"turns":[1,1],"events":6,"tools":2,"failed":false,"open":false}],"meta":{"model":"m","usage":{"inputTokens":120,"outputTokens":18}}}
```

  `summary` is non-empty text. The old range now reads as what it was said to be.
  `replaces.from` and `replaces.to` are inclusive `seq` values naming the range the
  summary stands in for. It is descriptive: it **never** authorises deleting or editing
  those records, and a full replay of the log still sees them.

  `meta` is optional accounting metadata for the one summarizer call: `model` names
  the model that wrote the text, and `usage` is the provider-reported usage object
  already defined in §3. An absent `usage` means the provider did not report it,
  never zero. `meta` is an object when present and is never mixed into `summary`;
  readers that do not know it keep the row as an opaque, still-readable summary.

  `regions` is optional and is a bounded map of what the range held: `from`/`to`
  are inclusive `seq` values inside `replaces`, `turns` is the `[first, last]` turn
  the band covers (`0` for events recorded before any turn opened), `events` and
  `tools` count the events and `tool/call` events in the band, `failed` is true
  when the band holds an `error` event or a `turn/end` whose `reason` is `error`,
  `cancelled` or `interrupted`, and `open` is true when the band has no `turn/end`
  at all. Consecutive turns are merged into at most twelve bands, so the member's
  size is a constant, not a function of the session's length. It is descriptive
  only: a reader that ignores it loses the map, never the summary.

**What may be replaced.** A writer choosing a range must satisfy all of the following:

1. **Turns are atomic.** A turn runs from `turn/start` to `turn/end`; a range must not
   end inside a turn. A log that starts mid-turn (the tail of a longer session) is read
   as "the first event naming a turn opens it", and a `turn/end` with no `turn/start` is
   a single-event turn, exactly as the projection synthesises it.
2. **Calls and results are atomic.** A `tool/call` and its matching `tool/result` are one
   unit. If the result falls outside the chosen cut, the cut moves back to before the
   call: a result whose call was summarised away is unusable.
3. **A replaced range is never replaced again.** Selection starts after the last
   `compaction/summary` event, so summaries do not nest and no `seq` is described twice.
4. **The recent tail stays as it is.** The last few turns (two by default) are never
   included, so the model always sees the living edge of the conversation in full.
5. **Nothing to fold is not an error.** A very short log, or one whose tool pairing
   glues every early turn to the retained tail, produces nothing.

**What the writer refuses.** A plan whose range overlaps one an earlier summary already
replaced, a range naming a `seq` that is not in the log, or an empty summary is refused
with a typed error and **appends no bytes**, so a retry after fixing the plan cannot
write twice. A successful compaction appends exactly one record, and the dense `seq`
sequence continues without a break (§3).

**How a reader renders it.** For a summary that carries a readable `replaces` range,
the messages whose `seq` falls in that inclusive range are hidden and one summary
message is inserted where the first hidden message sat. Messages before and after the
range stay visible, including the recent tail the planner kept verbatim and any prompt
appended after the range. A summary without a readable range is an older record that
starts a new visible beginning: only that summary and the events appended after it are
rendered. Cumulative counters do **not** reset: `turns`, `steps`, tool calls and token
totals still describe the whole session, because compaction hides messages, it does not
undo work that was done. A reader that needs to know exactly which range a summary
replaced reads `replaces`; a reader that ignores compaction entirely still loads the
log, it just renders more messages.

## 6. Forward compatibility: unknown types and unknown members

An old reader must survive a log written by a newer writer. Therefore:

1. **Unknown `type` values MUST be accepted** and preserved. A reader that understands
   only part of the catalogue keeps the event as an opaque record: it still counts
   toward `seq` density, still participates in ordering, and is still returned by
   replay. It MUST NOT be dropped and MUST NOT become an error.
2. **Unknown members in `payload` MUST be accepted** and MUST survive a decode/encode
   round trip. If an implementation re-encodes an event whose payload it does not fully
   understand, the unknown members must still be there with the same values. (Payloads
   travel as raw JSON rather than being remodelled through a narrower struct.)
3. **Unknown members in the envelope** (siblings of `v`/`seq`/…) MUST NOT cause an
   error, but MAY be dropped on re-encode. The v1 envelope is a closed set for a
   writer, so a future envelope member is treated as a version change (§9) rather than
   an incremental tweak.
4. **Unknown values for known members** (say a new `stopReason`) MUST NOT be rejected
   by the store or the reader. Interpretation lives in the projection: an
   unrecognised value is carried through and rendered generically.
5. Nothing in v1 validates a payload schema, so "unknown field" and "a field this
   version does not know yet" are indistinguishable inside a payload — and that is the
   point.

Two conformance cases pin this: `ok_unknown_event_type` (a `future/...` type that must
round-trip) and `ok_unknown_payload_fields` (extra payload members that must survive).
`ok_unknown_envelope_member` asserts only that an unknown envelope member is not an
error, because dropping those is allowed.

## 7. Versioning policy

  `v` declares the envelope version of **one record**, not of the file. Mixed versions
  are invalid: a log is v1 from start to end. If a writer must change something a v1
  reader cannot handle, it bumps `v` and starts a new log version (or migrates by
  writing a new file).
  **Incremental changes do not bump `v`:** new event types, new payload members, new
  enumerations of payload values, and new `reason`/`status` strings.
  **Breaking changes bump `v`:** changing the type or meaning of a member, removing or
  renaming a member, making an optional member required, changing what `seq` means,
  changing `ts` units or the id format, or adding a new envelope member (§6.3).
  A reader that meets a record with `v != 1` MUST fail closed: refuse the record with
  `unsupported event version`, do not guess, do not partially apply it.
  Event **types** are versioned by their `namespace` (`tool/call` in v1 stays compatible
  forever; a redesigned variant is `tool/call2`, or hides behind a `v` bump).
  `H-Agent` itself is still pre-1.0 (`0.0.0 dev`); the **event format is not** — v1 has
  been frozen since the M0 conformance suite, and format changes after that follow the
  rules above.

> Implementation status: **done** (M0). `internal/session.Open` refuses a log as soon as
> an unsupported-version record appears anywhere in it, answering
> `session.ErrUnsupportedVersion` (`"session: event log uses an unsupported format
> version"`) and leaving the file byte-for-byte unchanged — no truncation, and therefore
> no append after a foreign prefix. For the same reason `ReadFrom` re-checks `v` on
> every record. Tests: `TestRefusesUnsupportedVersion`,
> `TestRefusesVersionUpgradeMidLog`, in `internal/session/version_test.go`.
>
> Note that recovery uses a **cheap envelope check** (`seq`, `id`, `session`, `type`,
> `ts`) rather than the full `validate()` above: validating every payload would rescan
> the whole file on open, and the 10k-event budget cannot afford that (measured 102 ms
> for 39 MB / 10k events against a 300 ms budget). Payload legality is therefore
> enforced on write and on `ReadFrom`, not during recovery.

## 8. Torn-tail guarantee

A crash can leave the last line incomplete: no `\n`, or JSON cut mid-value. That is an
expected failure, not corruption, and it is recoverable.

**Reader rule (recovery).** Keep the longest **prefix** of complete, valid records:

  Walk the file record by record, splitting on `\n`.
  A record with no terminating `\n` is incomplete: stop, it is not part of the prefix.
  (Even if its bytes happen to be valid JSON.)
  A record that fails to parse or violates any invariant in §3 is invalid: stop; it
  and everything after it are not part of the prefix.
  Blank lines are skipped and do not end the scan.
  Everything before the stop point is still readable in order, with unchanged `seq`.

**Writer rule (recover, then append).** After computing the prefix, the writer MAY
truncate the file to exactly the byte offset where the last kept record ends, then
append new records with `seq = lastKeptSeq + 1`. This is the only non-append write
allowed. If it does not truncate, it MUST ignore (and never read back) the garbage tail,
and the next append must still leave the file parseable — in practice, that means
truncating.

The guarantee an implementation must provide:

1. A torn final record never makes earlier records unreadable.
2. Recovery never renumbers or deletes a complete record.
3. After recovery the log is valid again and appending continues from `lastSeq + 1`.
4. A torn **middle** record cannot be recovered by this rule (it is corruption, not a
   crash artefact); the prefix before it is still readable and the tail is lost. A
   writer MUST NOT quietly paper over that gap.
5. Recovery is idempotent: running it twice yields the same prefix and the same file
   size.

Fixture: `tests/fixtures/events/v1/torn final line.jsonl` — six complete records
followed by a seventh truncated mid-JSON with no trailing newline. Opening it with
`session.Open` must yield six events (`seq` 1..6), truncate the file to those six
records, and let the next append produce `seq` 7.

Fixture discipline (enforced by the runner): every other fixture ends its final record
with a newline. A fixture whose tail is meant to be dropped must tear **mid-value**
(invalid JSON), because a real crash does not stop neatly at a value boundary — a
dropped but valid JSON tail would mean a missing newline, and the runner fails rather
than silently dropping that fixture's last event.

## 9. Reading a log: reference algorithm

```text
read_log(path)  > list<Event>:
    events = []
    offset = 0                      # byte offset of the next record
    for each chunk split by b'\n' in file(path):
        if chunk is not terminated by b'\n':      # torn tail
            break
        text = chunk without trailing '\r'
        if text is blank: offset += len(chunk)+1; continue
        rec = parse_json(text)                    # error  > stop (invalid JSON)
        if rec is not object                       # error  > stop (envelope)
            stop("does not match the v1 envelope")
        e = decode_envelope(rec)                   # missing/mistyped members
        validate(e)                                # v, id, ts, session, type
        if e.seq != len(events)+1: stop("not dense")
        if e.id in seen_ids: stop("duplicate event id")
        events.append(e); seen_ids.add(e.id)
        offset += len(chunk)+1
    return events, offset
```

`v != 1` stops the read with `unsupported event version` (§7). Duplicate detection uses
the set of ids already accepted **in this log**, not a global set.

Appending:

```text
append(store, session_id, type, payload)  > Event:
    e.seq  = store.last_seq + 1
    e.v    = 1
    e.id   = 32 random lowercase hex chars      # 128 bits, CSPRNG
    e.ts   = now() in Unix milliseconds
    e.session = session_id
    validate(e)
    write(json_dumps(e) + "\n")                # one line, LF
    fsync()                                    # per durability policy
    store.last_seq = e.seq
```

## 10. What v1 deliberately leaves out

  No signatures, checksums or encryption: the log is local state, protected by
  filesystem permissions.
  No per-record compression, no binary framing, no length prefixes.
  No schema registry or payload validation (see §4).
  No log rotation: one session, one file, for the session's whole life.
  No cross-session ordering: `seq` is per log, and `ts` is the only
  cross-session clue — and it is not monotonic across processes.

All of these are increments for later: a checksum can be a new envelope member behind
a `v` bump, and a payload schema registry needs no format change at all.

## 11. The conformance suite

  `tests/conformance/cases/events/*.json` — one case per file. Adding a case must
  never require changing Go code.
  `tests/fixtures/events/v1/*.jsonl` — realistic whole logs, including a torn
  tail.
  `tests/conformance/conformance_test.go` in the retired Go tree — the runner (written
  in Go, but it only uses the public session API; a port in another language is the
  intended use).

Case-file schema (a closed schema: an unknown member is a test failure, so a typo is
reported loudly):

| member | type | required | meaning |
|     |     |     |     |
| `name` | string | yes | must equal the file stem. |
| `description` | string | yes | why this case exists (≥ 10 characters). |
| `lines` | array | yes | the input log. An **object** element is compacted into one JSONL line; a **string** element is used verbatim as a raw line (for malformed input, e.g. a truncated fragment). |
| `expect` | `"ok"` \| `"error"` | yes | whether the input log must be accepted. |
| `errorContains` | string | iff `expect == "error"` | a substring the diagnostic must contain (§3's table). |
| `canonical` | array | no | the required re-encoded form, one element per accepted event. Compared as **parsed JSON**, so key order and whitespace do not matter. Omitted when the contract does not pin the re-encoded form. |

For every `ok` case the runner also asserts: each line decodes into an envelope, `v == 1`,
`seq` is dense from 1, `id` is non-empty and unique, `ts > 0`, `session` and `type` are
non-empty; and decode → encode → decode is a fixed point with equal payload bytes (after
JSON normalisation). For every `error` case it asserts the failure message contains
`errorContains`.

A reimplementation passes when, for every case, it reproduces the accept/reject decision,
the `canonical` bytes (as parsed JSON), and the §8 fixture behaviour.
