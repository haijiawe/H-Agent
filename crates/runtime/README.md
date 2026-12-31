---
dir: crates/runtime
layer: L3
role: reusable agent runtime assembly; owns the bridge, context-tool, sandbox-bridge, host and wiring modules
public: [app, artifacts, bridges, capability, context_tools, defaults, exec_sandbox, fact_trace, host, run, session, wiring, AgentDefaults, ArtifactManifest, FactTrace, CapabilityDescriptor, CapabilitySource, Enforcement, Sandbox, SandboxPolicy, Workbench, WorkbenchSet, builtin_workbenches, build, BuildOptions, BuildOptionsBuilder, WiredTools, McpAuth, Runtime, RuntimeOptions, Host, ExecSandbox]
may_import: [h-agent-agent, h-agent-config, h-agent-context, h-agent-core, h-agent-exec, h-agent-experts, h-agent-llm, h-agent-mcp, h-agent-net, h-agent-plugin, h-agent-sandbox, h-agent-session, h-agent-skill, h-agent-subagent, h-agent-team, h-agent-tool, h-agent-workbench]
must_not:
  - import h-agent-cli or h-agent-server
  - own CLI argument parsing or UI state
  - claim a capability that is not registered by the caller
gate: cargo run -q -p archcheck --offline
---

## 目录

| 目录 | 放什么 |
| --- | --- |
| `session/mod.rs` | 会话日志的统一读模型 `SessionProjection`：标题、状态、审批、幂等键、重试回合与收件箱 |
| `session/app.rs` | CLI/HTTP 共用的会话写入用例：追加事件、重命名、归档与 fork |
| `host/mod.rs` | 把 `Runtime` 与一轮 `Agent` 绑成一个生命周期对象 `Host` |
| `host/run.rs` | 转出 `RunCoordinator`（实现在 `h-agent-agent`，保持 `h_agent_runtime::run` 路径） |
| `host/scope.rs` | 运行中注册、限制、遮蔽与移除工具和提示段的 `AgentScope` 作用域 |
| `bridges/` | 把 MCP、插件、子代理等能力桥成工具；`exec_sandbox.rs` 把 sandbox crate 的 `Enforcer` 桥成 exec 的 `Sandbox` |
| `context_tools/` | 上下文压缩/检索暴露给模型的工具 |
| `defaults/` | `[context]`/`[cache]` 与 `session://` 引用的统一解析：`context.rs` 预算与提示缝、`cache.rs` 缓存策略与裁剪、`refs.rs` 会话引用读取；`AgentDefaults` 把三者与 provider 标签、数据目录绑在一起 |
| `wiring/` | `build` 装配层：选项、MCP 认证、已接线工具的汇总；`options.rs` 拥有 `BuildOptions` 与 builder，`capability.rs` 拥有 `CapabilityDescriptor` |

## 做什么

这里是可复用 agent runtime 的装配层。CLI 仍然拥有命令、OAuth 登录和 memory 的
产品接线；这个 crate 只接收已经配置好的 provider、workspace、data dir、approver、
sandbox、MCP auth 和可选 memory tool，负责把工具与桥接能力装在一起，供其他宿主复用。MCP 桥接对所有非只读远端工具（不在 `read_tools` 里的写工具与未分类工具）套上 `h-agent-tool` 的 `IdempotentTool`，共享 `<dataDir>/receipts/mcp/` 会话 store；只有本轮同时有会话日志和数据目录时才在 schema 广告 `idempotencyKey`，同一 key 的重放不会再次调用远端服务器，未完成认领返回 ambiguous，不同参数返回 conflict；`mcp__<server>__refresh` 后来新增的工具走同一包装路径，`read_tools` 里的只读工具保持原样。

当前已经迁入 `bridges`、`context_tools`、`exec_sandbox`、`host` 和 `wiring`。CLI chat、Web 与 SDK
都通过 `Host` 使用这套装配，并用 `RunnerChoice` 显式声明工具执行器：`RuntimeDefault`、`Disabled`
或 `Custom`。CLI/Web 的无工具工作台传 `Disabled`，普通回合传 `RuntimeDefault`，SDK 传
`RuntimeDefault`；旧的无工具构造入口仍保留为转接层。
`wiring::build`/`BuildOptions`/`WiredTools` 仍然公开，作为迁移窗口内的低层实现。

## 公开面

稳定入口是 `Runtime::build` 与 `RuntimeOptions`；`Runtime` 暴露 `executor`、`runner`、`catalog`、`names`、
`registry`、`policy`、`plugins`、`hooks`、`notes`、`close`，并保留 `as_wired`/`into_wired` 给尚未迁移的调用方。
`session::SessionProjection` 是 CLI 与 HTTP 共用的会话读模型，只从事件日志折叠，不另存一份状态。宿主单元 `HostProjection` 直接内联在 `SessionProjection` 里（`apply` 按与 `h_agent_session::history::registry::ProjectionRegistry` 相同的游标口径记去重/跳过/失败计数，`projection_stats()` 返回同形状的单格统计），读取通过 `Deref` 暴露原有公开字段，不存在"未注册就读不到"的状态。
会话头/模型/计划模式/标题/工作台/审批/沙箱/结束等公共折叠统一复用 `h_agent_session::SessionMeta`；`Host` 会用运行时审批器自动补齐 `Options::plan_review`，让计划模式的 `exit_plan_mode` 走现有审批界面（有审批器才可批准，否则拒绝并保持计划模式）；
`SessionProjection` 只叠加宿主读模型额外需要的状态、幂等键、重试回合与收件箱，不要再复制一份公共折叠规则。
默认值解析统一走 `Runtime::defaults` / `apply_agent_defaults`；生产 `Runtime` 都从 `Runtime::build` 构建，
缺失默认值按宿主接线错误失败，不再在 CLI 里保留第二套回退解析。

`acceptance` 是可选的任务验收面：宿主可以构建 `TaskSpec`（目标、预算、交付物、确定性验收），
在回合结束后调用 `judge` / `judge_with_evidence` 得到独立的 `CompletionReport`。它保留原始
回合停止原因，不把“自然停止”或“工具返回 ok”当成任务完成；旧证据摘要与当前文件不一致时
结论停在 `CompletedUnverified`，不会误判为 `Verified`。第一条样板是对账：`reconcile_files`
从两张 `sku,count` 源表重算汇总（重复键相加、负数退款计入、空值单列缺失行），CLI 评测的
`reconcile` 检查复用同一函数。普通聊天不建 `TaskSpec`（或用 `judge_optional(None, ..)`），
不会多出文件读取或模型调用。

`artifacts` 是只读的资产清单投影（G10 试点）：`ArtifactManifest::collect(workspace, events, blobs, report)`
把 `present` 结果、写文件工具结果、`user/message` 附件 blob 和验收报告证据按 `file:<相对路径>` /
`blob:<id>` 关联成条目，记录来源、回合/步骤/调用 ID（seq、turn、step、callId）、当前内容摘要版本
和验收摘要（只保留检查名与通过状态，不复制工具输出或文件正文）。文件在交付或验收后被改动时条目
变为 `Changed`，旧验收状态变为 `Stale`；路径消失为 `Missing`，读不到（如未提供 blob 存储）为
`Unknown`。`locator()` / `find_locator()` 用 `引用@digest` 定位具体版本，旧摘要不会被当成当前版本。
它不做写盘、不重放工具，也不接入默认回合；调用方按需用它检查交付物状态。

`fact_trace` 是研究交付的引用与事实追踪（G11 试点）：`SourceDocument` 保存来源路径、原文、时间标签
和内容摘要（`from_file` 只读工作区内 UTF-8 文件）；`FactClaim::from_json` 从 `brief.json` 的
`facts` 元素解析值、单位、时期、范围、来源与引用标记。`FactTrace::with_citation` 维护 `[1]`→文件的
映射，`trace` 逐条给出 `Supported` / `Misattributed` / `Unsupported` / `Uncertain`：数字只在引用
来源的对应行出现才算支持；引用标记正确但数字来自另一来源、或标记与来源归属不一致都判为错引；
没有引用、标记无映射或引用来源未提供时如实标为不确定，不补写事实。每个证据 `SourceSpan` 带来源、
行号、字节区间、原文片段、快照摘要、来源时间与已核实的时期。报告还会比较已支持事实：同口径不同值
标为 `Contradiction`，单位/时期/范围不同标为 `ScopeMismatch` 并说明为何不能直接比较。

`workflow` 工具默认同步返回报告，并把这次运行也写入 `<workflows>/<jobId>/run.json`（返回 `jobId`，状态与报告可查询、可续跑）；也支持 `{"background": true}` 在后台线程运行、由独立心跳线程续租 `leaseUntil`，随后用 `{"job": "<jobId>"}` 轮询 `running`/`completed`/`incomplete`/`failed`/`cancelled`/`orphaned`
和最终步骤报告（包含步骤输出文本）；用 `{"list": true}` 列出工作区下记录的后台作业（按开始时间倒序）。用 `{"cancel": "<jobId>"}` 请求后台作业停止：取消请求先持久化到该运行的 `run.json`，本进程持有令牌时立即翻转，其他进程的持有者会在下一次心跳读取到并翻转令牌，令牌再传给正在执行的层级与 worker。对已结束的作业可用 `{"path": "...", "resume": "<jobId>"}` 在原有任务板上同步续跑：已完成步骤直接复用，失败或被跳过的步骤重新执行，并把运行记录更新为终态。
后台任务沿用同一个 board，因此进程重启后仍可读取结果；运行期间由心跳线程续租 `leaseUntil`，租约过期或失去持有进程的运行会标记为 `orphaned`，旧 `job.json` 仍兼容读取。

`Host` 是客户端最小入口：`Host::from_options(runtime_options, agent_options)` 或
`Host::from_runtime(runtime, agent_options)` 会填好 tool runner、把插件 hooks 安装在调用方 hooks
之前，并让 runtime 活到这一轮结束。`host.run(text)` 就是一轮；`host.runtime()` 仍可读 catalog 与诊断。
一个不依赖 CLI 的可运行样例在 `examples/headless_host.rs`：

```text
cargo run -p h-agent-runtime --example headless_host -- --check
```

**`runner()` 就是 CLI 用的那个 runner。** 三件事都在它里面，不再是宿主自己拼：`verify.after_edit`
（改完文件跑 `verify`，把输出挂在 `[auto verify]` 下、`meta.autoVerify` 记结果，没有清单就如实报
“没跑”）、`search: true` 工作台的 `core + tool_search` 形状，以及与之配套的提示词半边
（`WiredTools::system(base)`，目录从同一份 registry 生成）。绕开它就是绕开这三件事——
`crates/cli/src/chat/chat/turn.rs` 与 `crates/cli/src/web/runner.rs` 现在都只调 `runtime.runner()`。

`RuntimeOptions::builder(cfg, provider, model, data_dir, workspace, sandbox)` 把必填字段
收成六个，其余用 setter 补；`BuildOptions` 仍可直接构造，给还没迁移的低层调用方。
`Host::from_runtime_with_runner` 与 `Host::from_options_with_runner` 接收显式的 `RunnerChoice`：
`RuntimeDefault` 在没有调用方 runner 时安装 `runtime.runner()`，`Disabled` 强制清空 `tools`（即使
调用方预先放了 runner），`Custom` 使用指定 runner。`from_runtime_without_default_runner` 仅作为旧
宿主“空 `tools` 就是真的没有工具”的兼容转接保留。

`ExecSandbox` 是 sandbox `Enforcer` 与 exec `Sandbox` 之间的唯一桥；CLI 的同名模块只是转出。

`bridges`、`context_tools`、`wiring` 模块，以及 `build`、`BuildOptions`、`WiredTools`、`McpAuth` 仍可用。
`McpAuth` 是宿主注入点：交互式 OAuth 留在 CLI，runtime 只要 token。

## 依赖与边界

只允许依赖 L0–L2 的产品 crate。`agent` 仍然只认识 `ToolRunner`，不认识 `tool`；
`runtime` 负责把 `tool` 的执行器桥接给 `agent`。MCP 子进程、插件宿主和团队 worker
的生命周期由 `runtime` 的持有者负责关闭。

`Host` 不打开会话日志、不选择 provider、不解析 CLI 参数、不决定会话生命周期；它只把
已经装配好的 runtime 与一轮 agent 绑定，避免 runtime 在第一次工具调用前被 drop。

## 不要做

- 不要 import `h-agent-cli` 或 `h-agent-server`；那会把产品壳重新拖回基础层。
- 不要在库里解析命令行、弹浏览器 OAuth 或打印到 stderr；这些由宿主适配器做。
- 不要把 `memory` 直接接到 `server` 的路由上；memory 存储应下沉为独立接口或 L2 crate。
