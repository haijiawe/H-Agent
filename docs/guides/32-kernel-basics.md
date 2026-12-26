# 内核基础功能清单

这篇文档回答一个问题：**这棵树的 agent 内核到底提供哪些基础功能，各自由谁负责。**

它按能力域列，不按 crate 列表列。一个功能跨多个 crate 时，先写事实归属，再写装配位置。
界面、HTTP/WS 路由、CLI 文案和桌面壳不算内核基础；它们消费下面这些能力，见文末的边界表。

## 完整运行时全景

先给完整范围：这棵树的运行时不是只有一条最小调用链，它由四层组成；内核基础能力集中在前三层和宿主的 `h-agent-runtime` / `h-agent-kernel`，`h-agent-server` / `h-agent-cli` 是随仓库交付的宿主接口。下面第 1–8 节按能力域展开。

| 层 | 组成 | 在内核里负责什么 |
| --- | --- | --- |
| 契约基础层 | `h-agent-core`、`h-agent-config` | 事件信封与错误模型、配置与默认值 |
| 平台能力层 | `h-agent-exec`、`h-agent-sandbox`、`h-agent-mcp`、`h-agent-skill`、`h-agent-net`、`h-agent-experts`、`h-agent-workbench` | 进程与沙箱、外部能力接入（MCP/技能/工作台/专家）、网络 |
| 核心运行时层 | `h-agent-session`、`h-agent-llm`、`h-agent-tool`、`h-agent-protocol`、`h-agent-agent`、`h-agent-store`、`h-agent-subagent`、`h-agent-goal`、`h-agent-schedule`、`h-agent-market`、`h-agent-plugin`、`h-agent-team`、`h-agent-run`、`h-agent-context` | 日志与投影、模型协议、工具与安全、回合循环、索引存储、子代理、目标、调度、团队、上下文与扩展 |
| 宿主装配与接口层 | `h-agent-runtime`、`h-agent-kernel`、`h-agent-server`、`h-agent-cli` | 把能力装配成可运行宿主、稳定门面，以及 HTTP/WS 与命令行接口 |

一次嵌入最少只需要五个部件就能跑起来：**事件日志**（`Store` / `EventLog`）→ **模型 Provider**（`Provider` / `Stream`）→ **回合循环**（`Agent::run`）→ **工具执行面**（`ToolRunner` + `Executor`）→ **宿主装配**（`Runtime` / `Host`）。这是最短嵌入路径，不是内核的全部；其余能力（压缩、子代理、团队、目标、计划模式、扩展与多宿主接口）都在后面逐项列出。

## 1. 事件日志与会话存储

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 事件信封与契约 | 统一事件 id、时间、会话、turn/step、payload；未知事件类型按数据跳过并计数，未知版本拒绝文件 | `crates/core` |
| 只追加 JSONL 日志 | 每个会话一份 `<dataDir>/sessions/<id>.jsonl`，追加写入，重启可完整重放 | `crates/session` |
| 写盘语义检查点 | 每步开始、模型请求发出前、工具组执行前各做一次日志 `sync`；失败即 fail-closed：不发请求、不启动工具，并为配对写出 `tool_not_started` 结果 | `crates/agent` |
| 标题刷新与版本 | `session/titled` 带单调 `revision` 防止慢刷新覆盖新标题，改名胜出；`session.titleRefresh` 每回合按全部人类提示词重写，支持手动重新生成 | `crates/session`、`crates/agent` |
| 完整历史投影（Session Snapshot） | 从事件流恢复完整 transcript（消息、工具调用、审批、压缩摘要）与会话元数据；`SessionMeta` 统一折叠标题、模型、工作台、沙箱、计划模式等会话级字段 | `crates/session` |
| 投影注册表（`ProjectionRegistry`） | 一个事件只分发一次给多个独立投影单元；每个单元记录 `observedSeq` 跳过重复并收到 `on_duplicate` 通知，单单元失败隔离并记入 `ProjectionStats`，`TurnState`/审批/usage/计划折叠/`SessionMeta` 已接入 | `crates/session`（`history/registry.rs`） |
| 压缩与裁剪 | 上下文压缩块、请求级工具结果修剪（`PruneOptions`），并保留原始事件不变 | `crates/session`、`crates/context` |
| Fork 与续接 | 从已有会话分叉出子会话，继承必要历史并保留父摘要边界 | `crates/session`、`crates/subagent` |
| 跨进程会话所有权 | `SessionLease` 保证同一会话不被多个写入者同时持有 | `crates/session` |
| 日志迁移与升级 | `MIGRATIONS`、`migrate_file` / `migrate_value`，旧版本日志按链升级：独占写者锁、副本校验、原版本备份、切换前重检 | `crates/session` |
| SQLite 索引与检索 | 从事件日志建可查询索引，提供搜索而不替代日志真相 | `crates/store` |

**事实规则：** 关于会话的每个事实都必须能在日志里找到；日志是唯一真相，投影、索引和内存状态都不是第二份真相。

## 2. 回合循环与执行控制

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 一轮执行 | `Agent::run` 驱动 user 回合：投影历史、组装请求、发事件、收集结果 | `crates/agent`（`src/loop/`） |
| 流式输出 | 文本、推理、工具调用参数按 delta 聚合；`on_text` / `on_delta` / `on_reasoning` 提供给宿主 | `crates/agent`、`crates/llm` |
| 重试与步数上限 | 首个文本片段前按策略重试 provider 失败，受 `max_steps` / `max_retries` 限制 | `crates/agent` |
| 取消 | `Cancel` / `Cause` 在流边界和工具边界轮询，取消时仍写 `turn/end` 并收口工具调用配对 | `crates/agent`、`crates/exec` |
| 工具调用配对 | 每次 `tool/call` 必须有 `tool/result`；拒绝、跳过、取消和未执行也要落结果，避免孤儿 | `crates/agent` |
| 重复调用防护 | 同一工具同一参数按次数提示/拒跑，计数从日志可重放 | `crates/agent`（`repeat`） |
| Steering 与常驻唤醒 | 步间 steering、持久 inbox、`followup` / `steer` / `inject` 以及自然收尾前继续轮次的机制 | `crates/agent` |
| 消费投影 | `ConsumedWork` / `TurnWork` 折叠哪些输入被认领、消费、取消或空转完成 | `crates/agent`（`events/consumed.rs`） |
| 计划模式 | 只读白名单 + `PLAN_BRIEF` + 循环自处理的 `exit_plan_mode` 审批；批准后同回合解锁写工具，无审核器 fail closed | `crates/agent`、`crates/runtime` |
| 多步进度提示 | `context.progressUpdates`（默认开）在带工具的回合系统提示里加入 `PROGRESS_RULE`：开工前与自然检查点调用 `progress` 工具给 1–2 句进展；无工具对话回合不注入 | `crates/cli/src/memory/memory_prompt.rs`、`crates/config` |
| 模型选择与切换 | 常驻会话可在步内选择 provider/model/reasoning 参数并写回日志 | `crates/agent` |

## 3. 模型接入与上下文预算

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| Provider 契约 | `Provider`、`Request`、`Message`、`Stream`、`Delta`、`ToolSpec` 等稳定接口 | `crates/llm`（`contract/`） |
| 具体模型协议 | OpenAI 兼容、Anthropic、SSE 解析、流式路由与错误分类 | `crates/llm`（`providers/`、`routing/`） |
| 上下文预算 | token/字节估算、触发压缩阈值、上下文压力提示 | `crates/agent`、`crates/context` |
| 压缩与修剪 | 生成压缩块、裁剪旧工具结果、按缓存策略决定是否允许改写历史前缀 | `crates/context`（`compression/`、`prune/`、`ledger/`） |
| 提示上下文来源 | 时钟、`@path` 文件引用、`session://` 引用，按上限读取并把缺失/越界写成拒绝原因 | `crates/context`、`crates/agent` |
| 前缀缓存策略 | `CachePolicy` / `CacheMode` / `CacheScope`，未知能力默认拒绝历史改写 | `crates/llm`、`crates/agent` |

## 4. 工具系统与安全

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 工具注册与目录 | `Registry`、`Tool`、`ToolSpec` 描述与执行入口 | `crates/tool`（`boundary/`、`execution/`） |
| 内置工具 | 文件读写/搜索、Shell、网络读取、图片/PDF、present、worktree、LSP、浏览器会话等 | `crates/tool`（`builtin/`） |
| 策略与审批 | `Policy` / `Rule` / `Approver` / `ApprovalRequest`，危险调用先策略后审批 | `crates/tool`（`safety/`、`execution/`） |
| 追问通道 | `Asker` / `ask_user`，复用 `approval/request` 与 `approval/decision` 链路；`waitMs` 超时后返回待答并保留可回答状态，迟到回答作为新用户消息到达 | `crates/tool` |
| 工具输出预算与落盘 | 超过 `tools.spillBytes`（默认 32 KiB，0 关闭）的输出写到工作区 `.h-agent/spill/`，回复只留头尾等分预算的预览（`tools.spillPreviewBytes`，默认 4 KiB，Unicode 安全），meta 带 `spillPath`/`spillBytes`/`spillPreviewBytes` | `crates/tool`（`execution/executor.rs`）、`crates/config` |
| Shell 可信环境 | 注入 `H_AGENT_SHELL=1`、`H_AGENT_WORKSPACE`、`H_AGENT_HOME`、`H_AGENT_SESSION_ID` 并走最小环境变量集合 | `crates/tool`、`crates/exec` |
| 批量与脚本调用 | `batch`、`run_script`（PTC，进程内 QuickJS），并在 hook 共存时 fail closed | `crates/tool`（`execution/`、`ptc/`） |
| 进程与沙箱 | 起进程、杀进程树、超时、PTY、受限执行环境 | `crates/exec`、`crates/sandbox` |
| 网络访问 | HTTP GET/POST、TLS 根证书、HTML 转文本 | `crates/net` |
| MCP 客户端 | stdio 与 HTTP 两种传输，把外部 MCP 工具纳入执行面 | `crates/mcp` |

## 5. 运行时装配与宿主边界

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 工具装配 | 按配置、沙箱档位、工作台和能力开关构建工具注册表、策略和执行器 | `crates/runtime`（`wiring/`） |
| 共享默认值 | 从 `[context]` / `[cache]` 计算默认值并应用到 `Options`，宿主不再各自回退 | `crates/runtime`（`defaults/`） |
| 宿主门面 | `Host` 持有 `Agent` 与 `Runtime`，自动安装工具 runner、插件钩子和计划审核器 | `crates/runtime`（`host.rs`） |
| 作用域组合 | `AgentScope`、`ScopeRegistry`、`ScopedTool` 把一组能力收窄或叠加到宿主 | `crates/runtime`（`scope.rs`、`capability.rs`） |
| 宿主轻量状态投影（Runtime SessionProjection） | 面向 HTTP/CLI/嵌入式宿主的轻量读模型：待审批、重试提示、幂等键、运行中轮次/步数与状态；复用 `SessionMeta`、`Inbox` 和 `title_from_text`，不重做完整 transcript | `crates/runtime`（`session.rs`） |
| 子代理装配 | 配置子代理深度/并发、provider 注册和子代理工具 | `crates/runtime`（`wiring/`） |

## 6. 常驻控制面与会话生命周期

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 会话注册与工厂 | `AgentRegistry`、`AgentFactory`、`AgentHandle`：装配完成才发布；`Create` / `Restore`；owner 作用域释放 | `crates/agent/src/loop/registry.rs` |
| 持久队列 | `Inbox` / `Msg` / `Target`，队列行写进日志，重启后仍可认领 | `crates/agent`（`inbox`） |
| 常驻循环 | `Agent::pending` / `enqueue` / `kick` / `when_idle` 与 `agent/status` 维护窗口 | `crates/agent` |
| 目标（Goal） | 目标领域模型、目标事件折叠、运行时认领与续跑 fence | `crates/goal` |
| 定时调度 | rrule 子集解析与时刻表，供定时任务触发 | `crates/schedule` |
| 子代理目录与归档 | 子代理名称树、目录事件、归档/恢复 | `crates/subagent`（`catalog/`、`lifecycle/`） |
| 子代理生命周期 | 创建、fork、resume、取消、等待、实时控制（send/interrupt/list/wait；跨进程运行中子代理经 `.inbox` sidecar 投递并汇入日志） | `crates/subagent`（`lifecycle/`、`runner/`、`tool/`） |
| 子代理后端 | 进程内 `Agent` 与 `ProcessBackend`（本树自己的 worker，单行 JSONL 协议）；外部客户端子代理后端已移除 | `crates/subagent`（`runner/`） |
| 多智能体协作 | 团队共享工作板、并行 worker、任务图与租约回收 | `crates/team` |
| 工作流工具 | 把脚本/工作流编排成前台或后台运行，每次运行都把记录原子写入 `<boards>/<id>/run.json`，支持轮询、列表、跨进程持久取消请求、在原有任务板上续跑已完成/未完成步骤与遗留运行孤儿化；旧 `job.json` 仍可读 | `crates/runtime`（`bridges/`） |
| 后台运行记录 | `RunRecord` / `RunStore`：统一记录后台运行的 kind、状态、owner、租约、持久取消请求、结果与错误；单次运行文件锁串行化写入，心跳续租并观察取消请求，`orphan_stale`/`reconcile_orphans` 在运行锁内按 owner 存活与租约统一结算孤儿并标记为 `orphaned`，`save_with_guard` 防止恢复视图覆盖活着的 owner，`prune_terminal` 清理超过期限的终态记录；工作流与进程 `job` 共用该记录，进程 job 的拥有线程也续租并观察取消请求，后者保留 `.h-agent/jobs/<id>.json` 兼容清单；`job` 工具的 `runs` 动作可按 kind/status 列出两类记录 | `crates/run`（`src/lib.rs`） |
| 工作流文档 | `Workflow` 声明步骤依赖、可选 `maxParallel`、嵌套 `steps`（子步骤可再声明 `maxParallel`，在 `<root>/nested/<id>` 独立板上运行并支持续跑）、每步失败重试 `retries`、`timeoutMs`（每轮尝试到期翻该 worker 独立取消令牌并判超时）、`onFailure: "continue"`（让无关后续继续、依赖失败步骤者跳过）与 `when: "always"` 门控，按层调度、只重试失败步骤、已完成步骤（含嵌套板内步骤）不重跑、失败层跳过普通后续但仍运行 always 步骤，并在报告保留 worker 输出文本与尝试次数；任务板记录 `attempts`/`lastError`/`maxAttempts` 与 `failed` 终态；任务板写入与 journal 均以 OS 文件锁加原子 `create-new` 租约（`board.lease` / `<lead>.lease`）跨进程并在共享文件系统主机间仲裁 CAS 写与 `seq`（崩溃遗留租约 fail closed），journal 读取无锁且不创建/等待租约、以 `torn_tail` 报告并发尾行 | `crates/team`（`execution/workflow.rs`、`board/`） |

## 7. 扩展机制

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 技能（Skill） | 发现技能目录、解析 frontmatter、扫描可用技能 | `crates/skill` |
| 工作台（Workbench） | 用 Markdown 声明提示词、工具收窄与工作台能力包 | `crates/workbench` |
| 专家/团队名册 | Markdown 定义的专家与团队名册 | `crates/experts` |
| 插件宿主 | stdio JSON-RPC 插件协议、插件生命周期与钩子贡献 | `crates/plugin` |
| 钩子（Hooks） | `pre-step`、`request`、`request-error`、`pre-tool`、`post-tool`、`turn-stopping` 六个改写/决策缝 | `crates/agent`（`events/hooks.rs`） |
| 观察者（Dispatch） | 每次追加事件通知监听器，只读、不否决；异常计入 problems | `crates/agent`（`events/dispatch.rs`） |
| 市场安装 | 带摘要校验的索引安装与可发现篡改的卸载 | `crates/market` |

## 8. 错误、协议与冻结边界

| 功能 | 做什么 | 主要归属 |
| --- | --- | --- |
| 错误模型 | `Error` / `ErrorKind`，取消、拒绝、I/O、Provider 等错误分类统一 | `crates/core` |
| 配置 | `Config`、路径/home、默认值、校验；订阅/provider 配置 | `crates/config` |
| 界面 wire 协议 | 与 Web/服务端共享的请求/响应类型 | `crates/protocol` |
| 内核门面 | 只做 `pub use`，承诺一组稳定公开类型，不拥有逻辑 | `crates/kernel` |
| 契约与语料 | 事件、CLI、HTTP/WS、M4/M5/M6 接口面冻结在 `docs/contracts/` 与 `tests/` | `docs/contracts/`、`tests/` |

## 内核边界：哪些不算基础功能

下面这些属于宿主或界面层，消费内核能力但不定义内核语义：

- `crates/server`：HTTP/1.1 与 WebSocket 路由。
- `crates/cli`：`h-agent` 二进制、命令解析与终端输出。
- `web/`：浏览器界面与前端状态。
- `apps/desktop`：Tauri 桌面壳，独立 workspace。
- `tools/` 与 `scripts/`：构建期检查、基准与脚本，不进运行时二进制。

## 看起来重叠的能力，分别归谁

| 看起来像重复 | 实际分工 | 是否共享实现 |
| --- | --- | --- |
| 完整历史投影（`h_agent_session::Projection`） ↔ 宿主轻量状态投影（`runtime::session::SessionProjection`） ↔ 轮次事实（`h_agent_agent::turn_facts`） | 前者恢复完整 transcript 供循环/界面渲染；中间者提供宿主需要的轻状态（幂等、重试、运行中轮次）；后者只扫描单个轮次的 usage/审批/错误 | 共享 `SessionMeta`、`h_agent_agent::Inbox`、`title_from_text`；事件 payload 解码集中在 `h_agent_session::history::fold::decode`，状态按领域拆成独立投影单元：`TurnState`（宿主与轮次事实用的 O(1) 轮次边界和最新重试信息）、`TurnHistory` / `TurnPreviews`（完整快照的轮次状态与预览）、`ApprovalProjection`（pending / answered / decisions）、`UsageProjection`（按轮次 usage 与总量）。三个读者只组合自己需要的单元，不再持有同一个组合折叠对象；`ProjectionRegistry` 统一分发事件并记录每个单元的 `observedSeq`/失败统计 |
| 会话压缩（`compaction/summary`） ↔ 可寻址压缩块（`context/compressed`） | 前者是窗口满时的一次性摘要替换；后者是模型可显式创建、恢复、搜索的 seq 区间块。一个不回头，一个可回头 | 不共享实现，但都只追加事件 |
| 配置默认值（`h-agent-config`） ↔ 运行时默认值（`AgentDefaults`） ↔ 循环默认值（`Options::new`） | 配置是原始声明；`AgentDefaults` 把 `[context]`/`[cache]` 解析成循环要的数字和策略；`Options::new` 只保留循环自身安全默认值 | 单一解析入口在 runtime，宿主不再自行回退 |
| `Hooks` ↔ `Dispatch` | `Hooks` 能改写请求/消息/工具结果或否决调用；`Dispatch` 只观察已写入事件，不能改日志、不能否决 | 两套独立接缝，互不替代 |
| 会话 fork（`h-agent-session`） ↔ 子代理 fork 生命周期（`h-agent-subagent`） | `h-agent-session` 负责日志层的 fork 规则与复制；子代理层负责什么时候 fork、父子归属、恢复和归档 | 子代理复用日志层 fork |
| 计划模式（`agent`） ↔ 计划审核接线（`runtime`） | 循环负责模式状态、工具白名单、`exit_plan_mode` 处理和写事件；runtime 只把已有审批器适配成 `PlanReview` | 审核实现复用同一审批通道 |
| 工作流工具（`runtime::bridges`） ↔ 团队（`h-agent-team`） ↔ 目标（`h-agent-goal`） | 工作流负责一次脚本/多 agent 编排的前后台执行；团队负责共享工作板、任务图和租约；目标负责长期目标与续跑 fence | 工作流可调用子代理/团队能力，但不复制它们的状态机 |

## 几条跨功能的硬约束

1. **事件日志是唯一真相。** 工具不能直接写会话日志；需要落日志时通过 `tool/result.meta` 交给循环写入。
2. **未知事件类型是数据，未知版本是错误。** 读者跳过未知类型并计数，不猜；遇到未知日志版本拒绝文件。
3. **fail closed。** 无法约束的沙箱拒绝启动；计划模式没有审核器时拒绝退出；跑不了的检查记 `SKIP`，不记 `OK`。
4. **分层不反向。** 依赖只能从 L3 指向 L0–L2，`tools/archcheck` 会在依赖边违规时失败。
5. **库代码不 `unwrap` I/O 或解析结果。** 错误回到事件或工具结果里，让调用方和模型都能处理。
6. **公开面改动同步三处。** 事件类型、wire 类型、内核门面导出都要和对应文档/测试一起改。