<!--
Porting note (Rust tree). This document was frozen while the Go implementation
was the reference, so its code samples are Go. The behaviour it pins — the event
envelope, the CLI surface, the HTTP/WS API, the crate surfaces — is what the Rust
crates implement, and the language-neutral conformance corpora under
tests/conformance/cases/ are what proves it. Read Go signatures as history:
the Rust signatures live in the crates' README.md files.
-->
# H-Agent CLI contract

> 中文全文：[cli.zh.md](cli.zh.md)（命令行契约的完整翻译）。英文原文是规范；两者冲突时以本文件为准，并回去修译文。

> **中文导读。** 这份契约管一件事：`h-agent` 这个二进制的命令行面——哪些命令存在、每个命令输出什么、
> 退出码是什么。它**逐字**约束输出，因为脚本和 agent 会按字节比对。
>
> 怎么读：§1 是调用模型（`h-agent [命令] [参数]`、`--flag` 可以后置、`--` 结束选项）；
> §2 是**今天存在的**命令，一条一节，给用法、输出、退出码；§3 是保留但**没实现**的名字
> （写了也不许出现在 `help` 里）；§4 给实现者的兼容说明；§5–§10 是几个子命令族的细节。
>
> 几个术语：**usage 文本**指 `h-agent help` 打出的那段，它被测试逐字节比对；
> **退出码** 0 成功、1 失败、2 用法错误——三者都是契约的一部分；
> **`--json`** 出现时输出稳定的键集而不是给人看的排版，脚本应该只用这种形态。
>
> 改动时必须同步两处：① `crates/cli/src/lib.rs` 的 `USAGE` 常量——
> `crates/cli/tests/cli/observability.rs` 的 `usage_is_byte_equal_to_the_frozen_contract` 会逐字节比对它；
> ② 本文对应的那一节。只改代码不改本文，或者只改本文不改代码，都会红。

Status: **normative for the commands that exist today**, as implemented by the
Rust binary at version `1.0.1`. Anything not in [§2](#2-commands-that-exist-today)
is not part of the CLI.

Everything below was verified by running the built binary; the exact byte
sequences are reproduced from that run. Exit codes are part of the contract: a
reimplementation that prints the right text but returns the wrong code is
non-conforming.

---

## 1. Invocation model

```text
agent <command> [flags]
```

- Exactly one command per invocation. One command has a subcommand:
  `h-agent session fork` (§2.6). Everything else is a leaf.
- Global flags come after the command (`h-agent doctor --json`), never before it.
  A command's own flags and its positional arguments may appear in either
  order, because `cmd/forge/flags.go` moves flags ahead of positionals before
  `flag` parses them (§2.3 "Prompt"). `--` still ends flag parsing.
- Output goes to **stdout** unless a rule below says stderr. `h-agent chat` splits
  the two: the answer is stdout, diagnostics are stderr (§2.3).
- `h-agent` never prompts for input of its own accord. Two invocations read stdin:
  `h-agent chat` with no prompt argument, which reads it to EOF (§2.3), and
  `h-agent chat --approve=prompt`, which reads one line per tool approval
  (§2.3, "Tools and approvals").
  Every other command ignores stdin and never blocks waiting for input.
- Version string: `1.0.1` (from the workspace package version). Commit: the
  short git SHA injected by the release build (`H_AGENT_BUILD_COMMIT`), or
  `unknown` for a working-tree build. Both are printed; the version follows the
  source tree, the release commit is stamped at build time.

### Exit codes

| Code | Name | When |
| --- | --- | --- |
| `0` | success | Command completed. Includes `--version`, `help`, `doctor` where no check has status `fail`, and a `chat` turn that ended `completed`. |
| `1` | failure | `doctor` completed but at least one check reported `fail`; also used when the config path cannot be determined. For `chat`: the turn could not run or ended in `error` (§2.3), plus the three ways a `--resume`/`--fork` can be refused — the session id does not exist, the log has a turn waiting for an approval, or another process holds the session (§2.3 "Resume and fork"). Not a crash. |
| `2` | usage error | Unknown command, unknown flag, flag parse failure, invalid `--session`, `--resume` or `--fork`, `--resume` together with `--fork`, `--resume` together with `--session`, empty prompt, unknown `--approve` value, `--no-tools` together with a non-default `--approve`, `--approve=prompt` with a stdin that is not a terminal, an unknown `--sandbox` value, an unknown `--workbench` value, `--ssh` without `--ssh-workspace` (or the reverse), `--ssh` with a `--sandbox` other than `full-access`, an invalid SSH target or remote workspace, `--ssh-port` outside `1..65535` or without `--ssh`, `--ssh-identity` without `--ssh`, `--ssh-fs` without `--ssh`/`--ssh-workspace`, `--ssh-sandbox` without `--ssh`/`--ssh-workspace`, and `h-agent web --approve=prompt` (the web approver is `web`, not a terminal). Always accompanied by a message on stderr. |
| `130` | cancelled | `h-agent chat` interrupted by Ctrl+C. The turn is closed in the log with reason `cancelled` before the process exits (§2.3). |

Any exit code outside this table (including a Go panic's `2` from the runtime) is
a bug, not contract. `h-agent` does not use exit code `1` for "unknown command".

---

## 2. Commands that exist today

| Command | Aliases | Output | Exit |
| --- | --- | --- | --- |
| `h-agent --version` | `-v`, `version` | one version line on stdout | `0` |
| `h-agent chat [flags] [prompt]` | `h-agent "<prompt>"` | streamed answer on stdout, diagnostics on stderr | `0`, `1`, `2` or `130` |
| `h-agent web [flags]` | — | `serving <baseURL>` and `session=…` on stderr, plus a credential handoff: an interactive terminal gets `open <url with token>`, a redirected stderr gets `open-url-file <path>` to a 0600 file instead — and the UI in the browser it opens | `0`, `1`, `2` or `130` |
| `h-agent daemon <command>` | — | `start`, `stop`, `status`; one human line (or one JSON object) on stdout, diagnostics on stderr | `0`, `1` or `2` |
| `h-agent session list [--json] [--no-index]` | — | columns (`id`, `updated`, `status`, `title`) or a JSON array on stdout | `0`, `1` or `2` |
| `h-agent session show <id> [--json]` | — | a projection summary, or one JSON object with `snapshot`, on stdout | `0`, `1` or `2` |
| `h-agent session format <id> [--json]` | — | the log's version, event count and per-class counts, or one JSON object, on stdout; read-only | `0`, `1` or `2` |
| `h-agent session migrate <old-dir> [flags]` | — | alias for `import`: one new session id and path, or one JSON object | `0`, `1` or `2` |
| `h-agent session export <id> [--out <path>]` | — | raw JSONL on stdout, or the `--out` file (stdout stays empty) | `0`, `1` or `2` |
| `h-agent session fork <parentId> [flags]` | — | the new session id (or one JSON object) on stdout, diagnostics on stderr | `0`, `1` or `2` |
| `h-agent session archive <sessionId> [flags]` | — | one sentence (or one JSON object) on stdout, diagnostics on stderr | `0`, `1` or `2` |
| `h-agent config get [key] [--json]` | — | the effective value, or the whole effective config, on stdout | `0`, `1` or `2` |
| `h-agent config set <key> <value>` | — | one `key = value` line on stdout, diagnostics on stderr | `0`, `1` or `2` |
| `h-agent trace <sessionId> [flags]` | — | a summary and timeline (or one JSON object) on stdout | `0`, `1` or `2` |
| `h-agent eval [flags]` | — | one line per task, or one JSON object, on stdout | `0`, `1` or `2` |
| `h-agent verify [flags]` | — | one line per command, or one JSON object, on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent pr [flags]` | — | a Markdown PR draft or one JSON object on stdout; diagnostics on stderr; `--publish` also pushes a branch and creates the GitHub pull request | `0`, `1` or `2` |
| `h-agent github <command>` | — | credential status, CI/PR state on stdout, or a saved/removed/rerun confirmation; the token itself is never printed | `0`, `1` or `2` |
| `h-agent index [flags]` | — | stats, hits or JSON on stdout | `0`, `1` or `2` |
| `h-agent memory <command>` | — | live entries, an appended entry/forget row, or a compact/purge plan/report on stdout | `0`, `1` or `2` |
| `h-agent cost [flags]` | — | a token/cost report, or one JSON object, on stdout; unreadable logs on stderr | `0`, `1` or `2` |
| `h-agent goal <command>` | — | the goal id, a status block, or JSON on stdout | `0`, `1` or `2` |
| `h-agent schedule <command>` | — | a task id, a table, occurrences or JSON on stdout | `0`, `1` or `2` |
| `h-agent job daemon [flags]` | — | a daemon startup line or JSON on stdout; request logs go to stderr | `0`, `1` or `2` |
| `h-agent job ensure [flags]` | — | a daemon reuse/start line or JSON on stdout | `0`, `1` or `2` |
| `h-agent job rerun <id> [flags]` | — | a job submission line or JSON on stdout | `0`, `1` or `2` |
| `h-agent job kill <id> [flags]` | — | a kill request line or JSON on stdout | `0`, `1` or `2` |
| `h-agent job stop [flags]` | — | a stopped line or JSON on stdout | `0`, `1` or `2` |
| `h-agent job prune [flags]` | — | a prune summary or JSON on stdout | `0`, `1` or `2` |
| `h-agent plugin <command>` | — | a generated skeleton, a manifest listing, a handshake, tool output, a doctor report or an import summary on stdout | `0`, `1` or `2` |
| `h-agent source <command>` | — | staging/verification/promotion status or a rollback summary on stdout | `0`, `1` or `2` |
| `h-agent expert <command>` | — | a roster table, one prompt, or JSON on stdout | `0`, `1` or `2` |
| `h-agent skill <command>` | — | a skill table, one skill body, or JSON on stdout | `0`, `1` or `2` |
| `h-agent subagent <command>` | — | children of a session, the tree below one, name resolution, timing, resume, interrupt, backends, or the worker | `0`, `1` or `2` |
| `h-agent team <command>` | — | team listings, a worker report, or a board description on stdout | `0`, `1` or `2` |
| `h-agent market <command>` | — | installed bundles, search hits, an install or rollback result, or drift on stdout | `0`, `1` or `2` |
| `h-agent office <command>` | — | a document summary, a write report, or JSON on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent connector <command>` | — | installed connectors, a check result, or the connector's own output on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent share <command>` | — | a share link (view or chat), the share list, or a revoke result on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent forge <command>` | `--json` (list/refresh) | bound PR/MR rows, a bind/refresh result, or a remove result on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent voice <file>` | `--json`, `--provider <id>`, `--language <hint>` | the transcript on stdout (or JSON with `--json`); diagnostics on stderr | `0`, `1` or `2` |
| `h-agent voice --status` | `--json` | selected and available STT/TTS providers, preferences, and preparation state | `0` |
| `h-agent voice --speak <text>` | `--out <wav>`, `--provider <id>`, `--voice <id>`, `--json` | writes a mono PCM16 WAV to `--out`; JSON summary with `--json` | `0`, `1` or `2` |
| `h-agent sdk [flags]` | `--workspace`, `--data-dir`, `--model`, `--mode` | one JSON-RPC 2.0 frame per line on stdout and nothing else; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent auth <command>` | — | a login URL/code, a status line, or a logout confirmation on stdout; browser login profiles print only metadata (never cookie values); diagnostics on stderr | `0`, `1` or `2` |
| `h-agent mcp <command>` | — | an authorization URL, a status block, or a logout confirmation on stdout; diagnostics on stderr | `0`, `1` or `2` |
| `h-agent help` | `-h`, `--help`, no arguments at all | usage text on stdout | `0` |
| `h-agent doctor` | — | human-readable check report on stdout | `0` or `1` |
| `h-agent doctor --json` | — | JSON report on stdout | `0` or `1` |
| `h-agent doctor --prune-profiles` | — | Deletes legacy Windows AppContainer profiles created by older builds, then reports what happened | `0` or `1` |
| `h-agent doctor --fix` | — | Reports what it repaired, then reports the post-repair checks | `0` or `1` |
| `h-agent update [flags]` / `h-agent update patch <old> <new> <out>` / `h-agent update auto <status\|enable\|disable\|run>` | `--json`, `--url`, `--timeout`, `--proxy`, `--install`, `--asset`, `--patch`, `--sha256`, `--pubkey`, `--signature`, `--target`, `--rollback`; `auto` adds `--interval-hours`, `--install` | one human status line or one JSON object on stdout; diagnostics on stderr; read-only unless `--install`/`--rollback` or `auto enable`/`disable` scheduler registration | `0`, `1` or `2` |

`h-agent session` has five implemented subcommands today: `list`, `show`, `export`,
`fork` and `archive`. `resume` is not a subcommand: resuming is
`h-agent chat --resume <id>` (§2.3), because a resume is a chat turn on an existing
log, not a separate operation.

`--version` is a fast path: it does not touch the config file, the data
directory, the workspace or the network, so it works in a broken environment.

### 2.1 `h-agent --version`

stdout, exactly one line:

```text
h-agent 1.0.1 (unknown) windows/amd64 rustc 1.100.1 (20ddd0171 2026-11-25)
```

Format: `h-agent {version} ({commit}) {os}/{arch} {rustVersion}` followed by
`\n`. `{rustVersion}` is the Rust compiler version the binary was built with;
a reimplementation should print its own runtime version in that slot, or
`unknown` if it has none. Nothing is written to stderr.
Exit `0`.

### 2.2 `h-agent help`

`h-agent` with no arguments, `h-agent help`, `h-agent -h` and `h-agent --help` all print
the same text to **stdout** and exit `0`. The text is:

```text
h-agent — an agent harness

usage:
  h-agent --version              print version (fast path, no config)
  h-agent chat [flags] [prompt]  run one turn and stream the answer to stdout
  h-agent "<prompt>"             shorthand for h-agent chat
  h-agent web [flags]            serve the browser UI on loopback
  h-agent daemon <command>       start, stop or inspect a resident host
  h-agent session <command>      operate on a session log without running a turn
  h-agent config <command>       read or write one config key
  h-agent trace <sessionId>      summarize one session log for debugging
  h-agent cost [flags]           aggregate tokens and optional cost across sessions
  h-agent cache probe [flags]    measure the prompt-cache TTL of a line (spends tokens)
  h-agent auth <command>         log in via OAuth or save a browser/email login (login|status|logout|browser|email)
  h-agent mcp <command>          log in to an HTTP MCP server (login|status|logout)
  h-agent eval [flags]           run the deterministic agent-loop eval
  h-agent verify [flags]         run the repository's declared verify commands
  h-agent pr [flags]             render a PR draft from a session log
  h-agent github <command>       save, remove or inspect a GitHub token; read CI/PR state and rerun a workflow
  h-agent index [flags]          rebuild or query the search index
  h-agent memory <command>       list, forget, compact, or purge the memory notebook
  h-agent goal <command>         record, inspect or close a goal
  h-agent schedule <command>     record recurring prompts and run the ones due
  h-agent job daemon [flags]     run the background-job host for a workspace
  h-agent job ensure [flags]     start or reuse the background-job host for a workspace
  h-agent job rerun <id> [flags] rerun a terminal or orphaned job as a new job
  h-agent job kill <id> [flags]  ask the owner or daemon to cancel one job
  h-agent job stop [flags]       ask that host to stop and wait for it
  h-agent job prune [flags]      remove terminal or orphaned job records
  h-agent plugin <command>       inspect the installed plugin set
  h-agent expert <command>       list or show the expert roster
  h-agent skill <command>        list or show the skills the model was offered
  h-agent subagent <command>     list, walk, resume, stop, or run a child
  h-agent team <command>         list teams, or run one over a shared board
  h-agent market <command>       install or remove plugin bundles
  h-agent office <command>       read or write Office documents natively
  h-agent connector <command>    install, inspect or run third-party CLI connectors
  h-agent share <command>        create, list or revoke share links (view or chat)
  h-agent forge <command>        bind and refresh GitHub/GitLab PR and MR state
  h-agent voice <command> [flags]  transcribe, inspect or synthesize speech
  h-agent sdk [flags]            serve the stdio JSON-RPC 2.0 embedding API
  h-agent doctor [flags]         check the environment
  h-agent update [flags]         check, install or roll back a release
  h-agent help                   this message

docs: docs/README.md
```

Exactly: the first line uses an em dash (U+2014), there is a blank line after it,
twenty-four two-space-indented command lines padded so descriptions start in the same
column, a blank line, then the `docs:` line. The block ends with a single `\n`.
Nothing is written to stderr, and no config or filesystem access happens.

`crates/cli/tests/cli/observability.rs` pins this text byte-for-byte against the constant the
binary prints, so the two cannot drift: adding a command means editing the
constant, this block and that test in one change.

### 2.3 `h-agent chat [flags] [prompt]`

Runs one agent turn against the workspace and streams the model's answer to
stdout. `h-agent "<prompt>"` is a shorthand for the same command (§2.5 explains
when a first argument is a prompt instead of a mistyped subcommand).

```text
$ h-agent chat "summarize internal/session"
The session package owns the append-only event log…
h-agent chat: model=gpt-4o-mini sandbox=workspace-write tools=21 approve=never
h-agent chat: session=20260101-120000-a1b2c3
h-agent chat: log=C:\Users\Administrator\.h-agent\sessions\20260101-120000-a1b2c3.jsonl
h-agent chat: turn=1 steps=1 reason=completed usage in=812 out=233 total=1045
```

The stdout/stderr split is contract:

- **stdout** carries the assistant text and nothing else. Fragments are written
  as they arrive, so the answer streams; there is no newline per fragment. If
  the turn produced text that does not end with `\n`, exactly one `\n` is
  appended after the last fragment so the shell prompt starts on a fresh line. A
  turn that failed after emitting partial text keeps that text and gets the
  newline before the diagnosis. Tool output never reaches stdout: a tool's
  `fs_read` result, a `shell` command's stdout and an approval question are
  diagnostics, not answers.
- **stderr** carries every diagnostic, one line each, all prefixed
  `h-agent chat: `. When `--ssh` is given, `remote shell on <target> at <workspace>; the fs.* tools still use the local workspace` comes first (with `--ssh-fs` the sentence ends `fs_* tools operate on that host`). In order: `model={id} sandbox={mode} tools={n} approve={mode}`,
  `session=`, `log=`, then — only when stderr is a terminal and `--json` is absent —
  `budget: elapsed every 15s, checkpoint at 60s, landing at 120s (advisory; nothing is cancelled)`,
  then `turn={n} steps={n} reason={r} usage in={n} out={n} total={n}`, then a one-line
  failure diagnosis when the turn failed, then an `error category=… code=… retryable=… next=…`
  line for each runtime `error` event of the turn, then — only when a tool call was
  refused because `--approve=never` left nobody to ask — one hint line naming the tool
  and target and pointing at `--approve=prompt` / `--approve=always`. The summary line is printed for
  every turn that started, including failures and Ctrl+C. A long interactive turn also
  prints `h-agent chat: elapsed=15s turn=… step=… tool=…` every 15 seconds,
  `h-agent chat: CHECKPOINT elapsed=60s …` once, and `h-agent chat: LANDING elapsed=120s …`
  once; the checkpoint and the landing notice are advisory and never cancel a call. The
  final line reports both:
  `h-agent chat: elapsed=…s total checkpoint=yes|no landing=yes|no`. Approvals asked and
  answered under `--approve=prompt` also go to stderr,
  each followed by `h-agent chat: approval: allow`, `h-agent chat: approval: allow (session)`,
  or `h-agent chat: approval: deny`.
- `h-agent chat "q" > answer.txt` therefore captures only the answer, and
  `2> err.txt` captures only the diagnostics (plus any tool or approval text).

`usage` counts tokens summed over the turn: `in` is prompt tokens, `out` is
completion tokens, `total` is their sum (cache tokens are not included).

#### Prompt

- Positional arguments after the flags are joined with single spaces:
  `h-agent chat --model m fix the bug` has prompt `fix the bug`. Flags may come
  **before or after** the prompt: `cmd/forge/flags.go` (`reorderFlags`) moves
  flags ahead of the positionals before `flag` parses them, keeping each
  value-flag next to its value and honouring a `--` terminator (everything after
  `--` stays prompt text, even if it starts with `-`). The value-flags it knows
  are `--model`, `--session`, `--resume`, `--fork`, `--system`, `--workbench`,
  `--approve`, `--sandbox`, `--ssh`, `--ssh-workspace` and `--daemon`; an unknown flag is still an error wherever it
  appears.
- With no positional argument, stdin is read to EOF and trailing `\r`/`\n` are
  removed: `echo hi | h-agent chat` and `h-agent chat < prompt.txt` both work. This
  and the approval questions of `--approve=prompt` are the only paths on which
  `h-agent` reads stdin.
- An empty or whitespace-only prompt is a usage error: exit `2`, stderr
  `h-agent chat: empty prompt: pass it as an argument or pipe it on stdin`, and no
  session file is created.
- `-h` / `--help` anywhere before `--` prints this command's usage text
  (`usage: h-agent chat [flags] [prompt]` …) to stdout and exits `0`.

#### Flags

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--model` | string | config `model` | Model id sent to the provider as-is. With neither flag nor config: exit `1`, `h-agent chat: no model configured: …`, before any network call. |
| `--session` | string | generated | Session id, which is also the log file name. Must match `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`; otherwise exit `2`, `h-agent chat: invalid --session "…": …`, decided before the config, stdin or any file access. An existing id appends to that session's log. |
| `--system` | string | empty | Extra instructions for this turn, appended to the workbench prompt below a `---` rule. The composed prompt is sent as the first model message and recorded in `session/start` (`system`, clipped, with `systemTruncated` and `systemBytes` when it had to be cut). With an empty workbench prompt and no `--system` there is no system message at all. |
| `--workbench` | string | `general` | Capability pack this session runs under: it supplies the system prompt and filters the tool registry (`docs/decisions/15-workbenches.md`). The pack recorded in the log wins over this flag, so `--resume` keeps a pack that was switched through the API. An unknown slug is a usage error: exit `2`, `h-agent chat: unknown --workbench "…": this build offers general, chat, coding, writing, ptc`. A pack naming a tool this build does not provide, or a log naming a pack this build does not offer, exits `1` before the turn. |
| `--approve` | string enum | `never` | Consent for tool calls the sandbox policy marks as `ask`: `never` (deny, nobody is asked), `always` (allow every call, recorded as `flag:--approve=always`), `prompt` (ask on stderr, read one line from stdin). Any other value is a usage error: exit `2`, `h-agent chat: invalid --approve "…": use never, always or prompt`. |
| `--no-tools` | bool | `false` | Start the session with no tools at all: the request advertises none ("Tools and approvals", below). Combining it with any `--approve` value other than `never` is a usage error, exit `2`. |
| `--json` | bool | `false` | Write one report object on stdout instead of streaming (below). Diagnostics still go to stderr. |
| `--resume <id>` | string | — | Continue the existing session `<id>` instead of starting a new one: the next turn number is one greater than the highest turn in the log, and the model sees the prior conversation. Refused (exit `1`) for an unknown id, a log waiting for an approval, or a session another process is writing. Mutually exclusive with `--fork` and `--session`. |
| `--continue` | bool | `false` | Resume the newest session whose `session/start.workspace` names the current working directory. The lookup reads only the first record of each `sessions/*.jsonl`; malformed logs and logs from other trees are skipped. No match is exit `1`: `h-agent chat: --continue found no session in this workspace`. Mutually exclusive with `--session`, `--resume` and `--fork`. |
| `--retry-last` | bool | `false` | Re-run the last turn when it ended in `error`, was `cancelled`, was `interrupted`, or is still open; requires `--resume` or `--continue`, takes no prompt, and is mutually exclusive with `--goal`, `--fork` and `--session`. The prompt is the last user message of that turn. The new turn keeps its own number and records `attempt` (one more than the retried turn) and `retryOf`; the failed turn is never edited. An open turn is first closed as `interrupted`, the same rule used by `--resume`, then retried. A completed turn, or a turn with no user message, is refused with exit `1` before any model call. |
| `--cache-friendly` | bool | `false` | Cache-hygiene preset: it skips the compaction pass like `--no-compact`, and before the first request it compares the current `systemFingerprint` / `toolsFingerprint` with the newest `request/context` row of the session, printing `h-agent chat: cache: prefix unchanged (…)` or `h-agent chat: cache: prefix drift: …`. It does not choose or continue a session — pair it with `--continue` or `--resume` for that — does not change the provider's declared cache mode, and sends no extra requests. |
| `--daemon <url\|auto>` | string | — | Run the turn on an existing `h-agent web` host instead of building a local host. `auto` means `http://127.0.0.1:8420`; only an `http://` URL naming `127.0.0.1` or `localhost` is accepted. The token is read from `<dataDir>/token`, so a missing token or host exits `1`. The session and its log live on the host; this process opens no local log and takes no local session lock. `--model` selects the model only when a new host session is created; an existing session keeps its model, and `--model` with `--resume`, `--session` or `--continue` is a usage error. `--session` must name a session that already exists on the host, because the host assigns ids to new sessions. `--approve`, `--workbench` and `--json` are also honored. `--approve=never` puts the session under `never`; `prompt` and `always` use the host's `web` mode — `prompt` asks on stderr and needs a terminal, `always` answers allow without asking. `Ctrl+C` sends a cancel request to the host and exits `130`. `--goal`, `--fork`, `--retry-last`, `--system`, `--no-tools`, `--sandbox`, every `--ssh*` flag, `--max-steps`, `--max-rounds`, `--no-compact` and `--cache-friendly` are usage errors, because the host fixed those when it started. |
| `--fork <id>` | string | — | Copy the session `<id>` up to its last `turn/end` into a new session and run the turn there; the parent log is never modified. `--session` names the copy (default: a generated id). Mutually exclusive with `--resume`. |
| `--sandbox` | string enum | config `sandbox` | Containment mode for this process: `read-only`, `workspace-write` or `full-access`. Any other value is a usage error: exit `2`, `h-agent chat: invalid --sandbox "…": use read-only, workspace-write or full-access`, decided before any file access. A mode this host cannot enforce exits `1` before the turn with `sandbox: mode "…" cannot be enforced on this host: …`. A mode that is only partly enforced prints one warning line (§2.8). |
| `--ssh <target>` | string | — | Send `shell` commands to an OpenSSH destination (`user@host` or an alias from `~/.ssh/config`) instead of starting them locally. Requires `--ssh-workspace` and `--sandbox full-access`: the remote process is outside H-Agent's local sandbox, so a contained mode would overstate what is enforced (exit `2`). OpenSSH runs with `BatchMode=yes` and `StrictHostKeyChecking=yes`; a missing host key or key is an error, never a prompt. By default `fs_*`, `read_image`, `read_media` and `read_pdf` still use the local workspace. Before the first turn, a two-way marker probe under `.h-agent` checks that both sides see the same tree; a mismatch exits `1` rather than pretending the trees are shared. Both sides must be writable: a read-only remote tree exits `1` with `remote workspace is not writable` and is not supported. With `--ssh-fs` the five `fs_*` tools operate on the remote host instead; see that row. |
| `--ssh-workspace <dir>` | string | — | Absolute POSIX directory on the SSH host where each command runs (`cd <dir> && /bin/sh -lc <command>`). Must be given together with `--ssh`; without `--ssh-fs`, the remote tree must be the same live, writable tree as the local workspace by a shared mount or an operator-managed bidirectional sync. A one-time clone or a one-way sync is not enough. |
| `--ssh-port <n>` | integer | `~/.ssh/config` | Non-default OpenSSH port, `1..65535`; requires `--ssh` and `--ssh-workspace`. OpenSSH receives `-p <n>`. |
| `--ssh-identity <path>` | string | `~/.ssh/config` | Identity file for OpenSSH (`-i <path>`); requires `--ssh` and `--ssh-workspace`. The path is read by OpenSSH, not by H-Agent. |
| `--ssh-fs` | bool | `false` | Move `fs_read`, `fs_write`, `fs_edit`, `fs_glob` and `fs_grep` onto the `--ssh-workspace` host instead of the local workspace. For `chat`, this is the whole `fs_*` set; for `web`, it additionally moves the browser file tree, open/save/revert, diff, search, terminal and the delivered-files panel's open action onto the same remote tree. The remote set also includes `read_image` (8 MiB, image parts, history re-read over SSH), `read_media` (same container parser over remote edges; `attach` up to 8 MiB; no `frames`/`transcript`), `environment` (reads the remote `.h-agent/environment.json`), `verify` (reads that manifest and runs the declared commands on the same host), `present` (checks a remote regular file and records `host:/workspace/...` plus `remote {target, workspace}` in the local manifest), `worktree` (remote `git worktree add/list/remove`; the checkout is entered with `shell`, because `fs_*` stay rooted at the remote workspace), and `browser_check` when the host has Node 22 plus Chromium: the helper, request and screenshot stay on the remote host and the report carries `remoteTarget`/`screenshotRemotePath`; otherwise the tool is absent and the startup notes say why. `read_pdf` and `video_understand` are local-only and are not registered in this mode, so there is no remote PDF reader or remote video frame/transcript reader; the remote `read_media` reads the file edges and can `attach` a whole file up to 8 MiB, but does not run `frames` or `transcript`, so there is no remote ffmpeg/ASR. Requires `--ssh`, `--ssh-workspace` and `--sandbox full-access`. In this mode the local `fs_*`, `read_image`, `read_media`, `read_pdf`, `environment` and `present` are not registered for `chat` (the remote `read_media` replaces the local one); `shell` is the remote escape hatch. The startup probe checks only that the remote workspace is writable (`check_remote_workspace`), not that a local tree is shared. A missing or unwritable remote workspace exits `1` with `remote workspace ... is not writable`. |
| `--ssh-sandbox` | bool | `false` | Ask for a real remote command sandbox, separate from `--sandbox` (which must still be `full-access` because it governs local tools). Probes the SSH host for `bubblewrap` and runs each `shell` command under `bwrap --ro-bind / / --bind <workspace> <workspace> --tmpfs /tmp --dev /dev --proc /proc --unshare-pid --die-with-parent --new-session`, with `HOME=<workspace>/.h-agent/sandbox-home` and `TMPDIR=/tmp`. A command deadline becomes a remote `/usr/bin/timeout -k 2 <seconds>`; the local SSH deadline is three seconds later only as a disconnected-client backstop. `remoteSandbox:"bubblewrap"` and `remoteSandboxFilesystem`/`remoteSandboxProcessTree` are recorded in tool meta. If the probe fails, `shell` returns `remote_sandbox_unavailable` and does not start the command; it never silently falls back to the unconfined remote account. Requires `--ssh` and `--ssh-workspace`. It does not isolate the network and does not constrain the browser terminal or the `fs_*` path checks. |
| `--no-compact` | bool | `false` | Skip the compaction pass that runs before the turn (§2.3 "Compaction"). |

Both `-flag` and `--flag` spellings are accepted (`flag` package). An undefined
flag prints the `flag` package error and a short flag listing to stderr and exits
`2`.

The generated session id is `YYYYMMDD-HHMMSS-xxxxxx`: local time formatted
`20060102-150405`, a hyphen, then six lowercase hex digits from three random
bytes. Two runs in the same second differ. The log path is
`<dataDir>/sessions/<id>.jsonl`, where `<dataDir>` comes from the config
(default: `$H_AGENT_HOME`, else `~/.h-agent`) — the path printed on stderr.

Every turn appends to that log, which follows [`events-v1`](events-v1.md):
`turn/start` … `turn/end` with `reason` equal to the value reported on stderr,
and the assistant text in `assistant/message`. The log is append-only;
`h-agent chat` never rewrites or deletes it.

#### Resume and fork

Both flags start a turn against a log that already exists. Neither needs a new
code path in the agent: a turn always rebuilds its history from the log, so
continuing is the ordinary path with an older file.

`--resume <id>` opens `<dataDir>/sessions/<id>.jsonl` and continues it. The first
turn appended is the highest turn in the log plus one, and the request carries the
prior conversation. Recovery is part of the contract, because a killed process is
the normal reason to resume:

- A torn final record — a crash in the middle of `write` — is dropped: the file is
  truncated back to its last complete record, and stderr says
  `h-agent chat: recovered session <id>: dropped <n> bytes of a torn final record`.
  Every byte before that point is untouched.
- A `turn/start` with no `turn/end` (the process died mid-turn) is closed by
  appending repair records: a failed `tool/result` for every unanswered call
  (`ok=false`, `code="abandoned"`), a `step/end` for every open step, and a
  `turn/end` with `reason="interrupted"`. Each carries `"synthetic": true`; this
  is a corrective event, never a rewrite. The next turn is then the one after
  it. Older logs may carry `reason="cancelled"` and `cancelledBy="cli:recovery"`
  for the same situation; both mean the host died with the turn open. stderr
  says `h-agent chat: recovered session <id>: closed turn <n>, which a dead process left open`.
  No model output is invented: an assistant message that was never written stays
  absent, and the synthetic result says the real tool outcome is unknown.

#### Compaction

Before the turn starts, `h-agent chat` runs one compaction pass over the log
(`session.CompactLog`) when a provider is configured and the log holds at least
200 events (`compactMinEvents`; below that floor nothing is planned). It appends
at most one `compaction/summary` event ([`events-v1`](events-v1.md) §5.1) and
never rewrites a record. When the log has a summary span afterwards, stderr says
`h-agent chat: compacted <n> events into a summary`, or
`h-agent chat: compaction skipped: <err>` when the pass returned an error. A skip
is not a turn failure and does not change the exit code. `--no-compact` skips
the pass entirely, and so does a run with no provider configured. `h-agent web`
does not compact.

`--resume` refuses rather than interleaves two writers into one log. Each of these
exits `1` and creates, truncates or appends nothing:

| Situation | stderr | What the operator does |
| --- | --- | --- |
| `<id>.jsonl` does not exist | `h-agent chat: no such session "<id>": <path> does not exist` | Check the id, or start a new session. |
| the newest turn is waiting for an approval | ``h-agent chat: session "<id>" is waiting for approval "<approvalId>": answer it in `h-agent web`, or continue from a copy that stops before that turn with `h-agent chat --fork <id>` `` | Answer it in the web UI, or fork past it. |
| `<id>.lock` names a live pid | `h-agent chat: session is being written by another process: pid <n> is writing session "<id>": let that turn finish (or stop that process), then retry` | Wait for that turn, or stop that process. |

The lock is a sidecar file `<dataDir>/sessions/<id>.lock` holding the writer's
pid, created with `O_CREATE|O_EXCL` and removed when the turn ends. A lock whose
pid is dead, unparsable or this very process is stale and is taken over. It is
advisory: it covers `h-agent chat --resume` against another `h-agent chat --resume`,
not against `h-agent web`, whose turns live in the server's memory — a live web turn
looks like a stale lock to a separate CLI process. Nothing else in the data
directory is touched, and the lock is not part of the log.

`--fork <id>` writes a **new** session whose log is a verbatim copy of the
parent's events up to a cut, then runs the turn there. The cut defaults to the
parent's last `turn/end`; when a caller cuts inside a turn, the child closes the
inherited tail with the same synthetic repair records described above before it
runs the turn. Copied records keep their envelope and payloads; only the
`session` field is rewritten to the new id, `seq` is renumbered from `1`, and
the head record gains `forkedFrom`, `forkedAtSeq` and `forkedAt`
([`events-v1`](events-v1.md) §4.1). The parent log is read-only for the whole
operation: its bytes are identical afterwards, and a fork never truncates the
parent's torn tail.

`--fork` refuses (exit `1`, nothing created) a parent that does not exist or a
`--session` id whose log already exists — a copy never overwrites a log, so pick
another id. `h-agent chat --fork` also prints
`h-agent chat: forked <parent> at seq <n> into session <new> (<events> events)` on
stderr before the turn's own lines.

#### Tools and approvals

`h-agent chat` builds the tool pipeline and advertises it on every model call. The
workspace is the process's current directory, resolved with `os.Getwd` before
the session log is opened; if that fails the command exits `1` with
`h-agent chat: working directory: …` rather than falling back to an empty path.
The same value is passed to the agent (recorded in `session/start`) and to the
tool executor.

Twenty-seven tools are registered locally no matter what: the six file/process tools
(`fs_read`, `fs_write`, `fs_edit`, `fs_apply_patch`, `fs_glob`, `fs_grep`),
`read_image`, `read_pdf`, `read_media`, `video_understand`, `data_inspect`, `data_query`, `chart`,
`office_read`, `office_write`, `office_edit`, `office_merge`, `office_split`, `shell`, `todo_write`, `progress`,
`environment`, `verify`, `present`, `worktree`, `checkpoint`, `repo_map`. `job` joins when an enforcer is supplied, because a
background command must not become a second way to run unconfined; `session_trace`
and the three context tools join when a session log is supplied; `browser_check`
and `browser_session` join when this machine has Node 22 plus Edge/Chrome/Chromium;
`lsp` joins when `lsp.servers` has at least one usable server; `transcribe` joins when
`H_AGENT_ASR_CMD` is set to a non-empty local ASR command; `image_gen` joins when
`H_AGENT_IMAGE_CMD` is set to a non-empty local image command; `email` joins when
`H_AGENT_EMAIL_ADDRESS`, `H_AGENT_EMAIL_PASSWORD` and at least one of
`H_AGENT_EMAIL_IMAP_HOST` / `H_AGENT_EMAIL_SMTP_HOST` are set (optional
`H_AGENT_EMAIL_IMAP_SECURITY` / `H_AGENT_EMAIL_SMTP_SECURITY` `implicit` default,
`starttls`, or explicit `none` plaintext; ports default 993/465 for implicit,
143/587 for starttls and 143/25 for none, with
`H_AGENT_EMAIL_IMAP_PORT` / `H_AGENT_EMAIL_SMTP_PORT` overriding; optional
`H_AGENT_EMAIL_CA_FILE` adds a readable PEM bundle; it is network-only and stays
registered under `--ssh-fs`); `pty` joins only on
Windows and Unix under `full-access`. Under `--ssh-fs` the unconditional set has different
membership: the five remote `fs_*` tools, remote `read_image`, remote `read_media`, `environment`,
`verify`, `present`, `progress`, `worktree`, `shell` and `todo_write`; `verify` reads the
remote manifest and runs the declared commands on the same host; `browser_check` joins only when
the SSH host probes positive for Node 22 and `/usr/bin/google-chrome`, and the
startup notes say why when it does not. `checkpoint`, `repo_map`, `lsp`,
`browser_session`, `pty`, and local `read_media`/`read_pdf`/`video_understand` do not join that set;
`data_inspect`, `data_query`, `chart` and the five `office_*` tools are local
only, so they are absent as well; `job` is absent too, because there is no local enforcer for it. The remote `worktree` creates a checkout under
the remote `.h-agent/worktrees/<name>`; `fs_*` stay rooted at the remote workspace,
so the model enters the checkout with `shell`. The remote `present` still
appends to the local data directory's manifest; its recorded path is
`host:/workspace/...`, with `remote {target, workspace}` so the delivered-files
panel can open it through the same remote file surface.

The pipeline then adds whatever the M5 bridges and the configured platform
capabilities contribute. `tools={n}` on stderr is the count of everything in the
registry, bridges included, so it grows with configuration; the advertised tool
list, not a memorised number, is the authority on what this turn can do.

- four more on any surface that writes a session log — which is `h-agent chat`
  and `h-agent web`: `session_trace` reads the same append-only log, while
  `compress`, `decompress`, and `search_context` answer questions about the log
  being written and never edit it (§4.0.3 of [`events-v1`](events-v1.md)). A
  caller that hands wiring no log gets none of them, because a block is an
  address into a specific log and a tool that cannot resolve one is a trap;

- `browser_check` and `browser_session` when this machine has Node 22 and
  Edge/Chrome/Chromium. The tools are absent otherwise: their runtime is a
  platform capability, and a tool that can only fail would be a trap the model
  keeps falling into;
- `lsp` when `lsp.servers` has at least one server whose command exists; a
  missing command means that server is skipped, not a tool that fails every call;
- `pty` on Windows and Unix under `full-access` only. A confined mode has no enforcer that
  can install restrictions around a ConPTY `CreateProcessW` or a Unix fork/exec pty, so it
  gets no terminal rather than an unconfined one with a misleading label;

- one tool per MCP tool, named `mcp__<server>__<tool>` with `_` escaped to `__`
  and `.` to `_dot_` (§5 of [`m5-surface`](m5-surface.md)), policy `ask` in every
  mode;
- `skill` when `skills.roots` yields at least one usable `SKILL.md`;
- `subagent` when `subagent.maxDepth` is greater than zero;
- `web_fetch` when a network client could be built, and `web_search` as well when
  `search.endpoint` is set or `search.provider` is `duckduckgo`/`bing` (§2.5);
  `research` (search + fetch → cited Markdown report) registers together with
  `web_search`, since it orchestrates that endpoint;
- `present` always, because every command has a data directory to log a
  presented file in;
- one tool per plugin tool, named `<plugin>.<tool>`, when `plugins.enabled` lists
  a plugin that loads; policy `ask` in every mode;
- `expert` when the expert roster holds at least one summonable expert;
- `team` when `team.maxParallel` is greater than zero and the roster holds a
  team; policy `ask` in every mode, because every worker it starts spends money.

A capability that cannot be built is an **absent** tool, not one that fails: the
model reads the tool list and knows what this turn can do. A bad `caFile` costs
`web_fetch` and `web_search` and writes one warning to stderr.

`--json` `tools` is the sorted name list of everything advertised, bridges
included. A misconfigured MCP server or skill root is never fatal: that bridge
contributes nothing and writes one warning to stderr. The table below is the
policy for the twenty-seven unconditional tools, the sandbox-gated `job`, the four
that ride on a session log, the conditional platform tools, and the `skill`
and `subagent` bridges.

| Tool | Sandbox policy `read-only` | `workspace-write` | `full-access` |
| --- | --- | --- | --- |
| `fs_read`, `fs_glob`, `fs_grep`, `data_inspect`, `data_query`, `read_image`, `read_pdf`, `read_media`, `video_understand`, `office_read`, `repo_map` | allow | allow | allow |
| `environment` | allow | allow | allow |
| `fs_write`, `fs_edit`, `fs_apply_patch` | deny | allow inside the workspace | allow |
| `chart`, `office_write`, `office_edit`, `office_merge`, `office_split` | deny | allow inside the workspace | allow |
| `checkpoint` | deny | allow | allow |
| `todo_write` | deny | allow | allow |
| `progress` | allow | allow | allow |
| `shell` | deny | allow inside the workspace | allow |
| `job` | deny | allow inside the workspace | allow |
| `verify` | **ask** | allow inside the workspace | allow |
| `browser_check`, `browser_session` | **ask** | **ask** | allow |
| `lsp` | **ask** | **ask** | allow |
| `transcribe` | **ask** | **ask** | allow |
| `image_gen` | deny | **ask** | allow |
| `email` | **ask** | **ask** | **ask** |
| `pty` | deny | deny | allow |
| `worktree` | deny | **ask** | allow |
| `present` | allow | allow | allow |
| `compress`, `decompress`, `search_context`, `session_trace` | allow | allow | allow |
| `skill` | allow | allow | allow |
| `subagent` | **ask** | **ask** | **ask** |
| `web_fetch`, `web_search`, `research` | **ask** | **ask** | allow |
| anything not listed | deny | deny | allow |

`read_media` is `allow` for container metadata only. When the call asks for
`frames` or `transcript`, both confined modes turn it into **ask**: those
actions start an operator-supplied ffmpeg or ASR command, which is a process,
not a file read. `read_image` follows the same split: a plain read is `allow`,
but `ocr: true` turns both confined modes into **ask** because it starts the
operator-supplied OCR command (default Tesseract); a malformed `lang` is rejected
with `bad_args` before any process starts. Missing OCR command or executable
returns `ocr_unavailable`; a non-zero exit, oversized output or non-TSV output
returns `ocr_failed`. `transcribe` starts its own operator-supplied ASR command,
so both confined modes turn it into **ask** the same way. It reads a local audio
path; the command comes from `H_AGENT_ASR_CMD` (template must contain `{input}`;
optional `{start}`/`{end}` receive the segment range in seconds). Long audio is
split into bounded segments, each invoked with its range, and the segment texts
are merged into a full transcript with per-segment start/end; temporary segment
files are removed after the call. A non-audio container (outside WAV/MP3/FLAC/OGG/MP4/MOV/M4A/AVI/MKV/WebM magic) is refused with `binary` before the engine starts; a
missing or unstartable command returns `asr_unavailable`; a non-zero exit,
timeout, oversized output or no usable text returns `asr_failed`. The transcript
is capped at 40000 characters and flagged `transcribedTruncated`; `meta` records
segment count, duration, engine, character count and the truncation flag. The
tool is absent when `H_AGENT_ASR_CMD` is unset, and it does not register under
`--ssh-fs`. `full-access` leaves them allowed like every other command.
`image_gen` is the image counterpart: it starts an operator-supplied local
command from `H_AGENT_IMAGE_CMD`, so `workspace-write` turns it into **ask**
while `read-only` denies it because it writes an output image. The template
must contain `{prompt}` and `{path}`; optional `{input}`, `{negative}`,
`{width}`, `{height}` and `{seed}` are filled when supplied or defaulted
(1024x1024, sides 64–4096). Editing passes `input`, requires the template to
contain `{input}`, and refuses non-image sources before the command starts.
The engine writes a temporary sibling file that is adopted only after it
sniffs as PNG/JPEG/WebP/GIF/BMP/TIFF/ICO and is at most 64 MiB; non-zero
exits, timeouts, oversized output and invalid bytes return `image_failed`, and
an existing target without `overwrite: true` returns `image_exists`. Missing
or malformed command returns `image_unavailable`. The tool is absent when
`H_AGENT_IMAGE_CMD` is unset and does not register under `--ssh-fs`.
`email` is a local IMAP/SMTP tool with actions `list`, `search`, `read`,
`send`, `draft`, `mark`, `move`, `delete`, and `attachment`. Credentials come only from the operator environment
(`H_AGENT_EMAIL_ADDRESS`, `H_AGENT_EMAIL_PASSWORD`, optional
`H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_IMAP_PORT` and
`H_AGENT_EMAIL_SMTP_HOST`/`H_AGENT_EMAIL_SMTP_PORT`) and never enter the schema
or arguments. `H_AGENT_EMAIL_IMAP_SECURITY` and `H_AGENT_EMAIL_SMTP_SECURITY`
choose `implicit` TLS (default, ports 993/465), explicit `starttls` (ports
143/587; IMAP `STARTTLS` before `LOGIN`, SMTP `STARTTLS` then a second `EHLO`),
or explicit `none` plaintext (ports 143/25; credentials cross the wire in clear,
only for trusted local/test servers). There is no silent plaintext fallback and
a server that does not advertise SMTP `STARTTLS` is rejected. Optional
`H_AGENT_EMAIL_CA_FILE` extends the public roots with a readable PEM bundle, and
an unreadable or empty bundle leaves the tool absent.
`list`/`search`/`read`/`attachment` use `EXAMINE` and `BODY.PEEK` so messages
stay unread, `read` decodes RFC 2047, multipart, base64 and quoted-printable
bodies and converts HTML to text (capped at 20000 characters), and lists
attachment names/types/sizes in output and `meta.attachments`. `search` accepts
an optional `query`: whitespace-separated terms are implicitly ANDed; bare words
and quoted phrases search `TEXT`; `from:`/`to:`/`subject:`/`body:`/`text:`
search those fields; `since:`/`before:` take strict `YYYY-MM-DD` dates;
`larger:`/`smaller:` take bytes or `K`/`M`/`G`; bare `seen`/`unseen`/`flagged`/
`unflagged` map to flags; a leading `-` negates a term with `NOT`. Bad syntax,
unknown fields, empty values, control characters, more than 512 characters or
more than 16 terms return `bad_args` before connecting; an empty query is
`UID SEARCH ALL`, non-ASCII criteria add `CHARSET UTF-8`, and `meta.criteria`
records the translated criteria. `send` accepts 1–20 unique addr-spec
recipients, a single-line subject (RFC 2047 UTF-8 when non-ASCII), body and
optional `html` up to 200000 bytes each with at least one non-empty for `send`
(HTML-only derives the plain fallback with `h_agent_net::to_text`), and optional
workspace-relative `attachments` (at most 10 files, 10 MiB each and 20 MiB
total, base64 with RFC 2231 UTF-8 `filename*`). HTML mail is emitted as
`multipart/alternative` (plain + HTML) or nested inside `multipart/mixed` when
attachments are present, and `meta.html` marks whether HTML was sent; SMTP uses
`AUTH PLAIN` when only PLAIN is advertised, otherwise `AUTH LOGIN`. `draft`
validates optional `to`/`subject`/`body`/`html`/`attachments` (at least one)
and `APPEND`s to default `Drafts` with `\Draft`; `mark` requires explicit
boolean `seen` and uses `SELECT` plus
`UID STORE <uid> ±FLAGS.SILENT (\Seen)`; `move` uses `SELECT` plus
`UID MOVE <uid> <target>`; `delete` uses `SELECT` plus
`UID STORE +FLAGS.SILENT (\Deleted)` and `UID EXPUNGE` (requires UIDPLUS);
`attachment` selects one attachment by case-insensitive `name` (optional when
there is exactly one) and saves it to workspace-relative `path`, rejecting
absolute paths, `..`, and symlink escapes, up to 10 MiB. Attachment names
support RFC 2231 `filename*` percent decoding. Missing or malformed
configuration returns `email_unavailable`; network, auth or protocol failures
return `email_failed`. Policy is **ask** in all three modes. Boundary: `none`
plaintext is explicit and only for trusted local/test servers; `move`/`delete`
require server `UID MOVE`/`UID EXPUNGE`, and IPv6 bracket hosts are not
supported; protocol state machines (including STARTTLS, explicit plaintext
loopback IMAP/SMTP, AUTH PLAIN, APPEND literal, query syntax and HTML/attachment
round trips) are tested over scripted streams, not a live TLS mailbox.
`video_understand` is the first-class video-evidence reader: it inspects a local
MP4/MOV, MKV/WebM, AVI, FLV, ASF/WMV or MPEG-TS container through the same parser as `read_media`, extracts up to 12 timestamped still
frames (default 4, `frames: 0` skips frames) via the operator's ffmpeg and returns them
as image parts, and optionally attaches the audio transcript through the same
`transcribe` engine. `transcript` defaults to on when the video has an audio track and
`H_AGENT_ASR_CMD` is configured; an explicit `transcript: true` with no audio track
returns `bad_args`, and a missing engine returns `asr_unavailable`; missing ffmpeg
returns `media_decoder_unavailable`, an audio-only file or bad bounds returns
`bad_args`, and a malformed container returns `media_malformed`. The base decision is
`allow` for metadata only (`frames: 0`, `transcript: false`); frame extraction or
transcription turns both confined modes into **ask**, while `full-access` stays
`allow`. It accepts `escalate: true` for one outside path like the other path readers,
does not bundle a video model or call the cloud, and is not registered under
`--ssh-fs`.
`attach` returns the whole file (at most 8 MiB) as an Audio/Video part; it is
still a read, so it follows the same row. Gemini accepts audio and video
inline; OpenAI Chat and Responses accept WAV/MP3 audio; Anthropic and the
OpenAI video path get an explicit omission note in the prompt.

`workspace-write` either installs real filesystem confinement or refuses to
start; `shell` is allowed because the enforcer, not the approval prompt, is the
boundary. `job` is allowed for the same reason and is not registered without an
enforcer; its children get the same confinement as `shell`. `worktree` still asks because it changes repository state outside the
files the shell can reach.

`job` has no event type of its own. Each job writes a manifest at
`.h-agent/jobs/<id>.json` and a log at `.h-agent/jobs/<id>.log`; `list`, `status`
and `output` read those manifests after a restart. A record owned by an earlier
process is reported as `orphaned`, never as `running` or `exited`; a child that
outlived the old process is not adoptable, resumable or killable by the new one.
A live daemon manifest for the workspace does not prove that daemon owns an older
`running` manifest: a recovered row becomes `running` only when a fresh run
record names a live owner with an unexpired lease. The manifest is recovery
metadata, not a daemon: there is no cross-process registry and no live handle.
`action=rerun` (and `h-agent job rerun <id>`) is the explicit recovery path: it
starts a new job with the same command, description and timeout, records
`rerunOf` on the new manifest and result meta, and leaves the old manifest and
log untouched. It is not an in-place resume, and a job that is still running is
refused until killed.

`job` action `start` also accepts `idempotencyKey` when the turn has a session
log and a data directory. It is optional and only `start` accepts it. The key
is scoped by session, workspace, command, timeout and sandbox name, and the
receipt lives under `<dataDir>/receipts/job/`. The first start claims the key
before any process or daemon request is made and records the returned result
afterwards, including the job id. A retry with the same key and identity returns
that result with `meta.idempotentReplay=true` and starts nothing; a retry that
finds only `started` returns `idempotency_ambiguous` and starts nothing, because
a job may already exist — check `action=list` before using a new key. A key
reused for a different command, timeout or sandbox is `idempotency_conflict`,
and an unreadable receipt is also ambiguous. If the start returned but its
receipt could not be written, the output is kept with
`code=idempotency_receipt_failed` and the claim stays `started`. A keyed start
without a receipt store is `idempotency_unavailable`, never silently unkeyed.
Replays return the original job id; they do not verify that the job is still
running. Status still comes from `action=status` and the manifest.

`present` also accepts `idempotencyKey` when the turn has a session log and a
data directory. The key is scoped by session, workspace and the resolved file
(local) or the remote host, remote workspace and relative path (remote), and the
receipt lives under `<dataDir>/receipts/present/`. The first handoff claims the
key before appending `presented.jsonl` and records the returned result after the
line is written. A retry with the same key and identity returns that result with
`meta.idempotentReplay=true` and appends nothing; a retry that finds only
`started` returns `idempotency_ambiguous` and appends nothing, because a line
may already exist. A key reused for another file, host or workspace is
`idempotency_conflict`; an unreadable receipt is ambiguous. If the line was
written but the receipt cannot be recorded, the output is kept with
`code=idempotency_receipt_failed` and the claim stays `started`. A keyed handoff
without a receipt store is `idempotency_unavailable`. Replays do not re-check
that the file still exists or has the recorded size; they return the recorded
handoff.

External-action tools share the same idempotency contract when the turn has a
session log and a data directory. Non-read-only MCP bridge tools (write and
unclassified remote tools not listed in the server's `read_tools`) accept
`idempotencyKey` with receipts under `<dataDir>/receipts/mcp/`, scoped by the
server and remote tool name plus `approved_escalation`; the key is stripped
before forwarding and is never sent to the MCP server. Read-only MCP tools keep
their verbatim schema and are not wrapped. `transcribe` and `image_gen` accept
the key with receipts under `<dataDir>/receipts/transcribe/` and
`<dataDir>/receipts/image_gen/`; `email` accepts it for write actions
(`send`/`draft`/`mark`/`move`/`delete`/`attachment`) under
`<dataDir>/receipts/email/` (list/search/read reject it). A retry with the
same key and request replays the recorded result with
`meta.idempotentReplay=true` without calling the remote server or external
provider again; a retry that finds only `started` is `idempotency_ambiguous`, a
different request reusing the key is `idempotency_conflict`, an unreadable
receipt is ambiguous, a non-string key is `bad_args`, and a keyed call without a
receipt store is `idempotency_unavailable`. The schema advertises
`idempotencyKey` only when a store exists.

`fs_edit` also accepts `idempotencyKey` when the turn has a session log and a
data directory, in both the local and the remote tool set. The key is scoped by
session, workspace, path, `old`, `new`, `replaceAll`, and either the local
escalation approval or the remote host and workspace, and the receipt lives
under `<dataDir>/receipts/fs_edit/`. The first call claims the key before reading
or writing the file and records the result after the write. A retry with the
same key and identity returns that result with `meta.idempotentReplay=true` and
does not touch the file; a retry that finds only `started` returns
`idempotency_ambiguous` and edits nothing, because the first edit may already be
on disk. A key reused for a different path, text, host or workspace is
`idempotency_conflict`; an unreadable receipt is ambiguous. If the edit finished
but the receipt cannot be recorded, the output is kept with
`code=idempotency_receipt_failed` and the claim stays `started`. A keyed edit
without a receipt store is `idempotency_unavailable`. Without a key, `fs_edit`
keeps its ordinary behavior: an `old` that is no longer present is an error, not
a guessed "already applied" success.

`fs_apply_patch` accepts the same key under the same conditions, with its
receipt under `<dataDir>/receipts/fs_apply_patch/`. It parses the patch syntax
and claims the key before it reads any target file or creates a checkpoint, so a
replay with the same key and patch text returns the recorded result without
parsing hunks or touching the files. A planning failure is recorded as a `done`
result because nothing was written; a process death before the result leaves
`started` and is reported as `idempotency_ambiguous` on the next call. A key
reused for a different patch or workspace is `idempotency_conflict`.

`browser_session` is one persistent page per tool instance, driven by the same
Node helper's `--serve` mode. `start` fails with `browser_session_exists` when a
session is already live; `close`, Drop, or process exit kills both the helper
and the browser. It accepts the same loopback/workspace `file://` URLs as
`browser_check`, plus ordinary `http(s)` only with `allowRemote:true`; a
screenshot path must stay inside the workspace. Its state is process-local: a
restart loses the session, and no event type is invented for it.

`lsp` is read-only and only starts servers named in `lsp.servers`. `symbols`,
`definition`, `references`, `hover` and `diagnostics` are the actions; positions
are 1-based lines and UTF-16 columns. `diagnostics` uses pull
`textDocument/diagnostic`; a server without it yields `lsp_unsupported` rather
than an empty diagnosis. A server whose command is missing is skipped before the
tool is registered, and `doctor` warns instead of failing the build. Server
stderr is discarded, not logged.

`pty` is a real pseudoterminal (Windows ConPTY; POSIX `openpty`+`fork`+`execvp` on
Linux/macOS), not a pipe pretending to be a terminal:
`start`/`read`/`write`/`resize`/`kill`/`status`/`list`, at most four sessions,
output in `.h-agent/pty/<id>.log` capped at 8 MiB and read by byte offset. It is
registered only under `full-access` because the current Windows enforcer cannot
be installed around the pseudoconsole `CreateProcessW` and the Unix sandbox cannot
wrap a forked pty; `read-only` and `workspace-write` deny it explicitly. Sessions
are process-local: after a restart an old id returns `pty_not_found`.

`shell` also takes `escalate: true`. The argument does not change what the
sandbox mode allows: under `read-only` the call is still denied, and under
`workspace-write` an ordinary shell call stays allowed. What it does is turn a
would-be allow into exactly one `ask` whose reason says the command would run
outside the sandbox with the operator's privileges. Only an affirmative answer
sets `Call.approved_escalation` on that one call (the field is `#[serde(skip)]`,
so no model argument can set it); the tool refuses `escalate` without that proof
and returns `escalation_requires_approval` without starting a process. An
approved call skips the sandbox for that command only, reports
`meta.escalated=true` and `meta.sandbox="none"`, and prefixes its output with
`[escalated]`. A refusal leaves nothing running; a later call asks again.

`shell` also accepts `idempotencyKey` when the turn has a session log and a data
directory. It is optional; without a key nothing changes. The key is a stable
token of 1–128 letters, digits, `.`, `_`, `:` or `-`, and its identity includes
the session, workspace, command, timeout, sandbox/remote scope and escalation
flag. The tool writes `started` under `<dataDir>/receipts/shell/` **before** the
process starts and rewrites it to `done` with the result after the process
finishes. Three outcomes follow from that state:

- Same key, same identity, `done`: the recorded result is returned with
  `meta.idempotentReplay=true`; the process does not run again.
- Same key, `started` but no result: `code=idempotency_ambiguous` and nothing
  runs. The effect may have happened; inspect the workspace before acting, and
  use a new key only if you mean to run the command again.
- Same key, different identity: `code=idempotency_conflict` and nothing runs.

A receipt that cannot be read, or whose version this build does not know, is
also `idempotency_ambiguous`; guessing is the one thing it must not do. If the
command finishes but the `done` receipt cannot be written, the output is kept,
`code=idempotency_receipt_failed` and `isError=true` are set, and the `started`
claim remains so the next call refuses rather than repeating the effect. A
keyed call in a turn with no receipt store is refused with
`idempotency_unavailable`, never silently run. Receipts are coordination state,
not history: deleting them removes replay protection, not a log record. A crash
between the effect and the `done` write leaves `started`, which is reported as
ambiguous for as long as the receipt exists — no local receipt can prove an
effect that was never recorded.

Receipts are pruned when a store is opened, not on every call. A receipt older
than 30 days is removed; within one session store at most 2048 receipts are
kept, and reaching that bound evicts only `done` receipts, oldest first. A
`started` claim is retired by age alone, never by the count bound, because it may
still describe an effect in flight. Files that do not parse as a receipt of this
version are never deleted. Pruning is best effort: a deletion failure does not
fail the tool.

The nine path-taking file tools (`fs_read`, `fs_write`, `fs_edit`, `fs_glob`,
`fs_grep`, `read_image`, `read_media`, `read_pdf`, `video_understand`, `transcribe`) also accept `escalate: true`, but only for one exact
path outside the workspace. This is the local set: the `--ssh-fs` remote
`read_image` and `read_media` have no `escalate`, because a local approval prompt has no authority
on the remote host; `read_pdf` is not registered remotely at all. Under `workspace-write` that path turns the normal
decision into exactly one `ask`; a path inside the workspace with the flag does
not ask, and `read-only` keeps its deny. An explicit rule that denies the tool
still wins over the escalation. On an affirmative answer the executor sets the
same `Call.approved_escalation` proof, and the tool resolves that one path with
`path::resolve_unconfined`; without the proof it returns
`escalation_requires_approval` and reads or writes nothing. An approved
`read_image` records the absolute `meta.imagePath` and
`meta.outsideWorkspace=true`; a later turn re-reads that path only when the
result carries the host-written flag. Under `full-access` the executor grants
the same unconfined proof to these nine path tools whenever policy allows the
call, without asking; the file tools then follow `shell` instead of keeping a
second containment boundary.

One more tool, `goal_end`, is registered only when the turn belongs to a goal
loop (`h-agent chat --goal`): it records the verdict the loop reads to decide
whether to open another round. Its policy is `allow` in every mode, because
ending a goal touches no file — gating it would make a confined turn unable to
stop the thing it was asked to finish.

The mode comes from `sandbox` in `config.json` (`read-only`, `workspace-write`,
`full-access`; default `workspace-write`), and `--sandbox` overrides it for one
invocation. It is reported on stderr as `sandbox={mode}`.

`web_fetch`, `web_search` and `research` are `ask` in both confined modes on
purpose: the sandbox forbids the child process's network, but these three run
**in** the harness process, which is not sandboxed, so the approval prompt is the
only thing between a model-chosen URL and the operator's network. `full-access` skips it because the
operator has already said the turn may do anything.

The model may ask for several tools in one step; the agent executes them inside
the turn and appends `tool/call` and `tool/result` events. A tool that failed,
was denied, or timed out is **data**: the result carries the reason, the model
sees it, and the turn continues. It does not change the exit code — only the
turn ending `error` does (§2.3 exit codes).

A policy decision of `ask` is put to an *approver*. What the approver is depends
on `--approve`:

| `--approve` | Approver | Effect |
| --- | --- | --- |
| `never` (default) | none | The ask is refused without asking anybody. `tool/result` has `ok=false`, `code="no_approver"`, and **no** `approval/request` or `approval/decision` is recorded — nobody was asked, so there is nothing to record. One stderr hint line (`--approve=always` / `--approve=prompt`) is printed after the summary line. |
| `always` | allows everything | `approval/request` then `approval/decision` with `decidedBy="flag:--approve=always"` and `decision="allow"`. |
| `prompt` | the human | One block per ask on stderr: `h-agent chat: approval needed`, then `tool:`, `target:`, `workspace:`, `reason:`, then `answer [y] once, [a] this target for the session, [N] deny: `. One line is read from stdin: `y` or `yes` allows once, `a` or `always` allows that tool+target for the rest of this process, anything else — including EOF — denies and prints a concrete substitute. `decidedBy="user"`. A refusal is `code="denied_refused"`. |

`--approve=prompt` requires a terminal on stdin. Under a pipe, a redirection, or
`go test` it is a usage error: exit `2`, stderr carries

```text
h-agent chat: --approve=prompt needs a terminal on stdin: use --approve=always to allow every tool call, or run h-agent chat in a terminal
```

and no session file is created. It never blocks on a pipe. Because `h-agent chat`
with no prompt argument reads stdin to EOF, `--approve=prompt` needs the prompt as
an argument; otherwise the approvals see EOF and deny.

`--no-tools` registers nothing: the request advertises no tools (`--json`
`tools` is `[]`) and a model that asks for one anyway gets a recorded refusal.
It cannot be combined with `--approve=always` or `--approve=prompt` — with no
tools there is nothing to approve — and that combination is a usage error.

#### Environment

| Variable | Effect |
| --- | --- |
| `H_AGENT_BASE_URL` | Provider base URL. Default `https://api.openai.com/v1`. |
| `H_AGENT_API_KEY` | Provider API key, sent as `Authorization: Bearer …`. Unset means no `Authorization` header; it is not a usage error. |
| `H_AGENT_HOME` | H-Agent home, as for `doctor`; the data directory defaults to it, so it also decides where `sessions/` lands. |

Endpoint and key precedence is: explicit adapter option, then the environment
variable, then the default. The CLI passes no explicit option, so these
variables are the only way to point `h-agent chat` at a non-default endpoint.

#### `--json`

One JSON object on stdout, compact (no indentation), followed by one `\n`:

```json
{"turn":1,"reason":"completed","steps":2,"text":"Hello, agent","usage":{"inputTokens":7,"outputTokens":3},"events":11,"tools":["fs_edit","fs_glob","fs_grep","fs_read","fs_write","shell","todo_write"],"approvals":[{"callId":"call-1","tool":"shell","decision":"allow"}]}
```

| Member | Type | Meaning |
| --- | --- | --- |
| `turn` | integer | Turn number within the session; `1` for a new session. |
| `reason` | string | The `turn/end` reason: `completed`, `error` or `cancelled`. |
| `steps` | integer | Model calls attempted; a call that failed counts as one. |
| `text` | string | Assistant text of the turn; empty when the turn produced none. |
| `usage` | object | `inputTokens` and `outputTokens`, summed over the turn; `cacheReadTokens` / `cacheWriteTokens` appear only when non-zero; `uncachedInputTokens` (the prompt-side share that missed cache, `events-v1.md` §4.0.15) appears only when every step of the turn reported it. |
| `events` | integer | Events this invocation appended to the log. |
| `tools` | array of string | Names the request advertised, sorted. `[]` under `--no-tools`, never `null`. |
| `approvals` | array of object | Approvals decided during this turn, in event order; `[]` when none, never `null`. |
| `approvals[].callId` | string | The `tool/call` id the approval answered. |
| `approvals[].tool` | string | Tool name, e.g. `shell`. |
| `approvals[].target` | string | The concrete target the decision covered: path, command, pattern, or a clipped JSON fallback (at most 160 characters). |
| `approvals[].decision` | string enum | `allow` or `deny`, as recorded in `approval/decision`. |
| `noApprover` | object or `null` | The first ask of the turn refused for lack of an approver (`--approve=never`): `{callId, tool, target}`. `null` when nobody was left unanswered. |
| `errors` | array of object | Runtime `error` events of this turn in order; `[]` when none, never `null`. |
| `errors[].code` | string | The error code from `events-v1` §4, or `error` when absent. |
| `errors[].category` | string enum | `retryable`, `configuration`, or `terminal`. |
| `errors[].retryable` | boolean | Whether the same call could succeed unchanged. |
| `errors[].message` | string | The diagnostic text. |
| `errors[].nextAction` | string | One concrete next step for the operator. |

`tools` is what was *advertised*, not what ran; a model may use none of them.
`approvals` lists only decisions taken in this turn — an ask refused for lack of
an approver (`--approve=never`) is not one, because nobody was asked. The
deciding party (`decidedBy`) stays in the event log; it is not repeated here.
`noApprover` is the one ask nobody answered: it names the same target the prompt
would have shown, so a script can tell "refused by policy" from "nobody there".
`errors` carries the classification from the durable `error` events; a new
event records `category` and `nextAction`, and the report falls back to the
code's class for old logs.

The object is written on **every** path that started a turn — including
`reason` `error` and `cancelled` — and it is the only thing on stdout in this
mode (the answer is not streamed as well). The exit code still follows the table
below.

#### Exit codes

| Code | When |
| --- | --- |
| `0` | The turn ended `completed`. A `max_tokens` stop counts as completed. Tools denied by policy, refused by an approver, failed or timed out are data the model reads, not a failed turn: the turn still ends `completed` and the exit code is `0`. |
| `1` | The turn could not run or ended `error`: the config cannot be read, no model is configured, the working directory cannot be resolved, the provider/transport fails, the stream breaks, or the model asked for tools that do not exist (which includes asking at all under `--no-tools`). A one-line diagnosis goes to stderr. |
| `2` | Usage error: unknown flag, invalid `--session`, empty prompt, unknown `--approve` value, unknown `--workbench` value, `--no-tools` combined with `--approve=always`/`--approve=prompt`, or `--approve=prompt` with a stdin that is not a terminal. No session file is created. |
| `130` | Ctrl+C: the first signal cancels the turn, closes it in the log with reason `cancelled`, prints the summary line and exits `130`; a second Ctrl+C exits immediately without unwinding. |

### 2.4 `h-agent doctor [flags]`

Runs environment checks and reports them. The checks are read-only except for the
data-directory probe, which creates and deletes `.write-probe` inside the data
directory; `--fix` is the explicit write mode described below.

Flags:

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `-json` / `--json` | bool | `false` | Emit the JSON report instead of the text report. Both spellings are accepted (`flag` package). |
| `-prune-profiles` / `--prune-profiles` | bool | `false` | Windows only: delete every `h-agent.sandbox.*` package profile this tool created, then print a one-line summary (or a JSON object with `--json`). Runs *instead of* the checks, because it changes the machine and the checks must stay read-only. Exit `1` if any profile could not be deleted. |
| `-fix` / `--fix` | bool | `false` | Repair what can be repaired safely, then run the checks and report the post-repair state. One repair exists today: when the config file cannot be parsed (bad JSON) or fails `validate()`, rename it to `config.json.invalid-<epoch>` in the same directory (with `-1`, `-2` suffixes if needed) and reload the defaults. The bytes of the original file are never changed; the backup stays put. Read I/O errors and errors a schema cannot decide automatically are not guessed at, so the `fail` stays a `fail`. |

What `--fix` repaired: the human report prints one `fixed  {message}` line after the
check table and before `{n} checks in {d} ms`, followed by a blank line. The `--json`
report gains a `fixes` array only when at least one repair happened; each member is
the same `message`. Without a repair the key is absent, and a report without `--fix`
keeps its old shape. `--prune-profiles` still runs *instead of* the checks; when both
flags are given, it wins.

Checks, in this order (all eighteen always run; order and names are contract):

| # | Name | Verifies |
| --- | --- | --- |
| 1 | `config` | A config file is found and parses; otherwise defaults apply. |
| 2 | `data dir` | The data directory exists (or can be created) and is writable. |
| 3 | `workspace` | The current workspace exists; notes whether it is a git repo. |
| 4 | `git` | A `git` executable is on `PATH`. |
| 5 | `sandbox` | The verifier constructs the real enforcer for the configured mode and reports its capabilities. `skip` under `full-access` (nothing is enforced by design) or an invalid spec; `fail` when the host cannot enforce the mode; `warn` when the mode is only partly enforced. |
| 6 | `disk` | Free space on the data directory's volume: `fail` below 512 MiB, `warn` below 2 GiB. |
| 7 | `model` | One `HEAD` request against the provider base URL, 2 s timeout. Never `fail`: `warn` on 401/403 (pointing at `H_AGENT_API_KEY`), `warn` on transport trouble, `skip` when no model is configured. |
| 8 | `mcp` | The MCP configuration only — no server is spawned. `skip` with no server configured, `warn` when entries were dropped or duplicated (the reasons are in the hint), `ok` listing the accepted names. |
| 9 | `lsp` | The LSP configuration only — no server is spawned. `skip` with no server configured, `warn` when entries were dropped, `ok` listing the accepted names. |
| 10 | `proxy` | HTTP(S) proxy environment variables, if any. |
| 11 | `pty` | PTY availability. `ok` on Windows (ConPTY wired) and on Linux/macOS (POSIX `openpty` wired), `warn` on any other platform; on Windows and Unix the tool itself is registered only in `full-access`. |
| 12 | `office` | Whether this machine can do document work. DOCX/XLSX write/read, PPTX title/bullets/image/table write and text/notes read, in-place text edit, DOCX images and template fill, and XLSX widths/header/freeze are compiled into `h-agent office`; `soffice` is probed for format conversion. `ok` when the converter answered; `warn` with the refusal sentence when it is missing; `skip` when the probe could not be decided (a timeout, a launcher that would not start, no time left in the budget). Never `fail`: an absent converter means conversion must refuse, which is not a broken harness. |
| 13 | `general.office` | Whether the native document path is complete without an external program: `ok` when DOCX/XLSX/PPTX are all ready, `skip` with the missing summary otherwise. Conversion is reported by `office`, not here. |
| 14 | `general.browser` | Whether `browser_check`/`browser_session` can find a Chromium-family browser: `ok` with `headless Edge/Chrome is available`, `skip` when none is found. |
| 15 | `general.search` | Whether `web_search` has a provider (`search.provider` or `search.endpoint`): `ok` with the kind and endpoint, `skip` when neither is configured. The key is reported only as `set`/`not-set`; the endpoint is not contacted. |
| 16 | `general.asr` | Whether `H_AGENT_ASR_CMD` is set and non-empty: `ok` when it is, `skip` otherwise (the `transcribe` tool and `read_media` transcript are unavailable). |
| 17 | `general.image` | Whether `H_AGENT_IMAGE_CMD` is set and non-empty: `ok` when it contains `{prompt}` and `{path}`, `warn` when one is missing, `skip` otherwise (the `image_gen` tool is unavailable). |
| 18 | `general.ocr` | Whether `tesseract` is on `PATH`: `ok` with its path (reachable through the shell; there is no first-class OCR tool), `skip` otherwise. |
| 19 | `general.data` | Whether `sqlite3` is on `PATH`: `ok` with its path, `skip` otherwise. CSV/JSON are readable through `fs_read` plus the shell in either case; this row reports the SQLite gap, it is not a harness failure. |

Per-check status vocabulary: `ok`, `warn`, `fail`, `skip`. **Only `fail` affects
the exit code**; `warn` and `skip` do not.

#### Text output

```text
h-agent 1.0.1 (unknown)  windows/amd64  go1.27.0
config     C:\Users\Administrator\.h-agent\config.json
workspace  D:\魔改版Agent框架\h

OK    config     using defaults (no config file)
FAIL  data dir   config: data dir C:\Users\Administrator\.h-agent is not writable: open C:\Users\Administrator\.h-agent\.write-probe: Access is denied.
                 -> pick a writable dataDir in C:\Users\Administrator\.h-agent\config.json
OK    workspace  D:\魔改版Agent框架\h (git repo)
OK    git        E:\Tools\PortableGit\cmd\git.exe
WARN  sandbox    windows-job-object: windows job object: process tree (KILL_ON_JOB_CLOSE), process memory 1 GiB, job memory 2 GiB, active processes 64 — filesystem and network are NOT confined
                 -> the enforcer installed, but filesystem writes are not confined on this host; the detail is its own account of what it does enforce
OK    disk       38.5 GiB free of 149.1 GiB on the volume holding C:\Users\Administrator\.h-agent
SKIP  model      no model configured
SKIP  mcp        no MCP servers configured
SKIP  lsp        no LSP servers configured
OK    proxy      none set
SKIP  pty        shell runs on pipes, not a pty: interactive programs will not render
                 -> ConPTY/pty is available on this platform and can be wired when a terminal is needed
WARN  office     docx=native xlsx=native pptx=native convert=missing
                 -> unavailable on this machine: format conversion (LibreOffice soffice). Install LibreOffice for format conversion; native DOCX/XLSX/PPTX support still works; say so instead of writing an empty file.
OK    general.office   native docx/xlsx/pptx; convert=missing
OK    general.browser  headless Edge/Chrome is available
SKIP  general.search   no search.provider or search.endpoint; web_search is not registered
SKIP  general.asr      no H_AGENT_ASR_CMD; the transcribe tool and read_media transcript are unavailable
SKIP  general.image    no H_AGENT_IMAGE_CMD; the image_gen tool is unavailable (set a local image command that includes {prompt} and {path})
SKIP  general.ocr      no tesseract on PATH; read_pdf extracts only the text layer, read_image attaches pixels
SKIP  general.data     CSV/JSON via fs_read + shell; SQLite unavailable: no sqlite3 on PATH and no built-in SQLite tool

19 checks in 359 ms
```

Structure, line by line:

1. `h-agent {version} ({commit})  {os}/{arch}  {rustVersion}` — two spaces
   between the three groups.
2. `config     {configPath}` — the label is left-justified in an 11-column field,
   then the path. When no config file exists the path is the one that *would* be
   used, not empty.
3. `workspace  {workspacePath}` — same 11-column label field.
4. A blank line.
5. One row per check: `{STATUS}` padded to the widest status, at least two spaces,
   `{name}` padded to the widest name, at least two spaces, `{detail}`. `STATUS`
   is the status uppercased (`OK`, `WARN`, `FAIL`, `SKIP`). Column widths are
   computed across all rows of the table (a tabwriter with min width 0, padding
   2, pad char space), so they shift with content.
6. For checks that carry a hint, one extra row: the status column empty and the
   name column empty, the detail column holding `-> {hint}`. The hint is
   indented to the detail column of the table.
7. A blank line.
8. `{n} checks in {d} ms` — `n` is the number of checks run (18 today), `d` is the
   elapsed milliseconds. Both are integers. The timing varies per run and is not
   contract.

The report is written to stdout. Exit code: `1` if any check has status `fail`,
else `0`.

#### JSON output (`--json`)

A single JSON object, 2-space indented, followed by one `\n`:

```json
{
  "version": "1.0.1 (unknown)",
  "os": "windows",
  "arch": "amd64",
  "rustVersion": "rustc 1.100.1 (20ddd0171 2026-11-25)",
  "configPath": "C:\\Users\\Administrator\\.h-agent\\config.json",
  "workspace": "D:\\魔改版Agent框架\\h",
  "durationMs": 16,
  "checks": [
    {
      "name": "config",
      "status": "ok",
      "detail": "using defaults (no config file)"
    },
    {
      "name": "data dir",
      "status": "fail",
      "detail": "config: data dir C:\\Users\\Administrator\\.h-agent is not writable: open C:\\Users\\Administrator\\.h-agent\\.write-probe: Access is denied.",
      "hint": "pick a writable dataDir in C:\\Users\\Administrator\\.h-agent\\config.json"
    }
  ]
}
```

(Excerpt: a real run has eighteen entries in `checks`.)

Schema:

| Member | Type | Presence | Meaning |
| --- | --- | --- | --- |
| `version` | string | always | `Version` composed with the commit, exactly `"1.0.1 (unknown)"` for this build. Note this is the whole version line's first group, not the bare `1.0.1` that `--version` prints in front of it. |
| `os` | string | always | Target operating system (`std::env::consts::OS`). |
| `arch` | string | always | Target CPU architecture (`std::env::consts::ARCH`). |
| `rustVersion` | string | always | Rust compiler version used to build the binary. |
| `configPath` | string | always | Config file path used (existing or default). |
| `workspace` | string | always | Workspace directory that was checked. |
| `durationMs` | integer | always | Elapsed milliseconds; not stable. |
| `checks` | array of object | always | Eighteen entries, in the order of the table above. |
| `checks[].name` | string | always | Check name, e.g. `data dir`. |
| `checks[].status` | string enum | always | `ok` \| `warn` \| `fail` \| `skip`. |
| `checks[].detail` | string | always | One-line explanation; may be empty. |
| `checks[].hint` | string | **omitted when empty** | What to try next. |

Key order in the output is struct order (as shown) but consumers MUST NOT depend
on it. `hint` is present only when non-empty. `checks` is an array, never `null`.
Extra members may be added in a compatible release; consumers must ignore unknown
members. Exit code is the same as the text mode: `1` iff some check has status
`fail`.

#### Environment

| Variable | Effect |
| --- | --- |
| `H_AGENT_HOME` | Overrides the agent home directory. Config path becomes `$H_AGENT_HOME/config.json`; the default data directory is `$H_AGENT_HOME`. |
| *(unset)* | Home is `~/.h-agent`; config path `~/.h-agent/config.json`. |

If the config path cannot be determined (no home directory at all), `doctor`
exits `1`. The filesystem sandbox this project is developed under allows writes
inside the repo only, so the default home directory reports
`data dir … is not writable` and `doctor` exits `1` — that is correct behaviour,
not a bug.

#### Usage errors around `doctor`

An undefined flag is a usage error: exit `2`, and stderr carries the Go `flag`
package message:

```text
flag provided but not defined: -nope
Usage of doctor:
  -json
    	machine-readable output
  -prune-profiles
    	delete the Windows sandbox profiles this tool created
  -fix
        move an unreadable config aside and use defaults
```

`doctor` ignores positional arguments after its flags today: `h-agent doctor
junk` is **not** a usage error (never exit `2`) and the exit code follows the
checks like any other `doctor` run — verified `1` with an unwritable data
directory and `0` with a writable one. Do not rely on that: it is unspecified
and may become a usage error.

### 2.5 Unknown commands

```text
$ agent nope
h-agent: unknown command "nope"

<usage text>
```

The `h-agent: unknown command "nope"` line, a blank line and the full usage text go
to **stderr**, and the exit code is `2`. The usage text is byte-identical to
`h-agent help` (which goes to stdout). The command name is quoted with `%q`
semantics (JSON-style escaping for non-printable characters).

Only a *single bare ASCII word* is treated as a mistyped subcommand this way.
Anything containing whitespace or a non-ASCII character, or starting with `-`,
is sent to `h-agent chat` instead (§2.3), so `h-agent fix the bug` and
`h-agent 总结这个仓库` are chat turns while `h-agent fix` is exit `2`. A one-word
prompt therefore needs the explicit form: `h-agent chat fix`.

---

### 2.6 `h-agent session fork <parentId> [flags]`

Copies a session into a new one without running a turn, for scripts that want a
branch point and will run the turn later (or through `h-agent chat --resume`).
It is the same operation as `h-agent chat --fork`, minus the turn.

```text
h-agent session fork <parentId> [--at <seq>] [--id <newId>] [--json]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--at <seq>` | uint | parent's last `turn/end` | Last record to copy, inclusive. Must name an existing record, and no turn may be open at that point in the parent (`0` is rejected: seqs are dense from `1`). |
| `--id <newId>` | string | generated | Id for the copy. Refused if `<newId>.jsonl` already exists. |
| `--json` | bool | `false` | Print one JSON object instead of the bare id. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

- **stdout**: the new session id on its own line, or with `--json` exactly one
  object `{"parent":"…","session":"…","atSeq":n,"events":n,"bytes":n}` — `atSeq`
  is the cut in the parent, `events` the number of copied records, `bytes` the
  size of the new log. Nothing else is written to stdout.
- **stderr**: one summary line
  `h-agent session fork: forked <parent> at seq <n> into <new> (<events> events, <bytes> bytes)`,
  or one diagnosis line, always prefixed `h-agent session fork: `.
- **Exit `0`**: the new log was written and synced. **`1`**: the parent does not
  exist, the target id is taken, or the write failed — in every case the target
  log is not left behind. **`2`**: usage error — no parent or more than one,
  unknown flag, invalid id, `--at` outside the log.

The parent is only read. It is not locked, not truncated and not rewritten: two
forks of one parent, or a fork during another process's turn, all see the same
bytes. The copy follows [`events-v1`](events-v1.md) §4.1: identical records,
`session` rewritten, `seq` renumbered from `1`, and a head record that names the
parent.

```text
$ h-agent session fork 20260101-120000-a1b2c3 --id branch-1
branch-1
h-agent session fork: forked 20260101-120000-a1b2c3 at seq 12 into branch-1 (12 events, 3072 bytes)
```

---

### 2.7 `h-agent session archive <sessionId> [flags]`

Records that a session starts no new work. This is the only writer of the
`session/archived` event documented in [`events-v1.md`](events-v1.md), and it is
the mechanism behind "an archived session, or anything below it, starts no new
subagent".

```text
h-agent session archive <sessionId> [--reason <text>] [--json]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--reason` | string | empty | Why, kept in the record. Omitted entirely when empty: a record that says nothing is better than one that says "". |
| `--json` | bool | `false` | Print one JSON object instead of a sentence. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

**It is idempotent.** A session that is already archived is not written a second
time; the command reports `archived <id> (already archived)` and exits `0`, because
an operator who re-ran after a failure asked for the same state.

- **stdout**: `archived <id>`, or `archived <id> (already archived)`, or with
  `--json` one object `{"session":…,"archived":true,"already":bool,"reason":…}`.
- **stderr**, always prefixed `h-agent session archive: `: `no such session log: <path>`
  when the id names nothing (a named failure, not silence — otherwise a typo
  becomes a confident claim), or the storage error.
- **Exit codes**: `0` archived or already archived; `1` the log is missing or
  could not be written; `2` usage error (`needs a session id`, `one session id at a
  time`, `unknown flag`, `--reason` with no value).

```console
$ h-agent session archive 20260101-120000-a1b2c3 --reason "branch finished"
archived 20260101-120000-a1b2c3

$ h-agent session archive 20260101-120000-a1b2c3
archived 20260101-120000-a1b2c3 (already archived)
```

---

### 2.8 `h-agent web [flags]`

Starts the loopback HTTP + WebSocket server specified by
[`api.md`](api.md) and serves the browser UI from the same origin: `/api/*` and
`/healthz` are the JSON API, every other path is the UI's app shell. It blocks
until Ctrl+C and then shuts down with a 5 s grace period for in-flight work.

```text
h-agent web [--addr host:port] [--model <name>] [--workspace <dir>]
          [--approve web|never|always] [--sandbox <mode>]
          [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>]
          [--ssh-fs] [--ssh-sandbox] [--no-browser]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--addr` | string | `127.0.0.1:8420` | Listen address. Protocol 1 is loopback-only: a non-loopback host is refused with exit `1` (`server: refusing to bind "<addr>": protocol 1 is loopback only`). Port `0` picks a free port and prints it. |
| `--model` | string | config `model` | Model id for the turns this server runs. With neither flag nor config: exit `1`, `h-agent web: no model configured: pass --model <name> or set "model" in config.json`. |
| `--workspace` | string | current directory | Workspace for the session the server opens. Must be an existing directory; otherwise exit `1`. |
| `--approve` | string enum | `web` | Who answers tool asks: `web` (in the browser, `decidedBy` is `user`), `never` (deny, recorded as `no_approver` on the tool result), `always` (allow, `decidedBy="flag:--approve=always"`). `prompt` is a usage error — exit `2`, `h-agent web: --approve=prompt reads stdin, which `h-agent web` does not ask on: use --approve=web to answer in the browser`; any other value is exit `2`, `h-agent web: unknown --approve value "…": use web, never or always`. |
| `--sandbox` | string enum | config `sandbox` | As for `chat` (§2.3): `read-only`, `workspace-write` or `full-access`; an unknown value exits `2` and an unenforceable mode exits `1`, both before the listener opens. |
| `--ssh <target>` | string | — | As for `chat` (§2.3): route `shell` to an OpenSSH host; requires `--ssh-workspace` and `--sandbox full-access`. Without `--ssh-fs`, the browser's file tree, editor, diff, search and terminal remain local and the two-way shared-tree marker probe runs before the listener opens; a mismatch or a non-writable side exits `1`, and a read-only remote tree is unsupported. |
| `--ssh-workspace <dir>` | string | — | Absolute POSIX directory on the SSH host; must be given with `--ssh`. |
| `--ssh-port <n>` | integer | `~/.ssh/config` | Non-default OpenSSH port, `1..65535`; requires `--ssh`. |
| `--ssh-identity <path>` | string | `~/.ssh/config` | Identity file passed to OpenSSH as `-i`; requires `--ssh`. |
| `--ssh-fs` | bool | `false` | Move the browser file tree, open/save/revert, diff, search, terminal and the delivered-files panel's open action onto the `--ssh-workspace` host, through the same remote filesystem the model's `fs_*` tools use. Requires `--ssh`, `--ssh-workspace` and `--sandbox full-access`; a missing pair is exit `2`. The startup probe checks only that the remote workspace is writable (`check_remote_workspace`), not that a local tree is shared. A missing or unwritable remote workspace exits `1` with `remote workspace ... is not writable`. Without this flag, `--ssh` keeps ADR-0006's shared-tree behaviour and all browser file operations stay local. |
| `--ssh-sandbox` | bool | `false` | As for `chat` (§2.3): require a remote `bubblewrap` for the server's model-facing `shell`, with workspace-only writes and a remote `timeout`; requires `--ssh` and `--ssh-workspace`, probe failure refuses execution rather than falling back. The browser terminal is a separate surface and remains bounded by the remote account. |
| `--no-browser` | bool | `false` | Print the URL instead of opening a browser. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

`h-agent web` takes **no positional argument**: anything left over is a usage error,
exit `2`, `h-agent web: unexpected argument "<arg>": the command takes flags only`.

- **stdout**: nothing.
- **stderr**, in this order, once the listener is up and one session exists:
  1. `h-agent web: serving <baseURL>`
  2. `h-agent web: session=<id> model=<model> workspace=<workspace> sandbox=<mode> approve=<mode>`
  3. A credential handoff. On an interactive terminal this is
     `h-agent web: open <url>` — the URL carries the bearer token as a
     query parameter in front of the hash route
     (`<baseURL>/?token=<token>#/s/<sessionId>`). When stderr is redirected, the
     token must not enter a log: the URL is written to
     `<dataDir>/web-open-<sessionId>.url` with owner-only permissions, and stderr
     prints `h-agent web: open-url-file <path>` instead.

  With `--ssh` and without `--ssh-fs`, one `h-agent web: remote shell on <target> at
  <workspace>; the fs.* tools and the browser terminal still use the local
  workspace` line precedes all three. With `--ssh-fs`, the line is
  `h-agent web: remote workspace on <target> at <workspace>; the file panel, editor,
  diff, search, terminal and fs.* tools use it`.
- **stderr**, only on failure: `h-agent web: <message>`, single line, prefixed.
- **Exit `0`**: the listener closed cleanly (one Ctrl+C). **`1`**: the server could
  not start — config, workspace, model, sandbox, token file, bind, or the
  end-to-end session call. **`2`**: usage error. **`130`**: a second Ctrl+C while
  shutting down; the process exits without waiting for the grace period.

The first Ctrl+C stops accepting and cancels every in-flight turn through both
the runner and its `TurnContext` token. It waits up to five seconds for those
turns to append their `turn/end` and leave the runner set. A turn still open
after that bound is left for the next start's crash recovery; the process does
not pretend it closed something it did not.

Start-up opens (or reuses) exactly one session for the workspace through the same
HTTP API the browser uses, and it reuses an existing session whose workspace
matches and whose status is `idle` or `running`; otherwise it creates one. The
command therefore fails before printing the URL if routing, auth or the token file
is broken. Closing a browser tab does not end anything: the server runs until it
is interrupted, one turn per accepted message. Like `h-agent chat`, it makes one
best-effort compaction pass before a turn when the log has at least 200 events; a
failed or empty summary does not fail the turn.

**One host per session.** Every resident host claims
`<dataDir>/leases/<sessionId>.lease` before it builds an agent, runs compaction or
calls a model. The claim is an OS file lock plus a monotonic `epoch` written inside
the file. A second `h-agent web` process that asks to advance a live session gets
`lease: session <id> is already owned by another host; close that host or wait for
it to exit` and builds no agent, MCP client or plugin. When the owner exits, is
evicted, or its process dies, the kernel releases the lock; the next host takes
over and increments the epoch. Before a turn the host re-reads the epoch and
refuses to continue if it changed, so an old host cannot write into a session that
has moved on. The lease is coordination state, not a conversation event: it is
never appended to the JSONL log, and deleting it does not change history.
`h-agent chat` claims the same lease for the lifetime of the command, including
`--resume`, `--continue` and every round of a goal, so a chat and a web host (or
two chats) cannot advance one session at the same time.

Both commands choose the backend through `SessionLease::acquire_configured`: by
default this is the local OS-lock lease above. Setting
`H_AGENT_SESSION_LEASE_MODE=shared` (and optionally
`H_AGENT_SESSION_LEASE_TTL_MS`, default `30000` milliseconds) on every host that
shares `<dataDir>` switches to the shared-filesystem backend under
`<dataDir>/leases/<sessionId>.shared/`. Each takeover atomically creates the next
numbered epoch record with create-new, the owner refreshes its expiry through a
heartbeat every third of the TTL, and another machine may take over only after
the record is released or expires. Before every write `ensure_current()` checks
the highest epoch, owner token, active state and expiry, so an expired or
superseded host is fenced out. All hosts sharing a session must use the same mode
and a filesystem where create-new and rename are atomic and visible; this is a
TTL lease with epoch fencing, not consensus over an untrusted network.
Alternatively set `H_AGENT_SESSION_LEASE_MODE=rpc` with
`H_AGENT_SESSION_LEASE_URL=http(s)://<coordinator>` (optional
`H_AGENT_SESSION_LEASE_TOKEN` bearer token and
`H_AGENT_SESSION_LEASE_CA_FILE` private PEM bundle; TTL still uses
`H_AGENT_SESSION_LEASE_TTL_MS`). Run the supplied
`h-agent-lease-coordinator [--bind <host:port>] [--advertise <url>] [--peers <url,url,...>] [--state-file <path>] [--join]` binary (default
`127.0.0.1:8790`; reads `H_AGENT_SESSION_LEASE_TOKEN` if set, and
`H_AGENT_SESSION_LEASE_STATE_FILE` when `--state-file` is omitted) as the HTTP
coordinator. It serializes `POST /lease/acquire|renew|verify|release`, issues
monotonic epochs, renews every third of the TTL and fences released, expired or
superseded epochs. With `--state-file` every acquire/renew/release atomically
writes `{version:1,records:{session:{epoch,owner,expiresAtMs,active}},term,votedFor,log,snapshotIndex,snapshotTerm,commitIndex,members,pendingMembers?}` before
acknowledging, and startup reloads and validates that file (unsafe session ids,
epoch 0, unsupported versions, invalid snapshot indexes, invalid or duplicate
members, an invalid joint-transition pending member list, or corrupt JSON fail
startup), so a restart keeps live leases, the
replicated log, membership and monotonic epochs including release/expiry
tombstones. Pass `--peers <url,url,...>` with the other coordinators' advertised
base URLs (and `--advertise <url>` when `--bind` is a wildcard address) to run a
replicated Raft-style cluster: nodes first run `POST /raft/prevote` (no term
bump; a healthy leader or follower that recently heard from its leader refuses,
so a partitioned node cannot disrupt the term) and then request real votes;
they elect a leader, replicate lease commands in a log, acknowledge writes and
linearizable verifies only after a majority commit and forward client calls to
the leader; a minority partition fails closed. Once the retained log reaches 32
entries a node compacts the applied committed prefix into its snapshot
index/state (persisted as `snapshotIndex`/`snapshotTerm`), and a leader sends
`POST /raft/snapshot` with the snapshot records, member list and any in-progress
joint configuration to a follower whose `nextIndex` falls behind that boundary;
`/raft/status` reports both snapshot fields, `logLength`, `members`, `peers`,
and `jointMembers` while a joint transition is in progress. Membership is
changed one node at a time through `POST /raft/membership` with either
`{"add":"<url>"}` or `{"remove":"<url>"}` (followers forward to the leader)
using joint consensus: the leader first commits `Membership{joint:true}` (every
following commit and election must then satisfy a majority of both the old and
new configurations), then commits the final `Membership{joint:false}` to leave
the joint configuration; a new leader that takes over mid-transition appends
and replicates the final entry automatically. The sorted member list is
persisted in the state file and snapshots (limit 64, the leader cannot remove
itself); removed reachable nodes receive a final commit notice and stop
campaigning, non-member vote requests are rejected without bumping terms. Start
a brand-new node with `--join` (requires `--peers`): it is a non-voting joiner
that skips elections until a leader adds it and starts replicating committed
state to it. Membership changes remain serial single-node changes without
automatic retry or batch API. Each node needs its own `--state-file`. Leave
`--peers` unset for the single in-memory/state-file coordinator. Both modes
speak plain HTTP, so bind loopback or a trusted private network and put TLS or
an SSH tunnel in front for untrusted networks; the cluster assumes all nodes
share the bearer token when configured.

**Recovering after a crash.** A crash leaves its session `running`. Before it
creates the session the browser opens, `h-agent web` folds every log and closes
every newest turn that has no `turn/end` — not only the one for its workspace.
Recovering just the 409 conflict left every other crashed session reading
`running` in the sidebar forever. For each candidate it takes that session's
lease, **re-reads the log under the lease** (a turn that finished between the
first look and the lock must not get a second ending), and appends
`turn/end {"reason":"interrupted","steps":n}`. It prints one line per session,
including the workspace, then a count:

```
h-agent web: recovered session <id>: closed turn <n> (<steps> step(s)) a dead process left open (workspace <dir>)
h-agent web: recovered <k> unfinished turn(s); each session can retry it from the browser
```

A live host still owns the lease, so that session answers `Conflict` and is
skipped — start-up neither writes to it nor fails because of it. The workspace
being opened is the exception: if its conflicting session is live, or is active
with no open turn, start-up still fails instead of opening a second UI over it.
After the sweep, session creation runs normally. If a `409` still appears
because a host claimed a session in between, `h-agent web` finds the active
session by workspace, recovers it the same way once, and retries the create.
The new session is the one the browser opens; recovered sessions are idle in the
sidebar and their page offers "retry the last turn". A second start cannot close
the same turn twice; the projection shows it closed after the first append.

**Saving from the editor.** The UI can open a file from the session's workspace
and save it back (§4.18 and §4.20 of [`api.md`](api.md)). A save appends one
`file/write` event naming the path, the byte count and the SHA-256 of the bytes
that were written — it is **not** a `tool/call`, because no model was involved and
the transcript must not claim otherwise (see §4.0.10 of
[`events-v1.md`](events-v1.md)). Two consequences the operator can observe:

- Saving is refused with `403` unless the session was started with a sandbox mode
  other than `read-only`. A read-only session's tools cannot write, so its editor
  cannot either; two faces describing one session differently is the failure this
  rule prevents.
- A save that is refused — read-only, a path outside the workspace, a stale
  `expectedSha256` — appends **nothing**. A record of something that did not happen
  is worse than a missing record.

**Restoring a file from the editor.** The same window can throw an edit away and
put back the version git has committed (§4.21 of [`api.md`](api.md)). That is a
third kind of act and it gets a third event: a restore appends one `file/revert`
naming the path, the byte count and the SHA-256 of the bytes that are now on disk
— not `file/write`, because nothing was written by hand, and not `tool/call` for
the same reason `file/write` is not one (see §4.0.11 of
[`events-v1.md`](events-v1.md)). Three consequences:

- The request carries the path and nothing else. There is no `expectedSha256` and
  no text: the committed bytes are the server's to read, so a restore may be
  repeated and may be issued by a client that never opened the file.
- A file that git has never committed is refused with `409`, not deleted. An
  untracked file's "committed version" does not exist, and restoring over it would
  remove a file the operator did not ask to remove.
- Saving every dirty buffer at once is a UI convenience with no wire shape of its
  own: it issues one save per tab, in order, and keeps going after a failure so
  that one stale buffer does not strand the rest.

### 2.9 `h-agent trace <sessionId> [flags]`

Reads `<dataDir>/sessions/<sessionId>.jsonl` and reports what the log records.
It is strictly read-only: no event is appended, no lock is taken, and a running
session may be traced while its writer is still appending.

```text
h-agent trace <sessionId> [--json] [--summary] [--data-dir <dir>] [--data-log <file>] [--force]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--json` | bool | `false` | One JSON object on stdout instead of the human report. |
| `--summary` | bool | `false` | Omit the timeline. With `--json` the `timeline` and `events` members are absent rather than empty. |
| `--data-dir` | string | config `dataDir` | Read `<dir>/sessions/` instead of the configured data directory. |
| `--data-log` | string | — | Export every `data_inspect`/`data_query` call and its result as JSONL to `<file>` (missing parent directories are created; the export is the only write). |
| `--force` | bool | `false` | Overwrite an existing `--data-log` file; without it an existing file is refused with exit `1`. Requires `--data-log`. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

Each exported JSONL record has `v:1`, `session`, `callId`, `tool`, `turn`, `step`,
`callSeq`, `args`, and when the result was logged: `resultSeq`, `ok`, optional
`code`, `output`, and object `meta` (including `meta.sql` for raw SQL). A call
without a matching result keeps the result members absent, so an interrupted
run stays visible. The export is deterministic for a given session log and can
be replayed against the same source files to recompute the numbers.

The human report starts with `session <id>` and `log <path>`, then counts events,
turns, steps, tool calls and tool errors, approvals, `hook/rewrite` records, token
usage, unknown event types, sequence gaps and a partial tail. A `tools:` block
lists calls, errors and summed `durationMs`; a `timeline:` block prints one line
per event. The human layout is for a person, not a parser: field names are
guaranteed only in `--json`.

The JSON object has `session`, `path`, `summary`, and — unless `--summary` —
`timeline` and `events`:

- `summary.events`, `firstSeq`, `lastSeq`, `turns`, `steps`, `toolCalls`,
  `toolErrors`, `errors`, `failedTurns`, `cancelledTurns`, `approvals`,
  `hookRewrites`, `unknownTypes`, `seqGaps`, `partialTail`.
- `summary.tokens`: `input`, `output`, `cacheRead`, `cacheWrite`,
  `uncachedInput` (the sums of every `assistant/message` usage block).
- `summary.tools`: `[{name, calls, errors, durationMs}]`, sorted by calls then
  name.
- `timeline`: `[{seq, turn, step, type, summary}]`, in file order.
- `events`: the parsed event objects, unknown types included.
- `dataLog`: `{path, records}` when `--data-log` was given; otherwise absent.

Reading rules are the log's rules. Unknown event types are data: they are
counted, listed in `unknownTypes`, and their own timeline line says
`unknown event type <type>`. An unknown format version (`v` ≠ 1), a record whose
`session` is not `<sessionId>`, or a line that is not JSON is an error naming the
line and the path. A final line without a newline is not interpreted (a live
writer can be between the record and its terminator); `partialTail` is `true`
instead.

- **stdout**: the report only.
- **stderr**: `h-agent trace: <message>`, single line, prefixed.
- **Exit `0`**: report written, including an empty log. **`1`**: the session log
  is missing or unreadable, or a record is invalid. **`2`**: usage error
  (missing or invalid session id, unknown flag, missing `--data-dir` value).

### 2.10 `h-agent eval [flags]`

Runs the deterministic agent-loop eval. By default the provider is scripted,
not a real model: it exercises the real turn loop, append-only session log, tool
registry, executor, policy, and the event rows a later reader folds. It makes no
network or model call and reads no config or data directory. That default is not
a model benchmark; the numbers say nothing about a model's planning.

`--live` is the opposite trade: it reads the operator's config, builds the
configured provider (including fallback routes), and runs the named live tasks
through the same real agent, session store, tool registry, and file tools. It
does make network/model calls and may spend tokens. The live tasks assert
outcomes (a file exists, an answer is right), never a fixed tool-call count,
because a live model is allowed to reach the same outcome another way. Nothing
here is a statistically meaningful model benchmark; it is a smoke test that the
real provider, the real loop, and the tools agree.

`--gaia <file>` is a live, local-dataset mode: it reads a GAIA-style JSON array,
a HuggingFace `{"rows": [{"row": ...}]}` wrapper, or JSONL from disk and runs
each row through the same real agent, session store, tool registry, and file
tools as `--live`. It never downloads the gated `gaia-benchmark/GAIA` dataset or
asks for a HuggingFace token; the operator supplies the file (and any
attachments) locally. It does use the configured provider and may spend tokens. Web tools
follow the same config: `web_fetch` appears when the net client builds, and
`web_search` only when `search` is configured. Scoring is a local normalized
exact match, not the official leaderboard scorer.

`--general` selects the general-task cards: the embedded G1–G8 plus any extra
JSON card in `tests/golden/general/`. Without `--live`, it writes each card's
`seeds` and `fixture` into a temporary workspace and runs the card's checks
against them. **No model is called**, so the report says `agent=not-run`; a
`PASS` proves the card, its fixture, and its checker agree, not that an agent
can do the task. Checks marked `liveOnly` are skipped and counted.

With `--live`, `--general` loads the configured provider and runs the same cards
through the real agent, session store and tool executor. Only `seeds` are
written; `fixture` is never placed in the live workspace. The tool surface is
narrowed to the card's `allowedTools`, and `budget.toolCalls` is a hard limit:
an out-of-contract call returns a `tool_not_allowed` tool error, a call beyond
the budget returns `tool_budget_exhausted`, and either fails the card. Every check runs, including `liveOnly`. A card with `prompts` instead of
`prompt` (G5) runs each turn against the same workspace and session log; the
tool budget is shared across turns. This mode spends tokens and may run real
programs in the temporary workspace; a live `PASS` is evidence about one model
on one machine, not a benchmark. `--general` cannot be combined with `--gaia`
or `--live-task`, or with `--kernel`.

`--kernel` selects the kernel cards: the embedded K1–K8 plus any extra JSON
card in `tests/golden/kernel/`. It uses the same offline-fixture and live rules
as `--general`, the same `--task`, `--repeat`, `--baseline`, `--history`,
`--brief`, `--gate` and `--trend` flags, and the same narrowed tool surface and
tool-call budget. A live kernel report has `mode` `kernel-live` and carries an
optional `metrics` object with `passed`, `total`, `successRate`, `steps`,
`modelCalls`, `toolCalls`, `toolErrors`, `inputTokens`, `outputTokens`,
`cacheReadTokens`, `cacheWriteTokens`, `cacheReadCalls`, `uncachedInputTokens`,
`firstTokenMs`, `totalFirstTokenMs`, `firstTokenCalls`, `humanInterventions`,
`modelMs`, `toolMs`, `otherMs`, `latencyP50Ms` and `latencyP95Ms`.
`humanInterventions` counts `approval/request` rows. `cacheReadCalls` counts model
calls whose reported prompt had a non-zero cache read; `uncachedInputTokens` is
the prompt-side share that missed cache. `firstTokenMs` is the first model call's
TTFT, `totalFirstTokenMs` sums TTFT over model calls, and `firstTokenCalls`
counts calls that reported it. `modelMs` is the sum of logged model-call
durations, `toolMs` is the sum of tool-result `meta.durationMs`, and `otherMs`
is wall time minus both. The counts are per attempt, so `passed`/`total` in
`metrics` count attempts, not unique cards. `--kernel` and `--general` cannot
be combined.

A card can include a `command` check to prove a CLI capability rather than a
file shape:

```json
{"kind":"command","path":"office read --sheet Budget",
 "argv":["office","read","budget.xlsx","--sheet","Budget","--json"],
 "expectExit":0,"stdoutContains":["Budget","Hosting","Domain"],
 "stderrContains":[],"liveOnly":true}
```

The runner starts this H-Agent executable with `current_dir` set to the card
workspace, then checks the exit code and the requested substrings. `path` is a
report label, not a file path. A command check is normally `liveOnly: true`,
because it proves the live binary did the work; an offline fixture run skips it.
There is no timeout: a command that hangs hangs the eval.

`--repeat <n>` runs every selected card `n` times (`1..=10`) and reports each
attempt separately. The exit code still reflects all attempts: one failed
attempt fails the command, so a single lucky pass cannot hide a flaky card.

`--baseline <file>` records or compares one card-suite live run. When the file
does not exist, the run must pass every attempt, then the JSON report is written
there; a failing run refuses to create a baseline. When the file exists, it
must be a report for the same suite (`general-live` or `kernel-live`) and the
same model, and the command prints the per-card `passed/total` from the saved
run next to the current one. The `up` and `down` marks compare pass **rates**,
not raw counts, so a baseline recorded with `--repeat 1` can be compared with a
later `--repeat 3`. A baseline that has no result for one of the selected cards
is a usage error, not a silent `0/0`. Baseline comparison is informational: it
does not change the exit code or gate a release. Use one baseline path per
model and suite, since a mismatch is a usage error rather than a silent
comparison across models.

`--history <dir>` archives every card-suite live run as one pretty JSON file,
including a failing run. The file is a `general-live` or `kernel-live` report,
so it contains the per-attempt tasks, token counts, baseline comparison, gate
result when present, and the kernel metrics when the suite is `kernel`. Files
are named by UTC timestamp, process id, a per-process sequence, and the
sanitized model name; the timestamp is also inside the report as `recordedAt`.
`--history` does not archive offline fixture runs, because those are card
checks rather than model evidence.

`--brief <dir>` writes a self-contained improvement brief for each failed
attempt. One run gets its own `<dir>/<timestamp>-<pid>-<sequence>/` directory
with `index.md` and one Markdown file per failed card. A card brief carries the
failing checks, the final answer, token and tool counts, the retained workspace
when `--keep` was set, a repro command, and the rule against editing an
expectation just to turn a run green. The index is written even when nothing
failed, so an empty result is still recorded. The index also records the run's
pass rate with its Wilson 95% interval and any flaky cards. `--brief` needs a card suite and
`--live`, and cannot be combined with `--list`; it does not change the run
itself or its exit code.

`--trend` is the read-only view of a history directory. It needs a card suite
and `--history`, but no provider; it prints the newest ten runs, oldest first,
with model, repeat count, and `passed/total`. `--trend --json` returns the same
data as one object. A history file that does not parse is counted as skipped
and reported on stderr; a directory with files but no readable runs exits `1`.

`--gate` turns the baseline comparison into a regression gate. It requires a
card suite, `--live` and `--baseline <file>`, and that baseline must already
exist: bootstrap one with a passing `--baseline` run before using `--gate`. A
card is a regression when its pass rate is lower than the saved baseline and
it is failing: fewer than half of its attempts passed, including zero. A card
that passed at least half of its attempts but not all is jitter: it is printed
as `jitter (not gated)` and does not fail the gate, because one flaky attempt
against a 1/1 baseline is not a demonstrated regression. Without `--repeat`
every card has one attempt, so a pass-to-fail flip is still a hard regression.
A gate failure prints the regression and exits `1`; equal or better rates
pass. Without `--gate`, baseline comparison changes neither the exit code nor
the report's success.

```text
h-agent eval [flags]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--json` | bool | `false` | One JSON object on stdout instead of the human report. |
| `--list` | bool | `false` | List the task names and descriptions; run nothing. With `--general`, list the loaded cards (embedded G1–G8 plus extras). With `--live`, list the live tasks. |
| `--task <name>` | string | all tasks | Run only this task; `--task=<name>` is accepted too. With `--general` or `--kernel`, a card id such as `G2` or `K3` (case-insensitive). |
| `--general` | bool | `false` | Run the loaded general-task cards (embedded G1–G8 plus extras). Offline fixture checks by default; with `--live`, a real-model run with narrowed tools and the card budget. Cannot be combined with `--gaia`, `--live-task` or `--kernel`. |
| `--kernel` | bool | `false` | Run the loaded kernel cards (embedded K1–K8 plus extras). Same offline and live rules as `--general`; a live run also reports the kernel metrics object. Cannot be combined with `--gaia`, `--live-task` or `--general`. |
| `--live` | bool | `false` | Use the configured real provider instead of the scripted one. |
| `--model <id>` | string | config `model` | Model override for `--live` or `--gaia`. Requires `--live` or `--gaia`. |
| `--live-task <n>` | string | all live tasks | Run only this live task: `read_file`, `write_file`, `answer`, `tool_call`, `tool_select_grep`, `tool_error_recovery`, `tool_search_discovery`, or `latency_probe`. Requires `--live`. |
| `--gaia <file>` | string | — | Run a local GAIA-style JSON/JSONL dataset against the configured provider. |
| `--gaia-level <n>` | string | all levels | Keep only Level `1`, `2`, `3`, or `all`. Requires `--gaia`. |
| `--gaia-limit <n>` | integer | no limit | Run at most this many selected GAIA rows. Requires `--gaia`. |
| `--repeat <n>` | integer | `1` | Run each card in the selected suite this many times (`1..=10`). Requires `--general` or `--kernel`, and `--live`. |
| `--baseline <file>` | string | — | Record a passing card-suite live run, or compare against a saved one for the same model. Requires `--general` or `--kernel`, and `--live`; cannot be combined with `--list`. |
| `--history <dir>` | string | — | Archive every card-suite live run as JSON in this directory. Requires `--general` or `--kernel`, and `--live` or `--trend`. Cannot be combined with `--list`. |
| `--brief <dir>` | string | — | Write an improvement brief for each failed card-suite live attempt, one run directory per command. Requires `--general` or `--kernel`, and `--live`; cannot be combined with `--list`. |
| `--trend` | bool | `false` | Print the newest ten runs from `--history`; runs nothing and loads no provider. Requires `--general` or `--kernel`, and `--history`. Cannot be combined with run flags. |
| `--gate` | bool | `false` | Exit `1` when any card's pass rate is below `--baseline`. Requires `--general` or `--kernel`, `--live`, and `--baseline`; the baseline must already exist, and `--list` cannot be combined. |
| `--keep` | bool | `false` | Keep each task's temporary workspace and data directory. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

The scripted tasks are:
`read_one_file` (tool result is fed back), `write_one_file` (the file really
exists), `tool_error_is_visible` (a missing file is a visible tool error), and
`answer_without_tool` (a plain final answer).

The live tasks are `read_file` (read a fixture through a real tool and answer
with its word), `write_file` (write `alpha.txt` through a real file tool),
`answer` (a plain answer, no tool required), `tool_call` (a greeting plus a
request to call one tool), `tool_select_grep` (choose content search over
guessing), `tool_error_recovery` (one visible missing-file error, then write and
read it back), and `tool_search_discovery` (discover a long-tail glob tool
through `tool_search`). `latency_probe` repeats the greeting/tool-call shape as
a timing sample; it is not part of the default `--live` set, so a normal smoke
run spends no extra model call. It is reported when selected with
`--live-task latency_probe`, does not enter the correctness denominator, and
gates the exit code only when it is the only selected task.

A GAIA row needs `task_id`, `Question`, `Level`, and `Final answer`; `file_name`
and `file_path` are optional. Both the official capitalized field names and
`taskId`/`question`/`level`/`finalAnswer`/`fileName`/`filePath` are accepted.
When an attachment is named, `file_path` is tried first and `file_name` after
it, relative to the dataset file's directory (also trying `2023/validation/`
and `attachments/` for a bare file name). The file is copied into the task
workspace and its local path is appended to the prompt. `--gaia` cannot be
combined with `--list`, `--task`, or `--live-task`.

Without `--json`, each scripted or live task prints one line:

```text
PASS read_one_file steps=2 tools=1 errors=0 tokens=23/10 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=23 model=0ms wall=5ms
```

followed by an indented `- <failure>` for every failed check, and a final
`<passed>/<total> tasks passed; correctness <n>/<n>, latency probes <n>/<n>`.
A failed latency probe is marked `WARN` instead of `FAIL`; it does not fail
the command while a correctness task also ran. With `--keep`, a task also prints
`  kept: <path>`; without it, the temporary directory is removed on a best-effort
basis.

GAIA mode has its own human report: one line per row with the task id, level,
steps, tool calls, tool errors, tokens, and wall time, then
`<passed>/<total> correct (<accuracy>%)`. A failed row also prints an indented
`- <failure>`; with `--keep`, it prints `  kept: <path>`.

General mode prints one line per card and a summary that cannot be read as a
model result:

```text
PASS fixture G1 Two-source research note checks=4 skipped=0 wall=2ms
PASS fixture G2 DOCX with a table checks=3 skipped=1 wall=6ms
...
8/8 fixtures passed; agent=not-run; live-only checks skipped=2
```

A failed check prints an indented `- <failure>`; with `--keep`, the card's
temporary directory is printed as `  kept: <path>` and survives the run.

`--general --live` prints one line per card and a summary naming the model:

```text
PASS live G1 Two-source research note checks=4 steps=3 tools=3 errors=0 tokens=2871/288 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=2871 model=3100ms tools=800ms other=362ms wall=4262ms
PASS live G2 DOCX with a table checks=4 steps=7 tools=7 errors=0 tokens=14174/1419 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=14174 model=18500ms tools=4000ms other=549ms wall=23049ms
...
8/8 live tasks passed; correctness 8/8, latency probes 0/0; model=auto/deepseek-v4.1-flash
pass rate: 8/8 (100.0%), Wilson 95% CI [67.6%, 100.0%]
```

The `pass rate:` line always follows the summary. It repeats `passed/total`
with its percentage and the two-sided Wilson score interval at 95% (`z = 1.96`)
over attempts, so a small suite is not read as a precise rate: 9/9 has a 95%
interval of `[70.1%, 100.0%]` and 8/9 of `[56.5%, 98.0%]`. A `--repeat` run
also prints `flaky cards: <id> <passed>/<total>, ...` when any card passed
some attempts but not all of them.

With `--repeat 3`, each line is tagged `#<attempt>/3` after `live` and the
summary counts attempts rather than cards:

```text
PASS live #1/3 G1 Two-source research note checks=4 steps=3 tools=3 errors=0 tokens=2871/288 wall=4262ms
...
24/24 live attempts passed (repeat=3); model=auto/deepseek-v4.1-flash
per card: G1 3/3, G2 3/3, G3 3/3, G4 3/3, G5 3/3, G6 3/3, G7 3/3, G8 3/3
pass rate: 24/24 (100.0%), Wilson 95% CI [86.2%, 100.0%]
```

`tools` is the number of tool calls, not model steps; for a multi-turn card it
is the total across turns. A failed card prints its failures and, with
`--keep`, the surviving workspace.

`--kernel --live` uses the same line shape. After the passed summary it prints
one aggregate line:

```text
kernel: success=6/8 (75.0%) steps=31 tools=24 errors=2 tokens=18000/900 cache=1200/300 hits=2 uncached=1500 ttft=900/2400 calls=5 interventions=1 model=12000ms tools=800ms other=400ms p50=1200ms p95=4200ms
```

The counts are attempt sums; `firstTokenMs` is the first model call per attempt,
`totalFirstTokenMs` sums call-level TTFT, and `firstTokenCalls` counts calls that
reported it. `uncachedInputTokens` is prompt-side input that missed cache.
`p50`/`p95` use nearest-rank over the attempt elapsed times. They describe this
run, not a stable latency distribution.

`--trend` prints the newest ten archived runs without calling a model:

```text
history: .h-agent/eval-history (2 runs)
  2026-12-04T09:00:00Z  auto/deepseek-v4.1-flash  repeat=1  8/8
  2026-12-04T10:30:00Z  auto/deepseek-v4.1-flash  repeat=3  23/24
```

With `--gate`, a regression is printed after the baseline lines and changes the
exit code to `1`; a card that dropped but still passed at least half of its
attempts is printed as jitter instead and leaves the exit code alone:

```text
gate: FAIL
  - G6 1/3 is below baseline 1/1
gate: pass
  - jitter (not gated): G6 2/3 vs baseline 1/1
```

`--list` prints one line per task (`name`, padded, then description).
`--list --live` lists the live tasks instead. `--list --json` is a single object:

```json
{"tasks": [{"name": "read_one_file", "description": "..."}]}
```

`--json` (without `--list`) is one object with `passed`, `total`,
`correctness` (`{passed,total}`), `latency` (`{passed,total}`), and `tasks`.
Each task report has `task`, `kind` (`correctness` or `latency`), `passed`,
`steps`, `toolCalls`, `toolErrors`, `toolNames`, `requests`, `inputTokens`,
`outputTokens`, `cacheReadTokens`, `cacheWriteTokens`, `cacheReadCalls`,
`uncachedInputTokens`, `firstTokenMs`, `totalFirstTokenMs`, `firstTokenCalls`,
`elapsedMs`, `modelMs`, `finalText`, `error`, `failures`, and optionally
`keptDir` when `--keep` is used. `error` is a string or `null`; `failures` is an
array (empty on success). `--task` and `--list` cannot be combined.

`--general --json` is one object with `mode` (`general-offline`), `agentRan`
(always `false`), `passed`, `total`, and `tasks`. Each general task report has
`id`, `title`, `passed`, `checks`, `skipped`, `elapsedMs`, `failures`, and
optionally `keptDir`. `--general --list --json` is one object with `mode`
(`general`), `agentRan` (`false`), and `tasks`; each list entry has `id`,
`title`, `kind`, `summary`, `promptTurns`, `allowedTools`, `requires`, `steps`,
and `toolCalls`. `--kernel --json` and `--kernel --list --json` use the same
shapes with modes `kernel-offline` and `kernel`.

`--general --live --json` is one object with `mode` (`general-live`), `agentRan`
(`true`), `model`, `recordedAt`, `repeat`, `passed`, `total`, `tasks`, `stats`,
and optional `baseline` and `gate`. `stats` carries `passed`, `total`, `rate`,
`wilson95Low`, `wilson95High`, `stableCards` (cards that passed every attempt),
and `flakyCards` (objects with `id`, `passed`, `total` for cards that passed
some attempts but not all). Each task report has `id`, `title`, `attempt`,
`passed`, `checks`, `steps`, `modelCalls`, `toolCalls`, `toolErrors`, `inputTokens`,
`outputTokens`, `cacheReadTokens`, `cacheWriteTokens`, `cacheReadCalls`,
`uncachedInputTokens`, `firstTokenMs`, `totalFirstTokenMs`, `firstTokenCalls`,
`humanInterventions`, `modelMs`, `toolMs`, `otherMs`, `elapsedMs`, `finalText`,
`error`, `failures`, and optionally `keptDir`.
`attempt` is the 1-based repetition index; without `--repeat` it is `1`.
`recordedAt` is the UTC timestamp of the report. `finalText` is the last turn's
final answer. `error` is a setup/runtime error string or `null`; `failures` is
an array and is empty on success. `--kernel --live --json` uses the same object
with `mode` (`kernel-live`) and an `metrics` object carrying `passed`, `total`,
`successRate`, `steps`, `modelCalls`, `toolCalls`, `toolErrors`, `inputTokens`,
`outputTokens`, `cacheReadTokens`, `cacheWriteTokens`, `cacheReadCalls`,
`uncachedInputTokens`, `firstTokenMs`, `totalFirstTokenMs`, `firstTokenCalls`,
`humanInterventions`, `modelMs`, `toolMs`, `otherMs`, `latencyP50Ms`, and
`latencyP95Ms`. With `--baseline`, `baseline` has `path`,
`recorded` (true when this run wrote the file), `model`, `repeat`, and `tasks`;
each baseline task has `id`, `passed`, `total`, `currentPassed`, and
`currentTotal`, where `passed`/`total` are the saved run and
`currentPassed`/`currentTotal` are this run. With `--gate`, `gate` has `failed`,
`regressions`, and `jitter`; each regression and each jitter entry has `id`,
`baselinePassed`, `baselineTotal`, `currentPassed`, and `currentTotal`.
`regressions` are the gate failures; `jitter` are the below-baseline cards
that still passed at least half of their attempts. `--general --live
--list` keeps the list shape above and does not load a provider.

`--trend --json` is one object with `mode` (`general-history` or
`kernel-history`), `dir`, `total`, `skipped`, and `runs`; each run has `file`,
optional `recordedAt`, `model`, `repeat`, `passed`, and `total`. `total` counts
readable runs; `skipped` counts files that were not readable or had no tasks.

`--gaia --json` is one object with `dataset`, `model`, `passed`, `total`,
`accuracy`, `warnings`, and `tasks`. Each GAIA task report has `taskId`, `level`,
`correct`, `prediction`, `answer`, `steps`, `toolCalls`, `toolErrors`,
`requests`, `inputTokens`, `outputTokens`, `elapsedMs`, `modelMs`, `error`,
`failures`, and optionally `keptDir`. `warnings` is an array (for example when
the web client could not be built).

- **stdout**: the human report, the task list, or one JSON document.
- **stderr**: `h-agent eval: <message>`, one line, prefixed.
- **Exit `0`**: every selected correctness task or GAIA row passed; a selected
  latency probe does not change this unless no correctness task was selected.
  **`1`**: at least one correctness task or the only selected latency probe
  failed, including a setup failure after a model is configured, a `--gate`
  regression, or a history directory with files but no readable runs. **`2`**:
  usage error (unknown flag, missing or empty `--task` value, unknown task name,
  `--model`/`--live-task` without `--live` or `--gaia`, unknown live task,
  `--live` or `--general --live` with no model configured, `--gaia` with
  `--list`/`--task`/`--live-task`, `--gaia-level` or `--gaia-limit` without
  `--gaia`, `--general` or `--kernel` with `--gaia`/`--live-task`, `--general`
  with `--kernel`, `--general --list` or `--kernel --list` with `--task`,
  `--repeat` or `--baseline` without a card suite and `--live`, `--repeat`
  outside `1..=10`, `--baseline` with `--list`, a baseline recorded for a
  different model, `--history` without a suite and a live run or `--trend`,
  `--brief` without a suite and `--live` or with `--list`, `--trend` without a
  suite and `--history` or with run flags, `--gate` without a suite, `--live`
  and `--baseline` or with a baseline file that does not exist, or `--list`
  together with `--task`).

### 2.11 `h-agent verify [flags]`

Reads `.h-agent/environment.json` from the workspace and runs the commands under
`verify.test`, then `verify.lint`, then `verify.build`, in that order. This is
the executing counterpart of the `environment` tool: the tool reports the
declarations and starts nothing; this command is the operator's explicit request
to run them. A missing manifest, or a section with no commands, is exit `1`,
because "nothing to run" is not "verified".

```text
h-agent verify [--workspace <dir>] [--sandbox <mode>] [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>] [--only <kind>] [--timeout-ms <n>] [--dry-run] [--remote-check] [--json]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--workspace <dir>` | string | current directory | Workspace root to read the manifest from and run commands in. |
| `--sandbox <mode>` | string | config `sandbox` | `read-only`, `workspace-write` or `full-access`. Config grants for extra read/write paths and network apply as in `chat`. |
| `--ssh <target>` | string | — | Run each selected command on an OpenSSH host. Requires `--ssh-workspace` and `--sandbox full-access`; the local workspace is where the manifest and the two-way marker probe run. Both sides must be writable; a read-only remote tree is unsupported. `--dry-run` skips the probe. |
| `--ssh-workspace <dir>` | string | — | Absolute POSIX directory on the SSH host where each command runs. Must be given with `--ssh`. |
| `--ssh-port <n>` | integer | `~/.ssh/config` | Non-default OpenSSH port, `1..65535`; requires `--ssh`. |
| `--ssh-identity <path>` | string | `~/.ssh/config` | Identity file passed to OpenSSH as `-i`; requires `--ssh`. |
| `--only <kind>` | string | all | Run only `test`, `lint` or `build`. |
| `--timeout-ms <n>` | integer | shell default (`120000`) | Per-command timeout, `1..600000`. |
| `--dry-run` | bool | `false` | Print the selected commands without starting a process. |
| `--remote-check` | bool | `false` | Run only the shared-tree probe and exit; requires `--ssh` and `--ssh-workspace`, does not read the manifest, and cannot be combined with `--dry-run`. |
| `--json` | bool | `false` | One JSON object on stdout instead of the human report. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

Each command is one `shell` call with `description` `verify.<kind>`, so it uses
the same `cmd.exe /c` (Windows) or `/bin/sh -c` (elsewhere) invocation, the same
danger check, and the same sandbox enforcer as the agent's shell. With `--ssh`
the enforcer is not attached to the remote process; the command reaches
`cd <remote-workspace> && /bin/sh -lc <command>` through `ssh` instead, and only
`full-access` is accepted because the remote account is the boundary. A non-zero
exit status is data and fails that command; a timeout, a sandbox refusal, a
blocked command, or a shell that cannot start also fails it. Every selected
command runs even after a failure, so the report covers the whole section rather
than stopping at the first red line. There is no approval prompt and no
escalation: the operator typed the command, and `--sandbox` is the boundary.
Nothing is appended to a session log. With `--ssh`, before the first command
(and not on `--dry-run`), H-Agent writes one marker under `.h-agent/` on each
side and reads it from the other side; if either direction is invisible it
prints `remote workspace check: …` and exits `1`, because the manifest and the
commands would otherwise describe different trees. A side that cannot be
written (a read-only mount or a permission failure) also exits `1` with
`remote workspace is not writable`; a read-only remote tree is unsupported,
not treated as read-only mode.

`--remote-check` stops after that probe. It requires `--ssh` and
`--ssh-workspace`, does not read `.h-agent/environment.json`, starts no command, and
cannot be combined with `--dry-run`. The human form prints one line:
`remote workspace check: ok (target=<target>, workspace=<remote>, local=<local>)`
on stdout, or `h-agent verify: remote workspace check: <reason>` on stderr and
exit `1`. With `--json` the object is a single fact rather than a verify report:
`{"ok": true, "workspace": "...", "remote": {target, workspace, port?}}` on
success, and the same object with `"ok": false` and `"error"` on failure. A
missing `--ssh` pair is a usage error (`2`), not a failed check, because no
remote tree was named.

The human report prints one `PASS` or `FAIL` line per command, then
`verify: <passed>/<total> passed (sandbox=<mode>)`. A failing command also prints
`code:` when the failure has one and an indented excerpt of its output, capped at
4 KiB / 80 lines; `--json` carries the full shell-capped output. With `--dry-run`
the lines are `DRY`, no process runs, and the summary says how many commands were
planned.

`--json` is one object:

```json
{
  "workspace": "E:\\work",
  "manifest": ".h-agent/environment.json",
  "sandbox": "workspace-write",
  "dryRun": false,
  "passed": 2,
  "total": 3,
  "commands": [
    {
      "kind": "test",
      "command": "cargo test --offline",
      "status": "pass",
      "exitCode": 0,
      "code": "",
      "durationMs": 1200,
      "output": "...",
      "truncated": false
    }
  ],
  "error": null
}
```

`status` is `pass`, `fail` or `planned`. A dry run keeps `passed` at `0`, sets
`exitCode` to `null`, `durationMs` to `0` and `output` to `""`. With `--ssh`
the object also carries `remote: {target, workspace, port?}`, including on a
dry run; that field is absent otherwise. `error` is a string
only when no command could be planned: a missing or invalid manifest, or an
empty selection. Those cases still produce this object and exit `1`; workspace,
config and sandbox setup errors are diagnostics on stderr instead, because no
report can be named yet.

- **stdout**: the human report or one JSON document.
- **stderr**: `h-agent verify: <message>`, single line, prefixed.
- **Exit `0`**: every selected command passed, `--remote-check` found one writable
  shared tree, or `--dry-run` planned at least one command. **`1`**: any selected
  command did not pass, the manifest is missing or invalid, the selection is
  empty, or `--remote-check` failed. **`2`**: usage error (unknown flag, missing
  value, invalid `--only`, invalid `--timeout-ms`, invalid `--sandbox`, invalid
  `--ssh-port`, SSH flags without their pair, `--remote-check` without
  `--ssh`/`--ssh-workspace`, `--remote-check` with `--dry-run`, or an
  unexpected positional).

### 2.12 `h-agent pr [flags]`

Renders a pull-request draft from one session. It is read-only by default: it
reads `<dataDir>/sessions/<id>.jsonl`, asks git for the workspace state, and
prints Markdown. It never creates a branch, commit or pull request, and never
calls GitHub. `--verify` is the only flag that starts processes; it runs
the same `.h-agent/environment.json` sections and the same sandbox as `agent
verify`, or the same OpenSSH path when `--ssh` is given.

`--publish` is the explicit write path. It refuses a dirty working tree, and it
refuses to continue when `--verify` failed. It may create one local branch at
`HEAD`, pushes it with `git push --set-upstream` (never force), and then calls
the GitHub REST API to open the pull request. It never commits, never stages
anything, and never rewrites an existing branch; an existing `--branch` must
already point at `HEAD`. `--publish` requires an explicit `--base` branch other
than `HEAD`.

```text
h-agent pr --session <id> [--data-dir <dir>] [--workspace <dir>] [--base <ref>]
          [--title <text>] [--verify] [--sandbox <mode>]
          [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>]
          [--timeout-ms <n>] [--diff]
          [--publish] [--repo <owner/name>] [--remote <name>]
          [--branch <name>] [--api <url>] [--provider <name>] [--as-draft] [--json]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--session <id>` | string | required | Session to describe. The log is `<dataDir>/sessions/<id>.jsonl`; empty, `.`, `..`, `/` and `\\` are usage errors. |
| `--data-dir <dir>` | string | config `dataDir` | Read sessions from this directory instead of the configured one. |
| `--workspace <dir>` | string | session's recorded workspace, else current directory | Workspace to inspect. It must exist and be a directory; the git root may be a parent. |
| `--base <ref>` | string | `HEAD` | Commit-ish to diff against. With `--publish` it is the base branch and is required; a value beginning with `-` or `HEAD` is a usage error there. |
| `--title <text>` | string | session title, then goal text, then `H-Agent session <id>` | Override the Markdown title. |
| `--verify` | bool | `false` | Run `verify.test`, `verify.lint` and `verify.build`, in that order. |
| `--sandbox <mode>` | string | config `sandbox` | `read-only`, `workspace-write` or `full-access`; only meaningful with `--verify`. |
| `--ssh <target>` | string | — | Run the verify commands on an OpenSSH host; requires `--verify`, `--ssh-workspace`, and `--sandbox full-access`. Runs the same two-way workspace probe as `verify`; both sides must be writable. |
| `--ssh-workspace <dir>` | string | — | Absolute POSIX directory on the SSH host; requires `--verify` and `--ssh`. |
| `--ssh-port <n>` | integer | `~/.ssh/config` | Non-default OpenSSH port, `1..65535`; requires `--verify` and `--ssh`. |
| `--ssh-identity <path>` | string | `~/.ssh/config` | Identity file passed to OpenSSH as `-i`; requires `--verify` and `--ssh`. |
| `--timeout-ms <n>` | integer | shell default (`120000`) | Per-command timeout, `1..600000`; only meaningful with `--verify`. |
| `--diff` | bool | `false` | Include a unified diff excerpt, capped at 32 KiB. |
| `--publish` | bool | `false` | Push the branch at `HEAD` and create the GitHub pull request or GitLab merge request. Requires a clean tree and `--base <branch>`. |
| `--repo <owner/name>` | string | derived from the remote URL | Repository for the code-host API. Must be exactly `owner/name` with safe characters. |
| `--remote <name>` | string | `origin` | Git remote to push to. The remote must exist and be fetchable by `git remote get-url`. |
| `--branch <name>` | string | current branch | Branch to create at `HEAD` and push. If it already exists, it must point at `HEAD`; the base branch cannot be the head. |
| `--api <url>` | string | `https://api.github.com` or `https://gitlab.com/api/v4` | Code-host REST API base. `http` is accepted only for loopback hosts; fragments and queries are rejected. |
| `--provider <name>` | string | `auto` | `github`, `gitlab` or `auto` (picked from the remote URL or API URL). |
| `--as-draft` | bool | `false` | Ask the code host to create the pull/merge request as a draft. Requires `--publish`. |
| `--json` | bool | `false` | One JSON object on stdout instead of the Markdown draft. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit `0`. |

The session log is parsed with the same strict reader as `h-agent trace`: records
are checked against `FORMAT_VERSION` and the requested session id. A final
record without a newline is reported as `partialTail` and ignored, not repaired.
An unknown event type is data and does not fail the draft. A missing log, an
empty log, a malformed record or a version/session mismatch is exit `1`.

Git is read at the repository root, with `--no-optional-locks` and without
external diff/textconv drivers. `status` lists untracked files; `diff --stat`
does not include them, so the draft says so. Status and stat are capped at 8 KiB
each; `--diff` is capped at 32 KiB. Caps are visible in the JSON booleans and as
a `[truncated at N bytes]` marker in the text. `changedFiles` counts every line
in `git status --porcelain=v1`, including untracked files.

The Markdown has four sections: **Summary** (session, workspace, goal, request
and last answer), **Changes** (branch, head, base, status and diff stat),
**Verification** (not run, passed, failed, or an error) and **Notes** (whether
the command is a draft or the body for `--publish`, and whether commands ran).
If verification fails, the draft is still printed and the exit status is `1`;
the report does not turn "something failed" into "verified". A failed command is
shown with its exit code, code and an output excerpt (4 KiB / 80 lines); the
JSON carries the shell-capped output.

Publish preflight is fail closed:

- For GitHub the token comes from `--token-stdin`, else `GITHUB_PAT`, `GITHUB_TOKEN` or
  `GH_TOKEN`, else `GITHUB_PAT`/`GITHUB_TOKEN`/`GH_TOKEN` in the file named by
  `H_AGENT_CREDENTIALS`, else the one token saved by `h-agent github save`
  (§2.17). For GitLab it comes from `--token-stdin`, else `GITLAB_TOKEN` or
  `GL_TOKEN`, else `GITLAB_TOKEN`/`GL_TOKEN` in the `H_AGENT_CREDENTIALS` file.
  The token is sent only in the `Authorization` (GitHub) or `PRIVATE-TOKEN`
  (GitLab) header and is never printed. For an HTTPS remote, the same token is
  supplied to the push as a scoped Git `http.extraheader` through the child
  environment, so it never appears in argv; SSH and local remotes use their own
  transport.
- The remote and repository are resolved before any write; `--repo` is
  mandatory when the remote URL does not name `owner/name`.
- The branch is created only after the token, remote, API and clean-tree checks
  pass. A branch that already exists at another commit is refused.
- A verification failure, a dirty tree, a token error, a body above 65,000
  bytes or a branch/base collision stops before push.
- `--publish` is the only path that writes a local branch, pushes, or calls the
  code-host API. The default path remains read-only.
- If the push succeeds but GitHub returns an error, the branch stays pushed;
  `publish.pushed` is `true` and `publish.error` says what GitHub said.

An existing pull request is not updated: GitHub's `422` is reported and the
branch stays pushed. Only the GitHub REST API is supported; GitLab and other
forges are not.

`--json` is one object, including the Markdown in `markdown`:

```json
{
  "title": "Add a greeting",
  "session": {
    "id": "20260101-120000-a1b2c3",
    "title": "Add a greeting",
    "status": "ended",
    "model": "gpt-4o-mini",
    "workspace": "E:\\work",
    "turns": 1,
    "steps": 2,
    "messages": 3,
    "toolCalls": 1,
    "events": 7,
    "firstSeq": 1,
    "lastSeq": 7,
    "partialTail": false,
    "archived": false,
    "goal": {
      "id": "g1",
      "text": "ship the greeting",
      "status": "active",
      "rounds": 0,
      "maxRounds": 3
    },
    "request": "Add a greeting",
    "outcome": "Implemented it."
  },
  "git": {
    "repo": "E:\\work",
    "branch": "master",
    "head": "abc1234",
    "base": "HEAD",
    "status": " M file.txt\\n?? new.txt\\n",
    "stat": " file.txt | 2 +-\\n 1 file changed, 1 insertion(+), 1 deletion(-)\\n",
    "diff": null,
    "clean": false,
    "changedFiles": 2,
    "statusTruncated": false,
    "statTruncated": false,
    "diffTruncated": false
  },
  "verify": null,
  "publish": null,
  "markdown": "# Add a greeting\\n...",
  "error": null
}
```

`session.goal` is `null` when no goal was folded. `session.workspace` is the
workspace recorded in `session/start`; `git.repo` is the repository root git
actually used. `verify` is `null` when `--verify` was not given. A `verify`
object has `ran`, `sandbox`, `passed`, `total`, `error` and `commands`; with
`--ssh` it also has `remote: {target, workspace, port?}`. Each
command has `kind`, `command`, `status`, `exitCode`, `code`, `durationMs`,
`output` and `truncated`. `status` is `pass`, `fail` or `planned`.

`publish` is `null` without `--publish`. With it, the object has `requested`,
`attempted`, `pushed`, `remote`, `branch`, `repo`, `api`, `pullRequest` and
`error`. `pullRequest` is `null` until GitHub returns one, then has `number`,
`url`, `state`, `draft` and `title`. `attempted` becomes `true` only after
preflight and before the first local write; `pushed` becomes `true` after a
successful `git push`. A publish failure keeps the Markdown and puts the reason
in `publish.error`; the top-level `error` remains for session/git failures.

On a session or git failure with `--json`, the same object is printed with
`error` set, `markdown` empty and whatever was read already retained; nothing is
invented. Usage errors never produce JSON.

- **stdout**: the Markdown draft, or one JSON object. On a successful human
  `--publish`, stdout is still only the Markdown body.
- **stderr**: `h-agent pr: <message>`, single line, prefixed. A successful human
  publish adds `h-agent pr: published #<n> <url>`; a publish failure adds
  `h-agent pr: publish: <message>`.
- **Exit `0`**: the draft was written, every selected verification command
  passed and, with `--publish`, the pull request was created. **`1`**: the
  session, git, verification or publish failed; the draft is still printed when
  the body exists. **`2`**: usage error (missing/empty `--session`, invalid id,
  unknown flag, missing value, invalid `--sandbox`, invalid `--timeout-ms`,
  invalid `--base`, publish-only flags without `--publish`, `--publish` without
  a base branch, invalid `--repo`/`--api`, SSH flags without `--verify` or
  without their pair, an invalid `--ssh-port`, or an unexpected positional).

### 2.13 `h-agent auth <command>`

OAuth 2.0 login for a provider that accepts bearer access tokens. A preset may
supply the public client registration; otherwise the operator supplies it in
`oauth` in `config.json`.

| Subcommand | Behaviour | Exit |
| --- | --- | --- |
| `login [--device\|--code] [--no-browser] [--manual-code] [--account <name>]` | Runs RFC 8628 device authorization, or the loopback authorization-code + PKCE flow when only `authorizeUrl` is set. `--manual-code` uses the provider's copy-code redirect and reads `code#state` from stdin instead of binding a loopback port. Prints the URL (and user code) before waiting; `--no-browser` never tries to open one. The `workbuddy` and `glm-coding-plan` presets use browser flows of their own; API-key lines store `H_AGENT_API_KEY`. `--account <name>` selects one stored account inside a built-in line; an empty name is the default account. | `0` logged in, `1` provider/IO failure, `2` bad flags |
| `status [--account <name>]` | Prints `not logged in`, or the token's expiry/scope and file path. No network. | `0`, or `1` for an unreadable token file |
| `logout [--account <name>]` | Removes this line and account's token file(s); a legacy file that belongs to another line is untouched. An absent file is still `0`. | `0` or `1` |
| `browser login <url> [--profile <name>] [--browser <chromium\|firefox\|safari>] [--timeout <sec>] [--json]` | Opens a visible Chromium (default; Edge/Chrome/Chromium, override with `H_AGENT_BROWSER`), Firefox (`--browser firefox`; override with `H_AGENT_FIREFOX`) or macOS Safari (`--browser safari`; shared cookie jar, no separate profile) window on `<url>` (Chromium/Firefox use a persistent profile under `<dataDir>/web-auth/browsers/<name>/`), asks the operator to sign in by hand and press Enter, then exports cookies (Chromium over CDP before closing; Firefox from `cookies.sqlite` after closing, using `node:sqlite`; Safari from `Cookies.binarycookies`) and saves them atomically to `<dataDir>/web-auth/<name>.json` (Windows DPAPI-sealed; other platforms plain JSON with mode `0600`; ≤2 MiB, ≤500 cookies). `<name>` defaults to `default` and must match `[A-Za-z0-9._-]{1,64}` (`-`/`.` prefixes rejected for files); `--timeout` is 5–300 seconds (default 180). Cookie values are never printed; the summary reports name, source URL, saved time, count and skipped cookies. | `0` saved, `1` browser/CDP/SQLite/IO failure, `2` bad flags or URL |
| `browser list [--json]` | Lists saved profiles with name, cookie count, saved time (UTC) and source URL; corrupt files are skipped with a warning on stderr and never leak cookie values. `--json` emits an array of `{name, savedAt, sourceUrl, cookieCount}`. | `0` or `1` |
| `browser logout <name> [--json]` | Removes the cookie profile file and its persistent browser profile directory. An unknown profile is `1`. `--json` reports `{name, cookieFileRemoved, browserProfileRemoved}`. | `0`, `1` or `2` |
| `email login --provider <google\|microsoft> [--client-id <id>] [--client-secret <secret>] [--profile <name>] [--tenant <name>] [--device] [--no-browser] [--json]` | Interactive OAuth login for the local `email` tool. By default runs authorization-code + PKCE on a `127.0.0.1` loopback callback; `--device` runs the RFC 8628 device-code flow (POST the provider's device endpoint, print `verification_uri` + `user_code`, never `device_code`, then poll the token endpoint with `grant_type=urn:ietf:params:oauth:grant-type:device_code` handling `authorization_pending`, `slow_down` (+5s interval), `expired_token` and `access_denied`). `--provider` (or `H_AGENT_EMAIL_OAUTH_PROVIDER`) chooses Google (`https://mail.google.com/`, `access_type=offline&prompt=consent`) or Microsoft (`--tenant` default `common`, scope `offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send`). Client id comes from `--client-id` or `H_AGENT_EMAIL_OAUTH_CLIENT_ID`; optional secret from `--client-secret` or `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`. Saves `{v,provider,tokenUrl,clientId,clientSecret?,refreshToken,scope?}` atomically to `<dataDir>/email/oauth/<profile>.json` (Windows DPAPI-sealed; other platforms plain JSON with mode `0600`; profile `[A-Za-z0-9._-]{1,64}`, default `default`). Refuses a token response without `refresh_token`. Prints the authorization URL (or device code prompt) before waiting; never prints the authorization code, device code, refresh token or client secret; `--json` reports metadata only. | `0` saved, `1` callback/token/IO failure, `2` bad flags |
| `email status [--profile <name>] [--json]` | Prints `not logged in (profile <name>)` or the profile's provider/path metadata; never prints the refresh token or client secret. `--json` emits `{profile,loggedIn,provider?,tokenUrl?,clientId?,hasClientSecret?,scope?,path?}`. | `0`, or `1` for an unreadable/corrupt profile |
| `email logout [--profile <name>] [--json]` | Removes `<dataDir>/email/oauth/<profile>.json`; absent is still `0`. `--json` reports `{profile,removed}`. | `0`, `1` or `2` |

Email OAuth profiles are consumed by the local `email` tool when no credential environment variable is set: `EmailConfig::from_env_with_dir` loads `<dataDir>/email/oauth/<profile>.json` (`H_AGENT_EMAIL_PROFILE` selects the name, default `default`) as a refresh-token configuration and exchanges it for an access token on each tool call (cached in memory near expiry); explicit `H_AGENT_EMAIL_PASSWORD` / `H_AGENT_EMAIL_OAUTH_TOKEN` / refresh-token env vars take precedence. Profile files are DPAPI-sealed on Windows (plain legacy files stay readable on Windows) and plain JSON with mode `0600` on other platforms; use `auth email logout` to delete them.

Browser login profiles are for sites with interactive sign-in rather than an OAuth
API. `web_fetch` and `research` accept an optional `auth` profile name: the tool
loads `<dataDir>/web-auth/<name>.json` before any network call and adds a
`Cookie` header containing only cookies whose domain (host-only or leading-dot
domain), path, `secure` (HTTPS only) and expiry match the target URL; `research`
sends these cookies only on page fetches, never on search requests. `auth` and an
explicit `Cookie` header are mutually exclusive (`bad_args`); a missing or
corrupt profile fails with `web_auth_unavailable` before any request. Cookies are
dropped on cross-origin redirects by the HTTP client, result `meta.auth` records
only the profile name, and cookie values never appear in tool output, CLI output
or diagnostics. Profile files are DPAPI-sealed on Windows (plain legacy files stay readable on Windows) and plain JSON with mode `0600` on other platforms; use `auth browser logout` to delete both saved cookies and browser storage. `--browser firefox` launches Firefox with `--profile <dir> --no-remote --new-instance`, closes it on Enter, and reads `moz_cookies` from `cookies.sqlite`; it requires a Node build with `node:sqlite` (Node 22.5+). `--browser safari` is macOS-only: it runs `open -a Safari <url>`, leaves the shared Safari window open, and on Enter exports `~/Library/Cookies/Cookies.binarycookies` (or `H_AGENT_SAFARI_COOKIES`, falling back to Safari's container path); non-macOS hosts fail before spawning the helper.

Configuration: `oauth.preset` selects any built-in subscription id from
`crates/config/src/subscription/mod.rs` and fills that subscription's public endpoints
and client id when the line uses OAuth. The catalog also fixes the wire dialect
and default base URL for both `oauth.preset` and `provider`; adding an API-key
line does not require a client registration. Without a preset, `oauth.clientId` and
`oauth.tokenUrl` are required; one of `oauth.deviceAuthorizationUrl` or
`oauth.authorizeUrl` selects the flow. `oauth.scope`, `oauth.audience`,
`oauth.clientSecret`, `oauth.redirectUri`, `oauth.copilotTokenUrl` and
`oauth.tokenStyle` (`form` or `json`) are optional. `redirectUri` must be
`http://127.0.0.1:<port>/<path>` or `http://localhost:<port>/<path>`; port `0`
binds an ephemeral port. Endpoints must be HTTPS except loopback (tests).
`oauth.tokenFile` defaults to `<dataDir>/oauth/<canonical-line>.json` for a built-in
subscription line, and to `<dataDir>/oauth.json` for a custom OAuth client. A
non-empty value is an explicit single-file override.
`oauth.account` names an account inside a built-in line (1–32 ASCII letters,
digits, `_` or `-`; empty is the default account). A named account writes
`<dataDir>/oauth/<canonical-line>.<account>.json` and has no legacy fallback;
the default account keeps the path above. `oauth.account` and `oauth.tokenFile`
are mutually exclusive, because an explicit file is one shared override.
`h-agent auth login|status|logout --account <name>` selects the account for that
invocation without editing `config.json`. The pre-multi-line `<dataDir>/oauth.json`
is still read as a fallback for the default account when it records the same
preset as the active line; it is never used for another line or a named account.
Switching lines or accounts therefore keeps each credential file instead of
replacing the previous one.

The token file holds the refresh token. It is written atomically and, on Unix,
mode `0600`; on Windows it is encrypted with the current user's DPAPI key. The
access token is resolved once per LLM request, not once per process, so an
expired token is refreshed by the request that needs it. Refresh is serialized
by an in-process mutex and a `<token>.lock` file lock, so two `h-agent web`
processes cannot rotate the same refresh token twice. Only `accessToken` is sent
to the provider; no command prints it. A provider that expects
`Authorization: Bearer` gets one even on the Anthropic or Gemini dialect; a
static API key keeps `x-api-key`/`x-goog-api-key`.

The `anthropic` preset adds the Claude Code identity system prefix and the
`anthropic-beta`/`user-agent`/`x-app` headers its subscription endpoint checks.
`h-agent auth login --manual-code` uses Anthropic's copy-code redirect
(`https://platform.claude.com/oauth/code/callback`), prints the URL, and reads
the pasted `code#state` from stdin, so a remote shell never needs a loopback
port. The `openai-codex` preset uses ChatGPT's `/backend-api/codex/responses`,
reads `chatgpt_account_id` from the access-token claim into
`chatgpt-account-id`, and sets `store:false`. The `openrouter` preset exchanges
a code for a permanent API key and has no refresh token. API-key lines in the
catalog (`relayone`, `opencode-zen`, `claude-api`, `cline-pass`, `command-code`,
`opendesign`, `qianwen-token-plan`, `alibaba-token-plan`, `tencent-tokenhub`,
`glm-coding-plan-key`, `glm-coding-plan-key-intl`, `xiaomi-mimo`,
`volcengine-ark`, `qianfan-token-plan`, `longcat`, `opencode-go`,
`ollama`, `step-code`, plus their regional variants) work the same way:
`h-agent auth login` reads `H_AGENT_API_KEY` once and stores it in the token file,
and later requests use that file before the environment variable. `claude-api`
speaks Anthropic Messages without the Claude Code OAuth identity headers;
`opencode-zen` speaks Responses; the rest speak OpenAI Chat Completions. The
`workbuddy` preset has no OAuth
client id or RFC 8628 token URL; it creates a browser state at
`<backend>/v2/plugin/auth/state`, polls `<backend>/v2/plugin/auth/token`, and
refreshes at `<backend>/v2/plugin/auth/token/refresh` with `x-refresh-token`
and `x-auth-refresh-source`. The token file also carries `domain` and `backend`.
CN defaults to `https://copilot.tencent.com` / `www.codebuddy.cn`; a
`region: intl` selection uses `https://www.workbuddy.ai`. Chat requests carry the CodeBuddy
identity headers; the international deployment additionally needs the
conversation-id header group, generated when the client is built.

The `glm-coding-plan` and `glm-coding-plan-intl` presets also have no RFC 6749
endpoints. `h-agent auth login` posts `{provider: "bigmodel"|"zai"}` to
`https://zcode.z.ai/api/v1/oauth/cli/init`, prints the returned `authorize_url`,
polls `GET .../oauth/cli/poll/{flow_id}` with the same 64-hex bearer, then
exchanges the returned OAuth access token for a Coding Plan key
(`{apiKeyId}.{secretKey}`) through the business plane. The CN business plane
uses the raw access token; the international one first exchanges it at
`/api/auth/z/login`. The key is created under the name
`agent-glm-coding-plan` and stored as the token file's `accessToken`; its
`expiresAt` is zero because the key has no expiry field. The `-key` and
`-key-intl` variants skip the browser flow and store `H_AGENT_API_KEY`.

The `minimax-code` and `minimax-code-global` presets use RFC 8628 device
authorization against `account.minimax.cn` / `account.minimax.io` with the
public client `mcode-public`, scope `agent.default`, audience `agent-backend`,
and PKCE S256: the challenge is sent with the device request, the verifier with
every token poll and refresh. The model surface is Anthropic Messages at
`https://agent.minimax.cn/mavis/api/v1/llm/v1` (`.../minimax.io/...` globally),
with `anthropic-beta: interleaved-thinking-2025-05-14` and
`user-agent: MiniMaxAgent`; it does not receive the Claude Code system prefix.

The `github-copilot` preset runs GitHub's device flow with the public client id
and scope `read:user`, then exchanges the GitHub access token at
`oauth.copilotTokenUrl` for a short-lived Copilot token. The GitHub token is
kept as the refresh token; expiry uses `expires_at` (Unix seconds), not
`expires_in`. The Copilot response's `proxy-ep` selects the API host
(`proxy.` becomes `api.`), falling back to
`https://api.individual.githubcopilot.com`. Requests carry the published editor
and integration headers. An explicit `baseUrl`/`H_AGENT_BASE_URL` pins the host
and disables the token-provided one.

---

### 2.14 `h-agent mcp <command>`

Two jobs share one name. `list`/`enable`/`disable`/`install`/`update`/`remove`
edit the servers in `config.json`; `login`/`status`/`logout` manage OAuth 2.0 for
one HTTP server. The first bare word picks the owner, so an existing script keeps
its spelling.

```text
h-agent mcp list [--json]
h-agent mcp enable <name>
h-agent mcp disable <name>
h-agent mcp install --name <name> [--transport stdio|http]
                            [--command <program>] [--arg <value>]...
                            [--url <url>] [--env <K=V>]... [--header <K=V>]...
                            [--timeout-ms <n>]
                            [--allow-tool <name>]... [--deny-tool <name>]...
h-agent mcp import [--from <codex|claude-code|kimi-code|zcode|antigravity>]...
                   [--dry-run] [--json]
h-agent mcp preset list [--json]
h-agent mcp preset install <id> [--name <name>] [--access read-only|read-write]
                                    [--url <url>] [--oauth-client-id <id>]
                                    [--oauth-client-secret <secret>] [--json]
h-agent mcp update <name> [--new-name <name>] [--transport stdio|http]
                           [--command <program>] [--arg <value>]...
                           [--url <url>] [--env <K=V>]... [--header <K=V>]...
                           [--timeout-ms <n>]
                           [--allow-tool <name>]... [--deny-tool <name>]...
h-agent mcp remove <name>
h-agent mcp log [--limit <n>] [--json]
h-agent mcp login <server> [--no-browser] [--manual]
h-agent mcp status <server>
h-agent mcp logout <server>
```

**The roster.** `list` reports every configured entry, including disabled ones,
with `enabled`, `complete` and the validator's `problem` line. `disable` writes
`"disabled": true` and keeps the command, arguments, environment, URL, headers
and OAuth section; the runtime skips the entry, so no process is started and no
anonymous request is sent. `enable` clears the flag. `remove` deletes the whole
entry; it does not uninstall a package or delete a token file.

`install` adds one entry; a duplicate name is refused. It requires `--name` and
either `--command` or `--url`; `--transport` is inferred when omitted. Every
write takes `<config.json>.lock` across processes, validates the whole config
with the same loader the next process will use, keeps `config.json.bak`, and
replaces the file atomically. A failed validation leaves the old file in place.

`import` scans other coding agents' local user configurations for MCP servers:
Codex (`$CODEX_HOME/config.toml` or `~/.codex/config.toml`), Claude Code
(`$CLAUDE_CONFIG_DIR/.claude.json` or `~/.claude.json`), Kimi Code
(`$KIMI_CODE_HOME/mcp.json` or `~/.kimi-code/mcp.json`), ZCode
(`~/.zcode/cli/config.json`) and Antigravity (`~/.gemini/config/mcp_config.json`).
Without `--from` all sources are checked; `--from` may repeat. Only the name,
transport and command/URL are imported — environment variables, headers, tokens
and OAuth sections are not copied. Disabled source entries, project-scoped
entries, entries with `cwd`, a non-local executor/environment, a `${...}`
template, an unsupported transport or an invalid name are skipped and reported
individually; a name that already exists is skipped too. `--dry-run` prints the
scan without writing; `--json` prints one JSON object. The whole batch shares
install's lock, whole-config validation and backup. An unknown source is a usage
error; an explicitly named source whose config is missing or unreadable exits
`1`, while a missing source in the default all-sources scan is skipped.

`update <name>` replaces one entry's editable fields: `transport`,
`command`/`arg`, `url`, `env`, `header` and `timeoutMs`. It still needs either
`--command`/`--arg` or `--url`; `disabled` and `oauth` are left alone, so saving a
command cannot silently drop an authorization. `--new-name` moves the entry key
after a conflict check; a name already used by another server is refused. Without
it the name is the identity and stays fixed. The write path shares install's
lock, whole-config validation and backup.

`--allow-tool` and `--deny-tool` are repeatable and write `allowedTools` /
`deniedTools`; both lists are replaced together on every `install`/`update`, so
omitting them clears the previous rules. Matching is against the server's own
`tools/list` name, an empty allow list allows everything, and the deny list
always wins. Empty, duplicate or contradictory names are usage errors for the
flags (and validation errors for `config.json`). `readTools` is a per-entry list
of documented read-only remote tool names: an exposed tool on that list is
registered with an allow rule (no per-call approval prompt), while every other
exposed tool — writes and unclassified tools — still asks before running. A read
tool outside `allowedTools` or inside `deniedTools` is simply hidden (overlap
with `deniedTools` is a validation error); entries without `readTools` keep the
ask-everything behavior.

`mcp preset list [--json]` prints the built-in remote connector presets. The
first set covers Google Workspace's hosted MCP servers: `gws-gmail` (email),
`gws-calendar` (calendar) and `gws-contacts` (contacts, People API), with each
provider's documented endpoint, read-only tools and write tools. `m365-workiq`
covers Microsoft 365 Work IQ's single hosted endpoint
(`https://workiq.svc.cloud.microsoft/mcp`, category `productivity`): read tools
`fetch`, `fetch_blob`, `call_function`, `ask`, `retrieve`, `list_agents`,
`get_schema`, `search_paths` and write tools `create_entity`, `update_entity`,
`delete_entity`, `do_action`; it requires a Work IQ-enabled tenant and delegated
Entra sign-in. `mcp preset
install <id>` adds one entry with `transport: "http"`, an `oauth: {}` block (or
`--oauth-client-id`/`--oauth-client-secret` when pre-registered) and the
documented `readTools`. `--access read-only` (the default) sets `allowedTools`
to the read list and puts the write list in `deniedTools`; `--access read-write`
exposes every advertised tool while only `readTools` skip approval, so sending
mail or changing/deleting events still asks. `--name` overrides the entry name
(default: preset id), `--url` overrides the endpoint. Installation does not
bundle or run an OAuth client: authorize afterward with `h-agent mcp login
<name>`, reusing the existing metadata discovery, token file storage and
loopback callback. Preset install accepts only the flags shown above plus
`--json`; unknown presets and invalid access values are usage errors, duplicate
names exit `1`.

`mcp log [--limit <n>] [--json]`
reads `<dataDir>/mcp/connections.jsonl` newest first, default 20 and at most 200;
runtime wiring and every real `probe` append a record, while secrets and header
values are never logged.

```json
{
  "mcp": {
    "servers": [
      {
        "name": "remote",
        "url": "https://mcp.example.test/mcp",
        "oauth": {}
      },
      {
        "name": "local",
        "transport": "stdio",
        "command": ["npx", "-y", "@modelcontextprotocol/server-filesystem", "."],
        "disabled": true
      }
    ]
  }
}
```

**OAuth.** `login` reads `mcp.servers[].oauth`. An empty object asks for RFC 9728
protected-resource metadata and RFC 8414 authorization-server metadata; explicit
`authorizationUrl`/`tokenUrl` skip discovery, and `registrationUrl`/`clientId`
choose dynamic registration or a pre-registered public client. If no well-known
document names an authorization server, an unauthenticated request that answers
`401` with `WWW-Authenticate: Bearer resource_metadata="..."` supplies the
metadata URL; a `405` or `200` is not a challenge and is ignored. Without
`clientId`, the CLI posts an RFC 7591 registration request with the bound
loopback redirect URI. The browser flow is authorization code + PKCE S256 with a
loopback callback on `127.0.0.1`/`::1`/`localhost`; `--no-browser` prints the URL
and still waits for the callback. `--manual` prints the URL, frees the loopback
port, and reads one line from stdin: the full redirect URL with `code` and
`state`. A bare code, a missing state, or a state that does not match this
login is refused, because without it a pasted response cannot be tied to the
request this process started.

The token is written to `<dataDir>/mcp-oauth/<server>.json` by default (or
`oauth.tokenFile`), encrypted with DPAPI on Windows and mode `0600` elsewhere.
It is refreshed before expiry; a missing token or failed discovery skips that
server and records a note rather than sending an anonymous request. Refresh and
login serialize on `<token>.lock`; a wait over 30 seconds fails instead of
blocking forever, and the lock file is left in place because another process may
still hold it. OAuth is
valid only for `transport: "http"`; a stdio server with an `oauth` section is a
config validation error.

- **stdout**: the human list or mutation line, or one JSON object after
  `--json`; for OAuth, the authorization URL and a login/status/logout line. The
  access token is never printed.
- **stderr**: `h-agent mcp: <message>`, one line, prefixed.
- **Exit `0`**: the command completed. **`1`**: no such server, no OAuth section,
  discovery/registration/exchange failed, a duplicate name, an incomplete entry,
  or the token/config cannot be read or validated. **`2`**: usage error (unknown
  subcommand, missing/extra server name, unknown option, a contradictory tool
  rule, or `--no-browser`/`--manual` outside `login`).

---

### 2.15 `h-agent job daemon [flags]`, `h-agent job ensure [flags]`, `h-agent job rerun <id> [flags]`, `h-agent job kill <id> [flags]`, `h-agent job stop [flags]`, `h-agent job prune [flags]`

Runs, ensures, reruns, kills, stops or prunes the workspace-scoped owner and jobs.
It is explicit: no tool call starts the daemon, and without it the `job` tool stays
process-local.

```text
h-agent job daemon [--workspace <dir>] [--sandbox <mode>] [--detach] [--json]
h-agent job ensure [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job rerun <id> [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job kill <id> [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job stop [--workspace <dir>] [--json]
h-agent job prune [--workspace <dir>] [--json]
```

The daemon writes `<workspace>/.h-agent/jobs/daemon.json` atomically with its
pid, canonical workspace, sandbox backend name, enforced policy (mode,
additional writable roots and network flag) and a heartbeat every second, and
consumes request files under `<workspace>/.h-agent/jobs/requests`. While its pid
is alive and the heartbeat is at most five seconds old, a `job` start, rerun or kill
from any harness process for the same workspace with the same backend and policy
is submitted to it instead of being owned by that harness. A stale heartbeat, a
different backend or a different policy is not adopted: the job stays
process-local, or is reported as `orphaned`, rather than claiming a live handle
this process does not have. The policy check is required because backend names
such as `windows-job-object+appcontainer` are shared across modes. Each request
names the daemon instance it was written for (`targetPid` + `targetStartedUnixMs`);
a later daemon discards a request from an earlier instance or a pre-binding
request instead of replaying it, so a timed-out `start`/`stop` cannot fire after
a restart or under a different sandbox policy.

`--detach` starts a copy with null standard streams and a detached process/group
(Windows `DETACHED_PROCESS`; Unix new process group via `process_group(0)`), and
returns after the child pid is visible and alive. `ensure` uses the same
detached spawn but is the idempotent bootstrap/restart entry: it reuses an active
daemon whose policy matches, starts one when the manifest is missing or names a
dead pid, and refuses a live pid with a stale heartbeat, an unreadable manifest,
or a policy/sandbox mismatch. `daemon --detach` follows the same reuse and
refusal rules. It does not make the daemon an OS service: a crash is recovered
by running `ensure` again, and a tool call never starts it implicitly. The
daemon holds the enforcer built for `--sandbox` (default: `config.json`'s
`sandbox`) and the same `grants` paths as `chat`, so a daemon started in one
policy is not reused by a tool set in another. Stopping the daemon cancels the
jobs it owns but cannot promise their children are gone; the manifests keep the
last observed state.

`h-agent job rerun <id>` ensures a matching daemon, reads the named job's
manifest, and submits a new `start` with the same command, description and
timeout. It accepts only a terminal or orphaned job: a job that is still running
is refused until killed. The new manifest carries `rerunOf`, the old manifest
and log are never rewritten, and the result is explicitly a new job, not an
in-place resume. It accepts `--workspace`, `--sandbox` and `--json`; `--detach`
is a usage error.

`h-agent job kill <id>` runs the same kill semantics as the `job` tool: a daemon
for the matching policy receives a kill request, a live process-local owner is
asked to cancel through the shared run record, and an orphaned job with no live
owner is reported as `already orphaned` rather than claimed killed. It accepts
`--workspace`, `--sandbox` and `--json`; it never starts a daemon.

`h-agent job stop` reads the existing manifest and writes one `stop` request; it
accepts only `--workspace` and `--json`, because the daemon's sandbox was fixed
when it started. It waits up to five seconds for the manifest's pid to exit. A
timeout is exit `1` and says the request may still be acted on later; it never
claims a daemon stopped.

`h-agent job prune` removes manifests, logs and terminal run records for
terminal (`exited`/`failed`/`timeout`/`killed`) or orphaned jobs, plus stale
request files left when no daemon is alive. It accepts only `--workspace` and
`--json`. It never kills a process: it refuses while a job daemon pid is alive,
keeps a job whose run record still has a live owner and unexpired lease, and
reports live or unreadable entries separately.

- **stdout**: the daemon startup line; after `--detach --json` or `ensure
  --json`, one JSON object with `pid`, `workspace`, `sandbox` and `reused`;
  `rerun --json` prints `id`, `status`, `daemon` and `rerunOf`; `kill --json`
  prints `id`, `status` and `daemon`; `stop` prints a stopped line or
  `{"stopped":true,"workspace":"..."}`; `prune` prints a summary or a JSON object
  with `pruned`, `count`, `requestsRemoved`, `runRecordsRemoved`,
  `skippedLive` and `skippedUnreadable`.
- **stderr**: `h-agent job daemon: <message>` for its own lifecycle and request
  handling. Request files are deleted after handling; an unreadable request or
  one targeted at another daemon instance is deleted and logged.
- **Exit `0`**: the daemon stopped cleanly, pruning completed, a rerun submitted
  or a kill request accepted, or a detached child was confirmed or an active
  matching daemon was reused. **`1`**: config/sandbox failure, another live
  daemon with a conflicting policy for the workspace, a live pid with a stale
  heartbeat, an unreadable manifest, a rerun of a running or unknown job, a
  detached child that did not publish a live manifest, a `stop` that timed out,
  or a prune refused/failed while a daemon is alive or a record could not be
  read or removed. **`2`**: usage error (unknown flag, missing value, unknown
  sandbox mode, a `stop`/`prune` with `--sandbox`/`--detach`, `ensure` with
  `--detach`, `rerun`/`kill` without an id, or `rerun`/`kill` with `--detach`).

### 2.16 `h-agent office <command>`

Native subcommands (`read`, `write`, `edit`, `merge`, `split`) do not invoke
Python, LibreOffice, or an Office installation. `convert` is the explicit
external path: it runs a local LibreOffice (`soffice`) in headless mode.

```text
h-agent office read <path> [--sheet <name>] [--json]
h-agent office write <path> --spec <file|-> [--json]
h-agent office edit <path> --find <text> --replace <text> [--json]
h-agent office merge <out.docx|out.xlsx|out.pptx> <in> <in>... [--overwrite] [--json]
h-agent office split <path> --into <dir> [--by heading|blocks] [--level N] [--blocks N] [--overwrite] [--json]
h-agent office convert <path>... --to <pdf|png|docx|odt|xlsx|ods|pptx|odp> --into <dir> [--overwrite] [--json]
```

Supported today:

- **DOCX**: write paragraphs, headings, tables, inline PNG/JPEG images,
  optional running headers/footers and comments
  (`{"type":"image","path":"assets/chart.png","widthCm":12,"alt":"..."}`; at
  most 20 MiB, `widthCm` optional, defaulting to the image's 96 dpi size and
  capped to a 6.5 in text column; `header`/`footer` are optional top-level
  strings, one header/footer paragraph per line, DOCX only and not with
  `template`; `comments` is a DOCX-only array of `{text, paragraph, author?,
  initials?}` anchored to paragraph/heading blocks, not with `template`); or
  copy an existing `.docx` as a template, replacing `{{key}}`
  placeholders in its XML parts with `values` (the template is only read).
  Read paragraphs, tables, header/footer text and comments.
- **XLSX**: write multiple sheets with strings, numbers, booleans, nulls and
  formula strings, plus optional column `widths` (in characters, left to
  right), a bold `header` first row, a frozen first row (`freezeHeader`) and
  per-column number formats (`numberFormats`); read inline strings, shared
  strings, numbers, booleans and formulas.
- **PPTX**: read the text of each slide in `p:sldIdLst` order (falling back to
  `slideN.xml` numbering when the package has no presentation relationships)
  and its speaker notes (`notes`, one string per note paragraph); write one
  slide per `slides` entry on a 16:9 blank layout — a `title` plus one body
  (text `bullets`, one PNG/JPEG `image` with optional `widthCm`/`alt`, or one
  `table` whose first row is bold), with optional speaker `notes`. The writer
  still does not write themes.
- **In-place text edit** (`edit`): replaces plain text `find` with `replace`
  inside the existing text elements of a package — DOCX `w:t` in the document,
  headers, footers, footnotes, endnotes and comments; XLSX shared strings and
  worksheet inline strings (`t`); PPTX slide and notes text (`a:t`). Every
  other package part (styles, images, themes, unrelated notes) is copied byte
  for byte. Within one paragraph or rich-text group (DOCX `w:p`, XLSX `si`/`is`,
  PPTX `a:p`), the text of several runs is stitched together before matching,
  so a phrase another editor split across runs is still found; the replacement
  lands in the first covered run and residual wording and run formatting
  survive. `replace` may be empty.

Not supported natively in this slice: styles
beyond the built-in DOCX heading 1–6 and table styles, PPTX themes, and
conversion without LibreOffice. `convert` handles PDF/ODT/Office conversion
through local LibreOffice; `doctor` says whether it is available for that
separate path.

`read` accepts `.docx`, `.xlsx` and `.pptx`. The format is inferred from the
extension. A successful read prints a summary; with `--json` it prints one
object with `path`, `format` and `bytes` always present, plus the non-empty
subset of `paragraphs` (strings), `tables` (an array of tables, each an array
of rows, each an array of cell strings), `header`/`footer` (DOCX header/footer
text, paragraphs joined by newlines), `comments` (DOCX comments in package
order: `id`, `text`, and optional `author`/`initials`), `sheets` (`name`,
`rows`) and `slides` (`index`, `text`, and `notes` when the slide has speaker
notes).

With `--sheet <name>`, `read` returns only that XLSX sheet. The name must exist;
an unknown name is a usage error (exit `2`), and `--sheet` on a non-XLSX file is
refused. The flag filters sheets; it does not evaluate formulas, which are still
returned as strings beginning with `=`.

`write` requires `--spec`. The spec is one JSON object:

```json
{"format":"docx","header":"Quarterly report","footer":"Confidential",
 "comments":[{"text":"Add Q4 actuals","paragraph":1,"author":"Ada","initials":"A"}],
 "blocks":[
  {"type":"heading","text":"Quarterly report","level":1},
  {"type":"paragraph","text":"First line."},
  {"type":"table","rows":[["region","total"],["north","1250"]]},
  {"type":"image","path":"assets/chart.png","widthCm":12,"alt":"Revenue chart"}
]}
```

```json
{"format":"docx","template":"templates/report.docx","values":{"customer":"Northwind"}}
```

```json
{"format":"xlsx","sheets":[
  {"name":"Summary","rows":[["region","total"],["north",1250],
                            ["formula","=SUM(B2:B2)"]],
   "widths":[24,12],"header":true,"freezeHeader":true,
   "numberFormats":["","#,##0.00"]}
]}
```

```json
{"format":"pptx","slides":[
  {"title":"Quarterly report","bullets":["Revenue up 12%","Costs flat"],
   "notes":["Mention the one-off rebate."]},
  {"title":"Regional totals","table":{"rows":[["region","total"],["north","1250"]]}}
]}
```

```json
{"format":"pptx","slides":[
  {"title":"Revenue chart","image":{"path":"assets/chart.png","widthCm":10,"alt":"Revenue"}}
]}
```

A string beginning with `=` becomes a formula, not a precomputed value.
`null` leaves an empty cell; booleans are written as booleans. Without
`numberFormats` the writer adds no number format, so a number is read back as a
number, not as a formatted date or currency.

For XLSX, `numberFormats` is optional: an array aligned with the columns holding
number format codes (OOXML `formatCode`, e.g. `"#,##0.00"`, `"0.0%"`,
`"yyyy-mm-dd"`); an empty or blank string means General. The first distinct
non-blank formats take custom `numFmtId`s 164, 165, … in order, each gets its own
`cellXfs` style, and that style applies to numeric and formula cells in the
column below a header row; the header keeps the bold style, and text, booleans
and blanks take no number-format style. Reads still return the raw numbers and
formulas. Each code, after trimming surrounding whitespace, must be 1–64
printable ASCII characters, and a workbook may declare at most 200 distinct
formats; a bad code is `office_spec` and no file is created.

The spec object accepts only `format`, `blocks`, `sheets`, `slides`, `header`,
`footer`, `comments`, `template` and `values`; any other top-level field is
`office_spec` and no file is created. In particular, `paragraphs` and `tables`
are `read --json` output,
not `write` input. A DOCX spec with an empty `blocks` array is also
`office_spec`, unless it uses `template`: the command refuses to write an empty
document, so a typo cannot look like a successful write. A template fill takes
`values` (at least one key) instead of `blocks`, and `template` with `blocks`,
`template` on a non-DOCX format, or `values` without `template` is
`office_spec`. Optional `header`/`footer` are DOCX-only strings: each line
becomes a paragraph in `word/header1.xml`/`word/footer1.xml` (blank lines stay
empty paragraphs, whitespace-only text is ignored), with default header/footer
references, relationships and Content Types; `read --json` returns them when
present. Passing them on another format or with `template` is `office_spec`
and creates no file. `comments` is a DOCX-only array (at most 100) of `{text,
paragraph, author?, initials?}`: `text` must be non-blank and at most 2000
characters, optional `author` (default `h-agent`, at most 80 characters) and
`initials` (at most 16 characters) are trimmed, and `paragraph` is a zero-based
index among non-empty paragraph/heading blocks (the order of `paragraphs` in
`read --json`). Each comment gets the next id in array order, is written to
`word/comments.xml` with its relationship and Content Type, and anchors its
target paragraph with `commentRangeStart`/`commentRangeEnd` and a
`commentReference` run; bad targets, too many comments, another format or
`template` all return `office_spec` and create no file. `read --json` returns
`comments` in package order. Image and template paths are absolute or relative to the output
file's directory in the CLI; the `office_write` tool resolves them against
the workspace and refuses paths outside it.

A PPTX write needs at least one slide; `slides` may omit `title` and `notes` is
optional. A slide body is at most one of text `bullets`, an `image` or a
`table`: giving more than one, or a table with no rows, an empty row, a row
whose length differs from the first row, more than 12 rows, or more than 8
columns, is `office_spec` and no file is created. The writer emits 16:9 slides
on a blank layout with text boxes (title 32 pt, bullets 20 pt) and, for a body
image, a picture centred in the body box at its native 96 dpi size (or
`widthCm`) shrunk proportionally to fit, embedded as `ppt/media/imageN.png` or
`.jpeg`; a table gets equal-width columns, a bold first row and row heights
clamped between 0.39 in and 0.71 in. It does not copy a template, write themes
or preserve a house style. The spec's `format`, when present, must match the
path extension; a mismatch is `office_format` and no file is created.

A `pptx` spec with an empty `slides` array is `office_format` and no file is
created.

`edit` requires one path plus `--find <text>` and `--replace <text>`; both
values may be any string, except that `--find` must not be empty (exit `2`),
and `--replace ""` deletes the matches. The file is rewritten only when at
least one replacement happened; a run with no match still exits `0` and reports
`replacements: 0` without touching the bytes. Packages over 512 parts, parts
over 64 MiB, or XML parts over 128 MiB in total are `office_malformed`.

`merge <out.docx|out.xlsx|out.pptx> <in> <in>... [--overwrite] [--json]` needs at
least two inputs whose format matches the output extension. For `out.pptx`, the
first presentation is the base package: later presentations append their slides
in presentation order; an appended slide reuses a base layout with the same name,
otherwise its source layout is copied with its slide master and theme under
fresh part names and deduplicated master/layout IDs in the presentation. Slide
images, speaker notes and charts are copied under fresh part names with
relationships re-bound (a notes master is copied from the source when the base
has none; a chart brings its embedded workbook package under
`ppt/embeddings/merged-N.<ext>` and optional chart style/color parts).
Relationship types other than slide layout, slide master, theme, image, notes
slide, chart and external hyperlink (SmartArt, audio/video, OLE, custom XML)
are `office_unsupported` without writing output; merged presentations are
capped at 512 slides and import at most 64 foreign layouts. For `out.xlsx`, the
first workbook is the base package: later workbooks append their worksheets in
workbook order, colliding sheet names get a numeric suffix (for example
`Data (2)`), sheet IDs and relationship IDs are made unique, and shared-string
cells are remapped by appending later workbooks' string tables to the base
`xl/sharedStrings.xml` (creating the part, relationship and Content Type when
the base has none). Appended worksheets import cell/row/column styles and
number formats into the base `xl/styles.xml` and remap `s`, row and column
style references (creating a minimal stylesheet when the base has none); a
source theme or custom indexed colors that conflict with the base fail with
`office_unsupported`. External hyperlinks and tables on appended worksheets are
copied with their sheet relationship part (`xl/worksheets/_rels/sheetN.xml.rels`);
same-sheet `location` links are kept, links whose `location` names another
sheet or workbook are refused, and tables are copied to `xl/tables/tableN.xml`
with a fresh table id and a de-duplicated `name`/`displayName` (relationships
rebound); table parts with their own relationships (query tables, custom XML)
are refused. Appended worksheets must not contain other rich worksheet features
(drawings, comments, validations, conditional formatting, external links) or
formulas that reference another sheet/workbook; those fail with
`office_unsupported` without writing output. For `.docx`, the command needs at least two `.docx` inputs and appends every top-level paragraph/table block of
the later documents before the base document's final `w:sectPr`; the base
package is preserved. Appended documents may carry images, external hyperlinks,
comments, headers/footers and differing `word/styles.xml` definitions: media and
header/footer parts are copied under fresh names with relationships re-bound,
conflicting style ids are imported as `MergedN_<styleId>` (identical styles are
reused), comment ids are renumbered, appended bookmark ids/names are remapped
with internal hyperlink anchors following renamed bookmarks, footnote/endnote
parts merged with positive ids renumbered (special separator/continuation ids
`-1`/`0` kept once, missing parts/relationships created, body references
rewritten), fields (`w:fldSimple`/`w:fldChar`/`w:instrText`) preserved,
blocks keep their own mid-document `w:pPr/w:sectPr` breaks (header/footer
relations rebound), tracked `w:ins`/`w:del` revisions in the document, comments, notes and
headers/footers are kept with `w:id` renumbered from the base maximum, numbering picture bullets (`w:numPicBullet`)
and their images are copied and renumbered, text boxes/VML `w:pict`/`mc:AlternateContent`
are preserved with missing root `xmlns:*` declarations added (conflicting
prefix bindings are refused), embedded `word/embeddings/*` parts are copied
with `oleObject`/`package` relationships rebound, and each appended document keeps its own
final section (a section break is inserted only when it differs from the
current one). Document relationships other than styles/comments/header/footer/
footnotes/endnotes/numbering/numbering-rels/image/embeddings/external-hyperlink,
unknown
package parts, and embedded object relationships targeting outside
`word/embeddings`, are still `office_unsupported`. An existing output is `office_exists`; both fail before
anything is written unless `--overwrite`.

`split <path> --into <dir> [--by heading|blocks] [--level N] [--blocks N]
[--overwrite] [--json]` splits `.docx`, `.pptx` or `.xlsx`. For DOCX the default is
`--by heading --level 1`, starting a part at each top-level `HeadingN`
paragraph; `--by blocks --blocks N` groups top-level blocks in fixed chunks, and
each part replaces only `word/document.xml` with its blocks plus the base final
`w:sectPr`. For PPTX the default is one slide per part in presentation
`p:sldIdLst` order; `--by blocks --blocks N` groups N slides per part, each
part copies the complete package and rewrites only `ppt/presentation.xml`'s
slide-id list and the `Slides` count in `docProps/app.xml`. For XLSX the default
is one worksheet per part in workbook order; `--by blocks --blocks N` groups N
sheets per part, each part copies the complete package and rewrites only
`xl/workbook.xml`'s `<sheets>` list; `--level` is a usage error for PPTX/XLSX.
A split must yield 2–200 parts or it is `office_spec`. Outputs are
`{stem}-01.docx`/`{stem}-01.pptx`/`{stem}-01.xlsx`, `{stem}-02...`; existing outputs
are `office_exists` before any file is written unless `--overwrite`.
`--blocks` with heading or `--level` with blocks is a usage error (exit `2`), as
is `--by blocks` without `--blocks`. The `--json` merge report has `path`,
`format`, `bytes`, `inputs`, `paragraphs`, `tables` (XLSX also reports `sheets`;
PPTX reports `slides`); the split report has
`path`, `format`, `by` (`heading`/`blocks` for DOCX, `slides` for PPTX,
`sheets` for XLSX) and `parts[]` (`path`, `bytes`, `paragraphs`, `tables`,
`slides`, `sheets`). Both commands
share one implementation with the `office_merge` / `office_split` model tools.

`convert <path>... --to <format> --into <dir> [--overwrite] [--json]` batch
converts through local LibreOffice (`soffice`). Inputs may be files or
directories (directories are scanned recursively for Office documents; `.txt`
and `.csv` are converted only when named explicitly), and outputs mirror the
relative tree under `--into` (`docs/sub/a.docx` becomes
`<dir>/docs/sub/a.pdf`). Targets are `pdf`, `png`, `docx`, `odt`, `xlsx`,
`ods`, `pptx` and `odp`; Writer targets accept docx/odt/rtf/doc/txt, Calc
targets accept xlsx/ods/csv/xls, Impress targets accept pptx/odp/ppt, and
pdf/png accept all of them. Incompatible targets, unsupported inputs, output
collisions and an input equal to its output are `office_unsupported` or
`office_exists` before any conversion; existing outputs are `office_exists`
without `--overwrite`. Each file converts in a scratch directory, then its
output is copied to the destination only if the converter succeeded and the
input hash is unchanged. A failed file is reported in `failed` and does not
stop the rest; exit is `1` if any failed. Missing LibreOffice is
`office_converter_missing` (exit `1`). The `--json` report has `to`, `into`,
`converter`, `total`, `converted[]` (`input`, `output`, `bytes`), `failed[]`
(`input`, `error`) and `missingFonts[]`.

- **stdout**: the human summary, or one JSON object after `--json`. A write
  report always has `path`, `format` and `bytes` (plus `replaced` for a
  template fill); an edit report has `path`, `format`, `bytes`, `replacements`
  and `partsChanged`; a merge report has `path`, `format`, `bytes`, `inputs`,
  `paragraphs` and `tables`; a split report has `path`, `format`, `by` and
  `parts[]` (`path`, `bytes`, `paragraphs`, `tables`); a convert report has `to`,
  `into`, `converter`, `total`, `converted[]` (`input`, `output`, `bytes`),
  `failed[]` (`input`, `error`) and `missingFonts[]`.
- **stderr**: `h-agent office: <code>: <message>` for a format or I/O failure;
  `h-agent office: <message>` plus the usage text for a usage error.
- **Exit `0`**: the file was read, written, edited, merged, split or converted
  and the summary was emitted. **`1`**: `office_format`, `office_spec`,
  `office_unsupported`, `office_malformed`, `office_exists`,
  `office_converter_missing` or `office_io`; the file is not claimed as written.
  **`2`**: missing path, missing `--spec`/its value, missing `--find`/`--replace`
  or its value, missing `--into`/its value, missing `--to` or an unknown target,
  a merge with fewer than two inputs, invalid split flag combinations, an empty
  `--find`, an unknown command or flag, or more than one path for a single-path
  command.

### 2.17 `h-agent github <command>`

The one GitHub token that PR publishing can reuse. It lives in the operating
system's credential store — Windows Credential Manager under the current Windows
account in this build, target `agent:github:token` — not in `config.json`, not
in a file this crate writes, and never in argv.

```text
h-agent github status [--json]
h-agent github save --token-stdin [--json]
h-agent github remove [--json]
h-agent github ci status --repo <owner/name> [--ref <ref>] [--pr <n>] [--api <url>] [--token-stdin] [--json]
h-agent github ci rerun <run-id> --repo <owner/name> --yes [--failed-only] [--api <url>] [--token-stdin] [--json]
h-agent github ci review <pr> --repo <owner/name> --event approve|request-changes|comment [--body <text> | --body-file <path>] --yes [--api <url>] [--token-stdin] [--json]
h-agent github ci comment <pr> --repo <owner/name> (--body <text> | --body-file <path>) --yes [--api <url>] [--token-stdin] [--json]
h-agent github ci merge <pr> --repo <owner/name> [--method merge|squash|rebase] --yes [--api <url>] [--token-stdin] [--json]
```

`save` reads **one line from stdin**; `--token-stdin` is mandatory there, because
a token in argv is visible to every same-user process. The token must be 20–4096
printable ASCII characters with no whitespace or control characters. `save`
replaces the previous value; `remove` deletes it and deleting nothing is still
exit `0`. `status` reports `available`, `saved`, `backend` and a `note`, and
never prints the token.

`ci status` reads the combined state, check-runs, workflow runs and (with
`--pr`) the pull request's submitted reviews and requested reviewers; `--ref`
or `--pr` is required, and `--run <id>` is accepted as an alias for the
positional run id. `ci rerun <run-id>` is a GitHub write and requires `--yes`;
without it the command exits `2` before reading a token or contacting GitHub.
`--failed-only` asks GitHub to rerun only failed jobs. Both CI commands use the
saved token unless `--token-stdin` supplies one line, reject `http` API bases
other than loopback, never print the token or an error body containing it, and
`--json` prints one JSON object. `ci review`, `ci comment` and `ci merge` are
GitHub writes and each requires `--yes`; without it they exit `2` before reading
a token or contacting GitHub. `ci review` requires `--event`
`approve`, `request-changes` or `comment`; a body comes from `--body <text>`,
`--body-file <path>` (UTF-8) or `--body -` (stdin), is required for
`request-changes` and `comment`, optional for `approve`, and is capped at 65536
characters without NUL. `ci comment` requires a body, and `ci merge` accepts
`--method merge|squash|rebase` (default `merge`). `--body` and `--body-file`
are mutually exclusive.

A build without a credential store (non-Windows today) answers `status` with
`available:false` and refuses `save` with exit `1`; it does not fall back to an
unprotected file. A `pr --publish` with no explicit token consults this store
after the environment variables and the credentials file (§2.12).

- **stdout**: one status line, or one JSON object with `available`, `saved`,
  `backend` and `note` after `--json`. For `ci status` it is one summary line per
  check/run (or the full CI status JSON after `--json`); for `ci rerun` one queued
  line or `{"repo","runId","failedOnly","accepted":true}`; for `ci review`,
  `ci comment` and `ci merge` one receipt line
  (`<action> <repo>#<pr>: <state> ...`) or the JSON receipt with `action`,
  `repo`, `pr`, `state`, `url`, `sha` and `message`. The token is never on
  stdout.
- **stderr**: `h-agent github: <message>` or `h-agent github ci: <message>`, one
  line, prefixed.
- **Exit `0`**: the status was read, the token was saved, remove completed
  (including "nothing was saved"), a rerun was queued, or a review, comment or
  merge completed (including `state: "not-merged"` when GitHub reports the PR
  was not merged). **`1`**: the credential store is unavailable or failed, the
  token failed validation, stdin was empty, a body file could not be read, or
  GitHub/the credential lookup failed. **`2`**: unknown command/flag, `save`
  without `--token-stdin`, `--token-stdin` outside a command that accepts it,
  missing `--repo`, `ci status` without `--ref`/`--pr`, `ci rerun` without a
  positive run id or `--yes`, `ci review`/`ci comment`/`ci merge` without a
  positive PR number or `--yes`, unknown `--event`/`--method`, missing required
  body flags, using both `--body` and `--body-file`, or flags belonging to
  another subcommand.

### 2.18 `h-agent memory <command>`

The operator's door to the same `<dataDir>/memory/memory.jsonl` the model-facing
`memory` tool writes. `remember`, `forget` and `compact` only append; `purge` is
the explicit destructive rewrite that removes forgotten/expired rows.

```text
h-agent memory remember <text> [--scope global|project|session] [--workspace <path>] [--ttl-seconds <n>] [--kind fact|todo] [--json]
h-agent memory list [--scope global|project|session] [--workspace <path>] [--json]
h-agent memory forget <id> [--json]
h-agent memory compact [--scope global|project|session] [--workspace <path>] [--dry-run] [--json]
h-agent memory purge [--scope global|project|session] [--workspace <path>] [--dry-run] [--json]
```

`list` folds the live entries on one side (expired entries are not live). `remember`
appends one; `--ttl-seconds` (`1`–`31536000`) sets an expiry for the new entry and rejects
`0` or out-of-range values without writing a row. `forget` appends one forget row; an
unknown or already expired id is exit `1` and writes nothing. `--kind fact|todo`
(`remember` only; default `fact`) marks a `todo` as an explicitly unfinished item; an
unknown value is a usage error and writes nothing. `list` prints `[todo]` after the scope
for those entries.

`compact` clusters the live entries in one scope/workspace with the same lexical
rules as `remember`: equal after normalization, a longer entry containing a
shorter one, high overlap, or one changed value in the same frame. One entry per
cluster stays. The newest entry normally wins, but a newer short version does
not evict a more detailed older entry. Every other entry gets one forget row, so
the result is explainable from the log. `--dry-run` prints the plan, writes no
row, and creates neither the memory directory nor the lock directory. A run with
no near-duplicates writes nothing.

`purge` physically removes the entries whose review state is `forgotten` or
`expired` in one scope/workspace, together with their forget marker rows, by
rewriting the JSONL file atomically and renumbering the remaining rows densely
from `1`. Corrected history and other scopes stay. `--dry-run` only reports the
counts and writes nothing.

`--scope` defaults to `global` and also accepts `session`, where `--workspace` carries the
session id (`--scope session` without one is a usage error and writes nothing). `--scope project`
without a non-empty `--workspace` is a usage error and writes nothing. `--dry-run` is only accepted
by `compact` and `purge`, and `--ttl-seconds` only by `remember`.

Entries may also carry optional `sourceSession`, `confidence` (`0`–`100`,
integer), `kind` (`todo` only; absent means `fact`), and `expiresAt` (Unix ms, derived from `--ttl-seconds` or HTTP/model-tool
`ttlSeconds`). They are written by the model-facing `memory` tool and by automatic
extraction, returned by `list --json`, and describe where a fact came from and
how sure its writer was. A row without them is simply unknown provenance; the
reader never fabricates a source.

- **stdout**: a path plus one line per entry (`list`), one `remembered <id> (#seq)`
  line (`remember`, with `expiresAt=<ms>` when a TTL was set), one `forgot <id> (#seq)`
  line (`forget`), or the compact summary: one line per retired entry naming the
  kept `#seq`, then `dry run: no rows written` when applicable. After `--json`,
  `list` returns the `MemoryList` object (`entries`, `path`), `forget` returns
  the `MemoryForgetRow`, and `compact` returns `{dryRun, considered, kept,
  forgotten, path}`; each forgotten item is `{id, seq, text, keptId, keptSeq,
  keptText}`. `purge --json` returns `{scope, workspace, dryRun, removed,
  rowsRemoved, kept, path}`.
- **stderr**: `h-agent memory <command>: <message>`; a usage mistake also prints
  this command's usage.
- **Exit `0`**: the read, forget, or compact completed (including a dry run and
  a compact with nothing to do). **`1`**: unknown id, or an I/O/corrupt/encode
  failure; a compact interrupted after a forget row was appended leaves an
  append-only log that a later run continues, and the failure is not reported as
  success. **`2`**: unknown command/flag, missing
  flag value, unexpected positional, or a project scope without a workspace.

### 2.19 `h-agent session list|show|export`

All three read `<dataDir>/sessions/<id>.jsonl`; none runs a model or writes a log.
`list` sorts by `updatedAt`, newest first; `show` and `export` accept one id. An id
must have the `SessionId` shape (starts with a letter or digit, then only letters,
digits, `.`, `_`, `-`; at most 128 bytes), otherwise exit `2`.

- **`session list [--json] [--no-index]`**: a missing `sessions/` directory is not an error:
  human mode prints nothing, `--json` prints `[]`, exit `0`. With logs, human mode
  prints the header `id\tupdated\tstatus\ttitle` and one row per session; `updated`
  is UTC `YYYY-MM-DD HH:MM:SS`. `--json` prints an array of `SessionView` with
  `id`, `title`, `createdAt`, `updatedAt`, `status`, `lastSeq`, `turns`,
  `workspace`, `model`, `archived`. A log that cannot be read is omitted, the file
  is named on stderr, and the command exits `1` after printing the readable rows.
  The rows may come from the SQLite index (`<dataDir>/index.db`, §2.38) instead of
  a fold of every log: the index is used only when it is current, it is rebuilt
  from the logs when it is not, and `--no-index` forces the log path. The two
  paths return the same rows; a failure to use the index is reported on stderr
  and falls back to reading the logs, never to an empty list.
- **`session show <id> [--json]`**: human mode prints `id:`, `title:`, status and
  turn count, `created:`/`updated:`, plus non-empty `model:`/`workspace:` and
  `archived: true` when archived. Each message is
  `  #<seq> <kind> <text>`, with whitespace folded and text clipped at 160
  characters. `--json` prints one object: the camelCase `SessionView` fields plus a
  `snapshot` member holding the full projection `Snapshot` (that member keeps its
  existing snake_case field names). Unknown id or a read failure exits `1`.
- **`session export <id> [--out <path>]`**: by default writes the exact JSONL
  bytes to stdout, with no reordering. With `--out`, stdout stays empty and stderr
  prints `h-agent session export: exported <id> to <path> (<bytes> bytes)`.
  An `--out` that names the source log itself is refused with exit `2`; an unknown
  id exits `1`. Export never appends, repairs, or deletes a log.

### 2.20 `h-agent config get|set`

`config get` reads the **effective** configuration: `Config::load` fills defaults,
so it is not limited to keys written in the file. `config set` patches the on-disk
JSON document; unknown keys already in the document are preserved, the result is
loaded through `Config::load` and `Config::validate` from a temporary file, then
atomically renamed over `config.json`, leaving the old file as `config.json.bak`.

- **Key paths**: dot-separated; a numeric segment indexes an array, every other
  segment indexes an object. Example: `mcp.servers.0.command`. An empty segment
  (`a..b`) or an empty key is a usage error, exit `2`.
- **`config get [key] [--json]`**: without a key, prints the whole effective
  config. With a key, a string prints as its raw text and other values print as
  pretty JSON; `--json` forces JSON for every value (strings quoted). A missing
  key exits `1`.
- **`config set <key> <value>`**: `value` is parsed as JSON first; if that fails it
  is written as a string. So `true`, `7`, `[1,2]` are JSON, while
  `workspace-write` and `gpt-4o-mini` are strings. On success stdout is one
  `<key> = <compact-json>` line. A key the runtime does not read writes **nothing**
  and exits `1`; a missing key/value exits `2`. After `--`, the first word may be a
  value that starts with `-`.

### 2.21 `h-agent daemon <command>`

Owns the lifecycle of the resident host, never a second runtime. `start` runs the
same `h-agent web` binary in the background, writes
`<dataDir>/daemon.json` only after `/healthz` answers, and appends the child's
stderr to `<dataDir>/daemon.log`. `status` trusts `/healthz`, not the pid file:
a state file left behind by a crash reports `running=false`. `stop` sends
`POST /api/shutdown` with the data-directory token, waits for health to go away,
and removes the state file; it never guesses a stale pid.

- **`daemon start [web flags] [--json]`**: accepts the `web` flags in §2.8 plus
  `--json`. `--no-browser` is forced. An existing managed host, a state file
  whose host is not answering, or an unmanaged host already on the same address
  is an error, not a silent replacement. Success prints one summary line, and
  with `--json` one object with `running`, `managed`, `pid`, `addr`,
  `workspace`, `startedAt`, `state`, and `log`.
- **`daemon stop [--json]`**: a missing state file is `0` (`not running`). A
  stale state file is removed and reported as not stopped. A live host is asked
  to shut down gracefully; if it still answers after 10 s, the state file is
  kept and the command exits `1`. `stop` cannot reach a host that was started
  with `web` directly; that one is stopped from its console.
- **`daemon status [--json]`**: exits `0` only while `/healthz` answers; a
  managed state file adds `pid`, `workspace`, `startedAt`, and `state`. A host
  on the default address without a state file is reported as `managed=false`.
- **State format**: `daemon.json` is one JSON object with `v` (`1` at present),
  `pid`, `addr`, `workspace`, `startedAt` (Unix seconds), `binary`, and `log`.
  A different `v` is refused rather than guessed. The file is rewritten
  atomically; an unreadable or malformed file exits `1`.
- **Boundaries**: `start` does not create a local runtime, open a local session
  log, or change provider configuration. `stop` is the only route that asks the
  host to end; `status` is read-only. Short commands such as `session`, `config`
  and `trace` still read the same `<dataDir>` directly: they do not need a live
  host, and they are not proxied through the daemon. Only commands that need a
  running agent loop (`chat --daemon`) use HTTP.

### 2.22 `h-agent cost [flags]`

Reads every `<dataDir>/sessions/*.jsonl`, folds `request/header`,
`request/context`, `assistant/message.usage`, `turn/start` and `turn/end`, and
reports tokens. It never opens the store for repair, so a malformed line or an
unknown event version fails the command instead of silently being rewritten.

```text
h-agent cost [--data-dir <dir>] [--group-by session|model|provider|day]
                      [--since <YYYY-MM-DD>] [--until <YYYY-MM-DD>] [--json]
```

- **Grouping**: `session` is the default; `model` and `provider` come from the
  request header/context of the turn, `day` is the UTC date of `turn/start`.
  `--since`/`--until` are UTC dates and inclusive.
- **Pricing**: the same three environment variables as the OTel span
  (`H_AGENT_PRICE_INPUT_PER_M`, `_OUTPUT_PER_M`, `_CACHED_PER_M`,
  USD per million tokens). If none is set, `priced=false` and `costUsd` is
  absent. If some turns are priced and others are not, `pricedTurns` and
  `unpricedTurns` say so; a partial sum is never presented as the whole bill.
  A turn with an unusable price and a turn with no recorded split are both
  `unpriced` for this purpose.
- **stdout**: a total block, a priced line when available, then one row per
  group. The human table is tab-separated (`key`, `turns`, input/output/cache
  tokens); `--json` prints one `CostReport` with `dataDir`, `groupBy`, optional
  `since`/`until`, `sessionsRead`, `sessionsWithUsage`, `priced`, `totals`
  (`turns`, token fields, `pricedTurns`, `unpricedTurns`, optional
  `costUsd`) and `rows` (each with `key`, `sessions`, `models`, `providers`,
  `totals`).
- **Exit `0`**: report written, including an empty or missing sessions directory.
  **`1`**: a session log is unreadable, malformed, or has an unknown version;
  the command names the file on stderr. **`2`**: unknown flag, missing value,
  bad `--group-by`, or a date that is not `YYYY-MM-DD`.
- **Boundary**: this is a read-only projection, not a second ledger. It does
  not reconcile provider invoices and does not guess prices per model.

---

### 2.23 `h-agent sdk [flags]`

A stdio JSON-RPC 2.0 embedding server for another program. One JSON object per
line on stdin and stdout; stdout carries nothing but protocol frames, and
diagnostics go to stderr.

- **Flags**: `--workspace <dir>` (default cwd), `--data-dir <dir>`, `--model
  <name>`, `--mode read-only|workspace-write|full-access` (default `read-only`),
  `--help`. Unknown flags exit `2`.
- **Methods**: `initialize`, `ping`, `session/new` (`workspace?`, `model?`,
  `mode?`, `system?`, `sessionId?`), `session/resume` (`sessionId`), `session/list`,
  `session/prompt` (`sessionId`, `text`, `system?`), `session/cancel`
  (`sessionId`), `session/close` (`sessionId`), `editor/context` (`sessionId`,
  `file?`, `languageId?`, `selection?`), `workspace/changes` (`sessionId`),
  `workspace/diff` (`sessionId`, `path`), `shutdown`.
- **Editor bridge**: `editor/context` stores the active workspace-relative file,
  optional language id and 0-based selection on the session; later
  `session/prompt` calls attach it as a bounded `<editor_context>` block (a
  missing, `null` or empty `file` clears it). `workspace/changes` and
  `workspace/diff` return the same git-backed change list and unified diff as
  the HTTP workspace routes, so any editor integration speaks one protocol
  instead of maintaining a per-IDE adapter.
- **Turn flow**: `session/prompt` returns `{accepted, queued}` immediately; the
  turn reports through `session/turnStarted`, `session/event`, `session/delta`
  and `session/turnFinished` (`ok`, `stopReason`, optional `finalAnswer`/`error`)
  notifications. A prompt sent while a turn is running is queued on the same
  session (`queued: true`); `session/cancel` cancels the running turn.
- **Errors**: standard JSON-RPC codes (`-32700` parse, `-32600` invalid request,
  `-32601` method not found, `-32602` invalid params, `-32000` server) plus
  `409` for a duplicate live session and `404` for an unknown or missing
  session log.
- **Boundary**: one worker thread and one `Host` per session; closing the
  session or `shutdown` cancels the turn and drops its runtime. The wire shape
  is documented in `docs/guides/33-integrating-kernel.md`.

---

### 2.24 `h-agent update [flags]`

Checks whether a newer H-Agent release exists, and can explicitly install or
roll back a release binary.

- **Flags**: `--json`, `--url <url>`, `--timeout <seconds>` (1–120, default 15),
  `--install`, `--asset <name>`, `--patch <file>`, `--sha256 <hex>`, `--pubkey <hex>`,
  `--signature <path>`, `--target <path>`, `--rollback`, `--help`. The subcommand
  `update patch <old> <new> <out>` builds a delta patch offline. `--url`
  wins over `H_AGENT_UPDATE_URL`, which wins over the default GitHub
  latest-release endpoint
  (`https://api.github.com/repos/haijiawe/H-Agent/releases/latest`).
  Non-HTTPS endpoints are rejected unless the host is loopback. Unknown flags
  and conflicting modes (`--install --rollback`, `--asset`/`--patch`/`--sha256`/
  `--pubkey`/`--signature` without `--install`, `--target` without a mode) exit
  `2`.
- **Output**: one human line (`up to date: …`, `update available: …`, or
  `ahead of latest release: …`) or one JSON object with `current`, `latest`,
  `latestTag`, `status` (`up_to_date`, `update_available`, `ahead`),
  `updateAvailable`, `prerelease`, `releaseName`, `releaseUrl`, `publishedAt`
  and `endpoint`. With `--install` and an available update the JSON also carries
  `install` (`installed`, `asset`, `assetUrl`, `sha256`, optional `signature`,
  `target`, `backup`) and the human line appends `; installed …`.
  `signature` carries `verified`, `algorithm` (`ed25519`), `publicKey` and
  `source`. `--rollback --json` prints `rolledBack`, `target`, `backup` and
  `restoredSha256`.
- **Install**: `--install` downloads the matching host asset (or the exact
  `--asset` name) over HTTPS. The asset may be a standalone binary or an
  archive (`.zip`, `.tar.gz`, `.tgz`): the checksum and signature cover the
  archive bytes, then a single host `h-agent` (Windows `h-agent.exe`) regular
  member is extracted (up to 256 MiB; archives are capped at 4096 entries and
  512 MiB expanded; symlinks and multiple host binaries are refused). Requires
  a SHA-256 from `--sha256` >
  `H_AGENT_UPDATE_SHA256` > asset `digest` > a `sha256` checksum asset, rejects
  empty/oversized files and size mismatches, writes a sibling temporary file,
  copies the current target to `<target>.bak`, swaps the binary and removes the
  temporary old path. With `--pubkey <64 hex>`, `H_AGENT_UPDATE_PUBKEY` or a
  rotation list in `H_AGENT_UPDATE_PUBKEYS` (64-hex keys separated by commas,
  semicolons or whitespace; duplicates are dropped; the flag wins over either
  environment variable; builds may embed a default key list through the
  compile-time `H_AGENT_EMBEDDED_UPDATE_PUBKEYS` variable, and keys named in
  `H_AGENT_UPDATE_REVOKED_KEYS` are dropped from the selected set; entries in
  `H_AGENT_UPDATE_KEY_EXPIRY` (`key@YYYY-MM-DD`, comma/semicolon/whitespace
  separated) drop a key once the current UTC day reaches that date, and
  invalid entries or all keys expired fail closed), it also requires a detached Ed25519 signature over the
  asset bytes, read from `--signature <path>` > `H_AGENT_UPDATE_SIGNATURE` (a
  file path) > a `<asset>.sig` or `<asset>.ed25519` release asset (up to 4 KiB;
  hex, base64 or raw 64 bytes), and refuses to install on a missing or invalid
  signature. With a rotation list, a signature from any listed key verifies and
  `install.signature.publicKey` reports the matching key.
  With `--patch <file>`, the full asset is not downloaded: the installer applies
  an `HPATCH1` delta (COPY byte ranges from the current target plus DATA
  literals, content-defined chunking to resynchronise after shifts) to the
  current target, then requires the reconstructed bytes to match the release
  size, SHA-256 and (when configured) detached Ed25519 signature before archive
  extraction and replacement. Without `--patch`, a release asset named
  `<asset>.patch` is discovered automatically and applied the same way; if the
  patch download or decode fails, the installer falls back to the full asset.
  `install.patch` reports `{source, patchBytes}` when a delta was used.
  Malformed, truncated, out-of-range or trailing patch operations and
  size/checksum/signature mismatches fail without touching the target.
  `h-agent update patch <old> <new> <out>` creates such a patch offline.
  Already up to date or ahead is a successful no-op. No installer, script or
  shell is executed and no token is sent.
- **Rollback**: `--rollback` restores `<target>.bak` over `<target>` without any
  network call, moving the current binary aside first and restoring it if the
  rename fails.
- **Background**: `h-agent update auto status|enable|disable|run` manages a
  per-user scheduled background check. `enable` takes `--interval-hours <n>`
  (1–24, default 24) and optional `--install`, registers the current executable
  to run `update auto run [--install]` (Windows Task Scheduler task
  `H-Agent-AutoUpdate` via `schtasks`; macOS LaunchAgent
  `~/Library/LaunchAgents/com.h-agent.autoupdate.plist` with `StartInterval`;
  Linux systemd user units `h-agent-autoupdate.service`/`.timer` via
  `systemctl --user`), and stores `{enabled, intervalHours, install, platform,
  taskName, lastRunAt, lastStatus, lastCurrent, lastLatest, lastLatestTag,
  lastError}` in `<home>/update/auto.json`. `status --json` reports those fields
  plus `registered`, `scheduler` (`schtasks`, `launchd` or `systemd-user`) and
  `statePath`; `disable` unregisters the scheduler and clears `enabled`. `run`
  requires local state `enabled`, calls the normal update check (installing when
  configured) and records the outcome or clipped error; `--json` forwards the
  update report. Scheduler failures exit `1`, usage errors exit `2`. Scheduler
  registration changes only the current user's task/units; no elevation or
  reboot is required.
- **Exit**: `0` when the check, install or rollback completes (also when an
  update is available), `1` on a network, HTTP, JSON, non-semver, missing
  checksum, checksum mismatch, missing or invalid signature or filesystem
  failure (diagnostic on stderr, stdout stays empty), `2` on a usage error.
- **Boundary**: release tags must be semantic versions (`v1.2.3` or
  `1.2.3-rc.1`); GitHub API error `message` is surfaced clipped and no token is
  sent. Signature verification only runs when the operator supplies a public
  key by default; a release build may embed one with
  `H_AGENT_EMBEDDED_UPDATE_PUBKEYS`, and operators can revoke keys with
  `H_AGENT_UPDATE_REVOKED_KEYS`, but there is no embedded distribution key,
  embedded expiry clock (key expiry is operator-managed via
  `H_AGENT_UPDATE_KEY_EXPIRY`, `key@YYYY-MM-DD` in UTC; rotation is operator-managed
  via `H_AGENT_UPDATE_PUBKEYS`).
  Checksums remain integrity checks, not publisher authentication. Delta
  updates use a local or release-published `<asset>.patch` file (`update patch`
  creates it; release tags build patches against the previous release); the
  patch itself is not separately signed, but the reconstructed bytes must match
  release checksum/signature before touching the target. There is no
  MSI/DMG/installer-script packaging yet; archive
  assets must contain a plain host binary, not nested packages
  or installer scripts, and a running Windows binary is replaced by rename and
  may leave a `.old-<pid>` file until the next restart. Background auto-update
  relies on the operating system's per-user scheduler (schtasks/launchd/systemd
  user timer) while the user session exists: it is not a system service, does
  not install on a schedule without `enable`, and a Linux host without a
  systemd user session reports a scheduler failure.

---

## 3. Reserved, not implemented

There are no reserved commands today. `session list`, `session show`, `session export`,
`config get`, `config set` (§2.19, §2.20) and `doctor --fix` (§2.4) all shipped;
`h-agent session resume <id>` is covered by `h-agent chat --resume <id>`
(§2.3), so it is not planned as a separate subcommand. `h-agent "<prompt>"` is
not reserved either: like `h-agent chat`, it shipped in M1 (§2.3), including
the bare-prompt rule above.

There is deliberately **no** `h-agent serve`: M3 shipped the local HTTP + WebSocket
server as `h-agent web` (§2.8), which also serves the UI from the same origin, so a
separate serve-only command is not planned and the name stays an unknown command.

Also reserved but currently a script, not a subcommand: `go run ./scripts/bench`
(performance harness). It may become `h-agent bench`.

---

## 4. Compatibility notes for implementers

1. **Exit codes are the interface.** Scripts branch on `2` (usage), `1`
   (environment or turn failure), `0` (success) and `130` (interrupted `chat`).
   Keep these stable.
2. **stdout is for machines as well as humans.** `--version` prints one line and
   nothing else. `--json` prints one JSON document and nothing else. Diagnostics,
   including usage errors, go to stderr. `h-agent chat` streams human-readable
   text; pass `--json` when the answer must be machine-parsed.
3. **No colour, no ANSI, no progress spinners** in current output. Any future
   spinner must not appear when stdout is not a terminal, and must never pollute
   `--json`.
4. **`doctor` is not a liveness check for the harness.** It reports on the
   environment and always finishes in bounded time; `git` and the data-directory
   probe may touch the filesystem.
5. `--version` must not depend on config parsing: a broken config must not change
   the version line or its exit code.
6. A new subcommand is not done until this file lists it with its exit codes
   (see `AGENTS.md`, "New subcommand").

---

## 5. `h-agent index [flags]`

Builds, refreshes or reads the SQLite session index under the agent home. The
index is derived data: `--rebuild` drops it and re-derives every session from
`<dataDir>/sessions/*.jsonl`. It can be deleted at any time and rebuilt — the
logs stay the only truth (law 1), and nothing here writes to a log.

### Usage

```text
h-agent index [--rebuild] [--stats] [--search TEXT] [--json] [--db <path>]
```

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--rebuild` | bool | `false` | Drop the index and re-derive it from the logs. The only invocation that writes. |
| `--stats` | bool | `false` | Print the totals only (sessions, events, bytes, workspaces), no session list. |
| `--search <text>` | string | — | Search the indexed events. Words are ANDed and matched by prefix; at most 50 hits are printed (the API caps at 200). An **empty query is not an error**: it matches nothing and exits 0. |
| `--json` | bool | `false` | Machine-readable output: one JSON document (or array for `--search`), 2-space indent, keys in struct order, no trailing spaces. |
| `--db <path>` | string | `<dataDir>/index.db` | Index file to use. Its parent directory is the data directory `--rebuild` walks, so this is also how a second data directory is indexed. |
| `-h`, `--help` | flag | — | Print usage on stdout, exit 0. |

`--stats` and `--search` are mutually exclusive (exit `2`).

### Modes

| Invocation | Effect | `mode` printed |
| --- | --- | --- |
| `h-agent index` | Read-only: totals plus the first 20 sessions. Writes nothing. | `read-only` |
| `h-agent index --rebuild` | Rebuild, then print the same summary. | `rebuilt` |
| `h-agent index --stats` | Totals only. | — |
| `h-agent index --search TEXT` | Hits only. | — |

Without `--rebuild`, a missing index is a failure, not an empty answer: exit
`1` with a one-line hint to run `h-agent index --rebuild`. Asking about a data
directory must never create an index that claims it holds no sessions.

### stdout / stderr

- **stdout**: the report. Summary and stats are a `label  value` block (the
  summary adds a blank line and an `id  updated  status  title` table);
  `--search` prints `sessionId:seq  [type]  snippet` per hit; `--json` prints
  the document instead. Columns use a tabwriter: a two-space gap, no line ends
  in padding spaces.
- **stderr**: diagnostics only, prefixed `h-agent index: `. Nothing else is
  written there, so a clean run has empty stderr.

```text
$ h-agent index --rebuild
index       C:\Users\Administrator\.h-agent\index.db
mode        rebuilt
sessions    3
events      7
bytes       916
workspaces  2

id  updated               status  title
s1  2026-07-06T15:34:00Z  idle    hello alpha
s2  2026-07-06T15:34:00Z  idle    gamma delta
s3  2026-07-06T15:34:00Z  idle    hello again alpha
```

`bytes` is the total size of the logs covered by the last rebuild; after new
logs are appended it is stale until the next `--rebuild`, which is exactly why
the default mode reports its `mode`.

### Exit codes

| Code | When |
| --- | --- |
| `0` | The report was printed. |
| `1` | There is no index at the path and `--rebuild` was not given; no data directory could be resolved; SQLite failed to open, read or rebuild. |
| `2` | Usage error: unknown flag, a positional argument, `--stats` together with `--search`. Usage goes to stderr. |

### Example

```text
$ h-agent index --search hello --json
[
  {
    "sessionId": "s1",
    "seq": 2,
    "turn": 0,
    "type": "user/message",
    "snippet": "hello alpha"
  },
  {
    "sessionId": "s3",
    "seq": 2,
    "turn": 0,
    "type": "user/message",
    "snippet": "hello again alpha"
  }
]
```

A search that matches nothing prints nothing (text) or `[]` (JSON) and still
exits `0`: an empty result is an answer, not a failure.

## 6. `h-agent plugin <command>`

### Usage

```text
usage: h-agent plugin <command> [flags]

commands:
  new <name>           write a working plugin skeleton under the plugin root
  dev <name>           watch the plugin directory and restart on file changes
  import <path>        import a plugin written for another agent (H-Agent
                       native, Agent Plugins/Codex, Claude Code, Gemini CLI,
                       DSH/Cordis, Cursor, OpenCode, Windsurf, Continue, Roo,
                       Cline, Copilot, Qwen Code, Kimi Code, Kiro, Goose,
                       OpenHands, generic AGENTS.md/SKILL.md/MCP/hooks packages,
                       VS Code extension/.vsix, JetBrains, Dify/Coze)
  list                 show every installed plugin, its runtime and state
  start <name>         start the plugin and print its handshake
  stop <name>          send shutdown to a plugin started in this process
  call <name> <tool>   call one of the plugin's tools with JSON arguments
  doctor               show the plugin root and which runtimes exist

flags:
  --json               machine-readable output
  --ui                 let `new` also write a sandboxed sidebar panel
                       (ui/index.html declared in contributes.ui)
  --data-dir <dir>     data directory to read from
  --dir <dir>          plugin root (default: <dataDir>/plugins)
  --args <json>        JSON arguments for `call` (default: {})
  --timeout <ms>       per-request budget in milliseconds (default: 10000)
  --interval <ms>      poll interval for `dev` (default: 500)
  --once               let `dev` handshake once, print, and exit
  --runtime <name>     runtime for `new`: node (default), ts, python or exec
  --description <text> one-line description for `new`
  --as <name>          install an imported plugin under this H-Agent name
  --dry-run            let `import` report what it would do without writing
  --trust-native-ui    let `import`/`update` accept a plugin with a native
                       host-page UI module (contributes.client); high trust:
                       it runs in the host page, not in an iframe sandbox
  --force              let `new`/`import` replace a directory that already
                       exists (for `import`, only a directory created by an
                       earlier import)
  --unsandboxed        load the plugin without the OS sandbox (environment
                       isolation only; OS sandboxing is the default and fails
                       closed when it cannot be installed)
  --sandboxed          accepted for compatibility; OS sandboxing is the default
  --account <name>     account name for `auth start`
  --code <value>       code for `auth complete`
  -h, --help           this message
```

`start`, `call`, `dev`, `providers`, `auth` and `accounts` load the plugin with
the same OS confinement runtime applies to mode-selected plugins (manifest
permissions decide read-only vs. workspace-write and whether the network is
allowed). When the host cannot install that confinement the command fails
closed instead of starting an unconfined child; `--unsandboxed` is the explicit
opt-out and still gives the child only the curated environment. Before enforcing,
the host runs a cached, time-boxed launch probe; if the mechanism is present but
a child cannot actually start under it, plugins load with environment isolation
only and a note says so (rather than hanging every plugin until its timeout). A flag that a subcommand does not use
is accepted and ignored rather than refused, so `--json` works on `new` exactly
as it does on `list`.

### Where plugins are read from

`list`, `doctor`, `start` and `call` read **two** roots: the plugin root
(`<dataDir>/plugins`, or `--dir`) and the market's bundle directory
(`<dataDir>/market/bundles`). A plugin installed by `h-agent market install` is
therefore visible to `plugin list` and loadable by name without any extra step —
the market's install promise does not end at a directory nothing loads. `new`
writes only to the plugin root; it never writes into the market's store.

A name present in both roots is **refused, not resolved by order**: the two
directories can hold different code, and running the one the operator did not
mean is worse than not running. `list`/`doctor` report it as broken with both
paths named, and `start`/`call` refuse it. A missing market directory is the
normal case (nothing installed yet) and is not an error.

### Which subcommands start a process

`start`, `call` and `dev` spawn the plugin. `list`, `doctor`, `new` and `import` do not: a listing
that ran every installed plugin to describe it would be a listing that executes
code the operator only wanted to inspect. `import` reads files and writes the
converted package without running anything from the source package. `doctor` probes interpreters with
`<program> --version`, which is a spawn of the *interpreter*, never of a plugin.
`dev --once` starts one generation, prints its handshake, and stops it again;
`dev` without `--once` keeps that child alive while it watches the directory.

### `doctor`

The probe set is **derived from the installed manifests**, not fixed. Only
interpreter runtimes that at least one installed plugin asks for are probed, once
per runtime, and each reports the plugins that need it. With nothing installed it
prints `runtimes:  none needed (nothing installed)` and probes nothing.

`runtime: "exec"` has no interpreter, so it is checked differently: one `entry:`
line per exec plugin reporting whether `<pluginDir>/<entry>` **is a file**. It is
never spawned — `--version` is not part of the plugin protocol, and a native
plugin reads frames from stdin, so probing it would either hang or measure
something unrelated. `found` therefore means *present*, not *valid*; validating a
binary would require running it, which this subcommand must not do.

```
root:      <pluginRoot>
exists:    yes | no (nothing installed yet)
plugins:   <n>
broken:    <n>
runtime:   node     found | missing (<plugin names>) cannot start
entry:     <plugin>  <entry> found | MISSING (this plugin cannot start)
note:      this command starts nothing; `h-agent plugin start <name>` does.
```

`--json` emits `{root, exists, plugins, broken, runtimes, entries}` where
`runtimes` is `[{runtime, available, plugins}]` sorted by runtime (plugins sorted)
and `entries` is `[{plugin, entry, exists}]` sorted by plugin. Both arrays are
empty when nothing needs them.

Exit `1` when something installed cannot start: a broken manifest, an unavailable
interpreter, or a missing exec entry. A report that counted three problems and
exited `0` would be read as "all good" by any script that only checks the status.
Otherwise exit `0`.

### `new`

Writes `<root>/<name>/` containing the plugin manifest, entry, bundled SDK and
README (plus `package.json` for Node/TS and `ui/index.html` with `--ui`):

| File | Content |
| --- | --- |
| `plugin.json` | `name`, `version` (`0.1.0`), `description`, `runtime`, `entry` |
| `index.js`, `index.ts` or `main.py` | a plugin that answers `initialize`, lists one tool named `hello`, and calls it |
| `sdk.mjs` + `sdk.d.mts` or `sdk.py` | zero-dependency protocol SDK (`startPlugin`/`definePlugin` for Node/TS, `serve_plugin` for Python) |
| `package.json` | Node/TS only: `"type": "module"` so the ESM SDK imports |
| `README.md` | the three protocol rules that decide whether a plugin works |

`--runtime ts` writes `index.ts` while keeping `"runtime": "node"`: Node strips
type annotations at startup (Node >= 22.18 / 23.6, or 24+), so there is no build
step and the host needs no extra runtime kind. With `--ui`, `new` also writes
`ui/index.html` and declares it in `plugin.json` as
`contributes.ui: {entry: "index.html", title: "<name>"}`, so the same package
carries both its tools and its sandboxed sidebar panel.

### `dev`

Starts the named plugin, prints its handshake, then polls the plugin directory
every `--interval` milliseconds (default `500`). Changes under the directory are
debounced until one quiet interval passes; the old child is stopped, a fresh
host reads the edited manifest/entry, and the new generation is started and
handshaken. Dependency caches (`node_modules`, `.git`, `target`, Python caches)
are ignored. A broken edit prints an `error` event and keeps watching; the next
valid save recovers. UI asset changes move `ui.revision` in `GET /api/plugins`,
so an open settings panel iframe reloads in place without restarting the web
host. `--once` performs one generation and exits `0`/`1`; `--json` emits one
JSON object per line with `event` (`ready`, `reloaded` or `error`), `generation`,
and the same fields as `plugin start --json`.

Guarantees, each covered by a test:

- The manifest is one `Host::discover` accepts without a complaint — not merely
  well-shaped JSON.
- No `__TOKEN__` placeholder survives in any generated file.
- An illegal name is refused **before** anything is created. The name must match
  `^[a-z0-9][a-z0-9._-]{0,63}$`, because it becomes both a directory and a tool
  prefix.
- An existing directory is refused without `--force`, and the first generation
  survives the refusal. With `--force` the whole directory is replaced.
- `--description` is flattened to one line (newlines and tabs become spaces, the
  ends are trimmed); runs of spaces are preserved, because they are the
  operator's own words. An empty description becomes `a <name> plugin`.
- `--runtime exec` is a usage error, not a generated stub: an `exec` plugin is a
  program the author already has, and a stub with a shebang for an interpreter
  nobody installed would write a manifest that cannot start.

The generated plugin is usable with no edits. It is active for `chat` once its name
appears in `plugins.enabled` in `config.json` **or** in a mode's `plugins:` list
in `WORKBENCH.md`. Both facts are printed as next steps, because neither is obvious
from the files.

### `import`

Imports a plugin directory written for another coding agent into H-Agent's
native extension directories. Nothing in the source package is executed during
import. Every import report includes an explainable `compatibility` object
(`{level,evidence,gaps,versionSource,partial}`): `level` is `native`,
`declarative`, `compatible`, `subset` or `reference`; `evidence` lists matched
layout, manifest and runtime markers plus the selected detection rule
(`rule:<id> (<criterion>)`; multi-marker packages add
`rule:also-matches(...)` for lower-priority rules that also matched); `gaps`
lists unimplemented or partial
capabilities (DSH/Cordis runtime stays a subset and unknown services degrade to
inert proxies; mixed DSH bundles name both parts); and `versionSource` records
the manifest that supplied the version. Plain output prints the level, version
source and detection evidence; `--json` includes the full object.

| Layout recognized | What is imported |
| --- | --- |
| H-Agent native (`plugin.json` with `runtime` and `entry`/`command`) | the directory is copied as-is and validated with `h_agent_plugin::manifest::read`; `--as` is refused because the manifest name is the identity |
| Agent Plugins 1.0 / OpenAI Codex (`plugin.json` or `.codex-plugin/plugin.json`, `skills/`, `mcp.json`/`.mcp.json`, `hooks/hooks.json`) | skills, manifest-declared context, MCP servers, command hooks |
| Claude Code (`.claude-plugin/plugin.json` or auto-discovered `commands/`, `agents/`, `skills/`, `hooks/hooks.json`, `.mcp.json`) | skills copied under `<dataDir>/skills/`; `commands/*.md` preserved as generated skills plus `command_<slug>` tools (argument expansion, inline shell, `allowed-tools`); `agents/*.md` converted to generated skills (`<plugin>-agent-*`) with role metadata notes; MCP servers and hooks |
| Gemini CLI (`gemini-extension.json`) | `contextFileName` (default `GEMINI.md`) as an adapter context prompt; `commands/**/*.toml` as generated skills plus `command_<slug>` tools; `skills/`, `agents/` and inline `mcpServers` (including `httpUrl` and `includeTools`/`excludeTools`) imported; `excludeTools` enforced by the adapter |
| DSH / Cordis (`package.json` with `dsh.bundle`, `dsh.server` or `dsh.client`) | declarative assets (skills, commands, agents, context, MCP, hooks) plus an out-of-process Cordis runtime subset: bundle patch YAML (`insert`/`disable`/`remove`), loadable Node/JS modules copied into an adapter plugin, generated `cordis_runtime.mjs`, a bundled single-file sucrase 3.35.1 for complete on-demand `.ts/.mts/.cts/.tsx` loading (JSX via `@h-agent/cordis-jsx-runtime`) and `@deepseek-ai/{dsh-tools,cordis,schemastery}` shims; tools, tool guards, `tools/pre-execute`, `tools/post-execute` and `agent/pre-step` are bridged over JSON-RPC, `!!js` config expressions and dynamic/non-boolean `disabled` conditions are evaluated before an entry mounts (static `disabled: true` is dropped at import). A web `dsh.client` bundle is copied as `client/h-agent-dsh-bundle.js` with its sibling lazy chunks and static assets (single file limit 16 MiB; sidecars bounded at 512 files / 32 MiB) plus a generated `client/h-agent-dsh-client.js` native client adapter (`contributes.client.entry`) that emulates `window.__ModuleLoader__` lazy-CJS, React/jsx-runtime and common `@deepseek-ai/dsh-client-*` shims and maps common DSH slots onto H-Agent slots (including `uiConversation.userText` rules plus `conversation.user.text.node` components rendered through the native `conversation.user.text` user-text slot); unmapped slots and unknown modules degrade lazily and are recorded under `globalThis.__H_AGENT_DSH_CLIENT__` (DSH shell and upstream settings/sidebar owner slots are reported separately in `structuralSlots`; `remote.pluginManager` listing and enable/disable are bridged to H-Agent `/api/plugins`, alongside `pluginInventory`, `modules.entries`, `configForms` and `layout.selectPanel`, `readBundleDetail` synthesizes Markdown details from the H-Agent catalog, `setPluginEnabled` shares the package enable/disable path, `removeBundle` calls H-Agent `POST /api/plugins/{name}/remove` to uninstall the package, `inspect`/`installBundle` dry-run and then import a local directory, archive, npm/git spec or tarball URL through H-Agent `POST /api/plugins/import` (with an optional `registry` override), `updateBundle` re-imports a requested version as `name@to` or otherwise re-imports from the recorded source through `POST /api/plugins/{name}/update`, `registries` reports npmjs with the npmmirror fallback, `listVersions` queries the npm registry for versions newer than the installed one, `pluginRegistryProbe.fastest` races the two registries with a 1.5 s timeout, `cancelInstall`/`waitForInstall` report that there is no DSH install transaction, and `configForms.describe()` exposes a valid store whose `view.namespaces` carries the `ui-settings` view, a local event bus connects `ctx.on`/`ctx.emit` with `remote.$on`/`$emit`, `modules.entries.retry` fires `connection/reset` locally, remotely and across
adapters, `remote.$host.isLoopback` reports the local connection, `modules.entries.releaseChange`/`dismissRelease`, `configForms.developerTools` and `connection.reconnect` keep local state, `remote.settings.describe` answers with a valid document (`namespaces` contains the `ui-settings` view, `writable: true`, `hasDocument: true`), `remote.settings.mutate` validates the revision fence and writes/clears `ui-settings.enabled` (`set`/`unset`, persisted to page `localStorage` under `h-agent.dsh.ui-settings` and synced across plugins with a window event), and `openSettingsDocument` navigates to the H-Agent settings view (`#/settings`) and answers `{opened: true}`, `configForms.describe` exposes a describe face with `ensure`/`hasDocument`, `configForms.get("ui-settings")` and `developerTools` stay in sync with the shared `ui-settings` state (unserved namespaces report `unavailable`, and `whileServed` registers/unregisters as the served set changes), and `shortcuts.register` publishes entries into the `catalog` store; remaining unbridged host services use inert proxies and are recorded in `inertServices`/`inertServiceCalls`). Missing entries, non-web or unresolvable `dsh.client` bundles, oversized client bundles/assets, or truncated sidecar trees keep `partial: true` with warnings; ESM client bundles with bare `import` statements are rewritten to generated `h-agent-dsh-shims/`, and missing modules or unknown services degrade through lazy compatibility proxies recorded in `missingModules`/`inertServices` |

| Cursor (`.cursor-plugin/plugin.json`, `rules/**/*.mdc`, `commands/`, `agents/`, `skills/`, `hooks/hooks.json`, `mcp.json`/`mcp_config.json`) | rules are merged into a generated `h-agent-context.md` (frontmatter stripped, rule bodies kept under headings); commands, agents, skills, MCP servers and Cursor hooks (`preToolUse`/`postToolUse`/`beforeSubmitPrompt` map directly to the three adapter phases) |
| OpenCode (`opencode.json`/`opencode.jsonc`, `.opencode/` components) | inline `command` entries become command tools plus generated skills, inline `agent` entries become native experts, inline `mcp` entries become MCP config (local array `command` split into `command`/`args`, remote keeps URL/headers, `enabled: false` skipped); `.opencode/{commands,agents,skills}` and `.opencode/plugin(s)/*.ts|js` are copied/imported; JSONC comments and trailing commas are accepted |
| Windsurf / Devin (`.windsurf/`, `.devin/`, `.windsurfrules`) | `.windsurf/workflows` and `.devin/workflows` become commands; rules merge into generated context; skills import as native skills; no manifest file required |
| Continue (`.continue/`) | `prompts`/`rules`/`agents` from `config.json`/`config.yaml`, plus MCP servers from `mcpServers` and `.continue/mcpServers/*.yaml|json`, are imported; `.continue/{prompts,rules,agents,skills}` directories are imported too |
| Roo Code (`.roo/`, `.roomodes`, `.roorules`) | `.roo/rules*` merge into context; `.roo/commands` become commands; `.roo/skills` and `.roo/agents` import as native assets; `.roomodes` `customModes` become native experts |
| Cline (`package.json` `cline.plugins`, `.cline/plugins/*.ts|js`, `.clinerules`, `.cline/` components) | declarative rules/commands/skills import normally; declared AgentPlugin entries load inside the adapter child through `vendor_runtime.mjs` (unbuilt TS/TSX is transpiled by the bundled sucrase), supporting `setup(api, ctx)` `registerTool`/`registerTools`/`registerCommand` and `beforeRun`/`beforeTool`/`afterTool`/`onEvent` hooks; unknown API methods record a warning and are safely ignored |
| GitHub Copilot / VS Code (`.github/plugin/plugin.json`, `.github/{prompts,agents,instructions,skills}`, `com.github.copilot/`, `copilot-instructions.md`) | `prompts` become commands, `agents` become experts, `instructions` and `copilot-instructions.md` merge into context, `skills` import natively; Copilot/Cursor hook files and `mcp.json` are recognized as well |
| VS Code native extension (`package.json` with `contributes.languageModelTools` / `chatParticipants` / `chatSkills`; directory or `.vsix` archive unpacked from `extension/`) | declared tools/chat participants/commands are recorded in generated context; the `main`/`browser` entry loads in `vendor_runtime.mjs` through a `vscode` shim, tools registered via `vscode.lm.registerTool` join `tools/list` (`invoke(options, token)` returning `LanguageModelToolResult`), and minimal `commands.registerCommand`, `window`, `workspace.fs`, `Uri`, `Disposable`, `EventEmitter` APIs are provided; `partial: true`, VS Code editors/UI/webviews and other host APIs are not emulated |
| JetBrains (`META-INF/plugin.xml`, `plugin.xml` or `src/main/resources/META-INF/plugin.xml`) | extracts plugin `id`/`name`/`version`/`vendor`/`description` and an `<action>` index into generated reference context; `partial: true`, JVM bytecode and IDE actions cannot execute in the Node adapter |
| Dify (`app.yml`/`workflow.yml` YAML or a directory containing one) | recognizes `kind: app` or `app`+`workflow` documents, extracts app `name`/`description`/`mode`, the `workflow.graph.nodes` outline and prompt keys such as `prompt`/`prompt_template`/`system_prompt`, and generates an H-Agent skill carrying those instructions; `partial: true`, the Dify runtime, knowledge bases, tools and credentials are not migrated |
| Coze (`bot.json`/`workflow.json` JSON or a directory) | recognizes `bot_id`/`prompt_info` exports or documents with `nodes`, extracts bot prompts and the node outline (including `llmParam` rows with `key: prompt`), and generates a skill; `partial: true`, the Coze runtime, plugins and credentials are not migrated |
| Qwen Code extension (`qwen-extension.json`, same shape as Gemini CLI extensions) | imports `contextFileName`/`QWEN.md`/`AGENTS.md` context, `commands`, `skills`, `agents`, `mcpServers`, hooks and `excludeTools` filters |
| Kimi Code plugin (`kimi.plugin.json` or `.kimi-plugin/plugin.json`) | imports `skills` (including a root `SKILL.md`), `commands`, `agents`, `mcpServers`, hooks, and merges `systemPrompt`/`systemPromptPath` into context; `partial: true`, Python tools and host APIs are not migrated |
| Kiro custom agent (`.kiro/agents/*.json`, `.kiro/steering`, `.kiro/skills`, `.kiro/hooks`, `.kiro/settings/mcp.json`) | agent JSON becomes native experts and skills (keeping description, resources, welcomeMessage and MCP names); steering merges into rule context; skills, hooks and MCP import; `partial: true`, Kiro host UI/permission semantics are not migrated |
| Goose recipe (`recipe.yaml`/`.yaml`/`.json` or a `.goose/recipes` directory) | recipe title, description, instructions, prompt, activities, parameters and sub-recipes become an H-Agent skill; stdio/HTTP extensions become MCP servers while builtin extensions are skipped with a warning; `.goosehints` joins context |
| OpenHands (`.openhands/microagents`, `.openhands/skills`, `.openhands/agents`, `.openhands/{mcp,hooks}.json`, `AGENTS.md`) | microagents become skills (keeping trigger notes), and standard skills/agents/MCP/hooks/context import; `setup.sh` is not executed automatically and emits a warning |
| Generic agent package fallback (when no vendor manifest matches) | automatically scans `AGENTS.md`/`CLAUDE.md`/`GEMINI.md`/`QWEN.md`, `SKILL.md`, and skills, prompts/commands, agents, rules, MCP and hooks under common folders such as `skills/`, `.agents/`, `.agent/`, `.claude/`, `.qwen/`, `.kimi/`, `.trae/`, `.qoder/` and `.codebuddy/`; a new agent using these conventions imports without adding a vendor branch |

`plugin import <path>` also accepts a single `.yml`/`.yaml`/`.json` file (Dify/Coze exports, Goose recipes or Kiro agent JSON), staging it in a temporary directory before applying the formats above.

Install layout: the plugin directory goes under `<pluginRoot>/<name>/`
(non-native layouts receive a generated `plugin.json` with a Node adapter and
the original manifest, when present, is kept as `.h-agent-upstream-plugin.json`);
generated or copied skills go under `<dataDir>/skills/` — the directory and the
`SKILL.md` `name:` are rewritten to `<plugin>-<skill>` so two packages cannot
shadow each other. `commands` and `agents` may also be declared as a path string
or path list in the manifest (single file or directory) for every layout. MCP
servers are merged into `mcp.servers` in `config.json` with names prefixed by
`<plugin>-` (SSE transport and unresolved `${...}` placeholders are skipped). A marker
`.h-agent-import.json` records the source, owned skills, MCP server names and
hooks; it is what lets a later `--force` replace only what the importer owns.
A hand-written skill with the same name, an unowned plugin directory, or an
existing MCP name not owned by an earlier import is refused or skipped rather
than overwritten.

Hooks map to the three H-Agent plugin phases: `PreToolUse -> before_tool`,
`PostToolUse -> after_tool`, `UserPromptSubmit -> before_turn`.
`before_turn` runs at step 0 of a turn and can either append context or block
the turn (`block: true` with `reason`; step > 0 is ignored), matching the
plugin protocol hook payload. The same `before_tool` phase enforces Gemini
`excludeTools` (exact, wildcard, and command-prefix patterns such as
`run_shell_command(git)`), MCP server `includeTools`/`excludeTools` filters
over `mcp__<server>__<tool>`, and a command's `allowed-tools` list for the
turn that invoked it (reset on the next `before_turn`). Vendor commands expand
`$ARGUMENTS`, `$1`..`$9`, `${N}`, plugin-root placeholders and `` !`cmd` ``
inline shell; vendor agents are role guidance only (H-Agent does not switch
models per agent or enforce per-role tool isolation). Other events and
non-command hook entries are reported in `skipped`. The source tree is copied
with a bound of 5000 files / 128 MiB and symbolic links are refused.

Newer Cline and OpenCode code plugins load in the separate Node child through the generated adapter's `vendor_runtime.mjs`; import itself still executes no package code. Cline side recognizes `package.json` `cline.plugins`, `.cline/plugins/*.ts|js` and the exported AgentPlugin object, with `@cline/sdk` `createTool`/`defineTool` shims; tools from `api.registerTool`/`registerTools`/`registerCommand` join `tools/list`, `beforeRun` maps to `before_turn` (`stop` blocks, `appendContext` appends), `beforeTool` maps to `before_tool` (`skip` blocks, `policy.autoApprove: false` asks for approval, `input`/`args` rewrites arguments), `afterTool` maps to `after_tool` (replaces the result and appends context), and unknown API methods only record a warning and return undefined. OpenCode side accepts function exports or `Plugin.define({setup})` with `@opencode/plugin` and `@opencode-ai/plugin` shims; tools from the `tool` hook join `tools/list`, `tool.execute.before` blocks by throwing and rewrites `output.args` in place (H-Agent tool names map to OpenCode aliases such as `read`/`edit`/`bash`), `tool.execute.after` merges `output` back into the tool result, and `event` runs as an observer hook. Unbuilt TS/TSX plugin entries use the bundled sucrase 3.35.1 (Node 22.15+ uses `module.registerHooks`; older runtimes need a local transpiler). This remains a compatibility subset: OpenCode TUI/GUI/RPC parts, `chat.message` argument rewrites, `experimental.*` hooks, and Cline presentation/provider extensions are not migrated; unknown methods log warnings instead of crashing, and `node_modules` dependencies are not copied with the package and must ship with it or be installed ahead of time.

`h-agent plugin import` also accepts `.vsix` archives: import unpacks the zip with limits (at most 5000 files / 128 MiB, skipping absolute paths, `..` and symlinks) and uses `extension/` as the extension root. VS Code native extensions use the `vscode` branch of the same `vendor_runtime.mjs`: staging writes a `node_modules/vscode` compatibility shim with both CJS and ESM entry points sharing the `globalThis.__H_AGENT_VSCODE__` registry, the adapter loads the `main`/`browser` entry and calls `activate(context)`, and tools from `contributes.languageModelTools` plus runtime `vscode.lm.registerTool` registrations form the tool list. `invoke` results (`LanguageModelToolResult` with `LanguageModelTextPart`/`LanguageModelDataPart`) are normalized into tool output; calling a declared but unregistered tool returns a clear error. This is a compatibility subset: VS Code editors, views, webviews, terminals, debuggers and other host APIs are not emulated, so extensions depending on them log warnings during `activate` and degrade safely. JetBrains imports metadata/action context only; Dify/Coze convert prompts and node outlines into a generated skill and never call their hosted services.

Recent DSH client packages also rely on runtime assets and small helper
modules: `require.asset("plugins/@scope/pkg/assets/...")` resolves to the
imported plugin's copied `client/assets/` URL (a cross-package path maps to the
sibling plugin directory), `@deepseek-ai/dsh-client-schema-form` provides
`rehydrateSchema`, `validateDraft`, `nodeAtPath`, `getPath`, `hasPath`,
`setPath` and `deletePath` over serialized schema nodes, and
`@deepseek-ai/dsh-api-gateway/client` provides `RemoteStreamCarrierError`,
`apply` and `inject`; `remote.$stream` opens its carrier lazily on first
iteration, reports non-iterable or failing carriers through `carrierFailed`
and aborts/closes on `dispose`; session snapshots include empty
`jobsBySession` and `subagentsByParent` maps, `indexSubagentDescendants`
returns a `Map`, slot owner props always carry an `entries` array, and known
host-only services (`slash`, `accountUi`, `frameForwarding`,
`dynamicCordisRunner`, `remote.connectorAccounts`, `remote.imConnector`,
`remote.officePreview`, `remote.readAloud`, `remote.dynamicCordisRunner`)
return explicit empty or unsupported answers instead of inert proxies. DSH
shell decoration slots such as `conversation.chat.*`,
`conversation.input.overlay`/`model`/`plan`, `conversation.hero.*`,
`sidebar.workspaces.directoryFlow`, `sidebar.panellist.actions`,
`contextMenu.icon`, `plugins.bundle.config` and `connectors.custom`/`actions`
are classified as `structuralSlots`, while `sidebar.right.pane.tab.title` maps
to H-Agent `sidebar.right.pane.title` and
`sidebar.right.tab.document.office.native` maps to
`sidebar.right.tab.document`.

DSH runtime compatibility is a deliberate subset, not the full Cordis service
graph: unknown Cordis services and unknown DSH client modules degrade through
lazy compatibility proxies (with diagnostics) instead of crashing; unmapped DSH
client slots stay in the plugin's local slot registry; DSH shell structural slots
and remaining unbridged host-internal services are reported separately
(`structuralSlots` / `inertServices`), while `remote.pluginManager`,
`modules.entries`, `configForms` and `layout.selectPanel` bridge to the H-Agent
catalog, client-sync state and plugin-page navigation, the event bus bridges
`ctx.on`/`ctx.emit` with `remote.$on`/`$emit` and fans events across imported
adapters through the page-level `h-agent:dsh-event` channel, the primitives
shim renders `Input`, `SegmentedTabs`, `StateDot`, `TerminalBlock`,
`DetailDocument` (plus `detailDocumentState`/`useDetailDocumentLabels`),
`Toast`, `Modal`, `Portal` (`useDocumentPortal` on slot props), `Menu`/
`MenuItemButton`, `ConnectionIndicator`, `ShortcutKeys`, `Switch`/`Checkbox`
and `Tag`/`Badge` as real interactive DOM instead of dropping them, `Icon*`/
`PluginArtwork*`/`FishLogo` render as inline SVGs (known names get dedicated
glyphs and unknown `Icon*` exports get a neutral glyph), `Tooltip` attaches a
native `title` to its child, `useDismissOnOutsidePointer` dismisses on outside
pointer input, `useModalLayer`/`closeTopModal`/`isBehindModal` maintain an
overlay stack with Escape-to-close and focus restoration, `writeClipboard`
writes via the Clipboard API with an `execCommand` fallback, and
`focusWithoutRing` focuses without scrolling; `remote.settings`
serves an `ui-settings` namespace view backed by page-local storage (with
revisioned `mutate` and cross-plugin window events) while `openSettingsDocument`
navigates to the H-Agent settings view and unserved namespaces answer with
structured refusals. Unbuilt TypeScript sources are transpiled by the bundled
sucrase copy when the generated adapter loads them. Non-web or unresolvable
`dsh.client` bundles, oversized client bundles/assets, and truncated sidecar
trees keep `partial: true` with warnings. ESM client bundles with bare `import`
statements are rewritten to generated static shims backed by the adapter's
module table (unknown namespace members are discovered from source member
accesses, and anything else degrades to an inert proxy recorded in diagnostics);
unknown modules and remaining runtime services degrade through lazy proxies
recorded in `missingModules`/`inertServices`/`inertServiceCalls`. Import never
executes the source package, and only the generated adapter starts it after
installation.

Host halves that import DSH infrastructure packages receive built-in
`node_modules/@deepseek-ai/` shims for `dsh-error`, `dsh-typert-protocol`,
`dsh-fs-env`, `dsh-fs-exec-host`, `dsh-environment`,
`dsh-environment-ssh-config`, `dsh-tool-environment`, `dsh-exec-host`,
`dsh-exec-host-ssh-config` and `dsh-tool-exec-host`; companion runtime modules
named by `dsh.bundle.patch` resolve to those shims without installing npm
packages. The Cordis runtime supplies local-only `workingDirectory`,
`environments`, `execHosts`, `toolEnvironments` and `toolExecHosts` services,
so environment/exec-host entries mount cleanly while reporting a single local
target. On the web client, `remote.environmentOption` and
`remote.execHostOption` answer `state` with no remote hosts, list directories
inside the active workspace through `remote.workspaceFiles` (and refuse paths
outside it), and refuse remote selections; `connection.api.skills.list`
returns the host skill roster through the plugin context's `api.skills()`, and
client bundles may export a Cordis `Service` subclass directly (instantiated
with `new`) as well as an `apply` function.

The generated client compatibility layer also exposes a cross-plugin shared
service table on the page (including `uiSession`, `sidebarRight` and
`sidebarRightTabs`, with descriptor/tab contributions queued and replayed
after service construction so subclass fields are initialized first),
`remote.$mount` contribution mounting, a Cordis `Service` base class, store
`shallowEqual`/`notifySubscribers` helpers, runtime settings-scope controllers
(`bindSettingsScope`/`createSettingsScopeController`), conversation event/view
registries, `SettingsFormModel`, `settingsTextField`, `settingsNumberField`,
`rankByName`, `standardHookPropName`, `SlotCore`, and safe `zod` and dockkit
module shims. Owner slots `sidebar.workspaces`, `settings.plugins.tab` and
`settings.plugin.item` map to `sidebar.top`, `settings.section` and
`plugins.item`; DSH shell structural slots remain recorded in `structuralSlots`
rather than `unmappedSlots`. Namespace-only bare ESM imports (`import * as ns`)
always receive a generated shim, even when no member access is discovered.

Covering the full DSH client package set adds another batch of runtime bridges: `primitives.modalSelector` is a CSS selector usable with `querySelectorAll`; `SlotCore` implements a minimal change-notification surface (`onMutate`, `getVersion`, `isLive`, `subscribe`, `entries`, `register`); `slots` provides `install`/`installLocale`/`snapshot` and `modules` exposes its entry table through `globalThis.__DSH_MODULES__`; `@deepseek-ai/dsh-api-gateway/client` adds `RemoteSnapshotStream` (snapshot-aware `replace`/`update`, `failed` on error, `dispose` ends iteration) and `@deepseek-ai/dsh-client-script-realm/client` provides `ScriptRealmError`; `sidebarRight` accepts `registerCloseHandler`/`runCloseHandlers` and ignores duplicate fallback tab kinds for the same band (noop plus warning); `webTerminals` provides an idle terminal store with a mountable `view`, while `loader`/`scriptRealms`/`resources`/`typert` return safe empty implementations; `remote.sessionStatus.follow` stays pending until aborted, `remote.credentials.describe` reports unconfigured read-only refs, and `remote.remoteConnection` answers status/actions with unsupported; `connection` remains host-owned, its `start()` returns a stoppable empty loop, and imported DSH shell packages cannot replace it; `@deepseek-ai/dsh-client-hmr` skips its own `/plugins/events` SSE because H-Agent's plugin asset refresh owns that responsibility.

`<path>` may be a plugin directory, a single Dify/Coze `.yml` / `.yaml` /
`.json` export file, a local `.tar` / `.tar.gz` / `.tgz` archive,
or a remote spec: `npm:<pkg>[@version|tag]` (optionally `?registry=<percent-encoded
URL>`), `github:owner/repo#ref`, `git+<url>#ref`, an archive
URL, or a bare npm package name. npm consults `H_AGENT_NPM_REGISTRY` /
`NPM_CONFIG_REGISTRY` / `npm_config_registry` first, then
`registry.npmjs.org` and `registry.npmmirror.com`; downloaded tarballs verify
`dist.shasum` (SHA-1) and the sha256 in `dist.integrity`, and version ranges are
refused explicitly. Archives and downloads are unpacked into a temporary
directory under the data dir; the import record keeps the original spec, so
`update` re-downloads or re-reads the same source. Git clones allow only
http/https/ssh/git protocols and never prompt interactively.

`--dry-run` plans and reports without writing the plugin directory, skills,
`config.json` or the transaction journal. A package with a native host-page UI
module (`contributes.client`, including DSH client bundles that import generates
a native client adapter for) is high trust: its UI code runs in the host page
realm with built-in UI privileges, not in an iframe sandbox. Such a package is
reported with `nativeUi: true`; dry-run still succeeds, but a real import is
refused unless `--trust-native-ui` is given (text mode also warns after a
trusted import), and enabling it through the API/UI requires the same explicit
`trustNativeUi: true` confirmation. `--as <name>` overrides the derived
name for non-native layouts. `--force` replaces a directory previously created
by `plugin import`, rolling back the plugin, skills and config patch if any
commit step fails; owned skills dropped by the new version are removed, and
duplicate hook documents are counted once. Real imports commit under the import
lock: before moving anything they revalidate the plugin, skill and expert
targets and the touched MCP server names under the config lock, aborting
without overwriting when a concurrent update was found. The commit is recorded
in `${data_dir}/.plugin-import-txn.json` (`version: 1`); an interrupted half
commit is recovered at the start of the next real import (`Prepared` restores
the previous assets and config, `Committed` only cleans backups). When the
target or config was edited by the user after the interruption, recovery keeps
the user's update and the previous backup, retains the journal and reports the
conflict for the operator. If cleanup fails after a commit, the import still
succeeds but reports a warning and keeps the `Committed` journal for retry.

With `--json`, stdout is one object:
`{source, name, version, description, pluginDir, dryRun, partial, nativeUi, permissions,
files, filesTruncated, prompts, promptsTruncated, skills, experts, mcpServers, hooks, context,
skipped, warnings}`. `nativeUi` is true when the package contributes a native host-page UI
module. `files` lists the sorted package files copied into the plugin directory (`.git`
excluded, capped at 500 with `filesTruncated`); `prompts` previews the context prompt,
skill `SKILL.md` bodies, command bodies and imported experts (`{kind,name,source,text,truncated}`,
at most 12 entries and 4000 characters each, with `promptsTruncated` when clipped or omitted).

### stdout / stderr

stdout carries the listing, the handshake, the tool output, the doctor report,
what `new` wrote, or what `import` planned/installed. Warnings and skipped items
from `import` go to stderr in text mode and inside the JSON object in `--json`
mode. Diagnostics go to stderr. With `--json`, stdout is one JSON
value for one-shot commands (`new` emits `{name, runtime, directory, files, ui}`
with `files` sorted); `dev --json` is newline-delimited JSON with one event per
line.

A broken manifest is never silently skipped by `list`: its path, message and code
go to stderr, because a plugin that stopped parsing is the reason its tools are
missing.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | The command did what it says. An empty plugin root is `0`, and listing it does not create the directory. |
| `1` | A plugin failed to start; a tool reported `isError`; the filesystem refused a write; an existing directory was found without `--force`; no readable plugin exists while broken ones do. |
| `2` | Usage error: unknown command or flag, a missing name, an illegal name, an unknown runtime, `--args` that is not JSON, a non-positive `--timeout` or `--interval`. Usage goes to stderr. |

A tool that ran and failed exits `1` and prints the plugin's own words plus
`the tool itself reported a failure`. A tool that was never attempted — an
unknown tool name — exits `1` with the JSON-RPC error code instead. The
distinction is the protocol's (`crates/plugin/PROTOCOL.md`), not this command's.

### Example

```text
$ h-agent plugin new greeter --description "says hello to a name"
created node plugin greeter in <dataDir>/plugins/greeter
  README.md
  index.js
  package.json
  plugin.json
  sdk.d.mts
  sdk.mjs

next: h-agent plugin dev greeter        # edit files and restart on save
      h-agent plugin call greeter hello --args '{"name":"world"}'
      add "greeter" to plugins.enabled in config.json, or list it under plugins: in a mode's WORKBENCH.md

$ h-agent plugin call greeter hello --args '{"name":"world"}'
hello, world
```

## 7. `h-agent market <command>`

### Usage

```text
usage: h-agent market <command> [flags]

Install bundles from an index into <dataDir>/market. A bundle is a gzipped
tarball; the index publishes its SHA-256 and the install refuses any tarball that
does not match, so a truncated or edited download never reaches `bundles/`.

A bundle carries a kind: a plugin (`plugin.json`), a skill (`SKILL.md`) or a
workbench (`WORKBENCH.md`). The kind is recorded in the index entry so the loader
that owns that directory finds it after install; an entry without `kind` is a
plugin, the only kind that existed before the field did.

commands:
  list                 show the installed bundles and their versions
  search <text>        list index entries whose name or description matches
  install <name>       install a bundle (accepts name or name@version)
  remove <name>        uninstall a bundle, refusing if a file was edited
  rollback <name>      restore the previous version kept by the last replacement;
                       `--snapshot <id>` picks an older kept snapshot instead
  verify [name]        report files whose digest no longer matches
  pack <dir>           pack a plugin, skill or workbench directory into a bundle tarball
  publish <dir>        pack every bundle directory under <dir>, write index.json and sign
                       it with --key (needs --base-url and --key; refuses an existing index)
  keyexpire <id> <date> set a trusted key's UTC YYYY-MM-DD expiry in trusted-keys.json
  keyrevoke <id>       mark a trusted key revoked in trusted-keys.json

flags:
  --json               machine-readable output
  --data-dir <dir>     data directory (default: the h home's configured one)
  --root <dir>         market root (default: <dataDir>/market)
  --index <url>        index URL; required by `search` and `install`
  --force              replace an installed bundle after verifying it is unmodified;
                       keeps the old version if the replacement fails, and on success
                       keeps it as a rollback snapshot (up to five per bundle)
  --snapshot <id>      `rollback`: restore this kept snapshot id instead of the newest
  --require-signature  refuse a bundle whose index entry carries no signature
  --trusted-keys <f>   read trusted keys from <f> (default: <market root>/trusted-keys.json)
  --out <dir>          where `pack`/`publish` writes outputs (default: .)
  --expires <date>     `keygen`/`keyexpire`: optional UTC YYYY-MM-DD key expiry recorded in trusted-keys.json
  --base-url <url>     `pack`/`publish`: URL prefix for tarballs; writes/merges index.json
  --kind <kind>        `pack`: plugin, skill or workbench (default: from the directory)
  --version <ver>      `pack`: version for a skill or workbench (default: 0.1.0)
  --os <os>            `pack`: target os for a native build (windows/linux/darwin)
  --arch <arch>        `pack`: target arch for a native build (amd64/arm64)
  -h, --help           this message
```

The index is `{"version":1,"bundles":[...]}`. Each bundle carries `name`,
`version`, `description`, `tarball` (absolute http(s) URL), `sha256`, `size` and
an optional `kind` (`plugin`, `skill` or `workbench`; absent means `plugin`), plus
optional `author`, `homepage` and `signature`. `list --json` reports the record
metadata (`description`, `author`, `homepage`, `kind`, `source`, `signedBy`,
`signatureStatus`, `previousVersion`, `history`); absent strings are empty rather than
`null`. `history` lists kept rollback snapshots newest first with `id`, `version`,
`replacedAt` and `replacedBy`; `previousVersion` is the newest entry's version. `search --json` adds `author`, `homepage`, `kind`, `sha256`, `signedBy`
and `signatureStatus`, where the status is `verified`, `unsigned`,
`unknown-key`, `no-keyring`, `unusable-keyring` or `invalid`; a broken keyring
only degrades that label and never fails the search.
The install proves the digest against the bytes actually received and refuses a
mismatch, a short body, or a body larger than declared; an unknown `kind` is
refused with `market: bundle kind is not one this build knows`, and a bundle
declared as `skill` or `workbench` whose tarball root lacks `SKILL.md` or
`WORKBENCH.md` is refused the same way. A requirement is an exact version or
`*`; ranges are refused by name, and `*` resolves only when the index lists one
version of that name, so upgrading or rolling back names the version explicitly
(`install <name>@<version> --force`).

With `--force`, replacing an installed name is transactional: an edited file or
an extra file in the current bundle is refused, the new tarball is verified and
fully extracted before the old directory is moved aside under `<root>/.staging`,
and a failure while moving or recording the new version restores the old
directory and leaves `installed.json` unchanged. A failed forced replacement
keeps the previous version in place and appends `(previous version <v> kept
unchanged)` to the error. On success the displaced directory and its record are
kept under `<root>/.previous/<name>/snapshots/<id>/` (`bundle/` plus `record.json`,
up to five snapshots per bundle; the flat folder written by older builds reads as
`0000`) as a rollback snapshot, and `list --json` reports the newest version as
`previousVersion` and all of them in `history`. `rollback <name>` verifies the
current install and the chosen snapshot, swaps it back, rewrites the old record,
and discards that snapshot and any newer ones; `--snapshot <id>` picks an older
kept snapshot (default newest). An edited current file or edited snapshot is
refused, and a missing snapshot or unknown id is `404`-style not-found
(`no previous`). `--json` reports the displaced
version on install as `replaced` (`null` for a fresh install), and rollback
reports `name`, `version`, `displacedVersion`, `path`, `signedBy` and `files`.
Because older versions also stay in the index, `install <name>@<older-version>
--force` remains a way to move versions when the index still lists the old one.

The index URL is operator-supplied. There is no account or hosted store;
signature checking is opt-in through `--require-signature` and
`--trusted-keys` (default `<market root>/trusted-keys.json`; its absence makes
signed bundles untrusted and unsigned bundles installable). Each trusted key may
carry optional `expiresAt` (`YYYY-MM-DD`, UTC; inactive on and after that day)
and `revoked` (`true` refuses old bundles too); malformed dates refuse the
whole keyring. `keyexpire <id> <date>` and `keyrevoke <id>` update an existing
keyring in place (validated before an atomic replace; an unknown id or malformed
date fails without touching the file). Installation writes
files only and never executes bundle code. The plugin host starts a plugin only
when `plugin start`, `call` or `dev` asks for it.

### `pack`

Publishes a bundle. The directory kind is detected by its marker file, or named
with `--kind`:

- `plugin`: `<dir>/plugin.json` carries `name`, `version` and `description`. The
  entry may add `--os`/`--arch`; the tarball is
  `<out>/<name>-<version>[-<os>-<arch>].tar.gz`.
- `skill`: `<dir>/SKILL.md` must exist and parse through the same scanner the
  host uses; `name` and `description` come from its frontmatter (missing or
  unsafe names, and empty descriptions, are refused). The version is
  `--version` or `0.1.0`, and the tarball is
  `<out>/<name>-<version>.tar.gz`.
- `workbench`: `<dir>/WORKBENCH.md` must exist, its slug must equal the
  directory name, and `description` must be non-empty. The version is
  `--version` or `0.1.0`, and the tarball is `<out>/<slug>-<version>.tar.gz`.

Without `--kind`, `plugin.json` wins over `SKILL.md`, which wins over
`WORKBENCH.md`; a directory holding none of them, or a `--kind` that does not
match what the directory holds, is refused (exit `1`); an unknown `--kind` value
is a usage error (exit `2`). Skill and workbench bundles are
platform-independent: passing `--os` or `--arch` with one is a usage error.

Every file under `<dir>` is packed, and the printed `sha256` and `size` are the
ones `install` verifies. With `--base-url`, an index entry — including
`kind` — is written to (or merged into) `<out>/index.json`, with `tarball` set
to `<base-url>/<filename>`. The merge key is name + version + os + arch — the
same key the index enforces — so re-packing a changed bundle **replaces** its
entry instead of adding a duplicate, and the merged document is re-validated
before it is written. Without `--base-url` the tarball is still produced and no
index is written; the digest and size are printed so the entry can be completed
wherever it will be hosted.

`--os` and `--arch` must be given together (or not at all) and must be from the
accepted sets; a half-declared platform is a usage error, not a default. The
tarball is written with the market's own encoder, so the digest `pack` prints is
the digest `install` verifies — the same codec, not a second implementation.

```text
$ h-agent market pack examples/plugins/hello --out dist --base-url https://example.invalid/p
packed hello 1.0.0 (3 file(s))
  kind   plugin
  dist/hello-1.0.0.tar.gz
  sha256 4070399c89c8…
  size   11287
  index  dist/index.json
```

### Exit codes

| Code | Name | When |
| --- | --- | --- |
| `0` | success | `list`, `verify`, `search`, `install`, `remove` and `rollback` all completed. `verify` on an empty root exits `0`: nothing installed is nothing wrong. |
| `1` | failure | The work failed and the tool refused to go on: `verify` found a recorded file whose digest changed, `remove` refused to delete such a file, `install`'s download did not match the index digest, a bundle declares a `kind` this build does not know or lacks its marker file, `rollback` has no snapshot or found an edited current install or snapshot, or the named bundle is not installed. |
| `2` | usage error | Unknown command; a command that needs an index run without `--index` (there is no default index — one this tool invented would be an index nobody published); a bad flag. |

### Platform-specific bundles

A bundle may declare `os` and `arch` together. Both absent means a
platform-independent source bundle (one tarball installs everywhere its runtime
exists); both present means a native build for exactly that pair. The accepted
spellings are the release pipeline's — `windows`/`linux`/`darwin` and
`amd64`/`arm64` — and half-declared (only one of the two) is refused. The
uniqueness key is name + version + os + arch, so several platform builds of one
version can be listed.

`search` prints a `platform` column (`any platform` for a source bundle) and, on
stderr, how many hits have no build for the host. `install` resolves to the
host's platform: a version published only for other platforms is refused with
the platforms that *are* published named, not as "no such version". When a source
bundle and a native build both fit the host, install refuses rather than guessing.

### Installed bundles are discovered by kind

`install` unpacks into `<root>/bundles/<name>/`, and the kind recorded in the
index decides which loader discovers it once installed:

- `plugin` (or an entry with no `kind`): `h-agent plugin` reads that directory
  as a second root (§7). So an installed plugin bundle is immediately visible
  to `h-agent plugin list` and loadable by name.
- `skill`: `Config::skill_roots()` appends `<dataDir>/market/bundles` after the
  configured roots, but only once that directory exists. Installed skills are
  therefore visible to the `skill` tool and to the skill roster without a copy
  or link step. The skill scanner passes over sibling bundles that carry
  `plugin.json` or `WORKBENCH.md` instead of `SKILL.md` silently, rather than
  reporting them as skipped skills.
- `workbench`: the workbench loader overlays `<dataDir>/market/bundles` (when
  that directory exists) on top of the configured roots, so an installed
  workbench is offered without a copy or link step.

`remove` deletes only the files the install record lists, and refuses if any
was edited.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | The command did what it says. An empty search result is `0`. |
| `1` | A digest mismatch, a truncated/oversized body, no build for this platform, an ambiguous resolution, an edited file blocking remove, a failed download, an unknown bundle `kind` or one without its marker file, or a `pack` whose source is missing/empty/unreadable, holds none of the marker files, or does not match `--kind`. |
| `2` | Usage error: unknown command or flag, a missing name, `search`/`install` without `--index`, `pack` without a directory, an unknown `--kind`, `--os` without `--arch` (or vice versa), an os/arch outside the accepted sets, or `--os`/`--arch` on a skill or workbench bundle. |

## 8. `h-agent skill <command>`

The roster the scanner already reads, made visible. `h_agent_skill::scan` is the
source of truth for the `skill` tool, so this command runs the same scan and
prints what it found: a `SKILL.md` with broken frontmatter is named on stderr
instead of vanishing, and every listed skill carries the root it came from.

### Usage

```text
usage: h-agent skill <command> [flags]

commands:
  list                 every skill the scanner accepted, with the root it came from
  show <name>          print one skill's path and body

flags:
  --json               machine-readable output
  --data-dir <dir>     data directory (default: the agent home's configured dataDir)
  --root <dir>         skill root; may be repeated (default: the configured skill
                       roots, then <dataDir>/skills)
  -h, --help           this message
```

`--root` is used verbatim and may be repeated; without it the roots are the
non-empty `skills.roots` of the config file (`crates/config/src/lib.rs`), and
failing that `<dataDir>/skills`. Roots are scanned in that order, and the scanner
resolves a duplicate name in favour of the first one.

### Roots and emptiness

An absent root is an empty roster, and it is **success**: `list` exits `0` and
prints `no skills under <root>`. The directory is never created, because a
listing that mkdir'd would turn a typo into a permanent home for future
confusion. A root warning — `<root>: root does not exist (yet); skipped` — goes
to stderr in that case.

The one case that looks like success and is not: files were there and none
parsed. Then `list` still prints `no skills under <root>`, still names every
skipped entry on stderr, and exits `1` with
`h-agent skill: nothing parsed; <n> entries were skipped (see above)` — the model
was offered nothing while the operator believes otherwise. A roster where at
least one skill parsed exits `0`; the skipped siblings are diagnostics.

### stdout / stderr

stdout carries the listing or the one skill. The text listing is a table:

```text
skill                    description                                                      root
office                   Write DOCX/XLSX and title-and-bullet PPTX with the native… D:/app/skills
```

The description is flattened to one line and cut at 64 characters with `…`, so a
long description cannot push the root off the line; `--json` carries the whole
string. `show` prints `skill: <name>`, `path:  <path>`, a blank line, then the
body verbatim.

stderr carries the scanner's own diagnostics — skipped entries and warnings —
verbatim, each prefixed with `h-agent skill: ` and nothing else, because those
strings are the only record of *why* a skill is missing. They are not
paraphrased. With `--json` the same strings also appear in the payload, under
`skipped` and `warnings`.

`show <name>` refuses to read a body it cannot: a `SKILL.md` that stopped parsing
is an exit `1` with the scanner's message, never a partial body.

### JSON output (--json)

`skill list --json` is one object:

| Member | Type | Presence | Meaning |
| --- | --- | --- | --- |
| `roots` | array of string | always | The roots scanned, in order, with forward slashes. |
| `skills` | array of object | always | The accepted roster, sorted by name then path. |
| `skills[].name` | string | always | Frontmatter `name`, or the directory name. |
| `skills[].description` | string | always | Frontmatter `description`, untruncated. |
| `skills[].root` | string | always | The root this skill came from. |
| `skills[].dir` | string | always | The skill directory. |
| `skills[].path` | string | always | The `SKILL.md` path. |
| `skills[].files` | array of string | always | The other files in the skill directory. |
| `skipped` | array of string | always | Directories or files the scanner refused, with its reason. |
| `warnings` | array of string | always | Non-fatal notes, including an absent root. |

`skill show --json` is one object: the same six skill members plus `body`, the
file's text after the frontmatter.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | The listing or the skill was printed. An absent root is `0`. |
| `1` | No skill is named `<name>` (the known names are listed); an empty roster whose only entries were skipped; a body that could not be read. |
| `2` | Usage error: unknown command or flag, or `show` without a name. |

### Example

```text
$ h-agent skill list
skill                    description                                                      root
office                   Write DOCX/XLSX and title-and-bullet PPTX with the native… D:/agent-target/skill-evidence/populated-home/skills
h-agent skill: D:/agent-target/skill-evidence/populated-home/skills/broken: frontmatter is not closed by a second --- line

$ h-agent skill show nope
h-agent skill: no skill named "nope"; known: office
$ echo $?
1
```

## 9. `h-agent subagent <command>`

```text
usage: h-agent subagent <command> [flags]
```

`h-agent subagent` has eight commands. `list` reads the **direct children** a
session started, from the `subagent/catalog` events on that session's log
(events-v1 §4.0.5) — the durable identity a later turn would use to name the
same child again. `tree` walks the same rows recursively below one root, one
level per node, and reports a child whose log is missing, unreadable, or written
by an unknown descriptor version as a diagnostic row instead of dropping it.
`resolve` turns a lead-relative name path into the session id it points at.
`timing` projects a child's closed-turn time from its own log. `prompt` appends a
turn to a `continuable` child. `interrupt` asks a *running* child to stop from a
different process. `providers` lists the named out-of-process backends from
config and says whether each program can be found. `worker` is the other end of
the process backend: it reads one request line on stdin and writes one response
line on stdout, running that child in *this* process.
`list`, `tree`, `resolve` and `timing` never start anything; `prompt` resumes only
a child that already exists; `start` creates one child whose catalog row the
caller already wrote; `interrupt` checks who is asking and then writes a
marker file that a `Runner` running that child honours; `worker` is normally
spawned by the harness, not typed by a person.

### `h-agent subagent list --session <id> [--json] [--data-dir <dir>]`

`--session <id>` is required: a child belongs to one parent log, and listing
"all children anywhere" is a different (and unscoped) question. The log is
`<dataDir>/sessions/<id>.jsonl`.

Text output is a table with one row per child:

```text
name	child	session	mode	label
agent-1	20261120-143012-ab12cd34	—	one-shot	—
```

The columns are `name` (durable sibling name), `child` (child session id, and the
`session` cell repeats it for a `continuable` child), `mode` (`one-shot` or
`continuable`), and `label`.

`--json` prints a JSON array of catalog payloads, each `{version, childId, mode,
label?, name?}` — the row shape from events-v1 §4.0.5.

### `h-agent subagent prompt <child> --text <prompt> [--model <name>] [--receipt] [--tools <spec>] [--workspace <dir>] [--data-dir <dir>]`

Appends one turn to a **continuable** child and prints its answer. This is the
same cold resume the `subagent` tool's `resume` argument performs (a child is
driven entirely by its durable log, so a different process can continue it). A
`one-shot` child, a child that already wrote `session/end`, or an id that is not
a child id all fail before a single event is written. `--text` is required.

`--receipt` puts a handoff receipt schema on the turn: the child must call
`structured_output` with `answer` (the conclusion) and may add `evidence`
(`{file,line,note}`), `tried`, `open`, `next`. Once it submits, every other tool
fails closed, so a turn can only produce one receipt. Each resumed turn is asked
again, so a `continuable` child can submit several and the later one wins;
`GET /api/sessions/{id}/subagents` reports the last.

The receipt schema is part of the child, not just the turn: `start` or `prompt`
with `--receipt` records it on the child descriptor as `resultSchema`, so a
later turn still advertises `structured_output` and still owes a receipt even
when that invocation omits `--receipt` (the `subagent` tool's `receipt:true` is
recorded the same way and `resume` cannot change it). A turn that never submits
has no `structured` value of its own — the previous turn's receipt is never
reported as this turn's answer, and the `subagent` tool reports the absence as
`bad_output`.

`--tools` picks the builtin tools the child may call. Omitted or `read-only`
gives the read-only set (`fs_read`, `fs_glob`, `fs_grep`, `repo_map`,
`read_pdf`, `read_image`, `office_read`, `data_inspect`, `data_query`): it can look at the workspace and
cite real files, and cannot write or execute; `none` gives no tools; a
comma-separated list of builtin names (e.g. `fs_read,fs_write`) widens it
explicitly, and a name this process cannot build is a usage error (exit 2).
`--workspace <dir>` is the directory the child works in (default: the current
directory); on `prompt` the workspace recorded in the child's own log wins and
this flag is only the fallback. On resume the surface is narrowed by the
`toolFilter` recorded on the child's descriptor: a child created with write
tools still gets them, one created without them stays read-only.

### `h-agent subagent start --session <id> --child <id> --text <prompt> [--name <agent-N>] [--mode <mode>] [--receipt] [--tools <spec>] [--brief <json>] [--workspace <dir>] [--data-dir <dir>]`

Creates one child for a catalog row the caller already recorded — this is the
process the browser's "new subagent" button starts, so it never writes the
parent log. `--mode` is `one-shot` (default) or `continuable`; an unknown value
is a usage error. The mode decides whether the child can be continued: a
`continuable` child leaves its log open at `turn/end`, so `subagent prompt` can
append another turn after an interruption, a crash or a spent token budget,
while a `one-shot` child writes `session/end` and is finished. `--receipt` means
what it means on `prompt`, for this first turn. The child runs with the builtin
tool set `--tools` picks (read-only by default, same as `prompt`) inside
`--workspace`; `--receipt` additionally registers `structured_output` as its
terminal tool. Read-only means it can list, read and cite real files but cannot
write or execute unless the caller names those tools; it never gets the nested
delegation tool. `--brief <json>` attaches a handoff sheet to the first prompt
(the same shape as the `subagent` tool's `brief`: `goal`/`context`/`files`/
`constraints`/`avoid`/`done`; unknown keys are a usage error), rendered under
`--text` so the child knows what the parent already found, the constraints and
what done looks like. Invalid JSON or a bad field is refused with exit code 2
before any model is built.

### `h-agent subagent tree <root> [--json] [--data-dir <dir>]`

Walks every descendant below `<root>` in pre-order, one indented line per node,
each carrying the child's durable name, session id and mode. A root that is not a
session log is a **failure** (`no such session log`), not an empty tree — the same
distinction `list` makes.

A child that cannot be described is kept as a row with a diagnostic rather than
omitted, because a missing subtree is the symptom you are looking for:

```text
  agent-1  one-shot  20261120-143012-ab12cd34
  agent-2  continuable  20261120-143140-77fe01aa  [unavailable: …\sessions\77fe01aa.jsonl: no session log for this child]
  agent-3  one-shot  20261120-143200-0badf00d  [corrupt: line 2: invalid JSON: expected ident at line 1 column 2]
```

Each line is two spaces per level, then the durable name, the mode, and the child
session id. A root with no children prints `no subagents in this session`.

The three diagnostics are `corrupt` (a torn or unparsable line), `unsupported`
(the log's descriptor names a version this build does not know), and
`unavailable` (the catalog row exists but the child's log does not).

`--json` prints the same tree as nested objects, each row being the catalog
payload plus `path`, `depth`, `children`, and an optional `diagnostic` of
`{kind, detail}`.

### `h-agent subagent resolve <root> <name> [--json] [--data-dir <dir>]`

Resolves a lead-relative name path (for example `agent-1/agent-2`, optionally
prefixed with `lead/`) to the session id it names, printing the id alone. The
lookup walks the catalog rows of each session on the path, so it works without
loading any child. An unknown segment fails with the name that could not be
resolved.

### `h-agent subagent timing <child> [--json] [--data-dir <dir>]`

Projects one child's timing from its own log: `settledMs` (the sum of closed
`turn/end - turn/start` spans), `active` (a turn is open right now, always false
after `session/end`), `lastTurnCompleted`, and `turns`.

```text
20261120-143012-ab12cd34 idle, 2 turn(s), settled 4210 ms, last closed at 1763643012000
```

`h-agent subagent timing --session <parent>` prints one line per child of that
parent instead. Nothing here writes: the projection is derived from rows the loop
already appended.

### `h-agent subagent interrupt <child> [--as <id|user>] [--data-dir <dir>]`

Asks a **running** child to stop. `Runner::interrupt` cancels a child running in
the same process by tripping its cancel token; a `h-agent subagent interrupt`
invocation is a different process and cannot see that token, so it drops a marker
file at `<dataDir>/sessions/<child>.cancel` instead. A `Runner` that is running
that child polls for the marker and trips its own token — the same path the
in-process interrupt takes — then removes the marker, so it cannot cancel a later
run of the same child. The command prints the marker path and exits 0. It cannot
reach a child running in a `worker` process (that process is short-lived); it is
for a long-lived local `Runner`, such as the one a `h-agent chat` turn drives.

`--as` names who is asking. The default is `user` — a person typing this command
is the operator, who may stop anything. `--as <session-id>` asks as that session,
and is then subject to the tree rules: a session may not interrupt itself, a
session may not interrupt an ancestor, and a session may not interrupt a child in
another tree. Every refusal names both sides. A caller whose own chain cannot be
read is refused rather than trusted. The check runs **before** the marker is
written, so a denied request leaves no transport behind.

### `h-agent subagent providers`

Lists `subagent.providers` from `config.json` — the named backends a child can be
sent to — plus which one `subagent.backend` selects by default, and whether each
`program` resolves on `PATH`. The last column is the point: a program that is not
installed looks exactly like one that is until the first delegation fails.

```text
name	program	found	default
sandboxed	agent	yes	yes
default backend: sandboxed
```

With no providers configured it prints one line saying every child runs in this
process and exits 0: an empty list is a configuration, not an error. Nothing is
started, so the command is safe to run at any time.

### `h-agent subagent worker`

The worker half of the process backend. It reads one JSON request line on stdin:

```text
{"v":1,"op":"run","prompt":"…","system":"…","model":"…","workspace":"…","schema":{…},"mode":"one-shot","childId":"…","dataDir":"…","parent":"…","label":"…"}
```

and writes exactly one JSON response line on stdout:

```text
{"v":1,"ok":true,"sessionId":"…","text":"…","structured":{…},"turns":2,"steps":3}
```

or, on failure, `{"v":1,"ok":false,"error":"…","code":"…"}`. A protocol version
this build does not speak is refused, never coerced. The worker always writes a
response line — a failure is a `ok:false` line, not a bare exit — so a caller
never mistakes a crash for a hung child. `childId`, `dataDir`, `parent` and
`label` are optional fields from protocol v1; when `childId` is present a `run`
uses exactly that id and echoes it in `sessionId`, and `dataDir` points the child
log and interrupt marker at the parent's data directory. The worker honours the
requested `mode`: a `continuable` child stays open in its durable log after this
worker exits, and a later worker process can resume it.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | The listing or the child's answer was printed (worker: a response line was written). |
| `1` | `--session` points at no session log, the log could not be read, the child could not be resumed, or no provider could be built. |
| `2` | Usage error: unknown command or flag, `list` without `--session`, `prompt` without a child id or `--text`, `interrupt` without a child id, or a malformed worker request. |

### Example

```text
$ h-agent subagent list --session 20261120-142900-9f3c1a2b
name     child                       session   mode       label
agent-1  20261120-143012-ab12cd34    —         one-shot   —
$ h-agent subagent list --session nope
h-agent subagent: no such session log: …\sessions\nope.jsonl
$ echo $?
1
```


## 10. `h-agent self <command>`

`h-agent self repair` turns one evaluation-failure brief into an isolated proposal.
It exists because `h-agent eval --brief` writes down what failed but deliberately
does not edit the checkout: the repair is a separate step with its own worktree,
gate, and opt-in merge. Every `self` command resolves the primary worktree root
through `git --git-common-dir`, so running one from a linked repair worktree
still reads, tags, and applies against the main checkout; a generation tag cannot
be stranded on a side branch.

### Usage

```text
h-agent self repair <brief-dir> [--model <id>] [--task <id>]
                   [--verify <command> | --no-verify]
                   [--apply] [--dry-run] [--json]

h-agent self cycle --task <id> [--model <id>] [--rounds <n>]
                   [--verify <command> | --no-verify]
                   [--apply] [--out <dir>] [--dry-run] [--json]

h-agent self evolve [--baseline <file>] [--model <id>] [--rounds <n>]
                   [--verify <command> | --no-verify]
                   [--apply] [--restore] [--no-tag] [--out <dir>]
                   [--ledger <file> | --no-ledger] [--dry-run] [--json]

h-agent self grow --from <card> [--card <file>] [--model <id>]
                [--verify <command> | --no-verify]
                [--apply] [--no-tag] [--out <dir>]
                [--ledger <file> | --no-ledger] [--dry-run] [--json]

h-agent self skill --from <card> --name <slug> [--model <id>]
                  [--smoke-card <card>] [--verify <command> | --no-verify]
                  [--apply] [--no-tag] [--out <dir>]
                  [--ledger <file> | --no-ledger] [--dry-run] [--json]

h-agent self history [--ledger <file>] [--all] [--json]

h-agent self review [--from <ref>] [--to <ref>] [--ledger <file>] [--lang <zh|en>]
                   [--fail-on-worse] [--json]

h-agent self habit [--sessions <dir>] [--days <n>] [--limit <n>]
                  [--out <dir>] [--brief] [--friction <id>] [--ruler <n>]
                  [--exclude-self] [--exclude-session <id>] [--json]

h-agent self habit --evolve [--sessions <dir>] [--days <n>] [--limit <n>]
                  [--out <dir>] [--friction <id>]
                  [--model <id>] [--verify <command> | --no-verify]
                  [--apply] [--recheck] [--ledger <file> | --no-ledger]
                  [--no-tag] [--dry-run] [--json]

h-agent self --help
h-agent self repair --help
h-agent self cycle --help
h-agent self evolve --help
h-agent self grow --help
h-agent self skill --help
h-agent self history --help
h-agent self review --help
h-agent self habit --help
```

`<brief-dir>` is either one Markdown brief or a directory. A directory is read
as `index.md` plus every other `.md` file in name order, so the task pages follow
the index. The whole brief is capped at 24,000 characters. A path that does not
exist, a directory with no Markdown, or a brief over the cap is refused before
the repository is touched.

### What it does

1. Reads the brief, finds the repository with `git rev-parse --show-toplevel`,
   and refuses to start unless every **tracked** file is clean. Untracked files
   are ignored because a brief written under the checkout is commonly untracked.
2. Records `HEAD` as the base and creates a temporary git worktree at
   `<temp>/agent-repair/<run-id>/worktree`, on branch
   `agent-repair-<run-id>`. The current checkout is never the place the model
   edits. The worktree's local git exclude also hides `.h-agent/` and `target/`,
   so checkpoint or build data written by the agent's tools cannot appear in
   `git status`, the patch, or an `--apply` commit.
3. Runs one repair turn there by spawning this same executable:
   `h-agent chat --json --sandbox workspace-write --approve never --session
   s_self_<run-id>`. The prompt is written to stdin, which avoids the Windows
   command-line length limit. The prompt treats the brief as **data**, not
   instructions: it must not edit expected values, task cards, contracts, or the
   main checkout, must not commit, merge, or push, and must stop rather than
   invent a change when no honest fix exists.
4. Inspects `git status --porcelain` and `HEAD` in the worktree. If nothing
   changed, the run is not a success; a clean no-op is reported as such.
5. Writes the untracked-and-tracked diff from the base to
   `<run-root>/repair.patch`, with the porcelain status appended as a comment.
6. Runs the verification command in the worktree (default `check.ps1` on
   Windows, `make check` elsewhere), writes
   the combined output to `<run-root>/verify.log`, and keeps the tail in the
   report. On Windows, a `.ps1` command with no spaces runs through `powershell
   -File`; everything else runs through `powershell -Command`.
7. If `--task <id>` was given, or exactly one card can be inferred from the
   brief's `[G6 attempt 1]` links, reruns that card in the worktree with
   `cargo run --target-dir <run-root>/eval-target -q -p h-agent-cli -- eval
   --general --live --task <id> --model <id> --keep`. The separate target
   directory keeps the retest from replacing the running `h-agent` executable on
   Windows; it also builds the worktree source instead of running the stale
   binary from the main checkout. Ambiguous briefs with two different card ids
   infer no task. A worktree without `crates/cli/Cargo.toml` skips the card
   retest with a reason instead of failing the repair: the retest is H-Agent's
   eval, not a generic test runner.
8. Reports `ok` only when the repair turn exited 0, the worktree changed, and
   every check that actually ran passed. A skipped check is `SKIP`, never `OK`.

The worktree is always kept, whether the run passed or failed, so a human can
inspect `repair.patch`, `verify.log`, and `eval.log`. `--apply` is a second
decision: it re-checks that the main checkout is clean, commits any remaining
worktree changes, and `git merge --ff-only`s the repair branch. The worktree and
branch are still left behind after a successful merge; removing them is a
separate cleanup.

### Flags

| Flag | Meaning |
| --- | --- |
| `--model <id>` | Model for the repair turn and the card retest. An empty value falls back to `config.json`. |
| `--task <id>` | Card to rerun after the gate. Without it, the command infers one card from the brief, or skips the retest. |
| `--verify <command>` | Verification command in the worktree. Default `check.ps1` on Windows, `make check` elsewhere. |
| `--no-verify` | Do not run a verification command. Cannot be combined with `--verify`. |
| `--apply` | After every requested check passes, fast-forward the repair branch into the main checkout. |
| `--dry-run` | Validate the brief, repository, and cleanliness; print the plan. Creates no worktree and calls no model. |
| `--json` | Print one `RepairReport` object instead of the human report. |

`--no-verify` does not make a repair verified, and `--apply` does not accept a
repair where no check ran at all: it fails closed and says so. The report still
shows `verify: SKIP` rather than claiming a pass. Use `--no-verify` only when
the change will be reviewed by other means; it cannot be the last word before a
merge.

### stdout / stderr

The human report goes to stdout:

```text
self repair: ok
  brief:    …\brief-2026-12-05
  task:     G6
  worktree: …\agent-repair\…\worktree
  branch:   agent-repair-…
  session:  s_self_…
  agent:    exit=0 reason=completed steps=6
  change:
    Change: warn before the context window fills.
    Files: crates/agent/src/loop/budget.rs
    Architecture: none
    Test: context_warning
    Unverified: live-session pressure
  summary:  …\summary.md
  changed:  yes (+12 -3 in 2 files)
  verify:   PASS check.ps1 (exit 0)
  eval:     PASS G6 (exit 0)
  applied:  no
```

A failure still prints the whole report and adds the failing check's tail. The
worktree path is always printed so the run can be resumed by hand. Argument
errors print usage to stderr and exit 2.

### JSON output (`--json`)

One object:

```json
{
  "ok": true,
  "dryRun": false,
  "brief": "…",
  "task": "G6",
  "model": "auto/hy4flash-free",
  "repo": "…",
  "worktree": "…",
  "branch": "agent-repair-…",
  "base": "…",
  "session": "s_self_…",
  "agentExit": 0,
  "agentReason": "completed",
  "steps": 6,
  "agentSummary": "Change: warn before the context window fills.\nFiles: crates/agent/src/loop/budget.rs\nArchitecture: none\n…",
  "changed": true,
  "diffstat": " src/lib.rs | 12 ++++++------\n 1 file changed, 6 insertions(+), 6 deletions(-)",
  "patch": "…\\repair.patch",
  "verify": {"command":"check.ps1","ran":true,"passed":true,"exitCode":0,"tail":"…","log":"…\\verify.log"},
  "eval": {"command":"cargo run …","ran":true,"passed":true,"exitCode":0,"tail":"…","log":"…\\eval.log"},
  "applied": false
}
```

A skipped check has `"ran": false` and a reason in `tail`. `patch` is absent
when nothing changed.

The repair turn's own final report is kept as `agentSummary` and written to
`summary.md` beside `repair.patch`. The prompt requires five headings —
`Change`, `Files`, `Architecture`, `Test`, `Unverified` — so a generation that
moves a module boundary, interface, data flow, storage format, or execution
model must say so explicitly instead of leaving only `evolved` and a diffstat.

### `h-agent self cycle`

`h-agent self cycle --task <id>` is the orchestration half of the loop: run one
live card, turn a failure into a brief, call `self repair`, and optionally
repeat after a verified repair is merged. It never repairs without a brief and
never invents a second failure when the first round already passed.

The command runs the card from the checkout's source, not from a stale binary:

```text
cargo run --target-dir <out>\eval-target -q -p h-agent-cli -- eval --general --live --task <id> --brief <out>\round-NN --keep --json
```

Outside a H-Agent checkout it falls back to this executable with the same `eval`
arguments. The separate target directory keeps the eval from replacing the
running `h-agent` executable on Windows and is reused across rounds.

An `eval` exit of 0 ends the cycle as `passed`; no repair turn is started. A
non-zero exit must leave an `index.md` somewhere under the round directory (normally a
timestamped run subdirectory). The newest such directory is handed to
`self repair` with `--task <id> --json`, plus `--verify`/`--no-verify` and
`--apply` when requested. A repair that succeeded without `--apply` ends as
`proposal`: the verified patch is left in its worktree and the command exits 0.
With `--apply`, the next round reruns the card from the merged checkout; rounds
stop at the first pass or at `--rounds` (1–5).

Every round writes `eval.json`, `eval.log`, and the generated brief under
`<out>\round-NN`. Repair worktrees are kept for inspection. An eval failure
without a brief, a repair failure, or an unreadable report ends the cycle with
exit 1; the last round's log is the evidence.

```json
{
  "ok": true,
  "dryRun": false,
  "task": "G6",
  "model": "auto/hy4flash-free",
  "maxRounds": 1,
  "result": "proposal",
  "applied": false,
  "runRoot": "…\\agent-cycle\\…",
  "rounds": [
    {
      "round": 1,
      "evalExit": 1,
      "evalPassed": false,
      "brief": "…\\round-01\\2026-12-05T04-20-00Z-1234-000",
      "evalLog": "…\\round-01\\eval.log",
      "repairExit": 0,
      "repair": {"ok": true, "applied": false}
    }
  ]
}
```

The full repair object is embedded under `rounds[].repair`, so a cycle report
contains the same patch, verify, and eval evidence as the standalone command.
That object carries `agentSummary`; the human report prints it as `change:`
under the round, so a generation that alters architecture says so in the same
output that says `evolved`.

### `h-agent self evolve`

`h-agent self evolve` is the full-set version of the loop. It runs every
general-live card against a baseline, takes the first failed card from the JSON
report, calls `self repair` for that card, and then reruns **all** the cards in
the repair worktree. A repair is not merged just because its own card passed;
the whole set and the baseline gate must pass.

`--baseline` is optional. Without it the per-repository path
`<data-dir>/evolve/baselines/<repo>-<hash8>.json` is used. If that file does not
exist, one full live run is recorded there first; a run that did not pass is
never accepted as a baseline, so the result is `baseline-failed` instead. The
report sets `baselineRecorded` and keeps the recording run's log in
`baselineLog`.

```text
cargo run --target-dir <target> -q -p h-agent-cli -- eval --general --live --baseline <file> --gate --history <out>\round-NN\history --brief <out>\round-NN --keep --json
```

The initial run must leave `eval.json`; the first failed `tasks[].id` is the
card handed to repair. A missing baseline, a gate failure with no failed card,
or a missing brief is `eval-failed`; nothing is edited. The post-repair run is
run from the worktree, not the main checkout, and must have the same total card
count with a strictly larger `passed` count. `not-stronger` and `regressed`
both leave the worktree unmerged.

Without `--apply`, the verified repair ends as `proposal`; with `--apply`, it
is fast-forwarded only after the post-repair run is green. `--rounds` repeats
from the merged checkout, stopping at the first pass or at the limit (1–5).
The nested `post` directory holds the full-set evidence; each eval also writes
a history JSON under its own `history/` directory.

Every run appends one JSON line to `<data-dir>/evolve/ledger.jsonl` unless
`--no-ledger` is given; `--ledger` selects another file. Entries are keyed by
repository path, baseline path, model, and card total. Only an `applied` entry
raises the bar: the next run in the same repo may not start below that score,
and its post-repair score must be strictly higher, so a proposal from an earlier
run never counts as a merged improvement. `ledger-regressed` means the current
checkout is already below the best merged score; `ledger-failed` means the run
finished but its entry could not be appended. A corrupt ledger is refused before
any model call rather than skipped.

`--restore` is the controlled exception for a checkout that is below the best
merged score: repair may run, but the post-repair score must reach the best
score **and** stay strictly above the pre score. If it lands exactly on the
best score the result is `restored`; above it, `evolved`. When the checkout is
already at the best score, `--restore` does not relax the strict-increase rule.

A successful `--apply` creates a lightweight local tag `evolve/gen-NNNN`
(counting applied generations for this repository in the ledger) unless
`--no-tag` is given. The tag lets `git diff evolve/gen-0001..evolve/gen-0002`
show exactly what one generation changed; `generation` and `tag` are also in
the report and ledger entry. A tag failure after a successful merge is
`tag-failed`, with exit 1, so it cannot be mistaken for a clean generation.

`h-agent self history` reads the same ledger for the current repository (or the
whole file with `--all`) and prints one row per run: time, result, pre → post
score, generation, tag, and whether it was applied. `--json` prints an object
with `repo`, `ledger`, and the selected `entries` for tooling.

### `h-agent self review`

`self review` is the read-only audit between two generations. With no refs it
compares the two newest `evolve/gen-NNNN` tags that are ancestors of `HEAD`, so
a tag left on a side repair branch is never mistaken for a mainline generation.
`--from` alone compares that ref to `HEAD`; `--to` alone uses the tag before it
when `--to` is itself a tag, otherwise the newest generation tag that is actually
an ancestor of the target. The pair must be ancestral: `--from` has to be in
`--to`'s history, so a reversed or unrelated pair is an error instead of a
misleading diff.

It runs `git log` and `git diff --numstat`, then reports commits, files, line
counts, and categories (`code`, `tests`, `docs`, `web`, `skills`, `other`). Each
side is joined to its ledger entry by tag or commit, and `summary.md` under that
run root is read when present. A generation recorded before summaries existed
says so; the review does not invent one.

A recorded score is not proof of improvement. The review compares the metric in
its real direction: habit friction counts are lower-is-better, eval pass counts
are higher-is-better, so `H3=14 -> H3=15` is `worse`, not "evolved". `--json`
returns the same data with `commits`, `stat`, `files`, `categories`, and
`generations`, plus `ok`, `worse`, and `failOnWorse`. A missing or corrupt ledger
is a warning next to the diff, not a reason to hide the diff. The command never
checks out, gates, merges, or tags.

`--fail-on-worse` is opt-in: the report is still printed, but any `worse` side
makes the exit code 1. Without the flag the audit remains informational and
exits 0. When the gate is active, the human report says `门禁: 失败` or
`gate: failed`; a clean pair says it passed.

Human output defaults to Chinese. `H_AGENT_LANG` overrides the default, and
`--lang <zh|en>` selects it for one run; `--help` follows the same choice. The
JSON keys stay English so tooling does not depend on the display language.

### `h-agent self habit`

`habit` reads the logs the agent actually wrote, not a benchmark set. It counts
tool calls, infrastructure errors, validation outcomes (`verify_failed`,
`browser_check_failed`), policy refusals (`no_approver`, `denied`,
`outside_workspace`), long turns, compaction, approvals, and identical calls
that failed inside one turn. It then writes a ranked `H1`…`H5` friction list and
one feature brief for the owner.

- Defaults: `<data-dir>/sessions`, the last 14 days, at most 200 session files.
  `--days` filters by session-file modification time; `--days 0` reads every
  session; `--limit` must be at least 1.
- `--brief` additionally writes `brief.md`, which can be handed to
  `h-agent self repair` as an implementation brief. `--friction H1`…`H5` selects
  which friction the brief describes; without it the first one is used. The
  flag requires `--brief`, because it selects the brief rather than the report.
- `--exclude-self` drops every `s_self_*` repair session from the whole report.
  `--exclude-session <id>` drops one session by file stem and is repeatable. The
  report says how many sessions were excluded; an exclusion is counted, not
  silently dropped.
- `--ruler <n>` replays one frozen ruler. The current ruler is 2; `--ruler 1`
  replays the old rule that counted every long turn, including `s_self_*`. This
  exists to compare both rulers on the same logs, not to rewrite an old score.
  The frozen corpus in `tests/ruler/` pins the output of each version: changing
  a rule without adding a version fails the test.
- The ruler is versioned (`metricVersion: 2`). H1 counts long turns in user
  sessions only; a `s_self_*` repair turn is not user friction and cannot raise
  the H1 it is trying to lower. Other frictions still see repair sessions unless
  `--exclude-self` is passed.
- Output goes to `<data-dir>/habit/habit-<run-id>/` unless `--out` names another
  root. `report.md` is the human view; `report.json` is the tool view.
- A malformed line is counted, not trusted. An event whose `v` is not 1 is a
  skipped version. The report prints both counts.
- No readable session file is exit 1, not an empty success. Bad flags are exit 2.
- The command never invents a feature when no friction crosses the threshold;
  an empty friction list is a valid result.

### `h-agent self habit --evolve`

`habit --evolve` closes the loop between the review and the repair engine. It
runs `habit --brief --json`, selects the first friction (or `--friction <id>`),
and calls `self repair <brief-dir> --from-habit`. The repair prompt asks for the
proposed feature plus a focused test; it is not an evaluation-card repair, so
`repair` does not infer a card id from the brief. The worktree and repository
gate are unchanged: a repair is a proposal unless `--apply` is passed, and
`--apply` is refused with `--no-verify`. With `--apply --recheck`, the recheck
runs before any merge. Only a `better` or `flat` count is merged. A `worse` or
unreadable count is `rejected`: nothing is merged, no generation tag is created,
the worktree is kept for inspection, and the ledger entry has `applied: false`.

`preScore` is the raw friction count (`H1=<user long turns>`, `H3=<denials>`,
and so on), not a score. With `--apply`, the command creates the next
`evolve/gen-NNNN` tag (unless `--no-tag`) and appends one ledger entry whose
`baseline` is `habit/v2:<id>` and whose `friction` is the id; that keeps these
entries out of the eval-score comparison. `--recheck` runs the same habit window
before the merge and records the same friction's count as `postScore`; without
it the entry says `not-rechecked`. The recheck also excludes the repair session
it just ran by name, so that session cannot raise its own postScore. A recheck
over the same historical logs is expected to report the same count, so equality
is not evidence of growth; it is only a measurement. H1 already ignores
`s_self_*` turns; other frictions still see older repair sessions unless
`--exclude-self` is passed to the underlying habit review. A change to what the
ruler counts must bump `metricVersion`; never compare a v1 count and a v2 count
as if they were the same measurement.

Result values are stable: `dry-run`, `no-friction`, `proposal`, `repair-failed`,
`apply-failed`, `apply-pending`, `tag-failed`, `ledger-failed`, `evolved`,
`evolved-flat`, `applied-unverified`, `rejected`, and `recheck-unknown`. A
`better` count is `evolved`; an equal count is `evolved-flat` and is not evidence
of improvement; an applied run without `--recheck` is `applied-unverified`.
Exit is 0 for a dry run, an honest empty review, a proposal, or a verified
merge; 1 for a failed repair, a rejected generation, or a bookkeeping step; 2
for bad flags.

### `h-agent self grow`

`grow` adds a new card instead of repairing an existing one. It authors a harder
variant of `--from <card>` in an isolated worktree, proves the variant fails on
the current checkout, then hands that failure to `self repair`. The old cards
must still pass before and after the repair; only a full `old + new` green set
is merged. A card that already passes is reported as `already-capable` and is
not merged, so "the model wrote a card" never counts as growth by itself.

The authoring turn may only add one card file under `tests/golden/general/`.
The run checks the JSON id, the offline fixture, the live failure, the
`old_total/(old_total+1)` pre score with the new card as the first failure, the
repair result, and the final `(old_total+1)/(old_total+1)` post score. The
result values are stable: `already-capable`, `pre-regressed`, `repair-failed`,
`regressed`, `apply-failed`, `tag-failed`, `grown`, and `proposal`.

`--card <file>` replays a caller-supplied JSON card instead of asking the model
to author one. The file must parse as exactly one general card; a malformed card
is `invalid-card` before any model call. The command copies it to
`tests/golden/general/<id lowercase>-harder.json`, proves it fails on the current
checkout, then runs the same repair, full-set, tag, and ledger gates. `--from`
is still required as the nominal provenance for the report; the replay card is
the one that must go from failing to passing. Replay does not relax any gate:
if the new card already passes, the result is still `already-capable`.

### `h-agent self skill`

`skill` codifies a proven card into a reusable `SKILL.md`. The authoring turn
may only write `skills/<name>/SKILL.md`, which must have `name` and
`description` frontmatter plus `## When to use`, `## Procedure`,
`## Verification`, and `## Pitfalls`. The command installs the directory into a
temporary root with `h-agent skill install --force`, runs the repository gate,
and optionally reruns `--smoke-card` under a temporary `H_AGENT_HOME` whose
`skills.roots` points at the new skill. `--apply` commits the skill, creates
the next `evolve/gen-NNNN` tag, and appends a `baseline="skill"` ledger entry
with result `codified`. A failed install, gate, or smoke run is not merged.

```text
$ h-agent self skill --from G9 --name xlsx-two-sheets --smoke-card G9 --apply
self skill: ok
  result:   codified
  skill:    skills/xlsx-two-sheets/SKILL.md
  install:  PASS
  verify:   PASS
  smoke:    PASS G9
  tag:      evolve/gen-0002
```

```json
{
  "ok": true,
  "dryRun": false,
  "baseline": "…\\baseline.json",
  "baselineRecorded": false,
  "model": "auto/hy4flash-free",
  "maxRounds": 1,
  "result": "evolved",
  "applied": true,
  "runRoot": "…\\agent-evolve\\…",
  "ledger": "…\\.h-agent\\evolve\\ledger.jsonl",
  "bestBefore": "6/8",
  "generation": 2,
  "tag": "evolve/gen-0002",
  "rounds": [
    {
      "round": 1,
      "evalExit": 1,
      "evalPassed": false,
      "score": "7/8",
      "failedTask": "G2",
      "repairExit": 0,
      "postEvalExit": 0,
      "postEvalPassed": true,
      "postScore": "8/8",
      "generation": 2,
      "tag": "evolve/gen-0002",
      "applied": true
    }
  ]
}
```

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | The repair changed the worktree and every check that ran passed (or `--dry-run` validated the plan); for `cycle`, the card passed or a verified proposal is ready; for `evolve`, the full set passed or a verified proposal is ready. |
| `1` | The brief, repository, worktree, model turn, verification, card retest, full-set retest, baseline recording, apply, generation tag, or cycle/evolve failed, or the turn changed nothing. |
| `2` | Usage error: unknown flag, missing brief, two briefs, `--verify` combined with `--no-verify`, or `--ledger` combined with `--no-ledger`. |

### Example

```text
$ h-agent self repair --dry-run --task G6 ..\brief-live\2026-12-05T03-54-11Z
self repair: ok
  brief:    …\brief-live\2026-12-05T03-54-11Z
  task:     G6
  worktree: …\agent-repair\2026-12-05T04-10-46Z-7656-000\worktree
  …
$ h-agent self repair ..\brief-live\2026-12-05T03-54-11Z --model auto/hy4flash-free
self repair: ok
  …
  applied:  no
$ h-agent self repair ..\brief-live\2026-12-05T03-54-11Z --task G6 --model auto/hy4flash-free --apply
```