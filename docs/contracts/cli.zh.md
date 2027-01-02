> 本文件是 [cli.md](cli.md) 的中文翻译。**英文原文是规范**：两者冲突时以英文为准，并回来修本文件。
> 命令名、flag、路径、退出码一律不译，它们必须与二进制逐字一致。

<!--
Porting note (Rust tree). This document was frozen while the Go implementation
was the reference, so its code samples are Go. The behaviour it pins — the event
envelope, the CLI surface, the HTTP/WS API, the crate surfaces — is what the Rust
crates implement, and the language-neutral conformance corpora under
tests/conformance/cases/ are what proves it. Read Go signatures as history:
the Rust signatures live in the crates' README.md files.
-->
# H-Agent CLI 契约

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

状态：**对今天存在的命令具有规范性**，由当前 Rust 二进制在版本 `1.0.1` 下实现。
凡不在 [§2](#2-commands-that-exist-today) 里的内容，都不属于 CLI 的一部分。

下文的一切都是通过运行构建出的二进制验证的；那些确切的字节序列就是从那一次运行里复现的。
退出码是契约的一部分：一个打出了正确文本、却返回错误退出码的重新实现，是不合规的。

---

## 1. 调用模型

```text
agent <command> [flags]
```

- 每次调用恰好一个命令。只有一个命令带子命令：`h-agent session fork`（§2.6）。其余都是叶子。
- 全局 flag 放在命令之后（`h-agent doctor --json`），绝不放在它之前。命令自己的 flag 与它的位置
  参数可以按任意先后出现，因为 `cmd/forge/flags.go` 在 `flag` 解析它们之前就把 flag 挪到位置
  参数前面（§2.3“提示词”）。`--` 仍然终止 flag 解析。
- 输出去 **stdout**，除非下面某条规则说是 stderr。`h-agent chat` 把两者分开：答案是 stdout，
  诊断是 stderr（§2.3）。
- `h-agent` 从不主动索要输入。只有两种调用会读 stdin：不带 prompt 参数的 `h-agent chat`，它读到
  EOF（§2.3）；以及 `h-agent chat --approve=prompt`，它每次工具审批读一行（§2.3“工具与审批”）。
  其他所有命令都忽略 stdin，绝不阻塞等待输入。
- 版本字符串：`1.0.1`（来自 workspace 包版本）。commit：发布构建注入的短 git SHA
  （`H_AGENT_BUILD_COMMIT`），工作区构建则为 `unknown`。两者都会被打印；版本跟随源码树，
  发布 commit 在构建时写入。

### 退出码

| 码 | 名称 | 何时 |
| --- | --- | --- |
| `0` | 成功 | 命令完成。包括 `--version`、`help`、没有任何检查状态为 `fail` 的 `doctor`，以及以 `completed` 结束的一轮 `chat`。 |
| `1` | 失败 | `doctor` 跑完了，但至少一项检查报告 `fail`；配置路径无法确定时也用它。对 `chat` 而言：这一轮跑不起来或以 `error` 结束（§2.3），再加上 `--resume`/`--fork` 可能被拒绝的三种情形——会话 id 不存在、日志里有一轮在等待审批、或者另一个进程正持有这个会话（§2.3“恢复与 fork”）。它不是崩溃。 |
| `2` | 用法错误 | 未知命令、未知 flag、flag 解析失败、非法的 `--session`、`--resume` 或 `--fork`、`--resume` 与 `--fork` 同时给出、`--resume` 与 `--session` 同时给出、空的 prompt、未知的 `--approve` 值、`--no-tools` 与非默认的 `--approve` 同时给出、`--approve=prompt` 配一个不是终端的 stdin、未知的 `--sandbox` 值、未知的 `--workbench` 值、`--ssh` 缺少 `--ssh-workspace`（或反过来）、`--ssh` 搭配 `full-access` 以外的 `--sandbox`、非法的 SSH 目标或远端工作区、`--ssh-port` 不在 `1..65535` 或缺少 `--ssh`、`--ssh-identity` 缺少 `--ssh`、`--ssh-fs` 缺少 `--ssh`/`--ssh-workspace`、`--ssh-sandbox` 缺少 `--ssh`/`--ssh-workspace`，以及 `h-agent web --approve=prompt`（web 的审批者是 `web`，不是终端）。总会伴随一条打到 stderr 的消息。 |
| `130` | 已取消 | `h-agent chat` 被 Ctrl+C 中断。在进程退出之前，日志里这一轮以原因 `cancelled` 关闭（§2.3）。 |

本表之外的任何退出码（包括运行时因 Go panic 产生的 `2`）都是 bug，不是契约。`h-agent` 不会
用退出码 `1` 表示“未知命令”。

---

## 2. 今天存在的命令

| 命令 | 别名 | 输出 | 退出 |
| --- | --- | --- | --- |
| `h-agent --version` | `-v`, `version` | stdout 上一行版本信息 | `0` |
| `h-agent chat [flags] [prompt]` | `h-agent "<prompt>"` | 答案流式输出到 stdout，诊断输出到 stderr | `0`、`1`、`2` 或 `130` |
| `h-agent web [flags]` | — | stderr 上 `serving <baseURL>` 与 `session=… model=… workspace=… sandbox=… approve=…`，再加一次凭证交接：交互终端拿到 `open <url with token>`，stderr 被重定向时改成 `open-url-file <path>`（0600 文件）——以及它打开的浏览器里的界面 | `0`、`1`、`2` 或 `130` |
| `h-agent daemon <command>` | — | `start`、`stop`、`status`；stdout 上一行人话（或一个 JSON 对象），诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent session list [--json] [--no-index]` | — | stdout 上的列（`id`、`updated`、`status`、`title`）或一个 JSON 数组 | `0`、`1` 或 `2` |
| `h-agent session show <id> [--json]` | — | stdout 上的投影摘要，或一个带 `snapshot` 的 JSON 对象 | `0`、`1` 或 `2` |
| `h-agent session format <id> [--json]` | — | stdout 上的日志版本、事件数与各类别计数，或一个 JSON 对象；只读 | `0`、`1` 或 `2` |
| `h-agent session migrate <old-dir> [flags]` | — | `import` 的别名：一个新的会话 id 与路径，或一个 JSON 对象 | `0`、`1` 或 `2` |
| `h-agent session export <id> [--out <path>]` | — | stdout 上的原始 JSONL，或写到 `--out` 文件（此时 stdout 为空） | `0`、`1` 或 `2` |
| `h-agent session fork <parentId> [flags]` | — | stdout 上新会话 id（或一个 JSON 对象），诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent session archive <sessionId> [flags]` | — | stdout 上一句话（或一个 JSON 对象），诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent config get [key] [--json]` | — | stdout 上的有效配置值，或整份有效配置 | `0`、`1` 或 `2` |
| `h-agent config set <key> <value>` | — | stdout 上一行 `key = value`，诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent trace <sessionId> [flags]` | — | stdout 上的摘要与时间线（或一个 JSON 对象） | `0`、`1` 或 `2` |
| `h-agent eval [flags]` | — | stdout 上的每任务一行结果，或一个 JSON 对象 | `0`、`1` 或 `2` |
| `h-agent verify [flags]` | — | stdout 上的每条命令一行结果，或一个 JSON 对象；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent pr [flags]` | — | stdout 上一份 Markdown PR 草稿，或一个 JSON 对象；诊断输出到 stderr；`--publish` 还会推送分支并创建 GitHub PR | `0`、`1` 或 `2` |
| `h-agent github <command>` | — | stdout 上的凭据状态、CI/PR 状态，或保存/删除/重跑确认；令牌本身永远不打印 | `0`、`1` 或 `2` |
| `h-agent index [flags]` | — | stdout 上的统计、命中或 JSON | `0`、`1` 或 `2` |
| `h-agent memory <command>` | — | stdout 上的活条目、追加的条目/forget 行，或一份 compact/purge 计划/报告 | `0`、`1` 或 `2` |
| `h-agent cost [flags]` | — | stdout 上的 token/成本报告或一个 JSON 对象；读不了的日志写 stderr | `0`、`1` 或 `2` |
| `h-agent goal <command>` | — | stdout 上的目标 id、状态块或 JSON | `0`、`1` 或 `2` |
| `h-agent schedule <command>` | — | stdout 上的任务 id、表格、发生时刻或 JSON | `0`、`1` 或 `2` |
| `h-agent job daemon [flags]` | — | stdout 上的守护进程启动行或 JSON；请求日志输出到 stderr | `0`、`1` 或 `2` |
| `h-agent job ensure [flags]` | — | stdout 上的守护进程复用/启动行或 JSON | `0`、`1` 或 `2` |
| `h-agent job rerun <id> [flags]` | — | stdout 上的 job 提交行或 JSON | `0`、`1` 或 `2` |
| `h-agent job kill <id> [flags]` | — | stdout 上的 kill 请求行或 JSON | `0`、`1` 或 `2` |
| `h-agent job stop [flags]` | — | stdout 上的停止行或 JSON | `0`、`1` 或 `2` |
| `h-agent job prune [flags]` | — | stdout 上的清理结果或 JSON | `0`、`1` 或 `2` |
| `h-agent plugin <command>` | — | stdout 上生成的骨架、清单列举、握手、工具输出、doctor 报告或导入摘要 | `0`、`1` 或 `2` |
| `h-agent source <command>` | — | stdout 上暂存/验证/提升的状态或回滚摘要 | `0`、`1` 或 `2` |
| `h-agent expert <command>` | — | stdout 上的名册表格、一条提示词或 JSON | `0`、`1` 或 `2` |
| `h-agent skill <command>` | — | stdout 上的技能表格、一份技能正文或 JSON | `0`、`1` 或 `2` |
| `h-agent subagent <command>` | — | 一个会话的子会话、某个会话之下的树、名字解析、耗时、恢复、中断、后端，或者 worker | `0`、`1` 或 `2` |
| `h-agent team <command>` | — | stdout 上的团队列举、worker 报告或工作板描述 | `0`、`1` 或 `2` |
| `h-agent market <command>` | — | stdout 上已安装的 bundle、搜索命中、安装或回滚结果或漂移 | `0`、`1` 或 `2` |
| `h-agent office <command>` | — | stdout 上的文档摘要、写入报告或 JSON；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent connector <command>` | — | stdout 上已安装连接器、检查结果或连接器自身输出；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent share <command>` | — | stdout 上的分享链接（view 或 chat）、分享列表或撤销结果；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent forge <command>` | `--json`（list/refresh） | stdout 上的 PR/MR 绑定行、绑定/刷新结果或解绑结果；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent voice <file>` | `--json`、`--provider <id>`、`--language <hint>` | stdout 上的转写文本（`--json` 时为 JSON）；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent voice --status` | `--json` | 当前选择与可用的 STT/TTS Provider、偏好与准备状态 | `0` |
| `h-agent voice --speak <text>` | `--out <wav>`、`--provider <id>`、`--voice <id>`、`--json` | 把单声道 PCM16 WAV 写入 `--out`；加 `--json` 输出 JSON 摘要 | `0`、`1` 或 `2` |
| `h-agent sdk [flags]` | `--workspace`、`--data-dir`、`--model`、`--mode` | stdout 每行一个 JSON-RPC 2.0 帧，不输出其他内容；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent auth <command>` | — | stdout 上的登录 URL/码、状态行或登出确认（浏览器登录 profile 只输出元数据，不输出 cookie 值）；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent mcp <command>` | — | stdout 上的授权 URL、状态块或登出确认；诊断输出到 stderr | `0`、`1` 或 `2` |
| `h-agent help` | `-h`, `--help`、完全不带参数 | stdout 上的用法文本 | `0` |
| `h-agent doctor` | — | stdout 上给人读的检查报告 | `0` 或 `1` |
| `h-agent doctor --json` | — | stdout 上的 JSON 报告 | `0` 或 `1` |
| `h-agent doctor --prune-profiles` | — | 删除旧版本创建的 Windows AppContainer profile，然后报告发生了什么 | `0` 或 `1` |
| `h-agent doctor --fix` | — | 把修好的内容记在报告里，再报告修完后的检查状态 | `0` 或 `1` |
| `h-agent update [flags]` / `h-agent update patch <old> <new> <out>` / `h-agent update auto <status\|enable\|disable\|run>` | `--json`、`--url`、`--timeout`、`--proxy`、`--install`、`--asset`、`--patch`、`--sha256`、`--pubkey`、`--signature`、`--target`、`--rollback`；`auto` 另有 `--interval-hours`、`--install` | stdout 上一行人类可读状态或一个 JSON 对象；诊断输出到 stderr；默认只读，`--install`/`--rollback` 以及 `auto enable`/`disable` 注册调度器除外 | `0`、`1` 或 `2` |

`h-agent session` 今天有五个已实现的子命令：`list`、`show`、`export`、`fork` 与
`archive`。`resume` 不是子命令，恢复是 `h-agent chat --resume <id>`（§2.3），因为在
一份已有日志上跑一个 chat 轮次不是一项独立操作。

`--version` 是一条快速路径：它不碰配置文件、数据目录、工作区或网络，所以在一个坏掉的环境里
它照样能用。

### 2.1 `h-agent --version`

stdout，恰好一行：

```text
h-agent 1.0.1 (unknown) windows/amd64 rustc 1.100.1 (20ddd0171 2026-11-25)
```

格式：`h-agent {version} ({commit}) {os}/{arch} {rustVersion}`，后面跟一个 `\n`。`{rustVersion}`
是构建这个二进制时所用的 Rust 编译器版本；重新实现应当在自己的运行时版本处打印它，若没有
运行时版本就打印 `unknown`。不会往 stderr 写任何东西。退出码 `0`。

### 2.2 `h-agent help`

不带参数的 `h-agent`、`h-agent help`、`h-agent -h` 与 `h-agent --help` 都把这同一段文本打到
**stdout** 并退出 `0`。这段文本是：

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

精确地说：第一行用的是 em dash（U+2014），其后有一个空行；二十五条缩进两个空格的命令行，用填充
让描述都从同一列开始；然后一个空行，最后是 `docs:` 那行。整块以一个 `\n` 结尾。不会往 stderr
写任何东西，也不会发生任何配置或文件系统访问。

`crates/cli/tests/cli/observability.rs` 把这段文本与二进制打印的常量逐字节钉住，所以两者不会漂移：加一个命令
意味着在同一次改动里编辑那个常量、这一块和那个测试。

### 2.3 `h-agent chat [flags] [prompt]`

对着工作区跑一个 agent 轮次，并把模型的答案流式写到 stdout。`h-agent "<prompt>"` 是同一条命令的
简写（§2.5 解释了什么时候第一个参数是 prompt，而不是一个打错的子命令）。

```text
$ h-agent chat "summarize internal/session"
The session package owns the append-only event log…
h-agent chat: model=gpt-4o-mini sandbox=workspace-write tools=21 approve=never
h-agent chat: session=20260101-120000-a1b2c3
h-agent chat: log=C:\Users\Administrator\.h-agent\sessions\20260101-120000-a1b2c3.jsonl
h-agent chat: turn=1 steps=1 reason=completed usage in=812 out=233 total=1045
```

stdout/stderr 的分工是契约：

- **stdout** 只承载助手文本，别的一律不放。分片是到达即写，所以答案是流式的；每个分片之后没有
  换行。如果这一轮产生的文本不以 `\n` 结尾，就在最后一个分片之后补上恰好一个 `\n`，好让 shell
  提示符从新的一行开始。在吐出部分文本之后才失败的一轮，会保留那段文本，并在诊断之前得到那个
  换行。工具输出永远不进 stdout：工具的 `fs_read` 结果、`shell` 命令的 stdout、以及一个审批
  问题，都是诊断，不是答案。
- **stderr** 承载每一条诊断，一行一条，全部以 `h-agent chat: ` 开头。给了 `--ssh` 时，
  先是 `remote shell on <target> at <workspace>; the fs.* tools still use the local workspace`（带 `--ssh-fs` 时末句是 `fs_* tools operate on that host`）。顺序是：
  `model={id} sandbox={mode} tools={n} approve={mode}`、`session=`、`log=`，然后——仅当 stderr
  是终端且没有 `--json`——`budget: elapsed every 15s, checkpoint at 60s, landing at 120s (advisory; nothing is cancelled)`，
  然后是 `turn={n} steps={n} reason={r} usage in={n} out={n} total={n}`，然后在这一轮失败时给一条
  一行的失败诊断，再然后为本轮每个运行时 `error` 事件给一行
  `error category=… code=… retryable=… next=…`，再然后——仅当某次工具调用因为
  `--approve=never` 留下没人可问而被拒时——一条提示行，点名工具与目标，并指向
  `--approve=prompt` 与 `--approve=always`。只要这一轮开始了，汇总行就会打印，包括失败与
  Ctrl+C 的情形。交互式长回合还会每 15 秒打印
  `h-agent chat: elapsed=15s turn=… step=… tool=…`，在 60 秒时打印一次
  `h-agent chat: CHECKPOINT elapsed=60s …`，并在 120 秒时打印一次
  `h-agent chat: LANDING elapsed=120s …`；checkpoint 与 landing 都只是提醒，永不取消调用。
  最后一行同时报告两者：
  `h-agent chat: elapsed=…s total checkpoint=yes|no landing=yes|no`。在
  `--approve=prompt` 下问到并作答的审批也走 stderr，每条之后跟
  `h-agent chat: approval: allow`、`h-agent chat: approval: allow (session)` 或
  `h-agent chat: approval: deny`。
- 因此 `h-agent chat "q" > answer.txt` 只捕获答案，而 `2> err.txt` 只捕获诊断（加上任何工具或
  审批文本）。

`usage` 数的是这一轮累加的 token：`in` 是 prompt token，`out` 是 completion token，`total`
是两者之和（缓存 token 不计入）。

#### 提示词

- flag 之后的位置参数以单个空格连接：`h-agent chat --model m fix the bug` 的 prompt 是
  `fix the bug`。flag 可以在 prompt **之前或之后**：`cmd/forge/flags.go`（`reorderFlags`）在
  `flag` 解析它们之前把 flag 挪到位置参数前面，让每个带值 flag 紧挨着它的值，并尊重 `--`
  终止符（`--` 之后的一切都保留为 prompt 文本，即使它以 `-` 开头）。它认识的带值 flag 有
  `--model`、`--session`、`--resume`、`--fork`、`--system`、`--workbench`、`--approve`、
  `--sandbox`、`--ssh`、`--ssh-workspace` 和 `--daemon`；
  未知 flag 出现在哪里都仍然是错误。
- 没有位置参数时，stdin 被读到 EOF，末尾的 `\r`/`\n` 被去掉：`echo hi | h-agent chat` 和
  `h-agent chat < prompt.txt` 都能用。这一点加上 `--approve=prompt` 的审批问题，是 `h-agent`
  读 stdin 的全部路径。
- 空的或只含空白的 prompt 是用法错误：退出 `2`，stderr 上是
  `h-agent chat: empty prompt: pass it as an argument or pipe it on stdin`，且不创建会话文件。
- 出现在 `--` 之前的任何位置的 `-h` / `--help` 会把这条命令的用法文本
  （`usage: h-agent chat [flags] [prompt]` …）打到 stdout 并退出 `0`。

#### flag

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `--model` | string | 配置里的 `model` | 按原样发给 provider 的模型 id。flag 与配置都没有时：退出 `1`，`h-agent chat: no model configured: …`，且在任何网络调用之前。 |
| `--session` | string | 生成的 | 会话 id，它同时也是日志文件名。必须匹配 `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`；否则退出 `2`，`h-agent chat: invalid --session "…": …`，这个判定发生在配置、stdin 或任何文件访问之前。已存在的 id 会追加到那个会话的日志。 |
| `--system` | string | 空 | 这一轮的额外指令，接在工作台提示词下面、用一条 `---` 分隔。组装后的提示词作为第一条模型消息发送，并记进 `session/start`（`system`，会被裁剪；裁过就带 `systemTruncated` 与 `systemBytes`）。工作台提示词为空且没给 `--system` 时，完全没有 system 消息。 |
| `--workbench` | string | `general` | 这个会话跑在哪个能力包下：它提供系统提示词并过滤工具注册表（`docs/decisions/15-workbenches.md`）。**日志里记着的包赢过这个 flag**，所以 `--resume` 会保留通过 API 切过去的包。未知 slug 是用法错误：退出 `2`，`h-agent chat: unknown --workbench "…": this build offers general, chat, coding, writing, ptc`。包点名了本构建没有的工具、或日志记着本构建不提供的包，都在这一轮开始前退出 `1`。 |
| `--approve` | string 枚举 | `never` | 对沙箱策略标为 `ask` 的工具调用给出的同意：`never`（拒绝，不问任何人）、`always`（放行每一次调用，记录为 `flag:--approve=always`）、`prompt`（在 stderr 上提问，从 stdin 读一行）。任何其他值都是用法错误：退出 `2`，`h-agent chat: invalid --approve "…": use never, always or prompt`。 |
| `--no-tools` | bool | `false` | 让会话完全不带工具启动：请求不宣告任何工具（见下文“工具与审批”）。把它与 `never` 之外的任何 `--approve` 值组合都是用法错误，退出 `2`。 |
| `--json` | bool | `false` | 在 stdout 上写一个报告对象，而不是流式输出（见下文）。诊断仍然去 stderr。 |
| `--resume <id>` | string | — | 继续已存在的会话 `<id>`，而不是新起一个：下一个轮次号是日志里最高的轮次号加一，且模型能看到之前的对话。id 未知、日志在等待审批、或者另一个进程正在写这个会话时拒绝（退出 `1`）。与 `--fork` 和 `--session` 互斥。 |
| `--continue` | bool | `false` | 继续当前工作区里最新的会话：只读每个 `sessions/*.jsonl` 的第一条 `session/start`，比较 `workspace`；格式坏掉或属于别的工作区的日志跳过。找不到时退出 `1`：`h-agent chat: --continue found no session in this workspace`。与 `--session`、`--resume`、`--fork` 互斥。 |
| `--retry-last` | bool | `false` | 当最后一轮以 `error` 结束、为 `cancelled`、为 `interrupted`、或仍开放时重跑它；需要 `--resume` 或 `--continue`，不接受提示词，并与 `--goal`、`--fork`、`--session` 互斥。提示词取该轮的最后一条用户消息。新轮次保留自己的编号，并记录 `attempt`（被重试轮次加一）与 `retryOf`；失败轮次永不改写。仍开放的轮次先按 `--resume` 相同的规则收尾为 `interrupted`，再重试。已完成的轮次、或没有用户消息的轮次会在任何模型调用前以退出 `1` 拒绝。 |
| `--cache-friendly` | bool | `false` | 缓存卫生预设：像 `--no-compact` 一样跳过压缩；第一次请求前把当前 `systemFingerprint` / `toolsFingerprint` 与该会话最新一条 `request/context` 比较，打印 `h-agent chat: cache: prefix unchanged (…)` 或 `h-agent chat: cache: prefix drift: …`。它不选会话、不续会话，要复用同一会话就与 `--continue` 或 `--resume` 连用；也不改线路声明的缓存模式、不额外发请求。 |
| `--daemon <url\|auto>` | 字符串 | — | 把这一轮交给已在运行的 `h-agent web` 宿主，而不是在本机构造 runtime。`auto` 表示 `http://127.0.0.1:8420`；只接受命名 `127.0.0.1` 或 `localhost` 的 `http://` URL。token 从 `<dataDir>/token` 读取，因此宿主或 token 不存在时退出 `1`。会话和日志都在宿主上，这个进程不打开本地日志，也不拿本地会话锁。`--model` 只在宿主新建会话时选模型；已有会话保留自己的模型，`--model` 与 `--resume`、`--session` 或 `--continue` 连用是用法错误。`--session` 必须是宿主上已经存在的会话，因为新会话的 id 由宿主分配。`--approve`、`--workbench` 与 `--json` 也受支持。`--approve=never` 把会话设为 `never`；`prompt` 与 `always` 使用宿主的 `web` 模式——`prompt` 在 stderr 上询问且需要终端，`always` 不问直接放行。`Ctrl+C` 会向宿主发送取消请求并以 `130` 退出。`--goal`、`--fork`、`--retry-last`、`--system`、`--no-tools`、`--sandbox`、所有 `--ssh*`、`--max-steps`、`--max-rounds`、`--no-compact` 和 `--cache-friendly` 都是用法错误：这些语义在宿主启动时就固定了。 |
| `--fork <id>` | string | — | 把会话 `<id>` 复制到它最后一个 `turn/end` 为止（也可以显式切在轮次内部，子会话会用合成修复记录闭合继承的尾部），形成一个新会话，并在那里跑这一轮；父日志永远不会被修改。`--session` 给这份拷贝命名（默认：生成的 id）。与 `--resume` 互斥。 |
| `--sandbox` | string 枚举 | 配置里的 `sandbox` | 本进程的限定模式：`read-only`、`workspace-write` 或 `full-access`。任何其他值都是用法错误：退出 `2`，`h-agent chat: invalid --sandbox "…": use read-only, workspace-write or full-access`，这个判定发生在任何文件访问之前。本机无法强制执行的模式会在这一轮开始前退出 `1`，并给出 `sandbox: mode "…" cannot be enforced on this host: …`。只被部分强制执行的模式会打印一行警告（§2.8）。 |
| `--ssh <target>` | string | — | 把 `shell` 命令发给一个 OpenSSH 目标（`user@host` 或 `~/.ssh/config` 里的别名），而不是在本机启动。必须同时给 `--ssh-workspace` 且 `--sandbox full-access`：远端进程不在 H-Agent 的本地沙箱里，受限模式会夸大实际强制的东西（退出 `2`）。OpenSSH 以 `BatchMode=yes` 和 `StrictHostKeyChecking=yes` 运行；缺 host key 或密钥是报错，绝不变成提示。默认情况下 `fs_*`、`read_image`、`read_media` 与 `read_pdf` 仍使用本地工作区。第一轮开始前，会在 `.h-agent` 下双向写一个标记并检查对端可见；不一致时退出 `1`，不会假装两边是同一棵树。两边都必须可写：只读远端树会以 `remote workspace is not writable` 退出 `1`，不被支持。带 `--ssh-fs` 时五个 `fs_*` 工具改操作远端主机；见该行。 |
| `--ssh-workspace <dir>` | string | — | SSH 主机上运行每条命令的绝对 POSIX 目录（`cd <dir> && /bin/sh -lc <command>`）。必须与 `--ssh` 同时给出；没有 `--ssh-fs` 时，远端树必须通过共享挂载或操作者管理的双向同步与本地工作区是同一棵活的可写树。一次性克隆或单向同步不够。 |
| `--ssh-port <n>` | integer | `~/.ssh/config` | 非默认 OpenSSH 端口，`1..65535`；需要 `--ssh` 与 `--ssh-workspace`。OpenSSH 收到 `-p <n>`。 |
| `--ssh-identity <path>` | string | `~/.ssh/config` | OpenSSH 的身份文件（`-i <path>`）；需要 `--ssh` 与 `--ssh-workspace`。该路径由 OpenSSH 读取，H-Agent 不读。 |
| `--ssh-fs` | bool | `false` | 把 `fs_read`、`fs_write`、`fs_edit`、`fs_glob` 和 `fs_grep` 移到 `--ssh-workspace` 主机，而不是本地工作区。`chat` 下这是整套 `fs_*`；`web` 下还会把浏览器文件树、打开/保存/还原、diff、搜索、终端与交付面板的“打开”动作移到同一棵远端树。远端集合还包括 `read_image`（8 MiB、返回 image part、下一轮经 SSH 重读）、`read_media`（同一套容器解析读远端文件头尾；`attach` 可带 ≤8 MiB 整文件；不跑 `frames`/`transcript`）、`environment`（读远端 `.h-agent/environment.json`）、`verify`（读同一份远端清单并在同一主机执行声明命令）、`present`（校验远端常规文件后把 `host:/workspace/...` 与 `remote {target, workspace}` 记进本地 manifest）、`worktree`（远端 `git worktree add/list/remove`；checkout 要用 `shell` 进入，因为 `fs_*` 仍固定在远端工作区），以及远端主机有 Node 22 + Chromium 时的 `browser_check`：helper、请求与截图都留在远端，报告带 `remoteTarget`/`screenshotRemotePath`；否则该工具缺席，启动说明会写明原因。`read_pdf` 与 `video_understand` 只在本地注册，此模式下没有远端 PDF 读取器或远端视频抽帧/转写读取器；远端 `read_media` 不跑 ffmpeg/ASR。需要 `--ssh`、`--ssh-workspace` 与 `--sandbox full-access`。此模式下 `chat` 的本地 `fs_*`、`read_image`、`read_media`、`read_pdf`、`environment`、`present` 不注册（远端 `read_media` 替代本地实现）；`shell` 是远端兜底。启动探测只检查远端工作区可写（`check_remote_workspace`），不要求本地共享树。远端工作区缺失或不可写时退出 `1`，错误以 `remote workspace ... is not writable` 说明。 |
| `--ssh-sandbox` | bool | `false` | 要求一个真正的远端命令沙箱，与 `--sandbox` 分开（后者仍必须是 `full-access`，因为它管的是本地工具）。探测 SSH 主机上的 `bubblewrap`，把每条 `shell` 命令放进 `bwrap --ro-bind / / --bind <workspace> <workspace> --tmpfs /tmp --dev /dev --proc /proc --unshare-pid --die-with-parent --new-session`，`HOME=<workspace>/.h-agent/sandbox-home`、`TMPDIR=/tmp`。命令的 deadline 变成远端 `/usr/bin/timeout -k 2 <seconds>`；本地 SSH 的 deadline 晚三秒，只作为客户端断线的兜底。工具 meta 记 `remoteSandbox:"bubblewrap"` 与 `remoteSandboxFilesystem`/`remoteSandboxProcessTree`。探测失败时 `shell` 返回 `remote_sandbox_unavailable`，不启动命令；绝不静默退回无约束的远端账户。需要 `--ssh` 与 `--ssh-workspace`。它不隔离网络，也不约束浏览器终端或 `fs_*` 的路径检查。 |
| `--no-compact` | bool | `false` | 跳过这一轮开始前跑的那一趟压缩（§2.3“压缩”）。 |

`-flag` 与 `--flag` 两种拼写都被接受（`flag` 包）。未定义的 flag 会把 `flag` 包的错误和一段
简短的 flag 清单打到 stderr，并退出 `2`。

生成的会话 id 是 `YYYYMMDD-HHMMSS-xxxxxx`：本地时间按 `20060102-150405` 格式化，一个连字符，
然后是三个随机字节产生的六个小写十六进制数字。同一秒内的两次运行也不相同。日志路径是
`<dataDir>/sessions/<id>.jsonl`，其中 `<dataDir>` 来自配置（默认：`$H_AGENT_HOME`，否则
`~/.h-agent`）——也就是打印在 stderr 上的那个路径。

每一轮都追加到那份日志，日志遵循 [`events-v1`](events-v1.md)：`turn/start` … `turn/end`，
其中 `reason` 等于在 stderr 上报告的值，助手文本在 `assistant/message` 里。日志是只追加的；
`h-agent chat` 永不重写或删除它。

#### 恢复与 fork

两个 flag 都是在一份已经存在的日志上开始一轮。二者都不需要 agent 里新增代码路径：一轮总是从
日志重建它的历史，所以“继续”就是普通路径加上一个更旧的文件。

`--resume <id>` 打开 `<dataDir>/sessions/<id>.jsonl` 并继续它。追加的第一个轮次是日志里最高的
轮次号加一，且请求里带着之前的对话。恢复是契约的一部分，因为进程被杀正是恢复的正常理由：

- 末尾被撕裂的记录——`write` 中途崩溃——会被丢弃：文件被截回它最后一条完整记录，stderr 上说
  `h-agent chat: recovered session <id>: dropped <n> bytes of a torn final record`。那一点
  之前的每一个字节都不动。
- 没有 `turn/end` 的 `turn/start`（进程在轮次中途死了）通过追加修复记录来关闭：为每个
  没有结果的调用写失败的 `tool/result`（`ok=false`、`code="abandoned"`），为每个开着的
  步写 `step/end`，最后写 `reason="interrupted"` 的 `turn/end`。每一条都带
  `"synthetic": true`——这是修正性事件，永远不是重写。于是下一轮就是它之后的那一轮。
  旧日志可能把同一种情况记成 `reason="cancelled"` 加 `cancelledBy="cli:recovery"`；两者
  都表示宿主死时这个轮次还开着。stderr 上说
  `h-agent chat: recovered session <id>: closed turn <n>, which a dead process left open`。
  这里不发明模型输出：从未写下的助手消息保持缺席，合成的结果明确说明真实工具结果未知。

#### 压缩

在这一轮开始之前，只要配置了 provider 且日志里至少有 200 个事件（`compactMinEvents`；低于这个
下限就什么都不计划），`h-agent chat` 就会对日志跑一趟压缩（`session.CompactLog`）。它最多追加
一个 `compaction/summary` 事件（[`events-v1`](events-v1.md) §5.1），并且永不重写记录。事后如果
日志里有一个摘要区段，stderr 上说 `h-agent chat: compacted <n> events into a summary`；这趟
返回错误时说 `h-agent chat: compaction skipped: <err>`。跳过不是轮次失败，也不改变退出码。
`--no-compact` 完全跳过这趟，没有配置 provider 的运行也一样跳过。`h-agent web` 不做压缩。

`--resume` 选择拒绝，而不是让两个写者交错进同一份日志。下列每一种都退出 `1`，并且不创建、不
截断、不追加任何东西：

| 情形 | stderr | 操作者怎么办 |
| --- | --- | --- |
| `<id>.jsonl` 不存在 | `h-agent chat: no such session "<id>": <path> does not exist` | 核对 id，或者新开一个会话。 |
| 最新的轮次在等待审批 | ``h-agent chat: session "<id>" is waiting for approval "<approvalId>": answer it in `h-agent web`, or continue from a copy that stops before that turn with `h-agent chat --fork <id>` `` | 在 web 界面里回答它，或者 fork 越过它。 |
| `<id>.lock` 里写着一个活着的 pid | `h-agent chat: session is being written by another process: pid <n> is writing session "<id>": let that turn finish (or stop that process), then retry` | 等那一轮跑完，或者停掉那个进程。 |

锁是一个旁车文件 `<dataDir>/sessions/<id>.lock`，里面存着写者的 pid，用 `O_CREATE|O_EXCL`
创建，并在轮次结束时删除。pid 已死、无法解析、或者就是本进程的锁是过期的，会被接管。它是
建议性的：它管的是 `h-agent chat --resume` 对另一个 `h-agent chat --resume`，不管 `h-agent web`
——后者的轮次活在服务器的内存里，一个活着的 web 轮次在一个独立的 CLI 进程看来就像一个过期的
锁。数据目录里别的任何东西都不动，锁也不属于日志。

`--fork <id>` 写出一个**新**会话，它的日志是父会话事件逐字复制到一个切点为止，然后在那里跑这
一轮。切点默认是父会话最后一个 `turn/end`，所以 fork 从不在轮次中途开始，也从不继承一个打开
的轮次。被复制的记录保留自己的信封与 payload；只有 `session` 字段被改写为新 id，`seq` 从 `1`
重新编号，头部记录多出 `forkedFrom`、`forkedAtSeq` 与 `forkedAt`（[`events-v1`](events-v1.md)
§4.1）。整个操作期间父日志是只读的：事后它的字节完全相同，fork 也从不截断父日志里被撕裂的
尾部。

`--fork` 对不存在的父会话、或 `--session` 指定的一个日志已存在的 id 予以拒绝（退出 `1`，什么
都不创建）——拷贝永不覆盖日志，所以请另选一个 id。`h-agent chat --fork` 还会在这一轮自己的行
之前，往 stderr 打印
`h-agent chat: forked <parent> at seq <n> into session <new> (<events> events)`。

#### 工具与审批

`h-agent chat` 构建工具流水线，并在每次模型调用时把它宣告出去。工作区是本进程的当前目录，在
会话日志被打开之前用 `os.Getwd` 解析；如果那一步失败，命令以 `h-agent chat: working directory: …`
退出 `1`，而不是回退到一个空路径。同一个值被传给 agent（记录在 `session/start` 里）和工具
执行器。

本地无论什么配置都注册二十七个工具：六个文件/进程工具（`fs_read`、`fs_write`、`fs_edit`、`fs_apply_patch`、`fs_glob`、`fs_grep`）、
`read_image`、`read_pdf`、`read_media`、`video_understand`、`data_inspect`、`data_query`、`chart`、`office_read`、`office_write`、`office_edit`、`office_merge`、`office_split`、`shell`、`todo_write`、`progress`、`environment`、`verify`、`present`、`worktree`、`checkpoint`、`repo_map`。
调用者提供执行器时 `job` 加入，后台命令不能成为绕过沙箱的第二条路；提供会话日志时 `session_trace`
与三个上下文工具加入；本机有 Node 22 与 Edge/Chrome/Chromium 时 `browser_check` 与 `browser_session`
加入；`lsp.servers` 至少有一个可用服务器时 `lsp` 加入；`H_AGENT_ASR_CMD` 非空时 `transcribe` 加入；`H_AGENT_IMAGE_CMD` 非空时 `image_gen` 加入；设置 `H_AGENT_EMAIL_ADDRESS`、`H_AGENT_EMAIL_PASSWORD` 且至少设置 `H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_SMTP_HOST` 之一时 `email` 加入（`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 可选 `implicit` 默认、`starttls` 或显式 `none` 明文；端口隐式为 993/465、starttls 为 143/587、none 为 143/25，可由 `H_AGENT_EMAIL_IMAP_PORT`/`H_AGENT_EMAIL_SMTP_PORT` 覆盖；可选 `H_AGENT_EMAIL_CA_FILE` 追加可读 PEM 根证书；纯网络工具，`--ssh-fs` 下仍注册）；`pty` 只在 Windows/Unix 的 `full-access` 加入。
`--ssh-fs` 下无条件集合成员不同：五个远端 `fs_*`、远端 `read_image`、远端 `read_media`、`environment`、`verify`、`present`、
`progress`、`worktree`、`shell` 与 `todo_write`；`verify` 读远端清单并在同一主机执行声明命令；只有 SSH 主机探测到 Node 22 与 `/usr/bin/google-chrome` 时，
`browser_check` 才加入，否则启动说明会写明原因。`checkpoint`、`repo_map`、`lsp`、`browser_session`、
`pty`、本地 `read_media`、`read_pdf` 与 `video_understand` 不加入该集合；`data_inspect`、`data_query`、`chart` 与五个 `office_*` 工具只在本地，所以同样缺席；`job` 也缺席，因为本地没有可供它使用的执行器。远端 `worktree` 的
checkout 在远端 `.h-agent/worktrees/<name>`，但 `fs_*` 的活动根不变，模型要用 `shell` 进入它。
远端 `present` 仍把记录追加到本地 data directory 的 manifest，记录路径是 `host:/workspace/...`，
并带 `remote {target, workspace}`，交付面板据此通过同一条远端文件面打开它。流水线随后再加上
M5 桥接与已配置的平台能力所贡献的东西。stderr 上的 `tools={n}` 是注册表里一切东西的计数，
桥接包含在内，所以它随配置增长；这一轮能做什么，以宣告出来的工具清单为准，不是一个背下来的数字。

- 任何会写会话日志的面上再加四个——也就是 `h-agent chat` 与 `h-agent web`：`session_trace` 读同一份
  append-only 日志，`compress`、`decompress` 和 `search_context` 回答关于正在被写的那份日志的
  问题，且永不编辑它（[`events-v1`](events-v1.md) §4.0.3）。一个不给 wiring 任何日志的调用者
  拿不到它们中的任何一个，因为一个块是指向某份具体日志的地址，而一个解析不到日志的工具就是个陷阱；

- 当本机有 Node 22 与 Edge/Chrome/Chromium 时的 `browser_check` 与 `browser_session`。否则这些
  工具缺席：它们的运行时是平台能力，一个只能失败的工具是模型会反复掉进去的陷阱；
- 当 `lsp.servers` 至少有一个命令存在的服务器时的 `lsp`；命令缺失的服务器被跳过，而不是变成一个
  每次调用都失败的工具；
- 只在 Windows/Unix `full-access` 下的 `pty`。受限模式没有能在 ConPTY `CreateProcessW` 或 Unix
  fork/exec 伪终端之前装好限制的执行器，所以它拿不到终端，而不是拿一个标签骗人的无约束终端；

- 每个 MCP 工具一个工具，命名 `mcp__<server>__<tool>`，其中 `_` 转义为 `__`，`.` 转义为
  `_dot_`（[`m5-surface`](m5-surface.md) §5），任何模式下策略都是 `ask`；
- 当 `skills.roots` 产出至少一个可用的 `SKILL.md` 时的 `skill`；
- 当 `subagent.maxDepth` 大于零时的 `subagent`；
- 当网络客户端能被构建出来时的 `web_fetch`，以及当 `search.endpoint` 被设置或
  `search.provider` 为 `duckduckgo`/`bing` 时（§2.5）的 `web_search`；`research`
  （搜索 + 抓取 → 带引用的 Markdown 报告）随 `web_search` 一起注册，因为它编排的就是
  这个搜索端点；
- 永远有的 `present`，因为每个命令都有一个数据目录来记录一个被展示的文件；
- 当 `plugins.enabled` 列出一个能加载的插件时，每个插件工具一个工具，命名
  `<plugin>.<tool>`；任何模式下策略都是 `ask`；
- 当专家名册里至少有一位可召唤的专家时的 `expert`；
- 当 `team.maxParallel` 大于零且名册里有一个团队时的 `team`；任何模式下策略都是 `ask`，因为
  它启动的每一个 worker 都要花钱。

一个建不起来的能力是一个**缺席**的工具，而不是一个会失败的工具：模型读工具清单，就知道这一轮
能做什么。一个坏的 `caFile` 会让 `web_fetch` 和 `web_search` 缺席，并往 stderr 写一条警告。

`--json` 的 `tools` 是所宣告的一切的排序名字列表，桥接包含在内。一个配置坏了的 MCP 服务器或
技能根从来不是致命的：那个桥接不贡献任何东西，并往 stderr 写一条警告。下面的表是那二十七个无条件
工具、受执行器门控的 `job`、搭在会话日志上的那四个工具、条件式平台工具，以及 `skill` 与
`subagent` 两个桥接的策略。

| 工具 | 沙箱策略 `read-only` | `workspace-write` | `full-access` |
| --- | --- | --- | --- |
| `fs_read`、`fs_glob`、`fs_grep`、`data_inspect`、`data_query`、`read_image`、`read_pdf`、`read_media`、`video_understand`、`office_read`、`repo_map` | allow | allow | allow |
| `environment` | allow | allow | allow |
| `fs_write`、`fs_edit`、`fs_apply_patch` | deny | allow，但仅限工作区内部 | allow |
| `chart`、`office_write`、`office_edit`、`office_merge`、`office_split` | deny | allow，但仅限工作区内部 | allow |
| `checkpoint` | deny | allow | allow |
| `todo_write` | deny | allow | allow |
| `progress` | allow | allow | allow |
| `shell` | deny | allow，但仅限工作区内 | allow |
| `job` | deny | allow，但仅限工作区内 | allow |
| `verify` | **ask** | allow，但仅限工作区内 | allow |
| `browser_check`、`browser_session` | **ask** | **ask** | allow |
| `lsp` | **ask** | **ask** | allow |
| `transcribe` | **ask** | **ask** | allow |
| `image_gen` | deny | **ask** | allow |
| `email` | **ask** | **ask** | **ask** |
| `pty` | deny | deny | allow |
| `worktree` | deny | **ask** | allow |
| `present` | allow | allow | allow |
| `compress`、`decompress`、`search_context`、`session_trace` | allow | allow | allow |
| `skill` | allow | allow | allow |
| `subagent` | **ask** | **ask** | **ask** |
| `web_fetch`、`web_search`、`research` | **ask** | **ask** | allow |
| 未列出的任何工具 | deny | deny | allow |

`read_media` 的 `allow` 只覆盖容器元数据。调用里带 `frames` 或 `transcript` 时，
两种受限模式都会把它变成 **ask**：这两个动作会启动操作者提供的 ffmpeg 或 ASR 命令，
那是进程而不是文件读。`read_image` 同样分两种：普通读图是 **allow**，带 `ocr: true` 时
两种受限模式都变成 **ask**，因为它启动操作者提供的 OCR 命令（默认 Tesseract）；非法
`lang` 在启动任何进程前以 `bad_args` 拒绝。缺少 OCR 命令或可执行文件返回
`ocr_unavailable`；退出码非零、输出超限或不是 TSV 返回 `ocr_failed`。`transcribe` 启动自己的操作者提供 ASR 命令，
两种受限模式同样变成 **ask**。它读取本地音频路径；命令来自 `H_AGENT_ASR_CMD`（模板必须含 `{input}`，可选 `{start}`/`{end}` 接收分段起止秒数）。长音频按有界上限分段，逐段带上起止范围调用，段文本合并为带每段 start/end 与全文的转写；分段临时文件调用结束即删除。非音频容器（WAV/MP3/FLAC/OGG/MP4/MOV/M4A/AVI/MKV/WebM 魔数之外）在启动引擎前以 `binary` 拒绝；缺命令或无法启动返回 `asr_unavailable`；退出码非零、超时、输出超限或无可用文本返回 `asr_failed`。全文 40000 字符封顶并标 `transcribedTruncated`，`meta` 记录段数、时长、引擎、字符数与截断标记。`H_AGENT_ASR_CMD` 未设置时工具缺席，`--ssh-fs` 下不注册。`full-access` 与
其他命令一样保持 allow。`image_gen` 是图像对应物：它启动来自 `H_AGENT_IMAGE_CMD` 的操作者本地命令，所以
`workspace-write` 变成 **ask**，`read-only` 因会写输出图片而拒绝。模板必须包含 `{prompt}` 与 `{path}`；
可选 `{input}`、`{negative}`、`{width}`、`{height}`、`{seed}` 按参数或默认值（1024x1024，边长 64–4096）填入。
编辑时传 `input`，模板必须含 `{input}`，并在启动命令前拒绝非图片源文件。引擎先写同目录临时文件，
只有嗅探为 PNG/JPEG/WebP/GIF/BMP/TIFF/ICO 且不超过 64 MiB 才采用；非零退出、超时、输出超限或
非图片字节返回 `image_failed`，目标已存在且未传 `overwrite: true` 返回 `image_exists`；缺命令或模板
不合法返回 `image_unavailable`。`H_AGENT_IMAGE_CMD` 未设置时工具缺席，`--ssh-fs` 下不注册。
`video_understand` 是一等视频证据读取工具：用与 `read_media` 相同的解析器检查本地 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS 容器，
经操作者提供的 ffmpeg 按时间点抽最多 12 帧静帧（默认 4 帧，`frames: 0` 跳过抽帧）作为 image part 返回，
并在音频轨与 `H_AGENT_ASR_CMD` 可用时经同一 `transcribe` 引擎附上转写。`transcript` 在视频有音轨且
ASR 已配置时默认开启；显式 `transcript: true` 但无音轨返回 `bad_args`，缺引擎返回 `asr_unavailable`；
缺 ffmpeg 返回 `media_decoder_unavailable`，纯音频文件或参数越界返回 `bad_args`，损坏容器返回
`media_malformed`。仅元数据（`frames: 0`、`transcript: false`）时基础决策为 `allow`；抽帧或转写会让
两种受限模式变成 **ask**，`full-access` 保持 `allow`。与其他路径读取工具一样接受 `escalate: true`
读取一个工作区外路径；不内置视频模型、不调用云端，`--ssh-fs` 下不注册。
`attach` 把整个文件（最多 8 MiB）作为 Audio/Video part 返回；
它仍是读，所以沿用同一行。Gemini 原生收音频和视频，OpenAI Chat/Responses 原生收
WAV/MP3 音频；Anthropic 与 OpenAI 的视频路径会在提示词里写一条明确的 omission 注记。

`email` 是本地 IMAP/SMTP 工具，动作为 `list`、`search`、`read`、`send`、`draft`、`mark`、`move`、`delete`、`attachment`。凭据只来自操作者环境（`H_AGENT_EMAIL_ADDRESS`、`H_AGENT_EMAIL_PASSWORD`，可选 `H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_IMAP_PORT` 与 `H_AGENT_EMAIL_SMTP_HOST`/`H_AGENT_EMAIL_SMTP_PORT`），不进入 schema 或参数。`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 选择隐式 TLS（默认，端口 993/465）、显式 `starttls`（端口 143/587；IMAP 在 `LOGIN` 前发 `STARTTLS`，SMTP 升级后重发 `EHLO`）或显式 `none` 明文（端口 143/25；凭据明文过线，仅限可信本地/测试服务器）。不会静默回退明文，服务器未宣告 SMTP `STARTTLS` 时拒绝。可选 `H_AGENT_EMAIL_CA_FILE` 在公网根之外追加可读 PEM 根证书，不可读或空包视为配置不完整、工具缺席。`list`/`search`/`read`/`attachment` 用 `EXAMINE` 与 `BODY.PEEK` 不标记已读，`read` 解码 RFC 2047、multipart、base64/quoted-printable 并把 HTML 转为文本（截 20000 字符），同时列出附件名/类型/字节数（`meta.attachments`）。`search` 接受可选 `query`：空白分隔的项隐式 AND；裸词和引号短语搜 `TEXT`；`from:`/`to:`/`subject:`/`body:`/`text:` 搜对应字段；`since:`/`before:` 接受严格 `YYYY-MM-DD` 日期；`larger:`/`smaller:` 接受字节或 `K`/`M`/`G`；裸 `seen`/`unseen`/`flagged`/`unflagged` 映射 flag；前缀 `-` 用 `NOT` 否定。坏语法、未知字段、空值、控制字符、超过 512 字符或超过 16 项在联网前返回 `bad_args`；空查询为 `UID SEARCH ALL`，非 ASCII criteria 加 `CHARSET UTF-8`，`meta.criteria` 记录翻译后的 criteria。`send` 接受 1–20 个去重 addr-spec 收件人、单行主题（非 ASCII 用 RFC 2047 UTF-8）、`body` 与可选 `html`（各 ≤200000 字节，且发送时至少一项非空；只给 `html` 时用 `h_agent_net::to_text` 派生纯文本回退）与可选工作区 `attachments`（最多 10 个、各 ≤10 MiB、合计 ≤20 MiB，base64，文件名附 RFC 2231 UTF-8 `filename*`）。HTML 邮件生成 `multipart/alternative`（纯文本+HTML），带附件时嵌在外层 `multipart/mixed` 中，`meta.html` 标记是否含 HTML；SMTP 在服务器仅宣告 `AUTH PLAIN` 时用 `AUTH PLAIN`，否则 `AUTH LOGIN`；`draft` 校验可选 `to`/`subject`/`body`/`html`/`attachments`（至少一项）后 `APPEND` 到默认 `Drafts`（带 `\Draft` 标记）；`mark` 要求显式 `seen` 布尔并用 `SELECT` + `UID STORE <uid> ±FLAGS.SILENT (\Seen)`；`move` 用 `SELECT` + `UID MOVE <uid> <target>`；`delete` 用 `SELECT` + `UID STORE +FLAGS.SILENT (\Deleted)` + `UID EXPUNGE`（要求 UIDPLUS）；`attachment` 按 `name`（不区分大小写，单附件可省）从 UID 选一个附件保存到工作区相对 `path`，拒绝绝对路径/`..`/逃逸，≤10 MiB。附件名支持 RFC 2231 `filename*` 百分号解码；配置缺失或不合法返回 `email_unavailable`；网络、认证或协议失败返回 `email_failed`。三种模式策略均为 **ask**。边界：`none` 明文是显式选择且仅限可信本地/测试服务器；`move`/`delete` 依赖服务器支持 `UID MOVE`/`UID EXPUNGE`、不支持 IPv6 方括号主机；协议状态机（含 STARTTLS、显式明文回环 IMAP/SMTP、AUTH PLAIN、APPEND literal、查询语法与 HTML/附件往返）用脚本化流测试，未做真实 TLS 邮箱联调。

`workspace-write` 要么装上真的文件系统约束，要么拒绝启动；`shell` 之所以 allow，是因为
边界由执行器守住，不是由审批弹窗守住。`job` 同理，且没有执行器时根本不注册；它的子进程
和 `shell` 受同一层约束。`worktree` 仍然 ask，因为它改的是 shell 碰不到的
仓库状态。

`job` 没有自己的事件类型。每个作业在 `.h-agent/jobs/<id>.json` 写一份 manifest，在
`.h-agent/jobs/<id>.log` 写日志；重启后 `list`、`status` 与 `output` 会读这些 manifest。
属于旧进程的记录一律报成 `orphaned`，绝不报 `running` 或 `exited`；活过旧进程的子进程不能被
新进程接管、resume 或 kill。工作区里有活 daemon 的 manifest 并不能证明它拥有更早那条
`running` manifest：恢复出来的记录只有在新鲜 run 记录指明 owner 仍存活且租约未过期时才
升为 `running`。manifest 是恢复元数据，不是 daemon：没有跨进程 registry，也没有
live handle。`action=rerun`（以及 `h-agent job rerun <id>`）是显式的恢复入口：用相同命令、
描述与超时启动一个新 job，在新 manifest 与结果 meta 里记下 `rerunOf`，旧 manifest 与日志
保持不动；它不是原地 resume，仍在运行的 job 会被拒绝，必须先 kill。

`job` 的 `start` 在轮次同时有会话日志和数据目录时也接受 `idempotencyKey`。它是可选的，
而且只有 `start` 接受。key 的身份包含会话、workspace、命令、超时与沙箱名，receipt 落在
`<dataDir>/receipts/job/`。第一次 start 在发出任何进程或 daemon 请求之前认领 key，结束后
记录返回结果，包括 job id。同 key、同身份的重试返回该结果并标
`meta.idempotentReplay=true`，不会再启动任何东西；只找到 `started` 的重试返回
`idempotency_ambiguous`，也不会启动，因为 job 可能已经存在——先查 `action=list`，再决定
是否用新 key。把同一个 key 用在不同的命令、超时或沙箱上是 `idempotency_conflict`，读不出来
的 receipt 同样按 ambiguous 处理。如果 start 已经返回但 receipt 写不下去，输出会保留，设置
`code=idempotency_receipt_failed`，并留下 `started` 认领。没有 receipt store 的轮次带 key
会以 `idempotency_unavailable` 被拒绝，绝不静默地当成无 key。重放返回原来的 job id，但不会
验证 job 是否仍在运行；状态仍以 `action=status` 与 manifest 为准。

`present` 在轮次同时有会话日志和数据目录时也接受 `idempotencyKey`。key 的身份包含会话、
workspace 和解析后的文件（本地），或者远端主机、远端 workspace 与相对路径（远端）；
receipt 落在 `<dataDir>/receipts/present/`。第一次 handoff 在追加
`presented.jsonl` 之前认领 key，写完这一行之后记录返回结果。同 key、同身份的重试返回该
结果并标 `meta.idempotentReplay=true`，不会再追加；只找到 `started` 的重试返回
`idempotency_ambiguous`，也不会追加，因为那一行可能已经存在。把同一个 key 用在另一个文件、
主机或 workspace 上是 `idempotency_conflict`，读不出来的 receipt 同样按 ambiguous 处理。
如果这一行已经写入但 receipt 写不下去，输出会保留，设置
`code=idempotency_receipt_failed`，并留下 `started` 认领。没有 receipt store 的轮次带 key
会以 `idempotency_unavailable` 被拒绝。重放不会重新检查文件是否还在、大小是否仍然相同；
它返回记录下来的 handoff。

外部动作工具在轮次同时有会话日志和数据目录时共用同一套幂等契约。MCP 桥接中的非只读工具
（未被服务器 `read_tools` 列为只读的写工具与未分类工具）接受 `idempotencyKey`，receipt 落在
`<dataDir>/receipts/mcp/`，作用域包含服务器名、远端工具名与 `approved_escalation`；key 在转发
前被剥掉，绝不发送给 MCP 服务器；只读 MCP 工具保持原 schema 与参数、不套包装。`transcribe`
与 `image_gen` 接受 key，receipt 分别落在 `<dataDir>/receipts/transcribe/` 和
`<dataDir>/receipts/image_gen/`；`email` 的写动作（`send`/`draft`/`mark`/`move`/`delete`/`attachment`）接受 key，receipt 落在
`<dataDir>/receipts/email/`（`list`/`search`/`read` 拒绝 key）。同 key 同请求的重试返回记录并标
`meta.idempotentReplay=true`，不再调用远端服务器或外部引擎；只找到 `started` 返回
`idempotency_ambiguous`，不同请求复用 key 返回 `idempotency_conflict`，读不出来的 receipt 按
ambiguous 处理，非字符串 key 返回 `bad_args`，没有 receipt store 的轮次带 key 返回
`idempotency_unavailable`。没有 store 时 schema 不广告 `idempotencyKey`。

`fs_edit` 在轮次同时有会话日志和数据目录时也接受 `idempotencyKey`，本地与远端工具集都是。
key 的身份包含会话、workspace、路径、`old`、`new`、`replaceAll`，以及本地是否获批离开
工作区，或远端主机与 workspace；receipt 落在 `<dataDir>/receipts/fs_edit/`。第一次调用在
读写文件之前认领 key，写入之后记录结果。同 key、同身份的重试返回该结果并标
`meta.idempotentReplay=true`，不再碰文件；只找到 `started` 的重试返回
`idempotency_ambiguous`，也不编辑，因为第一次编辑可能已经落盘。把同一个 key 用在另一个
路径、另一段文本、另一台主机或另一个远端 workspace 上是 `idempotency_conflict`，读不出来
的 receipt 同样按 ambiguous 处理。如果编辑已经完成但 receipt 写不下去，输出会保留，设置
`code=idempotency_receipt_failed`，并留下 `started` 认领。没有 receipt store 的轮次带 key
会以 `idempotency_unavailable` 被拒绝。不带 key 时，`fs_edit` 保持原行为：`old` 已经不存在
就是错误，不会猜成“已经应用过”的成功。

`fs_apply_patch` 在同样条件下接受同一个 key，receipt 落在
`<dataDir>/receipts/fs_apply_patch/`。它先解析 patch 语法并认领 key，然后才读目标文件、
建 checkpoint，所以同 key 同 patch 文本的重放直接返回记录，不再解析 hunk，也不再碰文件。
规划失败会作为 `done` 结果记录，因为那次尝试没有写入；进程在记录结果前死亡会留下
`started`，下一次调用报告 `idempotency_ambiguous`。同一个 key 用在另一个 patch 或
workspace 上是 `idempotency_conflict`。

`browser_session` 是每个工具实例一个持久页面，由同一份 Node helper 的 `--serve` 模式驱动。
已有会话时 `start` 返回 `browser_session_exists`；`close`、Drop 或进程退出都会杀掉 helper
与浏览器。它接受与 `browser_check` 相同的 loopback 与工作区 `file://` URL，只有
`allowRemote:true` 才放开普通 `http(s)`；截图路径必须留在工作区内。会话状态是进程本地的：
重启就丢，也不为它发明事件类型。

`lsp` 是只读的，只启动 `lsp.servers` 点名的服务器。动作是 `symbols`、`definition`、
`references`、`hover` 与 `diagnostics`；位置是 1-based 行与 UTF-16 列。`diagnostics` 走
pull `textDocument/diagnostic`；服务器不支持时返回 `lsp_unsupported`，而不是一份空诊断。
命令缺失的服务器在注册工具前就被跳过，`doctor` 只警告、不拒绝启动。服务器 stderr 被丢弃，
不写日志。

`pty` 是真实伪终端（Windows ConPTY / Unix `openpty`+`fork`+`execvp`），不是假装终端的管道：
`start`/`read`/`write`/`resize`/`kill`/`status`/`list`，最多四个会话，输出写到
`.h-agent/pty/<id>.log`，8 MiB 封顶、按字节偏移读。
它只在 `full-access` 注册，因为当前 Windows 执行器装不进 pseudoconsole 的
`CreateProcessW`，Unix 沙箱也无法包裹 fork/exec 的伪终端；`read-only` 与 `workspace-write`
显式 deny。会话表是进程本地的，重启后旧 id 返回 `pty_not_found`。

`shell` 还接受 `escalate: true`。这个参数不改变沙箱模式放行什么：在 `read-only` 下调用仍然
被拒绝，在 `workspace-write` 下普通的 shell 调用仍然 allow。它做的事是把一次本来会 allow 的
调用变成恰好一次 `ask`，理由写明这条命令会在沙箱之外、以操作者的权限运行。只有肯定的回答
才会给这一次调用设置 `Call.approved_escalation`（该字段带 `#[serde(skip)]`，所以任何模型
参数都设不了它）；没有这份证明时，工具拒绝 `escalate`，返回
`escalation_requires_approval`，并且不启动进程。获批的那次调用只对这条命令跳过沙箱，报告
`meta.escalated=true` 与 `meta.sandbox="none"`，并在输出前加 `[escalated]`。拒绝则什么都不
跑；下一次调用会重新问。

当这一轮有会话日志和数据目录时，`shell` 还接受 `idempotencyKey`。它是可选的；不带 key 时行为
不变。key 是 1–128 个字母、数字、`.`、`_`、`:` 或 `-` 组成的稳定令牌，它的身份包含会话、
workspace、命令、超时、沙箱/远端 scope 与 escalation 标志。工具在进程启动**之前**于
`<dataDir>/receipts/shell/` 下写 `started`，进程结束后改写为带结果的 `done`。这个状态给出
三种结果：

- 同一个 key、同一身份、状态 `done`：返回记录下来的结果，并标
  `meta.idempotentReplay=true`；进程不会再跑一次。
- 同一个 key、状态 `started` 但没有结果：返回 `code=idempotency_ambiguous`，什么都不跑。
  效果可能已经发生；先检查 workspace，只有确实想再跑一次时才换新 key。
- 同一个 key、不同身份：返回 `code=idempotency_conflict`，什么都不跑。

读不出来的 receipt，或者版本号不是这个构建认识的 receipt，同样返回
`idempotency_ambiguous`；猜是它唯一不能做的事。如果命令跑完了但 `done` receipt 写不下去，
输出会保留，设置 `code=idempotency_receipt_failed` 与 `isError=true`，并留下 `started`
认领，让下一次调用拒绝而不是重复效果。没有 receipt store 的轮次里带 key 的调用会以
`idempotency_unavailable` 被拒绝，绝不静默运行。receipt 是协调状态，不是历史：删掉它只去掉
重放保护，不会删掉日志记录。效果发生之后、`done` 写入之前崩溃会留下 `started`，只要这份
receipt 还在就报告为 ambiguous——本地 receipt 无法证明一件从未被记录的效果。

receipt 在打开 store 时清理，不是每次调用都扫。超过 30 天的 receipt 会被删除；单个会话 store
最多保留 2048 份，达到上限时只按最旧优先淘汰 `done`，绝不因数量淘汰 `started`，因为它可能
还描述着一件正在发生的效果。解析不出本版本 receipt 的文件永远不删。清理是 best effort：
删不掉不会让工具失败。

九个带路径的文件工具（`fs_read`、`fs_write`、`fs_edit`、`fs_glob`、
`fs_grep`、`read_image`、`read_media`、`read_pdf`、`video_understand`、`transcribe`）也接受 `escalate: true`，但只针对一个确切的工作区外路径。在
`workspace-write` 下，这个路径会把正常判定变成恰好一次 `ask`；工作区内路径
带这个 flag 不会询问，`read-only` 保持拒绝。操作者规则里显式的 deny 仍然
优先于升级。肯定回答后，执行器设置同一个 `Call.approved_escalation` 证明，
工具用 `path::resolve_unconfined` 解析那一个路径；没有证明时返回
`escalation_requires_approval`，不读也不写。获批的 `read_image` 会把绝对路径
写进 `meta.imagePath`，并标 `meta.outsideWorkspace=true`；后续轮次只有在这份
宿主写入的标记存在时才重读该路径。`read_pdf` 用同一份证明读取工作区外 PDF，但不产生
下一轮需要重读的像素。在 `full-access` 下，策略允许后执行器会直接给这九种路径工具
同一个无界证明，不弹审批；文件工具就此跟随 `shell`，不再保留第二道工作区包含。

这条规则属于本地工具集：`--ssh-fs` 的远端 `read_image` 与 `read_media` 都没有 `escalate`，因为本地审批对
远端主机没有权威；`read_pdf` 在该模式下根本不注册。

再多一个工具 `goal_end` 只在轮次属于一个目标循环（`h-agent chat --goal`）时才注册：它记录
那个循环读来决定是否开下一轮的判定。它在任何模式下策略都是 `allow`，因为结束一个目标不碰任何
文件——把它拦起来，会让一个被限定的轮次无法停下那件它被要求完成的事。

模式来自 `config.json` 里的 `sandbox`（`read-only`、`workspace-write`、`full-access`；默认
`workspace-write`），而 `--sandbox` 为一次调用覆盖它。它在 stderr 上以 `sandbox={mode}` 报告。

`web_fetch`、`web_search` 与 `research` 在两种受限模式下特意是 `ask`：沙箱禁止子进程的网络，但
这三个是**在** harness 进程里跑的，而 harness 进程不受沙箱约束，所以审批提示是一个模型选定的
URL 与操作者的网络之间唯一的东西。`full-access` 跳过它，因为操作者已经说了这一轮可以干任何事。

模型可以在一步里要几个工具；agent 在这一轮内部执行它们，并追加 `tool/call` 与 `tool/result`
事件。一个失败了的、被拒绝的、或者超时了的工具是**数据**：结果里带着原因，模型看得见，这一轮
继续。它不改变退出码——只有以 `error` 结束的轮次才改变（§2.3 的退出码）。

一个 `ask` 的策略决定被交给一个*审批者*。审批者是什么取决于 `--approve`：

| `--approve` | 审批者 | 效果 |
| --- | --- | --- |
| `never`（默认） | 无 | 不用问任何人就直接拒绝这次请求。`tool/result` 里 `ok=false`、`code="no_approver"`，并且**没有** `approval/request` 或 `approval/decision` 被记录——没人被问过，所以没有什么可记。汇总行之后会打印一行 stderr 提示（`--approve=always` / `--approve=prompt`）。 |
| `always` | 放行一切 | `approval/request`，然后 `approval/decision`，其中 `decidedBy="flag:--approve=always"`、`decision="allow"`。 |
| `prompt` | 人 | 每次请求在 stderr 上打一块：`h-agent chat: approval needed`，然后 `tool:`、`target:`、`workspace:`、`reason:`，再然后 `answer [y] once, [a] this target for the session, [N] deny: `。从 stdin 读一行：`y` 或 `yes` 放行一次，`a` 或 `always` 在本进程余下时间里放行同一工具同一目标，其他任何东西——包括 EOF——都拒绝并打印一条具体替代。`decidedBy="user"`。一次拒绝是 `code="denied_refused"`。 |

`--approve=prompt` 要求 stdin 是一个终端。在管道、重定向或 `go test` 之下它是用法错误：
退出 `2`，stderr 上带着

```text
h-agent chat: --approve=prompt needs a terminal on stdin: use --approve=always to allow every tool call, or run h-agent chat in a terminal
```

并且不创建会话文件。它在管道上从不阻塞。因为不带 prompt 参数的 `h-agent chat` 会把 stdin 读到
EOF，`--approve=prompt` 需要把 prompt 作为参数给出；否则审批看到的是 EOF，于是拒绝。

`--no-tools` 什么都不注册：请求不宣告任何工具（`--json` 的 `tools` 是 `[]`），而一个仍然索要
工具的模型会得到一条被记录下来的拒绝。它不能与 `--approve=always` 或 `--approve=prompt` 组合
——没有工具就没有什么可审批——那种组合是用法错误。

#### 环境

| 变量 | 效果 |
| --- | --- |
| `H_AGENT_BASE_URL` | provider 的 base URL。默认 `https://api.openai.com/v1`。 |
| `H_AGENT_API_KEY` | provider 的 API key，以 `Authorization: Bearer …` 发送。未设置意味着没有 `Authorization` 头；它不是用法错误。 |
| `H_AGENT_HOME` | agent home，同 `doctor`；数据目录默认就是它，所以它也决定 `sessions/` 落在哪里。 |

endpoint 与 key 的优先级是：显式的 adapter 选项，然后是环境变量，然后是默认值。CLI 不传任何
显式选项，所以这些变量是把 `h-agent chat` 指向非默认 endpoint 的唯一办法。

#### `--json`

stdout 上一个 JSON 对象，紧凑（无缩进），后面跟一个 `\n`：

```json
{"turn":1,"reason":"completed","steps":2,"text":"Hello, agent","usage":{"inputTokens":7,"outputTokens":3},"events":11,"tools":["fs_edit","fs_glob","fs_grep","fs_read","fs_write","shell","todo_write"],"approvals":[{"callId":"call-1","tool":"shell","decision":"allow"}]}
```

| 成员 | 类型 | 含义 |
| --- | --- | --- |
| `turn` | integer | 会话内的轮次号；新会话为 `1`。 |
| `reason` | string | `turn/end` 的原因：`completed`、`error` 或 `cancelled`。 |
| `steps` | integer | 尝试过的模型调用数；一次失败的调用也算一次。 |
| `text` | string | 这一轮的助手文本；这一轮没产出文本时为空。 |
| `usage` | object | `inputTokens` 与 `outputTokens`，在这一轮内累加；`cacheReadTokens` / `cacheWriteTokens` 只在非零时出现；`uncachedInputTokens`（提示侧没命中缓存的那部分，见 `events-v1.md` §4.0.15）只在这一轮每一步都报了它时才出现。 |
| `events` | integer | 这次调用追加到日志的事件数。 |
| `tools` | array of string | 请求所宣告的名字，已排序。`--no-tools` 下是 `[]`，从不是 `null`。 |
| `approvals` | array of object | 这一轮内做出的审批，按事件顺序；没有时是 `[]`，从不是 `null`。 |
| `approvals[].callId` | string | 这条审批所回答的 `tool/call` id。 |
| `approvals[].tool` | string | 工具名，例如 `shell`。 |
| `approvals[].target` | string | 这次决定覆盖的具体目标：路径、命令、模式，或压缩后的 JSON 兜底（最多 160 个字符）。 |
| `approvals[].decision` | string 枚举 | `allow` 或 `deny`，与记录在 `approval/decision` 里的一致。 |
| `noApprover` | object 或 `null` | 本轮第一次因没有审批者（`--approve=never`）被拒的请求：`{callId, tool, target}`。没人被留下未回答时为 `null`。 |
| `errors` | array of object | 本轮的运行时 `error` 事件，按顺序；没有时是 `[]`，从不是 `null`。 |
| `errors[].code` | string | `events-v1` §4 里的错误码；缺失时是 `error`。 |
| `errors[].category` | string 枚举 | `retryable`、`configuration` 或 `terminal`。 |
| `errors[].retryable` | boolean | 同一个调用原样重试是否可能成功。 |
| `errors[].message` | string | 诊断文本。 |
| `errors[].nextAction` | string | 给操作者的一个具体下一步。 |

`tools` 是被*宣告*的东西，不是跑过的东西；模型可能一个都不用。`approvals` 只列这一轮内做出的
决定——因缺少审批者而被拒绝的一次请求（`--approve=never`）不算，因为没人被问过。做出决定的
一方（`decidedBy`）留在事件日志里，这里不重复。`noApprover` 是那个没人回答的请求：它点名
审批提示本来会显示的目标，所以脚本能区分“被策略拒绝”和“没人可问”。`errors` 携带持久
`error` 事件里的分类；新事件会记录 `category` 与 `nextAction`，旧日志由报告按错误码兜底。

这个对象在**每一条**开始过轮次的路径上都会被写出——包括 `reason` 为 `error` 与 `cancelled` 的
情形——并且在这种模式下它是 stdout 上唯一的东西（答案不再同时流式输出）。退出码仍然遵循下面
那张表。

#### 退出码

| 码 | 何时 |
| --- | --- |
| `0` | 这一轮以 `completed` 结束。因 `max_tokens` 停下也算完成。被策略拒绝、被审批者拒绝、失败或超时的工具都是模型读到的数据，不是失败的轮次：这一轮仍然以 `completed` 结束，退出码是 `0`。 |
| `1` | 这一轮跑不起来或以 `error` 结束：配置读不了、没有配置模型、工作目录无法解析、provider/transport 失败、流断了，或者模型索要了不存在的工具（在 `--no-tools` 下索要工具本身也算）。一行诊断打到 stderr。 |
| `2` | 用法错误：未知 flag、非法的 `--session`、空的 prompt、未知的 `--approve` 值、未知的 `--workbench` 值、`--no-tools` 与 `--approve=always`/`--approve=prompt` 组合，或者 `--approve=prompt` 配一个不是终端的 stdin。不创建会话文件。 |
| `130` | Ctrl+C：第一次信号取消这一轮，在日志里以原因 `cancelled` 关闭它，打印汇总行并退出 `130`；第二次 Ctrl+C 立刻退出，不做栈展开。 |

### 2.4 `h-agent doctor [flags]`

跑环境检查并报告它们。这些检查是只读的，唯一例外是数据目录探针，它在数据目录里创建并删除
`.write-probe`；`--fix` 是显式的写入模式，见下。

flag：

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `-json` / `--json` | bool | `false` | 输出 JSON 报告而不是文本报告。两种拼写都被接受（`flag` 包）。 |
| `-prune-profiles` / `--prune-profiles` | bool | `false` | 仅 Windows：删除本工具创建的每一个 `h-agent.sandbox.*` 包 profile，然后打印一行汇总（带 `--json` 时是一个 JSON 对象）。它跑*而不是*那些检查，因为这操作会改动机器，而检查必须保持只读。只要有任何一个 profile 删不掉就退出 `1`。 |
| `-fix` / `--fix` | bool | `false` | 修能安全修的东西，然后照常跑检查并报告修完后的状态。今天只修一种：config 文件无法解析（JSON 坏了）或 `validate()` 失败时，把原文件改名成同目录的 `config.json.invalid-<epoch>`（必要时带 `-1`、`-2` 后缀），再用默认值重新加载。原文件内容一个字节都不改，备份留在原地。读 I/O 错误、schema 能读但无法自动决定的错误不猜，`fail` 保持 `fail`。 |

`--fix` 的修复记录：人读报告在检查表之后、`{n} checks in {d} ms` 之前，每个修复一行
`fixed  {message}`，然后一个空行；`--json` 的报告多一个 `fixes` 数组（只在真的有修复时出现），
每个成员是同一句 `message`。没有修复时这个键不出现，普通报告（不带 `--fix`）的形状不变。
`--prune-profiles` 仍然跑*而不是*检查；两个 flag 同时给时它优先。

检查，按这个顺序（十八个总是全跑；顺序与名字都是契约）：

| # | 名字 | 验证什么 |
| --- | --- | --- |
| 1 | `config` | 找到一份配置文件并解析成功；否则用默认值。 |
| 2 | `data dir` | 数据目录存在（或能被创建）并且可写。 |
| 3 | `workspace` | 当前工作区存在；注明它是不是一个 git 仓库。 |
| 4 | `git` | `PATH` 上有一个 `git` 可执行文件。 |
| 5 | `sandbox` | 验证器为所配置的模式构造真正的执行者，并报告它的能力。`full-access` 下（按设计什么都没被强制）或 spec 非法时是 `skip`；本机无法强制执行该模式时是 `fail`；该模式只被部分强制时是 `warn`。 |
| 6 | `disk` | 数据目录所在卷的空闲空间：低于 512 MiB 是 `fail`，低于 2 GiB 是 `warn`。 |
| 7 | `model` | 对 provider 的 base URL 发一个 `HEAD` 请求，超时 2 秒。从不是 `fail`：401/403 时是 `warn`（指向 `H_AGENT_API_KEY`），传输有问题时是 `warn`，没有配置模型时是 `skip`。 |
| 8 | `mcp` | 只看 MCP 配置——不拉起任何服务器。没有配置服务器时是 `skip`，有条目被丢弃或重复时是 `warn`（原因在 hint 里），`ok` 时列出被接受的名字。 |
| 9 | `lsp` | 只看 LSP 配置——不拉起任何服务器。没有配置服务器时是 `skip`，有条目被丢弃时是 `warn`，`ok` 时列出被接受的名字。 |
| 10 | `proxy` | HTTP(S) 代理环境变量，如果有。 |
| 11 | `pty` | PTY 可用性。Windows 报 `ok`（ConPTY 已接线），Linux/macOS 报 `ok`（POSIX `openpty` 已接线），其他平台报 `warn`；两边都只在 `full-access` 注册工具。 |
| 12 | `office` | 这台机器能不能做文档工作。DOCX/XLSX 读写、PPTX 标题/要点/图片/表格写入与文本/备注读取、原地文本编辑、DOCX 图片与模板填充、XLSX 列宽/表头/冻结已编进 `h-agent office`；只有格式转换会探测 `soffice`。转换器有回应时是 `ok`；缺失时是 `warn`，并带上那句拒绝的话；某个探针定不下来时（超时、启动器起不来、预算里没时间了）是 `skip`。从不是 `fail`：缺转换器意味着转换必须拒绝，而那不是 harness 坏了。 |
| 13 | `general.office` | 不依赖外部程序的原生文档路径是否完整：DOCX/XLSX/PPTX 全部就绪时是 `ok`，否则是 `skip` 并带上缺什么的汇总。格式转换由 `office` 那一行报告，不在这里。 |
| 14 | `general.browser` | `browser_check`/`browser_session` 能不能找到一个 Chromium 系浏览器：找到时是 `ok`，细节是 `headless Edge/Chrome is available`；找不到时是 `skip`。 |
| 15 | `general.search` | `web_search` 有没有 provider（`search.provider` 或 `search.endpoint`）：有则 `ok`，带上种类与 endpoint；两者都没配时是 `skip`。密钥只报告 `set`/`not-set`；不会去连 endpoint。 |
| 16 | `general.asr` | `H_AGENT_ASR_CMD` 是否已设置且非空：是则 `ok`，否则 `skip`（`transcribe` 工具与 `read_media` 的 transcript 不可用）。 |
| 17 | `general.image` | `H_AGENT_IMAGE_CMD` 是否已设置且非空：包含 `{prompt}` 与 `{path}` 时是 `ok`，缺其一时是 `warn`，否则是 `skip`（`image_gen` 工具不可用）。 |
| 18 | `general.ocr` | `PATH` 上有没有 `tesseract`：有则 `ok` 并给出路径（只能经 shell 调用；没有第一等 OCR 工具），否则 `skip`。 |
| 19 | `general.data` | `PATH` 上有没有 `sqlite3`：有则 `ok` 并给出路径，否则 `skip`。两种情况下 CSV/JSON 都能经 `fs_read` 加 shell 读取；这一行报告的是 SQLite 的缺口，不是 harness 故障。 |

每项检查的状态词汇：`ok`、`warn`、`fail`、`skip`。**只有 `fail` 影响退出码**；`warn` 与
`skip` 不影响。

#### 文本输出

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

逐行看结构：

1. `h-agent {version} ({commit})  {os}/{arch}  {rustVersion}`——三组之间是两个空格。
2. `config     {configPath}`——标签在一个 11 列的字段里左对齐，然后是路径。没有配置文件时，
   路径是那个*本来会*被用到的路径，不是空。
3. `workspace  {workspacePath}`——同样的 11 列标签字段。
4. 一个空行。
5. 每项检查一行：`{STATUS}` 填充到最宽的状态，至少两个空格，`{name}` 填充到最宽的名字，
   至少两个空格，`{detail}`。`STATUS` 是大写化的状态（`OK`、`WARN`、`FAIL`、`SKIP`）。列宽
   是在整张表的所有行上算出来的（一个 tabwriter，最小宽度 0、padding 2、填充字符是空格），
   所以它们会随内容移动。
6. 对带 hint 的检查，多一行：状态列为空、名字列为空，细节列里放 `-> {hint}`。hint 被缩进到
   表格的细节列。
7. 一个空行。
8. `{n} checks in {d} ms`——`n` 是跑过的检查数（今天是 18），`d` 是耗时的毫秒数。两者都是
   整数。耗时每次运行都不同，不是契约。

报告写到 stdout。退出码：任何检查状态为 `fail` 就是 `1`，否则 `0`。

#### JSON 输出（`--json`）

一个 JSON 对象，2 空格缩进，后面跟一个 `\n`：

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

（节选：真实的一次运行在 `checks` 里有十八个条目。）

模式：

| 成员 | 类型 | 出现 | 含义 |
| --- | --- | --- | --- |
| `version` | string | 总有 | `Version` 与 commit 组合，对这个构建恰好是 `"1.0.1 (unknown)"`。注意这是整条版本行里的第一组，不是 `--version` 打在它前面的那个裸 `1.0.1`。 |
| `os` | string | 总有 | 目标操作系统（`std::env::consts::OS`）。 |
| `arch` | string | 总有 | 目标 CPU 架构（`std::env::consts::ARCH`）。 |
| `rustVersion` | string | 总有 | 构建二进制时使用的 Rust 编译器版本。 |
| `configPath` | string | 总有 | 所使用的配置文件路径（已存在的或默认的）。 |
| `workspace` | string | 总有 | 被检查的工作区目录。 |
| `durationMs` | integer | 总有 | 耗时的毫秒数；不稳定。 |
| `checks` | array of object | 总有 | 十八个条目，顺序与上面那张表一致。 |
| `checks[].name` | string | 总有 | 检查名，例如 `data dir`。 |
| `checks[].status` | string 枚举 | 总有 | `ok` \| `warn` \| `fail` \| `skip`。 |
| `checks[].detail` | string | 总有 | 一行解释；可以为空。 |
| `checks[].hint` | string | **为空时省略** | 接下来该试什么。 |

输出里的键顺序是结构体顺序（如所示），但消费者**不得**依赖它。`hint` 只在非空时出现。
`checks` 是数组，从不是 `null`。在兼容的发布里可能新增成员；消费者必须忽略未知成员。退出码
与文本模式相同：当且仅当有检查状态为 `fail` 时是 `1`。

#### 环境

| 变量 | 效果 |
| --- | --- |
| `H_AGENT_HOME` | 覆盖 agent home 目录。配置路径变成 `$H_AGENT_HOME/config.json`；默认数据目录是 `$H_AGENT_HOME`。 |
| *(未设置)* | home 是 `~/.h-agent`；配置路径 `~/.h-agent/config.json`。 |

如果配置路径无法确定（根本没有 home 目录），`doctor` 退出 `1`。本项目开发所在的文件系统沙箱
只允许在仓库内部写，所以默认 home 目录会报告 `data dir … is not writable`，`doctor` 退出
`1`——那是正确行为，不是 bug。

#### `doctor` 周围的用法错误

未定义的 flag 是用法错误：退出 `2`，stderr 上带着 Go `flag` 包的消息：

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

`doctor` 今天忽略它 flag 之后的位置参数：`h-agent doctor junk` **不是**用法错误（绝不退出
`2`），退出码跟任何一次普通的 `doctor` 运行一样由检查决定——实测在不可写的数据目录下是 `1`，
在可写的数据目录下是 `0`。不要依赖这一点：它是未规定的，将来可能变成用法错误。

### 2.5 未知命令

```text
$ agent nope
h-agent: unknown command "nope"

<usage text>
```

`h-agent: unknown command "nope"` 那一行、一个空行、以及完整的用法文本都去 **stderr**，退出码
是 `2`。用法文本与 `h-agent help`（它去 stdout）逐字节相同。命令名以 `%q` 的语义加引号（对
不可打印字符用 JSON 风格的转义）。

只有*单个裸 ASCII 词*才会这样被当成打错的子命令。任何含空白或非 ASCII 字符、或以 `-` 开头的
东西都会被送去 `h-agent chat`（§2.3），所以 `h-agent fix the bug` 与 `h-agent 总结这个仓库` 都是
chat 轮次，而 `h-agent fix` 是退出 `2`。因此一个单词的 prompt 需要写显式形式：`h-agent chat fix`。

---

### 2.6 `h-agent session fork <parentId> [flags]`

把一个会话复制成一个新会话，而不跑轮次，供那些想要一个分叉点、稍后再跑轮次（或通过
`h-agent chat --resume` 跑）的脚本使用。它与 `h-agent chat --fork` 是同一个操作，只是少了那一轮。

```text
h-agent session fork <parentId> [--at <seq>] [--id <newId>] [--json]
```

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `--at <seq>` | uint | 父会话最后一个 `turn/end` | 要复制的最后一条记录，含本身。必须指向一条已存在的记录；落在轮次内部也允许，子会话会用合成修复记录闭合继承的尾部（`0` 被拒绝：seq 从 `1` 起是稠密的）。 |
| `--id <newId>` | string | 生成的 | 这份拷贝的 id。若 `<newId>.jsonl` 已存在则拒绝。 |
| `--json` | bool | `false` | 打印一个 JSON 对象而不是裸 id。 |
| `-h`, `--help` | flag | — | 把用法打到 stdout，退出 `0`。 |

- **stdout**：新会话 id 单独一行；带 `--json` 时恰好一个对象
  `{"parent":"…","session":"…","atSeq":n,"events":n,"bytes":n}`——`atSeq` 是父会话里的切点，
  `events` 是被复制的记录数，`bytes` 是新日志的大小。stdout 上没有别的东西。
- **stderr**：一行汇总
  `h-agent session fork: forked <parent> at seq <n> into <new> (<events> events, <bytes> bytes)`，
  或者一行诊断，总以 `h-agent session fork: ` 开头。
- **退出 `0`**：新日志已写出并同步。**`1`**：父会话不存在、目标 id 被占用、或者写失败——每种
  情形下目标日志都不会被留下。**`2`**：用法错误——没有父会话或多于一个、未知 flag、非法 id、
  `--at` 落在日志之外。

父会话只被读取。它不被加锁、不被截断、也不被重写：同一个父会话的两次 fork，或者在另一个进程的
轮次期间做 fork，看到的都是同样的字节。这份拷贝遵循 [`events-v1`](events-v1.md) §4.1：记录
相同、`session` 被改写、`seq` 从 `1` 重新编号、并且头部记录指明了父会话。

```text
$ h-agent session fork 20260101-120000-a1b2c3 --id branch-1
branch-1
h-agent session fork: forked 20260101-120000-a1b2c3 at seq 12 into branch-1 (12 events, 3072 bytes)
```

---

### 2.7 `h-agent session archive <sessionId> [flags]`

记录一个会话不再开始任何新工作。它是 [`events-v1.md`](events-v1.md) 里记录的 `session/archived`
事件的唯一写者，也是“一个已归档的会话、或者它下面的任何东西，都不再启动新的子代理”这句话背后
的机制。

```text
h-agent session archive <sessionId> [--reason <text>] [--json]
```

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `--reason` | string | 空 | 为什么，留在记录里。为空时整个省略：一条什么都不说的记录，好过一条写着 "" 的记录。 |
| `--json` | bool | `false` | 打印一个 JSON 对象而不是一句话。 |
| `-h`, `--help` | flag | — | 把用法打到 stdout，退出 `0`。 |

**它是幂等的。** 已经归档过的会话不会被写第二次；命令报告 `archived <id> (already archived)`
并退出 `0`，因为一个在失败之后重跑的操作者要的是同一个状态。

- **stdout**：`archived <id>`，或 `archived <id> (already archived)`，或带 `--json` 时一个
  对象 `{"session":…,"archived":true,"already":bool,"reason":…}`。
- **stderr**，总以 `h-agent session archive: ` 开头：id 指不到任何东西时是
  `no such session log: <path>`（一个点名的失败，不是沉默——否则一个笔误就变成一句自信的
  断言），或者是存储错误。
- **退出码**：`0` 已归档或本来就已归档；`1` 日志不存在或写不进去；`2` 用法错误
  （`needs a session id`、`one session id at a time`、`unknown flag`、`--reason` 没有值）。

```console
$ h-agent session archive 20260101-120000-a1b2c3 --reason "branch finished"
archived 20260101-120000-a1b2c3

$ h-agent session archive 20260101-120000-a1b2c3
archived 20260101-120000-a1b2c3 (already archived)
```

---

### 2.8 `h-agent web [flags]`

启动 [`api.md`](api.md) 规定的回环 HTTP + WebSocket 服务器，并从同一个 origin 提供浏览器
界面：`/api/*` 与 `/healthz` 是 JSON API，其他每个路径都是界面的 app shell。它阻塞到 Ctrl+C，
然后带着 5 秒的宽限期关停，让在途工作结束。

```text
h-agent web [--addr host:port] [--model <name>] [--workspace <dir>]
          [--approve web|never|always] [--sandbox <mode>]
          [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>]
          [--ssh-fs] [--ssh-sandbox] [--no-browser]
```

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `--addr` | string | `127.0.0.1:8420` | 监听地址。协议 1 只允许回环：非回环的 host 被拒绝，退出 `1`（`server: refusing to bind "<addr>": protocol 1 is loopback only`）。端口 `0` 挑一个空闲端口并把它打印出来。 |
| `--model` | string | 配置里的 `model` | 这个服务器所跑的轮次用的模型 id。flag 与配置都没有时：退出 `1`，`h-agent web: no model configured: pass --model <name> or set "model" in config.json`。 |
| `--workspace` | string | 当前目录 | 服务器打开的那个会话的工作区。必须是一个存在的目录；否则退出 `1`。 |
| `--approve` | string 枚举 | `web` | 谁来回答工具请求：`web`（在浏览器里，`decidedBy` 是 `user`）、`never`（拒绝，在工具结果上记为 `no_approver`）、`always`（放行，`decidedBy="flag:--approve=always"`）。`prompt` 是用法错误——退出 `2`，`h-agent web: --approve=prompt reads stdin, which `h-agent web` does not ask on: use --approve=web to answer in the browser`；其他任何值都是退出 `2`，`h-agent web: unknown --approve value "…": use web, never or always`。 |
| `--sandbox` | string 枚举 | 配置里的 `sandbox` | 同 `chat`（§2.3）：`read-only`、`workspace-write` 或 `full-access`；未知值退出 `2`，无法强制执行的模式退出 `1`，两者都发生在监听器打开之前。 |
| `--ssh <target>` | string | — | 同 `chat`（§2.3）：把 `shell` 发到 OpenSSH 主机；必须给 `--ssh-workspace` 且 `--sandbox full-access`。没有 `--ssh-fs` 时，浏览器的文件树、编辑器、diff、搜索与终端仍使用本地工作区，且监听器打开前会跑双向标记探测；不一致或任一侧不可写会退出 `1`，只读远端树不被支持。 |
| `--ssh-workspace <dir>` | string | — | SSH 主机上的绝对 POSIX 目录；必须与 `--ssh` 同时给出。 |
| `--ssh-port <n>` | integer | `~/.ssh/config` | 非默认 OpenSSH 端口，`1..65535`；需要 `--ssh`。 |
| `--ssh-identity <path>` | string | `~/.ssh/config` | 传给 OpenSSH 的身份文件（`-i`）；需要 `--ssh`。 |
| `--ssh-fs` | bool | `false` | 把浏览器文件树、打开/保存/还原、diff、搜索、终端与交付面板的“打开”动作移到 `--ssh-workspace` 主机，走模型 `fs_*` 工具使用的同一条远端文件系统。需要 `--ssh`、`--ssh-workspace` 与 `--sandbox full-access`；缺对是退出 `2`。启动探测只检查远端工作区可写（`check_remote_workspace`），不要求本地共享树。远端工作区缺失或不可写时退出 `1`，错误以 `remote workspace ... is not writable` 说明。没有这个旗标时，`--ssh` 仍是 ADR-0006 的共享树行为，所有浏览器文件操作留在本地。 |
| `--ssh-sandbox` | bool | `false` | 同 `chat`（§2.3）：为服务器里面向模型的 `shell` 要求远端 `bubblewrap`，只有 workspace 可写，并用远端 `timeout`；需要 `--ssh` 与 `--ssh-workspace`，探测失败时拒绝执行而不是退回无约束。浏览器终端是另一个面，仍以远端账户为边界。 |
| `--no-browser` | bool | `false` | 打印 URL 而不是打开浏览器。 |
| `-h`, `--help` | flag | — | 把用法打到 stdout，退出 `0`。 |

`h-agent web` **不接受位置参数**：任何剩下的东西都是用法错误，退出 `2`，
`h-agent web: unexpected argument "<arg>": the command takes flags only`。

- **stdout**：什么都不写。
- **stderr**，按这个顺序，在监听器起来并且存在一个会话之后：
  1. `h-agent web: serving <baseURL>`
  2. `h-agent web: session=<id> model=<model> workspace=<workspace> sandbox=<mode> approve=<mode>`
  3. 一次凭证交接。交互终端上是 `h-agent web: open <url>`——URL 把 bearer
     token 作为查询参数带在 hash 路由之前
     （`<baseURL>/?token=<token>#/s/<sessionId>`）。stderr 被重定向时，token 不能进
     日志：URL 写进 `<dataDir>/web-open-<sessionId>.url`（仅所有者可读），stderr
     改印 `h-agent web: open-url-file <path>`。

  给了 `--ssh` 但没有 `--ssh-fs` 时，上面三条之前还有一条
  `h-agent web: remote shell on <target> at <workspace>; the fs.* tools and the browser terminal still use the local workspace`。
  给了 `--ssh-fs` 时，这条是
  `h-agent web: remote workspace on <target> at <workspace>; the file panel, editor, diff, search, terminal and fs.* tools use it`。
- **stderr**，只在失败时：`h-agent web: <message>`，单行，带前缀。
- **退出 `0`**：监听器干净地关闭（一次 Ctrl+C）。**`1`**：服务器起不来——配置、工作区、模型、
  沙箱、token 文件、bind，或者那次端到端的会话调用。**`2`**：用法错误。**`130`**：关停期间
  第二次 Ctrl+C；进程不等待宽限期就退出。

第一次 Ctrl+C 会停止接受新请求，并通过 runner 与它的 `TurnContext` token 取消所有在飞轮次。
它最多等五秒，让这些轮次追加自己的 `turn/end` 并离开 runner 集合。超过这个界限仍然开着的
轮次留给下一次启动的崩溃恢复；进程不会假装自己关闭了没关闭的东西。

启动时通过浏览器所用的同一套 HTTP API，为这个工作区打开（或复用）恰好一个会话；它会复用一个
工作区匹配、且状态为 `idle` 或 `running` 的已存在会话；否则创建一个。因此如果路由、认证或
token 文件坏了，命令在打印 URL 之前就失败。关掉浏览器标签页不结束任何东西：服务器一直跑到被
中断为止，每条被接受的消息一个轮次。和 `h-agent chat` 一样，当日志至少有 200 个事件时，它在
轮次开始前做一次尽力而为的压缩；摘要失败或为空都不会让轮次失败。

**一个会话只有一个宿主。** 每个常驻宿主在构建 agent、跑压缩或调用模型之前，先认领
`<dataDir>/leases/<sessionId>.lease`。认领是一个 OS 文件锁，加上写在同一文件里的单调
`epoch`。第二个 `h-agent web` 进程若想推进一个活着的会话，会得到
`lease: session <id> is already owned by another host; close that host or wait for it to exit`，
并且不构建任何 agent、MCP 客户端或插件。宿主退出、被淘汰或进程死亡时，内核释放锁；下一个
宿主接管并把 epoch 加一。每轮开始前宿主会重读 epoch，一旦发现变化就拒绝继续，所以旧宿主不能
写进一个已经不属于它的会话。租约是协调状态，不是对话事件：它永远不会追加进 JSONL 日志，删掉
它也不会改变历史。`h-agent chat` 在整个命令生命周期里认领同一份租约，包括 `--resume`、
`--continue` 和 goal 的每一轮，所以一个 chat 与一个 web 宿主（或两个 chat）不能同时推进
同一个会话。

两个命令都通过 `SessionLease::acquire_configured` 选择后端：默认是上面的本机 OS 锁租约。
在所有共享 `<dataDir>` 的宿主上设置 `H_AGENT_SESSION_LEASE_MODE=shared`（可选
`H_AGENT_SESSION_LEASE_TTL_MS`，默认 `30000` 毫秒）后改用
`<dataDir>/leases/<sessionId>.shared/` 下的共享文件系统后端：每次接管用 create-new 原子创建
下一个编号的 epoch 记录，持有者通过每 TTL/3 一次的心跳刷新过期时间，其他机器只有在记录被
释放或过期后才能接管。每次写入前 `ensure_current()` 校验最高 epoch、owner token、活动状态
与过期时间，过期或被取代的宿主因此被栅栏挡住。共享同一会话的所有宿主必须使用同一模式，
且文件系统须保证 create-new 与 rename 原子且可见；这是带 epoch 栅栏的 TTL 租约，不是跨
不可信网络的共识。

也可以在所有宿主上设置 `H_AGENT_SESSION_LEASE_MODE=rpc`，并设置
`H_AGENT_SESSION_LEASE_URL=http(s)://<coordinator>`（可选
`H_AGENT_SESSION_LEASE_TOKEN` bearer token 与 `H_AGENT_SESSION_LEASE_CA_FILE`
私有 PEM 根证书；TTL 仍用 `H_AGENT_SESSION_LEASE_TTL_MS`）。运行随附的
`h-agent-lease-coordinator [--bind <host:port>] [--advertise <url>] [--peers <url,url,...>] [--state-file <path>] [--join]` 二进制（默认
`127.0.0.1:8790`；设置 `H_AGENT_SESSION_LEASE_TOKEN` 时要求客户端携带同一 token，
未传 `--state-file` 时可读 `H_AGENT_SESSION_LEASE_STATE_FILE`）作为 HTTP 协调器。
它串行处理 `POST /lease/acquire|renew|verify|release`，发放单调递增 epoch、每 TTL/3
心跳续租，并栅栏挡住已释放、过期或被取代的 epoch。传 `--state-file` 时每次
acquire/renew/release 在返回前原子写入
`{version:1,records:{session:{epoch,owner,expiresAtMs,active}},term,votedFor,log,snapshotIndex,snapshotTerm,commitIndex,members,pendingMembers?}`，
启动时重新载入并校验
（不安全 session、epoch 0、未知版本、非法快照索引、非法或重复成员、非法联合过渡待定成员表或损坏 JSON 直接启动失败），因此重启后活动租约、
复制日志、成员配置与单调 epoch（含释放/过期墓碑）保持。传 `--peers <url,url,...>` 并给出其他
协调器的对外基址（`--bind` 为通配地址时需同时传 `--advertise <url>`）会运行 Raft 风格
复制共识集群：节点先发 `POST /raft/prevote` 预投票（不提升 term，健康领导者或近期收到
领导者心跳的跟随者拒绝，避免分区节点扰动任期）再正式拉票；节点选举领导者、把租约命令复制到日志，写操作与线性化校验在多数派提交后
才确认，客户端请求由跟随者转发给领导者，少数派分区拒绝服务。留存日志达到 32 条后节点
把已应用的提交前缀压缩进快照索引/状态（持久化为 `snapshotIndex`/`snapshotTerm`），
领导者对 `nextIndex` 落后到压缩边界的跟随者发送带快照记录、成员列表与进行中联合配置的 `POST /raft/snapshot`；
`/raft/status` 在 `logLength` 之外同时报告两个快照字段、`members`、`peers`，联合过渡期间额外返回 `jointMembers`。成员变更通过
`POST /raft/membership` 每次增删一个节点（`{"add":"<url>"}` 或 `{"remove":"<url>"}`，跟随者
自动转发给领导者）并走联合共识两阶段：领导者先提交 `Membership{joint:true}`（之后每次提交与
选举都需同时满足旧配置与新配置各自多数派），提交后再提交最终 `Membership{joint:false}` 退出
联合配置；若过渡期间换届，新领导者接管后自动补提并复制最终配置。排序后的成员列表在状态文件与快照中持久化/安装（上限 64，领导者
不能移除自己）；被移除的可达节点会收到最终提交通知并停止
竞选，非成员的投票请求被拒绝且不提升任期。全新节点用 `--join` 启动（需配合 `--peers`），
在领导者通过 `/raft/membership` 加入并复制已提交状态前保持非投票 joiner 不参与选举。
成员变更仍为一次一个节点的串行变更，未提供自动重试或批量 API。每个节点需使用各自的
`--state-file`。不传 `--peers` 时为单点内存/状态文件协调器。两种模式都只说明文 HTTP，
请绑定回环或可信内网，跨不可信网络时前面需加 TLS 或 SSH 隧道；配置 bearer token 时
集群各节点须使用同一 token。

**崩溃后的恢复。** 崩溃会让会话停在 `running`。在创建浏览器要打开的那个会话之前，
`h-agent web` 会折叠每一份日志，把每一个缺少 `turn/end` 的最新轮次都关掉——不只是当前
工作区的那一个。只修 409 冲突会让其余崩溃会话永远在侧栏里显示 `running`。对每个候选，
它先取得该会话的租约，**再在租约下重读日志**（第一次查看与拿到锁之间结束的轮次不能
再得到第二个结尾），然后追加 `turn/end {"reason":"interrupted","steps":n}`。每个会话
打印一行（带工作区），最后打印计数：

```
h-agent web: recovered session <id>: closed turn <n> (<steps> step(s)) a dead process left open (workspace <dir>)
h-agent web: recovered <k> unfinished turn(s); each session can retry it from the browser
```

活着的宿主持有租约时会返回 `Conflict`，这个会话被跳过——启动既不会写它，也不会因为它
失败。正在打开的工作区是例外：如果与它冲突的会话仍被活宿主持有，或者它是活跃但没有
开放轮次的会话，启动仍然失败，不会在其上打开第二个界面。扫描之后，创建会话照常进行。
如果仍因某个宿主在这期间认领会话而返回 `409`，`h-agent web` 会按工作区找到活跃会话，
用同一路径恢复一次，再重试创建。浏览器打开的是新会话；被恢复的会话在侧栏里是空闲
状态，其页面提供“重试上一轮”。第二次启动不会把同一轮关闭两次；第一次追加之后，投影
就把它看成已关闭。

**从编辑器保存。** 界面可以从会话的工作区打开一个文件并把它存回去（[`api.md`](api.md) 的
§4.18 与 §4.20）。一次保存追加一个 `file/write` 事件，记下路径、字节数以及所写入字节的
SHA-256——它**不是** `tool/call`，因为没有模型参与，而 transcript 不得声称相反（见
[`events-v1.md`](events-v1.md) 的 §4.0.10）。操作者能观察到两个后果：

- 除非会话是以 `read-only` 之外的沙箱模式启动的，否则保存被拒，返回 `403`。只读会话的工具
  写不了，所以它的编辑器也写不了；两个面用不同的话描述同一个会话，正是这条规则要防止的失败。
- 一次被拒绝的保存——只读、路径在工作区之外、过期的 `expectedSha256`——追加**任何东西**都
  不做。一条关于没有发生之事的记录，比缺一条记录更糟。

**从编辑器恢复文件。** 同一个窗口可以把一次编辑扔掉，放回 git 所提交的那个版本（
[`api.md`](api.md) 的 §4.21）。这是第三类动作，所以它拿到第三个事件：一次恢复追加一个
`file/revert`，记下路径、字节数以及现在在磁盘上的那些字节的 SHA-256——不是 `file/write`，
因为没有任何东西是被手写进去的；也不是 `tool/call`，理由同 `file/write` 不是（见
[`events-v1.md`](events-v1.md) 的 §4.0.11）。三个后果：

- 请求只带路径，不带别的。没有 `expectedSha256`，也没有文本：已提交的字节是服务器自己去读的，
  所以一次恢复可以重复，也可以由一个从未打开过那个文件的客户端发出。
- git 从未提交过的文件被拒，返回 `409`，而不是被删除。一个未跟踪文件的“已提交版本”并不
  存在，在它上面做恢复会删掉一个操作者没有要求删的文件。
- 一次性保存所有脏 buffer 是界面的便利，它自己没有 wire 形态：它按顺序为每个标签页发一次
  保存，并且在失败之后继续走，好让一个过期的 buffer 不把其余的搁浅。

### 2.9 `h-agent trace <sessionId> [flags]`

读取 `<dataDir>/sessions/<sessionId>.jsonl`，报告日志里记了什么。它严格只读：不追加
任何事件，不拿锁，一个正在运行的会话可以在写入方还在追加时被跟踪。

```text
h-agent trace <sessionId> [--json] [--summary] [--data-dir <dir>] [--data-log <file>] [--force]
```

| 旗标 | 类型 | 默认 | 含义 |
| --- | --- | --- | --- |
| `--json` | bool | `false` | stdout 上输出一个 JSON 对象，而不是给人读的报告。 |
| `--summary` | bool | `false` | 省略时间线。与 `--json` 同用时，`timeline` 与 `events` 成员缺席，而不是空数组。 |
| `--data-dir` | string | 配置里的 `dataDir` | 从 `<dir>/sessions/` 读，而不是配置的数据目录。 |
| `--data-log` | string | — | 把每次 `data_inspect`/`data_query` 调用及其结果导出为 JSONL 到 `<file>`（自动创建缺失的父目录；导出是唯一写入）。 |
| `--force` | bool | `false` | 覆盖已存在的 `--data-log` 文件；不带时已存在会以退出码 `1` 拒绝。必须与 `--data-log` 同用。 |
| `-h`, `--help` | flag | — | 在 stdout 上打印用法，退出 `0`。 |

每条导出的 JSONL 记录包含 `v:1`、`session`、`callId`、`tool`、`turn`、`step`、
`callSeq`、`args`；有结果时还包含 `resultSeq`、`ok`、可选 `code`、`output` 与对象
`meta`（原始 SQL 含 `meta.sql`）。没有匹配结果的调用保留上述结果成员缺席，使中断的
运行仍然可见。对同一会话日志导出是确定性的，可在同一数据源上重放以复算数字。

给人读的报告以 `session <id>` 和 `log <path>` 开头，然后统计事件、回合、步、工具调用与
工具错误、审批、`hook/rewrite` 记录、token 用量、未知事件类型、序号缺口与残缺尾巴。
`tools:` 块列出调用数、错误数与 `durationMs` 之和；`timeline:` 块每个事件打印一行。
给人的布局是给人看的，不是给解析器看的：字段名只在 `--json` 里有保证。

JSON 对象有 `session`、`path`、`summary`，以及——除非 `--summary`——`timeline` 与
`events`：

- `summary.events`、`firstSeq`、`lastSeq`、`turns`、`steps`、`toolCalls`、
  `toolErrors`、`errors`、`failedTurns`、`cancelledTurns`、`approvals`、
  `hookRewrites`、`unknownTypes`、`seqGaps`、`partialTail`。
- `summary.tokens`：`input`、`output`、`cacheRead`、`cacheWrite`、
  `uncachedInput`（每个 `assistant/message` usage 块之和）。
- `summary.tools`：`[{name, calls, errors, durationMs}]`，按调用数、再按名字排序。
- `timeline`：`[{seq, turn, step, type, summary}]`，按文件顺序。
- `events`：解析后的事件对象，未知类型也在内。
- `dataLog`：传入 `--data-log` 时为 `{path, records}`，否则缺席。

读取规则就是日志的规则。未知事件类型是数据：被计数、列进 `unknownTypes`，它自己的
时间线行写 `unknown event type <type>`。未知格式版本（`v` ≠ 1）、`session` 不等于
`<sessionId>` 的记录、或者不是 JSON 的行，都是错误，并点名行号与路径。最后一行没有
换行时不被解释（正在写的进程可能停在记录与终止符之间）；此时 `partialTail` 为 `true`。

- **stdout**：只有报告。
- **stderr**：`h-agent trace: <message>`，单行，带前缀。
- **退出 `0`**：报告写出，包括空日志。**`1`**：会话日志不存在或不可读，或者某条记录
  非法。**`2`**：用法错误（缺会话 id、会话 id 非法、未知旗标、`--data-dir` 缺值）。

### 2.10 `h-agent eval [flags]`

运行确定性的 agent 循环评测。默认 provider 是脚本化的，不是真实模型：它走的是真实的轮次循环、
只追加会话日志、工具注册表、执行器、策略，以及后来读者折叠的事件行。它不访问网络，也不
调用模型；不读配置或数据目录。这个默认模式不是模型 benchmark；它报出的数字说明不了模型的
规划能力。

`--live` 是相反的取舍：读操作者的配置，构造配置里的真实 provider（含 fallback 线路），
把命名的 live 任务跑过同一套真实 agent、会话存储、工具注册表与文件工具。它确实会访问
网络/模型，可能花 token。live 任务判定的是结果（文件存在、答案正确），从不判定固定的
工具调用次数，因为真实模型可以用另一条路得到同样的结果。这里仍然不是统计意义上的模型
benchmark；它是一次冒烟测试，证明真实 provider、真实循环与工具彼此说得上话。

`--gaia <file>` 是本地数据集的 live 模式：从磁盘读取 GAIA 风格的 JSON 数组、HuggingFace
`{"rows": [{"row": ...}]}` 包装，或 JSONL，把每一行跑过与 `--live` 相同的真实 agent、
会话存储、工具注册表与文件工具。它从不下载受门禁的 `gaia-benchmark/GAIA` 数据集，也不
要求 HuggingFace token；数据集文件（及其附件）由操作者本地提供。它会使用配置里的
provider，可能花 token。web 工具沿用同一份配置：net client 构造成功时出现
`web_fetch`，只有配置了 `search` 才出现 `web_search`。评分是本地归一化的精确匹配，
不是官方 leaderboard scorer。

`--general` 选中通用任务卡：内嵌的 G1–G8，加上 `tests/golden/general/` 里的任何额外
JSON 卡。不带 `--live` 时，它把每张卡的 `seeds` 与 `fixture` 写进临时工作区，再对它们
跑卡里的检查。**不调用任何模型**，所以报告写 `agent=not-run`；一个 `PASS` 证明的是卡、
fixture 与检查器彼此一致，不是 agent 能做这个任务。标了 `liveOnly` 的检查会被跳过并计数。

带 `--live` 时，`--general` 加载配置里的 provider，把同一批卡交给真实 agent、会话存储与
工具执行器。工作区里只写 `seeds`，`fixture` 永不进入 live 工作区。工具面收窄到卡里的
`allowedTools`，`budget.toolCalls` 是硬上限：越界调用返回 `tool_not_allowed` 工具错误，
超出预算的调用返回 `tool_budget_exhausted`，两者都会让这张卡失败。所有检查都会执行，包括 `liveOnly`。用 `prompts` 而不是 `prompt` 的卡
（G5）逐轮跑在同一个工作区和同一份会话日志上；工具预算跨轮共享。这个模式会花 token，
也可能在临时工作区里运行真实程序；一个 live `PASS` 只说明一个模型在一台机器上的这一轮，
不是基准排名。`--general` 不能与 `--gaia`、`--live-task` 或 `--kernel` 同用。

`--kernel` 选中内核任务卡：内嵌的 K1–K8，加上 `tests/golden/kernel/` 里的任何额外 JSON
卡。它沿用 `--general` 的离线 fixture 与 live 规则，也沿用同一组 `--task`、`--repeat`、
`--baseline`、`--history`、`--brief`、`--gate`、`--trend`、收窄后的工具面和工具调用预算。
一次 live kernel 报告的 `mode` 是 `kernel-live`，并带一个可选的 `metrics` 对象，成员为
`passed`、`total`、`successRate`、`steps`、`modelCalls`、`toolCalls`、`toolErrors`、`inputTokens`、
`outputTokens`、`cacheReadTokens`、`cacheWriteTokens`、`cacheReadCalls`、`uncachedInputTokens`、
`firstTokenMs`、`totalFirstTokenMs`、`firstTokenCalls`、`humanInterventions`、
`modelMs`、`toolMs`、`otherMs`、`latencyP50Ms`、`latencyP95Ms`。`humanInterventions` 数的是
`approval/request` 行；`cacheReadCalls` 数的是报告了非零缓存读取的模型调用；`uncachedInputTokens`
是提示侧没命中缓存的 token 数；`firstTokenMs` 是每次尝试第一次模型调用的首 token 时间，
`totalFirstTokenMs` 是各次调用首 token 时间之和，`firstTokenCalls` 是报告了该值的调用数。
`modelMs` 是模型调用耗时之和，`toolMs` 是工具结果
`meta.durationMs` 之和，`otherMs` 是 wall 减去这两项。这些
计数按尝试计，所以 `metrics` 里的 `passed`/`total` 是尝试数，不是唯一卡数。`--kernel` 与
`--general` 不能同用。

卡里可以带 `command` 检查，用来证明 CLI 能力，而不是证明文件形状：

```json
{"kind":"command","path":"office read --sheet Budget",
 "argv":["office","read","budget.xlsx","--sheet","Budget","--json"],
 "expectExit":0,"stdoutContains":["Budget","Hosting","Domain"],
 "stderrContains":[],"liveOnly":true}
```

运行器以卡工作区为 `current_dir` 启动当前这个 H-Agent 可执行文件，再检查退出码和要求的
子串。`path` 是报告标签，不是文件路径。命令检查通常是 `liveOnly: true`，因为它证明的是
活着的二进制真的做了这件事；离线 fixture 运行会跳过它。它没有超时：命令挂起，评测就挂起。

`--repeat <n>` 把每张选中的卡跑 `n` 次（`1..=10`），每次尝试单独报告。退出码仍覆盖所有
尝试：一次失败就让命令失败，所以一次侥幸通过不能掩盖一张不稳定的卡。

`--baseline <file>` 记录或比较一次卡套件 live 运行。文件不存在时，这次运行必须每次尝试
都通过，然后才把 JSON 报告写进去；失败的运行拒绝创建 baseline。文件存在时，它必须是同一
个套件（`general-live` 或 `kernel-live`）和同一个模型的报告，命令会把保存那次每张卡的
`passed/total` 打在本次旁边。`up`/`down` 比较的是通过**率**，不是原始计数，所以
`--repeat 1` 记录的 baseline 可以和后来的 `--repeat 3` 比较。baseline 里没有某张选中卡
的结果是用法错误，而不是静默的 `0/0`。baseline 比较只供阅读：它不改变退出码，也不充当
发布门禁。每个模型、每个套件用一个 baseline 路径；模型或套件不一致是用法错误，而不是跨
模型静默比较。

`--history <dir>` 把每次卡套件 live 运行存成一份 pretty JSON，失败的运行也存。文件就是
一份 `general-live` 或 `kernel-live` 报告，含每次尝试的任务、token 数、baseline 比较、
有 gate 时的 gate 结果，以及 kernel 套件时的内核指标。文件名用 UTC 时间、进程 id、进程内
序号和净化后的模型名；时间也写在报告的 `recordedAt` 里。`--history` 不归档离线 fixture
运行，因为那是卡检查，不是模型证据。

`--brief <dir>` 为每次失败的尝试写一份自足的改进简报。一次运行独占
`<dir>/<时间戳>-<进程 id>-<序号>/` 目录，里面有 `index.md` 和每张失败卡一份 Markdown。
卡简报含失败检查、最终答复、token 与工具计数、带 `--keep` 时保留的工作区、复现命令，以及
“不要为了让运行变绿而改期望值”的约束。即使没有失败，也写 `index.md`，让空结果同样留痕。
`index.md` 还会记下这次运行的通过率及其 Wilson 95% 区间，以及抖动卡。
`--brief` 必须与卡套件及 `--live` 同用，不能与 `--list` 同用；它不改变运行本身，也不改变
退出码。

`--trend` 是历史目录的只读视图。它需要卡套件与 `--history`，不加载 provider；它按从旧到
新打印最新十次运行，含模型、repeat 次数和 `passed/total`。`--trend --json` 用同一个对象
返回这些数据。解析失败的历史文件会被计为 skipped 并写 stderr；目录里有文件但没有任何可读
运行时，退出 `1`。

`--gate` 把 baseline 比较变成回归门禁。它需要卡套件、`--live` 与 `--baseline <file>`，且
baseline 必须已经存在：先跑一次通过、不带 `--gate` 的 `--baseline` 运行把它录下来。当某张
卡的通过率低于已保存 baseline，且它处于失败状态——尝试中通过不到一半，包括零次通过——才
算回归。通过了一半及以上、但不是全部的卡算抖动：它打印为 `jitter (not gated)`，不让门禁
失败，因为相对 1/1 baseline 的一次抖动尝试并不是已证实的回归。不带 `--repeat` 时每张卡
只有一次尝试，通过翻成失败仍是硬回归。门禁失败会打印回归并以 `1` 退出；持平或更好则通过。
不带 `--gate` 时，baseline 比较既不改变退出码，也不改变报告里的成功状态。

```text
h-agent eval [flags]
```

| 旗标 | 类型 | 默认 | 含义 |
| --- | --- | --- | --- |
| `--json` | bool | `false` | stdout 上输出一个 JSON 对象，而不是给人读的报告。 |
| `--list` | bool | `false` | 列出任务名与说明，不运行任何任务。带 `--general` 时列出已加载的卡（内嵌 G1–G8 加额外卡）；带 `--live` 时列出 live 任务。 |
| `--task <name>` | string | 全部任务 | 只跑这个任务；也接受 `--task=<name>`。带 `--general` 或 `--kernel` 时是卡 id，例如 `G2` 或 `K3`（大小写不敏感）。 |
| `--general` | bool | `false` | 跑已加载的通用任务卡（内嵌 G1–G8 加额外卡）。默认离线 fixture 检查；带 `--live` 时用真实模型运行，工具面收窄并使用卡的预算。不能与 `--gaia`、`--live-task` 或 `--kernel` 同用。 |
| `--kernel` | bool | `false` | 跑已加载的内核任务卡（内嵌 K1–K8 加额外卡）。离线与 live 规则同 `--general`；live 运行额外报告内核指标对象。不能与 `--gaia`、`--live-task` 或 `--general` 同用。 |
| `--live` | bool | `false` | 使用配置里的真实 provider，而不是脚本化 provider。 |
| `--model <id>` | string | 配置 `model` | `--live` 或 `--gaia` 的模型覆盖。必须与 `--live` 或 `--gaia` 同用。 |
| `--live-task <n>` | string | 全部 live 任务 | 只跑这个 live 任务：`read_file`、`write_file`、`answer`、`tool_call`、`tool_select_grep`、`tool_error_recovery`、`tool_search_discovery` 或 `latency_probe`。必须与 `--live` 同用。 |
| `--gaia <file>` | string | — | 用配置里的 provider 跑本地 GAIA 风格 JSON/JSONL 数据集。 |
| `--gaia-level <n>` | string | 全部级别 | 只保留 Level `1`、`2`、`3` 或 `all`。必须与 `--gaia` 同用。 |
| `--gaia-limit <n>` | integer | 不限 | 最多跑这么多条选中的 GAIA 行。必须与 `--gaia` 同用。 |
| `--repeat <n>` | integer | `1` | 每张选中套件里的卡跑这么多次（`1..=10`）。必须与 `--general` 或 `--kernel`，以及 `--live` 同用。 |
| `--baseline <file>` | string | — | 记录一次通过的卡套件 live 运行，或与同模型的已保存运行比较。必须与 `--general` 或 `--kernel`，以及 `--live` 同用，不能与 `--list` 同用。 |
| `--history <dir>` | string | — | 把每次卡套件 live 运行归档成 JSON。必须与 `--general` 或 `--kernel`，以及 `--live` 或 `--trend` 同用，不能与 `--list` 同用。 |
| `--brief <dir>` | string | — | 为每次失败的卡套件 live 尝试写改进简报，一次命令一个运行目录。必须与 `--general` 或 `--kernel`，以及 `--live` 同用，不能与 `--list` 同用。 |
| `--trend` | bool | `false` | 打印 `--history` 里最新十次运行；不运行任务，也不加载 provider。必须与 `--general` 或 `--kernel`，以及 `--history` 同用，不能与运行旗标同用。 |
| `--gate` | bool | `false` | 任一张卡的通过率低于 `--baseline` 时退出 `1`。必须与 `--general` 或 `--kernel`、`--live`、`--baseline` 同用，且 baseline 必须已经录制；不能与 `--list` 同用。 |
| `--keep` | bool | `false` | 保留每个任务的临时工作区与数据目录。 |
| `-h`, `--help` | flag | — | 在 stdout 上打印用法，退出 `0`。 |

脚本化任务有：`read_one_file`（工具结果被喂回模型）、`write_one_file`（文件真的存在）、
`tool_error_is_visible`（缺文件是可见的工具错误）、`answer_without_tool`（没有工具调用的
普通最终答复）。

live 任务有：`read_file`（通过真实工具读夹具并回答里面的词）、`write_file`（通过真实文件
工具写 `alpha.txt`）、`answer`（普通回答，不要求工具）、`tool_call`（问候加一次工具调用）、
`tool_select_grep`（选择内容搜索而不是猜）、`tool_error_recovery`（一次可见的缺文件错误，
然后写入并读回）、`tool_search_discovery`（通过 `tool_search` 发现长尾 glob 工具）。
`latency_probe` 复用问候加工具调用的形状，只作延迟样本：它不在默认 `--live` 集合里，
所以普通冒烟不会多花一次模型调用；用 `--live-task latency_probe` 选中时才出现在报告里。
它不进入正确性分母；只有在它是唯一被选中的任务时，才参与退出码。

一条 GAIA 行需要 `task_id`、`Question`、`Level` 和 `Final answer`；`file_name` 与
`file_path` 可选。既接受官方大写字段名，也接受
`taskId`/`question`/`level`/`finalAnswer`/`fileName`/`filePath`。有附件时先试
`file_path`，再试 `file_name`，都相对于数据集文件所在目录（裸文件名还会试
`2023/validation/` 与 `attachments/`）。文件会被复制进任务工作区，本地路径追加到
prompt。`--gaia` 不能与 `--list`、`--task` 或 `--live-task` 同用。

不加 `--json` 时，每个脚本化或 live 任务打印一行：

```text
PASS read_one_file steps=2 tools=1 errors=0 tokens=23/10 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=23 model=0ms wall=5ms
```

每个失败的检查后面跟一条缩进的 `- <failure>`，最后一行是
`<passed>/<total> tasks passed; correctness <n>/<n>, latency probes <n>/<n>`。失败的延迟
探针标成 `WARN` 而不是 `FAIL`；只要同时跑了正确性任务，它就不让命令失败。带 `--keep` 时，
每个任务还会打印 `  kept: <path>`；不带时，临时目录会被尽力删除。

GAIA 模式有自己的人读报告：每行打印任务 id、级别、步数、工具调用、工具错误、token 与
墙钟时间，最后一行是 `<passed>/<total> correct (<accuracy>%)`。失败的行后面跟一条缩进的
`- <failure>`；带 `--keep` 时还会打印 `  kept: <path>`。

通用模式每张卡打印一行，最后一行是不能被读成模型结果的汇总：

```text
PASS fixture G1 Two-source research note checks=4 skipped=0 wall=2ms
PASS fixture G2 DOCX with a table checks=3 skipped=1 wall=6ms
...
8/8 fixtures passed; agent=not-run; live-only checks skipped=2
```

失败的检查后面跟一条缩进的 `- <failure>`；带 `--keep` 时，打印卡的临时目录
`  kept: <path>`，且它在运行结束后保留。

`--general --live` 每张卡打印一行，最后一行点名模型：

```text
PASS live G1 Two-source research note checks=4 steps=3 tools=3 errors=0 tokens=2871/288 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=2871 model=3100ms tools=800ms other=362ms wall=4262ms
PASS live G2 DOCX with a table checks=4 steps=7 tools=7 errors=0 tokens=14174/1419 cache=0/0 hits=0 ttft=0/0 calls=0 uncached=14174 model=18500ms tools=4000ms other=549ms wall=23049ms
...
8/8 live tasks passed; correctness 8/8, latency probes 0/0; model=auto/deepseek-v4.1-flash
pass rate: 8/8 (100.0%), Wilson 95% CI [67.6%, 100.0%]
```

带 `--repeat 3` 时，每行在 `live` 后面标 `#<attempt>/3`，汇总统计的是尝试次数而不是
卡数：

```text
PASS live #1/3 G1 Two-source research note checks=4 steps=3 tools=3 errors=0 tokens=2871/288 wall=4262ms
...
24/24 live attempts passed (repeat=3); model=auto/deepseek-v4.1-flash
per card: G1 3/3, G2 3/3, G3 3/3, G4 3/3, G5 3/3, G6 3/3, G7 3/3, G8 3/3
pass rate: 24/24 (100.0%), Wilson 95% CI [86.2%, 100.0%]
```

`pass rate:` 行总是跟在汇总后面。它重复 `passed/total`、百分比，以及对尝试次数计算的
95% 双侧 Wilson 得分区间（`z = 1.96`），这样小套件不会被读成精确的比率：9/9 的 95% 区间
是 `[70.1%, 100.0%]`，8/9 是 `[56.5%, 98.0%]`。`--repeat` 运行中若有卡通过了一部分尝试
但不是全部，还会打印 `flaky cards: <id> <passed>/<total>, ...`。

`tools` 是工具调用次数，不是模型步数；多轮卡是各轮之和。失败的卡打印失败项，带
`--keep` 时还会打印保留下来的工作区。

`--kernel --live` 沿用同样的行形状。在通过汇总后面多打印一行聚合：

```text
kernel: success=6/8 (75.0%) steps=31 tools=24 errors=2 tokens=18000/900 cache=1200/300 hits=2 uncached=1500 ttft=900/2400 calls=5 interventions=1 model=12000ms tools=800ms other=400ms p50=1200ms p95=4200ms
```

这些计数是各次尝试的和；`firstTokenMs` 是每次尝试第一次模型调用的首 token 时间，
`totalFirstTokenMs` 是各次调用首 token 时间之和，`firstTokenCalls` 是报告了该值的调用数。
`uncachedInputTokens` 是提示侧没命中缓存的 token。`p50`/`p95` 对尝试的墙钟时间用 nearest-rank。它们描述这一次运行，
不是稳定的延迟分布。

`--trend` 不调用模型，打印最新十次归档运行：

```text
history: .h-agent/eval-history (2 runs)
  2026-12-04T09:00:00Z  auto/deepseek-v4.1-flash  repeat=1  8/8
  2026-12-04T10:30:00Z  auto/deepseek-v4.1-flash  repeat=3  23/24
```

带 `--gate` 时，回归会打在 baseline 行后面，并把退出码改成 `1`；掉下来但仍通过了一半
及以上尝试的卡改为打印成抖动，不改变退出码：

```text
gate: FAIL
  - G6 1/3 is below baseline 1/1
gate: pass
  - jitter (not gated): G6 2/3 vs baseline 1/1
```

`--list` 每个任务打印一行（任务名、补齐空格、说明）。`--list --live` 改为列出 live
任务。`--list --json` 是一个对象：

```json
{"tasks": [{"name": "read_one_file", "description": "..."}]}
```

`--json`（不带 `--list`）是一个对象，含 `passed`、`total`、`correctness`（`{passed,total}`）、
`latency`（`{passed,total}`）与 `tasks`。每个任务报告含 `task`、`kind`（`correctness` 或
`latency`）、`passed`、`steps`、`toolCalls`、`toolErrors`、`toolNames`、`requests`、
`inputTokens`、`outputTokens`、`cacheReadTokens`、`cacheWriteTokens`、`cacheReadCalls`、
`uncachedInputTokens`、`firstTokenMs`、`totalFirstTokenMs`、`firstTokenCalls`、`elapsedMs`、
`modelMs`、`finalText`、`error`、`failures`，带 `--keep` 时还可选 `keptDir`。`error` 是
字符串或 `null`；`failures` 是数组（成功时为空）。`--task` 与 `--list` 不能同时使用。

`--general --json` 是一个对象，含 `mode`（`general-offline`）、`agentRan`（永远是
`false`）、`passed`、`total`、`tasks`。每个通用任务报告含 `id`、`title`、`passed`、
`checks`、`skipped`、`elapsedMs`、`failures`，带 `--keep` 时还可选 `keptDir`。
`--general --list --json` 是一个对象，含 `mode`（`general`）、`agentRan`（`false`）与
`tasks`；每个列表条目含 `id`、`title`、`kind`、`summary`、`promptTurns`、
`allowedTools`、`requires`、`steps`、`toolCalls`。`--kernel --json` 与
`--kernel --list --json` 使用同样的形状，mode 分别是 `kernel-offline` 与 `kernel`。

`--general --live --json` 是一个对象，含 `mode`（`general-live`）、`agentRan`（`true`）、
`model`、`recordedAt`、`repeat`、`passed`、`total`、`tasks`、`stats`，以及可选的 `baseline` 与
`gate`。`stats` 含 `passed`、`total`、`rate`、`wilson95Low`、`wilson95High`、`stableCards`
（每次尝试都通过的卡数）与 `flakyCards`（通过了一部分尝试但不是全部的卡，对象含 `id`、
`passed`、`total`）。每个任务报告含 `id`、`title`、`attempt`、`passed`、`checks`、`steps`、
`modelCalls`、`toolCalls`、`toolErrors`、`inputTokens`、`outputTokens`、`cacheReadTokens`、
`cacheWriteTokens`、`cacheReadCalls`、`uncachedInputTokens`、`firstTokenMs`、
`totalFirstTokenMs`、`firstTokenCalls`、`humanInterventions`、`modelMs`、`toolMs`、`otherMs`、
`elapsedMs`、`finalText`、`error`、`failures`，带 `--keep` 时还可选 `keptDir`。`attempt` 是从 1 开始的重复序号；不带 `--repeat` 时是
`1`。`recordedAt` 是报告的 UTC 时间。`finalText` 是最后一轮的最终答复；`error` 是准备/
运行错误字符串或 `null`；`failures` 是数组，成功时为空。`--kernel --live --json` 使用同
一个对象，`mode` 是 `kernel-live`，并多一个 `metrics` 对象，含 `passed`、`total`、
`successRate`、`steps`、`modelCalls`、`toolCalls`、`toolErrors`、`inputTokens`、`outputTokens`、
`cacheReadTokens`、`cacheWriteTokens`、`cacheReadCalls`、`uncachedInputTokens`、`firstTokenMs`、
`totalFirstTokenMs`、`firstTokenCalls`、`humanInterventions`、`modelMs`、`toolMs`、`otherMs`、
`latencyP50Ms`、`latencyP95Ms`。`modelMs` 是记录的模型调用耗时之和，`toolMs` 是工具结果
`meta.durationMs` 之和，`otherMs` 是 wall 减去这两项。带 `--baseline` 时，`baseline` 含 `path`、`recorded`（这次运行写了文件
时为 true）、`model`、`repeat` 与 `tasks`；每个 baseline 任务含 `id`、`passed`、`total`、
`currentPassed`、`currentTotal`，其中 `passed`/`total` 是保存的那次，
`currentPassed`/`currentTotal` 是本次。带 `--gate` 时，`gate` 含 `failed`、`regressions` 与
`jitter`；每条回归与每条抖动项都含 `id`、`baselinePassed`、`baselineTotal`、
`currentPassed`、`currentTotal`。`regressions` 是门禁失败项；`jitter` 是低于 baseline、
但仍通过了一半及以上尝试的卡。`--general --live --list` 保持上面的列表形状，不加载 provider。

`--trend --json` 是一个对象，含 `mode`（`general-history` 或 `kernel-history`）、`dir`、
`total`、`skipped` 与 `runs`；每次运行含 `file`、可选的 `recordedAt`、`model`、`repeat`、
`passed`、`total`。`total` 数的是可读运行；`skipped` 数的是读不了或没有任务的文件。

`--gaia --json` 是一个对象，含 `dataset`、`model`、`passed`、`total`、`accuracy`、
`warnings`、`tasks`。每个 GAIA 任务报告含 `taskId`、`level`、`correct`、`prediction`、
`answer`、`steps`、`toolCalls`、`toolErrors`、`requests`、`inputTokens`、
`outputTokens`、`elapsedMs`、`modelMs`、`error`、`failures`，带 `--keep` 时还可选
`keptDir`。`warnings` 是数组（例如 web client 构造失败时）。

- **stdout**：给人读的报告、任务列表，或者一个 JSON 文档。
- **stderr**：`h-agent eval: <message>`，一行，带前缀。
- **退出 `0`**：选中的每个正确性任务或 GAIA 行都通过；选中的延迟探针只有在没有正确性
  任务时才单独决定退出码。**`1`**：至少一个正确性任务或唯一的延迟探针失败、配置了模型后的
  准备阶段失败、`--gate` 发现回归，或者历史目录里有文件但没有任何可读运行。**`2`**：
  用法错误（未知旗标、`--task` 缺值或为空、未知任务名、`--model`/`--live-task` 未与
  `--live` 或 `--gaia` 同用、未知 live 任务、`--live` 或 `--general --live` 没有配置
  模型、`--gaia` 与 `--list`/`--task`/`--live-task` 同用、`--gaia-level` 或
  `--gaia-limit` 未与 `--gaia` 同用、`--general` 或 `--kernel` 与 `--gaia`/`--live-task`
  同用、`--general` 与 `--kernel` 同用、`--general --list` 或 `--kernel --list` 与
  `--task` 同用、`--repeat` 或 `--baseline` 未与卡套件及 `--live` 同用、`--repeat`
  超出 `1..=10`、`--baseline` 与 `--list` 同用、baseline 是为另一个模型或另一个套件
  记录的、`--history` 未与卡套件及 live 或 `--trend` 同用、`--brief` 未与卡套件及
  `--live` 同用或与 `--list` 同用、`--trend` 未与卡套件及 `--history` 同用或与运行旗标
  同用、`--gate` 未与卡套件、`--live` 及 `--baseline` 同用或 baseline 文件不存在，或者
  `--list` 与 `--task` 同用）。

### 2.11 `h-agent verify [flags]`

读取工作区里的 `.h-agent/environment.json`，按顺序运行 `verify.test`、`verify.lint`、
`verify.build` 下的命令。它是 `environment` 工具的执行侧对照：工具只报告声明，不启动任何
东西；这条命令是操作者明确要求运行它们。清单缺失，或某一段没有命令，都退 `1`——"没得跑"
不是"已验证"。

```text
h-agent verify [--workspace <dir>] [--sandbox <mode>] [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>] [--only <kind>] [--timeout-ms <n>] [--dry-run] [--remote-check] [--json]
```

| 旗标 | 类型 | 默认 | 含义 |
| --- | --- | --- | --- |
| `--workspace <dir>` | string | 当前目录 | 读取清单并运行命令的工作区根。 |
| `--sandbox <mode>` | string | 配置项 `sandbox` | `read-only`、`workspace-write` 或 `full-access`。配置里的额外读/写路径与网络授权按 `chat` 的规则生效。 |
| `--ssh <target>` | string | — | 在 OpenSSH 主机上运行每条选中的命令。必须同时给 `--ssh-workspace` 且 `--sandbox full-access`；本地工作区是读取清单和跑双向标记探测的地方。两边都必须可写；只读远端树不被支持。`--dry-run` 跳过探测。 |
| `--ssh-workspace <dir>` | string | — | SSH 主机上运行每条命令的绝对 POSIX 目录。必须与 `--ssh` 同时给出。 |
| `--ssh-port <n>` | integer | `~/.ssh/config` | 非默认 OpenSSH 端口，`1..65535`；需要 `--ssh`。 |
| `--ssh-identity <path>` | string | `~/.ssh/config` | 传给 OpenSSH 的身份文件（`-i`）；需要 `--ssh`。 |
| `--only <kind>` | string | 全部 | 只运行 `test`、`lint` 或 `build`。 |
| `--timeout-ms <n>` | integer | shell 默认（`120000`） | 每条命令的超时，`1..600000`。 |
| `--dry-run` | bool | `false` | 打印选中的命令，不启动进程。 |
| `--remote-check` | bool | `false` | 只跑共享树探测并退出；需要 `--ssh` 与 `--ssh-workspace`，不读清单，不能与 `--dry-run` 同用。 |
| `--json` | bool | `false` | stdout 上输出一个 JSON 对象，而不是给人读的报告。 |
| `-h`, `--help` | flag | — | 在 stdout 上打印用法，退出 `0`。 |

每条命令都是一次 `shell` 调用，`description` 为 `verify.<kind>`，所以它使用与 agent 的
shell 相同的 `cmd.exe /c`（Windows）或 `/bin/sh -c`（其他平台）调用、相同的危险命令检查和
相同的沙箱执行器。给了 `--ssh` 时，执行器不会附着到远端进程；命令通过 `ssh` 变成
`cd <remote-workspace> && /bin/sh -lc <command>`，并且只接受 `full-access`，因为远端账号
就是边界。非零退出是数据，并让这条命令失败；超时、沙箱拒绝、命令被拦截，或者 shell
起不来，也都算失败。选中的每条命令都会运行，即使前面已经失败，这样报告覆盖整段而不是在第
一条红线处停下。没有审批提示，也没有升级：命令是操作者敲的，`--sandbox` 就是边界。不会向
任何会话日志追加事件。给了 `--ssh` 时，第一条命令之前（`--dry-run` 除外）会在两边的
`.h-agent/` 各写一个标记并从对端读回；任一方向不可见就打印 `remote workspace check: …` 并退
`1`，否则清单和命令描述的就是两棵不同的树。任一侧不可写（只读挂载或权限失败）也会以
`remote workspace is not writable` 退 `1`；只读远端树不被支持，不会被当成只读模式。

`--remote-check` 在探测后停止。它需要 `--ssh` 与 `--ssh-workspace`，不读
`.h-agent/environment.json`，不启动任何命令，且不能与 `--dry-run` 同用。人类可读形态在
stdout 打印一行 `remote workspace check: ok (target=<target>, workspace=<remote>, local=<local>)`；
失败时在 stderr 打印 `h-agent verify: remote workspace check: <reason>` 并退 `1`。给了
`--json` 时，输出是单一事实而不是 verify 报告：成功为
`{"ok": true, "workspace": "...", "remote": {target, workspace, port?}}`；失败为同一个对象、
`"ok": false`，并带 `"error"`。缺少 `--ssh` 对是用法错误（`2`），不是检查失败，因为没有
命名任何远端树。

给人读的报告为每条命令打印一行 `PASS` 或 `FAIL`，最后一行是
`verify: <passed>/<total> passed (sandbox=<mode>)`。失败的命令在存在失败码时还会打印
`code:`，并缩进打印一段输出摘录，上限 4 KiB / 80 行；`--json` 携带完整的、已被 shell
截断的输出。`--dry-run` 时行首是 `DRY`，不启动进程，摘要说明计划了多少条命令。

`--json` 是一个对象：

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

`status` 是 `pass`、`fail` 或 `planned`。dry run 把 `passed` 保持为 `0`，`exitCode` 设为
`null`，`durationMs` 设为 `0`，`output` 设为 `""`。给了 `--ssh` 时，对象还带
`remote: {target, workspace, port?}`，dry run 也有；其他情况下这个字段不出现。只有连命令都计划不出来时，`error` 才是
字符串：清单缺失或非法，或者选中的段为空。这些情形仍产出这个对象并退 `1`；工作区、配置与
沙箱的准备错误只走 stderr，因为此时还报不出一个报告。

- **stdout**：给人读的报告，或者一个 JSON 文档。
- **stderr**：`h-agent verify: <message>`，单行，带前缀。
- **退出 `0`**：选中的每条命令都通过，`--remote-check` 找到一棵双方可写的共享树，或者
  `--dry-run` 至少计划出一条命令。**`1`**：任一所选命令没有通过，清单缺失或非法，选中的段为空，或者
  `--remote-check` 失败。**`2`**：用法错误（未知旗标、缺值、
  非法 `--only`、非法 `--timeout-ms`、非法 `--sandbox`、非法 `--ssh-port`、SSH 旗标没有成对给出、`--remote-check` 缺少 `--ssh`/`--ssh-workspace`、`--remote-check` 与 `--dry-run` 同用，或者意外的位置参数）。

### 2.12 `h-agent pr [flags]`

从一份会话渲染一份 pull-request 草稿。默认只读：读取
`<dataDir>/sessions/<id>.jsonl`，向 git 查询工作区状态，然后打印 Markdown。它从不创建分支、
commit 或 pull request，也从不调用 GitHub。`--verify` 是唯一会启动进程的旗标；它运行与
`h-agent verify` 相同的 `.h-agent/environment.json` 段和相同的沙箱；给了 `--ssh` 时走同一条
OpenSSH 路径。

`--publish` 是显式的写入路径。它拒绝脏工作树，并且在 `--verify` 失败时拒绝继续。它可以在
`HEAD` 处创建一个本地分支，用 `git push --set-upstream` 推送（从不 force），然后调用 GitHub
REST API 打开 pull request。它从不 commit、从不 stage，也不改写已有分支；已有的 `--branch`
必须已经指向 `HEAD`。`--publish` 必须显式给出一个不是 `HEAD` 的 `--base` 分支。

```text
h-agent pr --session <id> [--data-dir <dir>] [--workspace <dir>] [--base <ref>]
          [--title <text>] [--verify] [--sandbox <mode>]
          [--ssh <target> --ssh-workspace <dir>] [--ssh-port <n>] [--ssh-identity <path>]
          [--timeout-ms <n>] [--diff]
          [--publish] [--repo <owner/name>] [--remote <name>]
          [--branch <name>] [--api <url>] [--provider <name>] [--as-draft] [--json]
```

| 旗标 | 类型 | 默认 | 含义 |
| --- | --- | --- | --- |
| `--session <id>` | string | 必填 | 要描述的会话。日志是 `<dataDir>/sessions/<id>.jsonl`；空、`.`、`..`、`/` 和 `\\` 都是用法错误。 |
| `--data-dir <dir>` | string | 配置项 `dataDir` | 从这个目录读取会话，而不是配置里的目录。 |
| `--workspace <dir>` | string | 会话记录的工作区，否则当前目录 | 要检查的工作区。它必须存在且是目录；git 根可以是在它之上的一层。 |
| `--base <ref>` | string | `HEAD` | 用来做 diff 的 commit-ish。带 `--publish` 时它是 base 分支且必填；在那里以 `-` 开头或等于 `HEAD` 都是用法错误。 |
| `--title <text>` | string | 会话标题，然后是目标文本，最后是 `H-Agent session <id>` | 覆盖 Markdown 标题。 |
| `--verify` | bool | `false` | 按顺序运行 `verify.test`、`verify.lint` 和 `verify.build`。 |
| `--sandbox <mode>` | string | 配置项 `sandbox` | `read-only`、`workspace-write` 或 `full-access`；只在带 `--verify` 时有意义。 |
| `--ssh <target>` | string | — | 在 OpenSSH 主机上运行验证命令；需要 `--verify`、`--ssh-workspace` 和 `--sandbox full-access`。跑与 `verify` 相同的双向工作区探测；两边都必须可写。 |
| `--ssh-workspace <dir>` | string | — | SSH 主机上的绝对 POSIX 目录；需要 `--verify` 与 `--ssh`。 |
| `--ssh-port <n>` | integer | `~/.ssh/config` | 非默认 OpenSSH 端口，`1..65535`；需要 `--verify` 与 `--ssh`。 |
| `--ssh-identity <path>` | string | `~/.ssh/config` | 传给 OpenSSH 的身份文件（`-i`）；需要 `--verify` 与 `--ssh`。 |
| `--timeout-ms <n>` | integer | shell 默认（`120000`） | 每条命令的超时，`1..600000`；只在带 `--verify` 时有意义。 |
| `--diff` | bool | `false` | 附上一段 unified diff 摘录，上限 32 KiB。 |
| `--publish` | bool | `false` | 推送 `HEAD` 所在分支并创建 GitHub pull request 或 GitLab merge request。需要干净工作树和 `--base <branch>`。 |
| `--repo <owner/name>` | string | 从 remote URL 推导 | 代码托管 API 的目标仓库。必须恰好是 `owner/name`，字符安全。 |
| `--remote <name>` | string | `origin` | 要推送的 git remote。remote 必须存在，且 `git remote get-url` 能读到。 |
| `--branch <name>` | string | 当前分支 | 在 `HEAD` 处创建并推送的分支。若已存在，必须指向 `HEAD`；base 不能与 head 相同。 |
| `--api <url>` | string | `https://api.github.com` 或 `https://gitlab.com/api/v4` | 代码托管 REST API 基地址。只有 loopback 主机接受 `http`；拒绝 fragment 和 query。 |
| `--provider <name>` | string | `auto` | `github`、`gitlab` 或 `auto`（按 remote URL 或 API URL 推断）。 |
| `--as-draft` | bool | `false` | 让代码托管把 pull/merge request 创建为草稿。需要 `--publish`。 |
| `--json` | bool | `false` | stdout 上输出一个 JSON 对象，而不是 Markdown 草稿。 |
| `-h`, `--help` | flag | — | 在 stdout 上打印用法，退出 `0`。 |

会话日志用与 `h-agent trace` 相同的严格读取器解析：记录要对照 `FORMAT_VERSION` 和请求的会话
id 检查。最后一条记录没有换行时，报告为 `partialTail` 并忽略，而不是修复。未知事件类型是数据，
不会让草稿失败。日志缺失、为空、记录畸形，或版本/会话不符，都退 `1`。

git 在仓库根读取，带 `--no-optional-locks`，不使用外部 diff/textconv 驱动。`status` 会列出
未跟踪文件；`diff --stat` 不包含它们，所以草稿会说明这一点。status 与 stat 各自上限 8 KiB；
`--diff` 上限 32 KiB。上限在 JSON 的布尔字段里可见，在文本里以 `[truncated at N bytes]`
标记。`changedFiles` 数 `git status --porcelain=v1` 的每一行，包括未跟踪文件。

Markdown 有四节：**Summary**（会话、工作区、目标、请求与最后回答）、**Changes**（分支、
head、base、status 与 diff stat）、**Verification**（未运行、通过、失败或错误）以及
**Notes**（命令是草稿还是 `--publish` 的正文；命令有没有运行）。验证失败时草稿仍然打印，
退出状态是 `1`；报告不会把"有东西失败"变成"已验证"。失败的命令显示退出码、code 和输出摘录
（4 KiB / 80 行）；JSON 携带被 shell 截断后的完整输出。

publish 的预检是 fail closed：

- GitHub 的 token 来自 `--token-stdin`；否则 `GITHUB_PAT`、`GITHUB_TOKEN` 或 `GH_TOKEN`；否则
  `H_AGENT_CREDENTIALS` 所指文件里的 `GITHUB_PAT`/`GITHUB_TOKEN`/`GH_TOKEN`；最后才是
  `h-agent github save`（§2.17）保存的那一个。GitLab 的 token 来自 `--token-stdin`；否则
  `GITLAB_TOKEN` 或 `GL_TOKEN`；否则 `H_AGENT_CREDENTIALS` 文件里的
  `GITLAB_TOKEN`/`GL_TOKEN`。token 只放进 `Authorization`（GitHub）或 `PRIVATE-TOKEN`
  （GitLab）头，绝不打印。对 HTTPS remote，同一个 token 会以作用域化的 Git `http.extraheader`
  通过子进程环境提供给 push，所以不会出现在 argv 里；SSH 与本地 remote 使用各自的传输。
- 在第一次写入之前先解析 remote 与仓库；remote URL 不是 `owner/name` 时 `--repo` 必填。
- 只有在 token、remote、API 与干净工作树检查都通过之后才创建分支。已存在但指向别的 commit
  的分支会被拒绝。
- 验证失败、脏工作树、token 错误、正文超过 65,000 字节，或分支/base 冲突，都会在推送前停下。
- 只有 `--publish` 会写本地分支、推送或调用 GitHub；默认路径仍然只读。
- 如果推送成功但 GitHub 返回错误，分支已经在远端；`publish.pushed` 是 `true`，`publish.error`
  说明 GitHub 说了什么。

已有的 pull request 不会被更新：GitHub 的 `422` 会被报告，分支仍留在远端。只支持 GitHub
REST API，不支持 GitLab 等其他 forge。

`--json` 是一个对象，Markdown 在 `markdown` 里：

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

没有折叠出目标时 `session.goal` 是 `null`。`session.workspace` 是 `session/start` 里记录的
工作区；`git.repo` 是 git 实际使用的仓库根。没有给 `--verify` 时 `verify` 是 `null`。`verify`
对象有 `ran`、`sandbox`、`passed`、`total`、`error` 和 `commands`；给了 `--ssh` 时还带
`remote: {target, workspace, port?}`。每条命令有 `kind`、
`command`、`status`、`exitCode`、`code`、`durationMs`、`output` 和 `truncated`。`status`
是 `pass`、`fail` 或 `planned`。

没有 `--publish` 时 `publish` 是 `null`。带它时，对象有 `requested`、`attempted`、`pushed`、
`remote`、`branch`、`repo`、`api`、`pullRequest` 和 `error`。GitHub 返回之前 `pullRequest` 是
`null`；返回之后有 `number`、`url`、`state`、`draft` 和 `title`。`attempted` 只有在预检之后、
第一次本地写入之前才变成 `true`；`pushed` 在 `git push` 成功之后变成 `true`。publish 失败会保留
Markdown，并把原因放进 `publish.error`；顶层 `error` 仍留给会话/git 失败。

会话或 git 失败且带 `--json` 时，打印同一个对象，`error` 有值、`markdown` 为空，并保留已经
读到的部分；不编造任何东西。用法错误从不产出 JSON。

- **stdout**：Markdown 草稿，或者一个 JSON 对象。人类可读的 `--publish` 成功时，stdout 仍然只有
  Markdown 正文。
- **stderr**：`h-agent pr: <message>`，单行，带前缀。人类可读的 publish 成功会多一行
  `h-agent pr: published #<n> <url>`；publish 失败会多一行 `h-agent pr: publish: <message>`。
- **退出 `0`**：草稿已写出，每一条选中验证命令都通过，并且带 `--publish` 时 pull request 已创建。
  **`1`**：会话、git、验证或 publish 失败；正文存在时草稿仍会打印。**`2`**：用法错误
  （`--session` 缺失或为空、非法 id、未知 flag、缺值、非法 `--sandbox`、非法 `--timeout-ms`、
  非法 `--base`、publish 专用旗标没有 `--publish`、`--publish` 没有 base 分支、非法
  `--repo`/`--api`、SSH 旗标没有 `--verify` 或没有成对给出、非法 `--ssh-port`，或者意外的位置参数）。

### 2.13 `h-agent auth <command>`

给接受 bearer access token 的提供方做 OAuth 2.0 登录。预置可以填入公开的客户端
注册；不用预置时，客户端注册由操作者在 `config.json` 的 `oauth` 段里给出。

| 子命令 | 行为 | 退出 |
| --- | --- | --- |
| `login [--device\|--code] [--no-browser] [--manual-code] [--account <name>]` | 跑 RFC 8628 设备授权；只配了 `authorizeUrl` 时跑回环授权码 + PKCE。`--manual-code` 使用提供方的 copy-code 回调，从 stdin 读 `code#state`，不绑定回环端口。等待前先打印 URL（和设备码）；`--no-browser` 不会尝试打开浏览器。`workbuddy` 与 `glm-coding-plan` 预置改用各自的浏览器流程；API-key 线路只保存 `H_AGENT_API_KEY`。`--account <name>` 选择内置线路里的一个已存账号；空名字是默认账号。 | `0` 已登录，`1` 提供方/IO 失败，`2` flag 错误 |
| `status [--account <name>]` | 打印 `not logged in`，或 token 的过期时间/scope 与文件路径。不联网。 | `0`，token 文件读不了时 `1` |
| `logout [--account <name>]` | 删除本线路、本账号的令牌文件；属于另一条线路的旧文件不会被删除。文件本来不存在也算 `0`。 | `0` 或 `1` |
| `browser login <url> [--profile <name>] [--browser <chromium\|firefox\|safari>] [--timeout <sec>] [--json]` | 打开可见 Chromium（默认；Edge/Chrome/Chromium，可用 `H_AGENT_BROWSER` 覆盖）、Firefox（`--browser firefox`，可用 `H_AGENT_FIREFOX` 覆盖）或 macOS Safari（`--browser safari`，共用系统 cookie jar，无独立 profile）窗口访问 `<url>`（Chromium/Firefox 使用 `<dataDir>/web-auth/browsers/<name>/` 下的持久 profile），等操作者手动登录后按 Enter，再导出 cookie（Chromium 关闭前经 CDP；Firefox 关闭后从 `cookies.sqlite` 经 `node:sqlite` 读取；Safari 从 `Cookies.binarycookies` 读取）并原子写入 `<dataDir>/web-auth/<name>.json`（Windows 用 DPAPI 封装；其他平台为 0600 明文 JSON；≤2 MiB、≤500 条）。`<name>` 默认 `default`，须匹配 `[A-Za-z0-9._-]{1,64}`（拒绝 `.`/`..` 等文件名）；`--timeout` 为 5–300 秒（默认 180）。绝不打印 cookie 值，摘要只含名称、来源 URL、保存时间、数量与跳过数。 | `0` 已保存，`1` 浏览器/CDP/SQLite/IO 失败，`2` 参数或 URL 错误 |
| `browser list [--json]` | 列出已保存 profile 的名称、cookie 数量、保存时间（UTC）和来源 URL；损坏文件跳过并在 stderr 警告，不泄漏 cookie 值。`--json` 输出 `{name, savedAt, sourceUrl, cookieCount}` 数组。 | `0` 或 `1` |
| `browser logout <name> [--json]` | 删除 cookie profile 文件及其持久浏览器 profile 目录；未知 profile 返回 `1`。`--json` 输出 `{name, cookieFileRemoved, browserProfileRemoved}`。 | `0`、`1` 或 `2` |
| `email login --provider <google\|microsoft> [--client-id <id>] [--client-secret <secret>] [--profile <name>] [--tenant <name>] [--device] [--no-browser] [--json]` | 为本地 `email` 工具做交互式 OAuth 登录。默认跑 `127.0.0.1` 回环授权码 + PKCE；`--device` 跑 RFC 8628 设备码流程（POST 提供方 device 端点，打印 `verification_uri` + `user_code`、绝不打印 `device_code`，再以 `grant_type=urn:ietf:params:oauth:grant-type:device_code` 轮询 token 端点，处理 `authorization_pending`、`slow_down`（间隔 +5 秒）、`expired_token` 与 `access_denied`）。`--provider`（或 `H_AGENT_EMAIL_OAUTH_PROVIDER`）选择 Google（`https://mail.google.com/`，`access_type=offline&prompt=consent`）或 Microsoft（`--tenant` 默认 `common`，scope `offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send`）。client id 来自 `--client-id` 或 `H_AGENT_EMAIL_OAUTH_CLIENT_ID`；可选 secret 来自 `--client-secret` 或 `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`。把 `{v,provider,tokenUrl,clientId,clientSecret?,refreshToken,scope?}` 原子写入 `<dataDir>/email/oauth/<profile>.json`（Windows 用 DPAPI 封装；其他平台为 0600 明文 JSON；profile 匹配 `[A-Za-z0-9._-]{1,64}`，默认 `default`）。响应缺少 `refresh_token` 时拒绝。等待前打印授权 URL（或设备码提示）；绝不打印授权码、设备码、refresh token 或 client secret；`--json` 只输出元数据。 | `0` 已保存，`1` 回调/token/IO 失败，`2` flag 错误 |
| `email status [--profile <name>] [--json]` | 打印 `not logged in (profile <name>)` 或 profile 的 provider/路径元数据；绝不打印 refresh token 或 client secret。`--json` 输出 `{profile,loggedIn,provider?,tokenUrl?,clientId?,hasClientSecret?,scope?,path?}`。 | `0`，profile 损坏/不可读时 `1` |
| `email logout [--profile <name>] [--json]` | 删除 `<dataDir>/email/oauth/<profile>.json`；本来不存在也算 `0`。`--json` 输出 `{profile,removed}`。 | `0`、`1` 或 `2` |

本地 `email` 工具在未设置任何凭据环境变量时消费 email OAuth profile：`EmailConfig::from_env_with_dir` 读取 `<dataDir>/email/oauth/<profile>.json`（`H_AGENT_EMAIL_PROFILE` 选名称，默认 `default`）作为 refresh-token 配置，并在每次工具调用前换取 access token（内存缓存至近过期）；显式 `H_AGENT_EMAIL_PASSWORD` / `H_AGENT_EMAIL_OAUTH_TOKEN` / refresh-token 环境变量优先。profile 文件在 Windows 上用 DPAPI 封装（旧的 Windows 明文文件仍可读），其他平台为 0600 明文 JSON；用 `auth email logout` 删除。

浏览器登录 profile 面向不支持 OAuth API、需要人工登录的站点。`web_fetch` 与
`research` 接受可选 `auth` profile 名称：工具在联网前读取
`<dataDir>/web-auth/<name>.json`，仅把 domain（host-only 或前导点域）、path、
`secure`（仅 HTTPS）与过期时间都匹配目标 URL 的 cookie 拼成 `Cookie` 头发送；
`research` 只在页面抓取时携带，搜索请求绝不携带。`auth` 与显式 `Cookie` 头互斥
（`bad_args`）；profile 缺失或损坏在发请求前返回 `web_auth_unavailable`。HTTP 客户端
跨源重定向仍丢弃凭证，结果 `meta.auth` 只记录 profile 名，cookie 值不会出现在工具
输出、CLI 输出或诊断里。profile 文件在 Windows 上用 DPAPI 封装（旧的 Windows 明文文件仍可读），其他平台为 0600 明文 JSON；需要同时删除已保存 cookie 与浏览器数据时用 `auth browser logout`。`--browser firefox` 以 `--profile <dir> --no-remote --new-instance` 启动 Firefox，按 Enter 后关闭并读取 `cookies.sqlite` 的 `moz_cookies`；需要带 `node:sqlite` 的 Node（Node 22.5+）。`--browser safari` 仅支持 macOS：执行 `open -a Safari <url>`，保持用户 Safari 窗口打开，按 Enter 后导出 `~/Library/Cookies/Cookies.binarycookies`（或 `H_AGENT_SAFARI_COOKIES`，再回退 Safari 容器路径）；非 macOS 在启动 helper 前直接报错。

配置：`oauth.preset` 可选 `crates/config/src/subscription/mod.rs` 里的任意内置订阅 id；
OAuth 线路会填入该订阅登录的公开端点与 client id，目录同时为 `oauth.preset` 和
`provider` 固定 wire 协议与默认 base URL。API-key 线路不需要 client 注册。
不用预置时，`oauth.clientId` 与
`oauth.tokenUrl` 必填；`oauth.deviceAuthorizationUrl` 或 `oauth.authorizeUrl` 二选一
决定流程。`oauth.scope`、`oauth.audience`、`oauth.clientSecret`、
`oauth.redirectUri`、`oauth.copilotTokenUrl`、`oauth.tokenStyle`（`form` 或 `json`）可选。`redirectUri` 必须是
`http://127.0.0.1:<port>/<path>` 或 `http://localhost:<port>/<path>`；端口 `0` 表示
临时端口。除回环（测试）外，端点必须 HTTPS。`oauth.tokenFile` 对内置订阅线路默认是
`<dataDir>/oauth/<canonical-line>.json`，自定义 OAuth 客户端默认是
`<dataDir>/oauth.json`。非空值是显式的单文件覆盖。
`oauth.account` 为内置线路里的账号命名（1–32 位 ASCII 字母、数字、`_` 或 `-`；
空值是默认账号）。命名账号写到
`<dataDir>/oauth/<canonical-line>.<account>.json`，没有旧文件回退；默认账号仍用上面的
路径。`oauth.account` 与 `oauth.tokenFile` 互斥，因为显式文件是一份共享覆盖。
`h-agent auth login|status|logout --account <name>` 只对本次调用选择账号，不改
`config.json`。多令牌改造之前的 `<dataDir>/oauth.json` 仍会在记录着当前线路同一个
`preset` 时作为默认账号的回退被读取；它不会被另一条线路或命名账号借用。因此切换线路或
账号会保留每个凭据文件，而不会替换上一个。

token 文件里含 refresh token。写入是原子的，Unix 上权限 `0600`；Windows 上用当前
用户的 DPAPI 加密。access token 在**每次 LLM 请求**前解析，而不是每个进程一次，所以过期
token 由需要它的那次请求刷新。刷新由同进程互斥锁和 `<token>.lock` 文件锁串行化，两个
`h-agent web` 进程不会把同一个 refresh token 轮换两次。只有 `accessToken` 会发给提供方；
任何命令都不打印它。即使走 Anthropic 或 Gemini 方言，OAuth token 也发
`Authorization: Bearer`；静态 API key 仍走 `x-api-key`/`x-goog-api-key`。

`anthropic` 预置会补 Claude Code 身份 system 前缀和订阅端点要检查的
`anthropic-beta`/`user-agent`/`x-app` 头。`h-agent auth login --manual-code` 使用
Anthropic 的 copy-code 回调（`https://platform.claude.com/oauth/code/callback`），
打印 URL 后从 stdin 读取粘贴的 `code#state`，因此远程 shell 不需要回环端口。
`openai-codex` 预置走 ChatGPT 的
`/backend-api/codex/responses`，从 access token 的 claim 里取 `chatgpt_account_id`
放进 `chatgpt-account-id`，并带 `store:false`。`openrouter` 预置用授权码换一个永久
API key，没有 refresh token。目录里的 API-key 线路（`relayone`、`opencode-zen`、
`claude-api`、`cline-pass`、`command-code`、`opendesign`、`qianwen-token-plan`、
`alibaba-token-plan`、`tencent-tokenhub`、`glm-coding-plan-key`、`glm-coding-plan-key-intl`、
`xiaomi-mimo`、`volcengine-ark`、`qianfan-token-plan`、`longcat`、`opencode-go`、`ollama`、
`step-code` 及地区变体）
都走同一条路径：`h-agent auth login` 读取一次 `H_AGENT_API_KEY` 并存进 token 文件，
之后的请求优先用这个文件，再回退到环境变量。`claude-api` 走 Anthropic Messages，
但不带 Claude Code 的 OAuth 身份头；`opencode-zen` 走 Responses；其余走 OpenAI Chat
Completions。`workbuddy` 预置没有 OAuth client id，也没有 RFC 8628
token URL；它在 `<backend>/v2/plugin/auth/state` 创建浏览器 state，轮询
`<backend>/v2/plugin/auth/token`，刷新走 `<backend>/v2/plugin/auth/token/refresh`，
带 `x-refresh-token` 与 `x-auth-refresh-source`。token 文件同时保存 `domain` 与
`backend`。CN 默认 `https://copilot.tencent.com` / `www.codebuddy.cn`；`region: intl`
用 `https://www.workbuddy.ai`。chat 请求带 CodeBuddy 身份头；国际部署还要一组
conversation-id 头，在构造客户端时生成。

`glm-coding-plan` 与 `glm-coding-plan-intl` 同样没有 RFC 6749 端点。`h-agent auth login`
向 `https://zcode.z.ai/api/v1/oauth/cli/init` POST
`{provider: "bigmodel"|"zai"}`，打印返回的 `authorize_url`，用同一个 64 位十六进制
bearer 轮询 `GET .../oauth/cli/poll/{flow_id}`，再把 OAuth access token 在业务面换成
Coding Plan key（`{apiKeyId}.{secretKey}`）。国区业务面直接用裸 access token；国际区先到
`/api/auth/z/login` 换业务 JWT。key 以 `agent-glm-coding-plan` 为名创建，并作为 token
文件的 `accessToken` 保存；`expiresAt` 为 0，因为 key 没有过期字段。`-key` 与
`-key-intl` 变体跳过浏览器流程，只保存 `H_AGENT_API_KEY`。

`minimax-code` 与 `minimax-code-global` 对 `account.minimax.cn` /
`account.minimax.io` 跑 RFC 8628 设备码，公开 client 为 `mcode-public`，scope
`agent.default`，audience `agent-backend`，并带 PKCE S256：challenge 随设备请求发送，
verifier 随每次 token 轮询和刷新发送。模型面是 Anthropic Messages，base 为
`https://agent.minimax.cn/mavis/api/v1/llm/v1`（国际区 `.../minimax.io/...`），
请求带 `anthropic-beta: interleaved-thinking-2025-05-14` 与
`user-agent: MiniMaxAgent`，不带 Claude Code 的 system 前缀。

`github-copilot` 预置用公开 client id 和 `read:user` scope 跑 GitHub 设备码，然后用
GitHub access token 到 `oauth.copilotTokenUrl` 换短期 Copilot token。GitHub token
保存在 refresh token 里；过期时间用 `expires_at`（Unix 秒），不是 `expires_in`。
Copilot 响应里的 `proxy-ep` 决定 API host（`proxy.` 换成 `api.`），缺省回落到
`https://api.individual.githubcopilot.com`。请求带公开的编辑器与集成头。显式
`baseUrl`/`H_AGENT_BASE_URL` 会钉住 host，并关闭 token 提供的动态地址。

---

### 2.14 `h-agent mcp <command>`

同一个名字下有两件事。`list`/`enable`/`disable`/`install`/`update`/`remove` 编辑
`config.json` 里的服务器；`login`/`status`/`logout` 给一个 HTTP server 做
OAuth 2.0。第一个裸词决定归谁，已有脚本的拼写不变。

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

**名册。** `list` 报告每一条已配置条目，含停用的，带 `enabled`、`complete`
与校验器的 `problem` 行。`disable` 写入 `"disabled": true`，保留命令、参数、
环境、URL、头与 OAuth 段；运行时跳过该条目，不启动进程，也不发匿名请求。
`enable` 清掉标志。`remove` 删除整条；它不卸载软件包，也不删除 token 文件。

`install` 加一条；重名被拒绝。它需要 `--name`，以及 `--command` 或 `--url`
之一；省略 `--transport` 时自动推断。每次写入跨进程取 `<config.json>.lock`，
用下一个进程会用的同一个加载器校验整份配置，保留 `config.json.bak`，并原子
替换文件。校验失败时旧文件留在原处。

`import` 从其他 coding agent 的本机用户配置扫描 MCP 服务器：Codex
（`$CODEX_HOME/config.toml` 或 `~/.codex/config.toml`）、Claude Code
（`$CLAUDE_CONFIG_DIR/.claude.json` 或 `~/.claude.json`）、Kimi Code
（`$KIMI_CODE_HOME/mcp.json` 或 `~/.kimi-code/mcp.json`）、ZCode
（`~/.zcode/cli/config.json`）与 Antigravity（`~/.gemini/config/mcp_config.json`）。
省略 `--from` 时读取全部来源；`--from` 可重复。只导入名称、传输方式与命令/URL，
环境变量、请求头、令牌和 OAuth 段不会写入。来源里已停用、项目作用域、带 `cwd`、
非本机 executor/environment、含 `${...}` 模板、传输方式不支持或名称非法的条目跳过
并逐条报告；与现有条目重名的也跳过。`--dry-run` 只打印扫描结果，不写配置；`--json`
输出一个 JSON 对象。整批写入与 `install` 共用加锁、整份配置校验与备份。未知来源是用法
错误；显式指定的来源配置缺失或不可读是退出码 `1`，默认扫描时缺失的来源跳过。

`update <name>` 替换一条的可编辑字段：`transport`、`command`/`arg`、`url`、
`env`、`header` 与 `timeoutMs`。`--command`/`--arg` 或 `--url` 仍然至少给一个；
`disabled` 与 `oauth` 原样保留，因此改命令不会悄悄丢掉授权。可选的
`--new-name` 会在冲突检查后迁移条目键；与其他服务器重名时拒绝。不传时名称
仍是身份，保持不动。写入路径与 `install` 共用同一套加锁、整份校验与备份。

`--allow-tool` 与 `--deny-tool` 可重复，写入 `allowedTools` / `deniedTools`；
每次 `install`/`update` 都会整体替换这两个列表，省略即清空旧规则。匹配服务器
`tools/list` 的原始工具名，允许列表为空表示全部允许，禁用列表始终优先。工具名为空、
重复或同时出现在两个列表里，命令行报用法错误，`config.json` 报校验错误。
`readTools` 是每条条目的只读远程工具名清单：在暴露名单内且列入 `readTools` 的工具
用放行规则注册（调用时不弹审批），其余暴露工具——写操作与未分类工具——运行前仍然
审批。位于 `allowedTools` 之外或被 `deniedTools` 隐藏的条目只是不暴露（与 `deniedTools`
重叠是校验错误）；没有 `readTools` 的条目保持每次调用都审批。

`mcp preset list [--json]` 列出内置远程连接器预置。首批覆盖 Google Workspace 的托管
MCP 服务器：`gws-gmail`（邮件）、`gws-calendar`（日历）与 `gws-contacts`（联系人，
People API），各自带官方端点、只读工具与写入工具清单；另含 `m365-workiq`，覆盖 Microsoft 365 Work IQ 单端点 `https://workiq.svc.cloud.microsoft/mcp`（`productivity` 类别，只读 `fetch`/`fetch_blob`/`call_function`/`ask`/`retrieve`/`list_agents`/`get_schema`/`search_paths`，写入 `create_entity`/`update_entity`/`delete_entity`/`do_action`，需要启用 Work IQ 的租户与 Entra 委托登录）。`mcp preset install <id>` 添加
一条 `transport: "http"` 的条目，带 `oauth: {}`（或预注册时传
`--oauth-client-id`/`--oauth-client-secret`）与官方 `readTools`。`--access read-only`
（默认）把 `allowedTools` 设为只读清单、把写入清单写进 `deniedTools`；
`--access read-write` 暴露服务器宣告的全部工具，但只有 `readTools` 免审批，发信、改/删
日程等写入与未分类工具仍会请求审批。`--name` 覆盖条目名（默认预置 id），`--url` 覆盖
端点。安装不内置也不启动 OAuth 客户端：之后用 `h-agent mcp login <name>` 授权，复用现有
元数据发现、token 文件存储与回环回调。预置安装只接受上面列出的参数与 `--json`；未知
预置和非法 access 是用法错误，重名退出 `1`。

`mcp log [--limit <n>] [--json]` 从 `<dataDir>/mcp/connections.jsonl` 读取，最新
在前，默认 20 条、最多 200 条；运行时装配与每次真实 `probe` 都会追加记录，绝不记录
密钥或请求头值。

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

**OAuth。** `login` 读 `mcp.servers[].oauth`。空对象表示按 RFC 9728 读
protected-resource 元数据、再按 RFC 8414 读 authorization-server 元数据；显式
`authorizationUrl`/`tokenUrl` 跳过发现，`registrationUrl`/`clientId` 选择动态注册
或预注册公开 client。如果没有任何 well-known 文档给出 authorization server，一次未认证
请求返回 `401` 且带 `WWW-Authenticate: Bearer resource_metadata="..."` 时，该 URL 就是
元数据地址；`405` 或 `200` 不算挑战，忽略。没有 `clientId` 时，CLI 用实际绑定的回环 redirect URI 发
RFC 7591 注册请求。浏览器流程是授权码 + PKCE S256，回调只监听
`127.0.0.1`/`::1`/`localhost`；`--no-browser` 只打印 URL，仍然等待回调。`--manual`
打印 URL 后释放回环端口，从 stdin 读一行完整 redirect URL（含 `code` 与 `state`）。只给
code、少了 state、或 state 与本次登录不符都会被拒绝：没有 state，粘贴回来的响应无法
证明属于本进程发起的那次授权。

token 默认写到 `<dataDir>/mcp-oauth/<server>.json`（或 `oauth.tokenFile`），
Windows 用 DPAPI 加密，其它平台 `0600`。过期前自动 refresh；没有 token 或发现失败
时跳过该 server 并记一条 note，不会发匿名请求。refresh 与登录用 `<token>.lock`
串行化：等待超过 30 秒就报错，不会无限阻塞；锁文件保留在原处，因为另一个进程可能
仍持有它。OAuth 只对 `transport: "http"`
有效；stdio server 配了 `oauth` 是配置校验错误。

- **stdout**：人类可读的名册或变更行，`--json` 后是一个 JSON 对象；OAuth 时是
  授权 URL，以及登录/状态/登出的一行结果。access token 永不打印。
- **stderr**：`h-agent mcp: <message>`，一行，带前缀。
- **退出 `0`**：命令完成。**`1`**：server 不存在、没有 oauth 段、发现/注册/换码失败、
  重名、条目不完整，或 token/config 读不出、校验不过。**`2`**：用法错误（未知子命令、
  server 名缺失或多余、未知选项、相互冲突的工具规则，或在 `login` 之外用 `--no-browser`/`--manual`）。

---

### 2.15 `h-agent job daemon [flags]`、`h-agent job ensure [flags]`、`h-agent job rerun <id> [flags]`、`h-agent job kill <id> [flags]`、`h-agent job stop [flags]`、`h-agent job prune [flags]`

为一个工作区运行、确保、重跑、取消、停止或清理后台 job 与其长期所有者。它是显式的：
没有任何工具调用会启动守护进程；没有它时，`job` 工具仍是进程内的。

```text
h-agent job daemon [--workspace <dir>] [--sandbox <mode>] [--detach] [--json]
h-agent job ensure [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job rerun <id> [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job kill <id> [--workspace <dir>] [--sandbox <mode>] [--json]
h-agent job stop [--workspace <dir>] [--json]
h-agent job prune [--workspace <dir>] [--json]
```

守护进程把 pid、规范化后的工作区、sandbox 后端名、实际执行的策略（模式、额外可写路径、
网络开关）原子写入 `<workspace>/.h-agent/jobs/daemon.json`，并每秒写一次心跳；它消费
`<workspace>/.h-agent/jobs/requests` 下的请求文件。只要 pid 仍存活、心跳不超过五秒，
任何 harness 进程对同一工作区、同一后端且同一策略的 `job` 启动、rerun 或 kill 都会提交给它，
而不是由那个 harness 持有。过期心跳、不同后端或不同策略不会被接管：job 保持进程内，
或被报告为 `orphaned`，绝不声称一个本进程没有的活句柄。必须比较策略，因为
`windows-job-object+appcontainer` 之类的后端名被多个模式共用。每个请求都写明目标守护进程
实例（`targetPid` + `targetStartedUnixMs`）；后来的守护进程会丢弃属于旧实例的请求或
没有绑定目标的旧格式请求，而不是重放它，因此超时的 `start`/`stop` 不会在重启后或换了
sandbox 策略后突然执行。

`--detach` 启动一个标准流为空的副本（Windows 使用 `DETACHED_PROCESS`，Unix 使用
`process_group(0)` 建立独立进程组），等子进程 pid 可见且仍存活后返回。`ensure` 走同一
套 detached 启动路径，但它是幂等的初始化/重启入口：策略匹配的活守护进程直接复用；
manifest 不存在或 pid 已死时启动一个新的；pid 仍活但心跳过期、manifest 读不出来或
策略/sandbox 不匹配时拒绝启动第二个。`daemon --detach` 也遵循同样的复用和拒绝规则。
它仍不把守护进程变成操作系统服务：崩溃后再运行一次 `ensure` 即可恢复，工具调用不会隐式
启动它。守护进程持有为 `--sandbox` 构建的 enforcer（默认取 `config.json` 的 `sandbox`）
以及与 `chat` 相同的 `grants` 路径，所以用一种策略启动的守护进程不会被另一种策略的工具集
复用。停止守护进程会取消它持有的 job，但不能保证子进程已经消失；manifest 保留最后观察到
的状态。

`h-agent job rerun <id>` 先确保策略匹配的守护进程，再读取指定 job 的 manifest，并提交一个
使用相同命令、描述与超时的新 `start`。它只接受终态或孤儿的 job：仍在运行的 job 会要求先
kill。新 manifest 带 `rerunOf`，旧 manifest 与日志绝不会被改写；结果明确是一个新 job，
不是原地 resume。它接受 `--workspace`、`--sandbox` 与 `--json`，`--detach` 是用法错误。

`h-agent job kill <id>` 与 `job` 工具的 kill 语义相同：策略匹配的守护进程会收到 kill 请求，
仍存活的进程内 owner 会通过共享 run 记录收到取消请求，没有活 owner 的孤儿 job 会如实
报告 `already orphaned`，而不是声称已经杀掉。它接受 `--workspace`、`--sandbox` 与
`--json`，且绝不会启动守护进程。

`h-agent job stop` 读取现有 manifest 并写入一个 `stop` 请求；它只接受 `--workspace` 与
`--json`，因为守护进程的 sandbox 在启动时就已固定。它最多等五秒，看 manifest 里的 pid
退出。超时是退出 `1`，并说明请求之后仍可能被执行；绝不声称守护进程已经停止。

`h-agent job prune` 删除已经终态（`exited`/`failed`/`timeout`/`killed`）或孤儿的 job
manifest、日志、对应终态 run 记录，以及没有活守护进程时遗留的请求文件。它只接受
`--workspace` 与 `--json`。它绝不杀进程：只要有 job daemon 的 pid 仍存活就拒绝清理；run
记录显示 owner 仍存活且租约未过期的 job 会保留并在结果里单列，读不出来的 manifest 也会
保留并单独报告。

- **stdout**：守护进程启动行；`--detach --json` 或 `ensure --json` 时是一个带 `pid`、
  `workspace`、`sandbox` 与 `reused` 的 JSON 对象；`rerun --json` 输出 `id`、`status`、
  `daemon` 与 `rerunOf`；`kill --json` 输出 `id`、`status` 与 `daemon`；`stop` 打印停止
  行或 `{"stopped":true,"workspace":"..."}`；`prune` 打印清理摘要或一个带 `pruned`、
  `count`、`requestsRemoved`、`runRecordsRemoved`、`skippedLive`、`skippedUnreadable`
  的 JSON 对象。
- **stderr**：`h-agent job daemon: <message>`，用于自身生命周期与请求处理。请求文件
  处理后被删除；读不出来的请求，或目标指向另一个 daemon 实例的请求，也会被删除并记录。
- **退出 `0`**：守护进程干净停止、清理完成、rerun 已提交、kill 请求已接受，或确认了
  detached 子进程 / 复用了一个活且策略匹配的守护进程。**`1`**：配置/sandbox 失败、同一
  工作区已有策略冲突的活守护进程、pid 仍活但心跳过期、manifest 不可读、rerun 仍在运行
  或不存在的 job、detached 子进程没有发布活 manifest、`stop` 超时，或清理时仍有活守护
  进程/读写失败。**`2`**：用法错误（未知 flag、缺值、未知 sandbox 模式，`stop`/`prune`
  带了 `--sandbox`/`--detach`，`ensure` 带了 `--detach`，`rerun`/`kill` 缺 id，或
  `rerun`/`kill` 带了 `--detach`）。

### 2.16 `h-agent office <command>`

原生子命令（`read`、`write`、`edit`、`merge`、`split`）不调用 Python、
LibreOffice 或 Office 安装。`convert` 是显式的外部路径：以 headless 模式运行本机
LibreOffice（`soffice`）。

```text
h-agent office read <path> [--sheet <name>] [--json]
h-agent office write <path> --spec <file|-> [--json]
h-agent office edit <path> --find <text> --replace <text> [--json]
h-agent office merge <out.docx|out.xlsx|out.pptx> <in> <in>... [--overwrite] [--json]
h-agent office split <path> --into <dir> [--by heading|blocks] [--level N] [--blocks N] [--overwrite] [--json]
h-agent office convert <path>... --to <pdf|png|docx|odt|xlsx|ods|pptx|odp> --into <dir> [--overwrite] [--json]
```

今天支持：

- **DOCX**：写段落、标题、表格、内嵌 PNG/JPEG 图片、可选页眉页脚和批注
  （`{"type":"image","path":"assets/chart.png","widthCm":12,"alt":"..."}`；不超过
  20 MiB，`widthCm` 可省，默认按图片 96 dpi 尺寸、封顶 6.5 in 正文列宽；`header`/`footer`
  为可选顶层字符串，每行写成一个页眉/页脚段落，仅 DOCX 可用且不能与 `template` 同用；
  `comments` 为仅 DOCX 的 `{text, paragraph, author?, initials?}` 数组，锚定段落/标题块，
  不能与 `template` 同用）；
  或把一个已有 `.docx` 当模板复制，把它的 XML 部件里的 `{{key}}` 占位符替换成 `values`
  （模板只读）。读段落、表格、页眉页脚文本和批注。
- **XLSX**：写多工作表，值可以是字符串、数字、布尔、null 和公式字符串，另可带列宽
  `widths`（字符数，从左到右）、表头首行加粗 `header`、冻结首行 `freezeHeader` 和按列的数字格式
  `numberFormats`；读 inlineStr、sharedStrings、数字、布尔和公式。
- **PPTX**：按 `p:sldIdLst` 的演示顺序读每页文本（包内没有 presentation 关系时退回
  按 `slideN.xml` 编号）以及演讲者备注（`notes`，每段备注一个字符串）；在 16:9 空白版式上
  为 `slides` 里每一页写一页幻灯片——`title` 加一种正文（文本 `bullets`、一张可带
  `widthCm`/`alt` 的 PNG/JPEG `image`，或一张首行加粗的 `table`），可带演讲者 `notes`。
  写入器仍不写主题。
- **原地文本编辑**（`edit`）：在包的现有文本元素里把纯文本 `find` 替换成 `replace`——
  DOCX 的正文、页眉、页脚、脚注、尾注、批注里的 `w:t`；XLSX 的 sharedStrings 与工作表
  inlineStr（`t`）；PPTX 的幻灯片与备注文本（`a:t`）。其它部件（样式、图片、主题、
  无关备注）逐字节原样保留。在同一个段落或富文本组（DOCX `w:p`、XLSX `si`/`is`、
  PPTX `a:p`）内，先把多个 run 的文本拼起来再匹配，所以被第三方编辑器拆到多个 run 的
  短语仍能命中；替换文本写入首个被覆盖的 run，残余文字与 run 格式保留。`replace` 可以为空。

这一片原生不支持的：内置 DOCX
标题 1–6 与表格样式之外的样式、PPTX 主题，以及不依赖 LibreOffice 的转换。`convert` 通过
本机 LibreOffice 完成 PDF/ODT/Office 转换；`doctor` 会报告那条独立路径所需的 LibreOffice
是否可用。

`read` 接受 `.docx`、`.xlsx` 和 `.pptx`，格式从扩展名推断。成功时打印摘要；加
`--json` 时打印一个对象，始终有 `path`、`format`、`bytes`，并按非空与否附带
`paragraphs`（字符串数组）、`tables`（表格数组，每个表格是行数组，每行是单元格字符串
数组）、`header`/`footer`（DOCX 的页眉/页脚文本，多段以换行连接）、`comments`（DOCX 批注，
按包内顺序给出 `id`、`text` 以及可选的 `author`/`initials`）、`sheets`（`name`、`rows`）
和 `slides`（`index`、`text`，有演讲者备注时还有 `notes`）。

带 `--sheet <name>` 时，`read` 只返回这个 XLSX sheet。名字必须存在；不存在是用法错误
（退出 `2`），对非 XLSX 文件使用 `--sheet` 会被拒绝。这个旗标只筛选 sheet，不求值公式；
公式仍以 `=` 开头的字符串返回。

`write` 必须给 `--spec`。spec 是一个 JSON 对象：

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

以 `=` 开头的字符串会写成公式，而不是预先算好的值。`null` 留一个空单元格；布尔写成
布尔。不给 `numberFormats` 时写入器不添加数字格式，数字读回来仍是数字，不会变成格式化日期或货币。

XLSX 的 `numberFormats` 可省，是与列对齐的数字格式代码数组（OOXML `formatCode`，如
`"#,##0.00"`、`"0.0%"`、`"yyyy-mm-dd"`）；空字符串或空白表示 General。首个非空格式按出现
顺序拿到自定义 `numFmtId` 164、165…，每种格式生成一个 `cellXfs` 样式，并作用于该列**表头
以下**的数字与公式单元格；表头仍保持加粗样式，文本、布尔与空单元格不加数字格式样式。读回
仍是原始数值与公式，不按格式字符串化。每个格式码去掉首尾空白后必须是 1–64 个可打印 ASCII
字符，一个工作簿最多 200 种不同格式；不合规返回 `office_spec` 且不创建文件。

spec 顶层只接受 `format`、`blocks`、`sheets`、`slides`、`header`、`footer`、`comments`、`template` 和 `values`；任何
其他字段都是 `office_spec`，不创建文件。特别是 `paragraphs` 与 `tables` 是
`read --json` 的输出，不是 `write` 的输入。DOCX 的 spec 如果 `blocks` 为空，同样返回
`office_spec`，除非它用了 `template`：命令拒绝写一个空文档，避免一个拼写错误看起来像
一次成功的写入。模板填充用 `values`（至少一个键）代替 `blocks`；`template` 与 `blocks`
同时出现、`template` 用在非 DOCX 格式上，或 `values` 没有 `template`，都是
`office_spec`。`header`/`footer` 可省，仅在 DOCX 上有效：按换行拆成 `word/header1.xml`
与 `word/footer1.xml` 的段落（空行保留为空段落，纯空白忽略），写入默认页眉页脚引用、
关系与 Content Types；读回时 `read --json` 在存在时返回 `header`/`footer`。非 DOCX 传入
或与 `template` 同用都是 `office_spec`，不创建文件。`comments` 可省，仅在 DOCX 上有效，
最多 100 条，元素为 `{text, paragraph, author?, initials?}`：`text` 非空白且不超过 2000
字符，可选的 `author` 去首尾空白（省略时写 `h-agent`，不超过 80 字符）和 `initials`
（不超过 16 字符），`paragraph` 是非空段落/标题块的 0 起始下标（即 `read --json` 的
`paragraphs` 顺序）。每条批注按数组顺序分配 id，写入 `word/comments.xml` 及对应关系与
Content Type，并在目标段落两侧写 `commentRangeStart`/`commentRangeEnd` 和
`commentReference` run；下标越界、超过条数、非 DOCX 或与 `template` 同用都是
`office_spec`，不创建文件。`read --json` 按包内顺序返回 `comments`。在 CLI 里图片与模板路径是绝对路径或
相对于输出文件所在目录；`office_write` 工具按工作区解析它们，并拒绝工作区外的路径。

写 PPTX 至少需要一页；`slides` 可以省略 `title`，`notes` 可省。一页的正文最多是
`bullets`、`image`、`table` 三者之一：同时给多个，或表格没有行、有空行、某行长度与首行
不同、超过 12 行或超过 8 列，都是 `office_spec`，不创建文件。写入器在空白版式上生成
16:9 幻灯片（标题 32 pt、要点 20 pt）；正文图片按 96 dpi 原始尺寸（或 `widthCm`）居中放进
标题下方的正文区，超出时等比缩小，并作为 `ppt/media/imageN.png` 或 `.jpeg` 内嵌；表格
等宽分列、首行加粗，行高限制在 0.39–0.71 in 之间。它不复制模板、不写主题，也不保留
企业样式。spec 里的 `format` 如果存在，必须与路径扩展名一致；不一致返回 `office_format`，
不创建文件。

`pptx` 的 spec 如果 `slides` 为空，返回 `office_format`，不创建文件。

`edit` 需要一个路径以及 `--find <text>` 和 `--replace <text>`；两个值可以是任意字符串，
只是 `--find` 不能为空（退出 `2`），`--replace ""` 表示删除匹配。只有至少发生一次替换
才重写文件；没有任何匹配时仍退出 `0`，报告 `replacements: 0`，字节不被改动。超过 512
个部件、单个部件超过 64 MiB，或 XML 部件合计超过 128 MiB 的包是 `office_malformed`。

`merge <out.docx|out.xlsx|out.pptx> <in> <in>... [--overwrite] [--json]` 至少需要两个输入，格式需与输出扩展名一致。
输出 `.pptx` 时，第一个演示文稿是基础包：后续演示文稿按演示顺序追加幻灯片；追加幻灯片的版式与基础演示文稿同名时复用基础版式，否则把该版式连同其母版和主题以新部件名、去重后的母版/版式 id 导入并登记到 presentation；幻灯片图片与演讲者备注以新部件名复制并重绑关系（基础没有备注母版时
从来源复制一份；图表以新部件名复制到 `ppt/charts/chartN.xml`，并复制其嵌入工作簿到
`ppt/embeddings/merged-N.<ext>` 及可选的图表样式/配色部件，重绑图表关系）。除版式、母版、主题、图片、备注页、图表和外部超链接之外的关系类型（SmartArt、音视频、OLE、
自定义 XML）返回 `office_unsupported` 且不写输出；合并后的幻灯片上限为 512 张，单次合并最多导入 64 个外部版式。输出 `.xlsx` 时，第一个工作簿是基础包：后续工作簿按工作簿顺序追加工作表，重名工作表加数字后缀（如 `Data (2)`），
工作表 id 与关系 id 去重，共享字符串单元格通过把后续字符串表追加到基础 `xl/sharedStrings.xml` 并重映射索引
（基础没有该部件时补建部件、关系与 Content Type）。追加工作表的单元格/行/列样式与数字格式会导入基础
`xl/styles.xml` 并重映射 `s`、行和列样式引用（基础没有该部件时补建最小样式表）；来源主题或自定义索引色与基础冲突时返回 `office_unsupported`。
追加工作表的外部超链接与表格随工作表关系部件复制为 `xl/worksheets/_rels/sheetN.xml.rels`，同表 `location` 链接原样保留，
`location` 指向其它工作表或工作簿时拒绝；表格复制到 `xl/tables/tableN.xml` 并重新分配 table id，重名的
`name`/`displayName` 加 `_2` 等后缀并重绑关系，表格自带关系（查询表、自定义 XML）时拒绝。追加工作表不能含其它富部件
（图片、批注、数据校验、条件格式、外部链接）或引用其它工作表/工作簿的公式；
这些情况在写任何输出前返回 `office_unsupported`。输出 `.docx` 时至少需要两个 `.docx` 输入，
把后续文档的每个顶层段落/表格块按顺序追加到基础文档最终 `w:sectPr` 之前；基础文档的完整包
原样保留。追加文档可以带图片、外部超链接、批注、页眉页脚和不同的 `word/styles.xml`：
媒体与页眉页脚部件以新名字复制并重绑关系，冲突的样式 id 导入为 `MergedN_<styleId>`
（一致的样式直接复用），批注 id 重新编号，追加文档书签 id/名称会重映射且内部超链接
`w:anchor` 同步改写，脚注/尾注部件会合并、正 id 重编号（特殊分隔符/延续分隔符 `-1`/`0`
只保留一份，缺失部件/关系会补建，正文引用同步改写），域（`w:fldSimple`/`w:fldChar`/
`w:instrText`）原样保留，正文块自带的节内 `w:pPr/w:sectPr` 分节符也原样保留（页眉页脚关系
继续重绑），修订标记 `w:ins`/`w:del` 保留且正文、批注、脚注/尾注与页眉页脚内部修订的 `w:id` 从基础文档最大 id 起递增统一重编号，编号部件 `word/numbering.xml` 会合并并重编号（`w:abstractNum`/`w:num` 递增，正文 `w:numId`
同步改写，图片项目符号 `w:numPicBullet` 重编号并复制图片、重绑编号关系），文本框/VML `w:pict`/`mc:AlternateContent` 保留并补齐基础文档根缺失的
`xmlns:*` 声明（同前缀不同 URI 报 `office_unsupported`），嵌入对象复制 `word/embeddings/*`
部件并重绑 `oleObject`/`package` 关系，每个追加文档保留自己的最终节（仅在与当前节不同时插入分节符）。文档关系除
styles/comments/header/footer/footnotes/endnotes/numbering/numbering-rels/image/外部 hyperlink 之外的类型、
未知包部件，以及嵌入对象关系目标不在 `word/embeddings/` 下的仍是 `office_unsupported`。输出已存在是 `office_exists`；未给 `--overwrite`
时两者都在写任何文件前失败。

`split <path> --into <dir> [--by heading|blocks] [--level N] [--blocks N] [--overwrite] [--json]`
拆分 `.docx`、`.pptx` 或 `.xlsx`。DOCX 默认 `--by heading --level 1`，在每个顶层 `HeadingN` 段落前
开始新部分；`--by blocks --blocks N` 按顶层块数固定分块，每个部分只把 `word/document.xml`
替换成对应块加基础文档最终 `w:sectPr`。PPTX 默认按演示顺序 `p:sldIdLst` 每页一个部分；
`--by blocks --blocks N` 每部分 N 页，每个部分复制完整包，只重写 `ppt/presentation.xml`
的幻灯片 id 列表与 `docProps/app.xml` 的 `Slides` 计数。XLSX 默认按工作簿顺序每个工作表
一个部分；`--by blocks --blocks N` 每部分 N 个工作表，每个部分复制完整包，只重写
`xl/workbook.xml` 的 `<sheets>` 列表；PPTX/XLSX 传 `--level` 是用法错误。
拆分必须产生 2–200 个部分，否则是 `office_spec`。输出名为 `{stem}-01.docx`/`{stem}-01.pptx`/`{stem}-01.xlsx`、
`{stem}-02…`；未给 `--overwrite` 时，已存在的输出会在写任何文件前以 `office_exists` 拒绝。
heading 带 `--blocks`、blocks 带 `--level` 是用法错误（退出 `2`），`--by blocks` 缺少
`--blocks` 也是。`--json` 的合并报告有 `path`、`format`、`bytes`、`inputs`、`paragraphs`
和 `tables`（XLSX 另有 `sheets`，PPTX 另有 `slides`）；拆分报告有 `path`、`format`、`by`（DOCX 为 `heading`/`blocks`，PPTX 为
`slides`，XLSX 为 `sheets`）和 `parts[]`（`path`、`bytes`、`paragraphs`、`tables`、
`slides`、`sheets`）。这两个命令与
`office_merge` / `office_split` 模型工具共用同一实现。

`convert <path>... --to <format> --into <dir> [--overwrite] [--json]` 通过本机
LibreOffice（`soffice`）批量转换。输入可以是文件或目录（目录递归扫描 Office 文档；`.txt`
与 `.csv` 只有显式指定时才转换），输出按相对目录镜像到 `--into` 下
（`docs/sub/a.docx` 变成 `<dir>/docs/sub/a.pdf`）。目标为 `pdf`、`png`、`docx`、`odt`、
`xlsx`、`ods`、`pptx`、`odp`；Writer 目标接受 docx/odt/rtf/doc/txt，Calc 目标接受
xlsx/ods/csv/xls，Impress 目标接受 pptx/odp/ppt，pdf/png 接受全部。目标不兼容、输入不支持、
输出冲突以及输入等于输出会在任何转换前返回 `office_unsupported` 或 `office_exists`；已有
输出未给 `--overwrite` 时返回 `office_exists`。每个文件先在临时目录转换，只有转换器成功且
输入哈希未变时才把输出复制到目标；单个失败写入 `failed` 且不中断其余文件，有失败时退出 `1`。
缺少 LibreOffice 返回 `office_converter_missing`（退出 `1`）。`--json` 报告有 `to`、`into`、
`converter`、`total`、`converted[]`（`input`、`output`、`bytes`）、`failed[]`（`input`、
`error`）和 `missingFonts[]`。

- **stdout**：人类可读的摘要，或 `--json` 下的一个 JSON 对象。写入报告始终有
  `path`、`format` 和 `bytes`（模板填充另有 `replaced`）；编辑报告有 `path`、`format`、
  `bytes`、`replacements` 和 `partsChanged`；合并报告有 `path`、`format`、`bytes`、
  `inputs`、`paragraphs` 和 `tables`；拆分报告有 `path`、`format`、`by` 和 `parts[]`
  （`path`、`bytes`、`paragraphs`、`tables`）；转换报告有 `to`、`into`、`converter`、
  `total`、`converted[]`（`input`、`output`、`bytes`）、`failed[]`（`input`、`error`）
  和 `missingFonts[]`。
- **stderr**：格式或 I/O 失败时是 `h-agent office: <code>: <message>`；用法错误时是
  `h-agent office: <message>` 加用法文本。
- **退出 `0`**：文件已读、已写、已编辑、已合并、已拆分或已转换，摘要已输出。**`1`**：
  `office_format`、`office_spec`、`office_unsupported`、`office_malformed`、
  `office_exists`、`office_converter_missing` 或 `office_io`；不声称文件已写出。
  **`2`**：缺路径、缺 `--spec` 或它的值、缺 `--find`/`--replace` 或它的值、缺 `--into` 或
  它的值、缺 `--to` 或未知目标、merge 少于两个输入、非法拆分 flag 组合、`--find` 为空、
  未知命令或 flag，或单路径命令多于一个路径。

### 2.17 `h-agent github <command>`

PR 发布可以复用的那一个 GitHub 令牌。它存放在操作系统的凭据存储里——本构建里是当前
Windows 账户下的 Windows Credential Manager，目标名 `agent:github:token`——不写
`config.json`，不写这个 crate 自己创建的文件，也永远不进 argv。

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

`save` 从 **stdin 读一行**；`--token-stdin` 在那里是必需的，因为 argv 里的令牌对本机
所有同用户进程可见。令牌必须是 20–4096 个可打印 ASCII 字符，不含空白或控制字符。
`save` 替换旧值；`remove` 删除它，本来就没有保存时仍然退出 `0`。`status` 报告
`available`、`saved`、`backend` 和 `note`，永远不打印令牌。

`ci status` 读取合并状态、check-run、工作流运行，以及带 `--pr` 时该 pull request 的
已提交评审与等待中的评审人；必须给 `--ref` 或 `--pr`，`--run <id>` 可作为位置参数
run id 的别名。`ci rerun <run-id>` 是对 GitHub 的写操作，必须带 `--yes`；没有它时命令
在读取令牌或联系 GitHub 之前就以退出码 `2` 结束。`--failed-only` 要求 GitHub 只重跑
失败作业。两条 CI 命令都用已保存的令牌，除非 `--token-stdin` 提供一行；除 loopback
外拒绝 `http` 的 API 基地址，永远不打印令牌或包含令牌的错误正文；`--json` 打印一个
JSON 对象。`ci review`、`ci comment`、`ci merge` 都是 GitHub 写操作，各自必须带
`--yes`；没有它时命令在读取令牌或联系 GitHub 之前就以退出码 `2` 结束。`ci review` 必须
给 `--event approve|request-changes|comment`；正文可用 `--body <text>`、
`--body-file <path>`（UTF-8）或 `--body -`（stdin），`request-changes` 与 `comment`
必填、`approve` 可选，上限 65536 字符且不得含 NUL。`ci comment` 必须给正文；
`ci merge` 可用 `--method merge|squash|rebase`（默认 `merge`）。`--body` 与
`--body-file` 不能同时使用。

没有凭据存储的构建（目前是非 Windows）用 `available:false` 回答 `status`，并用退出
`1` 拒绝 `save`；它不会退化成一个没有保护的文件。`pr --publish` 在没有显式令牌时，
按 §2.12 的顺序走到这里。

- **stdout**：一行状态；`--json` 下是一个带 `available`、`saved`、`backend` 和
  `note` 的 JSON 对象。`ci status` 是每条 check/run 一行摘要（`--json` 下是完整 CI
  状态 JSON）；`ci rerun` 是一行已排队摘要或
  `{"repo","runId","failedOnly","accepted":true}`；`ci review`、`ci comment`、
  `ci merge` 是一行回执摘要（`<action> <repo>#<pr>: <state> ...`）或带 `action`、
  `repo`、`pr`、`state`、`url`、`sha`、`message` 的 JSON 回执。令牌永远不在
  stdout 上。
- **stderr**：`h-agent github: <message>` 或 `h-agent github ci: <message>`，单行，带前缀。
- **退出 `0`**：状态已读、令牌已保存、remove 完成（包括“本来就没有”）、已把重跑
  请求交给 GitHub，或评审、评论、合并已完成（GitHub 报告未合并时 `state` 为
  `not-merged` 也算完成）。**`1`**：凭据存储不可用或失败、令牌校验失败、stdin 为空、
  正文文件读取失败，或 GitHub/凭据读取失败。**`2`**：未知命令/flag、`save` 缺少
  `--token-stdin`、在不接受 `--token-stdin` 的命令上使用它、缺 `--repo`、`ci status`
  缺 `--ref`/`--pr`、`ci rerun` 缺正整数 run id 或 `--yes`、`ci review`/`ci comment`/
  `ci merge` 缺正整数 PR 编号或 `--yes`、未知 `--event`/`--method`、缺必填正文 flag、
  同时使用 `--body` 与 `--body-file`，或混用了其他子命令的 flag。

### 2.18 `h-agent memory <command>`

操作者进入 `<dataDir>/memory/memory.jsonl` 的门；模型侧的 `memory` 工具写的是
同一份文件。`remember`、`forget`、`compact` 只追加；`purge` 是显式的破坏性重写，
负责抹掉已忘记/过期行。

```text
h-agent memory remember <text> [--scope global|project|session] [--workspace <path>] [--ttl-seconds <n>] [--kind fact|todo] [--json]
h-agent memory list [--scope global|project|session] [--workspace <path>] [--json]
h-agent memory forget <id> [--json]
h-agent memory compact [--scope global|project|session] [--workspace <path>] [--dry-run] [--json]
h-agent memory purge [--scope global|project|session] [--workspace <path>] [--dry-run] [--json]
```

`list` 折出一边的活条目（已过期的条目不算活）。`remember` 追加一条；`--ttl-seconds`
（`1`–`31536000`）给新条目设置过期时间，拒绝 `0` 或超限且一行不写。`forget` 追加一行
forget；未知或已过期的 id 退出 `1`，且一行不写。`--kind fact|todo`（只用于
`remember`，默认 `fact`）把 `todo` 标成明确留下的未完成事项；未知值是用例错误且一行不写。
`list` 会在 `todo` 条目的作用域后打印 `[todo]`。

`compact` 用一个 scope/workspace 内的活条目做聚类，词法规则和 `remember` 相同：
归一化后相等、长条目包含短条目、高重叠，或同一句式只换一个值。每一簇只留一条。
默认留最新的；但如果新条目只是旧条目的短版本，更详细的旧条目不会被赶走。其余
条目各追加一行 forget，所以结果能从日志解释。`--dry-run` 只打印计划，不写行，
也不创建记忆目录或锁目录。没有近义重复时，真实运行也一行不写。

`purge` 在一个 scope/workspace 里物理抹掉审查状态为 `forgotten` 或 `expired` 的条目
以及它们的 forget 标记行：原子重写 JSONL，并把剩余行从 `1` 开始重新稠密编号。被更正的
历史与其他作用域保留。`--dry-run` 只报告数量，不写任何东西。

`--scope` 默认 `global`，也接受 `session`（此时 `--workspace` 填会话 id，没给是用法错误且
一行不写）。`--scope project` 没给非空 `--workspace` 是用法错误，一行不写。`--dry-run`
只被 `compact` 和 `purge` 接受，`--ttl-seconds` 只被 `remember` 接受。

条目还可以带可选的 `sourceSession`、`confidence`（`0`–`100` 的整数）、`kind`（只写 `todo`，缺省即 `fact`）与 `expiresAt`
（Unix 毫秒，由 `--ttl-seconds` 或 HTTP 的 `ttlSeconds` / 模型工具的 `ttlSeconds` 算出）。它们由模型侧的
`memory` 工具和自动提取写入，由 `list --json` 返回，说明一条事实来自哪里、写入者有多确定。
没有这两个字段的行只是来源未知；读取方从不编造来源。

- **stdout**：`list` 是路径加每条一行；`remember` 是一行 `remembered <id> (#seq)`（有 TTL
  时追加 `expiresAt=<ms>`）；`forget` 是一行 `forgot <id> (#seq)`；
  `compact` 是摘要：每个退场条目一行并点名留下的 `#seq`，dry run 时最后再加
  `dry run: no rows written`。`--json` 下，`list` 返回 `MemoryList` 对象
  （`entries`、`path`），`forget` 返回 `MemoryForgetRow`，`compact` 返回
  `{dryRun, considered, kept, forgotten, path}`；每个 forgotten 项是
  `{id, seq, text, keptId, keptSeq, keptText}`。`purge --json` 返回
  `{scope, workspace, dryRun, removed, rowsRemoved, kept, path}`。
- **stderr**：`h-agent memory <command>: <message>`；用法错误还会打印本命令的用法。
- **退出 `0`**：读取、忘记或整理完成（包括 dry run 和没有重复可整理）。**`1`**：
  未知 id，或 I/O/损坏/编码失败；整理在追加了一行 forget 后中断时，日志仍是只追加的，
  下一次运行会接着整理，而这次失败不会被报告成成功。**`2`**：未知命令/flag、缺
  flag 值、多余位置参数，或 project scope 没给 workspace。

### 2.19 `h-agent session list|show|export`

三个命令都只读 `<dataDir>/sessions/<id>.jsonl`，不跑模型、不写日志。`list` 按
`updatedAt` 从新到旧；`show` 和 `export` 只认一个 id。id 必须是 `SessionId` 的形状
（字母或数字开头，只含字母、数字、`.`、`_`、`-`，最多 128 字节），否则退出 `2`。

- **`session list [--json] [--no-index]`**：没有 `sessions/` 目录时不是错误：人读模式不打印任何行，
  `--json` 打印 `[]`，退出 `0`。存在日志时，人读模式先打印表头
  `id\tupdated\tstatus\ttitle`，每行一条；`updated` 是 UTC 的
  `YYYY-MM-DD HH:MM:SS`。`--json` 打印一个 `SessionView` 数组，字段是
  `id`、`title`、`createdAt`、`updatedAt`、`status`、`lastSeq`、`turns`、`workspace`、
  `model`、`archived`。某条日志读不出来时，该行不进结果，stderr 点名文件，整体退出 `1`；
  其余行仍然打印。行可以来自 SQLite 索引（`<dataDir>/index.db`，见 §2.38）而不是逐个折日志：
  只有索引是当前的才用它，不当前就按日志重建，`--no-index` 强制走日志。两条路径给出同样的行；
  索引用不了时在 stderr 说明并退回读日志，绝不退回一个空列表。
- **`session show <id> [--json]`**：人读模式打印 `id:`、`title:`、状态与回合数、
  `created:`/`updated:`，以及非空的 `model:`/`workspace:`；有归档标记时多一行
  `archived: true`。消息每行是 `  #<seq> <kind> <text>`，文本折叠空白后最多 160 字符。
  `--json` 打印一个对象：顶层是 `SessionView` 的 camelCase 字段，另有一个 `snapshot`
  成员，内容是投影的完整 `Snapshot`（这个成员内部沿用既有 snake_case 字段名）。
  未知 id 或读失败退出 `1`。
- **`session export <id> [--out <path>]`**：默认把原始 JSONL 字节写到 stdout，逐字节
  不重排；`--out` 时 stdout 为空，stderr 打印
  `h-agent session export: exported <id> to <path> (<bytes> bytes)`。`--out`
  指向源日志本身时拒绝并退出 `2`；未知 id 退出 `1`。导出不追加、不修复、不删除日志。

### 2.20 `h-agent config get|set`

`config get` 读的是**有效配置**：缺省值由 `Config::load` 补齐，不是只读文件里写了的键。
`config set` 改的是磁盘上的 JSON 文档；文档里已有的未知键保留，改完先用临时文件走一遍
`Config::load` 与 `Config::validate`，再原子替换 `config.json`，旧文件留一份 `config.json.bak`。

- **键路径**：用点号分隔；纯数字段索引数组，其余段索引对象。例：
  `mcp.servers.0.command`。空段（`a..b`）或空键是用法错误，退出 `2`。
- **`config get [key] [--json]`**：没有 key 时打印整份有效配置。有 key 时，字符串默认
  打印原文，其他值打印格式化 JSON；`--json` 强制所有值打印 JSON（字符串带引号）。
  不存在的 key 退出 `1`。
- **`config set <key> <value>`**：`value` 先按 JSON 解析；解析失败就按普通字符串写入。
  所以 `true`、`7`、`[1,2]` 是 JSON，`workspace-write` 和 `gpt-4o-mini` 是字符串。
  写入后 stdout 是一行 `<key> = <compact-json>`。key 不是运行时真正读的字段时，
  **一个字节都不写**，退出 `1`；缺 key/value 退出 `2`。`--` 之后的第一个词可以是
  以 `-` 开头的值。

### 2.21 `h-agent daemon <command>`

它只负责常驻宿主的生命周期，从不构造第二个 runtime。`start` 在后台运行同一个
`h-agent web` 二进制，等 `/healthz` 应答后才写 `<dataDir>/daemon.json`，子进程的
stderr 追加到 `<dataDir>/daemon.log`。`status` 信 `/healthz`，不信 pid 文件：崩溃留下的
状态文件会报 `running=false`。`stop` 带数据目录里的 token `POST /api/shutdown`，等健康
检查消失，再删状态文件；它从不去猜一个已经过期的 pid。

- **`daemon start [web flags] [--json]`**：接受 §2.8 的 `web` 参数外加 `--json`。
  `--no-browser` 强制打开。已有受管宿主、状态文件在但宿主不应答、或同一地址上已有不受管的
  宿主，都是报错，不做静默替换。成功时 stdout 一行摘要，`--json` 是一个带 `running`、
  `managed`、`pid`、`addr`、`workspace`、`startedAt`、`state`、`log` 的对象。
- **`daemon stop [--json]`**：没有状态文件时退出 `0`（`not running`）。过期状态文件会被
  删掉并按未停止报告。活着的宿主收到优雅关停请求；10 秒后还在应答就保留状态文件并退出
  `1`。`stop` 管不到直接用 `web` 启动的宿主，那种从它的控制台停。
- **`daemon status [--json]`**：只有 `/healthz` 应答时才退出 `0`；有受管状态文件会多给
  `pid`、`workspace`、`startedAt`、`state`。默认地址上有宿主但没有状态文件时报告
  `managed=false`。
- **状态格式**：`daemon.json` 是一个 JSON 对象，含 `v`（当前为 `1`）、`pid`、`addr`、
  `workspace`、`startedAt`（Unix 秒）、`binary`、`log`。版本不是 `1` 时拒绝，不猜。
  文件原子重写；读不了或格式错误退出 `1`。
- **边界**：`start` 不构造本地 runtime、不打开本地会话日志、不改 provider 配置。
  `stop` 是唯一请求宿主结束的路由；`status` 只读。`session`、`config`、`trace` 等短命令
  仍直接读同一个 `<dataDir>`：它们不需要活着的宿主，也不经过 daemon 代理；只有需要
  运行中 agent 循环的命令（`chat --daemon`）才走 HTTP。

### 2.22 `h-agent cost [flags]`

读 `<dataDir>/sessions/*.jsonl` 下的每一份日志，折出 `request/header`、
`request/context`、`assistant/message.usage`、`turn/start` 与 `turn/end`，报告 token。
它从不为修复而打开存储，所以一行坏数据或未知事件版本会让命令失败，而不是被静默改写。

```text
h-agent cost [--data-dir <dir>] [--group-by session|model|provider|day]
                      [--since <YYYY-MM-DD>] [--until <YYYY-MM-DD>] [--json]
```

- **分组**：默认 `session`；`model` 与 `provider` 取自该回合的 request header/context，
  `day` 是 `turn/start` 的 UTC 日期。`--since`/`--until` 是 UTC 日期，包含端点。
- **定价**：与 OTel span 相同的三个环境变量（`H_AGENT_PRICE_INPUT_PER_M`、
  `_OUTPUT_PER_M`、`_CACHED_PER_M`，美元/百万 token）。一个都没设时 `priced=false`，
  `costUsd` 不出现。只有部分回合能定价时，`pricedTurns` 与 `unpricedTurns` 明说；
  部分和从不被当成整张账单。价格不可用的回合和没有记录 token 拆分的回合都算
  `unpriced`。
- **stdout**：先总计块，有定价时多一行价格，然后每个分组一行。人读表用 tab 分隔
  （`key`、`turns`、input/output/cache token）；`--json` 打印一个 `CostReport`，
  含 `dataDir`、`groupBy`、可选 `since`/`until`、`sessionsRead`、`sessionsWithUsage`、
  `priced`、`totals`（`turns`、各 token 字段、`pricedTurns`、`unpricedTurns`、可选
  `costUsd`）与 `rows`（每项含 `key`、`sessions`、`models`、`providers`、`totals`）。
- **退出 `0`**：报告写出，包括 sessions 目录为空或不存在。**`1`**：某份会话日志读不了、
  格式坏了或版本未知；stderr 点名文件。**`2`**：未知 flag、缺值、`--group-by` 不合法，
  或日期不是 `YYYY-MM-DD`。
- **边界**：这是只读投影，不是第二份账本。它不对账 provider 发票，也不按模型猜价格。

---

### 2.23 `h-agent sdk [flags]`

供其他程序嵌入的 stdio JSON-RPC 2.0 服务。stdin 与 stdout 每行一个 JSON 对象；
stdout 只输出协议帧，诊断信息写到 stderr。

- **参数**：`--workspace <dir>`（默认当前目录）、`--data-dir <dir>`、`--model
  <name>`、`--mode read-only|workspace-write|full-access`（默认 `read-only`）、
  `--help`。未知参数以 `2` 退出。
- **方法**：`initialize`、`ping`、`session/new`（`workspace?`、`model?`、`mode?`、
  `system?`、`sessionId?`）、`session/resume`（`sessionId`）、`session/list`、
  `session/prompt`（`sessionId`、`text`、`system?`）、`session/cancel`
  （`sessionId`）、`session/close`（`sessionId`）、`editor/context`（`sessionId`、
  `file?`、`languageId?`、`selection?`）、`workspace/changes`（`sessionId`）、
  `workspace/diff`（`sessionId`、`path`）、`shutdown`。
- **编辑器桥接**：`editor/context` 在会话上保存当前工作区相对路径、可选语言与 0 基
  选区，之后的 `session/prompt` 会附带有界的 `<editor_context>` 上下文块（`file`
  缺失、`null` 或空串即清除）。`workspace/changes` 与 `workspace/diff` 复用 HTTP
  工作区路由同一套 git 改动列表与 unified diff，因此各类编辑器插件只需实现这套统一
  协议，不需要按 IDE 维护重复适配器。
- **回合流程**：`session/prompt` 立即返回 `{accepted, queued}`；回合通过
  `session/turnStarted`、`session/event`、`session/delta` 与 `session/turnFinished`
  （`ok`、`stopReason`、可选 `finalAnswer`/`error`）通知回报。回合进行中再次发送的
  prompt 会在同一会话排队（`queued: true`）；`session/cancel` 取消当前回合。
- **错误**：标准 JSON-RPC 错误码（`-32700` 解析失败、`-32600` 非法请求、`-32601`
  方法不存在、`-32602` 参数非法、`-32000` 服务端错误），另有重复活动会话 `409`
  与会话日志不存在 `404`。
- **边界**：每个会话一条 worker 线程和一个 `Host`；关闭会话或 `shutdown` 会取消
  当前回合并释放运行时。线上格式见 `docs/guides/33-integrating-kernel.md`。

---

### 2.24 `h-agent update [flags]`

检查是否有更新的 H-Agent 发布版本，并可显式安装或回滚发布二进制。

- **参数**：`--json`、`--url <url>`、`--timeout <seconds>`（1–120，默认 15）、
  `--install`、`--asset <name>`、`--sha256 <hex>`、`--pubkey <hex>`、
  `--signature <path>`、`--target <path>`、`--rollback`、`--help`。子命令
  `update patch <old> <new> <out>` 离线生成增量补丁。优先级为
  `--url` 高于 `H_AGENT_UPDATE_URL`，环境变量高于默认的
  GitHub latest release 端点
  （`https://api.github.com/repos/haijiawe/H-Agent/releases/latest`）。非 HTTPS
  端点会被拒绝，loopback 除外。未知参数与冲突模式（`--install --rollback`、缺少
  `--install` 的 `--asset`/`--patch`/`--sha256`/`--pubkey`/`--signature`、缺少模式参数的
  `--target`）以 `2` 退出。
- **输出**：一行人类可读状态（`up to date: …`、`update available: …` 或
  `ahead of latest release: …`），或一个 JSON 对象，字段包括 `current`、`latest`、
  `latestTag`、`status`（`up_to_date`、`update_available`、`ahead`）、
  `updateAvailable`、`prerelease`、`releaseName`、`releaseUrl`、`publishedAt`
  与 `endpoint`。带 `--install` 且有更新时 JSON 另含 `install`（`installed`、`asset`、
  `assetUrl`、`sha256`、可选 `signature`、`target`、`backup`），人类可读行追加
  `; installed …`。`signature` 含 `verified`、`algorithm`（`ed25519`）、`publicKey`
  与 `source`。`--rollback --json` 输出 `rolledBack`、`target`、`backup` 与
  `restoredSha256`。
- **安装**：`--install` 经 HTTPS 下载匹配当前平台的资产（或 `--asset` 指定的精确名称）。
  资产可以是独立二进制或归档（`.zip`、`.tar.gz`、`.tgz`）：校验和与签名覆盖归档字节，
  随后提取其中唯一的当前平台 `h-agent`（Windows 为 `h-agent.exe`）普通文件成员（上限
  256 MiB；归档最多 4096 个条目、解压上限 512 MiB；拒绝符号链接和多个宿主二进制）。
  校验 SHA-256 的来源优先级为 `--sha256` > `H_AGENT_UPDATE_SHA256` > 资产 `digest` >
  含 sha256 的校验和资产；拒绝空文件、超限文件与大小不符，先写同目录临时文件，再把当前目标
  备份为 `<target>.bak`，原子换入新二进制并清理旧临时路径。带 `--pubkey <64 位十六进制>`、
  `H_AGENT_UPDATE_PUBKEY`，或 `H_AGENT_UPDATE_PUBKEYS` 中的轮换列表（64 位十六进制公钥，以逗号、
  分号或空白分隔，去重；命令行标志优先于两个环境变量；构建时可用
  `H_AGENT_EMBEDDED_UPDATE_PUBKEYS` 内置默认公钥列表，`H_AGENT_UPDATE_REVOKED_KEYS`
  中的公钥会从选中的公钥集合里剔除；`H_AGENT_UPDATE_KEY_EXPIRY` 接受
  `key@YYYY-MM-DD` 条目（逗号/分号/空白分隔），当前 UTC 日期到达过期日后剔除该公钥，
  格式非法或全部过期都拒绝安装）时，还要求对资产字节的分离 Ed25519 签名，
  读取优先级为 `--signature <path>` > `H_AGENT_UPDATE_SIGNATURE`（文件路径）> `<asset>.sig` 或
  `<asset>.ed25519` 发布资产（最多 4 KiB；支持十六进制、base64 或 64 字节原始签名），
  缺少或校验失败都拒绝安装。使用轮换列表时，任一列表内公钥验签通过即可安装，
  `install.signature.publicKey` 返回实际匹配的公钥。带 `--patch <file>` 时不下载完整资产：
  对当前目标应用 `HPATCH1` 增量补丁（从当前目标 COPY 字节区间，加 DATA 字面量；内容定义分块，
  插入偏移后能重新对齐），随后要求重建字节匹配发布大小、SHA-256 以及（配置公钥时）分离
  Ed25519 签名，再解包与替换。未传 `--patch` 时自动发现名为 `<asset>.patch` 的发布资产并按
  同样方式应用；补丁下载或解码失败会回退下载完整资产。使用增量时 `install.patch` 报告
  `{source, patchBytes}`。补丁格式错误、截断、越界、尾随字节或大小/校验和/签名不匹配都不会
  触碰目标。`h-agent update patch <old> <new> <out>` 离线生成此类补丁。已是最新或领先时为
  成功空操作。不执行安装器、脚本或 shell，也不发送令牌。
- **回滚**：`--rollback` 不访问网络，将 `<target>.bak` 恢复到 `<target>`；先把当前二进制
  挪开，若重命名失败则恢复原状。
- **后台更新**：`h-agent update auto status|enable|disable|run` 管理当前用户的定时后台检查。
  `enable` 接受 `--interval-hours <n>`（1–24，默认 24）和可选 `--install`，把当前可执行文件
  注册为定时运行 `update auto run [--install]`（Windows 用 `schtasks` 任务 `H-Agent-AutoUpdate`；
  macOS 写 `~/Library/LaunchAgents/com.h-agent.autoupdate.plist` 并 `launchctl load -w`；
  Linux 写 systemd 用户单元 `h-agent-autoupdate.service`/`.timer` 并 `systemctl --user` 启用），
  状态存于 `<home>/update/auto.json`（`enabled`、`intervalHours`、`install`、`platform`、
  `taskName`、`lastRunAt`、`lastStatus`、`lastCurrent`、`lastLatest`、`lastLatestTag`、`lastError`）。
  `status --json` 另报 `registered`、`scheduler`（`schtasks`/`launchd`/`systemd-user`）与 `statePath`；
  `disable` 注销调度器并清 `enabled`。`run` 要求本地状态已启用，调用普通更新检查（配置了 `--install`
  时安装）并记录结果或裁剪后的错误；`--json` 透传更新报告。调度器失败退出 `1`，用法错误退出 `2`；
  只改当前用户的任务/单元，不需要提权或重启。
- **退出码**：检查、安装或回滚完成即 `0`（有更新也是 `0`）；网络、HTTP、JSON、非 semver、
  缺校验和、校验和不匹配、缺签名、签名无效或文件系统失败为 `1`（诊断写 stderr，stdout 保持为空）；
  用法错误为 `2`。
- **边界**：发布标签必须是语义化版本（`v1.2.3` 或 `1.2.3-rc.1`）；GitHub API 的
  错误 `message` 会裁剪后展示，且不发送令牌。只有操作者提供公钥时才做签名校验；
  默认不内置发布公钥；发布构建可用 `H_AGENT_EMBEDDED_UPDATE_PUBKEYS` 内置公钥，
  操作者可用 `H_AGENT_UPDATE_REVOKED_KEYS` 吊销公钥，或通过 `H_AGENT_UPDATE_KEY_EXPIRY`
  为公钥设置 UTC 过期日（`key@YYYY-MM-DD`，到期及之后失效；轮换由操作者通过
  `H_AGENT_UPDATE_PUBKEYS` 维护）；
  校验和只保证完整性，不代表发布者认证。
  增量更新使用本地或发布方上传的 `<asset>.patch` 文件（`update patch` 生成；打标签发布时
  会相对上一版生成补丁）；补丁本身不单独签名，但重建字节必须在触碰目标前匹配发布校验和/签名。
  尚无 MSI/DMG/安装脚本打包；归档资产必须包含纯宿主二进制，
  不接受嵌套安装包或安装脚本；Windows 上运行中的二进制通过重命名替换，可能留下
  `.old-<pid>` 文件直到下次重启。后台自动更新依赖操作系统当前用户的调度器
  （schtasks/launchd/systemd 用户定时器）且要求用户会话存在：不是系统服务，
  不执行 `enable` 不会安装定时任务，缺少 systemd 用户会话的 Linux 主机报告调度器失败。

---

## 3. 保留，未实现

今天没有保留命令。`session list`、`session show`、`session export`、`config get`、`config set`
（§2.19、§2.20）与 `doctor --fix`（§2.4）都已落地；`h-agent session resume <id>` 由
`h-agent chat --resume <id>` 覆盖（§2.3），所以它不打算作为一个单独的子命令。
`h-agent "<prompt>"` 也不是保留的：它和 `h-agent chat` 一样在 M1 就发布了
（§2.3），包括上面那条裸 prompt 规则。

特意**没有** `h-agent serve`：M3 把本地 HTTP + WebSocket 服务器作为 `h-agent web` 发布（§2.8），
它同时从同一个 origin 提供界面，所以一个单独的只做 serve 的命令不在计划内，那个名字继续做
未知命令。

同样保留、但目前是一个脚本而不是子命令：`go run ./scripts/bench`（性能测试台）。它可能会变成
`h-agent bench`。

---

## 4. 给实现者的兼容说明

1. **退出码就是接口。** 脚本按 `2`（用法）、`1`（环境或轮次失败）、`0`（成功）和 `130`
   （被中断的 `chat`）分支。把这些保持稳定。
2. **stdout 既是给人的，也是给机器的。** `--version` 打印一行，别的什么都不打印。`--json`
   打印一个 JSON 文档，别的什么都不打印。诊断，包括用法错误，去 stderr。`h-agent chat` 流式
   输出给人读的文本；当答案必须被机器解析时传 `--json`。
3. **当前输出里没有颜色、没有 ANSI、没有进度转圈。** 将来任何转圈在 stdout 不是终端时都不
   得出现，并且绝不能污染 `--json`。
4. **`doctor` 不是 harness 的存活检查。** 它报告的是环境，并且总在有界时间内结束；`git` 和
   数据目录探针可能碰文件系统。
5. `--version` 不得依赖配置解析：一份坏掉的配置不得改变版本行或它的退出码。
6. 一个新的子命令，直到本文把它连同它的退出码列出来才算做完（见 `AGENTS.md` 的
   “New subcommand”）。

---

## 5. `h-agent index [flags]`

构建、刷新或读取 agent home 下的 SQLite 会话索引。索引是派生数据：`--rebuild` 把它丢掉，并从
`<dataDir>/sessions/*.jsonl` 重新派生每一个会话。它随时可以被删除并重建——日志仍然是唯一的
真相（法则 1），这里没有任何东西写日志。

### 用法

```text
h-agent index [--rebuild] [--stats] [--search TEXT] [--json] [--db <path>]
```

| flag | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `--rebuild` | bool | `false` | 丢掉索引，并从日志重新派生它。唯一会写的调用。 |
| `--stats` | bool | `false` | 只打印总计（会话数、事件数、字节数、工作区数），不列会话。 |
| `--search <text>` | string | — | 搜索被索引的事件。词与词之间是 AND，按前缀匹配；最多打印 50 条命中（API 的上限是 200）。**空查询不是错误**：它什么都不匹配，并退出 0。 |
| `--json` | bool | `false` | 机器可读输出：一个 JSON 文档（`--search` 时是数组），2 空格缩进，键按结构体顺序，行尾没有空格。 |
| `--db <path>` | string | `<dataDir>/index.db` | 要使用的索引文件。它的父目录就是 `--rebuild` 所遍历的数据目录，所以这也是给第二个数据目录建索引的办法。 |
| `-h`, `--help` | flag | — | 把用法打到 stdout，退出 0。 |

`--stats` 与 `--search` 互斥（退出 `2`）。

### 模式

| 调用 | 效果 | 打印的 `mode` |
| --- | --- | --- |
| `h-agent index` | 只读：总计加上前 20 个会话。什么都不写。 | `read-only` |
| `h-agent index --rebuild` | 重建，然后打印同一份摘要。 | `rebuilt` |
| `h-agent index --stats` | 只有总计。 | — |
| `h-agent index --search TEXT` | 只有命中。 | — |

没有 `--rebuild` 时，索引不存在是一种失败，而不是一个空答案：退出 `1`，并带一行提示让你跑
`h-agent index --rebuild`。问一个数据目录的情况，绝不能顺手造出一个声称它没有任何会话的索引。

### stdout / stderr

- **stdout**：报告。摘要与统计是一个 `label  value` 块（摘要还多一个空行和一张
  `id  updated  status  title` 表）；`--search` 每条命中打印
  `sessionId:seq  [type]  snippet`；`--json` 则打印那个文档。列用 tabwriter：两空格的间隔，
  没有一行以填充空格结尾。
- **stderr**：只有诊断，以 `h-agent index: ` 开头。那里不写别的东西，所以一次干净的运行 stderr
  是空的。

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

`bytes` 是最近一次重建所覆盖日志的总大小；在新日志被追加之后，它就陈旧了，直到下一次
`--rebuild`——这正是默认模式要报告自己的 `mode` 的原因。

### 退出码

| 码 | 何时 |
| --- | --- |
| `0` | 报告被打印了。 |
| `1` | 那个路径上没有索引，而 `--rebuild` 没有给出；解析不出数据目录；SQLite 打开、读取或重建失败。 |
| `2` | 用法错误：未知 flag、一个位置参数、`--stats` 与 `--search` 同时给出。用法去 stderr。 |

### 示例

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

一次什么都没匹配到的搜索什么都不打印（文本），或者打印 `[]`（JSON），并且仍然退出 `0`：一个
空结果是一个答案，不是失败。

## 6. `h-agent plugin <command>`

### 用法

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

`start`、`call`、`dev`、`providers`、`auth` 与 `accounts` 用与模式插件相同的 OS 约束加载插件
（清单权限决定只读还是可写、是否允许联网）。宿主装不上该约束时命令 fail closed，不会启动一个
不受约束的子进程；`--unsandboxed` 是显式退出开关，子进程仍只拿到筛选过的环境变量。
启用前宿主会做一次带超时、按进程缓存的真实启动探测；若机制存在但子进程实际无法在沙箱里启动，
则退回只做环境隔离并打印备注，而不是让每个插件都卡到超时。

一张 flag 表服务全部子命令。某个子命令用不到的 flag 是被接受并忽略，而不是被拒绝，所以
`--json` 在 `new` 上和它在 `list` 上一样能用。

### 插件从哪里读

`list`、`doctor`、`start` 与 `call` 读**两个**根：插件根（`<dataDir>/plugins`，或 `--dir`）
以及 market 的 bundle 目录（`<dataDir>/market/bundles`）。因此一个由
`h-agent market install` 安装的插件对 `plugin list` 可见，也能按名字直接加载，不需要任何额外
步骤——market 的安装承诺不会终止在一个没人加载的目录上。`new` 只写插件根；它从不写进 market
的存储。

两个根里都存在的名字被**拒绝，而不是按顺序解析**：两个目录里可能是不同的代码，而跑一个操作者
并不想跑的那个，比不跑更糟。`list`/`doctor` 把它报告为 broken 并给出两个路径，`start`/`call`
拒绝它。market 目录不存在是正常情形（还没装任何东西），不是错误。

### 哪些子命令会拉起进程

`start`、`call` 与 `dev` 会 spawn 插件。`list`、`doctor`、`new` 与 `import` 不会：一个为了描述而跑遍每个已安装
插件的列举，等于一个执行了操作者只想看看的代码的列举。`import` 只读取文件并写出转换后的包，
不会运行源包里的任何东西。`doctor` 用 `<program> --version` 探测
解释器，那是对*解释器*的一次 spawn，从不是对插件的。`dev --once` 启动一代、打印握手后停止；
不带 `--once` 的 `dev` 在监听目录期间保持该子进程存活。

### `doctor`

探针集合是**从已安装清单派生**的，不是固定的。只有至少一个已安装插件要求的解释器运行时才会被
探测，每个运行时探一次，每个都报告需要它的插件。什么都没安装时，它打印
`runtimes:  none needed (nothing installed)` 并且什么都不探测。

`runtime: "exec"` 没有解释器，所以它按另一种方式检查：每个 exec 插件一行 `entry:`，报告
`<pluginDir>/<entry>` **是不是一个文件**。它从不被 spawn——`--version` 不属于插件协议，而一个
原生插件从 stdin 读帧，所以探测它要么挂住、要么测到无关的东西。因此 `found` 的意思是*存在*，
不是*有效*；校验一个二进制需要运行它，而这个子命令绝不能这么做。

```
root:      <pluginRoot>
exists:    yes | no (nothing installed yet)
plugins:   <n>
broken:    <n>
runtime:   node     found | missing (<plugin names>) cannot start
entry:     <plugin>  <entry> found | MISSING (this plugin cannot start)
note:      this command starts nothing; `h-agent plugin start <name>` does.
```

`--json` 输出 `{root, exists, plugins, broken, runtimes, entries}`，其中 `runtimes` 是
`[{runtime, available, plugins}]` 按 runtime 排序（plugins 也排序），`entries` 是
`[{plugin, entry, exists}]` 按 plugin 排序。两个数组在没人需要它们时都是空的。

只要有已安装的东西起不来就退出 `1`：一份坏掉的清单、一个不可用的解释器、或者一个缺失的 exec
入口。一份数出了三个问题却退出 `0` 的报告，会被任何只看状态的脚本读成“一切正常”。否则退出
`0`。

### `new`

写出 `<root>/<name>/`，包含插件清单、入口、内置 SDK 与 README（Node/TS 还包含
`package.json`，带 `--ui` 时还有 `ui/index.html`）：

| 文件 | 内容 |
| --- | --- |
| `plugin.json` | `name`、`version`（`0.1.0`）、`description`、`runtime`、`entry` |
| `index.js`、`index.ts` 或 `main.py` | 一个会回答 `initialize`、列出名为 `hello` 的一个工具、并调用它的插件 |
| `sdk.mjs` + `sdk.d.mts` 或 `sdk.py` | 零依赖协议 SDK（Node/TS 为 `startPlugin`/`definePlugin`，Python 为 `serve_plugin`） |
| `package.json` | 仅 Node/TS：`"type": "module"`，让 ESM SDK 可被导入 |
| `README.md` | 决定一个插件能不能用的三条协议规则 |

`--runtime ts` 写出 `index.ts`，清单仍为 `"runtime": "node"`：Node 在启动时擦除类型标注
（Node ≥ 22.18 / 23.6，或 24+），无需构建，宿主也不需要新的 runtime 种类。带 `--ui` 时，`new` 还会写出 `ui/index.html`，并在 `plugin.json` 里用
`contributes.ui: {entry: "index.html", title: "<name>"}` 声明，让同一个包同时携带工具与沙箱侧栏面板。

### `dev`

启动指定插件、打印握手，然后每隔 `--interval` 毫秒（默认 `500`）轮询插件目录。目录内变化会防抖
到一个安静间隔之后处理：先停止旧子进程，由新的宿主重新读取编辑后的清单/入口，再启动新一代并
重新握手。依赖缓存（`node_modules`、`.git`、`target`、Python 缓存）会被忽略。编辑写坏时打印
`error` 事件并继续监听，下一次有效保存自动恢复。UI 资产变化会让 `GET /api/plugins` 里的
`ui.revision` 改变，打开的设置面板 iframe 因此原地重载，无需重启 Web 宿主。`--once` 只跑一代并以
`0`/`1` 退出；`--json` 每行输出一个 JSON 对象，带 `event`（`ready`、`reloaded` 或 `error`）、
`generation`，以及与 `plugin start --json` 相同的字段。

保证，每一条都有测试覆盖：

- 清单是一份 `Host::discover` 不会有任何抱怨地接受的清单——不只是形状正确的 JSON。
- 任何生成的文件里都不残留 `__TOKEN__` 占位符。
- 非法名字在创建任何东西**之前**就被拒绝。名字必须匹配 `^[a-z0-9][a-z0-9._-]{0,63}$`，
  因为它同时变成一个目录和一个工具前缀。
- 已存在的目录在没有 `--force` 时被拒绝，而拒绝之后第一代内容仍然完好。带 `--force` 时整个
  目录被替换。
- `--description` 被压平成一行（换行与制表符变成空格，两端被修剪）；连续的空格被保留，因为
  它们是操作者自己的话。空描述变成 `a <name> plugin`。
- `--runtime exec` 是用法错误，而不是生成一个桩：一个 `exec` 插件是作者已经有的程序，而一个
  带 shebang、指向没人安装过的解释器的桩，会写出一份起不来的清单。

生成的插件不需要任何编辑就能用：它的名字出现在 `config.json` 的 `plugins.enabled` 里，
**或者**出现在某个模式的 `WORKBENCH.md` 的 `plugins:` 列表里，就会在对应范围启用。这两件事实
都作为后续步骤打印出来，因为从文件里看不出任何一件。

### `import`

把一个面向其它编码 agent 的插件目录导入 H-Agent 的原生扩展目录。导入过程不会执行源包里的
任何代码。每份导入报告都带可解释的 `compatibility` 对象（`{level,evidence,gaps,versionSource,partial}`）：`level` 取 `native`/`declarative`/`compatible`/`subset`/`reference`；`evidence` 列出命中的布局、清单与运行时标记，并给出命中的探测规则（`rule:<id> (<判据>)`；多标记包还会用 `rule:also-matches(...)` 列出同样命中但优先级更低的规则）；`gaps` 列出未迁移或只支持子集的能力（DSH/Cordis 运行时始终标为子集，未知服务只做惰性代理降级；混合包会同时说明声明式与运行时两部分）；`versionSource` 记录版本来自哪个清单。普通输出会打印等级、版本来源与探测依据，`--json` 包含完整对象。

| 识别的格式 | 导入内容 |
| --- | --- |
| H-Agent 原生（`plugin.json` 含 `runtime` 与 `entry`/`command`） | 整目录原样复制并用 `h_agent_plugin::manifest::read` 校验；清单名就是身份，因此拒绝 `--as` 改名 |
| Agent Plugins 1.0 / OpenAI Codex（`plugin.json` 或 `.codex-plugin/plugin.json`、`skills/`、`mcp.json`/`.mcp.json`、`hooks/hooks.json`） | 技能、清单声明的 context、MCP 服务器、command 钩子 |
| Claude Code（`.claude-plugin/plugin.json`，或自动发现的 `commands/`、`agents/`、`skills/`、`hooks/hooks.json`、`.mcp.json`） | 技能复制到 `<dataDir>/skills/`；`commands/*.md` 保留为生成技能并提供 `command_<slug>` 工具（参数展开、行内 shell、`allowed-tools`）；`agents/*.md` 转为生成技能（`<plugin>-agent-*`）并保留角色元数据说明；MCP 与钩子 |
| Gemini CLI（`gemini-extension.json`） | `contextFileName`（默认 `GEMINI.md`）作为适配器 context 提示词；`commands/**/*.toml` 为生成技能加 `command_<slug>` 工具；导入 `skills/`、`agents/` 与内联 `mcpServers`（含 `httpUrl` 和 `includeTools`/`excludeTools`）；`excludeTools` 由适配器强制生效 |
| DSH / Cordis（`package.json` 含 `dsh.bundle`、`dsh.server` 或 `dsh.client`） | 声明式资产（技能、命令、agent、context、MCP、钩子）加进程外 Cordis 运行时子集：bundle patch YAML（`insert`/`disable`/`remove`），可加载的 Node/JS 模块复制进适配器插件，生成 `cordis_runtime.mjs`、随 staging 自带单文件 sucrase 3.35.1（按需加载未构建的 `.ts/.mts/.cts/.tsx` 并支持完整 TS/TSX 语法，JSX 走 `@h-agent/cordis-jsx-runtime`）与 `@deepseek-ai/{dsh-tools,cordis,schemastery}` shim；工具、工具守卫、`tools/pre-execute`、`tools/post-execute`、`agent/pre-step` 经 JSON-RPC 桥接，配置中的 `!!js` 表达式与动态/非布尔 `disabled` 条件在条目挂载前求值（静态 `disabled: true` 在导入时剔除）。Web 端的 `dsh.client` bundle 会复制为 `client/h-agent-dsh-bundle.js`（同目录的相对 chunk/静态资源一并复制，单文件上限 16 MiB，sidecar 上限 512 文件 / 32 MiB）并生成原生客户端适配器 `client/h-agent-dsh-client.js`（清单写入 `contributes.client.entry`），模拟 `window.__ModuleLoader__` lazy-CJS、React/jsx-runtime 与常见 `@deepseek-ai/dsh-client-*` shim，并把常见 DSH 槽位映射到 H-Agent 槽位（`uiConversation.userText` 注册的规则与 `conversation.user.text.node` 组件经原生 `conversation.user.text` 槽位合成为用户正文渲染）；未映射槽位与未知模块惰性降级并记录在 `globalThis.__H_AGENT_DSH_CLIENT__`（DSH 外壳与上游设置/侧栏包内部结构槽单独记入 `structuralSlots`；`remote.pluginManager` 的列表与启停桥接到 H-Agent `/api/plugins` 与 enable/disable 接口，`pluginInventory`、`modules.entries`、`configForms`、`layout.selectPanel` 已接通，`readBundleDetail` 用 H-Agent 插件目录合成 Markdown 详情，`setPluginEnabled` 与包级启停共用接口，`removeBundle` 调用 H-Agent `POST /api/plugins/{name}/remove` 卸载插件包，`inspect`/`installBundle` 先 dry-run 再经 H-Agent `POST /api/plugins/import` 导入本地插件目录、归档、npm/git/注册表规格或 tarball URL（可选 `registry` 覆盖），`updateBundle` 在指定版本时以 `name@to` 重新导入、否则经 `POST /api/plugins/{name}/update` 从记录的源码重新导入，`registries` 报告 npmjs 与 npmmirror 回退源，`listVersions` 查询 npm registry 列出高于已安装版本的版本，`pluginRegistryProbe.fastest` 对两个 registry 做 1.5 秒竞速，`cancelInstall`/`waitForInstall` 报告没有 DSH 安装事务，`configForms.describe()` 提供 `view.namespaces` 带 `ui-settings` 视图的合法 store，本地事件总线让 `ctx.on`/`ctx.emit` 与 `remote.$on`/`$emit` 互通，`modules.entries.retry` 触发 `connection/reset`（本地、远端并经页面通道广播给其他适配器），`remote.$host.isLoopback` 报告本机连接，`modules.entries.releaseChange`/`dismissRelease`、`configForms.developerTools` 与 `connection.reconnect` 提供本地状态，`remote.settings.describe` 返回合法文档（`namespaces` 含 `ui-settings` 视图、`writable: true`、`hasDocument: true`），`remote.settings.mutate` 校验 revision 围栏并写入/清除 `ui-settings.enabled`（`set`/`unset`，持久化到页面 `localStorage` 的 `h-agent.dsh.ui-settings`，并通过 window 事件跨插件同步），`openSettingsDocument` 导航到 H-Agent 设置页（`#/settings`）并返回 `{opened: true}`，`configForms.describe` 提供带 `ensure`/`hasDocument` 的 describe 面，`configForms.get("ui-settings")` 与 `developerTools` 和共享 `ui-settings` 状态同步（未服务的 namespace 返回 `unavailable`，`whileServed` 随 served 集合变化注册/撤销），`shortcuts.register` 把条目发布进 `catalog` store；其余未桥接宿主服务按惰性代理降级并记入 `inertServices`/`inertServiceCalls`）。缺失条目、非 Web/无法解析的 `dsh.client`、超过 16 MiB 的客户端 bundle/资源或超过 sidecar 预算的客户端目录保持 `partial: true` 并给出 warning；含裸 `import` 的 ESM 客户端 bundle 会被改写到生成的 `h-agent-dsh-shims/`，缺失模块与未知服务在运行时以惰性兼容代理降级并记入 `missingModules`/`inertServices` |

| Cursor（`.cursor-plugin/plugin.json`、`rules/**/*.mdc`、`commands/`、`agents/`、`skills/`、`hooks/hooks.json`、`mcp.json`/`mcp_config.json`） | 规则合并为生成的 `h-agent-context.md`（去掉 frontmatter，保留各规则正文）；命令、agent、技能、MCP 与 Cursor 钩子（`preToolUse`/`postToolUse`/`beforeSubmitPrompt` 直接映射到三阶段） |
| OpenCode（`opencode.json`/`opencode.jsonc`、`.opencode/` 组件） | 内联 `command` 转命令工具+生成技能，内联 `agent` 转原生专家，内联 `mcp` 转 MCP 配置（`local` 的数组 `command` 拆成 `command`/`args`，`remote` 保留 URL/headers，`enabled: false` 跳过）；`.opencode/{commands,agents,skills}` 与 `.opencode/plugin(s)/*.ts|js` 复制/导入；Config 兼容 JSONC 注释与尾逗号 |
| Windsurf / Devin（`.windsurf/`、`.devin/`、`.windsurfrules`） | `.windsurf/workflows` 与 `.devin/workflows` 转命令；规则合并为生成 context；技能导入原生技能目录；不要求清单文件 |
| Continue（`.continue/`） | `config.json`/`config.yaml` 中的 `prompts`/`rules`/`agents` 转命令、context 与专家，`mcpServers` 与 `.continue/mcpServers/*.yaml|json` 转 MCP；`.continue/{prompts,rules,agents,skills}` 目录同样导入 |
| Roo Code（`.roo/`、`.roomodes`、`.roorules`） | `.roo/rules*` 合并为 context；`.roo/commands` 转命令；`.roo/skills`、`.roo/agents` 导入；`.roomodes` 的 `customModes` 转原生专家 |
| Cline（`package.json` 的 `cline.plugins`、`.cline/plugins/*.ts|js`、`.clinerules`、`.cline/` 组件） | 声明式规则/命令/技能照常导入；声明的 AgentPlugin 条目由 `vendor_runtime.mjs` 在适配器子进程加载（未构建 TS/TSX 由随包 sucrase 转译），支持 `setup(api, ctx)` 的 `registerTool`/`registerTools`/`registerCommand` 与 `beforeRun`/`beforeTool`/`afterTool`/`onEvent` 钩子，未知 API 方法记录 warning 并安全忽略 |
| GitHub Copilot / VS Code（`.github/plugin/plugin.json`、`.github/{prompts,agents,instructions,skills}`、`com.github.copilot/`、`copilot-instructions.md`） | `prompts` 转命令、`agents` 转专家、`instructions` 与 `copilot-instructions.md` 合并为 context、`skills` 导入；Copilot/Cursor 钩子文件与 `mcp.json` 同样识别 |
| VS Code 原生扩展（`package.json` 含 `contributes.languageModelTools` / `chatParticipants` / `chatSkills`；目录或 `.vsix` 归档，归档解包后从 `extension/` 读取） | 声明式工具/聊天参与者/命令清单写入生成 context；`main`/`browser` 入口由 `vendor_runtime.mjs` 以 `vscode` shim 加载，`vscode.lm.registerTool` 注册的工具加入 `tools/list`（`invoke(options, token)` 返回 `LanguageModelToolResult`），`commands.registerCommand`、`window`、`workspace.fs`、`Uri`、`Disposable`、`EventEmitter` 等常用 API 提供最小兼容实现；`partial: true`，VS Code 编辑器/UI/webview 等宿主 API 不模拟 |
| JetBrains（`META-INF/plugin.xml`、`plugin.xml` 或 `src/main/resources/META-INF/plugin.xml`） | 提取插件 `id`/`name`/`version`/`vendor`/`description` 与 `<action>` 索引写入生成 context（参考用途）；`partial: true`，JVM 字节码与 IDE action 在 Node 适配器中不可执行 |
| Dify（`app.yml`/`workflow.yml` 等 YAML，或包含此类文件的目录） | 识别 `kind: app` 或 `app`+`workflow` 文档，提取应用 `name`/`description`/`mode`、`workflow.graph.nodes` 大纲与 `prompt`/`prompt_template`/`system_prompt` 等提示词，生成一个携带这些指令的 H-Agent 技能；`partial: true`，Dify 运行时、知识库、工具与凭据不迁移 |
| Coze（`bot.json`/`workflow.json` 等 JSON，或目录） | 识别 `bot_id`/`prompt_info` 或含 `nodes` 的导出，提取 bot 提示词与节点大纲（兼容 `llmParam` 的 `key: prompt` 数组），生成技能；`partial: true`，Coze 运行时、插件与凭据不迁移 |
| Qwen Code 扩展（`qwen-extension.json`，结构与 Gemini CLI 扩展一致） | 导入 `contextFileName`/`QWEN.md`/`AGENTS.md` 上下文、`commands`、`skills`、`agents`、`mcpServers`、hooks 与 `excludeTools` 过滤 |
| Kimi Code 插件（`kimi.plugin.json` 或 `.kimi-plugin/plugin.json`） | 导入 `skills`（含根 `SKILL.md`）、`commands`、`agents`、`mcpServers`、hooks，并把 `systemPrompt`/`systemPromptPath` 合并为上下文；`partial: true`，Python 工具与宿主 API 不迁移 |
| Kiro 自定义 Agent（`.kiro/agents/*.json`、`.kiro/steering`、`.kiro/skills`、`.kiro/hooks`、`.kiro/settings/mcp.json`） | Agent JSON 转成原生专家与技能（保留 description、resources、welcomeMessage、MCP 名称）；steering 合并为规则上下文；skills、hooks、MCP 导入；`partial: true`，Kiro 宿主 UI/权限模型不迁移 |
| Goose recipe（`recipe.yaml`/`.yaml`/`.json` 或 `.goose/recipes` 目录） | recipe 标题、说明、instructions、prompt、activities、parameters、sub-recipes 生成 H-Agent 技能；stdio/HTTP 扩展转成 MCP 服务器，builtin 扩展跳过并 warning；`.goosehints` 进入上下文 |
| OpenHands（`.openhands/microagents`、`.openhands/skills`、`.openhands/agents`、`.openhands/{mcp,hooks}.json`、`AGENTS.md`） | microagents 转技能（保留 triggers 提示），标准 skills/agents/MCP/hooks/上下文导入；`setup.sh` 不自动执行并 warning |
| 通用 Agent 包兜底（无专属 manifest 时） | 自动扫描 `AGENTS.md`/`CLAUDE.md`/`GEMINI.md`/`QWEN.md`、`SKILL.md`、`skills/`、`.agents/`、`.agent/`、`.claude/`、`.qwen/`、`.kimi/`、`.trae/`、`.qoder/`、`.codebuddy/` 等常见目录里的 skills、prompts/commands、agents、rules、MCP 与 hooks；未命中专属格式的新 Agent 也能直接导入并显示为外部插件 |

`plugin import <path>` 也接受单个 `.yml`/`.yaml`/`.json` 文件（Dify/Coze 导出、Goose recipe 或 Kiro agent JSON 常见形态），会自动放进临时目录再按上述格式识别。

落盘位置：插件目录在 `<pluginRoot>/<name>/`（非原生布局会生成 Node 适配器的 `plugin.json`，
原有清单若存在则保留为 `.h-agent-upstream-plugin.json`）；生成或复制的技能在
`<dataDir>/skills/`——目录名与 `SKILL.md` 的 `name:` 都会改写为 `<plugin>-<skill>`，避免两个包
互相遮蔽；所有格式都支持清单里的 `commands` / `agents` 路径字段（字符串或路径列表，单文件或目录）。
MCP 服务器合并进 `config.json` 的 `mcp.servers`，名字固定加 `<plugin>-`
前缀（SSE 传输与未解析的 `${...}` 占位符被跳过）。`.h-agent-import.json` 标记记录来源、拥有的
技能、MCP 服务器名与钩子，后续 `--force` 只替换导入器自己拥有的内容。同名的手写技能、非导入
创建的插件目录、或不属于此前导入的已有 MCP 名会被拒绝或跳过，而不是覆盖。

钩子映射到 H-Agent 插件协议支持的三个阶段：`PreToolUse -> before_tool`、
`PostToolUse -> after_tool`、`UserPromptSubmit -> before_turn`。`before_turn`
在一轮的 step 0 执行，既可追加 context，也可阻断该轮（`block: true` 加 `reason`；
step > 0 忽略），与插件协议的 hook payload 一致。同一个 `before_tool` 阶段还负责
执行 Gemini `excludeTools`（精确、通配及 `run_shell_command(git)` 这类命令前缀）、
MCP 服务器 `includeTools`/`excludeTools` 过滤（匹配 `mcp__<server>__<tool>`），以及
命令的 `allowed-tools` 限制（调用该命令的这一轮生效，下一个 `before_turn` 重置）。
外部命令展开 `$ARGUMENTS`、`$1`..`$9`、`${N}`、插件根占位符和 `` !`cmd` `` 行内
shell；外部 agent 只保留为角色说明（H-Agent 不能按 agent 切换模型或做每角色工具
隔离）。其它事件与非 command 钩子条目记入 `skipped`。源目录复制有 5000 文件 /
128 MiB 上限，并拒绝符号链接。

较新的 Cline 与 OpenCode 代码插件由生成适配器随附的 `vendor_runtime.mjs` 在独立 Node 子进程中加载，导入阶段仍不执行源码。Cline 侧识别 `package.json` 的 `cline.plugins`、`.cline/plugins/*.ts|js` 与导出的 AgentPlugin 对象，提供 `@cline/sdk` 的 `createTool`/`defineTool` shim；`api.registerTool`/`registerTools`/`registerCommand` 注册的工具加入 `tools/list`，`beforeRun` 映射为 `before_turn`（`stop` 阻断、`appendContext` 追加），`beforeTool` 映射为 `before_tool`（`skip` 阻断、`policy.autoApprove: false` 走审批、`input`/`args` 改写参数），`afterTool` 映射为 `after_tool`（替换结果并追加 context），未知 API 方法只记录 warning 并返回 undefined。OpenCode 侧读取函数导出或 `Plugin.define({setup})`，提供 `@opencode/plugin` 与 `@opencode-ai/plugin` shim；`tool` 注册的工具加入 `tools/list`，`tool.execute.before` 抛错即阻断并可原地改写 `output.args`（H-Agent 工具名映射到 OpenCode 的 `read`/`edit`/`bash` 等别名），`tool.execute.after` 的 `output` 合并回工具结果，`event` 作为观察钩子调用。未构建的 TS/TSX 插件条目使用随插件复制的 sucrase 3.35.1 转译（Node 22.15+ 走 `module.registerHooks`，更老运行时需本地 transpiler）。这是兼容子集：OpenCode 的 TUI/GUI/RPC 部分、`chat.message` 参数改写、`experimental.*` 钩子、以及 Cline 的展示层扩展/供应商注册不迁移，未知方法会记 warning 而不是崩溃；`node_modules` 等依赖不随包复制，需要插件自带或提前安装。

`h-agent plugin import` 同时接受 `.vsix` 归档：导入时按 zip 有界解包（最多 5000 个文件 / 128 MiB，跳过绝对路径、`..` 与符号链接）并取 `extension/` 作为扩展根目录。VS Code 原生扩展走同一 `vendor_runtime.mjs` 的 `vscode` 分支：staging 会写入 `node_modules/vscode` 兼容 shim（CJS 与 ESM 双入口，共享 `globalThis.__H_AGENT_VSCODE__` 注册表），适配器加载 `main`/`browser` 入口并调用 `activate(context)`；声明式 `contributes.languageModelTools` 的 `name`/`modelDescription`/`inputSchema` 和运行时 `vscode.lm.registerTool` 注册项共同组成工具列表。`invoke` 返回的 `LanguageModelToolResult`（`LanguageModelTextPart`/`LanguageModelDataPart` 等）会归一化为工具输出；未注册的声明工具调用时返回明确错误。这是兼容子集：VS Code 编辑器、视图、webview、终端、调试器等宿主 API 不模拟，依赖它们的扩展会在 `activate` 记录 warning 并安全降级。JetBrains 只导入元数据/action 索引 context；Dify/Coze 把提示词与节点大纲转为生成技能，不调用其远端服务。

较新的 DSH 客户端包还依赖运行时资产与小工具模块：`require.asset("plugins/@scope/pkg/assets/...")` 会解析为导入插件已复制的 `client/assets/` URL（跨包路径映射到同级的插件目录），`@deepseek-ai/dsh-client-schema-form` 在序列化 schema 节点上提供 `rehydrateSchema`、`validateDraft`、`nodeAtPath`、`getPath`、`hasPath`、`setPath`、`deletePath`，`@deepseek-ai/dsh-api-gateway/client` 提供 `RemoteStreamCarrierError`、`apply`、`inject`；`remote.$stream` 在首次迭代时惰性打开 carrier，通过 `carrierFailed` 报告不可迭代或迭代失败，并在 `dispose` 时中止/关闭；会话快照包含空的 `jobsBySession` 与 `subagentsByParent` 映射，`indexSubagentDescendants` 返回 `Map`，槽位 owner props 始终带 `entries` 数组；已知的宿主专属服务（`slash`、`accountUi`、`frameForwarding`、`dynamicCordisRunner`、`remote.connectorAccounts`、`remote.imConnector`、`remote.officePreview`、`remote.readAloud`、`remote.dynamicCordisRunner`）返回明确的空结果或不可用应答，而不是惰性代理。`conversation.chat.*`、`conversation.input.overlay`/`model`/`plan`、`conversation.hero.*`、`sidebar.workspaces.directoryFlow`、`sidebar.panellist.actions`、`contextMenu.icon`、`plugins.bundle.config` 与 `connectors.custom`/`actions` 等 DSH 外壳装饰槽位归入 `structuralSlots`，`sidebar.right.pane.tab.title` 映射到 H-Agent `sidebar.right.pane.title`，`sidebar.right.tab.document.office.native` 映射到 `sidebar.right.tab.document`。

DSH 运行时兼容是有意为之的子集，不是完整的 Cordis 服务图：未知 Cordis 服务与未知
DSH 客户端模块通过惰性兼容代理降级（带诊断）而不崩溃；未映射的 DSH 客户端槽位保留在
插件本地槽位注册表中，DSH 外壳与上游设置/侧栏包内部结构槽、未桥接的宿主内部服务单独诊断（`structuralSlots` / `inertServices`），`remote.pluginManager`（列表、启停、详情）、`modules.entries`、`configForms` 与 `layout.selectPanel` 由 H-Agent 目录、状态和页面导航桥接，事件总线让 `ctx.on`/`ctx.emit` 与 `remote.$on`/`$emit` 互通，并通过页面级 `h-agent:dsh-event` 通道在已导入的多个适配器间转发事件，primitives shim 会把 `Input`、`SegmentedTabs`、`StateDot`、`TerminalBlock`、`DetailDocument`（含 `detailDocumentState`/`useDetailDocumentLabels`）、`Toast`、`Modal`、`Portal`（槽位 props 的 `useDocumentPortal`）、`Menu`/`MenuItemButton`、`ConnectionIndicator`、`ShortcutKeys`、`Switch`/`Checkbox` 与 `Tag`/`Badge` 渲染为真实可交互 DOM 而不是丢弃，`Icon*`/`PluginArtwork*`/`FishLogo` 渲染为内联 SVG（已知名称使用对应图标，未知 `Icon*` 导出使用中性占位图标），`Tooltip` 给子元素附加原生 `title`，`useDismissOnOutsidePointer` 在外部指针操作时收起，`useModalLayer`/`closeTopModal`/`isBehindModal` 维护弹层栈并支持 Escape 关闭与焦点恢复，`writeClipboard` 走 Clipboard API 并带 `execCommand` 回退，`focusWithoutRing` 以不滚动方式聚焦，`remote.settings` 提供由页面本地存储承载的 `ui-settings` 命名空间视图（带 revision 校验的 `mutate` 与跨插件 window 事件），`openSettingsDocument` 导航到 H-Agent 设置页，未服务的命名空间仍返回结构化拒绝。未构建的 TypeScript 源由生成适配器加载时随包自带的 sucrase
副本转译。非 Web 或无法解析的 `dsh.client` bundle、超过 16 MiB 的
客户端 bundle/资源、超过 sidecar 预算的客户端目录保持 `partial: true` 并给出 warning；
含裸 `import` 的 ESM 客户端 bundle 会生成静态 shim 并由限定的模块表驱动（未知命名空间成员按
源码访问补齐，其余走兼容代理并记入诊断）；未知模块与非 Web 之外的运行时能力以惰性代理降级并记录在
`missingModules`/`inertServices`/`inertServiceCalls`。导入过程不执行源包，只有安装后
启动生成的适配器才会加载它。

宿主半边依赖 DSH 基础设施包时，导入器会在插件的 `node_modules/@deepseek-ai/` 写入内置
shim：`dsh-error`、`dsh-typert-protocol`、`dsh-fs-env`、`dsh-fs-exec-host`、
`dsh-environment`、`dsh-environment-ssh-config`、`dsh-tool-environment`、
`dsh-exec-host`、`dsh-exec-host-ssh-config` 与 `dsh-tool-exec-host`；`dsh.bundle.patch`
引用的同伴运行时模块会解析到这些 shim，无需安装 npm 包。Cordis 运行时提供仅本地的
`workingDirectory`、`environments`、`execHosts`、`toolEnvironments` 与 `toolExecHosts`
服务，使 environment / exec-host 条目可以正常挂载，同时只报告一个本地目标。Web 客户端中，
`remote.environmentOption` 与 `remote.execHostOption` 的 `state` 不报告远端主机，
`listDirectories` 通过 `remote.workspaceFiles` 列出当前工作区内目录并拒绝工作区外路径，
远端选择明确拒绝；`connection.api.skills.list` 经插件上下文的 `api.skills()` 返回宿主技能清单；
客户端 bundle 既可直接导出 `apply` 函数，也可导出 Cordis `Service` 子类（适配器以 `new` 实例化）。

生成的客户端兼容层还提供页面级跨插件共享服务表（含 `uiSession`、`sidebarRight` 与
`sidebarRightTabs`，并把这些服务的 descriptor/tab 贡献排到构造完成后的微任务重放，
避免子类字段尚未初始化就被调用）、`remote.$mount` 贡献挂载、Cordis `Service` 基类、
store 的 `shallowEqual`/`notifySubscribers` 辅助函数、运行时设置作用域控制器
（`bindSettingsScope`/`createSettingsScopeController`）、会话事件/视图注册表、
`SettingsFormModel`、`settingsTextField`、`settingsNumberField`、`rankByName`、
`standardHookPropName`、`SlotCore`，以及安全的 `zod` 与 dockkit 模块 shim。上游槽位
`sidebar.workspaces`、`settings.plugins.tab`、`settings.plugin.item` 分别映射到
`sidebar.top`、`settings.section`、`plugins.item`；DSH 外壳结构槽仍单独记入
`structuralSlots` 而不进入 `unmappedSlots`。仅命名空间的裸 ESM 导入（`import * as ns`）
即使未扫描到成员访问，也总会生成 shim 文件，不会留下悬空的 `h-agent-dsh-shims/...` 引用。

覆盖完整 DSH 客户端包集合时还会用到一批运行时桥接：`primitives.modalSelector` 是可用于 `querySelectorAll` 的弹层 CSS 选择器；`SlotCore` 实现 `onMutate`/`getVersion`/`isLive`/`subscribe`/`entries`/`register` 等最小变更通知面；`slots` 提供 `install`/`installLocale`/`snapshot`，`modules` 以 `globalThis.__DSH_MODULES__` 暴露条目表；`@deepseek-ai/dsh-api-gateway/client` 新增 `RemoteSnapshotStream`（按快照选择 `replace` 或 `update`，失败回调 `failed`，`dispose` 结束迭代），`@deepseek-ai/dsh-client-script-realm/client` 提供 `ScriptRealmError`；`sidebarRight` 兼容 `registerCloseHandler`/`runCloseHandlers`，并忽略重复注册同一 band 的 fallback tab kind（返回 noop 并记录 warning）；`webTerminals` 提供空闲终端存储与可挂载的 `view`，`loader`/`scriptRealms`/`resources`/`typert` 返回安全的空实现；`remote.sessionStatus.follow` 挂起直到中止，`remote.credentials.describe` 报告未配置且只读，`remote.remoteConnection` 对状态查询与操作返回 unsupported；`connection` 始终由宿主持有，`start()` 返回可停止的空循环，导入的 DSH 外壳包不能替换它；`@deepseek-ai/dsh-client-hmr` 跳过自己的 `/plugins/events` SSE（改造由 H-Agent 的插件资产刷新负责）。

`<path>` 可以是插件目录、单个 Dify/Coze 的 `.yml`/`.yaml`/`.json` 导出文件、本地 `.tar` / `.tar.gz` / `.tgz` 归档，或远程规格：`npm:<pkg>[@version|tag]`
（可加 `?registry=<百分号编码的 URL>`）、`github:owner/repo#ref`、`git+<url>#ref`、`<url>.tgz`/`.tar.gz`/`.tar`
以及裸 npm 包名。npm 先查 `H_AGENT_NPM_REGISTRY`/`NPM_CONFIG_REGISTRY`/`npm_config_registry`，
否则依次尝试 `registry.npmjs.org` 与 `registry.npmmirror.com`；下载的 tarball 会校验 `dist.shasum`（SHA-1）
与 `dist.integrity` 中的 sha256，版本区间明确拒绝。归档与下载内容解包到数据目录下的临时目录；导入记录保留
原始规格，`update` 会按原规格重新下载或重新读取本地归档。Git 克隆只允许 http/https/ssh/git 协议且不弹出交互提示。

`--dry-run` 只做规划与报告，不写插件目录、技能、`config.json`，也不读取或改动事务日志。带原生宿主页面 UI 模块（`contributes.client`，含 DSH 客户端 bundle 生成的适配器）的包属于高信任包：其界面代码运行在宿主页面 realm 内、拥有内置界面特权，不在 iframe 沙箱中。导入计划会用 `nativeUi: true` 报告该能力；dry-run 仍可成功，但真实导入若未带 `--trust-native-ui` 会被拒绝并说明风险，带该标志导入后文本模式也会输出警告；之后通过 API/设置页启用仍需要同样的 `trustNativeUi: true` 显式确认。`--as <name>` 为非原生布局
覆盖派生名。`--force` 只替换此前由 `plugin import` 创建的目录，且在任一提交步骤失败时回滚
插件目录、技能目录与配置 patch；新版本不再提供的已拥有技能会被清理，重复的钩子文档只计一次。
真实导入在导入锁内提交：提交前会在配置锁内重验插件/技能/专家资产和本次涉及的 MCP 名称是否被并发修改，
被改动则清理 staging 并拒绝覆盖。提交过程写入 `${data_dir}/.plugin-import-txn.json`（`version: 1`）：
进程中断留下的半提交状态会在下一次真实导入开始时自动恢复（`Prepared` 回滚旧资产与配置，`Committed` 清理备份）；
若目标或配置已被用户修改，恢复保留用户更新与旧备份、保留日志并报错，等操作者处理。
已提交但清理残留失败时导入仍算成功，但会在 `warnings` 中报告并保留 `Committed` 日志供下次重试。

带 `--json` 时 stdout 是一个对象：
`{source, name, version, description, pluginDir, dryRun, partial, nativeUi, permissions,
files, filesTruncated, prompts, promptsTruncated, skills, experts, mcpServers, hooks, context,
skipped, warnings}`。包贡献原生宿主页面 UI 模块时 `nativeUi` 为 `true`。`files` 列出将复制进
插件目录的包内文件（已排序，不含 `.git`，最多 500 项，超限时 `filesTruncated` 为 `true`）；
`prompts` 预览上下文提示词、技能 `SKILL.md` 正文、命令正文与导入专家
（`{kind,name,source,text,truncated}`，最多 12 项、每项最多 4000 字符，被截断或省略时
`promptsTruncated` 为 `true`）。

### stdout / stderr

stdout 承载列举、握手、工具输出、doctor 报告、`new` 写了什么，或者 `import` 规划/安装了
什么。`import` 的 warning 与 skipped 项在文本模式下走 stderr，在 `--json` 模式下包含在 JSON
对象里。诊断去 stderr。带 `--json`
时，一次性命令的 stdout 是一个 JSON 值（`new` 输出 `{name, runtime, directory, files, ui}`，其中
`files` 已排序）；`dev --json` 是逐行 JSON，每行一个事件。

一份坏掉的清单从不会被 `list` 静默跳过：它的路径、消息和码都去 stderr，因为一个停止解析的
插件正是它的工具缺失的原因。

### 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 命令做到了它说的事。空的插件根是 `0`，而且列举它不会创建那个目录。 |
| `1` | 一个插件起不来；一个工具报告了 `isError`；文件系统拒绝了写入；发现一个已存在的目录而没有 `--force`；没有任何可读的插件，而坏掉的插件是有的。 |
| `2` | 用法错误：未知命令或 flag、缺名字、非法名字、未知 runtime、不是 JSON 的 `--args`、非正的 `--timeout` 或 `--interval`。用法去 stderr。 |

一个跑了并失败的工具退出 `1`，并打印插件自己的话加上 `the tool itself reported a failure`。
一个从未被尝试的工具——一个未知的工具名——退出 `1`，并给出 JSON-RPC 错误码。这个区分是协议
的（`crates/plugin/PROTOCOL.md`），不是这条命令的。

### 示例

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

### 用法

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

索引是 `{"version":1,"bundles":[...]}`。每个 bundle 带着 `name`、`version`、`description`、
`tarball`（绝对的 http(s) URL）、`sha256`、`size` 以及可选的 `kind`（`plugin`、`skill` 或
`workbench`；缺席等于 `plugin`），还可带 `author`、`homepage` 与 `signature`。
`publish <dir>` 递归发现 `plugin.json`/`SKILL.md`/`WORKBENCH.md` 目录，逐个 pack 后写入 `<out>/index.json` 并用 `--key` 签名；要求 `--base-url` 与 `--key`，且拒绝覆盖已有索引。`list --json` 报告记录的元数据（`description`、`author`、`homepage`、`kind`、`source`、
`signedBy`、`signatureStatus`、`previousVersion`、`history`）；缺席的字符串输出空串而不是 `null`。
`history` 按最新在前列出保留的回滚快照，每条含 `id`、`version`、`replacedAt` 与
`replacedBy`；`previousVersion` 是最新一条的版本。
`search --json` 额外给出 `author`、`homepage`、`kind`、`sha256`、`signedBy` 与
`signatureStatus`，状态为 `verified`、`unsigned`、`unknown-key`、`no-keyring`、
`unusable-keyring` 或 `invalid`；keyring 损坏只降级这个标签，不会让搜索失败。
安装时对着实际收到的字节验证摘要，遇到
不一致、短了的主体、或者比所声明更大的主体都拒绝；未知的 `kind` 以
`market: bundle kind is not one this build knows` 拒绝，声明为 `skill` 或 `workbench`
但 tarball 根缺少 `SKILL.md` 或 `WORKBENCH.md` 的 bundle 同样被拒绝。版本要求是一个确切
版本或 `*`；区间按名字拒绝，且只有当索引里该名字只有一个版本时 `*` 才能解析，因此升级或回滚
要显式写版本（`install <name>@<version> --force`）。

带 `--force` 替换已安装名字是事务性的：当前 bundle 里被编辑过的文件或多出来的文件会被拒绝；
新 tarball 先通过校验并完整解包，旧目录随后才被移到 `<root>/.staging` 下；如果移动或写入
新记录失败，旧目录会恢复，`installed.json` 保持不变。强制替换失败时旧版本留在原位，并在错误
末尾追加 `(previous version <v> kept unchanged)`。成功后换下的目录及其记录保存在
`<root>/.previous/<name>/snapshots/<id>/`（`bundle/` 加 `record.json`，每个 bundle 最多五个快照；
旧版本写入的扁平目录按 `0000` 读取）作为回滚快照，`list --json`
把最新版本报告为 `previousVersion` 并在 `history` 中列出全部快照。`rollback <name>`
先校验当前安装与所选快照，再换回快照、写回旧记录，并丢弃该快照及更新的快照；
`--snapshot <id>` 用于指定较旧快照（默认最新）。当前文件或快照被编辑过会拒绝，没有快照或未知 id
按未找到处理（`no previous`）。`--json` 在安装时把被替换版本报告为 `replaced`（全新安装为
`null`），回滚则报告 `name`、`version`、`displacedVersion`、`path`、`signedBy` 与 `files`。由于旧版本也可能保留在索引里，
`install <name>@<older-version> --force` 在索引仍列出旧版本时仍是移动版本的路径。

索引 URL 由操作者提供。没有账号或托管商店；签名校验通过 `--require-signature` 与
`--trusted-keys` 显式开启（默认 `<market root>/trusted-keys.json`；该文件缺席时带签名的
bundle 不受信任，未签名的 bundle 可以安装）。可信公钥可带可选 `expiresAt`（`YYYY-MM-DD`，
UTC，到期当日及之后失效）与 `revoked`（`true` 即使旧 bundle 也拒绝）；日期格式非法会拒绝整个密钥环。`keyexpire <id> <date>` 与 `keyrevoke <id>` 原地更新已有密钥环
（先校验再原子替换；未知 id 或非法日期失败且不触碰文件）。安装只写文件，从不执行 bundle
里的代码。插件宿主只在 `plugin start`、`call` 或 `dev` 要求时才启动插件。

### `pack`

发布一个 bundle。目录的种类由它的标记文件探测，或用 `--kind` 点名：

- `plugin`：`<dir>/plugin.json` 带有 `name`、`version` 与 `description`。条目可加
  `--os`/`--arch`；tarball 是 `<out>/<name>-<version>[-<os>-<arch>].tar.gz`。
- `skill`：必须有 `<dir>/SKILL.md`，并通过宿主同一个扫描器解析；`name` 与 `description`
  来自它的 frontmatter（缺失或不安全的 name、空的 description 都拒绝）。版本取
  `--version` 或 `0.1.0`，tarball 是 `<out>/<name>-<version>.tar.gz`。
- `workbench`：必须有 `<dir>/WORKBENCH.md`，slug 必须等于目录名，`description` 不能为空。
  版本取 `--version` 或 `0.1.0`，tarball 是 `<out>/<slug>-<version>.tar.gz`。

不带 `--kind` 时，`plugin.json` 优先于 `SKILL.md`，`SKILL.md` 优先于 `WORKBENCH.md`；
三者都没有的目录、或 `--kind` 与目录实际种类不符，被拒绝（退出 `1`）；未知的 `--kind`
值是用法错误（退出 `2`）。skill 与 workbench bundle 与平台无关：给它们传 `--os` 或
`--arch` 是用法错误。

`<dir>` 下每个文件都被打包，打印的 `sha256` 与 `size` 就是 `install` 验证的那一份。带
`--base-url` 时，一条索引条目（包含 `kind`）被写到（或合并进）`<out>/index.json`，其中
`tarball` 设为 `<base-url>/<filename>`。合并键是 name + version + os + arch——与索引所
强制的键相同——所以重新打包一个改动过的 bundle 会**替换**它的条目而不是加一条重复，而合并
后的文档在写出之前会重新校验。不带 `--base-url` 时，tarball 仍然产出，但不写索引；摘要与
大小会被打印出来，好在条目将要被托管的地方把它补全。

`--os` 与 `--arch` 必须一起给出（或者都不给），并且必须来自被接受的集合；只声明一半的平台是
用法错误，不是默认值。tarball 用 market 自己的编码器写出，所以 `pack` 打印的摘要就是 `install`
验证的摘要——同一个 codec，不是第二份实现。

```text
$ h-agent market pack examples/plugins/hello --out dist --base-url https://example.invalid/p
packed hello 1.0.0 (3 file(s))
  kind   plugin
  dist/hello-1.0.0.tar.gz
  sha256 4070399c89c8…
  size   11287
  index  dist/index.json
```

### 退出码

| 代码 | 名称 | 何时 |
| --- | --- | --- |
| `0` | 成功 | `list`、`verify`、`search`、`install`、`remove`、`rollback` 都跑完了。空的根目录上 `verify` 退 `0`：什么都没装，就是什么都没错。 |
| `1` | 失败 | 事情没做成，工具拒绝继续：`verify` 查出某个已记录文件的摘要变了；`remove` 拒绝删这种文件；`install` 下到的字节与索引里的摘要不符；bundle 的 `kind` 是本构建不认识的或缺少标记文件；`rollback` 没有快照，或发现当前安装/快照被编辑过；或者点名的 bundle 根本没装。 |
| `2` | 用法错误 | 未知命令；需要索引的命令没带 `--index`（没有默认索引——这个工具自己造一个，就等于发布了一个没人发布过的索引）；flag 写错。 |

### 平台特定 bundle

一个 bundle 可以同时声明 `os` 与 `arch`。两者都缺席意味着一个与平台无关的源码 bundle（一个
tarball 在它的运行时存在的地方都能装）；两者都在意味着一个恰好针对那一对平台的原生构建。被
接受的拼写是发布流水线的那套——`windows`/`linux`/`darwin` 以及 `amd64`/`arm64`——而只声明一半
（两个里只有一个）被拒绝。唯一性键是 name + version + os + arch，所以同一个版本的多个平台
构建可以同时被列出。

`search` 打印一列 `platform`（源码 bundle 显示 `any platform`），并在 stderr 上说明有多少条
命中没有针对本机的构建。`install` 解析到本机的平台：一个只针对其他平台发布的版本被拒绝，并
点名那些*确实*发布了的平台，而不是说“没有这个版本”。当一个源码 bundle 和一个原生构建都适配
本机时，install 选择拒绝而不是猜。

### 安装的 bundle 按 kind 被发现

`install` 解包到 `<root>/bundles/<name>/`，索引里记录的 kind 决定安装后由哪个加载器发现它：

- `plugin`（或没有 `kind` 的条目）：`h-agent plugin` 把那个目录当作第二个根来读（§7）。
  所以一个已安装的插件 bundle 立刻对 `h-agent plugin list` 可见，也能按名字加载，不需要拷贝
  或链接的步骤。
- `skill`：`Config::skill_roots()` 在配置的根之后追加 `<dataDir>/market/bundles`，但只在
  那个目录存在时。已安装的 skill 因此对 `skill` 工具和技能名册可见，不需要拷贝或链接。
  技能扫描器会静默跳过携带 `plugin.json` 或 `WORKBENCH.md` 而不是 `SKILL.md` 的同级
  bundle，不把它们记成跳过的技能。
- `workbench`：工作台加载器在配置的根之上叠加 `<dataDir>/market/bundles`（当目录存在时），
  所以已安装的 workbench 会被提供，不需要拷贝或链接的步骤。

`remove` 只删除安装记录里列出的那些文件，并且只要有任何一个被编辑过就拒绝。

### 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 命令做到了它说的事。空的搜索结果也是 `0`。 |
| `1` | 摘要不一致、被截断或过大的主体、没有针对本平台的构建、歧义的解析、被编辑的文件挡住了 remove、下载失败、未知的 bundle `kind` 或缺少标记文件，或者一个源缺失/为空/不可读、不含任何标记文件、与 `--kind` 不符的 `pack`。 |
| `2` | 用法错误：未知命令或 flag、缺名字、`search`/`install` 没有 `--index`、`pack` 没有目录、未知的 `--kind`、`--os` 没有 `--arch`（或反过来）、os/arch 在被接受的集合之外，或给 skill/workbench bundle 传了 `--os`/`--arch`。 |

## 8. `h-agent skill <command>`

让扫描器本来就在读的那份名册变成可见的。`h_agent_skill::scan` 是 `skill` 工具的真相来源，所以
这条命令跑的也是同一次扫描，并打印它找到的东西：一份 frontmatter 坏掉的 `SKILL.md` 会在
stderr 上被点名，而不是凭空消失；表里列出的每个技能都带着它来自的那个根。

### 用法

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

`--root` 按原样使用，并且可以重复给；不给它时，根就是配置文件里非空的 `skills.roots`
（`crates/config/src/lib.rs`），再不行就是 `<dataDir>/skills`。根按那个顺序被扫描，扫描器对
重名以第一个为准。

### 根与空

一个不存在的根是一份空名册，而它是**成功**：`list` 退出 `0` 并打印 `no skills under <root>`。
那个目录永远不会被创建，因为一个会 mkdir 的列举，会把一个笔误变成一个永久的、将来继续让人
困惑的归宿。那种情形下一条根警告——`<root>: root does not exist (yet); skipped`——会去
stderr。

唯一一种看起来像成功却不是的情形：文件在那里，而一个都没解析成功。这时 `list` 仍然打印
`no skills under <root>`，仍然在 stderr 上点名每一个被跳过的条目，并且以
`h-agent skill: nothing parsed; <n> entries were skipped (see above)` 退出 `1`——模型被提供
了空，而操作者以为不是。至少有一个技能解析成功的名册退出 `0`；被跳过的兄弟条目是诊断。

### stdout / stderr

stdout 承载列举或那一个技能。文本列举是一张表：

```text
skill                    description                                                      root
office                   Write DOCX/XLSX and title-and-bullet PPTX with the native… D:/app/skills
```

描述被压平成一行，并在 64 个字符处用 `…` 截断，所以一个很长的描述不会把根挤出那一行；
`--json` 带着完整的字符串。`show` 打印 `skill: <name>`、`path:  <path>`、一个空行，然后是
逐字正文。

stderr 承载扫描器自己的诊断——被跳过的条目与警告——逐字地，每条以 `h-agent skill: ` 开头，
别的什么都不加，因为那些字符串是*为什么*某个技能缺失的唯一记录。它们不被转述。带 `--json`
时同样的字符串也出现在 payload 里，在 `skipped` 与 `warnings` 之下。

`show <name>` 拒绝读一个它读不了的正文：一份停止解析的 `SKILL.md` 是退出 `1` 并带上扫描器的
消息，永远不会是半截正文。

### JSON 输出（--json）

`skill list --json` 是一个对象：

| 成员 | 类型 | 出现 | 含义 |
| --- | --- | --- | --- |
| `roots` | array of string | 总有 | 所扫描的根，按顺序，用正斜杠。 |
| `skills` | array of object | 总有 | 被接受的名册，按名字再按路径排序。 |
| `skills[].name` | string | 总有 | frontmatter 里的 `name`，或者目录名。 |
| `skills[].description` | string | 总有 | frontmatter 里的 `description`，不截断。 |
| `skills[].root` | string | 总有 | 这个技能来自的那个根。 |
| `skills[].dir` | string | 总有 | 技能目录。 |
| `skills[].path` | string | 总有 | `SKILL.md` 的路径。 |
| `skills[].files` | array of string | 总有 | 技能目录里的其他文件。 |
| `skipped` | array of string | 总有 | 扫描器拒绝的目录或文件，连同它的原因。 |
| `warnings` | array of string | 总有 | 非致命的备注，包括一个不存在的根。 |

`skill show --json` 是一个对象：同样的六个技能成员，加上 `body`，也就是该文件的 frontmatter
之后的文本。

### 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 列举或那个技能被打印了。根不存在也是 `0`。 |
| `1` | 没有名为 `<name>` 的技能（会把已知名字列出来）；一份只有被跳过条目的空名册；一个读不出来的正文。 |
| `2` | 用法错误：未知命令或 flag，或者 `show` 没有名字。 |

### 示例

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

`h-agent subagent` 有八个命令。`list` 读一个会话所启动的**直接子会话**，来源是那个会话日志上的
`subagent/catalog` 事件（events-v1 §4.0.5）——也就是后来的轮次用来再次指名同一个子会话的那个
持久身份。`tree` 递归遍历一个根之下的同一批行，每个节点一层，并把一个日志缺失、读不了、或者
由未知描述符版本写出的子会话报告为一条诊断行，而不是把它丢掉。`resolve` 把一条相对于 lead 的
名字路径变成它所指向的会话 id。`timing` 从子会话自己的日志投影出它的已关闭轮次耗时。`prompt`
往一个 `continuable` 子会话追加一轮。`interrupt` 从一个不同的进程请一个*正在跑*的子会话停下。
`providers` 列出配置里点名的进程外后端，并说明每个程序能不能被找到。`worker` 是进程后端的另
一端：它从 stdin 读一行请求、往 stdout 写一行响应，在*本*进程里跑那个子会话。`list`、`tree`、
`resolve` 与 `timing` 从不启动任何东西；`prompt` 只恢复一个已经存在的子会话；`interrupt` 先
核验是谁在请求，然后写一个标记文件，由正在跑那个子会话的 `Runner` 遵守；`worker` 通常由
harness spawn，不是由人敲出来的。

### `h-agent subagent list --session <id> [--json] [--data-dir <dir>]`

`--session <id>` 是必需的：一个子会话属于一份父日志，而列举“任何地方的所有子会话”是另一个
（也是没有作用域的）问题。日志是 `<dataDir>/sessions/<id>.jsonl`。

文本输出是一张表，每个子会话一行：

```text
name	child	session	mode	label
agent-1	20261120-143012-ab12cd34	—	one-shot	—
```

列是 `name`（持久的兄弟名）、`child`（子会话 id，而对一个 `continuable` 子会话，`session`
一格重复它）、`mode`（`one-shot` 或 `continuable`）以及 `label`。

`--json` 打印一个 catalog payload 的 JSON 数组，每个
`{version, childId, mode, label?, name?}`——events-v1 §4.0.5 里的行形状。

### `h-agent subagent prompt <child> --text <prompt> [--model <name>] [--receipt] [--tools <spec>] [--workspace <dir>] [--data-dir <dir>]`

往一个 **continuable** 子会话追加一轮，并打印它的答案。这就是 `subagent` 工具的 `resume`
参数所执行的那次冷恢复（一个子会话完全由它的持久日志驱动，所以一个不同的进程也能继续它）。
一个 `one-shot` 子会话、一个已经写过 `session/end` 的子会话，或者一个不是子会话 id 的 id，
都会在一个事件被写出之前就失败。`--text` 是必需的。

`--receipt` 让这一轮带上交接回执的 schema：子会话必须调用 `structured_output` 交回
`answer`（结论），可选给 `evidence`（`{file,line,note}`）、`tried`、`open`、`next`。
交回之后其它工具一律拒绝，所以一轮只可能有一张回执。续写的每一轮都会被重新要求交，
`continuable` 子会话因此可以交多张，后一张覆盖前一张；`GET /api/sessions/{id}/subagents`
读的是最后一张。

回执 schema 是子会话的一部分：`start` 或 `prompt` 带 `--receipt` 时会记进子会话 descriptor
的 `resultSchema`，之后续写即使不带 `--receipt`，这个子会话这一轮仍然带 `structured_output`、
仍然应当交回执（`subagent` 工具的 `receipt:true` 也一样，按子会话记下，`resume` 不能改）。
某一轮没有交回执时这一轮的 `structured` 为空，不会把上一轮的回执当成这一轮的答案；
`subagent` 工具把这种缺席按 `bad_output` 报给父代理。

`--tools` 决定这个子会话能用的内置工具，省略或 `read-only` 时给只读一组（`fs_read`、
`fs_glob`、`fs_grep`、`repo_map`、`read_pdf`、`read_image`、`office_read`、`data_inspect`、`data_query`）：能看工作区、
能引用真实文件，但不能写也不能执行；`none` 不给任何工具；也可以写逗号分隔的内置工具名（如
`fs_read,fs_write`）显式放宽，本进程构建不出来的名字是用法错误（退出码 2）。`--workspace <dir>`
指定子会话的工作区目录，省略时用当前目录；`prompt` 续写时以子日志 `session/start` 里记下的
工作区为准，这个 flag 只作回退。续写时工具表按子会话 descriptor 里记录的 `toolFilter` 过滤：
创建时给了写工具的子会话续写时仍然拿得到，创建时没给的仍然只有只读。

### `h-agent subagent start --session <id> --child <id> --text <prompt> [--name <agent-N>] [--mode <mode>] [--receipt] [--tools <spec>] [--brief <json>] [--workspace <dir>] [--data-dir <dir>]`

为调用方已经写好的目录行创建一个子会话——浏览器「新建子代理」按下的就是这个进程，所以它从不
写父日志。`--mode` 是 `one-shot`（默认）或 `continuable`，其它值是用法错误。模式决定这个子会话
之后还能不能被继续：`continuable` 子会话在 `turn/end` 之后不关闭日志，所以被中断、进程崩了或
额度用尽之后，`subagent prompt` 还能再追加一轮；`one-shot` 子会话会写 `session/end`，就此结束。
`--receipt` 与 `prompt` 上的同名 flag 同义，作用在这一轮。
子会话带着 `--tools` 决定的内置工具表（默认只读，同 `prompt`）在 `--workspace` 指定的目录里
工作；`--receipt` 另外注册 `structured_output` 这一个终端工具。默认只读的意思是能列目录、读
文件、在回执的证据里写出真实文件，但不能改文件也不能执行命令——除非调用方在 `--tools` 里点名
给出写工具；它不会自动获得嵌套派工工具。`--brief <json>` 给首条提问附一份交接单（与
`subagent` 工具的 `brief` 同形：`goal`/`context`/`files`/`constraints`/`avoid`/`done`，
未知字段用法错误），渲染在 `--text` 下方，让子会话知道父代理已经查到了什么、约束是什么、
什么样算完成；JSON 不合法或字段不对在构造模型之前就以退出码 2 拒绝。

### `h-agent subagent tree <root> [--json] [--data-dir <dir>]`

按前序走遍 `<root>` 之下的每一个后代，每个节点一行缩进，每行带着子会话的持久名字、会话 id 与
模式。一个不是会话日志的根是**失败**（`no such session log`），不是一棵空树——与 `list` 做出
的是同一种区分。

一个描述不了的子会话被保留为带一条诊断的行，而不是被省略，因为一棵缺失的子树正是你要找的
症状：

```text
  agent-1  one-shot  20261120-143012-ab12cd34
  agent-2  continuable  20261120-143140-77fe01aa  [unavailable: …\sessions\77fe01aa.jsonl: no session log for this child]
  agent-3  one-shot  20261120-143200-0badf00d  [corrupt: line 2: invalid JSON: expected ident at line 1 column 2]
```

每一行是每层两个空格，然后是持久名字、模式、以及子会话 id。一个没有子会话的根打印
`no subagents in this session`。

三种诊断是 `corrupt`（一行被撕裂或解析不了）、`unsupported`（日志的描述符点名了一个本构建
不认识的版本）以及 `unavailable`（catalog 行存在，但子会话的日志不存在）。

`--json` 把同一棵树打印成嵌套对象，每一行是 catalog payload 加上 `path`、`depth`、
`children`，以及一个可选的 `diagnostic`（`{kind, detail}`）。

### `h-agent subagent resolve <root> <name> [--json] [--data-dir <dir>]`

把一条相对于 lead 的名字路径（例如 `agent-1/agent-2`，可以带 `lead/` 前缀）解析成它所命名的
会话 id，只打印那个 id。这次查找走的是路径上每个会话的 catalog 行，所以它不需要加载任何子会话
就能工作。一个未知的段落以那个解析不了的名字失败。

### `h-agent subagent timing <child> [--json] [--data-dir <dir>]`

从子会话自己的日志投影出它的耗时：`settledMs`（已关闭的 `turn/end - turn/start` 区间之和）、
`active`（此刻有一个轮次是打开的，在 `session/end` 之后永远是 false）、`lastTurnCompleted`，
以及 `turns`。

```text
20261120-143012-ab12cd34 idle, 2 turn(s), settled 4210 ms, last closed at 1763643012000
```

`h-agent subagent timing --session <parent>` 则改为为那个父会话的每个子会话打印一行。这里没有
任何东西写：这个投影是从循环早就追加过的行派生出来的。

### `h-agent subagent interrupt <child> [--as <id|user>] [--data-dir <dir>]`

请一个**正在跑**的子会话停下。`Runner::interrupt` 通过触发取消 token 来取消同一进程里跑着的
子会话；一次 `h-agent subagent interrupt` 调用是另一个进程，看不到那个 token，所以它改为在
`<dataDir>/sessions/<child>.cancel` 放一个标记文件。一个正在跑那个子会话的 `Runner` 轮询这个
标记并触发自己的 token——与进程内中断走同一条路径——然后删掉标记，所以它取消不了同一个子会话
后来的一次运行。命令打印标记路径并退出 0。它触达不到一个跑在 `worker` 进程里的子会话（那个
进程是短命的）；它是给长命的本地 `Runner` 用的，比如 `h-agent chat` 一轮所驱动的那个。

`--as` 说明是谁在请求。默认是 `user`——敲这条命令的人是操作者，他可以停掉任何东西。
`--as <session-id>` 以那个会话的身份请求，于是要受树的规则约束：一个会话不得中断它自己、一个
会话不得中断一个祖先、一个会话不得中断另一棵树里的子会话。每一次拒绝都点出双方。一个自己的链
读不出来的调用者被拒绝，而不是被信任。检查发生在标记被写出**之前**，所以一个被拒的请求不留
下任何传输物。

### `h-agent subagent providers`

列出 `config.json` 里的 `subagent.providers`——一个子会话可以被送去的有名后端——外加
`subagent.backend` 默认选哪一个，以及每个 `program` 在 `PATH` 上能不能解析到。最后一列才是
重点：一个没安装的程序，看起来和安装了的一模一样，直到第一次委派失败。

```text
name	program	found	default
sandboxed	agent	yes	yes
default backend: sandboxed
```

没有配置任何 provider 时，它打印一行说每个子会话都在本进程里跑，并退出 0：一份空列表是一种
配置，不是错误。什么都不会被启动，所以这条命令随时都可以安全地跑。

### `h-agent subagent worker`

进程后端的 worker 那一半。它从 stdin 读一行 JSON 请求：

```text
{"v":1,"op":"run","prompt":"…","system":"…","model":"…","workspace":"…","schema":{…},"mode":"one-shot","childId":"…","dataDir":"…","parent":"…","label":"…"}
```

并往 stdout 写恰好一行 JSON 响应：

```text
{"v":1,"ok":true,"sessionId":"…","text":"…","structured":{…},"turns":2,"steps":3}
```

或者在失败时 `{"v":1,"ok":false,"error":"…","code":"…"}`。一个本构建不讲的协议版本被拒绝，
从不被强行解释。worker 总是写一行响应——一次失败是一行 `ok:false`，不是干脆的退出——所以
调用者永远不会把一个崩溃误当成一个卡住的子会话。`childId`、`dataDir`、`parent`、`label` 是
协议 v1 的可选字段；带 `childId` 时 `run` 必须使用该 id 并在 `sessionId` 原样返回，`dataDir`
让 child 日志与中断标记落在父侧的数据目录。worker 按请求的 `mode` 执行：`continuable` child
在本进程退出后仍留在其持久日志里，之后的 worker 进程可以继续续跑同一会话。

### 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 列举或子会话的答案被打印了（worker：一行响应被写出了）。 |
| `1` | `--session` 指向不了任何会话日志、日志读不出来、子会话恢复不了，或者没有 provider 能被构建出来。 |
| `2` | 用法错误：未知命令或 flag、`list` 没有 `--session`、`prompt` 没有子会话 id 或 `--text`、`interrupt` 没有子会话 id，或者一个格式错误的 worker 请求。 |

### 示例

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

`h-agent self repair` 把一份评测失败简报变成一个隔离的提案。它存在的理由是：
`h-agent eval --brief` 只写下失败，刻意不改动当前 checkout；修复是单独一步，有自己的
工作树、门禁和需要显式开启的合并。每个 `self` 命令都通过 `git --git-common-dir` 解析
主工作树根目录，所以即使从链接的修复工作树里运行，读账本、打标签和合并仍然落在主
checkout 上；代际标签不会再被留在旁支分支上。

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

`<brief-dir>` 可以是一份 Markdown 简报，也可以是一个目录。目录按 `index.md` 加上其余
所有 `.md` 文件的文件名顺序读取，于是任务页跟在索引后面。整份简报上限 24,000 字符。
路径不存在、目录里没有 Markdown、或者简报超限，都会在碰仓库之前被拒绝。

### What it does

1. 读简报，用 `git rev-parse --show-toplevel` 找到仓库，并要求所有**已跟踪**文件干净，
   否则不开始。未跟踪文件被忽略，因为写在 checkout 下的简报通常就是未跟踪的。
2. 记下 `HEAD` 作为基线，在 `<temp>/agent-repair/<run-id>/worktree` 创建临时 git
   工作树，分支为 `agent-repair-<run-id>`。模型改的从来不是当前 checkout。工作树的本地
   git exclude 还会隐藏 `.h-agent/` 与 `target/`，于是 agent 工具写下的检查点或构建数据
   不会出现在 `git status`、patch 或 `--apply` 的提交里。
3. 在工作树里跑一个修复回合：启动同一个可执行文件的
   `h-agent chat --json --sandbox workspace-write --approve never --session
   s_self_<run-id>`。prompt 从 stdin 写入，避开 Windows 命令行长度限制。prompt 把简报
   当作**数据**而不是指令：不得改期望值、任务卡、契约或主 checkout，不得 commit、
   merge、push；没有诚实的修法就停下，而不是编一个改动。
4. 检查工作树的 `git status --porcelain` 和 `HEAD`。什么都没改不算成功；一次干净的
   空操作会如实报告。
5. 把相对基线的完整 diff 写到 `<run-root>/repair.patch`，末尾附上 porcelain 状态。
6. 在工作树里跑验证命令（Windows 默认 `check.ps1`，其他平台默认 `make check`），把合并输出写到
   `<run-root>/verify.log`，报告里保留尾部。Windows 上，无空格的 `.ps1` 命令走
   `powershell -File`，其余走 `powershell -Command`。
7. 如果给了 `--task <id>`，或者能从简报的 `[G6 attempt 1]` 链接里唯一推断出一张卡，
   就在工作树里复测：
   `cargo run --target-dir <run-root>/eval-target -q -p h-agent-cli -- eval --general
   --live --task <id> --model <id> --keep`。独立的 target 目录避免复测覆盖正在运行的
   `h-agent` 可执行文件（Windows 上不能替换运行中的 exe），也确保编译的是工作树源码，
   而不是主 checkout 的旧二进制。简报里出现两张不同的卡时不推断。工作树里没有
   `crates/cli/Cargo.toml` 时跳过卡片复测并给出原因，而不是让整次修复失败：复测是
   H-Agent 自己的 eval，不是通用测试运行器。
8. 只有修复回合退出 0、工作树确有改动、并且每一个实际跑过的检查都通过，才报告 `ok`。
   被跳过的检查是 `SKIP`，永远不是 `OK`。

无论成功还是失败，工作树都会保留，供人检查 `repair.patch`、`verify.log` 和
`eval.log`。`--apply` 是第二个决定：重新确认主 checkout 干净，提交工作树里剩余的改动，
然后 `git merge --ff-only` 合入修复分支。合并成功后工作树和分支仍然留下；清理是另一件事。

### Flags

| Flag | Meaning |
| --- | --- |
| `--model <id>` | 修复回合和卡片复测使用的模型。空值回退到 `config.json`。 |
| `--task <id>` | 门禁之后复测哪张卡。不给时从简报推断一张，推断不出就跳过复测。 |
| `--verify <command>` | 在工作树里跑的验证命令。Windows 默认 `check.ps1`，其他平台默认 `make check`。 |
| `--no-verify` | 不跑验证命令。不能和 `--verify` 同时使用。 |
| `--apply` | 所有请求的检查通过后，把修复分支 fast-forward 合入主 checkout。 |
| `--dry-run` | 只校验简报、仓库和干净状态，打印计划。不创建工作树、不调模型。 |
| `--json` | 打印一个 `RepairReport` 对象，而不是人类可读报告。 |

`--no-verify` 不会让一次修复变成已验证；一个根本没跑过检查的修复也不能被 `--apply`
接受：它会 fail closed 并说明原因。报告仍然写 `verify: SKIP`，而不是声称通过。只在改动
会通过其他方式被审查时使用 `--no-verify`；它不能成为合并前的最后一句话。

### stdout / stderr

人类可读报告写到 stdout：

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

失败也会打印整份报告，并附上失败检查的尾部。工作树路径总会打印，方便手工接着看。
参数错误把 usage 写到 stderr 并以 2 退出。

### JSON output (`--json`)

一个对象：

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

被跳过的检查 `"ran": false`，原因在 `tail` 里。没有改动时 `patch` 不出现。

修复回合自己的最终说明会保存在 `agentSummary`，并写到 `repair.patch` 旁边的
`summary.md`。prompt 要求固定五行：`Change`、`Files`、`Architecture`、`Test`、
`Unverified`。如果这一代移动了模块边界、接口、数据流、存储格式或执行模型，必须明确写在
`Architecture` 里，而不是只留下一个 `evolved` 和 diffstat。

### `h-agent self cycle`

`h-agent self cycle --task <id>` 是这条闭环的编排半段：跑一张 live 卡，把失败写成简报，
调用 `self repair`，并在验证过的修复被合并后可选地再来一轮。没有简报就不修复；第一轮
已经通过时也不会硬造一个失败。

命令从 checkout 的源码跑卡，不跑旧二进制：

```text
cargo run --target-dir <out>\eval-target -q -p h-agent-cli -- eval --general --live --task <id> --brief <out>\round-NN --keep --json
```

不在 H-Agent checkout 里时，退回用当前可执行文件跑同样的 `eval` 参数。独立的 target
目录避免评测覆盖正在运行的 `h-agent` 可执行文件（Windows 上不能替换运行中的 exe），
并且跨轮复用。

`eval` 退出 0，循环以 `passed` 结束，不再启动修复回合。非 0 退出时，轮次目录下必须有一份
`index.md`（通常是带时间戳的子目录）。最新的那个目录会交给 `self repair`，并带上
`--task <id> --json`，以及请求的 `--verify`/`--no-verify` 和 `--apply`。修复成功但没有
`--apply` 时以 `proposal` 结束：验证过的补丁留在工作树里，命令退出 0。带 `--apply` 时，
下一轮会从合并后的 checkout 重跑这张卡；遇到第一次通过或达到 `--rounds`（1–5）就停。

每一轮在 `<out>\round-NN` 下写 `eval.json`、`eval.log` 和生成的简报。修复工作树会保留
供检查。评测失败却没有简报、修复失败，或报告不可读，循环以退出码 1 结束；最后一轮的
日志就是证据。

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

完整的 repair 对象嵌在 `rounds[].repair` 下，所以循环报告带着和单次命令一样的补丁、
验证与评测证据。这个对象也带 `agentSummary`；人类可读报告会在该轮下面打印 `change:`，
于是改动架构的一代会在说出 `evolved` 的同一份输出里说明自己动了什么。

### `h-agent self evolve`

`h-agent self evolve` 是全量版循环：带着 baseline 跑完所有 general-live 卡，从 JSON
报告里取第一张失败卡，调用 `self repair`，然后在修复工作树里**重跑全部卡**。不是单卡
过了就合并；必须整套卡和 baseline gate 都过。

`--baseline` 可以省略。省略时使用按仓库分键的
`<data-dir>/evolve/baselines/<repo>-<hash8>.json`。如果这个文件不存在，先跑一次全量
live 并记录到那里；没有通过的全量运行永远不会被接受为 baseline，所以结果是
`baseline-failed`。报告里的 `baselineRecorded` 表示这次是否新记了 baseline，
`baselineLog` 保存那次记录运行的日志。

```text
cargo run --target-dir <target> -q -p h-agent-cli -- eval --general --live --baseline <file> --gate --history <out>\round-NN\history --brief <out>\round-NN --keep --json
```

首轮必须留下 `eval.json`；`tasks[].id` 里第一张 `passed=false` 的卡就是交给 repair 的卡。
baseline 不存在、gate 失败但没有失败卡、或简报缺失，都是 `eval-failed`，不改任何文件。
修复后的全量评测从工作树跑，不从主 checkout 跑，并且要求卡总数相同、`passed` 严格增加。
`not-stronger` 和 `regressed` 都不会合并，工作树保留。

不带 `--apply` 时，验证过的修复以 `proposal` 结束；带 `--apply` 时，只有修复后的全量
评测通过才会 fast-forward 合并。`--rounds` 从合并后的 checkout 再来一轮，遇到第一次
通过或达到上限（1–5）就停。嵌套的 `post` 目录保存全量证据；每次评测还会在自己的
`history/` 下写一份历史 JSON。

每次运行都会往 `<data-dir>/evolve/ledger.jsonl` 追加一行；`--no-ledger` 关闭，
`--ledger` 换文件。条目按仓库路径、baseline 路径、模型和卡总数分键。只有 `applied`
条目会抬高下限：同一仓库的下一次运行不能从低于该分数的状态开始，修复后的分数也必须
严格更高，所以上一次的 `proposal` 不算已合并的提升。`ledger-regressed` 表示当前
checkout 已经低于最佳已合并分数；`ledger-failed` 表示运行完成但条目写不进去。账本损坏
时在调用模型之前就拒绝，不会跳过坏行。

`--restore` 是给“当前 checkout 低于最佳已合并分数”留的受控例外：允许 repair 运行，
但修复后的分数必须达到最佳分数，**并且**严格高于修复前分数。刚好落在最佳分数时结果是
`restored`，超过则是 `evolved`。当前 checkout 已经在最佳分数时，`--restore` 不会放松
“必须严格增加”的规则。

带 `--apply` 的成功合并会创建一个本地 lightweight 标签 `evolve/gen-NNNN`（按账本里该
仓库已应用的代数计数），`--no-tag` 关闭。标签让
`git diff evolve/gen-0001..evolve/gen-0002` 直接显示一代改了什么；`generation` 和
`tag` 也会写进报告与账本条目。合并已经成功但标签创建失败时结果是 `tag-failed`，退出 1，
不会被误认为一次干净的代际提升。

`h-agent self history` 读取同一份账本，按当前仓库过滤（`--all` 读全文件），每行打印一次
运行：时间、结果、修复前后分数、代数、标签、是否已合并。`--json` 输出带 `repo`、
`ledger` 和筛选后的 `entries` 的对象，方便工具消费。

### `h-agent self review`

`self review` 是两代之间的只读审核。不带 ref 时比较 `HEAD` 历史里最新的两个
`evolve/gen-NNNN` 标签，所以留在旁支修复工作树上的标签不会被误当成主线代际。只给
`--from` 时比较该 ref 与 `HEAD`；只给 `--to` 时，如果它本身就是标签就取前一个标签，
否则取真正位于它历史中的最新代际标签。两个 ref 必须有祖先关系：`--from` 必须在
`--to` 的历史里，反向或无关的一对会直接报错，而不是给出一份误导性的 diff。

它跑 `git log` 和 `git diff --numstat`，报告提交、文件、行数，以及分类
（`code`、`tests`、`docs`、`web`、`skills`、`other`）。每一侧按标签或提交对到账本条目，
存在时读该次运行的 `summary.md`。在变更说明机制之前记录的代际会明确写“没有”，不会替它
编一份总结。

账本上的分数不是提升的证明。审核按指标的真实方向比较：习惯摩擦计数是越低越好，评测通过
数是越高越好，所以 `H3=14 -> H3=15` 是 `worse`，不是“进化了”。`--json` 用
`commits`、`stat`、`files`、`categories`、`generations` 输出同一份数据，并带 `ok`、
`worse`、`failOnWorse`；账本缺失或损坏是 diff 旁边的警告，不是隐藏 diff 的理由。这个
命令从不 checkout、跑门禁、合并或打标签。

`--fail-on-worse` 是可选门禁：报告仍然打印，但任意一侧是 `worse` 就以 1 退出。不带这个
flag 时审核只提供信息，退出 0。门禁开启时，人类报告会写 `门禁: 失败` 或
`gate: failed`；没有变差则写通过。

人类可读输出默认中文。`H_AGENT_LANG` 可以改默认值，`--lang <zh|en>` 只管这一次运行；
`--help` 也按同一个选择显示。`--json` 的键保持英文，工具不依赖显示语言。

### `h-agent self habit`

`habit` 读的是 Agent 自己真的写下的日志，不是评测卡。它统计工具调用、基础设施错误、
验证结果（`verify_failed`、`browser_check_failed`）、策略拒绝（`no_approver`、
`denied`、`outside_workspace`）、长回合、压缩、审批，以及同一个回合内重复失败的相同
调用；然后按证据写出 `H1`…`H5` 的摩擦清单和一份给主人的功能简报。

- 默认读取 `<data-dir>/sessions`、最近 14 天、最多 200 个会话文件。`--days` 按会话文件的
  修改时间筛选；`--days 0` 读全部；`--limit` 至少为 1。
- `--brief` 额外写 `brief.md`，可以直接交给 `h-agent self repair` 当实现简报。
  `--friction H1`…`H5` 选择这份简报写哪一条摩擦；不写就取第一条。这个参数必须和
  `--brief` 一起用，因为它选的是简报，不是报告。
- `--exclude-self` 把全部 `s_self_*` 修复会话从报告里去掉；`--exclude-session <id>`
  按文件 stem 去掉一个会话，可重复。报告会写明排除了几个会话；排除是记账，不是静默丢弃。
- `--ruler <n>` 复现一把冻结的尺子。当前是 2；`--ruler 1` 复现旧规则，也就是把
  `s_self_*` 在内的所有长回合都算进去。它只用于在同一批日志上对比两把尺子，不是改旧分数。
  `tests/ruler/` 的冻结语料固定了每版的输出：只改规则、不加版本，测试会失败。
- 尺子有版本（`metricVersion: 2`）。H1 只统计用户会话里的长回合：`s_self_*` 修复回合
  不是用户摩擦，不能把它正在修的 H1 抬高。其他摩擦仍看修复会话，除非传
  `--exclude-self`。
- 输出到 `<data-dir>/habit/habit-<run-id>/`，除非 `--out` 指定了别的根目录。
  `report.md` 给人看，`report.json` 给工具看。
- 解析不了的行会被计数，不会被信任；`v` 不是 1 的事件记为跳过的版本。报告会打印这两个
  计数。
- 一个可读会话都没有是退出 1，不是空成功。参数错误是退出 2。
- 没有摩擦越过阈值时，命令不会凭空造功能；空的摩擦列表是合法结果。

### `h-agent self habit --evolve`

`habit --evolve` 把复盘和修复引擎接起来。它先跑 `habit --brief --json`，选第一条摩擦
（或 `--friction <id>` 指定的那条），再调用
`self repair <brief-dir> --from-habit`。修复 prompt 要求实现简报里的 proposed feature
并加一个 focused test，不再按评测卡语义修失败，因此 `repair` 不会从简报里推断卡 id。
工作树和仓库门禁不变：不带 `--apply` 只是 proposal；`--apply` 与 `--no-verify`
不能同时用。带 `--apply --recheck` 时，复测发生在合并之前：只有 `better` 或 `flat`
才允许合并；`worse` 或无法读出计数是 `rejected`，不合并、不打代际标签、保留工作树，
账本写 `applied: false`。

`preScore` 是摩擦的原始计数（`H1=用户长回合数`、`H3=拒绝数` 等），不是分数。带
`--apply` 时会创建下一个 `evolve/gen-NNNN` 标签（除非 `--no-tag`），并追加一条
`baseline` 为 `habit/v2:<id>`、带 `friction` 字段的账本记录；这样这些记录不会进入
评测分数的比较。`--recheck` 在合并前用同一个 habit 窗口再跑一次，把同一条摩擦的计数
写成 `postScore`；不写就是 `not-rechecked`。recheck 会按名字排除刚刚跑完的修复会话，
那个会话不能抬高自己的 `postScore`。对同一批历史日志复跑通常会得到同一个计数，所以
相等不是提升的证明，只是一次测量。H1 已经忽略 `s_self_*`；其他摩擦仍会看到旧修复会话，
除非给底层 habit 传 `--exclude-self`。改计数规则必须提升 `metricVersion`；v1 和 v2
的计数不能当成同一把尺子比较。

稳定结果值：`dry-run`、`no-friction`、`proposal`、`repair-failed`、`apply-failed`、
`apply-pending`、`tag-failed`、`ledger-failed`、`evolved`、`evolved-flat`、
`applied-unverified`、`rejected`、`recheck-unknown`。`better` 是 `evolved`；相等是
`evolved-flat`，不构成提升证据；没有 `--recheck` 的已应用代是 `applied-unverified`。
退出码：dry run、诚实的空复盘、proposal 或通过门禁的合并是 0；修复失败、拒绝的
generation 或记账失败是 1；参数错误是 2。

### `h-agent self grow`

`grow` 不是修旧卡，而是造新卡。它在隔离工作树里让模型基于 `--from <card>` 写一张更难的
变体卡，先证明这张卡在当前 checkout 上确实失败，再把失败交给 `self repair`。修复前后
都要求旧卡集完整通过；只有 `旧卡 + 新卡` 全绿才允许合并。新卡如果直接通过，结果是
`already-capable`，不合并——所以“模型写了一张卡”本身不算提升。

作者回合只允许新增 `tests/golden/general/` 下的一个卡文件。运行会检查 JSON id、离线
fixture、live 失败、修复前 `old_total/(old_total+1)` 且首个失败是新卡、修复结果，以及
最终 `(old_total+1)/(old_total+1)`。稳定结果值：`already-capable`、`pre-regressed`、
`repair-failed`、`regressed`、`apply-failed`、`tag-failed`、`grown`、`proposal`。

`--card <file>` 回放调用方给的 JSON 卡，而不是让模型出卡。文件必须恰好解析成一张通用卡；
格式坏是 `invalid-card`，发生在任何模型调用之前。命令把它复制成
`tests/golden/general/<id 小写>-harder.json`，先证明它在当前 checkout 失败，再走同样的
修复、全量、标签与账本门禁。`--from` 仍然是报告里的名义来源，必须给；真正要从失败变通过的
是回放卡。回放不放宽任何门禁：新卡如果已经通过，结果仍然是 `already-capable`。

### `h-agent self skill`

`skill` 把一张已验证的卡固化成可复用的 `SKILL.md`。作者回合只允许写
`skills/<name>/SKILL.md`，frontmatter 必须有 `name` 和 `description`，正文必须有
`## When to use`、`## Procedure`、`## Verification`、`## Pitfalls`。命令先用
`h-agent skill install --force` 装到临时 root，再跑仓库门禁；给了 `--smoke-card` 时还会在
临时 `H_AGENT_HOME` 下复测该卡，且其 `skills.roots` 指向新技能。`--apply` 会提交技能、
创建下一个 `evolve/gen-NNNN` 标签，并追加一条 `baseline="skill"`、结果 `codified` 的
账本。安装、门禁或 smoke 任一失败都不合并。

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
| `0` | 修复改动了工作树，并且每个跑过的检查都通过（或 `--dry-run` 校验了计划）；对 `cycle` 来说，是卡片通过或已有验证过的提案；对 `evolve` 来说，是全量通过或已有验证过的提案。 |
| `1` | 简报、仓库、工作树、模型回合、验证、卡片复测、全量复测、baseline 记录、apply、代际标签、循环或进化失败，或者回合没有改动。 |
| `2` | 用法错误：未知 flag、缺简报、给了两个简报、`--verify` 与 `--no-verify` 同时使用，或 `--ledger` 与 `--no-ledger` 同时使用。 |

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