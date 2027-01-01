---
dir: crates/cli
layer: L3
role: the agent binary: argument parsing, chat/web/daemon/doctor/index/session/trace/eval/verify/pr/goal/schedule/job/plugin/expert/team/market/auth/mcp, usage, version
public: [run, reorder_flags, command_after_flags, VERSION, COMMIT, USAGE, EXIT_OK, EXIT_FAILURE, EXIT_USAGE]
may_import: [h-agent-core, h-agent-exec, h-agent-config, h-agent-context, h-agent-sandbox, h-agent-llm, h-agent-session, h-agent-agent, h-agent-tool, h-agent-server, h-agent-protocol, h-agent-store, h-agent-mcp, h-agent-skill, h-agent-subagent, h-agent-net, h-agent-goal, h-agent-schedule, h-agent-market, h-agent-plugin, h-agent-experts, h-agent-team, h-agent-workbench, h-agent-runtime]
must_not: []
gate: make arch
---

# h-agent-cli

## 做什么

`h-agent-cli` 提供 `h-agent` 可执行文件。它把参数解析、帮助文本、版本快路径、`chat`/`web`/`doctor`/
`index`/`session`/`trace`/`eval`/`verify`/`pr` 集中在一个可测试的 `run(args, stdout, stderr)` 入口里，`main.rs` 只负责
取进程参数和设置退出码。`--version` 不读取配置：配置文件损坏时版本仍必须可用。`chat` 在 stdout 只
输出回答，诊断走 stderr；流式输出在步号变化时插入换行（Go D2 修复）。`web` 在 loopback 起本地
HTTP/WS 服务并把带 token 的 URL 打到 stderr；所有日志追加由 server 拥有，runner 只跑模型循环并通过
轮询日志回答审批。`doctor` 按固定顺序执行十项只读检查，无法执行的检查报告 `SKIP`，从不伪装成 `OK`。
`index` 只读地查询 SQLite 索引（缺索引时报错并指向 `--rebuild`，绝不静默建空索引）；`session fork` 在指定 seq 处开一条新会话。
`verify` 会按仓库清单主动启动进程：它读 `verify.test|lint|build`，逐条走 `shell` 的
危险检查与沙箱，不审批也不升级；清单缺失或某段为空都退 `1`，因为"没得跑"不是"已验证"。
`chat`/`web`/`verify` 的 `--ssh <target> --ssh-workspace <dir>` 只把 `shell` 命令交给
OpenSSH（`full-access` 才接受，远端账号就是边界）；`--ssh-port`/`--ssh-identity` 可显式指定
端口与身份文件，否则沿用 `~/.ssh/config`。默认模式下文件工具、`worktree` 与会话日志仍在本机，所以远端
目录必须是一棵双方都可写的活的共享树（共享挂载或正在运行的双向同步；一次性 clone 不算），启动时（`verify --dry-run` 除外）会在两边 `.h-agent` 各写一个标记并互相读回，不一致或只读就退 `1`。
`h-agent chat --ssh-fs` 与 `h-agent web --ssh-fs` 是另一个模式：`chat` 把
`fs_read`/`fs_write`/`fs_edit`/`fs_glob`/`fs_grep` 整套换成远端后端，并把 `read_image`、
`read_media`、`environment`、`present`、`worktree` 换成远端实现，直接操作 `--ssh-workspace`，不要求共享树；`web` 还把
文件树、打开/保存/还原、diff、搜索与终端接到同一棵远端树。远端 `read_media` 复用同一套容器解析，读文件头尾，
`attach` 可把 ≤8 MiB 整文件变成 audio/video part；远端不跑 ffmpeg/ASR，所以 `frames`/`transcript` 会明确拒绝。
远端模式下本地 `fs_*`、`read_image`、`read_media`、`read_pdf`、`environment`、`present` 不注册，`browser_check` 也不注册（它需要本机浏览器并写本地截图）；远端
`worktree` 的 checkout 要用 `shell` 进入，因为 `fs_*` 的活动根仍是远端工作区；`shell` 兜底。`h-agent verify --remote-check --ssh … --ssh-workspace …` 可以只跑
共享树探测并退出，不读 environment 清单。默认远端 shell 不是 remote sandbox；`--ssh-fs` 代理五个
文本文件工具、远端图片/环境/产物读者与浏览器文件面，不承诺远端写限制。边界见 ADR-0006 与
ADR-0007。
`pr` 默认只读一份会话日志、git status/stat（可选 unified diff）和可选的 `verify` 结果，
渲染成一份 PR 草稿：不建分支、不 commit、不调 GitHub，`--verify` 是默认路径上唯一会启动
进程的旗标。`pr --verify` 也接受同一组 `--ssh*` 旗标，把验证命令送到远端，并在草稿的
`verify.remote` 里记录目标。`--publish` 是显式写入路径：要求干净工作树和显式 `--base <branch>`，在 `HEAD`
处创建/校验 `--branch`，`git push --set-upstream`（不 commit、不 force）后调用 GitHub REST
创建 PR；token 只从环境或 `H_AGENT_CREDENTIALS` 读，绝不打印；HTTPS remote 的 push 也用它
（子进程的 Git `http.extraheader`，不进 argv），SSH/本地 remote 走自己的传输。推送成功而
API 失败时，分支仍在远端，报告的 `pushed` 与 `error` 不互相掩盖。`--json` 给稳定对象，
Markdown 在 `markdown` 字段里。

## 目录

`src/` 根只放 `lib.rs`、`main.rs`，以及按目录组织的 `habit/`、`self_cmd/`（模块名仍为 `selfcmd`）。功能模块按用户能叫出的命令分目录；模块文件名统一用 snake_case（如 `config_cmd.rs`、`session_cmd.rs`），`lib.rs` 是唯一的模块清单，`#[path]` 只负责把文件映射到功能目录，模块路径仍是 `crate::chat` 这类平面名字，外部 `h_agent_cli::evalcmd` 等路径不用改。

| 目录 | 负责什么 |
| --- | --- |
| `src/chat/` | `chat`、`session`、`trace`、常驻队列、项目指令和旧会话导入 |
| `src/memory/` | 记忆检索、prompt 注入、记忆工具和 `memory` 命令 |
| `src/knowledge/` | 项目知识索引的模型工具 `knowledge_search`（工作区文档、技能说明、历史会话，带出处；检索实现在 `h-agent-server::knowledge_index`） |
| `src/office/` | `h-agent office` 命令、LibreOffice 探针，以及外部 `office_render`/`office_recalculate` 工具；原生 OOXML 读写层与 `office_read`/`office_write`/`office_edit`/`office_merge`/`office_split` 已下沉 `h-agent-tool` 的 `builtin::office` |
| `src/collaboration/` | Team、子代理、专家和它们的进程句柄 |
| `src/market/` | 插件、技能、市场、MCP server 与 MCP OAuth |
| `src/admin/` | doctor、index、provider、grants、capabilities、telemetry |
| `src/delivery/` | verify 报告、PR 草稿、GitHub 凭据与发布 |
| `src/eval/` | 确定性 eval、通用 eval、cache probe 与 cache 策略 |
| `src/remote/` | SSH shell、远端文件面、终端和 sandbox 桥 |
| `src/goal/` | 目标、目标围栏、后台 job 与定时任务 |
| `src/shared/` | 跨命令附件、context wire、flag、positional 与 data dir / --root 解析 |
| `src/auth/` | OAuth 登录与 token 解析 |
| `src/workspace/` | 能力包解析与 workbench 切换 |
| `src/web/` | `h-agent web` 浏览器服务命令，以及 `daemon` 的宿主生命周期 |
| `src/habit/` | 从真实会话里收集摩擦的 `habit` 命令 |
| `src/self_cmd/` | `self` 自我进化命令组（`mod.rs` 为入口，模块名仍为 `selfcmd`） |

新增文件先选功能目录，再在 `lib.rs` 里加一条 `#[path = "<dir>/<file>.rs"]`；不要重新把 `.rs` 放回 `src/` 根。测试跟着源文件放在同一个文件里，集成测试仍在 `crates/cli/tests/`。

## 公开面

- `run(&[String], &mut dyn Write, &mut dyn Write) -> i32`：完整 CLI 分派；返回 0/1/2 退出码。
- `reorder_flags(&[String], &[&str]) -> Vec<String>`：把 flag 移到位置参数之前，供
  `chat`/`index`/`session` 共用；`--` 之后的词保持位置参数顺序。
- `VERSION`, `COMMIT`, `USAGE`：版本串与冻结契约文本。
- `write_json`, `one_line`, `wants_help`, `default_data_dir`, `new_session_id`, `civil_from_epoch`,
  `epoch_stamp`：子命令共用的输出、时间与会话 id 助手（三处命令各写一份就会漂移）。
- `doctor` 子模块：`Report`/`Check` 的文本表格和稳定 JSON（`rustVersion` 键）。
- `chat` 子模块：`h-agent chat [flags] [prompt]` 单轮运行，流式 stdout、诊断 stderr、JSON 报告；
  `is_prompt_invocation` 供裸 prompt 简写分派。`--continue` 从日志的 `session/start.workspace`
  找本工作区最新会话；`--cache-friendly` 跳过压缩并在发送前报告系统/工具指纹漂移（不选会话）。
  `RecordingApprover` 在审批前写 `approval/request`、
  在真实回答后写 `approval/decision`（失败用 `cancelled`/`timeout`/`error`，绝不用审批人名字）。
- `web` 子模块：`h-agent web [flags]` 在 loopback 起浏览器 UI；server 拥有事件追加，runner 用
  `DecisionWatcher` 轮询浏览器回答。
- `wiring` 子模块：实际装配在 `h-agent-runtime`；CLI re-export 它，`h-agent chat` 与 `h-agent web`
  只负责传入配置、provider、approver、`HostMcpAuth`、`MemoryTool` 与 `KnowledgeTool`。registry、策略和外部桥
  （MCP 服务器、技能、子代理、插件、专家、团队）仍由一个地方组装，所以两个面不会对
  "哪些工具存在"各说各话。
  子代理工具外面套了一层 `ExpertAwareSubagent`：`persona` 命中专家名册时自动补专家 brief 并
  把 `tools` 收窄为专家允许集，显式工具列表只能继续收窄，不能绕过名册。`team` 工具同样套了
  `ExpertAwareTeam`：成员 `expert` 会展开成 brief + 工具集 + persona，`SubagentWorkers` 再把
  工具集变成子 runner 的 `CallContext.tool_filter`。`expert` 字段只在名册存在、包装器装上时
  才出现在 schema 里；没有名册的普通 `team` 不广告一个自己会忽略的字段。
  MCP 服务器声明 `resources.subscribe` 或任一 `listChanged` 时，`wiring` 注册
  `mcp__<server>__changes`：`poll` 取走有界通知队列，`subscribe`/`unsubscribe` 只在能力已声明时
  发请求。服务器声明任一 `listChanged` 时另注册 `mcp__<server>__refresh`，它只重读服务器
  声明过 `listChanged` 的列表：工具、资源、提示词各自
  独立更新 registry（新增/撤下的工具与已有工具的 spec 都跟着变），资源/提示词桥工具也会按
  最新列表重建或移除，枚举与描述从下一次模型请求起生效；没声明的面仍固定在启动时。策略用
  `OverlayPolicy`，桥规则可追加而不用重建 `Arc<dyn Policy>`。`skill` 是只读技能根，三种沙箱
  模式都 `allow`；`subagent` 与 `team` 一样，每次调用都要 `ask`，因为 child 是另一次模型调用。
  `BuildOptions.remote_fs` 为 `Some` 时 registry 里是远端五个 `fs_*`；`h-agent web` 也把同一个
  值交给 `ServerOptions.workspace_backend`，所以文件面板与模型工具不会各看一棵树。
- `indexcmd`/`sessioncmd`/`tracecmd`/`evalcmd`/`verifycmd`/`prcmd`：子命令的 `run` 与它们的 `USAGE`；
  `evalcmd` 的脚本化 provider 驱动真实 agent/session/tool 路径，不调模型也不访问网络；
  `verifycmd` 读仓库清单并把每条命令交给同一个 `ShellTool`，因此沙箱与危险检查不会被绕过；
  `prcmd` 用 `tracecmd` 的只读日志读取器，git 查询带 `--no-optional-locks`，`--verify` 直接调用
  `verifycmd::run`，不另造一套验证路径。
- `browser` 模块：`h-agent auth browser login|list|logout`。`login <url>` 用独立持久 profile 打开可见 Chromium，人工登录按 Enter 后由 `browser_helper.mjs --login` 经 CDP 导出 cookie，`web_auth` 校验并原子写入 `<dataDir>/web-auth/<name>.json`（Unix `0600`）；`list` 只输出元数据、`logout` 同时删除 cookie 文件与浏览器目录，所有输出都不含 cookie 值；`web_fetch`/`research` 以 `auth` 参数按域/path/secure/过期时间匹配发送 cookie，与显式 `Cookie` 头互斥。
- `oauth` 模块：`h-agent auth login|status|logout`。设备码（RFC 8628）与回环授权码 +
  PKCE 两条流都由 `oauth` 配置驱动；`oauth.preset` 可填订阅目录里的任意 id。当前目录
  （`crates/config/src/subscription/mod.rs`）包含 Anthropic、OpenAI Codex、Kimi、xAI、
  OpenRouter、GitHub Copilot、WorkBuddy、GLM Coding Plan、MiniMax Code，以及 RelayOne、
  OpenCode Zen、Claude API、Cline Pass、Command Code、OpenDesign、Qwen Token Plan、
  阿里云/腾讯/小米/火山/千帆/LongCat/OpenCode Go/Ollama/Step 的 API-key 线路。
  不给预置时也不强制厂商 id。
  Anthropic 的 `--manual-code` 用远程 copy-code 回调并从 stdin 读 `code#state`。
  GitHub Copilot 先跑 GitHub 设备码，再用 GitHub token 换短期 Copilot token；后者
  的 `proxy-ep` 决定动态 API host。WorkBuddy 用浏览器 state/poll 登录，token 文件
  额外保存 `domain`/`backend`，刷新走插件端点；聊天请求带 CodeBuddy 身份头。
  GLM Coding Plan 走 ZCode 的 `oauth/cli/init` + `poll/{flow_id}`，再把 OAuth token
  在业务面换成一个 `agent-glm-coding-plan` key；MiniMax Code 走带 PKCE 的设备码。
  `-key`/`-key-intl` 是 GLM 的手动 key 版本，给不想开浏览器的操作者。
  API-key 线路在登录时把 `H_AGENT_API_KEY` 存进 token 文件。token 原子写入
  `<dataDir>/oauth.json`（Unix `0600`，Windows 当前用户 DPAPI 加密），access token 在
  每次 LLM 请求前按需刷新；同一进程内用互斥锁、跨进程用 `<token>.lock` 文件锁串行化，
  避免并发请求用同一个旧 refresh token 各刷一次。
  `h_agent_llm::Options.api_key_provider` 是这条刷新路径的接缝，避免长命 `h-agent web` 钉住
  一个过期 token；`system_prefix`/`extra_headers` 承载 Claude Code 订阅端点的身份头，
  `Api::Codex` 承载 ChatGPT 后端的 `store:false` 与 `chatgpt-account-id`。
- `mcp_oauth` 模块：`h-agent mcp login|status|logout`。只给 HTTP MCP 服务器用，配置在
  `mcp.servers[].oauth`；`{}` 表示按 RFC 9728/RFC 8414 发现端点，well-known 没有给出
  authorization server 时，未认证请求的 `401` + `WWW-Authenticate: Bearer
  resource_metadata="..."` 是第二发现面；没有 `clientId` 时走 RFC 7591 动态注册，授权码流
  用回环回调 + PKCE S256，`--manual` 则从 stdin 读完整 redirect URL 供远程 shell 使用。
  token 写入 `<dataDir>/mcp-oauth/<server>.json`（Unix `0600`，Windows DPAPI），过期前用
  refresh token 换新；`wiring` 把 access token 作为 `Authorization: Bearer` 注入 MCP HTTP
  请求，token 从不进入 config.json，`mcp status` 也不打印它。刷新与登录用 `<token>.lock`
  串行化：非阻塞轮询 30 秒仍拿不到锁就报错，不会无限等；错误保留 `.lock`，因为另一个进程
  可能仍持有它。发现失败或没有 token 时该服务器
  被跳过并在 notes 里说明，不会静默变成匿名请求。
- `remote` 模块：只做 `--ssh`/`--ssh-workspace`/`--ssh-port`/`--ssh-identity` 的共同解析与安全判定  （目标和目录必须同时给、端口在 `1..65535`、只接受 `full-access`），以及两种启动探测
  （`check_shared_workspace` / `check_remote_workspace`），然后把
  `h_agent_tool::RemoteShell` 交给 wiring；远端认证和 host key 留给 OpenSSH 的 `~/.ssh/config`
  与 known_hosts。`h-agent chat --ssh-fs` 把同一个 `RemoteShell` 交给 `wiring` 的 `remote_fs`，
  所以五个文件工具、远端 `read_image`/`environment`/`present` 与 `shell` 使用同一条已验证的
  SSH 连接参数；`h-agent web --ssh-fs` 还用 `remote_workspace::remote_backend` 把它包成
  `WorkspaceBackend` 交给 server，附件历史钩子在远端模式下也按同一组参数重读图片。
- `capabilities` 模块：`report(&Config, &Facts) -> h_agent_server::Report` 把"这个进程此刻能提供
  什么"整理成一份只读快照，供 `GET /api/control/capabilities.ts` 与浏览器面板使用。它只发现、不启动：
  插件走 `Host::discover`，名册与 market 走磁盘扫描，MCP 与技能读配置。做不出结论的项落一行
  诊断而不是让整个报告失败——报告缺席比报告说"没配置"更误导人。
- `attachments` 模块：`parts_hook(&Path)` 把日志里的附件引用读成 `ContentPart`，让
  image/audio/video 进模型请求（`file`/`diff` 仍是引用）；读不到主体就跳过（少给一个附件不算
  失败），日志里始终只有引用。
- `context_tools` 模块：已迁到 `h-agent-runtime`，CLI re-export；`compress`/`decompress`/`search_context`
  三个工具与 `hidden_hook(&Path)` 的语义不变。它们**从不写日志**——`compress` 只把要追加的
  payload 放进 `result.meta.contextBlock`，由循环写入，因为日志只有一个写者；`hidden_hook`
  每轮读一次块区间，下一轮请求就少付那部分 token。放在 runtime 而不是 `h-agent-context` 里，
  是因为它需要同时看会话、工具与循环，而这些依赖在 L3 才能合法汇合。

## 依赖与边界

可依赖所有更低层 crate：`h-agent-core`、`h-agent-config`、`h-agent-sandbox`、`h-agent-llm`、
`h-agent-session`、`h-agent-agent`、`h-agent-tool`、`h-agent-server`、`h-agent-protocol`，以及能力层的
`h-agent-store`、`h-agent-mcp`、`h-agent-skill`、`h-agent-subagent`、`h-agent-net`、
`h-agent-goal`、`h-agent-schedule`、`h-agent-market`、`h-agent-plugin`、`h-agent-experts`、`h-agent-team`。
`ctrlc = "3.4"`
用于 `h-agent web` 的优雅关停与第二次 Ctrl+C 退出 130（离线缓存已有，避免手写平台信号代码）。
不得被其他 crate 导入（`main.rs` 是唯一入口），也不得把 clap 之类的解析器或 async 运行时带进来——
参数解析是手写的，与 Go 版保持一致。

## 不要做

- 不要在 `--version` 路径上读取配置；快路径必须保持快且可用。
- 不要在 `doctor` 里写系统状态；唯一允许的写是数据目录里的临时探针，且必须删除。
- 不要增删 `help` 的二十二条契约文本：`USAGE` 必须与 `docs/contracts/cli.md` §2.2 逐字节一致。
- 不要在库代码里对 I/O 或解析结果使用 `unwrap()`/`expect()`（`#[cfg(test)]` 内允许）。
- 不要在 `index` 里顺手 `Store::open` 一个不存在的索引：那会把"打错路径"变成"看起来是空的项目"。
- 不要在 `session fork` 时创建空的 sessions 目录：父日志不存在时创建它，只会掩盖打错的 id。