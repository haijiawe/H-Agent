<!--
Porting note (Rust tree). This document was frozen while the Go implementation
was the reference, so its code samples are Go. The behaviour it pins — the event
envelope, the CLI surface, the HTTP/WS API, the crate surfaces — is what the Rust
crates implement, and the language-neutral conformance corpora under
tests/conformance/cases/ are what proves it. Read Go signatures as history:
the Rust signatures live in the crates' README.md files.
-->
# agent HTTP + WebSocket API contract, protocol version 1

> 中文全文：[api.zh.md](api.zh.md)（HTTP + WebSocket 协议契约的完整翻译）。英文原文是规范；两者冲突时以本文件为准，并回去修译文。

> **中文导读。** 这份契约管一件事：`h-agent web` 对外暴露的 HTTP + WebSocket 面（协议版本 1）。
> 浏览器 UI、桌面壳、任何脚本客户端都只按这份文本工作；一旦有客户端按协议 1 发布，服务端就不能单方面改它。
>
> 怎么读：§1 是整个面的形状；§2 讲认证（loopback 之外一律拒绝、`?token=` 会换成 cookie）；
> §3 讲协议协商（`X-H-Agent-Protocol: 1`，WebSocket 上等价的是子协议 `h-agent.v1`）；
> §4 一条路由一节，每节给方法、请求体、成功响应、以及每种失败的状态码与错误码；
> §5 是错误信封（`{code, message, details?}`）；§6 讲哪些还能改、哪些不能。
>
> 几个术语：**token** 是启动时打印到 stderr 的凭据，`GET /?token=` 之后变成 `h_agent_token` cookie；
> **Idempotency-Key** 是 `POST /messages` 的必填头，缺了返回 428 而不是默默重放；
> **lastSeq** 是这条会话日志当前的最大 `seq`，客户端拿它判断自己有没有落后；
> **「不只是 GET」** ——同一路径不同方法常常对应不同能力（`/file` 的 GET 读、PUT 存），405 是真实答案。
>
> 改动时必须同步四处：① `crates/protocol/src/protocol/mod.rs` 的 wire 类型；
> ② `web/src/api/core/protocol.ts`——**没有生成器**，是手工维护的镜像，必须同一次提交改；
> ③ `crates/server/src/http/server.rs` 的 handler；
> ④ `crates/server/src/http/routes.rs` 的 `ROUTES` 表——`crates/server/tests/routes_table.rs` 会逐行发真请求，
> 声明了却服务不了会红，服务得了却没声明没人发现。再加一条 `tests/conformance/cases/http/` 用例。

> **Implemented.** Protocol 1 shipped in M3 and is served today by
> `h-agent web` (`docs/contracts/cli.md` §2.7), which also serves the browser UI from
> the same origin. `internal/server` is the implementation; `web/` is the
> protocol-1 client, and `internal/protocol` + `web/src/api/core/protocol.ts` (generated
> from it) are the shared wire types.
>
> The document was written before the code, and it remains the compatibility
> promise: once a client ships against protocol 1 the server cannot unilaterally
> change it. Where the shipped server and this text still disagree, that is a
> defect, and it is flagged inline in the affected section — a list of work, not
> permission to bend the wire format.
>
> The event format underneath is frozen: `docs/contracts/events-v1.md`. This API is
> a transport for those events, and it must never expose state that cannot be
> derived from the log.

Version: **1**. Negotiated with the `X-H-Agent-Protocol` header (§3).

---

## 1. Shape of the surface

- Transport: HTTP/1.1 (HTTP/2 acceptable) over **loopback only**, plus one
  WebSocket upgrade for streaming.
- Base URL: `http://127.0.0.1:{port}`. The server binds `127.0.0.1` and never
  `0.0.0.0`; a non-loopback peer is rejected with `403` before routing (§2).
- Content type: `application/json; charset=utf-8` for every request and response
  body. A request with any other body content type is `415 unsupported_media_type`.
- Bodies are UTF-8 JSON objects. Unknown request members MUST be ignored
  (forward compatibility mirrors the event format).
- Every response carries `X-H-Agent-Protocol: 1`.
- The server is single-user and local: no multi-tenant concepts, no user ids.
- All state is derived from the event log. The API may cache projections, but a
  restart must reproduce identical responses from the log alone.

### Casing and encoding rules

- JSON member names are `camelCase`.
- Timestamps are **integer Unix epoch milliseconds** (`ts`, `createdAt`,
  `updatedAt`), never ISO strings, never floats.
- `seq` is a JSON integer; clients using IEEE-754 doubles (JavaScript) must
  handle it as `BigInt` above `2^53`.
- Ids are opaque strings. Clients MUST NOT parse them.
- Absent optional members are omitted, not `null`, unless a schema below says a
  member is nullable.

---

## 2. Authentication and local-only access

- On first start the server generates a **32-byte random token** (256 bits,
  base64url without padding) and stores it in `<dataDir>/token` with owner-only
  permissions (`0600`); a later start reuses that file. The server itself prints
  nothing: `h-agent web` prints the UI URL with the token as its `token` query
  parameter on stderr, once per start, and that URL is a credential (§2.7 of
  `docs/contracts/cli.md`).
- Every request must present the token, either as
  `Authorization: Bearer {token}` or, for browser clients, as the `HttpOnly`
  cookie `h_agent_token`. Missing or wrong token → `401 unauthorized`. The token is
  compared in constant time.
  - A browser cannot set `Authorization` on a `GET /` navigation, so the server
    itself sets the cookie: when it serves the shell for a request whose `token`
    query parameter matches, the response carries
    `Set-Cookie: h_agent_token={token}; HttpOnly; SameSite=Strict; Path=/`. A wrong
    or absent `token` parameter still serves the shell, just without the cookie
    (the operator may also set it out of band; there is no auth endpoint in
    protocol 1). This is what makes the URL `h-agent web` prints a working
    credential end to end, including the WebSocket, which a page cannot attach a
    header to.
- Requests whose peer address is not a loopback address are rejected with
  `403 forbidden` regardless of token. There is no "bind to the network" mode in
  protocol 1.
- State-changing requests (`POST` and `DELETE`) must carry an `Origin` header of
  `http://127.0.0.1:{port}` or `http://localhost:{port}`; a missing or mismatched
  `Origin` → `403 forbidden`. This blocks cross-site request forgery from a
  browser tab.
- WebSocket upgrades apply the same token and `Origin` checks; a rejected
  upgrade returns the HTTP status before the upgrade, not a WS close frame.

---

## 3. Protocol negotiation

| Header | Direction | Required | Value |
| --- | --- | --- | --- |
| `X-H-Agent-Protocol` | request | yes | `1` |
| `X-H-Agent-Protocol` | response | always | `1` |

- Missing header on an `/api/*` request → `400` with code `protocol_required`.
- A version the server does not speak (e.g. `2`) → `400` with code
  `protocol_unsupported`. The server does not fall back to another version.
- The order of the checks is observable and is part of the contract: a
  non-loopback peer gets `403` first, then the token is checked (`401`), and only
  then the protocol header (`400`). A request carrying neither a token nor the
  header therefore gets `401 unauthorized`, not `400 protocol_required` — the
  server will not tell an unauthenticated caller which protocol it speaks.
- `GET /healthz` is exempt from version negotiation and does not require
  auth (§4.1); valid credentials only add build details to the response.
- WebSocket clients send the header on the upgrade request; each server frame
  also carries `"protocol": 1` so a proxy that strips headers cannot silently
  downgrade a stream.
  - A browser cannot send a request header on a WebSocket handshake at all. Such
    a client therefore offers the subprotocol `h-agent.v1` in
    `Sec-WebSocket-Protocol` instead of sending `X-H-Agent-Protocol`; the server
    accepts a handshake that offers it and echoes
    `Sec-WebSocket-Protocol: h-agent.v1` in the `101` (RFC 6455 §4.2.2 requires the
    selection to be named, or the browser fails the connection). Either signal
    satisfies negotiation; a handshake carrying neither is still
    `400 protocol_required`.

---

## 4. Endpoints

All paths are under `{base}`. `{id}` is a session id; an unknown id is
`404 not_found`, never an empty `200`.

| # | Method | Path | Purpose | Success |
| --- | --- | --- | --- | --- |
| 1 | `GET` | `/healthz` | Liveness, no auth required, no version header; token adds build details | `200` |
| 2 | `GET` | `/api/sessions` | List sessions | `200` |
| 3 | `POST` | `/api/sessions` | Create a session | `201` |
| 4 | `GET` | `/api/sessions/{id}` | One session's metadata/projection | `200` |
| 5 | `GET` | `/api/sessions/{id}/events` | Page of events | `200` |
| 6 | `POST` | `/api/sessions/{id}/messages` | Submit a user message | `202` |
| 7 | `POST` | `/api/sessions/{id}/approvals/{approvalId}` | Answer, hold, or release an approval | `200` |
| 8 | `GET` | `/api/sessions/{id}/stream` | WebSocket: snapshot, then live events | `101` |
| 9 | `POST` | `/api/sessions/{id}/cancel` | Stop the turn that is running | `202` |
| 10 | `POST` | `/api/sessions/{id}/steer` | Inject text into the running turn | `202` |
| 11 | `GET` | `/api/sessions/{id}/attachments/{attachmentId}` | One attachment's bytes | `200` |
| 12 | `GET` | `/api/control/capabilities.ts` | What this process can offer, session or not | `200` |
| 13 | `GET` | `/api/collaboration/teams.ts`, `/api/teams/{board}` | Team boards this machine has run | `200` |
| 14 | `GET` | `/api/sessions/{id}/goal` | The goal this session is still working toward | `200` |
| 15 | `GET` | `/api/delivery/presents.ts` | Files the model handed to the operator, newest first | `200` |
| 16 | `GET` | `/api/sessions/{id}/subagents` | The children this session delegated to | `200` |
| 17 | `GET` | `/api/sessions/{id}/files` | One directory of the session's workspace | `200` |
| 18 | `GET` | `/api/sessions/{id}/file` | One file of that workspace, as text | `200` |
| 19 | `GET` | `/api/sessions/{id}/diff` | The changes git knows about in that workspace; `?path=` narrows it to one file's lines | `200` |
| 20 | `PUT` | `/api/sessions/{id}/file` | Save an edited buffer into that workspace | `200` |
| 21 | `POST` | `/api/sessions/{id}/revert` | Put one file back to its committed bytes | `200` |
| 22 | `GET` | `/api/sessions/{id}/search` | The lines in that workspace containing ?q= | `200` |
| 23 | `GET` | `/api/sessions/{id}/terminal` | WebSocket: run one command line, stream its output back | `101` |
| 24 | `GET` | `/api/workspace/workbenches.ts` | The capability packs this process can run a session under | `200` |
| 25 | `POST` | `/api/sessions/{id}/workbench` | Switch the pack the next turn runs under | `201` |
| 26 | `POST` | `/api/sessions/{id}/fork` | Copy a completed-turn prefix into a new session | `201` |
| 27 | `POST` | `/api/sessions/{id}/command` | Record a slash command the surface accepted | `201` |
| 28 | `POST` | `/api/sessions/{id}/rename` | Give the session a name; unfolds to the last row | `201` |
| 29 | `POST` | `/api/sessions/{id}/archive` | Declare that it starts no new work; idempotent | `201` |
| 30 | `POST` | `/api/sessions/{id}/delete` | Remove the log itself; the only destructive route | `200` |
| 31 | `GET` | `/api/delivery/schedules.ts` | Scheduled tasks on this machine; a read never creates the registry | `200` |
| 32 | `GET` | `/api/memory` | Cross-session memory for one scope | `200` |
| 33 | `POST` | `/api/memory` | Append one memory entry | `201` |
| 34 | `POST` | `/api/memory/forget` | Forget one entry by appending a row | `200` |
| 35 | `POST` | `/api/memory/compact` | Retire historical near-duplicates; `dryRun` previews | `200` |
| 36 | `GET` | `/api/sessions/{id}/todos` | The plan the session is currently working to | `200` |
| 37 | `GET` | `/api/sessions/{id}/activity` | Every tool call and what the log says it did; `?limit=` | `200` |
| 38 | `GET` | `/api/search` | Messages mentioning `?q=` in **every** session log | `200` |
| 39 | `POST` | `/api/sessions/{id}/goal` | Record the goal this session should pursue | `201` |
| 40 | `POST` | `/api/sessions/{id}/goal/end` | End the active goal with an operator reason | `200` |
| 41 | `POST` | `/api/delivery/schedules.ts` | Add one scheduled task after parsing its rule | `201` |
| 42 | `DELETE` | `/api/schedules/{id}` | Remove one scheduled task | `200` |
| 43 | `POST` | `/api/providers/select` | Switch to a built-in line that already has a credential | `200` |
| 44 | `POST` | `/api/providers/key` | Store an API key for one line and switch to it | `200` |
| 45 | `POST` | `/api/providers/oauth` | Start a browser login and return a poll handle | `202` |
| 46 | `GET` | `/api/providers/oauth/{id}` | Read the login URL, user code and state | `200` |
| 47 | `GET` | `/api/providers/providers.ts` | The model line this process started with; a read-only snapshot | `200` |
| 48 | `GET` | `/api/sessions/{id}/worktrees` | The worktrees of the session's workspace and the harness root | `200` |
| 49 | `POST` | `/api/sessions/{id}/worktrees` | Create, remove, merge or reclaim one worktree | `200` |
| 50 | `GET` | `/api/sessions/{id}/checkpoints` | File-level restore points under the workspace | `200` |
| 51 | `POST` | `/api/sessions/{id}/checkpoints/{checkpointId}/restore` | Put the captured files back | `200` |
| 52 | `DELETE` | `/api/sessions/{id}/checkpoints/{checkpointId}` | Discard one restore point | `200` |
| 53 | `PATCH` | `/api/schedules/{id}` | Change one scheduled task's rule, prompt, start or paused state | `200` |
| 54 | `POST` | `/api/schedules/{id}/run` | Queue one manual delivery for the next tick | `200` |
| 55 | `POST` | `/api/sessions/{id}/inbox/move` | Reorder inside a queue or move a pending message to the other queue | `200` |
| 56 | `POST` | `/api/sessions/{id}/inbox/pause` | Pause or resume delivery for both queues | `200` |
| 57 | `GET` | `/api/sessions/{id}/delivery` | The last verify and pull-request reports the CLI recorded | `200` |
| 58 | `POST` | `/api/collaboration/teams.ts` | Dispatch one roster team on a fresh board | `202` |
| 59 | `POST` | `/api/teams/{board}/stop` | Stop a team this server started | `200` |
| 60 | `POST` | `/api/sessions/{id}/subagents/{child}/prompt` | Append one turn to a continuable child | `202` |
| 61 | `POST` | `/api/sessions/{id}/subagents/{child}/interrupt` | Write the cancel marker a child polls | `200` |
| 62 | `GET` | `/api/teams/roster` | The CLI-owned team roster, for the dispatch picker | `200` |
| 63 | `GET` | `/api/teams/{board}/log` | The background log of one team dispatch, bounded | `200` |
| 64 | `POST` | `/api/providers/probe` | Send one minimal real request to a line and report status and latency | `200` |
| 65 | `POST` | `/api/teams/{board}/retry` | Run the same roster team into an existing board | `202` |
| 66 | `GET` | `/api/sessions/{id}/usage` | Token totals, context size and optional cost estimate from what the upstream reported | `200` |
| 67 | `POST` | `/api/sessions/{id}/pr/publish` | Start the PR writer, with the token on stdin | `202` |
| 68 | `POST` | `/api/sessions/{id}/subagents` | Start one conversational child and record its catalog row | `202` |
| 69 | `GET` | `/api/providers/models` | Models this workspace has actually used, counted from session heads | `200` |
| 70 | `GET` | `/api/skills` | Enabled and disabled skills under the configured roots | `200` |
| 71 | `POST` | `/api/skills/install` | Copy one local skill directory into the first root | `201` |
| 72 | `POST` | `/api/skills/{name}/enable` `/disable`; `PUT` `/api/skills/{name}` | Rename `SKILL.md` in either direction; or rewrite its description | `200` |
| 73 | `GET` | `/api/mcp` | Configured MCP servers, disabled ones included | `200` |
| 74 | `POST` | `/api/mcp/install` | Add one MCP server entry to `config.json` | `201` |
| 74a | `GET` | `/api/mcp/import` | Scan Codex / Claude Code / Kimi Code / ZCode / Antigravity user configs for importable MCP servers | `200` |
| 74b | `POST` | `/api/mcp/import` | Add selected servers from one import source to `config.json`; report conflicts and blocked entries | `201` |
| 74c | `GET` | `/api/mcp/log` | Recent MCP connection attempts, newest first (up to 200) | `200` |
| 75 | `POST` | `/api/mcp/{name}/enable` `/disable`; `PUT` `/api/mcp/{name}` | Set one entry's `disabled` flag; or replace its editable fields | `200` |
| 76 | `POST` | `/api/mcp/{name}/remove` | Delete one MCP server entry | `200` |
| 77 | `GET` | `/api/github/credential` | Whether a GitHub token is saved; never the token | `200` |
| 78 | `POST` | `/api/github/credential` | Save one GitHub token in the OS credential store | `200` |
| 79 | `DELETE` | `/api/github/credential` | Delete the saved GitHub token | `200` |
| 80 | `GET` | `/api/control/doctor.ts` | The same read-only environment checks as `h-agent doctor` | `200` |
| 81 | `GET` | `/api/core/index.ts` | The totals of the derived session index, or `available:false` | `200` |
| 82 | `POST` | `/api/index/rebuild` | Drop and re-derive the index from the session logs | `200` |
| 83 | `POST` | `/api/sessions/{id}/retry` | Re-run the last failed turn as a new attempt | `202` |
| 84 | `GET` | `/api/providers/catalog` | Ask the upstream `GET /models` live and report only what it actually declared | `200` |
| 85 | `POST` | `/api/providers/defaults` | Save one model's temperature, top-p, output cap and reasoning effort in `config.json` | `200` |
| 86 | `POST` | `/api/providers/model` | Switch the running process's model and persist it; next turn uses it without a restart | `200` |
| 87 | `GET` | `/api/providers/model` | Read the model the runner will use on the next turn (moves after a live switch) | `200` |
| 88 | `POST` | `/api/providers/effort` | Change the next turn's reasoning effort and persist it; applies without a restart | `200` |
| 89 | `POST` | `/api/workspaces/pick` | Open the native folder chooser on this machine; answers a pollable handle | `202` |
| 90 | `GET` | `/api/workspaces/pick/{id}` | The chooser's answer: `waiting` / `done` / `cancelled` / `failed`, with the absolute path on `done` | `200` |
| 91 | `GET` | `/api/permissions` | Permission presets, each bundling a sandbox and an approval mode | `200` |
| 92 | `POST` | `/api/sessions/{id}/permission` | Move both knobs to one preset; Full access needs the risk gate | `201` |
| 93 | `POST` | `/api/sessions/{id}/feedback` | Record a like/dislike of one assistant message | `201` |
| 94 | `GET` | `/api/sessions/{id}/log` | Download the session's raw JSONL log | `200` |
| 95 | `POST` | `/api/sessions/{id}/compact` | Fold older history into one summary record | `200` |
| 96 | `GET` | `/api/market` | Bundles installed under `<dataDir>/market` | `200` |
| 97 | `POST` | `/api/market/search` | Search an operator-supplied index; no built-in store | `200` |
| 98 | `POST` | `/api/market/install` | Verify the index digest and install a bundle; never executes it | `201` |
| 99 | `POST` | `/api/market/remove` | Uninstall a bundle, refusing if an installed file was edited | `200` |
| 100 | `POST` | `/api/skills` | Create a skill directory and `SKILL.md` in a configured root | `201` |
| 101 | `DELETE` | `/api/skills/{name}` | Delete a skill directory; real descendant of a root only | `200` |
| 102 | `POST` | `/api/skills/{name}/open` | Open `SKILL.md` or the skill directory in the desktop shell | `200` |
| 103 | `POST` | `/api/mcp/{name}/probe` | Really connect, initialise and list tools; report the state | `200` |
| 104 | `GET` | `/api/mcp/{name}/oauth` | Whether a token exists and when it expires | `200` |
| 105 | `POST` | `/api/mcp/{name}/oauth/login` `/logout` | Start browser authorization in the background; or delete the token | `202` / `200` |
| 106 | `GET` | `/api/workbenches` | Agent definitions this process can offer, without prompt bodies | `200` |
| 107 | `POST` | `/api/workbenches` | Create a user definition from a validated draft | `201` |
| 108 | `GET` | `/api/workbenches/{slug}` | One definition, including its prompt body | `200` |
| 109 | `PUT` | `/api/workbenches/{slug}` | Replace an editable definition; `DELETE` removes a user pack | `200` |
| 110 | `POST` | `/api/shutdown` | Ask the resident host to stop after in-flight turns end | `202` |
| 111 | `GET` | `/api/sessions/{id}/pty` | WebSocket: one persistent interactive shell (full-access hosts only) | `101` |
| 112 | `GET` | `/api/sessions/{id}/guard` | Read-only auto-review, external hook and terminal posture | `200` |
| 113 | `POST` | `/api/sessions/{id}/title` | Regenerate a generated session title from the prompts so far | `200` |
| 114 | `GET` | `/api/plugins` | Plugin catalog: built-in modules, installed packages, market bundles and UI panels | `200` |
| 115 | `POST` | `/api/plugins/reload` | Rescan modes and plugins, bump the capability epoch; the next turn rebuilds | `200` |
| 116 | `POST` | `/api/plugins/{name}/enable` | Add a process/market plugin to `plugins.enabled` in `config.json` | `200` |
| 117 | `POST` | `/api/plugins/{name}/disable` | Remove a process/market plugin from `plugins.enabled`; files stay installed | `200` |
| 118 | `POST` | `/api/plugins/{name}/call` | Call one tool on an installed process plugin for its own UI panel | `200` |
| 119 | `POST` | `/api/plugins/{name}/remove` | Uninstall a process/market plugin package: delete its directory and drop its switch | `200` |
| 120 | `POST` | `/api/plugins/import` | Inspect (`dryRun`) or install a local or remote plugin package with the `h-agent plugin import` importer | `200` |
| 121 | `POST` | `/api/plugins/{name}/update` | Re-import an imported plugin package from its recorded source directory, archive, or remote spec | `200` |
| 122 | `GET` | `/api/memory/history` | Read-only memory review: current plus corrected, forgotten and expired records | `200` |
| 123 | `POST` | `/api/memory/purge` | Physically erase forgotten/expired entries from one scope; `dryRun` previews | `200` |
| 124 | `GET` | `/api/memory/explain` | Explain why recall kept each entry: rank, matched terms and reason codes | `200` |
| 125 | `GET` | `/api/sessions/{id}/recovery` | Where the last turn stopped: unfinished points and which actions cannot be safely redone | `200` |
| 126 | `GET` | `/api/usage` | Cross-session token totals read from the newest session logs; per-model/provider/tool groups and a session ranking, with optional cost estimation when a price table is configured | `200` |
| 127 | `GET` | `/api/sessions/{id}/ci` | GitHub CI and review view for the session's recorded PR or a given repo/ref/pr using the saved credential: combined state, review queue, checks and workflow runs | `200` |
| 128 | `POST` | `/api/sessions/{id}/ci/rerun` | Request a GitHub Actions workflow rerun after explicit `confirm: true`; `failedOnly` limits it to failed jobs | `202` |
| 129 | `POST` | `/api/market/rollback` | Restore the newest kept rollback snapshot, or the one named by `snapshotId`; refuse if the current install or snapshot was edited | `200` |
| 130 | `POST` | `/api/sessions/{id}/ci/review` | Submit a pull-request review (`approve`, `request-changes` or `comment`) after explicit `confirm: true` | `200` |
| 131 | `POST` | `/api/sessions/{id}/ci/comment` | Post a conversation comment on a pull request after explicit `confirm: true` | `200` |
| 132 | `POST` | `/api/sessions/{id}/ci/merge` | Merge a pull request with `merge`, `squash` or `rebase` after explicit `confirm: true` | `200` |
| 133 | `POST` | `/api/sessions/{id}/subagents/{child}/retry` | Start a fresh child with a settled child's original prompt, label, mode and tools | `202` |
| 134 | `POST` | `/api/teams/{board}/tasks/{id}/reopen` | Clear an `in_progress` task's claim and return it to `pending` so an old board can be taken over after a restart | `200` |

### 4.1 `GET /healthz`

No auth required, no `X-H-Agent-Protocol`, no body. `200`.

An unauthenticated caller gets liveness only — no build version or uptime:

```json
{"status":"ok","protocol":1}
```

A request with a valid token (the same `Authorization: Bearer <token>` or
`h_agent_token` cookie as `/api/*`) also gets the build version and uptime:

```json
{"status":"ok","protocol":1,"version":"1.0.1","uptimeMs":123456}
```

Used by a supervisor process. It must not touch the filesystem or the log, and
must answer within 100 ms. It says nothing about model providers: a healthy
process with no network still reports `ok`.

### 4.2 `GET /api/sessions`

Query: `limit` (default 50, max 200), `cursor` (opaque, from a previous page),
`status` (optional filter: `idle|running|awaiting_approval|ended|aborted`).

```json
{
  "sessions": [
    {
      "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
      "title": "Fix the login redirect",
      "createdAt": 1794787200000,
      "updatedAt": 1794787222110,
      "status": "ended",
      "lastSeq": 15,
      "turns": 2,
      "workspace": "D:/work/demo",
      "model": "deepseek-chat"
    }
  ],
  "nextCursor": null
}
```

`title` is folded from the log, never stored separately: it is the text of the
first `user/message` event whose text is non-empty after the collapse below,
with runs of whitespace (including newlines) collapsed to single spaces and
trimmed, then truncated to **60 Unicode characters** — not bytes, so a CJK
character counts as one — with a single `…` appended when anything was cut. A
blank message does not claim the name: it has nothing to name the session with,
and letting it would leave the session unnamed forever. A session whose log has
no usable `user/message` yet has no title at all: the key is omitted entirely,
and a client must fall back to the `id` rather than invent a label. Because the
fold reads only the log, a restart reproduces the same title from the same bytes.

`status` is derived from the last relevant events (`session/start`,
`turn/start`, `approval/request` without a decision, `session/end`, `turn/end`).
`nextCursor` is `null` on the last page; ordering is `updatedAt` descending, and
ties break on `id` so paging is stable.

### 4.3 `POST /api/sessions`

```json
{"workspace":"D:/work/demo","model":"deepseek-chat","profile":"default","approve":"never"}
```

`workspace` is required and must be an absolute path; a missing directory is
created (`0755`), and a path that exists but is not a directory is refused.
`model` and `profile` are optional and fall back to config. `workbench` is
optional and names the capability pack the session starts under (§4.24); omitted
or blank means this server's default pack. `approve` is optional and names the
approval mode the session starts under (§4.24): `never`, `web` or `always`.
Omitted or blank means this server's default. The server accepts only a mode the
process exposed at startup, so this field can narrow `--approve` but never widen
it. The server appends a `session/start` event (which therefore has `seq: 1`)
and responds `201`:

```json
{"session":{"id":"s_01jya7c9q3r5t7v9w1x3y5z7ab","createdAt":1794787200000,"updatedAt":1794787200000,"status":"idle","lastSeq":1,"turns":0,"workspace":"D:/work/demo","model":"deepseek-chat"},"lastSeq":1}
```

The new session has no `user/message` yet, so the summary carries no `title`
key (§4.2).

Errors: `400 bad_request` (missing `workspace`, a path that is not absolute, a
path that exists and is not a directory, an unknown `profile`, an unknown
`workbench` — the last with `details: {"workbench":…,"known":[…]}` — or an
approval mode this process did not expose, with
`details: {"approve":…,"known":[…]}`), `409 conflict` (a session for the same
workspace is already `running` or `awaiting_approval`).

> **Implementation status.** There is no profile registry in this build and
> exactly one known value, `"default"` (the empty profile is also accepted and
> means the same thing). Anything else is rejected with `400 bad_request` rather
> than recorded: the log must not claim a preset no code can honour. When a real
> registry lands, the whitelist in `internal/server/server.go` (`defaultProfile`)
> is the one place that grows.

### 4.4 `GET /api/sessions/{id}`

Same object as one element of §4.2, plus derived detail:

```json
{
  "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "title": "Fix the login redirect",
  "createdAt": 1794787200000,
  "updatedAt": 1794787222110,
  "status": "awaiting_approval",
  "lastSeq": 15,
  "turns": 2,
  "workspace": "D:/work/demo",
  "model": "deepseek-chat",
  "pendingApproval": {
    "approvalId": "apr_01",
    "callId": "call_01",
    "tool": "shell",
    "args": {"command": "rm -rf build"},
    "reason": "destructive command",
    "requestedAt": 1794787301300,
    "timeoutMs": 120000
  }
}
```

`pendingApproval` is omitted unless an `approval/request` has no matching
`approval/decision`. For a `running` session the same request may also be
answered from a cache while the log catches up; the `seq` values in the response
must never run ahead of the log.

Timed questions (`kind: "question"` with `timed: true`) are not blocking approvals:
they never enter `pendingApproval` and do not make the status `awaiting_approval`.
They are listed in `pendingQuestions` (oldest first, same item shape plus `kind`,
`timed` and `waitMs`), which is omitted when empty; each stays answerable through
§4.7 after its turn ends until answered or denied.

`title` follows the same fold as §4.2: it comes from the first `user/message`
with non-empty text in this session's log, and the key is absent until one exists.

`workbench` is present only when the log recorded one (§4.25): the pack in
force, folded from `session/start` and the last `workbench/switch`. Its absence
means *not recorded*, not `general` — a reader must not invent a default.

`approve` is present only when the log recorded one (§4.3,
`events-v1` §4.0.21): the approval mode the session started under, folded from
`session/start`. Its absence means *not recorded*; the process default applies,
and a reader must not invent `never` or `always`.

### 4.5 `GET /api/sessions/{id}/events`

Query: `after` (exclusive `seq`, default `0`), `limit` (default 100, max 1000),
`before` (exclusive `seq`, optional; must be `0`/absent when `after > 0`),
`type` (optional exact event type, max 128 chars), and `q` (optional
case-insensitive substring over the verbatim event — seq, type and payload —
max 256 chars). Empty or whitespace-only `type`/`q` are treated as absent.

Forward and backward are the same route: without `before` it reads from `after`
upward (the resync path); with `before` it reads the last `limit` matching
events below that seq, still ascending, so a reader can prepend an older page.
When a filter is active only matching events occupy the page; `from > 1` means
an older matching page may exist.

```json
{
  "sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "from": 4,
  "to": 8,
  "lastSeq": 15,
  "events": [ { "v": 1, "seq": 4, "id": "…", "ts": 1794787202098, "session": "…", "turn": 1, "step": 1, "type": "assistant/message", "payload": {"text":"…"} } ],
  "nextAfter": 8,
  "types": ["assistant/message", "session/start", "tool/call", "turn/end"]
}
```

- `events` are **verbatim event objects** from the log, in `seq` order, never
  re-serialised into a different shape (`docs/contracts/events-v1.md` §2).
- `events` may be empty when `after >= lastSeq`; that is `200`, not `404`.
- `from` is the first returned `seq`, `to` the last; both `0` when the page is
  empty. `nextAfter` is what the client passes as `after` to continue; it equals
  `to` when a full page was returned. A short filtered page advances to
  `lastSeq`, and an empty forward page sets `nextAfter` to `lastSeq` (when
  `after < lastSeq`) or keeps `after` unchanged, so a poller stops asking the
  same empty range. Backward pages set it to `to` (or `lastSeq` when empty).
- `types` is the sorted list of every event type present in the whole log,
  independent of the active `type`/`q` filter, so a filtered client keeps a full
  type picker. It is optional on the wire for compatibility with older servers.
- `limit` above the maximum is clamped, not rejected. A `limit` that is not a
  positive integer, an `after` or `before` that is not a non-negative integer,
  `after > 0` combined with `before`, or an over-long `type`/`q`, is
  `400 bad_request` (`"limit must be a positive integer"` / `"after must be a
  non-negative integer"` / `"before must be a non-negative integer"` /
  `"after and before cannot be combined"` / `"q must be at most 256 characters"`
  / `"type must be at most 128 characters"`).
- Events of unknown types are returned unchanged (forward compatibility).

### 4.6 `POST /api/sessions/{id}/messages`

Submits one user message and starts (or continues) a turn.

Accepting a message appends `turn/start` and then `user/message`, both carrying
the turn number, before the turn runs. The `seq` in the response is the
`user/message` seq, not the `turn/start` one.

Required header: `Idempotency-Key: {uuid}`. The same key replayed returns the
same result instead of appending a second `user/message`.

Concurrent submissions to one session are serialised: each accepted message gets
its own turn number and exactly one `turn/start`/`user/message` pair, so two
requests never share a turn. The response is returned before the turn runs, so a
second POST is accepted while the previous turn is still running.

If the log takes `turn/start` but the `user/message` append then fails, the
server appends `turn/end` for that turn with `"reason":"error"` — the log is
append-only, so the turn cannot be un-opened — and answers `500`. The session
therefore stays `idle` instead of reporting a running turn with no prompt, and a
retry with the same `Idempotency-Key` is *not* deduplicated: no prompt from the
failed attempt landed, so the retry opens the next turn and runs.

If the runner itself returns an error after the message was accepted, the turn
has already started. The server appends an `error` row with the runner's
message, then `turn/end` with `"reason":"error"` and the number of `step/start`
rows the open turn had. The session returns to `idle`; it never reports a
running turn whose runner is gone. The `202` response already sent is not
revised.

```json
{"text":"Run the package tests.","attachments":[{"kind":"file","path":"notes/todo.md"}]}
```

`text` is required and non-empty (max 256 KiB); `attachments` is optional, max 10
entries, each `{kind:"file"|"image"|"audio"|"video"|"diff", path?, data?, mediaType?, name?}`.

`plan` is optional and defaults to `false`. When it is `true` this turn may observe
but not modify: the agent is offered only the reading tools (`fs_read`, `fs_glob`,
`fs_grep`, `read_image`, `read_media`, `video_understand`, `read_pdf`, `office_read`, `web_fetch`,
`web_search`), and any other call is refused
with code `plan_read_only` instead of being executed. The flag belongs to the
message, not to the session: the next message decides again, and a client that
omits the field gets exactly the behaviour it had before the field existed.
When it is `true`, the `user/message` row records `plan:true` so a retry stays
read-only; an ordinary message records no member, and a log written before this
field existed reads as writable. A refusal is still an ordinary `tool/result`.

An attachment's body is **not** part of the turn's event. `data` (standard base64,
max 8 MiB decoded each — at most 11 MiB of encoded characters — and 8 MiB decoded
for all of them together; the whole request body is capped at 16 MiB) is decoded and
written to a file under `<dataDir>/blobs/`,
and the `user/message` event records only `{kind, id, mediaType, name, bytes, path}`.
Three reasons, all of them measured rather than assumed: every reader of the log
would pay for the base64 (projection, fork, the index, and every `GET /events`
page, which returns whole event lines); the log is append-only, so an uploaded body
could never be deleted; and a fork copies events verbatim, so one 6 MiB screenshot
becomes 12 MiB.

* `kind:"file"` names a workspace path and carries no body. `path` is required.
* `kind:"image"`, `kind:"audio"`, `kind:"video"` and `kind:"diff"` require `data`.
* The CLI turns an uploaded image, audio or video body into a model-facing content
  part, and `diff` into a reference the model may read as text. An `audio` or
  `video` body is passed whole; it is not demuxed.

Body bytes are fetched with `GET /api/sessions/{id}/attachments/{id}` (§4.11).

Response `202`:

```json
{"seq":16,"accepted":true,"deduplicated":false}
```

A replay of the same key returns `200` (not `202`) with `"deduplicated":true` and
the original `seq`. Errors: `409 conflict` if the session has ended or is
`awaiting_approval`; `422 unprocessable_entity` if the input is well-formed but
cannot be used (e.g. attachment too large); `400 bad_request` for malformed
bodies; `428 precondition_required` when `Idempotency-Key` is missing.

### 4.6.1 `POST /api/sessions/{id}/retry`

Re-runs the last turn after it ended in `error`, `cancelled` or `interrupted`,
as a **new** turn. The request has no body and requires
`Idempotency-Key: {uuid}`.

The server reads the question, attachment references and `plan:true` flag from
the last turn's first non-steering `user/message` row. It deliberately accepts
no prompt: a retry must repeat what actually ran, not what a caller now claims
ran. The failed turn is never rewritten.

The new `turn/start` keeps its own number and records `attempt` and `retryOf`
(§4.0 of `events-v1.md`): `attempt` is one more than the retried turn when that
turn named an attempt, otherwise `2`; `retryOf` is the retried turn's number.
The new `user/message` reuses the recorded prompt and attachment references and
carries the caller's new idempotency key.

An open last turn with a live runner is `409 conflict` and nothing is appended.
An open turn whose runner is gone — the host died — is first closed with
`turn/end {"reason":"interrupted","steps":n}`, then retried. `interrupted` means
the host disappeared; nobody cancelled that turn. A completed turn is
`409 conflict`: repeating it would duplicate its side effects. A replay of the
same key returns `200` with `"deduplicated":true`; the first acceptance is `202`
and the same `{"seq","accepted","deduplicated"}` shape as §4.6. Other errors are
the same as §4.6: `428` without the key, `409` for an ended session, `429` for
the rate limit and `503` when this process has no runner.

### 4.7 `POST /api/sessions/{id}/approvals/{approvalId}`

```json
{"decision":"allow","note":"generated output, safe to remove"}
```

`decision` is `allow`, `deny` or `hold`; `note` is optional (max 4 KiB).
`allow`/`deny` append an `approval/decision` event and resume the blocked tool
call on `allow`. `hold` appends **no** event: it cancels the host timer armed by
the request's `timeoutMs` for a card a person is interacting with, leaves the
request pending, and answers `200` with `{"approvalId":"apr_01","held":true}`.
A held request stays blocked until someone sends `allow`/`deny` or cancels the
turn.

Response `200` for an answer:

```json
{"approvalId":"apr_01","decision":"allow","seq":5}
```

A timed hold answers `200`:

```json
{"approvalId":"apr_01","held":true}
```

Errors: `404 not_found` (no such approval, or not pending), `409 conflict` (it was
already answered — a double-click must not append two decisions; a hold after
the answer is also a conflict), `400` for an unknown `decision` value. This
endpoint is the only way to release a blocked tool call; when a request's
`timeoutMs` passes unanswered and unheld, the server appends a `deny` decision
with `decidedBy: "timeout"`. Holding cancels that timer permanently; the timer
never fires after a hold, even if it had not been armed yet when the hold
arrived.

Answering a timed question (`approval/request.timed: true`, `timeoutMs` absent or zero) with
`allow` and a non-empty `note` also delivers the text as a new user message on the next turn
(`Answer to your earlier question: …`, inbox source `question-reply`) when the asking tool call
has already returned; while that tool is still waiting in the foreground the call resumes with
the note and no extra message is queued. Such a question has no server timeout: it stays
pending across turns until answered or denied.

### 4.8 `GET /api/sessions/{id}/stream` (WebSocket)

Upgrade on the same base URL. Query `after` (default `0`) resumes: the server
sends a snapshot, then every event with `seq > after`, then live events, without
gaps and without duplicates.

Close codes: `1000` normal, `1002` protocol error (malformed, binary or unsupported
client frames; an unsupported opcode), `1011` server failure (including "client too
slow"). Server pings every 30 s; a client that misses two pings is dropped with
`1000`.

Policy failures are **not** close codes: a bad or missing token, a foreign or
missing `Origin`, and a non-loopback peer are all rejected *before* the upgrade,
so the client sees an ordinary HTTP status — `401 unauthorized`, `403 forbidden`
or, for a missing/mismatched `X-H-Agent-Protocol`, `400 protocol_required` /
`protocol_unsupported` (§2, §3). Protocol 1 has no `1008` frame: by the time the
socket is open, every policy check has already passed.

#### Frames

Every frame is a single UTF-8 JSON object with a `kind` discriminator. All server
frames carry `"protocol": 1`.

**`snapshot`** — always the first frame on a new connection:

```json
{
  "kind": "snapshot",
  "protocol": 1,
  "lastSeq": 15,
  "session": { "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab", "status": "running", "turns": 2, "workspace": "D:/work/demo", "model": "deepseek-chat", "updatedAt": 1794787222110 }
}
```

The `session` object in a snapshot is the **frozen protocol-1 stream session**:
exactly `id`, `createdAt`, `updatedAt`, `status`, `lastSeq`, `turns`, `workspace`,
`model`. It is deliberately *not* the HTTP list row (§4.2): `title`, and the
detail-only `workbench` / `pendingApproval`, belong to the HTTP surface and must
not appear in a snapshot — the recording corpus under
`tests/conformance/cases/ws/` freezes these bytes, and the corpus is read-only.
A client therefore **merges** the snapshot over the detail it read from
`GET /api/sessions/{id}`: the snapshot is authoritative for `status` and
`lastSeq`, while members it does not carry keep their HTTP values. A fresh
`title` comes from re-reading the detail, never from the stream.

**`event`** — one appended event, verbatim, in `seq` order:

```json
{"kind":"event","protocol":1,"event":{"v":1,"seq":16,"id":"…","ts":1794787300000,"session":"…","turn":2,"type":"tool/call","payload":{"callId":"call_03","tool":"shell","args":{"command":"go test ./..."}}}}
```

**`delta`** — streaming assistant output, batched. Tokens are aggregated per
`(turn, step)` and flushed at most every **50 ms** (and on step end), so a client
never receives one frame per token. `text` is the answer channel; the optional
`reasoning` member is the model's thinking channel and must stay out of the
answer:

```json
{"kind":"delta","protocol":1,"turn":2,"step":2,"seq":16,"text":"One test fails: the loop "}
{"kind":"delta","protocol":1,"turn":2,"step":2,"seq":16,"text":"","reasoning":"I should read the failing test first."}
```

`seq` is the `seq` of the assistant message the delta belongs to; deltas for a
step arrive before that `assistant/message` event. Deltas are advisory: the
authoritative text is the `assistant/message` payload. A client that reconnects
must be able to rebuild the transcript from `event` frames alone. `reasoning`
is omitted when empty, so a server that never streams thoughts keeps the old
frame shape.

**`error`** — a recoverable stream-level problem; the connection stays open
unless `fatal` is true:

```json
{"kind":"error","protocol":1,"fatal":false,"error":{"code":"log_read_failed","message":"could not read events.jsonl","details":{"path":"…"}}}
```

Client → server frames are limited to liveness; all mutations go through HTTP:

```json
{"kind":"ping"}
{"kind":"pong","protocol":1}
```

Any other client frame is a protocol error (`1002`). Ordering guarantee: for a
single session, `event` frames arrive in strictly increasing `seq` with no gaps.
A gap is a bug in the server; the client should reconnect with `after` and
re-read (`GET …/events`) to resynchronise.

### 4.9 `POST /api/sessions/{id}/cancel`

Cancels the turn that is currently running. No body; a bodyless POST needs no
`Content-Type`.

```json
{"cancelled":true,"seq":16}
```

- `202` — a running turn was asked to stop. `seq` is the last `seq` of the log at
  the time of the call.
- `409 conflict` — no turn is running.
- `404 not_found` for an unknown session; `401` without the token.

The turn's ending is **not** written by this endpoint. Cancelling the context the
runner was started with makes the loop stop, and the loop appends
`turn/end{reason:"cancelled"}` itself: it owns the record of how the turn ended,
and two writers would produce two records for one turn. Clients see the ending
arrive as an `event` frame (§4.8), never in this response.

Cancel is idempotent while the turn is still open in the log: a second call is
another `202`, because the log — the only truth — still shows the turn running
and context cancellation is idempotent. Once `turn/end` has been appended, the
answer is `409`: there is nothing left to cancel.

`/interrupt` is deliberately not implemented: with one-shot steps, cancelling a
step *is* cancelling the turn, and a separate verb would promise a granularity
the loop does not have.

### 4.10 `POST /api/sessions/{id}/steer`

Injects text into the turn that is already running, instead of opening the next
one.

Header: `Idempotency-Key` required, same rule as §4.6.

```json
{"text":"also check the retry path"}
```

`202` answers with the seq of the appended `user/message`:

```json
{"seq":17,"accepted":true,"deduplicated":false}
```

- The event is appended **before** the response, as
  `{"text":…,"steering":true,"idempotencyKey":…}`, so the text survives a crash
  immediately after the answer. A steer never starts a turn: it belongs to the
  turn that is already open.
- A replay of the same `Idempotency-Key` is `200` with `deduplicated:true` and the
  original `seq`; the event is appended once.
- `409 conflict` — no turn is running. Steering into nothing is a mistake, not a
  message for the next turn.
- `422 unprocessable_entity` — `text` is empty or whitespace only.
- `428 precondition_required` — missing `Idempotency-Key`; `400` if `text`
  exceeds 256 KiB; `404` for an unknown session.
- Delivery is at most once per turn: the text is queued and the loop takes it
  between steps. Text still queued when the turn ends is dropped from the queue
  (its event stays in the log); it is not replayed into the next turn.

### 4.11 `GET /api/sessions/{id}/attachments/{attachmentId}`

Returns the body of one attachment, byte for byte as it was uploaded.

`Content-Type` is the `mediaType` the sender declared, or
`application/octet-stream`. The response is always
`Content-Disposition: attachment` with `X-Content-Type-Options: nosniff`: these
bytes came from a client, and a browser must not render them as a document in
the origin that holds the token. `Cache-Control` is `private, max-age=31536000,
immutable` — a name refers to one body forever.

- `attachmentId` must be 32 hexadecimal characters; anything else is `404` before
  the filesystem is touched, so a name cannot be a path.
- The id must appear in **this** session's log. A blob reached through another
  session's URL is `404`, not a hit: the difference between "not in this session"
  and "never existed" describes somebody else's data.
- `404 not_found` — no such session, no such reference, or no such file.

### 4.12 `GET /api/control/capabilities.ts`

Describes **this process**, not one session, so it answers before any session
exists. It is a snapshot taken when the process started, not a query: plugins are
loaded once before the listener binds, so what the model can reach does not
change while the process runs.

```json
{
  "mode": "workspace-write",
  "workspace": "C:/work",
  "model": "deepseek-v4.1-flash",
  "plugins": [{ "name": "counter", "detail": "1.0.0 (node runtime)", "active": false }],
  "experts": [],
  "teams": [],
  "bundles": [],
  "skills": [],
  "mcp": [],
  "tools": [{ "name": "fs_read", "detail": "reads a file in the workspace", "active": true }],
  "events": ["session/start", "session/end", "turn/start"],
  "routes": [{ "name": "GET /api/control/capabilities.ts", "detail": "…", "active": true }]
}
```

Every group is always present, and an empty array means "none configured" — never
"not supported". `active` says whether this build offers the entry to the model
right now: an installed but disabled plugin, or a roster entry marked
`enabled: false`, appears with `active: false`. That row is the reason the route
exists; describing it is the point, so it is never omitted.

The last three groups are **vocabulary, not configuration**. They answer "what
does this build know", and they are true on a machine with nothing installed:

- `tools` names the tools registered unconditionally. Tools that only appear after
  a plugin or an MCP server loads are *not* listed — a snapshot taken at startup
  cannot know them. What actually reached the model is in the session's `llm/call`
  events, which is the only authority on that question.
- `events` lists every event type in the writing build's catalogue, in the order
  the code states them. A reader that meets an event type it does not recognise may
  skip it; this list is how a reader finds out it is not looking at something newer
  than itself.
- `routes` lists the HTTP surface: one `"<METHOD> <path>"` string per endpoint, with
  paths written using `{placeholders}`. Adding a route without adding a row costs
  nothing; a row whose route no longer exists is a red test, because a declaration
  that outlives its endpoint makes an agent call a URL and read the resulting `404`
  as its own mistake.

`events` and `routes` are filled by the server from the build itself, so they are
correct even if the process was wired with nothing. `tools` is filled by whoever
wired the tools, because enumerating them means building them.

Nothing here starts a process or walks the disk on the request path: the server
carries data the CLI discovered at startup, because the crates that can discover
it are not ones this layer may depend on.

- `GET` only; anything else is `405 method_not_allowed`.
- The `detail` strings are for humans and are not a stable machine interface.
  Machine-readable fields are `name` and `active`; everything else may change.

### 4.13 `GET /api/collaboration/teams.ts` and `GET /api/teams/{board}`

Describes the team boards on **this machine**, not one session. `h-agent team run`
writes a run into `<dataDir>/teams/<slug>-<YYYYMMDD-HHMMSS>/`, and this route is
the browser's window on it. It reads files and starts nothing: no worker process,
no board repair, and no directory created on the request path.

```json
{
  "boards": [
    {
      "board": "release-squad-20261118-002223",
      "team": "release-squad",
      "parallel": 2,
      "createdAt": "2026-11-18T00:22:23Z",
      "tasks": [
        {
          "id": "t1",
          "subject": "Add the teams route",
          "status": "completed",
          "owner": "api-reviewer"
        }
      ],
      "workers": [
        {
          "name": "api-reviewer",
          "ok": true,
          "note": "1 turn(s), session s_abc",
          "events": 2
        }
      ]
    }
  ]
}
```

`GET /api/teams/{board}` returns one of those objects, unwrapped: the same fields,
no `boards` array.

- `board` is the directory name and the key a client asks again with. `team` and
  `createdAt` are read from that name, because `board.json` carries neither: the
  directory is `<slug>-<YYYYMMDD-HHMMSS>`, and `createdAt` is that stamp rendered
  as RFC 3339 in UTC. A directory named otherwise (the `TeamTool` bridge names one
  after its call id) reports its own modification time and says so in
  `diagnostics`.
- `parallel` is how many workers `h-agent team run` allowed at once. Nothing
  persists it — `--max-parallel`, `team.max_parallel` and the default are resolved
  in the CLI and then dropped — so a board written by this build reports `null`
  rather than a number the server would have had to invent. A client must render
  `null` as unknown.
- `tasks` and `workers` are what `board.json` and `workers/<name>.jsonl` hold,
  reduced to what a board view shows. `tasks[].status` is passed through exactly as
  written (`pending`, `in_progress`, `completed`); `tasks[].owner` is `null` for an
  unassigned task.
- `workers[].ok` and `workers[].note` come from the transcript's `worker/end` line,
  and `events` counts the JSON lines in it: two for a worker that finished, one for
  a worker that was still running. A transcript with no end line reports
  `ok: null` — **not** `false` — and says why in `diagnostics`: a worker that has
  not finished has not failed, and a board read mid-run must not make every worker
  look broken. `ok: null` therefore means "this build cannot say", the same
  discipline `parallel` follows above.
- `diagnostics` appears only when something is wrong: a half-written board, an
  unparseable `board.json`, a board version this build does not read, a missing
  `workers/` directory, a line that is not JSON. A healthy board has no such key.
  The strings are for humans and are not a stable machine interface, exactly as
  §4.12 treats `detail`.
- `boards` is newest first, ordered by `createdAt` and then by name, so two runs
  started in the same second still have a stable order.
- A machine that has never run a team has no `<dataDir>/teams/` directory, and the
  answer is `{"boards":[]}`. The route does not create it: a read that made a
  directory would make "has a team run here" unanswerable.
- One junk board never fails the route. A half-written or unreadable directory is
  reported with what is known and a diagnostic, so a single corrupt board cannot
  blind an operator to the other nine.
- `{board}` must be one plain path segment: no `.`, no `..`, no `/` or `\`, no
  leading dot, no `:`. Anything else is `404 not_found` **before** a path is built,
  the same discipline §4.11 applies to an attachment id, so a name cannot become a
  path to the token file next door.
- `404 not_found` — no such board, or a name that is not a plain directory name.
- `GET` only; anything else is `405 method_not_allowed`.
- `500 log_read_failed` — `<dataDir>/teams/` exists but cannot be read at all. One
  bad board is never this.

### 4.14 `GET /api/sessions/{id}/goal`

The goal this session is working toward, folded from the `goal/created`,
`goal/continued` and `goal/ended` records in its log — the same fold
`h-agent goal status` prints. It is a read of the log and nothing else: a goal
that lived in process memory would be a goal a restart loses, which is the
thing a goal exists to survive.

A session that never had a goal:

```json
{"goal": null}
```

A session that has one:

```json
{
  "goal": {
    "id": "g_01jya7c9q3r5t7v9w1x3y5z7",
    "text": "finish the goal route",
    "maxRounds": 10,
    "rounds": 2,
    "status": "active",
    "nextRound": 4
  }
}
```

- `rounds` counts **continuations spent**, not turns. The first turn came with
  `goal/created`, so a goal that has continued twice is on its third turn and
  reports `rounds: 2`. This is the number the log holds, not a human rendering
  of it.
- `maxRounds` is a budget of **turns**, not of continuations: `maxRounds: 2`
  buys the creating turn plus exactly one continuation. `Goal::next_action`
  enforces that boundary (`rounds + 1 >= max_rounds` means stop), and this route
  reports its decision instead of recomputing one.
- `nextRound` is the round the loop would actually open next, and it is present
  only when `next_action` says `Continue`. It is **absent** for every inactive
  goal — `complete`, `blocked`, `cancelled`, `exhausted` — because a round
  number there would promise a round nobody will run.
- `nextRound` is a **round number**, the same numbering `maxRounds`, `rounds`
  and `h-agent goal status` use, in which `goal/created` already spent round 1.
  So the example above (on its third turn) reports `nextRound: 4`, and a goal
  with `rounds: 0` reports `nextRound: 2`. `Goal::next_action` hands back a
  *continuation* index instead — one lower — and this route adds the one back.
  A client that mirrors this field must not also add it: `rounds + 2` is the
  round number, `rounds + 1` is the continuation index, and reporting the
  latter as a round is the off-by-one that makes the browser and
  `h-agent goal status` disagree about the same log.
- It is also **absent for an `active` goal whose budget is spent**: `fold` still
  says `active` because no `goal/ended` has been written yet, while
  `next_action` already says `Stop { Exhausted }`. `status: "active"` with no
  `nextRound` is a real and expected answer; it means "the budget is gone, the
  close has not been written yet". A client must render it as no next round.
  Do not "fix" this by computing `rounds + 1`: with `maxRounds: 2` and one
  continuation spent, `rounds: 1` and no `nextRound` is the truth, and
  `nextRound: 2` is precisely the lie the absent member avoids.
- `status` is one of `active`, `complete`, `blocked`, `cancelled`, `exhausted`,
  spelled as `h_agent_goal::Status::as_str()` spells them.
- The most recent `goal/created` wins. A session that finished one goal and
  started another reports the live one, and a trailing `goal/ended` carrying an
  older `goalId` does not close the new goal.
- A partially unreadable log still answers `200`. `fold` skips every goal record
  it cannot project — no payload, a payload that is not an object, no `goalId`,
  a `goal/ended` whose reason it does not know — and this route skips every line
  that is not a v1 envelope at all, such as a torn tail or a foreign record. The
  answer is the goal those readable records fold to, or `{"goal": null}` when
  none of them names one. It is never a `500`: one bad byte must not blind an
  operator to a goal that is really there.
- A session whose log exists but holds no readable record is `404 not_found`,
  the answer `/api/sessions/{id}` gives it. A missing file, an empty directory
  and a blank log are not three different answers.
- The route creates nothing: no log, no directory, no lock, no store handle.
  Reading a session that does not exist must not bring it into being.
- `404 not_found` — no such session. `405 method_not_allowed` — any method other
  than `GET` or `POST`; the `Allow` header is `GET, POST`. `500 log_read_failed` — the log exists but its bytes could not be
  read; that is not "no such session", because the session may be perfectly fine.
- `h-agent goal status --json` folds the same records but names the id `goalId`
  and carries no `nextRound`. This route is the HTTP shape; a client porting one
  to the other renames the field rather than assuming they are byte-identical.

### 4.15 `GET /api/delivery/presents.ts`

The files the model handed to the operator with the `present` tool. A handoff is
a pointer, not a transfer: the tool copies nothing and puts nothing in the
conversation, it appends one JSON line to `<dataDir>/presented.jsonl`. This route
is the read side of that manifest, and the only reader of it.

```json
{
  "presents": [
    {
      "ts": 1732000000000,
      "path": "agent@127.0.0.1:/workspace/reports/q3.md",
      "size": 17,
      "description": "remote report",
      "remote": { "target": "agent@127.0.0.1", "workspace": "/workspace" }
    },
    {
      "ts": 1731990000000,
      "path": "reports/q3.xlsx",
      "size": 20480,
      "description": "the numbers you asked for"
    }
  ],
  "skipped": 0,
  "truncated": false
}
```

- **Newest first.** The manifest is append-only, so the newest handoff is its
  last line and the first element of `presents`. The route reverses the file
  instead of returning it in the order it was written: an operator opening this
  list wants the file the model just produced at the top, not 200 entries deep.
- One entry carries the manifest's own members, whose shape the tool's writer
  defines: `ts` (unix milliseconds), `path` (an absolute local path, or
  `host:/workspace/...` when the handoff came from `--ssh-fs`), `size` (bytes at
  the time of the handoff), `description` (one line, possibly empty).
- `remote` is present only for a `--ssh-fs` handoff whose manifest line carried
  it: `{ "target": "<user@host>", "workspace": "<absolute remote dir>" }`. It is
  omitted, not `null`, for a local path and for an old manifest line. The browser
  uses the exact `host:/workspace/` prefix to derive the workspace-relative path
  and open the file through the same remote file surface; a malformed or absent
  `remote` leaves the entry as text rather than guessing a host.
- A missing `ts`, `size` or `description` is a default, not damage: `0`, `0`,
  `""`. The same defaults apply to a member of the wrong type and to a negative
  number, and the entry is still returned: a handoff the operator can open is
  worth more than a strict reader. `size` is what the file measured when it was
  presented, not what it measures now, so a since-deleted file still shows up.
- A line that is not a JSON object, or whose `path` is missing or empty, is
  skipped and counted in `skipped`; every readable line is still returned. A bad
  line is never a `500`: the manifest is appended to, so a crash mid-write can
  leave one torn line, and one torn byte must not blind an operator to the other
  handoffs.
- At most 200 entries are returned and at most 8 MiB of manifest is read. When
  either limit cuts the answer short, `truncated` is `true` and the answer is
  still `200`: a partial list plus a flag beats an error that shows nothing. The
  8 MiB window is the file's **tail**, where the newest lines are, and a line cut
  in half at either edge of the window is dropped rather than counted as
  `skipped`, because that cut is the reader's and `truncated` already says so.
- `note` is present only when `truncated` alone would not explain the answer: the
  manifest could not be read, is not a regular file, or was cut by the byte cap
  rather than by the entry count. It is absent otherwise, so the ordinary answer
  is exactly the shape above.
- **The route creates nothing.** Opening the manifest for reading must not create
  the file or the data directory. A missing manifest is
  `{"presents":[],"skipped":0,"truncated":false}` — "nothing has been presented"
  is a fact, not an error, and not a `404`. A `GET` that manufactured the file
  would answer its own question.
- The route answers from the configured data directory only. The
  `<workspace>/.h-agent/presented.jsonl` fallback `present` uses when no data
  directory is configured is a different path, and serving it here would report
  handoffs this host's data directory never recorded.
- `GET` only; anything else is `405 method_not_allowed`.

---

### 4.16 `GET /api/sessions/{id}/subagents`

The children this session delegated to, with the timing each child's own log
records. Two readings are joined: the parent's `subagent/catalog` rows give the
shape, and every child's log gives `settledMs`, `active`, `turns` and
`lastTurnCompleted`. The route recomputes neither — a second owner of the same
number is a number that will disagree later.

```
200 OK
{
  "session": "20261120-143012-ab12cd34",
  "count": 2,
  "subagents": [
    {
      "sessionId": "20261120-143105-0a1b2c3d",
      "name": "agent-1",
      "mode": "one-shot",
      "path": "lead/agent-1",
      "depth": 1,
      "timing": { "settledMs": 4210, "active": false, "turns": 2, "lastTurnCompleted": 1763643003300 },
      "receipt": {
        "answer": "The install section never said which Node version it needs; added.",
        "evidence": [{ "file": "README.md", "line": 42, "note": "install steps" }],
        "tried": ["read README and package.json"],
        "open": ["CI has no Windows matrix"],
        "next": "add the missing CI matrix?"
      },
      "children": []
    },
    {
      "sessionId": "20261120-143140-9f8e7d6c",
      "name": "agent-2",
      "mode": "continuable",
      "path": "lead/agent-2",
      "depth": 1,
      "diagnostic": { "kind": "unavailable", "detail": "…: no session log for this child" },
      "children": []
    }
  ]
}
```

- `count` is the number of rows in the whole tree, not the number of direct
  children: "how many subagents did this session start" is the question a reader
  is actually asking.
- `path` is relative to the root and always starts with `lead`; `depth` counts
  from the root's direct children, which are depth `1`.
- `timing` is absent for a child whose log cannot be folded. Absent is not zero:
  zero would claim the child settled instantly, and a child whose log has no
  closed turn yet has not settled at all.
- `diagnostic` is present when the child exists on the parent's catalog but its
  log could not be read or classified: `corrupt` (bad JSON, a bad envelope, a
  non-dense sequence, a duplicate id), `unsupported` (no `subagent/descriptor` at
  a version this build reads), `unavailable` (no log file at all). **The row
  stays**: dropping it would make a broken child look like a child that never
  existed, which is the one thing an operator must be able to tell apart.
- `receipt` is the handoff receipt the child returned on its last turn — the
  fields the parent decides its next step from: `answer` (the conclusion,
  required), `evidence` (`{file,line,note}` pointers), `tried` (what was
  attempted, so the parent does not re-run a dead end), `open` (what is still
  unsolved), `next` (the suggested next step). It comes only from an
  **accepted** `structured_output` submission: refused ones, ones over 16 KiB,
  and other tools' calls do not count; on a `continuable` child the later
  submission wins. A child that never submitted omits the field rather than
  sending `{}`, which would read as "submitted an empty receipt".
- `name` and `label` are omitted when the parent never assigned them.
- A session with a log but no delegations answers `{"session":…,"count":0,"subagents":[]}`
  with `200`. A session with **no log at all** is `404 no such session`, because
  "this session does not exist" and "this session has no children" are different
  answers and only the caller knows which they asked.
- **The route creates nothing and starts nothing**: no child process, no log, no
  directory. It is a read of files that a run already wrote.
- `GET` only; anything else is `405 method_not_allowed`.

---

### 4.17 `GET /api/sessions/{id}/files`

One directory of the workspace the session was started in. This is what an
editor pane reads to draw a file tree; before it existed, the only way to list a
directory from a browser was to ask the model to run a tool, which costs a turn
and writes a `tool/call` into the log to answer a question the UI could answer
itself.

The workspace is taken from the session's own `session/start` record
(`workspace`, else `cwd`) and from nowhere else: the UI must see exactly the tree
the agent was told it may touch.

An implementation may resolve that workspace through a configured backend
instead of the local filesystem: `h-agent web --ssh-fs` points §4.17–4.20, §4.21
and the terminal at the SSH workspace the model's `fs_*` tools use. The wire
shape is identical; in that mode `session/start.workspace` remains the local
start path (a label, not a promise that the bytes are local), and every path and
symlink rule below is enforced on the backend's tree.

```
200 OK
{ "path": "", "entries": [ { "name": "src", "kind": "dir" }, { "name": "README.md", "kind": "file", "size": 1284 } ] }
```

- `path` in the query is **relative to the workspace**; absent or empty means the
  root. The same value comes back normalised (`"src/main.rs"`, never `"./src"`),
  so a client can key a cache on it.
- `kind` is `"dir"` or `"file"`. Entries that are neither (sockets, pipes, device
  nodes) are omitted rather than mislabelled: an entry that cannot be opened is
  not a file.
- Directories sort before files, then case-insensitively by name. `.git`,
  `target` and `node_modules` are omitted: the first is not source, and the other
  two are build output — listing a 4 GB `target` to find `src` is the wrong trade,
  and every entry costs the reader a line.
- `size` is present for files only.
- Path rules (shared by §4.17–4.20): no leading `/` or `\`, no drive letter or
  `:`, no `..` component, and — after the path exists — it must canonicalise
  inside the workspace, so a symlink out of the tree is refused too. A refused
  path is `400 bad_request`. A path that is well formed but absent is
  `404 not_found`; a file asked for as a directory is `400`.
- **Nothing here writes.** No directory is created, no file touched, no process
  started. Saving an edited buffer is §4.20 (`PUT .../file`), which records a
  `file/write` event — not `tool/call`, because no model is involved in a person
  pressing Ctrl+S.
- A session with no log at all is `404 no such session`; a `workspace` that is no
  longer on disk is `404 not_found` (the tree moved, and saying so beats
  inventing one).
- `GET` only; anything else is `405 method_not_allowed`.

### 4.18 `GET /api/sessions/{id}/file`

One file of that workspace, as text.

```
200 OK
{ "path": "src/main.rs", "size": 13, "text": "fn main() {}\n", "truncated": false, "binary": false, "sha256": "…64 hex…" }
```

- `?path=` is required; a missing or empty one is `400 bad_request`.
- At most 1 MiB of the file is returned. A longer file is cut and
  `"truncated": true` says so — the answer never silently shows part of a file as
  if it were all of it.
- A file that is not UTF-8, or that contains a NUL byte, answers
  `{"text": "", "binary": true}` with the real `size` instead of an error: the
  file exists, and the UI is entitled to be told that rather than told its path
  was wrong.
- `size` is the size on disk, not the size of `text`.
- `sha256` is the digest of the bytes in `text`, and it is the token §4.20 wants
  back on save. It is **empty** when the answer is not the whole file
  (`truncated` or `binary`): a token describing only the first megabyte would
  authorise a save that replaced the rest of a file nobody saw.
- Same path rules and the same 404 shapes as §4.17. A directory asked for as a
  file is `400 bad_request`.

### 4.19 `GET /api/sessions/{id}/diff`

The changes git knows about in that workspace. Without a query it answers one row
per path, with the line counts a review pane needs to decide what to open; with
`?path=` it answers that one file's unified diff, because the question "what
changed" has one more level of detail and splitting it into two routes would let
the list and the detail disagree about which files changed.

```
200 OK
{ "files": [ { "path": "src/main.rs", "status": "modified", "additions": 12, "deletions": 3 } ] }
```

```
200 OK   (GET .../diff?path=src/main.rs)
{ "path": "src/main.rs", "status": "modified", "text": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ …", "truncated": false }
```

- `status` is a git word, not a word of this contract's invention: `modified`,
  `added`, `deleted`, `renamed`, `untracked`, `conflicted`. The single-file form
  adds one more: `unchanged`, for a path whose bytes match what is committed.
- `additions` and `deletions` come from `git diff --numstat` against `HEAD`,
  falling back to the worktree and then the index for a repository with no
  commit. A file git cannot count (`untracked`) reports `0` and `0`.
- `text` is `git diff -U3 --no-color --no-ext-diff` against `HEAD`, falling back
  to `--cached`. Three details are this contract's, and they exist because each
  is a case where the obvious answer is wrong:
  - an **untracked** file has no `git diff` output at all, so the answer is
    synthesised from the file's own bytes with every line prefixed `+`. Without
    this a reviewer of a brand-new file sees an empty pane and concludes nothing
    changed;
  - a **binary** file is described (`Binary file <path> (<n> bytes)`) rather than
    rendered, because a diff of a PNG is a diff of noise;
  - `text` is capped at 1 MiB with `truncated: true`, the same cap and the same
    marker as §4.18.
- A workspace that is not a git repository, or a machine with no `git`, answers
  `{"files": []}` with `200`: "nothing here is versioned" is a fact about the
  tree, not a failure of the request. With `?path=` the same workspace answers
  `{"status": "unchanged", "text": ""}` for an existing file.
- Rows are sorted by path. Hunks are `git diff`'s own format and this contract
  only carries the bytes; it does not reinterpret them.
- Path rules are §4.17's. Same 404 shapes as §4.17. `GET` only.

### 4.20 `PUT /api/sessions/{id}/file`

Save an edited buffer. This is the one route in this contract that changes the
workspace, and it is a **person's** act rather than the model's: no turn is
started, no approval prompt is raised, and no `tool/call` is recorded.

```
PUT /api/sessions/abc/file
{ "path": "src/main.rs", "text": "fn main() {}\n", "expectedSha256": "…64 hex…" }

200 OK
{ "path": "src/main.rs", "bytes": 13, "sha256": "…64 hex…" }
```

- `expectedSha256` is the digest §4.18 handed back with the body. When present
  the file must still hash to it. A mismatch, or a file that has since been
  deleted, is `409 conflict` with nothing written: an editor that opened a file
  ten minutes ago must not silently undo an agent that rewrote it. Omit it to
  create a new file.
- `path` and `text` are required; a body that is not JSON, or a body without
  either, is `400 bad_request`. The path follows §4.17's rules, and every way out
  of the workspace is `400 bad_request`.
- 403 when the server was started without permission to edit the workspace. The
  rule is that a session started `read-only` refuses here for the same reason its
  tools refuse: a UI that can write what the tools cannot would be a quieter,
  wider sandbox.
- 422 for a `text` larger than 1 MiB, and for a save over an existing file larger
  than 1 MiB — the reader only ever had a prefix of that one, so it has no
  authority over the rest.
- 409 for a save that would replace a file whose first block contains a NUL byte.
  A buffer the editor could not render must not replace bytes nobody saw.
- 404 for a missing parent directory: creating a tree from a typo is not what a
  save means.
- On success the bytes are written through a temporary file in the same directory
  and renamed into place, so a reader never observes a half-written file.
- **A refused save appends nothing.** Only a successful one writes a `file/write`
  event (see `events-v1.md` §4.0.10), and it is appended *after* the bytes land: a
  line describing bytes that never landed is worse than a failed save.

### 4.21 `POST /api/sessions/{id}/revert`

Put one file back to the bytes git has committed for it, discarding the
working-tree change. Like §4.20 this is a **person's** act: no turn, no approval
prompt, no `tool/call`.

```
POST /api/sessions/abc/revert
{ "path": "src/main.rs" }

200 OK
{ "path": "src/main.rs", "bytes": 13, "sha256": "…64 hex…" }
```

- It takes no `text` and no `expectedSha256`. The bytes come from git, so there is
  nothing for the caller to send and nothing for it to claim to know.
- 403 when the server was started without permission to edit the workspace, for
  the same reason as §4.20.
- 409 `conflict` when there is no committed version to go back to: an untracked
  file, a file added to the index and never committed, or a workspace that is not
  a repository. **An untracked file is refused, never deleted** — removing a file
  a person created is not going back, it is data loss with a reassuring name.
- 500 `internal` when git refuses, carrying git's own sentence (for instance
  "local changes would be overwritten"). That reason is the only useful thing to
  tell the operator, so it is not thrown away.
- 400 for a missing or blank `path`, and for every way out of the workspace
  (§4.17's rules). `GET` on this path is `405`.
- It restores both the index and the working tree; reverting by half would leave
  the diff list and the disk disagreeing.
- **A refused revert appends nothing.** A successful one writes a single
  `file/revert` event (`events-v1.md` §4.0.11) *after* the bytes land. It is not a
  `file/write`: both move bytes, but "a person typed this" and "a person threw
  their edit away" are different facts, and a reader asking which happened must
  not have to guess.

### 4.22 `GET /api/sessions/{id}/search`

Ask the workspace for the lines that contain a substring.

```
GET /api/sessions/{id}/search?q=needle
GET /api/sessions/{id}/search?q=needle&limit=50
```

```json
{
  "query": "needle",
  "files": 214,
  "truncated": false,
  "hits": [
    { "path": "crates/core/src/contract/event.rs", "line": 124, "column": 9, "text": "pub const FILE_REVERT: EventType = ..." }
  ]
}
```

- `q` is the substring, matched case-insensitively; the answer keeps each line
  **as it is written on disk**, so a reader can paste it back into the file.
- `column` is 1-based and counted in characters, not bytes: a byte offset in a
  file full of CJK would point at the middle of a character.
- `files` is how many files were actually read. It is not decoration: it is what
  lets a reader tell "there is no such line" from "I did not look everywhere".
- `truncated` is `true` when either the match limit or the file limit was
  reached. `hits: []` with `truncated: true` means *not found yet*, not *absent*.
- Binary files (any NUL byte in the first block read) and files larger than
  §4.18's 1 MiB cap are skipped rather than half-searched.
- `.git`, `target` and `node_modules` are not descended into — the same three
  names §4.17 omits, for the same reason: they are not the workspace's source.
- Symlinks are not followed, so a link cannot walk the search out of the
  workspace.
- 400 `bad_request` for a missing or blank `q`. An empty query matches every line
  in every file, which is never what someone typed into a search box; answering
  it would be a slow way of saying "you asked for everything".
- `limit` defaults to 200 and is clamped to 1..=200.
- The workspace comes from `session/start`, exactly as in §4.17.

### 4.23 `GET /api/sessions/{id}/terminal` (WebSocket)

One person at a keyboard, one command line at a time, with stdout and stderr streamed
back as they are produced. It is not a shell: no PTY, no persistent session, no
interactive stdin (see `docs/decisions/14-adr-terminal.md` §6). For the persistent
interactive shell, see §4.100.

```
GET /api/sessions/{id}/terminal
Sec-WebSocket-Protocol: h-agent.v1
```

An upgrade on the same base URL as §4.8, through the *same* handshake function
(`ws_upgrade`): the auth, `Origin`, `X-H-Agent-Protocol` and `Sec-WebSocket-Accept`
checks are written once, so a rule cannot hold on the event socket and be forgotten
on this one. `h-agent.v1` is echoed back when it was offered.

**Client to server — two frames.** `kind` is the discriminator:

```json
{"kind":"run","command":"cargo test -q","cwd":"crates/core"}
{"kind":"cancel"}
```

`cwd` is workspace-relative and optional; absent or empty means the workspace root,
and it goes through the same resolver as §4.17/§4.18 (no `..`, no symlink out). One
`run` at a time: a second one while the first is still running is `denied`, not
queued. A refused frame writes no event at all.

**Server to client — four frames.** Every one carries `"protocol": 1`:

```json
{"kind":"start","protocol":1,"command":"cargo test -q","cwd":"crates/core"}
{"kind":"output","protocol":1,"stream":"stdout","text":"running 12 tests\n"}
{"kind":"exit","protocol":1,"exitCode":0,"durationMs":841,"cancelled":false,"stdoutTail":"…","stderrTail":""}
{"kind":"denied","protocol":1,"reason":"the command is empty"}
```

- `start` is sent **before** the process starts, so a client that never receives it
  knows nothing ran. `exitCode` is `-1` when nothing ran; the reason, when there is
  one, rides on the `terminal/end` event — this frame reports numbers only.
- `output` carries exactly one stream per frame (`stdout` or `stderr`), split on whole
  UTF-8 characters. The bytes a child wrote in the console's own code page (GBK on a
  Chinese Windows, which is what `ping` and `ipconfig` write) are decoded in the runner
  before they reach the frame, so `text` is UTF-8 and the client needs no code-page table;
  the same decoding produces both tails. Each stream is streamed up to **1 MiB**
  (`TERMINAL_STREAM_BUDGET`); past that the bytes are dropped and one note per stream
  is sent instead.
- `exit` ends the run: exit code, duration, whether it was cancelled, and the last
  **4 KiB** of each stream (`TAIL_BYTES`) for a reader who arrives after the live
  output has scrolled away.
- `denied` refuses one frame and leaves the socket usable, so the panel can show the
  reason beside the command it refused. An empty command, a `cwd` that does not exist
  or leaves the workspace, a second `run` while one is in flight, and a command that
  cannot be recorded all arrive here.
- `cancel` ends the run in flight by killing the process tree (`crates/exec`), and
  writes no third event: `terminal/end` records `cancelled: true`. Closing the socket
  cancels the same way — a closed panel must not leave a process nobody can see.
- **403 before the upgrade** when the server was started `read-only`: a session whose
  tools cannot run a command must not offer a surface that can. It is the same cut as
  §4.20's, applied before the session id is looked at, so a read-only server answers
  `403` even for an unknown id.
- Two events, both appended by the server: `terminal/run` before the process starts (a
  command that cannot be recorded is not run), and `terminal/end` when it ends —
  including when the socket has already gone, because a command with no ending is a
  hole in the log. Payloads: `command` and `cwd` on the first; `command`, `cwd`,
  `exitCode`, `durationMs`, `cancelled`, `stdoutTail`, `stderrTail`, and `message`
  when there is one, on the second. These are exactly the rows `events-v1.md`
  §4.0.12 lists — a refused command writes neither.
- **No approval per command, and no deadline.** A person at the keyboard is who an
  approval prompt protects, so asking them to approve their own keystroke buys
  nothing; the cancel frame, or a closed socket, is how a run ends early. The sandbox
  enforcer is installed on every child, which makes this surface *stricter* than the
  `shell` tool beside it, not looser. See `docs/decisions/14-adr-terminal.md` §5.

---
---

### 4.24 `GET /api/workspace/workbenches.ts`

The capability packs this process can run a session under. Process-wide like
§4.12: no session id, and the answer does not depend on one.

```json
{
  "workbenches": [
    {
      "slug": "general",
      "name": "通用",
      "description": "不预设行业的助手。答问题、查资料、读代码、改文件都行，右栏按需打开。",
      "emoji": "🧭",
      "dock": "none",
      "tabs": ["files", "terminal"],
      "tools": ["*"],
      "deny": [],
      "skills": [],
      "experts": [],
      "builtin": true,
      "path": "workbenches/general/WORKBENCH.md"
    }
  ],
  "approvals": ["never", "web", "always"],
  "defaultApprove": "web"
}
```

- One entry per pack, in the order a chooser should show them: the built-in
  five (`general`, `chat`, `coding`, `writing`, `ptc`) first, then whatever a scanned root
  added. A scanned root **overlays by slug**: a user-written `coding` replaces
  the built-in one and does not remove `general`.
- `plugins` lists the preset plugin ids composed by the pack; `ptcRoot` is true
  when one of them requests the PTC root presentation (`ptc-root`). The detail
  shape additionally carries `pluginDetails` (id/name/description/tools/prompt/mode)
  and `resolvedPrompt` (pack body plus plugin prompt sections).
- `dock` is the pane the workbench opens by default (`none`, `files`,
  `terminal`, `manuscript`); `tabs` is the set its dock may show, and it always
  contains `dock` unless `dock` is `none`. Both are declarations for the front
  end, not permissions.
- `tools` and `deny` are what the pack **asks for**, not the effective set. The
  effective set is what this build registered, narrowed by `tools` and then
  reduced by `deny`; a pack naming a tool the build does not provide fails the
  turn instead of quietly offering less (`docs/decisions/15-workbenches.md` §4).
- `model` appears only when the pack names one. `skills` and `experts` are
  declared slugs: this build parses and reports them but does not yet narrow
  the skill roster or the expert roster by them.
- The prompt body is **not** in this answer. It is the system prompt, it is
  assembled per turn, and it is already recorded (clipped at 128 KiB) in
  `session/start.system`. A catalog is what a chooser needs; a second place to
  read a prompt from is one place too many.
- `workbenches: []` means this server offers no pack and refuses every named
  slug. That is the fail-closed default for a caller that never wired the
  catalog, not an empty roster to render.
- `approvals` lists the approval modes a create request may name, narrowest
  first. Empty means this process did not expose the choice; a client must then
  omit `approve` instead of inventing a mode. The list is derived from the
  startup `--approve` cap, so it can contain `never` and `web` but never grant
  `always` to a process started without it.
- `defaultApprove` is the mode a create request that names none runs under. It
  is absent when the process did not record one; the reader must not substitute
  a mode.
- `405 method_not_allowed` for any other method.

### 4.25 `POST /api/sessions/{id}/workbench`

Switch the pack the **next** turn runs under. A turn in flight keeps the tools
and the prompt it started with.

Header: `Idempotency-Key` required, same rule as §4.6.

```json
{"workbench":"writing"}
```

`201` answers with the seq of the appended `workbench/switch`:

```json
{"sessionId":"s_01jya7c9q3r5t7v9w1x3y5z7ab","workbench":"writing","from":"general","seq":18}
```

- The event is appended **before** the response, as
  `{"workbench":…,"from":…,"idempotencyKey":…}`, so the switch survives a
  crash immediately after the answer.
- `from` is the pack in force before this row, or `null` when the log recorded
  none. It is data for a reader: the projection folds `workbench` only, because
  a stored `from` would have to choose which row's `from` to keep.
- A replay of the same `Idempotency-Key` is `200` with the same body and the
  original `seq`; the event is appended once.
- `409 conflict` — a turn is running (with `details: {"workbench":…,"turn":…}`),
  or the session has ended. Switching under a running turn would change the
  registry and the prompt halfway through one turn.
- `422 unprocessable_entity` — `workbench` is empty or whitespace only.
- `400 bad_request` — unknown slug, with `details: {"workbench":…,"known":[…]}`.
  The log must not claim a pack no code can honour, the same rule §4.3 applies
  to `profile`.
- `428 precondition_required` — missing `Idempotency-Key`; `404` for an unknown
  session.
- History is not rewritten: earlier turns keep the pack they ran under, and the
  next turn rebuilds its registry and system prompt from the new pack. In
  `h-agent web` the resident host is cached per session **and per slug**, so a
  switch drops the old host (closing its MCP and plugin children) rather than
  serving the old tool set.
- A pack subtracts tools; it never grants permission. Sandbox and approval move
  only through the permission route (§4.90), which writes both knobs together.

### 4.25.1 `/api/workbenches` — agent definitions

A workbench pack is an agent definition: prompt, tool allow/deny, skills, experts,
MCP scope and optional model override. The catalog at §4.24 is the read-only view a
session chooser needs; these four routes are the editor.

- `GET /api/workbenches` answers `{"workbenches":[…]}` without prompt bodies.
- `GET /api/workbenches/{slug}` answers one `WorkbenchDetail`, including `prompt`.
- `POST /api/workbenches` writes `<root>/<slug>/WORKBENCH.md` and answers `201` with
  the same detail. `PUT /api/workbenches/{slug}` replaces it; the body slug must
  be empty or equal the URL slug (`422` otherwise). `DELETE /api/workbenches/{slug}`
  removes a user pack and answers `200` with `{name, enabled:false, message}`.
- The body is `WorkbenchDraft`: `slug/name/description/emoji/dock/tabs/tools/deny/
  mcp/search/core/skills/experts/model/prompt`. `tools` is required and non-empty;
  `model` is `""` to follow the process. `mcp` is empty/`["*"]` for every server or
  a narrowing list of names.
- A save validates by parsing the generated document before it renames the temp
  file, so a bad draft leaves the old definition intact. Slugs cannot be renamed;
  clone to change identity. Built-in packs have no file and are not deletable.
- A successful save/delete reloads the process's scan set and bumps the capability
  epoch, so the next turn (and next session) can select the definition without
  restarting the host. `WorkbenchDetail.pluginDetails` resolves each composed
  plugin against the plugin catalog: `source` is `builtin`, `process`, `market`,
  `ui` or `missing`; `status` is `ready` or `missing`; external entries also
  carry `version`, `permissions` and `ui`.
- Per-mode plugin configuration is exposed at `GET /api/workbenches/{slug}/plugins` and
  `PUT /api/workbenches/{slug}/plugins`: GET answers `WorkbenchPluginsConfig{slug,path,plugins}`
  (installed status, version, declared/effective permissions, config, env per plugin); PUT takes
  `WorkbenchPluginsDraft{plugins:[{id,config,env,permissions}]}`. Empty entries are dropped, an
  all-empty draft removes that mode's `plugins.json`, and a successful save bumps the capability
  epoch so the next turn picks it up.
- `501` when the process did not wire an editor (a library embedder), `404` for an
  unknown user pack, `422` for a draft the parser refuses.

### 4.25.2 `/api/plugins` — plugin catalog and reload

A plugin is one capability package: a stdio tool runtime (`plugin.json`),
an optional sandboxed UI panel declared via `contributes.ui` (`ui/`), and an
optional prompt section. A mode composes plugins through `plugins:` in its
`WORKBENCH.md`; built-in preset ids and installed external plugin names share the
same namespace.

- `GET /api/plugins` answers `PluginCatalog`:
  `{plugins:[{id,name,source,status,enabled,description,version,tools,permissions,ui,client,path}],errors?,notes?}`.
  `source` is `builtin`, `process`, `market` or `ui`. For `process`/`market`
  entries `enabled` reports membership in `config.json` `plugins.enabled`;
  built-in and UI-only entries are always `true` because they have no global
  process switch. `ui`, when present, is `{entry,title?,revision?}`: `revision`
  is an opaque fingerprint of the files under the panel directory, recomputed
  on every catalog read so the value changes when an asset changes. `client`,
  when present, is `{entry,css?,revision?}` with the same opaque directory
  fingerprint over `client/`; the Web runtime unloads the previous module and
  stylesheet generation and imports the revisioned URLs (`?v=<revision>`) when
  `entry`, `css` or `revision` changes. Old v1 manifests without `revision`
  remain loadable and fall back to the plugin version. The host-side plugin
  call cache is also revision-keyed: replacing a package in place stops the old
  child and starts the new generation on the next `/call` or route request.
  Discovery never starts a plugin process; an external package using a built-in
  id is reported in `errors` and does not shadow the built-in. The catalog never
  carries prompt bodies. While a settings panel iframe is open the client polls
  the catalog at a low rate and reloads the iframe when `ui.revision` changes;
  panel assets are served `Cache-Control: no-store` with a sandbox CSP; native
  client assets are likewise `no-store`, and relative module imports are
  rewritten with the client directory revision so the ESM module graph advances
  together.
- `POST /api/plugins/reload` (same Origin guard as other POST routes) rescans
  the workbench roots, bumps the capability epoch and answers a fresh catalog
  with a `notes` entry. The next turn rebuilds its runtime host, re-discovers
  plugins and re-runs plugin handshakes; no process restart is needed.
- `POST /api/plugins/{name}/enable` and `/disable` (same Origin guard) edit
  `plugins.enabled` in `config.json` under the shared config lock, validate the
  result, preserve unrelated keys and bump the capability epoch. They answer
  `MutationReply` (`{name,enabled,message}`) and never start or stop a process
  synchronously. Built-in modules (`422`), UI-only plugins (`422`) and unknown
  names (`404`) are refused. A plugin that contributes a native host-page UI
  module (`client` in the catalog, from `contributes.client`) requires the
  high-trust opt-in: `POST /enable` must carry the JSON body
  `{trustNativeUi: true}` (the body is optional for every other plugin), or it
  answers `422` explaining that native UI runs in the host page realm without
  an iframe sandbox. Disabling never requires the flag. A mode's explicit
  `plugins:` entries remain authoritative and still load even when they are not
  globally enabled.
- `POST /api/plugins/{name}/remove` (same Origin guard) uninstalls a `process`
  or `market` package and answers `MutationReply`
  (`{name,enabled:false,message}`). A `process` package is deleted only when
  its catalog directory resolves to a regular directory directly under the
  plugin root; a `market` bundle is deleted through the market command, so a
  modified or extra file still refuses the uninstall (`409`). A cached plugin
  host is dropped, the name is cleared from `plugins.enabled`, the pack set is
  rescanned and the capability epoch is bumped, so the next turn stops seeing
  the plugin. Built-in modules (`422`), UI-only panels (`422`), unknown names
  (`404`) and path-like names (`422`) are refused. Skills, experts and MCP
  servers imported alongside a plugin live in their own stores and are left in
  place.
- `POST /api/plugins/import` (same Origin guard, JSON body
  `{path, name?, force?, dryRun?, trustNativeUi?}`) runs the same importer as
  `h-agent plugin import` (the path may be a plugin directory, a local
  `.tar` / `.tar.gz` / `.tgz` archive, or a remote npm/git/tarball URL spec;
  remote specs are fetched and verified during import) and answers `PluginImportReply`
  (`{name,version,description,pluginDir,dryRun,partial,nativeUi,permissions,files,filesTruncated,prompts,promptsTruncated,skills,experts,mcpServers,warnings,skipped,compatibility}`).
  `permissions` lists the normalized permission declarations generated into the
  staged plugin manifest (for example `read_prompt`, `filesystem`, `network`), so
  a client can show them before a real import. `files` is the sorted list of
  package files that will be copied into the plugin directory (`.git` excluded,
  capped at 500; `filesTruncated` is true when the cap was hit). `prompts` holds
  bounded previews of prompt-bearing assets (`{kind,name,source,text,truncated}`
  with `kind` one of `context`, `skill`, `command`, `expert`, `source` either a
  relative package path or `generated`, at most 12 entries and 4000 characters
  each); `promptsTruncated` is true when any preview was clipped or omitted.
  `nativeUi` reports whether the package contributes a native same-origin UI
  module (`contributes.client`, including the generated adapter for DSH client
  bundles). Such modules run inside the host page with built-in UI privileges,
  not in an iframe sandbox: a real import refuses one (`422`) unless the body
  carries `trustNativeUi: true`; `dryRun: true` reports `nativeUi` without
  writing and without requiring trust, so a client can ask for explicit
  confirmation first.
  `compatibility` is `{level,evidence,gaps,versionSource,partial}`: `level` is
  `native`, `declarative`, `compatible`, `subset` or `reference`; `evidence`
  lists the matched layout/manifest/runtime markers; `gaps` lists capabilities
  not migrated or only partially supported (for example a DSH/Cordis runtime
  subset where unknown services degrade to inert proxies, or a mixed bundle
  whose declarative part is native while its runtime part stays a subset); and
  `versionSource` names the manifest that supplied the version (or the default
  when none was declared).
  `dryRun: true` writes nothing and is used to inspect a package before
  installing it; a real import rescans the pack set, drops a cached host for the
  same name and bumps the capability epoch. Importing over an existing package
  without `force` answers `409`; an empty path answers `422`.
- `POST /api/plugins/{name}/update` (same Origin guard, optional JSON body
  `{trustNativeUi?}`) re-imports an imported `process` package with
  `force: true` from the source directory, archive, or remote spec recorded in
  its `.h-agent-import.json`, drops the cached host, rescans packs, bumps the
  capability epoch and answers `PluginUpdateReply`
  (`{name,version,description,partial,nativeUi,warnings,compatibility}`).
  Updating to a package with native UI requires `trustNativeUi: true`, the same
  high-trust confirmation as import and enable. Packages without an import
  record — hand-built packages, market bundles and built-ins — are refused
  (`422`); unknown names answer `404`.
- `POST /api/plugins/{name}/call` (same Origin guard) runs one tool on behalf of
  that plugin's own UI panel. The body is `{tool,arguments}` and the reply is
  `{output,isError}` — the plugin's `tools/call` result. Only `process`/`market`
  plugins are callable; built-in modules, UI-only plugins (`422`) and unknown
  names (`404`) are refused. The control layer reuses one host per plugin while
  its installed directory revision is unchanged and injects `plugin-data/<name>`;
  it starts the child on first use, and an in-place update replaces the previous
  generation on the next call. Tool failures
  stay `isError:true`; startup or transport failures answer `500`. The settings
  panel forwards this route over a restricted `postMessage` bridge, and the
  sandboxed iframe may only call its own plugin.
- Web hosts also compare a capability-file fingerprint (mode files, plugin
  manifests and assets, UI panels, skill files) on every turn, so files written
  directly by the creator take effect on the next turn without calling reload.
- Naming a plugin in a mode makes it required for that mode: a missing or broken
  plugin refuses to build (`requires plugin "<name>"`). Its tools register as
  `<plugin>.<tool>` and join an explicit tool allow list; `deny` still wins.
- `501` when the process wired no admin control.

### 4.26 `POST /api/sessions/{id}/fork`

Copy the parent log through a completed-turn boundary into a new session. The
parent is not modified; the child is a real, replayable log whose `session/start`
records `forkedFrom`, `forkedAtSeq` and `forkedAt`.

```json
{"atSeq":35}
```

`atSeq` is optional and defaults to `0`: cut after the last completed turn.
`201` answers with the new session summary and its last seq, the same shape as
`POST /api/sessions`:

```json
{"session":{"id":"8b771c84321f284a713839f8a85a33f3","lastSeq":35,"turns":2,"status":"idle","workspace":"…","model":"…"},"lastSeq":35}
```

- The cut must be exactly a `turn/end` seq (or `0`); a missing seq is
  `400 bad_request "session: fork point is not a seq in the parent log"`, and a
  seq inside a turn is `400 "session: fork point falls inside a turn"`.
- `404` when the parent log is absent; `400` when the parent has no completed
  turn (`session: fork needs a completed turn to cut at`).
- No `Idempotency-Key`: the route mints a new child id per call. A retried
  button press creates a second child; the UI disables while a fork is in flight.
- `prepare_post` still applies: loopback `Origin` must match the serving port,
  and a JSON body must be `application/json`.

### 4.27 `POST /api/sessions/{id}/command`

Records a slash command the surface accepted, as `command/run` (events-v1 §4.0.16).
It is not `/messages`: a command is an act by the person that never reaches the model.

```json
{"command": "/goal ship the login fix"}
```

`201` with `{sessionId, command, seq}`. `422` for a command this build does not know —
the route stores vocabulary, not arbitrary text, so a client cannot write whatever it
likes into the log. Requires `Idempotency-Key` (428 when absent); a replay of the same
key answers `200` from the row it already wrote.

### 4.28 `POST /api/sessions/{id}/rename`

Gives the session a name the operator chose, as `session/renamed` (events-v1 §4.0.18).
The title is **derived** from the log (§3.4), so a rename cannot edit the row that named
the session; it appends one, and the fold prefers the last.

```json
{"title": "把登录页的报错改成中文"}
```

`201` with `{sessionId, title, seq}`, where `title` is **as it will be folded** — clipped
to 60 characters by the server — so a client that sent 200 characters learns which 60
were kept. `422` for an empty or whitespace-only title, with nothing appended. Requires
`Idempotency-Key`; a replay answers `200` with the title the first call recorded.

A rename is a label, not a turn: it is accepted while a turn runs and after the session
ended, because neither is what it describes.

### 4.28.1 `POST /api/sessions/{id}/title`

Asks the model for a fresh session title from every human prompt so far (plus the
latest assistant answer), as a new `session/titled` row with a higher `revision`
(events-v1 §4.0.28). The body is empty or `{}`; the answer is `200` with
`{sessionId, title, seq}`. A session whose operator renamed it answers `409 conflict`
(a rename always outranks generated titles, so there is nothing to regenerate), and a
session with no human prompt answers `409 conflict` as well; provider or log failures
answer `502`. This route appends no `approval/decision` and needs no `Idempotency-Key`.

### 4.29 `POST /api/sessions/{id}/archive`

Declares that the session starts no new work, as `session/archived` (events-v1 §4.0).

```json
{"reason": "moved to the new branch"}
```

`reason` is optional; when empty no `reason` member is written at all. `201` with
`{sessionId, archived, seq}` when a row was appended, `200` with the same shape when the
session was **already** archived — a second row would only make the fold do more work for
the same answer.

Archiving is a declaration, not a lifecycle event: the session stays readable, **stays in
`GET /api/sessions`** with `archived: true`, and a running turn keeps its approval and its
cancel token. Stopping a turn is `/cancel`, a different verb with its own record.

### 4.30 `POST /api/sessions/{id}/delete`

Removes the session log from disk. This is the only destructive route, and it is narrow
on purpose:

- **It removes the log and nothing else.** Attachment bodies live in
  `<dataDir>/blobs/<random name>` and are not owned by a session; names are random rather
  than content hashes, so two sessions can hold the same body under different names.
  Deleting a session's blobs would need a reference count this tree does not keep.
- **It does not cascade to child sessions.** The only parent link is the `parent` member
  of a child's `session/start`; a child is a session of its own with its own log.
- **A missing log is `404`**, not a silent success: a delete that answers `200` for an id
  that never existed teaches a client its typos worked.

`200` with `{sessionId, deleted: true}`. No index is purged here — this crate does not
link `h-agent-store`, and the list route folds the logs it finds on disk. A caller that
keeps its own index must rebuild it.

### 4.31 `GET /api/delivery/schedules.ts`

The scheduled tasks this machine holds, and the next instant each rule produces.
It answers from `<dataDir>/schedule/` — **singular**, matching what
`h-agent schedule` writes; a plural path would read a directory nobody writes and
answer an empty list that looks correct.

```json
{
  "tasks": [
    {
      "id": "t_01jya7c9q3r5t7v9w1x3y5z7",
      "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
      "prompt": "check the overnight logs",
      "target": "s_01jya7c9q3r5t7v9w1x3y5z7",
      "createdMs": 1794700000000,
      "startMs": 1794700000000,
      "lastRunMs": null,
      "runs": 0,
      "nextMs": 1794787200000,
      "paused": false,
      "runRequestedMs": null
    }
  ],
  "path": "…/schedule/tasks.json",
  "diagnostics": []
}
```

- `target` is the session a firing continues; `null` means a fresh session per
  occurrence, the same distinction `h-agent schedule add` makes without
  `--target`.
- `nextMs` is `null` when the rule has no further occurrence. That is a fact
  about the rule, not an error; `diagnostics` carries a sentence naming the task
  so the row is not silently mistaken for "not due yet".
- `diagnostics` also carries the lines this build could not parse, so a broken
  entry is visible rather than silently absent.
- `paused` is the operator's pause bit; a paused task is skipped by the tick
  until it is resumed. `runRequestedMs` is a queued manual run, or `null` when
  none is owed.
- The read creates nothing: a missing registry is `{"tasks":[], …}` with `200`,
  not a file opened for append.
- There is no route that **starts a turn**: a GET that opens one is a scheduler
  nobody asked for. `POST …/run` only queues a request, and firing still belongs
  to `h-agent schedule run` or an external timer.

### 4.32 `GET /api/memory`

The live memory entries for one scope, folded from `<dataDir>/memory/memory.jsonl` — an
append-only store of its own, because memory is **cross-session** and cannot live in any
one session log (a session log is deleted with its session; memory must outlive it).

Query: `scope` (`global`, `project`, or `session`; **default `global`**), and `workspace`
(required in meaning when `scope=project`; for `scope=session` it carries the session id,
and a blank one is `422`). There is deliberately no "all" scope: a query with no
qualifier has no honest answer, and guessing one shows another workspace's notes.

```json
{"entries": [{"v": 1, "seq": 8, "id": "…", "ts": 1794787200000, "scope": "project", "workspace": "E:/work/alpha", "text": "…", "sourceSession": "20261213-090000-abcd", "confidence": 80}], "path": "…/memory/memory.jsonl"}
```

Entries are ordered by `seq`, not `ts`. A forgotten id does not appear. Workspace
comparison is normalised (a Windows extended-length prefix and a trailing separator name
the same directory) so one project does not split in two.

An entry may also carry `sourceSession` (the session that first wrote it) and
`confidence` (`0`–`100`, integer, the writer's own certainty). Both are optional; a
missing one is unknown provenance, never an inferred value. Repeating a fact keeps the
first writer's provenance rather than overwriting it.

An entry may also carry `kind`: `"todo"` marks an explicitly unfinished item that a later
session should pick up; ordinary facts omit the field (absent means `fact`). It is written
by the model tool, automatic extraction and `POST /api/memory`, returned as-is by
`GET /api/memory` and `GET /api/memory/history`, and repeating a live text keeps the first
writer's kind.

An entry may also carry `supersedes`: the id of the entry it replaced. A write whose
comparison key is the same as a live entry, or is contained by it, is an upsert and appends
nothing. A more specific text, a high-overlap paraphrase, or the same frame with one changed
value is a conflict: the route appends the new entry (with `supersedes`) and then appends a
forget row for the old id. This is a lexical comparison, not an embedding model; facts with
no shared words remain separate.

An entry written with `ttlSeconds` also carries `expiresAt` (Unix milliseconds). Once
`expiresAt <= now`, the entry is no longer live: `GET /api/memory` omits it, model-side
`recall` and the system prompt do not inject it, `forget` answers `404`, and the history
review lists it as `expired` with `expiredAt`. The original row stays on disk for
explainability, and the same text can be remembered again with a new id.

### 4.33 `POST /api/memory`

Appends one entry. `422` for blank `text`, for `scope=project` with no `workspace`, and for
`scope=session` with no session id in `workspace`; in every case **nothing is written**, so a
rejected request leaves no evidence in the log.

```json
{"scope": "project", "workspace": "E:/work/alpha", "text": "先读 AGENTS.md 再改文件", "sourceSession": "20261213-090000-abcd", "confidence": 80}
```

`sourceSession` and `confidence` are optional; `confidence` outside `0`–`100` is
`422` and writes nothing. Optional `kind` is `fact` (default) or `todo`; any other value
is `422` and writes nothing. The stored row echoes whichever provenance was supplied.
Optional `ttlSeconds` (`1`–`31536000`) is converted on write to `expiresAt`
(`ts + ttlSeconds * 1000`); `0`, more than one year, or overflow is `422` and writes
nothing. A TTL only applies when a new row is actually appended: repeating a live entry
returns the existing row and its original `expiresAt`.

`201` with the stored row (including its assigned `seq`). Repeating a live text in the
same scope and workspace is an upsert: the `201` body is the existing row and **no second
line is appended**. After a `forget`, the same text can be remembered again and gets a new
id and `seq`. Forgetting is a separate route that appends a row of its own; nothing here
rewrites an existing line. A conflict writes two rows (new entry, then forget old) and the
returned row names the replaced id in `supersedes`.

### 4.34 `POST /api/memory/forget`

Appends `{"forget": "<entry id>"}`. The entry leaves the fold; **the line that recorded
it stays**, because rewriting the file would let one crash take every memory with it and
would make "what was line N" unanswerable.

```json
{"id": "4fdeef9b8dae37fb0106e60598029c4b"}
```

`200` when the row was appended. `404` for an id that is not live — forgetting something
that is not there is a caller mistake, not a no-op worth hiding; an already expired entry
also answers `404`.

### 4.35 `POST /api/memory/compact`

Folds the live entries in one scope and appends a `forget` row for each entry that
duplicates a newer or more detailed entry. It never rewrites a line: the original rows
stay, and the fold simply stops returning them.

Request: `{"scope": "global", "workspace": "", "dryRun": false}`. `scope` is required
here, unlike the read route whose default is `global`, because a write with no scope has
no honest target. `workspace` is required when `scope=project`; a missing one is `422`
and **nothing is written**. `dryRun` defaults to `false`; `true` returns the plan and
leaves the file byte-for-byte unchanged.

```json
{"dryRun": false, "considered": 3, "kept": 2, "forgotten": [{"id": "old", "seq": 1, "text": "…", "keptId": "new", "keptSeq": 2, "keptText": "…"}], "path": "…/memory/memory.jsonl"}
```

The newest live entry wins, except when it is a shorter version of an older entry: the
more detailed older entry is kept and the terse newer one is retired. Entries in different
scopes or workspaces are never compared. `considered` counts live entries in scope;
`kept` counts what remains after the plan; `forgotten` is ordered by `seq`. Running it
again after a successful pass finds no duplicates and appends nothing.

### 4.36 `GET /api/sessions/{id}/todos`

The plan the session is working to, folded from its own log. `todo_write` is
**stateless**: it writes nothing of its own, the complete list travels in the call's
arguments, and every call replaces the previous one. So the newest call that has a
readable list *is* the plan, and the log is the only place it exists — a plan held in
process memory would be a plan a restart loses.

A session that never called `todo_write`:

```json
{"todos": [], "updatedAtSeq": 0}
```

That is a fact, not a `404`. Only a missing log is a `404` (and an unreadable
one is a `500`, never an empty list).

A session with a plan:

```json
{"todos": [{"text": "read the log", "status": "completed"}, {"text": "write the route", "status": "in_progress"}], "updatedAtSeq": 12}
```

- `status` is one of `pending`, `in_progress`, `completed`.
- `updatedAtSeq` is the `seq` of the `tool/call` the list came from, so a
  client can tell two plans apart without comparing text. It is a **sequence number**,
  not a timestamp: `ts` is a wall clock and orders nothing.
- **The newest readable call wins**, and a call the tool turned down is skipped. A
  refused call still writes a `tool/result` with `ok: false`; its
  arguments are the *request* that was rejected, so showing them as the current plan
  would claim the agent is following steps it never accepted. A call with no result at
  all is **not** skipped: it has not been refused, it is the plan being written now.
- An entry that is not `{text, status}` with a known status is dropped, not
  guessed at. A call whose items are all unreadable is treated as having no list.
- A partially unreadable log still answers `200`: a torn line or an unknown event
  type is data that is skipped (events-v1 rule 2). A record whose `v` this build does
  not read refuses the whole file and answers `500 log_read_failed`.

### 4.37 `GET /api/sessions/{id}/activity`

Every tool call in the session's log, with the outcome the log records. A
`tool/call` pairs with a `tool/result` by `callId`; the pair is what
makes a call's outcome knowable, and a call without one is left as it is.

```json
{"calls": [{"callId": "call_01", "tool": "fs.read", "state": "ok", "turn": 3, "seq": 42}]}
```

- `state` has exactly three values: `ok` (a result with `ok: true`),
  `error` (a result with `ok: false`, or one this build cannot read), and
  `running` (**no matching result**).
- `running` therefore means *the log records no conclusion*. It covers both a call
  still executing and a process that died in the middle of one. Reporting either as a
  success is a claim the log does not make, so a caller that needs certainty must treat
  `running` as unknown, not as fine.
- `turn` is the turn the call belongs to (0 when the record carries no turn), and
  `seq` is the `tool/call`'s own sequence number — the sort key.
- Query: `limit` (default **100**, capped at **500**). Non-positive or non-numeric
  is `400 bad_request`, not a silent fallback to the default.
- Ordered by `seq` **descending**: newest first. The cut happens after the sort,
  so `?limit=10` is always the ten newest calls.
- There is no duration member: `tool/result` carries no timing, and a number
  invented here would be indistinguishable from one measured.
- A `tool/result` with no matching `tool/call` is ignored rather than
  turned into a call: a result names an outcome for something, and inventing the
  something is worse than leaving the line out.

### 4.38 `GET /api/search`

Find the messages mentioning a substring in **every** session log on this machine.

```
GET /api/search?q=login
GET /api/search?q=login&limit=50
```

```json
{
  "query": "登录",
  "sessions": 12,
  "truncated": false,
  "hits": [
    { "sessionId": "s_…", "title": "把登录页的报错改成中文", "seq": 42,
      "type": "user/message", "snippet": "…把登录页的报错改成中文…", "turn": 1 }
  ]
}
```

- Only `user/message` and `assistant/message` records are searched; the text is that
  record's `text` payload member. Every other type is data this route does not look at,
  and an unknown type is never an error (events-v1 §2).
- `q` is matched case-insensitively. `400 bad_request` for a missing or blank `q`: an
  empty query matches every message in every log, which is never what someone typed
  into a search box — answering it would be a slow way of saying "you asked for
  everything". The same rule as §4.22.
- `sessions` is how many session logs were actually read, not how many exist on the
  machine. Without it `hits: []` cannot be told apart from "I did not look".
- `truncated` is `true` when the `limit` was reached. `hits: []` with `truncated: true`
  means *not found yet*, not *absent*.
- `limit` defaults to 20 and is clamped to 1..=100.
- `seq` is the record's own sequence number inside its log, so a client can read the
  surrounding context back with `GET /api/sessions/{id}/events`.
- `snippet` is the matched text with about 40 characters either side, cut on character
  boundaries and with `…` where it was truncated; whitespace is flattened so a hit
  renders as one row. `title` is the folded session title (§4.2), and an empty string
  means the log carries no name — a client falls back to `sessionId`, it does not
  invent a label.
- Ordering is **time, not relevance**: newest session first (a session log is
  append-only, so its file's modification time is the moment of its last record), then
  `seq` order inside one session. Relevance would need a ranking function whose score a
  reader cannot check against the log; `seq` points at a real line.
- A session log that cannot be read is reported, not fatal: `diagnostics` carries one
  line per unreadable file, and the other sessions still answer. A log whose records
  carry an **unknown version** is refused for that version and reported the same way —
  this build does not guess at a format it does not know. Only when **every** log
  failed is the answer `500 log_read_failed`: an empty list there would claim "no such
  message" about logs this build never read.
- Read-only. It appends no event, creates no directory, builds no index and starts no
  process, so it answers on a brand-new empty data dir — that answer is `hits: []` with
  `sessions: 0`.
- This is not §4.22 with the session dropped: §4.22 searches the **files** in one
  session's workspace, this searches the **transcripts** of every session on the
  machine. Neither can answer the other's question.

### 4.39 `POST /api/sessions/{id}/goal`

Record a goal at the end of the session log, as `goal/created`, and answer
`201` with the fold §4.14 would return after the append.

```json
{"text": "finish the console", "maxRounds": 10}
```

- `text` is required non-blank UTF-8 and is trimmed; blank is `422
  unprocessable_entity`, and a body whose shape does not carry `text` is `400
  bad_request`. `maxRounds` may be omitted and defaults to
  `h_agent_goal::DEFAULT_MAX_ROUNDS` (10); `0` is `422`, because a goal that can
  never run is not a budget.
- The check for an existing `active` goal and the append run under one session
  lock. Two concurrent starts therefore cannot both write `goal/created`; the
  second answers `409 conflict` with `this session already pursues an active
  goal`.
- The response is the log's fold, not a view built from the request. `goal.id`
  is the id the appended event carries; `status` is `active`, `rounds` is `0`
  and `nextRound` is `2` for a fresh goal.
- This records the goal; it does **not** open a turn. The next round still
  comes from an operator message or the CLI's goal loop, so a browser tab
  cannot spend model credit just by saving a form.
- `404 not_found` for an unknown session, `500 log_read_failed` when the log
  cannot be read, `500 internal` when the append fails. `405
  method_not_allowed` carries `Allow: GET, POST` on this path.

### 4.40 `POST /api/sessions/{id}/goal/end`

Close the active goal, as `goal/ended`, and answer `200` with the fold after
the append. The goal is no longer active and carries no `nextRound`.

```json
{"reason": "blocked", "note": "waiting on a token"}
```

- `reason` is one of `complete`, `blocked`, `cancelled`. `exhausted` is the
  turn loop's own budget decision and is refused here with `422`: an operator
  cannot spend a budget the loop has not spent.
- `note` is optional; it is trimmed, an all-whitespace note is omitted, and a
  note over the server's text limit is `400 bad_request`.
- No active goal is `409 conflict` (`this session has no active goal to
  end`); a second end is therefore refused rather than appending a duplicate.
- `404 not_found` for an unknown session, `500 log_read_failed` /
  `500 internal` for read and append failures. `405 method_not_allowed` with
  `Allow: POST`.

### 4.41 `POST /api/delivery/schedules.ts`

Add one task and answer `201` with the same full report §4.31 produces after
the write.

```json
{"rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "check the overnight logs", "target": "s_…", "startMs": 1794700000000}
```

- `rule` and `prompt` are required and trimmed. `startMs` is DTSTART in epoch
  milliseconds; omitted means "now, on the minute", the anchor the CLI chooses
  without `--start`. `target` omitted or blank means a fresh session per
  occurrence.
- The rule is parsed **before** the registry is touched. A rule the engine
  cannot fire, a blank `rule`/`prompt`, or a negative `startMs` is `422
  unprocessable_entity` and leaves no `tasks.json` behind.
- A registry that refuses the write is `409 conflict` when the registry says
  so and `500 internal` when it could not be read or written; neither is
  reported as an empty list.
- This writes the registry; it does not fire the task. Firing still belongs to
  `h-agent schedule run` or an external timer.

### 4.42 `DELETE /api/schedules/{id}`

Remove one task by id and answer `200` with the report after the removal. An
unknown or blank id is `404 not_found`: a stale tab must not be told its
removal worked. A registry that cannot be read or written is `500 internal`.
`405 method_not_allowed` carries `Allow: DELETE, PATCH`.

### 4.43 `GET /api/sessions/{id}/inbox`

The two durable input queues of one session, folded from its `agent/inbox`
rows by the same fold the turn loop uses. A queued message is already in the
log; this route never starts a turn and never writes a row.

```json
{"nextTurn": [{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "text": "run the tests again", "source": "web", "at": 1764716000000}], "nextStep": [], "lastSeq": 17, "paused": false}
```

- `nextTurn` is delivered as the prompt of a fresh turn after the current one;
  `nextStep` is delivered before the next model call. Both arrays are always
  present. An empty array is the fact "nothing is pending", not a `404`.
- A message is **pending** only until a turn claims it. Once claimed it is gone
  from this projection; the transcript still has the resulting `user/message`.
- `id` is opaque; it is the member `POST …/inbox/cancel` accepts and the row
  `POST …/inbox/move` targets. `text` is the queued prompt as written.
- `source` says where the prompt came from (`web`, `subagent`, `cli`, ...).
  `at` is when it entered the queue, milliseconds since the Unix epoch, copied
  from the row's `agent/inbox` envelope. Both are **omitted** for a row written
  before the field existed: the server does not guess "user" or invent 1970.
  A move keeps both values, so reordering does not rewrite arrival history.
- `lastSeq` is the session's last log sequence this snapshot was folded through.
  It orders snapshots; it is not a timestamp.
- `paused` is `true` when both queues are paused. A paused queue still lists
  every pending message; the turn loop just does not claim them.
- A missing log is `404 not_found`; a log whose bytes or version cannot be read
  is `500 log_read_failed`, never an empty queue.

### 4.44 `POST /api/sessions/{id}/inbox/cancel`

Remove one still-pending message by id. The request body:

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20"}
```

A successful cancel appends exactly one `agent/inbox` splice that removes that
row, then answers `200`:

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "cancelled": true, "seq": 18}
```

- `seq` is the appended row's sequence number, so a client can wait for it on
  the stream before re-reading the queue.
- An unknown or already-claimed id is `404 not_found`, and nothing is appended.
  The route never turns a bad id into a queue-wide clear: deleting messages the
  caller did not name is worse than refusing.
- A blank or missing `id` is `422 unprocessable_entity`. A non-`POST` is `405`
  with `Allow: POST`.
- The fold and the append run under the session write lock, so two concurrent
  cancels cannot both address the same pre-splice index.

### 4.45 `GET /api/providers/providers.ts`

The model line this process **started with**, plus the credential source and the
built-in catalogue. It is a process fact, not a session fact, and it is a
snapshot: a later edit to `config.json` is not reflected until the process is
restarted.

```json
{
  "available": true,
  "provider": "anthropic",
  "account": "work",
  "accountSeparated": true,
  "label": "Claude subscription",
  "model": "claude-sonnet-4",
  "api": "anthropic",
  "endpoint": "api.anthropic.com",
  "auth": "oauth",
  "credential": "token-file",
  "contextWindowTokens": 200000,
  "maxOutputTokens": 8192,
  "fallback": [
    {
      "name": "backup",
      "provider": "openai",
      "model": "gpt-backup",
      "endpoint": "api.openai.com",
      "auth": "api-key",
      "credential": "environment"
    }
  ],
  "lines": [
    {
      "id": "anthropic",
      "label": "Claude subscription",
      "api": "anthropic",
      "endpoint": "api.anthropic.com",
      "auth": "oauth",
      "active": true,
      "accounts": [
        {"id": "", "label": "默认", "active": false},
        {"id": "work", "label": "work", "active": true}
      ]
    }
  ],
  "note": "snapshot from process start; edit config.json and restart to change"
}
```

- `available:false` means this server was embedded without a provider snapshot.
  The route still answers `200`: "I cannot describe my line" is a fact, not a
  missing endpoint. In that case `provider`, `account`, `label`, `model`, `api`,
  `endpoint`, `auth` and `credential` are empty, `accountSeparated` is `false`,
  and both arrays are empty.
- `account` is the active account inside the active line; empty is the historical
  default account. `accountSeparated:false` means `oauth.tokenFile` is an explicit
  single-file override, so accounts share one file and the write routes refuse a
  non-empty account.
- Each `lines[]` entry lists `accounts[]` that have a readable, non-empty token.
  `id` is the file suffix (empty for the default), `label` is display-only, and
  `active` marks the account this process started with. Discovery never returns a
  token, and a file whose recorded `preset` names another line is not listed.
- `credential` names **where** a credential was found: `token-file`,
  `environment`, `missing`, or `inherited` for a fallback route that reuses the
  primary. `token-file` is reported only when the stored token's `preset` names
  the active line; an empty, unreadable or foreign file is `missing`. It never
  contains a key, a token, a token path or an environment variable name.
- `endpoint` is the authority only. Empty means the environment or a
  short-lived token decides the host (GitHub Copilot, WorkBuddy).
- `lines` is the built-in subscription catalogue in catalogue order; `active`
  marks the line this process started with. A provider that is not in the
  catalogue still appears in `provider`/`label`; a client must not assume every
  configured id has a catalogue row.
- `fallback` is ordered. `auth:"primary"` means the route reuses the primary
  credential; `auth:"api-key"` means it names its own environment variable, and
  `credential` says whether that variable was present. The variable name is not
  published by this route.
- `contextWindowTokens` and `maxOutputTokens` echo `config.context`; zero means
  unknown / provider default.
- A non-`GET` is `405` with `Allow: GET`. The answer is assembled by the CLI from
  `config.json`, the subscription catalogue and the token file; the HTTP crate
  never reads any of them.

### 4.46 `POST /api/providers/select`

Switches `config.json` to a built-in line that **already has a credential**. The
credential check is part of the route: a line whose token file records another
preset is refused rather than handed the old bearer.

Request:

```json
{"provider": "glm-coding-plan", "account": "work", "model": "glm-5"}
```

`account` may be absent or empty for the default account; a non-empty value must
be 1–32 ASCII letters, digits, `_` or `-`. `model` may be absent or empty; an
empty value keeps the configured model. A successful `200` is:

```json
{
  "provider": "glm-coding-plan",
  "account": "work",
  "label": "GLM Coding Plan",
  "model": "glm-5",
  "restartRequired": true,
  "message": "written; restart h-agent web to use this line"
}
```

- `provider` must be a built-in catalogue id. An unknown id is
  `400 bad_request`; a custom gateway is not switchable through this route.
- No credential for that line/account, or a token whose `preset` names a different
  line, is `409 conflict`. The message tells the operator to log in or write a key;
  neither a token nor a key is included.
- The route patches only `provider`, `account`, `model` when non-empty, `baseUrl`
  (cleared to let the line's endpoint win) and `oauth.preset` (plus removing OAuth
  fields that belonged to the old preset). Unknown JSON members are preserved.
  The temporary file is validated by the same loader the next process uses, and a
  backup is written before the replace.
- An explicit `oauth.tokenFile` cannot be combined with a non-empty account; the
  route answers `400 bad_request` before touching a credential file.
- The check is repeated when a request reads the token: `Runtime::access_token`
  compares the token's `preset` with the configured line and refuses a mismatch.
  A concurrent config/token replacement therefore fails closed instead of
  sending the old bearer to the new host.
- `restartRequired` is always `true`: the running client was built at startup.
- A non-`POST` is `405` with `Allow: POST`; a missing body is `422`.

### 4.47 `POST /api/providers/key`

Stores an API key for one API-key line and switches to it. The key is
request-only.

```json
{"provider": "glm-coding-plan-key", "account": "work", "key": "…", "model": "glm-5"}
```

- `account` may be absent or empty for the default account. The shape rules and
  the mutual exclusion with `oauth.tokenFile` are the same as §4.46.
- A successful `200` has the same shape as §4.46, including the account. The
  response never contains the key, a prefix of it, or the token path.
- `provider` must be an API-key line; an OAuth line is `409 conflict`. An empty
  key, a key longer than 16 KiB, or a key containing control characters is
  `400 bad_request`.
- The key is written to the protected token file with the line's `preset`, then
  `config.json` is patched. If the config write fails after the token write, the
  error says the key was stored but the config was not updated.
- Each built-in line and account has its own protected token file. Writing a key
  updates only that line/account; switching back reuses the stored key or token
  without a new login. An explicit `oauth.tokenFile` is a single-file override and
  does not get this per-account separation.
- A non-`POST` is `405` with `Allow: POST`.

### 4.48 `POST /api/providers/oauth`

Starts a browser login on a background thread and returns a handle to poll. The
request is `{"provider": "anthropic", "account": "work"}`; `account` may be absent
or empty for the default account. A successful start is `202`:

```json
{"id": "12345-1", "provider": "anthropic", "account": "work", "state": "starting"}
```

- Only a browser-login line is accepted. An API-key line is `409 conflict`.
- A second login for the same provider and account while one is `starting` or
  `waiting` is also `409 conflict`; different accounts may log in concurrently.
- The thread prints the authorization URL and, for device flows, a user code;
  the status route exposes those. The token itself is saved only after the
  provider authorizes, and `config.json` is written only after the token save.
- If the operator switches line or account before completion, the late token is
  refused instead of silently repointing the config.
- If the process exits while a login is waiting, the handle is gone; start a new
  login. Nothing about the pending login is written to the session log.

### 4.49 `GET /api/providers/oauth/{id}`

Returns the polled state; never a token.

```json
{
  "id": "12345-1",
  "provider": "anthropic",
  "account": "work",
  "state": "waiting",
  "url": "https://claude.ai/oauth/authorize?...",
  "code": "",
  "message": "waiting for browser authorization"
}
```

- `state` is `starting`, `waiting`, `done` or `failed`.
- `url` and `code` are empty until the provider's flow has printed them. They
  are instructions for the operator, not credentials.
- A successful login ends in `done` with a message saying a restart is required.
  A failed login ends in `failed`; the message is the provider-facing reason,
  with no token.
- An unknown or expired id is `404 not_found`. A non-`GET` is `405` with
  `Allow: GET`.

### Provider write availability

The write routes exist in every build. A server embedded without the CLI's
provider owner answers `501 not_implemented` with
`error.code: "not_implemented"`; it never pretends to have written a file. When
the owner is present, every write requires the same loopback `Origin`,
`Authorization`, `X-H-Agent-Protocol` and `Content-Type: application/json` checks
as the other POST routes.

### 4.50 `GET` / `POST` `/api/sessions/{id}/worktrees`

`GET` lists the git worktrees rooted at the session's workspace plus the
harness-owned root `<dataDir>/worktrees`:

```json
{
  "worktrees": [
    {"name": "turn-1", "path": "C:/work/.h-agent/worktrees/turn-1", "branch": "turn-1", "managed": false}
  ],
  "root": "C:/work/.h-agent/worktrees",
  "diagnostics": []
}
```

`POST` takes `{"action": "create|remove|merge|reclaim", "name": "turn-2"}`.
The workspace is always read from the session log's `session/start`; the body
cannot name another directory. `name` is one argv element, not shell text.

- A read-only server answers `403 forbidden` for `POST` but still lists.
- An unknown or missing action, or a missing name, is `422 unprocessable`.
- A server embedded without the CLI's maintenance owner answers `501
  not_implemented`; it does not return an empty list that would read as "none".
- A non-`GET`/`POST` is `405` with `Allow: GET, POST`.
- The route never creates `.h-agent/worktrees` just to answer a read. A missing
  root is an empty list.

### 4.51 `GET /api/sessions/{id}/checkpoints`

Lists the file-level snapshots under `<workspace>/.h-agent/checkpoints`, newest
first:

```json
{
  "checkpoints": [
    {"id": "0123456789abcdef0123456789abcdef", "createdAt": 1794873600000, "reason": "edit", "source": "fs_edit", "files": 1, "bytes": 12}
  ],
  "path": "C:/work/.h-agent/checkpoints",
  "diagnostics": []
}
```

A missing checkpoint directory is an empty list. A directory that exists but
cannot be read is a diagnostic, because "no snapshots" and "snapshots I cannot
see" are different facts.

### 4.52 `POST /api/sessions/{id}/checkpoints/{checkpointId}/restore`

Restores every captured file and removes files that did not exist when the
checkpoint was taken. The response is the tool's report, not a claim that the
whole restore worked:

```json
{
  "restored": ["src/main.rs"],
  "removed": [],
  "partial": false,
  "failed": null,
  "checkpoints": {"checkpoints": [], "path": "C:/work/.h-agent/checkpoints", "diagnostics": []}
}
```

`partial: true` means at least one path failed; `failed` names it. The route
obeys the same permission, loopback `Origin`, protocol and JSON `Content-Type`
checks as the other write routes.

### 4.53 `DELETE /api/sessions/{id}/checkpoints/{checkpointId}`

Discards the snapshot and returns the remaining list in the same shape as
`GET /checkpoints`. The id is a path segment, never a filesystem path; an
unknown id is `404 not_found`. A non-`DELETE` is `405` with `Allow: DELETE`.

### 4.54 `PATCH /api/schedules/{id}`

Change one stored task and answer `200` with the same full report §4.31
produces after the write.

```json
{"rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "check the logs", "startMs": 1794700000000, "paused": true}
```

- Every member is optional; absent means "leave it alone". An empty object is
  `422 unprocessable_entity` rather than an unchanged report.
- `rule` is parsed before anything is saved; a rule the engine cannot fire, a
  blank `rule`/`prompt`, or a negative `startMs` is `422` and the stored task is
  left exactly as it was.
- `paused` is stored with the task. The tick skips a paused task, but its rule,
  history and next occurrence stay readable.
- The id, `createdMs`, `lastRunMs` and `runs` are not editable: they are
  identity and evidence, not fields of the plan.
- An unknown or blank id is `404 not_found`. A non-`PATCH` is `405` with
  `Allow: DELETE, PATCH` on `/api/schedules/{id}`.

### 4.55 `POST /api/schedules/{id}/run`

Queue one manual delivery and answer `200` with the full report. The route does
**not** open a turn: it writes `runRequestedMs` on the task, and the next
`h-agent schedule run` tick delivers it even when the rule is not due or the task
is paused. `mark_run` clears the request and increments `runs`; the schedule
itself is not otherwise rewritten. An unknown id is `404 not_found`.

### 4.56 `POST /api/sessions/{id}/inbox/move`

Move one still-pending message to another position inside its current queue, or
into the other queue when `toQueue` is present. The request body:

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toIndex": 0}
```

Add `"toQueue": "nextStep"` (or `"nextTurn"`) to move to that queue instead:

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toQueue": "nextStep", "toIndex": 1}
```

A same-queue move appends exactly one `agent/inbox` splice, replacing the span
between the old and new index with the same messages in the new order. A
cross-queue move appends two rows in order: remove the message from its current
queue with `outcome:"canceled"`, then insert the same `Msg` (same `id`, `text`,
`source`, `at`, `plan` and `attachments`) into the destination queue. Either
answers `200`:

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toIndex": 0, "seq": 19}
```

- `toIndex` is zero-based. Without `toQueue`, or when `toQueue` names the
  message's current queue, it is relative to that queue and must be below its
  length and differ from the current index. With `toQueue` naming the other
  queue it is an insertion point from `0` through the destination length, so
  the end and an empty destination are valid. Moving changes **when** the model
  sees the message: `nextTurn` opens a later turn, `nextStep` is delivered before
  the next model call.
- An unknown or already-claimed id is `404 not_found`. A same-queue index at or
  past its length or equal to the current index is `422 unprocessable_entity`.
  A cross-queue index past the destination length is also `422`. A `toQueue`
  other than `nextTurn` or `nextStep` is `400 bad_request`. A refused move
  appends no row.
- A blank or missing `id` is `422 unprocessable_entity`. A non-`POST` is `405`
  with `Allow: POST`.
- The fold, the destination check and every append run under the session write
  lock, so a concurrent claim cannot make the splice address the wrong index.
  `seq` is the last appended row (the cross-queue insert) and is greater than the
  prior log sequence.

### 4.57 `POST /api/sessions/{id}/inbox/pause`

Pause or resume delivery for **both** queues. The request body:

```json
{"paused": true}
```

A successful change appends exactly one `agent/inbox` control row and answers
`200`:

```json
{"paused": true, "seq": 19}
```

- The pause is a log row, not an in-memory flag: another process reading the
  same session sees it, and a restart cannot lose it. An older reader that does
  not know the row skips it instead of inventing a message.
- A paused queue keeps every pending message in `GET …/inbox`, including
  `paused: true`. It stops the **next claim**, which covers both `kick` and the
  in-turn `nextStep` injection. It never cancels a turn already running.
- When the queue is already in the requested state the route appends nothing
  and answers `{"paused": <requested>, "seq": 0}`. The log never assigns `0`,
  so `seq: 0` means "no row was written".
- A blank body is `422 unprocessable_entity`; a missing or non-boolean `paused`
  is `400 bad_request`. An unknown session is `404 not_found`. A refused request
  appends no row. A non-`POST` is `405` with `Allow: POST`.
- The fold, the state check and the append run under the session write lock, so
  two clients toggling at once cannot write two contradictory rows for one
  observed state.

### 4.58 `GET /api/sessions/{id}/delivery`

The last verification and pull-request reports the CLI recorded for this
session. `h-agent verify --session <id>` writes
`<dataDir>/reports/sessions/<id>/verify.json`; `h-agent pr --session <id>` writes
`pr.json` beside it. Both files are wrappers: `{"version":1,"recordedAt":<ms>,
"report":{…}}`.

The route reads those two files and starts nothing. `200` answers
`{"session":…}` plus `"verify"` and/or `"pullRequest"` when a file exists. A
session that never ran either command omits both fields; it is not an error. A
missing session log is `404`. A wrapper at a version this build does not know,
or a file that is not JSON, is `500 log_read_failed` with the version in the
message — never an empty panel.

### 4.59 `POST /api/collaboration/teams.ts`

Dispatch one roster team on a fresh board. Body:
`{"team":"<slug>","maxParallel":2}`; `maxParallel` is optional and must be at
least 1. `202` answers `{"team","board","pid","log"}` after the CLI process has
started, not when the team finishes. The board then appears under
`<dataDir>/teams/<board>` and in `GET /api/collaboration/teams.ts`.

The slug is one path segment of lowercase letters, digits, `-` and `_`; an
empty, uppercase, dotted or separated slug is `422`. A server built without a
process runner answers `501 not_implemented`. It never creates the board before
the process does: a name in the answer is a promise that the process was
started, not that a worker succeeded.

### 4.60 `POST /api/teams/{board}/stop`

Stop a team this server process started. `200` answers
`{"board":…,"stopped":true}`. `404` means the board name is not one segment.
`409` means the board already finished, or this process did not start it —
guessing a pid from a directory name could kill a stranger. `501` means the
server has no process runner. The route kills the CLI process; the worker
transcripts and `board.json` stay on disk as the record of what ran.

### 4.61 `POST /api/sessions/{id}/subagents/{child}/prompt`

Append one turn to an existing **continuable** child. Body: `{"text":"…"}`, at
most 16 KiB after trimming and not empty. `202` answers
`{"child":…,"accepted":true}` once `h-agent subagent prompt` has been started;
the model's answer belongs to the child log and is read through
`GET …/subagents`. The parent/child relation comes from the parent's own
`subagent/catalog` rows, never from the caller.

`404` means the session or the child is unknown to this parent. `409` means the
child is `one-shot`. `422` means the text is missing, empty or too long. `501`
means the server has no process runner. A second prompt is another process; the
route does not hold the HTTP request open, and its outcome appears in the child
log rather than in this response.

### 4.62 `POST /api/sessions/{id}/subagents/{child}/interrupt`

Write `<dataDir>/sessions/<child>.cancel`, the marker the runner polls at its
next cancel check. `200` answers `{"child":…,"requested":true}`. The relation is
checked against the parent's catalog first; an unrelated id is `404`. The marker
is transport, not policy: an operator may interrupt any descendant, and the
route never kills the server or the parent. A write failure is `500`.

### 4.63 `GET /api/teams/roster`

The roster the CLI reads: `{"roots":[…],"teams":[{"slug","name","description","members"}]}`.
`roots` are display-only scan directories; the browser never resolves them or
writes through them. The route starts no process and creates no directory. A
server with no CLI answers `501 not_implemented`; a roster scan that fails is
`500 internal` rather than an empty list, because "I could not read the
roster" and "the roster is empty" are different facts. An empty `teams` list is
a valid answer.

### 4.64 `GET /api/teams/{board}/log`

The stdout/stderr of one `h-agent team run`, read from
`<dataDir>/reports/teams/<board>.log`. `200` answers
`{"board":…,"log":"…","truncated":false}`; at most 1 MiB is returned, and a
larger file sets `truncated:true` while still answering `200`. `404` means the
board name is not one path segment or no log exists for it. The log is the
process's own record, not the board's task table: a log can exist while the
board never appeared, and the UI must show that rather than infer success.

### 4.65 `POST /api/providers/probe`

Requests one minimal model call on a line and answers with what happened. The
body is optional: `{"provider":…,"account":…,"model":…}`, each field defaulting
to the current line, its current account and the configured model. A named
provider must be the current line or one of the built-in subscription lines;
an unknown one is `400 bad_request`. The probe clears fallback routes for this
one request, so a healthy backup cannot hide a broken primary.

The status is the *endpoint's* result, not the route's: a 401, a timeout or a
DNS failure is still `200` with `ok:false`, `status` equal to the upstream HTTP
status (zero when no response arrived), and a short fixed `message`. `200`
with `ok:true` means a real response came back; it does not mean the answer was
useful. The reply is `{"ok","provider","account","model","status","latencyMs",
"message"}` and never includes a token, a key, an endpoint credential or the
upstream response body. A server with no CLI admin answers `501
not_implemented`.

### 4.66 `POST /api/teams/{board}/retry`

Run the same roster team into an **existing** board. Body:
`{"team":"<slug>","maxParallel":2}`; `maxParallel` is optional. `202` answers
`{"team","board","pid","log"}` after the CLI process starts. The board is not
recreated: workers whose task row is already `completed` are skipped, and
`pending` or `failed` rows are claimed again. A message written into the
worker's inbox is the caller's job, not this route's.

The server starts every dispatched or retried team with a 300000 ms task lease
(`--lease-ms 300000`). The runner renews live claims every `lease / 3`; if the
runner crashes or the machine restarts, a later retry first recovers expired
claims back to `pending` (or `failed` when the attempt budget is spent) before
claiming. Claims written without a lease are never recovered automatically and
still need `POST /api/teams/{board}/tasks/{id}/reopen`.

`404` means the board name is not one segment or the board has no
`board.json`. `422` means the slug or `maxParallel` is invalid. `501` means the
server has no process runner. A second retry while one is running is not
serialised by this route; the CLI's claim is what prevents two workers from
owning the same row.

### 4.67 `GET /api/sessions/{id}/usage`

Folds the token counters the upstream actually reported.
`200` answers `{"session","model","turns","reportedMessages","inputTokens",
"outputTokens","cacheReadTokens","cacheWriteTokens","contextTokens",
"compactions","pricedMessages","unpricedMessages",("costUsd")}`. `turns` counts
`turn/start` rows; `reportedMessages` counts assistant messages that carried a
`usage` object at all. The four token totals are summed only from those objects.
`contextTokens` is the input plus output of the **last** reported message, not a
sum. `compactions` counts `compaction/end` rows.

`costUsd` appears only when the server has a price table configured. The price
table is the same one `h-agent cost` uses: the environment variables
`H_AGENT_PRICE_INPUT_PER_M`, `H_AGENT_PRICE_OUTPUT_PER_M` and
`H_AGENT_PRICE_CACHED_PER_M` (USD per million tokens). When a message carries
`uncachedInputTokens`, input is billed from that value, `cacheWriteTokens` uses
the input rate and `cacheReadTokens` uses the cached rate; without a cache split
`inputTokens` is billed at the input rate and cache read/write are not billed.
With pricing enabled every assistant message that has tokens is priced (missing
rates count as 0); with no rate configured `pricedMessages` is 0,
`unpricedMessages` counts token-bearing messages, and `costUsd` is absent — the
server never invents a dollar figure. When `reportedMessages` is zero every
token field is zero because nothing was reported, and the UI must say
"unknown", not "$0". `404` means the session log does not exist; an unreadable
log is `500`.

### 4.68 `POST /api/sessions/{id}/pr/publish`

Start `h-agent pr --publish` for one session. Body:
`{"repo":"owner/name","base":"main","token":"…","title":"…","draft":false}`.
`repo`, `base` and a non-empty `token` are required; `title` and `draft` are
optional. `202` answers `{"session","accepted":true,"log"}` once the writer
process has started, not when GitHub answers. The log is
`<dataDir>/reports/pull-requests/<session>.log`.

The token travels on the child's **stdin**, never in argv, an environment
variable, the log or the reply. The route does not echo it, and a failure after
spawn belongs to the log. `404` means the session is unknown, `422` means a
required field is empty, `501` means the server has no process runner.

### 4.69 `POST /api/sessions/{id}/subagents`

Start one conversational child and record it in the parent's catalog. Body:
`{"prompt":"…","label":"…","mode":"continuable","tools":["read-only"],"brief":{…}}`;
`prompt` is required and `label`, `mode`, `tools` and `brief` are optional. `mode`
is `one-shot` (the default when omitted) or `continuable`, and a value outside
those two is `422`. `tools` is an array of builtin tool names or a preset:
`read-only` (the default when omitted: `fs_read`, `fs_glob`, `fs_grep`,
`repo_map`, `read_pdf`, `read_image`, `office_read`, `data_inspect`, `data_query`), `none` or an empty array
(no tools), `all` (every builtin tool this machine can build — writes and
commands included). An unknown name or `all` mixed with other names is `422`
before any process starts. `brief` has the same shape as the `subagent` tool's
handoff sheet (`goal`/`context`/`files`/`constraints`/`avoid`/`done`, unknown
keys `422`); a non-empty one is rendered under the first prompt by
`subagent start --brief`. `202` answers
`{"session","child","name","accepted":true,"log"}`. The **server**
chooses the child id and the next `agent-N` name, writes the
`subagent/catalog` row into the parent log, and only then starts
`h-agent subagent start --mode … --tools <spec> --brief <json> --workspace <workspace>`.
The child runs inside the server's own `--workspace`: read-only by default, so
it can list the directory, read files and cite real files in its receipt, and
cannot write, execute or delegate further; `--receipt` still makes it submit
the handoff receipt through `structured_output`.

The mode and the tools are the caller's real choices. A `continuable` child
leaves its log open at every `turn/end`, so a later `…/prompt` can append
another turn after an interruption, a crash or a spent token budget; a
`one-shot` child writes `session/end` and cannot be resumed (the prompt route
answers `409` for it). The catalog row records the same mode the process was
started with, so the two can never disagree.

`404` means the parent session is unknown, `422` means the prompt is empty, the
mode is unknown, a tool name is unknown or the brief has a bad field, and `501`
means the server has no process runner. A catalog row can exist before the
child's own log does; the tree shows the row with empty timing rather than
pretending the child finished.

### 4.70 `GET /api/providers/models`

The models this **workspace** has actually used, not a vendor catalog.
`200` answers `{"configured","models":[{"model","sessions"}],"scanned",
"unreadable","truncated","note"}`. The route reads up to 500 session logs, only
their first 20 lines, and counts `session/start.payload.model` occurrences by
distinct session. `configured` is the model in the current config, which may
never have run.

`scanned` is how many logs were opened, `unreadable` how many were skipped, and
`truncated` says the 500-log budget was hit. `models` is sorted by session count
descending. A machine with no sessions answers an empty list with a note — that
is a fact, not an error. The route makes no network call and never claims to
list what a provider offers.

### 4.71 `GET /api/skills`, `GET /api/skills/{name}` and `PUT /api/skills`

The skills the CLI scanner and the disabled-file scan can see. `GET /api/skills`
answers `{"roots":[…],"skills":[{"name","description","root","dir","path",
"enabled"}],"warnings":[…],"skipped":[…]}`. `warnings` are scanner diagnostics
for the root set (for example a root that does not exist yet); `skipped` are
entries the scanner refused, with its reason. Both are data: one bad directory
does not turn the roster into a failure. An enabled skill's `path` is
`SKILL.md`; a disabled one's is `SKILL.md.disabled`. `description` is read from
the frontmatter of whichever file backs the entry, so a disabled skill still
shows its description.

`GET /api/skills/{name}` reads one skill body for the inline editor and answers
`{"name","description","body","root","dir","path","enabled","advanced"}`.
`body` is the markdown after the frontmatter, without the fences. `advanced`
carries `argumentHint`, `userInvocable`, `disableModelInvocation`, `context`,
`paths`, `allowedTools`, `license` and `compatibility`; absent keys are an
empty string, an empty array or `null`, and `null` differs from an explicit
`false`. Unknown frontmatter fields are not in this object but stay on disk.
The list route does not carry bodies, so one response never contains every
skill's scripts.

`PUT /api/skills` replaces the scan roots. Body `{"roots":["D:\\skills",
"~/shared-skills"]}`; only absolute paths or paths starting with `~` are accepted,
and empty entries, control characters and duplicates are refused. An empty array
removes `skills.roots` and returns to `<dataDir>/skills`. `200` answers the roster
already rescanned with the new roots; `422` means an invalid path. A server with no
CLI answers `501 not_implemented`; a scanner failure is `500`, not an empty roster.

### 4.71a `POST /api/skills`

Create a skill directory and write `SKILL.md` under one configured scan root.
Body `{"name":"review-notes","description":"Review changes",
"body":"# Notes","root":"D:\\skills"}`. `name` uses lowercase letters, digits
and hyphens, up to 64 characters; `description` is required; `body` may be
omitted and gets a minimal placeholder; an omitted `root` uses the first root,
and an explicit one must exactly match a current root. `201` answers
`{"name","enabled":true,"message"}`.

The directory name is the identity, so an existing directory is `409`. The new
entry is rescanned; if the scanner rejects it (usually malformed frontmatter),
the directory is removed and the route fails rather than leaving half an entry.
No configured root is `422`; no CLI is `501`.

### 4.71b `DELETE /api/skills/{name}` and `POST /api/skills/{name}/open`

`DELETE` removes the whole skill directory, including scripts and resources.
The server takes `dir` and `root` from the scan result, canonicalises both, and
deletes only when `dir` is a real descendant of `root`; the root itself, an
out-of-tree path and a symlink pointing outside the root are refused. `200`
answers `{"name","enabled":false,"message"}`; no such skill is `404`; a refused
path is `422`. This is a local delete with no undo, so the browser confirms
first.

`POST /api/skills/{name}/open` asks the desktop file manager to open a skill.
Body `{"target":"file"}` or `{"target":"folder"}`. The server accepts only those
two values and resolves the path from the scan result; the caller never sends a
path. A file opens in the system editor/default program, a directory in the file
manager. `200` answers `{"name","target","path","opened":true,"message"}`;
no such skill is `404`, a bad target or out-of-root path is `422`, and a failed
desktop-shell spawn is `500`.

### 4.72 `POST /api/skills/install`

Copy one local directory into the **first** configured skill root. Body:
`{"from":"D:\\skills\\mine","rename":"mine","force":false}`; `from` is required,
`rename` defaults to the source directory name, and an existing target is
refused unless `force:true`. `201` answers `{"name","enabled":true,"message"}`.

The copy is accepted only if `h_agent_skill::scan` then sees the skill; otherwise
the new directory is removed and the route fails. The name may not contain a
path separator. `422` means the source is missing, has no `SKILL.md`, or the
name is invalid; `409` means the target exists; `501` means no CLI.

### 4.73 `POST /api/skills/{name}/enable` and `POST /api/skills/{name}/disable`; `PUT /api/skills/{name}`

Rename `SKILL.md` to `SKILL.md.disabled` (disable) or back (enable). `200`
answers `{"name","enabled","message"}`. Nothing is deleted, and an existing
destination file is never overwritten: that case is `409`. `404` means no
enabled skill (disable) or no disabled copy (enable) has that name. A save
drops the hosting Web runner's resident tool registry on the next turn; a turn
already running keeps the tools it started with.

`PUT` saves one skill. Body `{"description":"…","body":"…","newName":"new-name",
"advanced":{…}}`; `body` may be omitted to keep the current body, an empty
`newName` keeps the current name, and an omitted `advanced` keeps the existing
optional frontmatter fields. A supplied `advanced` object replaces the eight
common fields: an empty string, an empty array or `null` removes the key, while
an explicit `false` writes a boolean. A name change moves the skill directory
and updates the frontmatter `name` together, which is the identity rule shared
by the scanner and mainstream Agent Skills implementations. An existing target
directory is `409`; an empty name, more than 64 characters, uppercase letters,
underscores or another invalid character is `422`. Unknown frontmatter fields,
the body, the BOM and the CRLF/LF style are preserved. A disabled skill is
edited in `SKILL.md.disabled` and stays disabled. The written file is re-read
and re-scanned; if the scanner no longer accepts it, the original file and
directory are restored and the route fails. `404` means no such skill; `501`
means no CLI. A successful save invalidates resident Web hosts on the next turn.

### 4.74 `GET /api/mcp`

The configured MCP servers, disabled ones included. `200` answers
`{"servers":[{"name","transport","command","url","env","headers","timeoutMs",
"allowedTools","deniedTools","oauth","enabled","complete","problem"}]}`. `env` is a
list of `K=V` strings; `headers` is a string map; `timeoutMs` is `0` when the
package default is used. `allowedTools` limits the bridge to those remote tool
names (empty allows every advertised tool), and `deniedTools` always hides a
name even when it is also allowed; matching is against the server's own
`tools/list` name.
`oauth:true` only means the entry has an `oauth` section; it does not mean a
token is stored. `complete` is **configuration completeness** (a command or a
URL exists), not connection state; `probe` answers the real state. `problem`
comes from the config validator; a disabled entry is still validated as data
and is not reported as a startup problem. A server with no CLI answers `501`;
an unreadable config is `500`.

### 4.74a `POST /api/mcp/{name}/probe`

Really connect once: `dial` → `initialize` → `tools/list` → `close`. An empty
JSON object is enough. `200` answers `{"name","ok","status","serverName",
"serverVersion","error","tools":[{"name","description","allowed"}],"elapsedMs"}`.
`status` is `connected`, `disabled`, `unconfigured`, `unauthorized` or `error`;
only `connected` has `ok:true`, and `tools` is what the server actually
advertised. `tools[].allowed` is `false` when this entry's allow/deny lists hide
the tool, so the operator can see what a rule filters. Each real probe appends
one record to the persistent connection log. A disabled entry starts no process and answers `disabled` directly.
A failed stdio spawn, a refused HTTP handshake, or an `initialize`/`tools/list`
error keeps the original `error` text. With `timeoutMs:0` the MCP package
default of 60 seconds bounds each call. Probing changes no configuration and
caches nothing. No such entry is `404`; no CLI is `501`.

### 4.74b `GET /api/mcp/{name}/oauth` and OAuth login/logout

`GET` reads the token file, never plaintext in `config.json`. `200` answers
`{"name","configured","authorized","expiresAt","tokenPath","error"}`.
`configured:false` means the entry has no `oauth` section; `authorized:true`
means the token file has a non-empty access token; `expiresAt` is Unix
seconds, `0` meaning the server did not say. The token itself is never
returned. `POST /api/mcp/{name}/oauth/login` starts the browser authorization
flow on a background thread and immediately answers
`202 {"name","enabled":true,"message"}`; the browser polls the status
afterwards. `POST /api/mcp/{name}/oauth/logout` deletes the token file and
answers the same status shape; no token is also `200`. No such server is
`404`; no `oauth` section is `422`; no CLI is `501`.

### 4.74c `GET /api/mcp/log`

Recent MCP connection attempts, newest first. `200` answers
`{"entries":[{"at","server","transport","source","status","ok","toolCount",
"hiddenTools","error"}]}`. `source` is `runtime` for a session wiring attempt or
`probe` for a real probe; `status` is `connected`, `dial_failed`,
`initialize_failed`, `tools_failed`, `headers_failed` or `unauthorized`.
`toolCount` is what the server advertised and `hiddenTools` how many the
allow/deny lists filtered out. The log lives at
`<dataDir>/mcp/connections.jsonl`, keeps at most 200 records, and never contains
OAuth tokens, header values or environment variables. `limit` query parameter
defaults to 50 and is clamped to 200; `limit=0` returns every retained record.

### 4.75 `POST /api/mcp/install`

Add one server entry to `config.json`. Body:
`{"name":"fetch","transport":"stdio","command":["npx","-y","fetch"],
"url":"","env":["K=V"],"headers":{"X-Key":"…"},"timeoutMs":30000,
"allowedTools":["fetch"],"deniedTools":["delete"]}`. `name` and either a command
or a URL are required; the tool lists are optional. `201` answers
`{"name","enabled":true,"message"}`.

The write is serialised by `config.json.lock`, validates the whole config before
replacing it, and keeps a `.json.bak`. A duplicate name is `409`; an incomplete
entry is `422`. A failure leaves the old file in place.

### 4.75a `GET /api/mcp/import` and `POST /api/mcp/import`

`GET` scans five local user configurations: Codex
(`$CODEX_HOME/config.toml` or `~/.codex/config.toml`), Claude Code
(`$CLAUDE_CONFIG_DIR/.claude.json` or `~/.claude.json`, user and project
scopes), Kimi Code (`$KIMI_CODE_HOME/mcp.json` or `~/.kimi-code/mcp.json`),
ZCode (`~/.zcode/cli/config.json`) and Antigravity
(`~/.gemini/config/mcp_config.json`). `200` answers
`{"sources":[{"kind","label","path","state","error","servers":[{"id","name","project","transport","command","url","disabled","blocked","reason"}]}]}`.
`kind` is `codex`, `claude-code`, `kimi-code`, `zcode` or `antigravity`;
`state` is `missing`, `unreadable` or `read`. Only the server name, transport,
command line or URL are returned. Environment variables, headers, tokens and
OAuth settings are never read into the response, and a syntax error echoes no
file contents.

Entries that need semantics H-Agent does not model — a project scope or `cwd`,
a non-local executor/environment, a `${...}` template, an unsupported transport
or a malformed name — stay listed with `blocked:true` and a `reason`. Disabled
source entries are listed with `disabled:true`.

`POST` body: `{"from":"claude-code","ids":["claude-code:0:docs"]}`. Only the
listed candidates are written, together under the `config.json` lock and full
config validation. `201` answers
`{"imported":["docs"],"skipped":[{"name":"…","reason":"…"}],"message":"…"}`.
Entries blocked, disabled or no longer present in the source are reported in
`skipped`, as are names that already exist in `config.json` or repeat earlier
in the selection. `422` answers an empty source, an empty selection or an
unknown source kind; `501` means no CLI. A missing or unreadable source file is
reported by the CLI adapter as an error and leaves `config.json` untouched.

### 4.76 `POST /api/mcp/{name}/enable` and `POST /api/mcp/{name}/disable`; `PUT /api/mcp/{name}`

Set `disabled` on one entry. `200` answers `{"name","enabled","message"}`.
Nothing else in the entry changes, and no process is started or killed: a
running session keeps the servers it connected to at start. `404` means no such
entry; `501` means no CLI. The write path is the same lock-and-validate as
install.

`PUT` replaces the editable fields of one entry: `transport`, `command`, `url`,
`env`, `headers`, `timeoutMs`, `allowedTools` and `deniedTools`. Duplicate or
empty tool names and names in both lists are rejected as `422`. The path name is the current identity; a
`name` in the body is overwritten by it. A non-empty `newName` moves the entry
key after checking that no other server owns it; a conflict is `409`. An empty
command plus an empty URL is `422`. `disabled` and `oauth` are preserved, so
saving a command cannot silently drop an authorization. The same lock,
whole-config validation and `.json.bak` as install apply; `404` means no such
entry; `501` means no CLI.

### 4.77 `POST /api/mcp/{name}/remove`

Delete one server entry from `config.json`. `200` answers
`{"name","enabled":false,"message"}`. This edits configuration, not the
provider's data; it does not uninstall a package or delete a token file.
`404` means no such entry; `501` means no CLI. A failed validation leaves the
old file in place.

### 4.78 `GET /api/github/credential`

Whether one GitHub token is saved, without returning it. `200` answers
`{"available":true,"saved":true,"backend":"windows-credential-manager","note":"…"}`.
`available:false` means this build has no system credential store (non-Windows
today) and `note` says so; it is not an empty token. `saved:false` means the
store exists and holds no `agent:github:token` entry. A server with no CLI
answers `501`; a read failure is `500`, not `saved:false`.

### 4.79 `POST /api/github/credential`

Save or replace the token. Body: `{"token":"ghp_…"}`. A token is 20–4096
printable ASCII characters with no whitespace or control characters; anything
else is `422` and leaves the old token untouched. `200` answers the same status
shape as §4.78 with `saved:true`.

The token is written to the operating system's credential store (Windows
Credential Manager under the current Windows account in this build), never to
`config.json`, argv or a log. The response never contains it. `501` means no CLI.

### 4.80 `DELETE /api/github/credential`

Delete the saved token. The request carries `Origin` like any state-changing
request (§2). `200` answers the status after deletion; deleting when nothing was
saved is also `200` with `saved:false`. `501` means no CLI; a store failure is
`500`.

### 4.81 `GET /api/control/doctor.ts`

The same read-only environment report as `h-agent doctor --json`. The server does
not own the checks; the CLI installs a handle at startup and this route only
serialises its answer.

- The route performs bounded I/O (git, a disk stat, and one request to the
  configured model base URL when a model is configured). It never writes config,
  the workspace or the data directory.
- `status` is one of `ok`, `warn`, `fail`, `skip`. A `skip` means the check did
  not run; it is never reported as `ok`.
- `hint` is omitted when the check has no next step.
- A server embedded without the CLI answers `501`; a handle that cannot produce
  a report answers `500` rather than returning a partial or invented one.

```json
{
  "version": "0.4.0",
  "os": "windows",
  "arch": "x86_64",
  "rustVersion": "rustc 1.85.0",
  "configPath": "C:/Users/me/.h-agent/config.json",
  "workspace": "D:/work/demo",
  "durationMs": 55,
  "checks": [
    { "name": "config", "status": "ok", "detail": "C:/Users/me/.h-agent/config.json" },
    { "name": "model", "status": "ok", "detail": "HTTP 200 from the configured base URL" },
    { "name": "mcp", "status": "skip", "detail": "not configured", "hint": "install one to see it here" }
  ]
}
```

### 4.82 `GET /api/core/index.ts`

The totals of the derived SQLite index, read through the same CLI handle that
implements `h-agent index`. The server never opens the database itself.

- `available` is `true` only when an index file exists. A fresh install answers
  `200` with `available:false` and no `stats`; it does not report zero rows for a
  data directory that may hold a thousand logs.
- `db` is the resolved index path. `mode` is `read-only` for this route.
- A file that exists but cannot be read is `500`; a server embedded without the
  CLI is `501`.
- `POST` is `405`; the rebuild has its own route.

```json
{
  "available": true,
  "db": "C:/Users/me/.h-agent/index.db",
  "mode": "read-only",
  "stats": { "sessions": 7, "events": 91, "bytes": 4096 }
}
```

### 4.83 `POST /api/index/rebuild`

Drops the index and re-derives it from `<dataDir>/sessions/*.jsonl`, exactly as
`h-agent index --rebuild --json` does. The session logs are read-only inputs;
nothing under `sessions/` is rewritten.

- Requires `Origin` like every other `POST`; the body is ignored and may be
  empty.
- Success is `200` with the same shape as §4.82 and `mode:"rebuilt"`, measured
  after the rebuild.
- A failed rebuild is `500`; `GET` is `405`; no CLI handle is `501`.

```json
{
  "available": true,
  "db": "C:/Users/me/.h-agent/index.db",
  "mode": "rebuilt",
  "stats": { "sessions": 7, "events": 91, "bytes": 4096 }
}
```

### 4.84 `GET /api/providers/catalog`

Asks the current line (or the `provider` / `account` named by query) for its
own `GET <base>/models`, then normalizes what the upstream actually returned:

```json
{
  "ok": true,
  "provider": "openai",
  "account": "",
  "status": 200,
  "latencyMs": 15,
  "models": [
    {
      "id": "workbuddy/deepseek-v4.1-flash",
      "name": "DeepSeek-V4.1-Flash",
      "contextWindowTokens": 1000000,
      "maxOutputTokens": 128000,
      "reasoning": true,
      "reasoningEfforts": ["none", "low", "high", "max"],
      "capabilities": ["tools", "vision", "reasoning"],
      "configured": true
    }
  ],
  "truncated": false,
  "message": "已从上游获取 13 个模型"
}
```

A zero `contextWindowTokens` / `maxOutputTokens`, or an empty
`reasoningEfforts` / `capabilities` array, means **the upstream did not
declare it**, never "the model lacks it". Capabilities come only from declared
fields: `supported_parameters` entries `tools` / `tool_choice` / `reasoning` /
`response_format`, `tool_call`, and `image` / `audio` in `modalities.input`.
Nothing is inferred from a model name. Reasoning effort accepts
`reasoning_efforts`, `reasoning_levels`, `supported_reasoning_levels`, and
similar arrays of strings or `{effort}` objects.

An upstream non-2xx, connection failure, or unparseable body is still `200`,
but `ok:false`; `status` is the upstream status (`0` when unreachable) and
`message` is one diagnostic line without the upstream body or credentials. The
body read is capped at 1 MiB and the list at 500 rows, with `truncated:true`
when the row budget is hit. The route does not read session logs, cache an old
catalogue, or let a fallback line impersonate the named line.

### 4.85 `POST /api/providers/defaults`

Saves generation defaults for **one model** in `config.json`. Empty `provider`
uses the running line and empty `model` uses the running model. The write is a
file change, never a live mutation: the response says `restartRequired: true`.

```json
{
  "provider": "openai",
  "model": "workbuddy/deepseek-v4.1-flash",
  "temperature": 0.3,
  "topP": 0.8,
  "maxOutputTokens": 4096,
  "reasoningEffort": "high"
}
```

The reply is the saved row, not an echo of what the client hoped to save:

```json
{
  "provider": "openai",
  "model": "workbuddy/deepseek-v4.1-flash",
  "defaults": {
    "temperature": 0.3,
    "topP": 0.8,
    "maxOutputTokens": 4096,
    "reasoningEffort": "high"
  },
  "restartRequired": true,
  "message": "已保存这个模型的生成默认值；重启后生效"
}
```

`temperature` must be `0..=2`, `topP` `0..=1`, `maxOutputTokens` `>= 0` and no
larger than a stated `contextWindowTokens`. `reasoningEffort` is accepted only
on OpenAI / Responses / Codex wires; on Anthropic and Gemini the route refuses
it instead of storing a knob that would be ignored. Sending no values removes
that model's row. Every other `config.json` field, including the selected
provider, `baseUrl`, OAuth preset and unknown members, is preserved. The write
uses the same config lock, `.json.bak` backup, temporary file and
`Config::validate` gate as `/api/providers/select`.

### 4.86 `POST /api/providers/model`

Switches the model the **running process** asks for from the next turn on. The
id is also written to `config.json`; the provider, endpoint, OAuth preset and
every unrelated member stay untouched. Unlike a provider switch this is a live
mutation: the reply says `runtime: true` and the next turn rebuilds its resident
host against the new id. A turn already in flight keeps the model it started
with.

```json
{ "model": "workbuddy/deepseek-v4.1-flash" }
```

```json
{
  "model": "workbuddy/deepseek-v4.1-flash",
  "runtime": true,
  "message": "已切换到 workbuddy/deepseek-v4.1-flash；下一条消息生效"
}
```

An empty id is `400 bad_request`. The switch itself is a `POST` only. If the
config write fails, the runtime state is not changed. The provider client itself
is still the one built at startup; switching to a different provider remains
`POST /api/providers/select` with its restart requirement.

`GET /api/providers/model` reads the same live value without touching config:

```json
{ "model": "workbuddy/deepseek-v4.1-flash", "runtime": true }
```

This is deliberately not `GET /api/providers`: that report is the startup
snapshot and keeps its original `model` until a restart. A client that reloads
after a live switch should read this route (or use the id returned by the
`POST`) rather than painting `session/start`'s older id.

### 4.87 `POST /api/providers/effort`

Change the reasoning effort the **running process** asks for from the next turn on,
and persist it as the current model's `modelDefaults` row. Like
`POST /api/providers/model`, this is a live update: the next turn rebuilds the
resident host with the new level, while a turn already running is unaffected.
Only `reasoningEffort` is replaced; `temperature`, `topP` and `maxOutputTokens`
on the same row are preserved. An empty string clears it and restores the
provider's own default.

```json
{ "effort": "medium" }
```

```json
{
  "model": "workbuddy/deepseek-v4.1-flash",
  "effort": "medium",
  "applied": true,
  "message": "思考强度已改为 medium；下一条消息生效"
}
```

A level is letters, digits, `-` and `_`, at most 32 characters; anything else is
`400 bad_request`. A non-empty level on a wire other than OpenAI / Responses /
Codex is also `400`, so the server never stores a knob it would never send. A
failed write leaves the running value unchanged.

`GET /api/providers` is a startup snapshot, but its `defaults.reasoningEffort`
is overlaid with the **live** value this route moved, so a reload does not show
a stale level; every other field in that report still comes from startup.

### 4.88 `POST /api/workspaces/pick` and `GET /api/workspaces/pick/{id}`

Open the operating system's folder chooser on the desktop the server process
runs on and hand back the absolute path the user picked. A browser cannot
produce this value itself: `showDirectoryPicker()` returns a handle whose `name`
is one component, and `webkitdirectory` only gives relative
`webkitRelativePath` values, so this side has to be asked.

The dialog waits for a person, so the request does not: `POST` starts the job
and answers at once; `GET` is polled until `done`, `cancelled` or `failed`.

```json
{ "start": "E:\\GitHub\\我的项目\\h" }
```

```json
{ "id": "33556-1", "state": "waiting" }
```

`start` is only the dialog's opening folder: a path this process cannot see is
ignored and the chooser opens at the platform default, rather than failing the
request.

```json
{
  "id": "33556-1",
  "state": "done",
  "path": "E:\\GitHub\\我的项目\\h",
  "message": "已选择文件夹"
}
```

- `waiting` — the dialog is still on screen.
- `done` — `path` is an absolute folder that this side checked is a directory.
- `cancelled` — the person closed the dialog. That is an answer, not an error;
  the page must keep whatever it had.
- `failed` — `message` says why (no display, not a directory, dialog timeout).
  The page shows that sentence verbatim and leaves the text box for typing.

One dialog at a time: a second `POST` is `409 conflict`. A process embedded
without a CLI answers `501 not_implemented` on both routes, and an unknown id is
`404 not_found`. A `POST` without a body is `422 unprocessable`.

### 4.89 `GET /api/permissions`

The permission presets this process offers. A preset is one decision, not two:
choosing it moves the sandbox **and** the approval mode together. There is no
route that moves one knob alone.

```json
{
  "presets": [
    {
      "value": "read-only",
      "name": "read-only",
      "description": "Read the workspace without writing; switch to a wider preset to change files.",
      "sandbox": "read-only",
      "approve": "web"
    },
    {
      "value": "workspace-write",
      "name": "workspace-write",
      "description": "Write inside the workspace and permitted temporary directories; wider retries require approval.",
      "sandbox": "workspace-write",
      "approve": "web"
    },
    {
      "value": "danger-full-access",
      "name": "danger-full-access",
      "description": "Full file access without approval prompts.",
      "sandbox": "full-access",
      "approve": "never"
    }
  ],
  "defaultPreset": "workspace-write",
  "defaultSandbox": "workspace-write",
  "defaultApprove": "web"
}
```

- `defaultPreset` is matched from the pair the process started with. When that
  pair matches no preset the field is absent, and the client shows the session's
  current pair as a custom choice instead of inventing a preset name.
- `defaultSandbox` / `defaultApprove` are what an empty `session/start` recorded.
- `presets: []` means this process offers no switchable preset; the client must
  not draw rows it cannot honour.
- The labels are localized by the client from `value`; `name` is a stable
  fallback, not a translated string.

### 4.90 `POST /api/sessions/{id}/permission`

Switch the whole preset. Header: `Idempotency-Key` required, same rule as §4.6.

```json
{"preset":"danger-full-access","confirm":true}
```

`201` answers with the values now in force and the seq of each row written:

```json
{
  "sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "preset": "danger-full-access",
  "sandbox": "full-access",
  "approve": "never",
  "seqs": {"sandbox": 18, "approve": 19}
}
```

- **Full access needs an explicit confirmation.** Selecting a preset whose sandbox
  is `full-access` while the session is narrower, with `confirm` absent or false,
  is `400 bad_request`, and no row is appended. The risk card is the client's half
  of that gate; `confirm` is the request's half. Moving between `read-only` and
  `workspace-write` is not a no-sandbox escalation and needs no confirmation.
- Both changed knobs are appended **before** the answer: `sandbox/mode` first,
  then `session/approve`, both carrying the same `idempotencyKey` (events-v1
  §4.0.23). A crash after the answer therefore leaves a replayable decision.
- Only knobs that actually change are written. Choosing the preset already in
  force is `200` with `seqs: {"sandbox":null,"approve":null}` and appends
  nothing.
- A replay of the same key is `200` with the original values and seqs, read
  back from the rows that carry that key; it appends nothing.
- A `read-only` session refuses editor saves, reverts, checkpoint restores and
  worktree actions with `403`, and its terminal socket refuses the upgrade: the
  folded sandbox, not the process flag, decides what may write.
- `400` — unknown preset (`details: {"preset":…,"known":[…]}`), or a Full access
  widening without `confirm`.
- `409` — the session has ended. Unlike a workbench switch this is accepted
  while a turn runs: it changes the host the **next** turn builds, not the one
  in flight.
- `422` — `preset` is empty or whitespace only. `428` — missing
  `Idempotency-Key`. `404` — unknown session.
- History is not rewritten: earlier rows keep saying what was in force then.
  `h-agent web` rebuilds the resident host when the folded sandbox
  differs, and the execution sandbox for that session comes from the same
  folded value.

### 4.91 `POST /api/sessions/{id}/feedback`

Record one operator verdict on an assistant message. Header: `Idempotency-Key`
required, same rule as §4.6.

```json
{"targetSeq":12,"rating":"dislike","note":"漏了回滚步骤"}
```

`201` answers with the seq of the appended `feedback/record` row:

```json
{"sessionId":"…","targetSeq":12,"rating":"dislike","seq":13}
```

- `targetSeq` must name an existing `assistant/message` row; a missing seq is
  `404`, any other event type is `422`. Like and dislike are the only ratings.
- The row is an operator note, not model history: no turn starts, no runner is
  called, and the agent loop never reads it. A read-only session may still use
  this route.
- A replay of the same key is `200` with the original values and seq; a key
  already used by another act is `409`.
- `422` — empty target, unknown rating, or a note over the command cap.
  `428` — missing `Idempotency-Key`. `404` — unknown session.

### 4.92 `GET /api/sessions/{id}/log`

Returns the session's JSONL log byte for byte, with
`Content-Type: application/x-ndjson; charset=utf-8` and
`Content-Disposition: attachment; filename="<id>.jsonl"`. This is the file on
disk, not a projection: a reader can replay it or attach it to a defect report.

`404` — unknown session, or its log file no longer exists. The route writes
nothing and needs no idempotency key.

### 4.93 `POST /api/sessions/{id}/compact`

Asks the runner to fold this session's older complete history into one
compaction record, leaving the recent tail alone. The answer says whether
anything was written:

```json
{"sessionId":"…","compacted":true}
```

- `compacted:false` is not an error: the log is shorter than the compaction
  floor, or the planner found no complete range to replace. Both are facts, and
  a client must not draw them as a failure.
- `403` — the session is read-only; a summary is a write.
- `409` — a turn is running (or an approval is pending): compaction would cut
  into the prompt the user is waiting on. Retry after the turn ends.
- `503` — this process has no runner, so it cannot call a model.
- `501` — this runner does not support on-demand compaction. `500` — the model
  or the log failed mid-compaction; the log is left as it was.

### 4.94 `GET /api/market`

Returns the local install record:

```json
{"root":"C:\\data\\market","bundles":[{"name":"alpha","version":"1.0.0","description":"Demo bundle","author":"Acme","homepage":"https://example.com/alpha","kind":"plugin","source":"https://example.com/index.json","signedBy":"acme","signatureStatus":"verified","previousVersion":"0.9.0","history":[{"id":"0002","version":"0.9.0","replacedAt":"2026-12-12T00:00:00Z","replacedBy":"1.0.0"},{"id":"0001","version":"0.8.0","replacedAt":"2026-12-11T00:00:00Z","replacedBy":"0.9.0"}],"sha256":"…","installedAt":"2026-12-12T00:00:00Z","files":3,"path":"C:\\data\\market\\bundles\\alpha"}]}
```

`bundles` is the CLI's own list. Each bundle also carries `description`,
`author`, `homepage`, `kind`, `source`, `signedBy`, `signatureStatus` and
`previousVersion` (empty strings when the record has no such value, e.g. an old
install or no rollback snapshot), plus `history`: the kept rollback snapshots,
newest first, each with `id`, `version`, `replacedAt` and `replacedBy` (empty
array when none). `signatureStatus` is `verified` for a signed
record, `unsigned` otherwise; the detailed statuses below are reported by
search. `previousVersion` names the newest entry in `history`. `root` is the directory the CLI would use for
this data directory, not a second guess by the server. `501` when this process
has no CLI control handle.

### 4.95 `POST /api/market/search`

```json
{"index":"https://example.com/index.json","query":"alpha"}
```

Answers `{"query":"alpha","host":"windows/amd64","bundles":[…]}`. Each result
also reports `author`, `homepage`, `kind` (default `plugin`), `sha256`,
`signedBy` and `signatureStatus` (`verified`, `unsigned`, `unknown-key`,
`no-keyring`, `unusable-keyring` or `invalid`; a broken keyring degrades the
label and never fails the search). The index URL
is the operator's choice; this build has no built-in store and no account. A
missing index or query is `422`; an unreadable index is `500` with the CLI's
message. Search is a read: it downloads only the index, never a bundle.

### 4.96 `POST /api/market/install`

```json
{"index":"https://example.com/index.json","name":"alpha@1.0.0","force":false}
```

`name` is an exact `name` or `name@version`; ranges are refused by the CLI.
The install checks the index's `sha256` and `size` before writing anything under
`<dataDir>/market`, writes `201` with `{"name","version","message"}`, and never
executes the bundle. `force` replaces an installed copy transactionally and
still refuses if an installed file was edited; a failed replacement leaves the
old version unchanged and says so in the error message. On success the old
version is kept under `<market>/.previous/<name>/snapshots/<id>` (up to five
per bundle; the flat folder written by older builds reads as snapshot `0000`).
`404` when the index has no such bundle; `409`
when a file was edited; `422` when `index` or `name` is empty.

### 4.97 `POST /api/market/remove`

```json
{"name":"alpha"}
```

Deletes exactly the files recorded at install time, after comparing each digest.
`200` with `{"name","version","message"}`. An edited file is `409`, not a
silent delete; an unknown bundle is `404`. A successful removal also drops any
rollback snapshot kept for that name.

### 4.98 `POST /api/shutdown`

No body is required. Auth, `X-H-Agent-Protocol: 1` and a loopback
`Origin` are required, exactly as every other `POST`. A successful request
answers `202`:

```json
{"stopping":true}
```

The server cancels any in-flight turns, waits up to five seconds for their
`turn/end` records, and then closes the listener. The response is written before
that wait starts, so a supervisor sees the acknowledgement rather than a
timeout. A non-`POST` is `405` with `Allow: POST`; a second request while the
host is already stopping is also accepted. This route is how
`h-agent daemon stop` ends a managed host; it is not a general restart
or configuration-reload primitive. The route is deliberately absent from
`GET /api/capabilities`: it is a host-control endpoint, not a capability an
h-agent session should discover and call. `daemon stop` knows the path directly.

### 4.99 `GET /api/desktop/state` and `GET /api/desktop/frame`

Read-only desktop preview for the local Windows full-access web session. The
browser cannot capture the desktop or read the pointer, so the process serving
the page enumerates monitors, captures the selected one, and reports what the
`computer` tool last did. Neither route accepts input: clicks and drags still go
through tool calls and their approval gates.

`GET /api/desktop/state` returns the primary screen size, all monitors, and the
latest pointer/drag activity without taking a screenshot:

```json
{
  "width": 1920,
  "height": 1080,
  "monitors": [
    { "index": 0, "primary": false, "x": -1920, "y": 0, "width": 1920, "height": 1080 },
    { "index": 1, "primary": true, "x": 0, "y": 0, "width": 1920, "height": 1080 }
  ],
  "pointer": { "x": 120, "y": 240, "action": "click", "atMs": 1766000000000 },
  "drag": {
    "fromX": 100,
    "fromY": 200,
    "toX": 300,
    "toY": 400,
    "button": "left",
    "progress": 0.5,
    "active": true,
    "startedMs": 1766000000000,
    "updatedMs": 1766000000200
  }
}
```

`monitors` lists every display with the same stable `index` the `monitor` tool
uses; `x`/`y` are physical virtual-desktop coordinates (the primary monitor's
top-left is `(0,0)`; other displays may have negative coordinates), and
`width`/`height` are physical pixels. The top-level `width`/`height` remain the
primary screen size; an older server without `monitors` is treated as an empty
array. `pointer` is `null` before the `computer` tool touches the pointer;
`drag` is `null` until a drag happens and is dropped roughly 1.6 seconds after
release. `action` is `move`, `click`, `drag` or `scroll`; `button` is `left`,
`right` or `middle`; `progress` runs from `0.0` at the press point to `1.0` at
release.

`GET /api/desktop/frame` captures one screen per request and returns a 32-bit
BMP (`Content-Type: image/bmp`, `Cache-Control: no-store`,
`X-Content-Type-Options: nosniff`). Without a query it captures the primary
monitor; `?monitor=N` captures the monitor with that `index` from `monitors`.
There is no background stream. A `monitor` value that is not a non-negative
integer (including negative, empty, fractional or non-numeric values) returns
`400 bad_request`; an index that does not exist returns `500 internal` with the
reason in `error.message`.

Both routes answer `501 not_implemented` when this process has no desktop
surface (an embedded server, a read-only session, or a remote session). A
failed capture is `500 internal` with the OS reason in `error.message`. Any
method other than `GET` is `405`.

### 4.100 `GET /api/sessions/{id}/pty` (WebSocket)

One persistent interactive shell (a real PTY: ConPTY on Windows, POSIX PTY on
Unix) with keystrokes, cursor-addressed output and resize. This is a separate
product surface from §4.23: the command terminal keeps its two logged events and
per-command sandbox, while the PTY records no per-keystroke events and therefore
is offered only when the host started with full access and no remote session.

```
GET /api/sessions/{id}/pty?cols=120&rows=30
Sec-WebSocket-Protocol: h-agent.v1
```

Query parameters `cols` and `rows` set the initial grid; they default to
`120x30` and are clamped to `20..400` columns and `5..200` rows. The same
`ws_upgrade` handshake as §4.8/§4.23 applies. Refusals happen **before** the
upgrade as JSON errors:

- `403 forbidden` — this host wired no PTY factory (a sandboxed or read-only
  server; the message names full-access and the command terminal), or the
  session is `read-only` (`"this session is read-only: switch to a wider
  permission preset first"`).
- `404 not_found` — unknown session id.
- `409 conflict` — the session workspace no longer exists on this host.

Client to server frames:

```json
{"kind":"input","text":"ls\r"}
{"kind":"resize","cols":132,"rows":43}
{"kind":"kill"}
```

`input` carries UTF-8 text (at most 64 KiB; empty text is ignored) and is sent
verbatim to the shell. `resize` validates the same bounds as the query and is
`denied` (without resizing) when out of range. `kill` ends the shell process.
An unknown kind, malformed JSON, an oversized input or a process write/resize
error answers one `denied` frame and leaves the socket open.

Server to client frames, all carrying `"protocol": 1`:

```json
{"kind":"ready","protocol":1,"pid":4242,"cwd":"C:\\work","cols":120,"rows":30}
{"kind":"output","protocol":1,"data":"<base64 bytes>"}
{"kind":"exit","protocol":1,"exitCode":0}
{"kind":"denied","protocol":1,"reason":"resize needs cols and rows within bounds"}
```

`ready` is sent once, after the process exists. `output.data` is padded base64
of the merged PTY byte stream, so the client decodes bytes before interpreting
UTF-8 or terminal control sequences. The Web UI feeds that stream to xterm.js
(loaded on demand) for full VT emulation — colors, cursor addressing, alternate
screen, mouse selection and scrollback — and keeps a bounded raw transcript so
switching tabs replays the screen; a lightweight line buffer remains as the
zero-size/fallback renderer. `exit` is sent when the monitor observes
the process exit. Closing the browser socket kills the shell (`kill` is
idempotent), so a closed tab cannot leave an unseen shell behind. The PTY writes
no session events; a client inspecting history uses the command terminal §4.23
or the event log.

### 4.101 `GET /api/sessions/{id}/guard`

Read-only safety posture for one session, used by the guard drawer and the
session inspector:

```json
{
  "sessionId": "s_…",
  "autoReview": {
    "active": true,
    "mode": "auto",
    "processCap": "auto",
    "sandbox": "full-access"
  },
  "externalHooks": {
    "files": ["…/.claude/hooks.json"],
    "hooks": [
      {"event":"PreToolUse","command":"echo pre","matcher":"shell","timeoutSec":12,"active":true},
      {"event":"SessionStart","command":"echo start","timeoutSec":600,"active":true}
    ],
    "notes": []
  },
  "terminal": {"command": true, "interactive": true}
}
```

- `mode` is the session's recorded approval mode, falling back to the process
  `default_approve` when none is recorded; `processCap` is that process default.
- `active` is true only when `mode` is `auto` and `processCap` is not `never`.
- `externalHooks` is produced by `h_agent_runtime::wiring::external_hooks::report`:
  `files` lists the existing files among `.claude/hooks.json`,
  `.claude/settings.json`, `.claude/settings.local.json` and
  `.codex/hooks.json` (or the single `H_AGENT_HOOKS_CONFIG` path). `hooks` is
  sorted by `event` then `command`, with `matcher` omitted when absent. All
  seven events are live: `PreToolUse`, `PostToolUse`, `UserPromptSubmit`,
  `Stop`, `SessionStart`, `SubagentStart` and `SubagentStop` report
  `active: true`; command hooks in the three lifecycle events may inject
  additional context (`SessionStart`/`SubagentStart`) or observe child stops
  (`SubagentStop`). `notes` carries parse/read warnings only, sorted and
  deduplicated.
- `terminal.command` reports whether the §4.23 command terminal is wired;
  `terminal.interactive` reports whether §4.100 is wired. Neither says the
  current session may use it — read-only session refusals still apply per route.
- `404 not_found` for an unknown session. The route writes nothing and accepts
  only `GET`.

### 4.102 `GET /api/memory/history`

Read-only memory review for one scope/workspace, the same fold the model tool's
`history` action uses. Query: `scope` (`global`, `project`, or `session`, default
`global`) and `workspace` (required in meaning for `project`, the session id for `session`).

```json
{"scope":"global","workspace":"","current":[{"entry":{"v":1,"seq":3,"id":"…","ts":1794787200000,"scope":"global","workspace":"","text":"…"},"state":"current","detail":"current global memory"}],"history":[{"entry":{"v":1,"seq":1,"id":"…","ts":1794787100000,"scope":"global","workspace":"","text":"…","expiresAt":1794787160000},"state":"expired","expiredAt":1794787160000,"detail":"expired at 1794787160000"}],"path":"…/memory/memory.jsonl"}
```

`state` is `current`, `corrected` (with `supersededBy`), `forgotten` (with
`forgottenAt` when known) or `expired` (with `expiredAt`). Entries are sorted by
`seq`. The route writes nothing and accepts only `GET`.

### 4.103 `POST /api/memory/purge`

Destructive rewrite for one scope/workspace. Body: `{scope, workspace?, dryRun?}`.
Entries whose review state is `forgotten` or `expired` are removed together with
their forget marker rows; corrected history and other scopes stay. Remaining rows
keep their order and ids and are renumbered densely from `1`. `dryRun: true`
reports the counts without touching the file. The rewrite goes through a sibling
temp file and rename under the same cross-process lock as writes.

```json
{"scope":"global","workspace":"","dryRun":false,"removed":1,"rowsRemoved":2,"kept":4,"path":"…/memory/memory.jsonl"}
```

`removed` counts erased memory entries, `rowsRemoved` counts all erased JSONL
lines (including forget markers), and `kept` counts the lines left in the file.
`422` for an unknown scope or a project scope without a workspace, writing nothing.

### 4.104 `GET /api/memory/explain`

Read-only "why recall" view for one scope/workspace. Query: `scope` (`global`,
`project` or `session`, default `global`), `workspace` (as in §4.102) and
`query` (optional, percent-encoded; a literal `+` is not treated as a space).
The live entries are ranked by the same lexical scorer the model-facing recall
uses (`h-agent-server::memory_recall`): lower-cased Latin words and CJK bigrams
that appear in the entry text, higher score first, newer `seq` first on ties.
Without usable query terms the list is newest first and `order` is `newest-first`.

```json
{"scope":"global","workspace":"","query":"MSVC build","order":"relevance","entries":[{"entry":{"v":1,"seq":1,"id":"…","ts":1794787200000,"scope":"global","workspace":"","text":"the build uses MSVC"},"rank":1,"score":9,"matchedTerms":["build","msvc"],"reasons":["current","scope","query-match"]},{"entry":{"v":1,"seq":2,"id":"…","ts":1794787201000,"scope":"global","workspace":"","text":"deploy on Fridays is forbidden"},"rank":2,"score":0,"matchedTerms":[],"reasons":["current","scope","no-query-match"]}]}
```

`rank` is 1-based; `score` is the sum of matched term lengths; `matchedTerms`
are the lower-cased query terms found in the text (sorted). `reasons` carries
`current` and `scope` on every entry, plus `query-match`, `no-query-match` or
`newest-first`. The route explains only this scope's list (the system prompt
merges project and global entries), never calls an embedding endpoint, writes
nothing and accepts only `GET`. `422` for an unknown scope or a project scope
without a workspace.

### 4.105 `GET /api/sessions/{id}/recovery`

Read-only "where did the last turn stop?" view for one session. The fold is
`h_agent_agent::recovery::recovery_preview` over the newest turn in the log, so
the route answers on a box that has never run a turn and never writes, creates
or locks anything. `openTurn` is a member only while that turn has no
`turn/end` row; a missing log, or a log with no record this build can read, is
`404 not_found` — the same answer `GET /api/sessions/{id}` and
`GET /api/sessions/{id}/goal` give — and a log that exists but could not be
read (unreadable bytes or a newer record version) is `500 log_read_failed`.

```json
{"session":"s_01jya7c9q3r5t7v9w1x3y5z7ab","turnEnded":true,"canContinue":true,"points":[{"id":"tool:call_1","turn":2,"seq":12,"stage":"tool_dispatched","state":"unknown","summary":"tool write_file (call_1) was emitted with no recorded result; verify before re-running","canContinue":true,"canRedo":false}]}
```

`stage` is `planning`, `tool_dispatched`, `receipt`, `acceptance` or `turn`.
`state` is `completed`, `in_flight`, `unknown` or `allowed`. The two
permissions are separate facts: `canContinue` on the reply (and on a point)
means the run may move forward; `canRedo` on a point means repeating its side
effect is safe. A confirmed (`completed`) or outcome-unknown (`unknown`) tool
call is never redoable, even when the run may continue past it. The browser
shows the non-completed points inside the interrupted-turn banner and warns
before "retry last turn" when any of them carries `canRedo: false`.

### 4.106 `GET /api/usage`

Read-only cross-session token overview. It scans the `*.jsonl` logs directly
under `<dataDir>/sessions` whose stem is a valid session id, newest modified
first, at most 200 logs, and folds each with the same rule as `§4.67`
(`session/start.model`, `turn/start`, `assistant/message.usage`,
`compaction/end`). `rows` keeps the sessions with the largest
`input + output` (at most `?limit=`, default 20, ceiling 200; `0` or a
non-integer is `400`). `omitted` counts scanned sessions not listed in `rows`;
`truncated` is `true` when the directory held more logs than the 200-log scan
cap. A missing `sessions` directory is an empty overview (`200`), never `404`;
a directory that cannot be listed is `500 log_read_failed`. The top-level
`priced` flag tells whether the server has a price table configured; `totals`,
every `providers` row and every `rows` row always carry `pricedMessages` and
`unpricedMessages`, and carry an optional `costUsd` (USD, estimated per message)
when pricing is enabled.

`providers` groups each `assistant/message.usage` under the last
`request/context.provider` seen before it; a log that never recorded one groups
under the empty string `""`. `turns` counts distinct turns that reported usage
for that provider, and rows sort by `input + output` descending. `tools` counts
`tool/call` rows and the `tool/result` rows whose `ok` is false, sorted by calls,
failed, then tool name; one assistant message can call several tools, so token
totals stay on sessions, models and providers rather than being attributed to a
tool. `unreadable` names session ids whose log exists but could not be read as
a log this build understands (for example a newer record version); they are
left out of totals, models, providers, tools and the session ranking instead of
being counted as zero.

```json
{"sessions":3,"unreadable":["future"],"truncated":false,"omitted":1,"limit":2,"totals":{"turns":3,"reportedMessages":3,"inputTokens":100,"outputTokens":11,"cacheReadTokens":0,"cacheWriteTokens":0,"compactions":0},"models":[{"model":"m2","sessions":1,"turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0},{"model":"m1","sessions":2,"turns":2,"reportedMessages":2,"inputTokens":40,"outputTokens":10,"cacheReadTokens":0,"cacheWriteTokens":0}],"providers":[{"provider":"line-a","sessions":1,"turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0},{"provider":"","sessions":2,"turns":2,"reportedMessages":2,"inputTokens":40,"outputTokens":10,"cacheReadTokens":0,"cacheWriteTokens":0}],"tools":[{"tool":"read_file","sessions":2,"calls":2,"failed":0},{"tool":"shell","sessions":1,"calls":1,"failed":1}],"rows":[{"session":"s_b","model":"m2","turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0,"contextTokens":61,"compactions":0}]}
```

`contextTokens` is per session (the last reported message's footprint) and is
not summed in `totals`. The settings page's "Usage" section renders this reply
with model, provider and tool tables. Pricing reuses the three
`H_AGENT_PRICE_*_PER_M` variables and the same fallback rule as `§4.67`: when
`priced` is false no `costUsd` appears, `pricedMessages` is 0 and
`unpricedMessages` counts all token-bearing messages; when `priced` is true,
token-bearing messages are counted in `pricedMessages` and `costUsd` (missing
rates count as 0).

### 4.107 `GET /api/sessions/{id}/ci`

Read-only GitHub CI and review view for one session. The server reads the saved
GitHub credential and never accepts or returns a token on this route.

An unknown session is `404 not_found`. `422 unprocessable_entity` is returned
when `repo` is empty, `pr` is not a positive integer, or neither `ref` nor `pr`
can be resolved. Omitted `repo`, `ref` and `pr` fall back to the session's
recorded `reports/sessions/<id>/pr.json`: `repo` from `pullRequest.git.repo`
then `pullRequest.publish.repo`; `pr` from `pullRequest.publish.pullRequest.number`;
`ref` from `pullRequest.publish.branch`, then `pullRequest.git.branch` when `pr`
is known. A server without a wired process runner answers `501 not_implemented`;
no saved token is `409 conflict`, and a GitHub failure is `500`. The reply
resolves `pr` or `ref` to a commit, reads up to 100 check-runs
(`checksTruncated` marks overflow), folds the legacy commit status
(`legacyState`) into `checks` with source `status`, lists the newest 10 workflow
runs for that commit, and for a PR also returns submitted reviews and requested
reviewers. `state` prefers pending over failure over success and is `none` when
nothing reported; `fetchedAt` is an epoch-millisecond timestamp.

```json
{"repo":"owner/repo","reference":"main","sha":"abc123","branch":"main","state":"success","legacyState":"success","checks":[{"source":"check-runs","name":"build","status":"completed","conclusion":"success","url":"https://github.com/owner/repo/runs/1","startedAt":"2026-12-29T00:00:00Z","completedAt":"2026-12-29T00:01:00Z"}],"checksTruncated":false,"runs":[{"id":42,"name":"CI","event":"push","status":"completed","conclusion":"failure","branch":"master","headSha":"abc123","url":"https://github.com/owner/repo/actions/runs/42","createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T00:01:00Z"}],"pr":{"number":7,"title":"Fix CI","state":"open","draft":false,"merged":false,"url":"https://github.com/owner/repo/pull/7","branch":"fix/ci","base":"main","requested":["bob"],"reviews":[{"author":"alice","state":"APPROVED","submittedAt":"2026-12-29T00:02:00Z"}]},"fetchedAt":1700000000000}
```

### 4.108 `POST /api/sessions/{id}/ci/rerun`

Request a GitHub Actions workflow rerun for one run. The JSON body is
`{"repo":"owner/name","runId":42,"failedOnly":false,"confirm":true}`;
`failedOnly` defaults to `false`. `confirm` must be the boolean `true`: a
missing, false or non-boolean `confirm` is `422 unprocessable_entity` and the
server does not contact GitHub. An unknown session is `404 not_found`, an empty
`repo` or zero `runId` is `422`, a missing saved token is `409 conflict`, a
server without a wired process runner is `501 not_implemented`, and a GitHub
failure is `500`. `202` means GitHub accepted the rerun request; it does not
mean the new run has finished. `failedOnly: true` asks GitHub to rerun only the
failed jobs, otherwise the whole run is rerun.

```json
{"repo":"owner/repo","runId":42,"failedOnly":true,"accepted":true}
```

The delivery panel's "CI and reviews" section calls §4.107 and renders the
state, review queue, checks and workflow runs. Its Rerun button opens an inline
confirmation and only sends §4.108 with `confirm: true` after the operator
confirms. The same section also offers review, comment and merge controls:
each opens an inline confirmation and only sends §4.110, §4.111 or §4.112 with
`confirm: true` after confirmation, keeping the confirmation and error visible
when GitHub rejects the action. Review/comment/merge require the live server to
be linked to a CLI admin with a saved GitHub token; a read-only mount hides the
controls. The Create PR form similarly asks for a second confirmation before it
calls `POST /api/sessions/{id}/pr/publish`.

### 4.109 `POST /api/market/rollback`

```json
{"name":"alpha","snapshotId":"0001"}
```

Restores the newest rollback snapshot under
`<market>/.previous/<name>/`, or the snapshot named by the optional
`snapshotId` (`previousVersion`/`history[].id` from `GET /api/market`; omitted
or empty means newest), writes `200` with `{"name","version","message"}` (the
message names the displaced version), and bumps the capability epoch so the
next turn loads the restored files. The chosen snapshot is verified before the
swap; an edited current install or an edited snapshot is refused with `409`
and leaves both directories in place. Snapshots newer than the chosen one are
discarded with the displaced install; older snapshots remain for further
rollbacks. An empty or missing `name` is `422`; an unknown bundle, an unknown
snapshot id or a bundle with no snapshot is `404`; no CLI handle is `501`.
Plugin configuration in `config.json` is not reset by a rollback.

### 4.110 `POST /api/sessions/{id}/ci/review`

Submit one pull-request review. The JSON body is
`{"repo":"owner/name","pr":7,"event":"request-changes","body":"please add tests","confirm":true}`.
`event` must be `approve`, `request-changes` (or `request_changes`) or `comment`.
`body` is optional for `approve`, but `request-changes` and `comment` require a
non-empty body; every body is capped at 65536 characters and must not contain
NUL. `confirm` must be the boolean `true`: a missing or false `confirm` is `422`
and the server does not contact GitHub. An unknown session is `404 not_found`,
an empty `repo`, zero `pr`, unknown `event` or missing required body is `422`, a
missing saved token is `409 conflict`, a server without a wired process runner
is `501 not_implemented`, and a GitHub/network failure is `500`. `200` carries a
receipt whose `state` is GitHub's review state (for example `APPROVED`) and
whose `url` is the review's `html_url`.

```json
{"action":"review","repo":"owner/repo","pr":7,"state":"APPROVED","url":"https://github.com/owner/repo/pull/7#pullrequestreview-1","sha":"","message":""}
```

### 4.111 `POST /api/sessions/{id}/ci/comment`

Post one conversation comment on a pull request. The JSON body is
`{"repo":"owner/name","pr":7,"body":"thanks","confirm":true}`; `body` is
required and follows the same 65536-character / no-NUL limit. Confirmation,
`404`, `422`, `409`, `501` and `500` follow the same rules as §4.110. `200`
returns a receipt with `state: "created"` and the comment's `html_url` in `url`.

```json
{"action":"comment","repo":"owner/repo","pr":7,"state":"created","url":"https://github.com/owner/repo/pull/7#issuecomment-1","sha":"","message":""}
```

### 4.112 `POST /api/sessions/{id}/ci/merge`

Merge one pull request. The JSON body is
`{"repo":"owner/name","pr":7,"method":"squash","confirm":true}`; `method` is
optional and defaults to `merge`, and must be `merge`, `squash` or `rebase`.
Confirmation, `404`, `422`, `409`, `501` and `500` follow the same rules as
§4.110. `200` returns a receipt with `state: "merged"` when GitHub reports
`merged: true`, otherwise `state: "not-merged"`, plus GitHub's `sha` and
`message`. Draft pull requests, conflicting branches and repository rules are
rejected by GitHub as a `500` failure. Merging cannot be undone from this API.

```json
{"action":"merge","repo":"owner/repo","pr":7,"state":"merged","url":"","sha":"abc123","message":"Pull Request successfully merged"}
```

### 4.113 `POST /api/sessions/{id}/subagents/{child}/retry`

Start a fresh child with the first user prompt recovered from a **settled**
child's own log, its catalog or descriptor label, its catalog mode and its
descriptor tool allow-list (rendered again as `--tools`; an empty allow-list
becomes `none`). The old child log is only read; the new child gets a fresh id,
sibling name and catalog row. `202` answers the same shape as
`POST /api/sessions/{id}/subagents`: `{"session","child","name","accepted",
"log"}`. `404` means the parent or child relation is unknown; `409` means the
child is still active or has no user prompt to replay; `422` means the recorded
tools are no longer available; `501` means the server has no process runner.

### 4.114 `POST /api/teams/{board}/tasks/{id}/reopen`

Clear an `in_progress` task's owner and lease and put it back to `pending` so an
old board left behind by a restarted or crashed worker can be resumed with
`POST /api/teams/{board}/retry`. The attempt count is kept; the next claim still
obeys `maxAttempts`. `200` returns the same task shape as the enqueue and retry
replies (`{"board","id","subject","status","owner","blockedBy","waitingOn",
"missing","attempts","lastError","maxAttempts","ready"}`). `404` means the board
or task is unknown; `409` means the task is not `in_progress` (failed tasks use
the retry route); `501` means the server has no process runner.

## 5. Error envelope

Every non-2xx response with a body uses exactly this shape:

```json
{
  "error": {
    "code": "not_found",
    "message": "session s_01jya7c9q3r5t7v9w1x3y5z7ab does not exist",
    "details": {"sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab"}
  }
}
```

| Member | Type | Presence | Meaning |
| --- | --- | --- | --- |
| `error.code` | string enum | always | Stable machine-readable code, `snake_case`. |
| `error.message` | string | always | Human-readable, single line, English, no stack trace. |
| `error.details` | object | omitted when empty | Structured context; shape is code-specific and may grow. |

Codes and their HTTP statuses:

| `code` | Status | When |
| --- | --- | --- |
| `bad_request` | 400 | Malformed JSON, missing/invalid member, bad query value. |
| `protocol_required` | 400 | `X-H-Agent-Protocol` missing on an `/api/*` request. |
| `protocol_unsupported` | 400 | Header present but not a version the server speaks. |
| `unauthorized` | 401 | Missing/wrong token. |
| `forbidden` | 403 | Non-loopback peer, or bad `Origin` on POST. |
| `not_found` | 404 | Unknown session, approval, or path. |
| `method_not_allowed` | 405 | Known path, wrong method; response carries `Allow`. |
| `conflict` | 409 | State forbids the action (ended session, answered approval). |
| `unsupported_media_type` | 415 | Request body is not UTF-8 JSON. |
| `unprocessable_entity` | 422 | Valid JSON, semantically unusable. |
| `precondition_required` | 428 | Missing `Idempotency-Key`. |
| `rate_limited` | 429 | Too many requests; `Retry-After` in seconds. |
| `internal` | 500 | Unexpected failure. Never leaks internals. |
| `not_implemented` | 501 | The route exists but this process was not wired for it (for example provider writes in an embedded server). |
| `log_read_failed` | 500 | The log could not be read (a corrupted or unreadable session file); `details` names what failed. |
| `unavailable` | 503 | Starting up or shutting down. |

> **Implementation status — one open deviation.**
>
> 1. `internal`: the shipped value is **`internal_error`**
>    (`protocol::code::INTERNAL`), and the JSON-encode failure fallback uses the
>    literal `"internal_error"` as well. The contract text above says `internal`;
>    the code says `internal_error`, and a rename would break every client
>    written against the shipped behaviour, so the value in the table is what a
>    client will actually receive.
> 2. `rate_limited` / `429`: **implemented in W6.** Only
>    `POST /api/sessions/{id}/messages` is limited. The budget is per *session*
>    (not per peer: the listener is loopback-only, and one browser tab is one
>    session), with a fixed window of **120 turns per 60 s** by default
>    (`h_agent_server::RateLimit::default()`). The response carries
>    `Retry-After: <seconds>`, rounded up and never below `1`, plus
>    `details: {sessionId, limit, windowSeconds, retryAfterSeconds}`. A refused
>    request appends **nothing** — the charge happens after the state checks and
>    before the first event, so a client can tell "refused" from "accepted" by
>    reading the log. Requests refused for another reason (`409`, `503`) do not
>    spend the budget, so retrying a broken request still shows its error.
>    `RateLimit::disabled()` exists for callers that drive the server themselves
>    (the e2e harness, the benchmark) and know their own rate.
>
> `method_not_allowed` used to be deviation #1: `405` answers shipped with
> `bad_request`. Fixed in M7 — `h_agent_protocol::code` now has the constant and
> the three sites use it.
>
> §2 and §3 gained the two browser mechanisms late: the shell sets the
> `h_agent_token` cookie for the printed `?token=` URL, and a WebSocket handshake
> may signal its version with the `h-agent.v1` subprotocol instead of
> `X-H-Agent-Protocol`. Neither is a wire deviation — both are additive, and a
> handshake carrying neither signal is still `400`. They exist because the
> earlier text described a browser flow no browser could perform: the UI's
> stream retried `401` forever against a real Edge window before these landed.
>
> `log_read_failed` above was missing from this table until M7; the server emits
> it on `500` and the contract had no name for it.

A client must branch on `error.code`, never on `error.message`. New codes may be
added; unknown codes must be handled as their HTTP status category.

---

## 6. Compatibility and versioning

- Protocol **1** is additive-only. New endpoints, new response members, new
  event types and new `error.code` values are compatible and do not bump the
  version.
- Breaking changes (removing/renaming members, changing types or semantics,
  changing status codes, dropping an endpoint) require
  `X-H-Agent-Protocol: 2` and a documented overlap window in which the server
  accepts both header values.
- Responses may add members at any time; clients MUST ignore unknown members.
  Clients MUST NOT fail on an unknown event `type` (it is passed through).
- The `version` field in an authenticated `/healthz` response is the build
  version (`1.0.1` style) and is **not** the protocol version; do not gate
  features on it.
- The spec is authoritative where it is explicit, but the eventual implementation
  plus its conformance tests are the truth (`AGENTS.md`): when they disagree, fix
  this document in the same change that fixes the code.

### How this contract is verified

The event format has the data-driven suite this document asked for
(`tests/conformance/cases/events/*.json`); the HTTP surface does not. What exists
today, and where:

1. `internal/server/*_test.go` — `httptest`-driven request/response tests per
   endpoint (`api_test.go`, `sessions_test.go`, `messages_test.go`,
   `approvals_test.go`, `turncontrol_test.go`, `static_test.go`, `intake_test.go`),
   including the `405` + `Allow` cases and the idempotent-replay cases.
2. `internal/server/wsclient_test.go` — a real WebSocket client over the
   hand-written upgrade, asserting frame order (snapshot → events → deltas).
3. Fixture replay over the API is covered indirectly: the events endpoint returns
   the raw log lines (`json.RawMessage` of the line), and `internal/session`
   tests already pin those bytes.
4. The idempotency test exists: a second `POST …/messages` with the same
   `Idempotency-Key` appends nothing and answers `deduplicated: true`
   (`messages_test.go`).

What is still missing relative to the plan above: `tests/conformance/cases/http/`
does not exist, so there is no language-neutral HTTP case corpus, and no golden
WebSocket transcript fixture file. `internal/server/README.md` records the
implementation decisions this contract left open.
