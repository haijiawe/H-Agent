---
dir: crates/kernel
layer: L3
role: the one crate a fork depends on; re-exports the pieces a host needs and owns no logic
public: [Agent, AgentOptions, AgentRegistry, AgentFactory, AgentHandle, AgentData, CreateMode, EventLog, AgentDefaults, RunResult, Inbox, Msg, Target, ConsumedWork, TurnConsumption, TurnWork, fold_consumed_work, is_empty_completion, ContextBudget, PruneOptions, Pruned, Clock, AttachmentHook, DeltaHook, ReasoningHook, SteeringHook, TextHook, Cancel, Cause, ModelSelection, PromptSections, ToolAdmission, ToolCatalog, ToolExecutor, ToolInterceptor, ToolRunner, ToolResult, CODE_ABORTED_BEFORE_DISPATCH, CODE_HOOK_DENIED, CODE_HOOK_FAILED, CODE_TOOL_NOT_STARTED, CODE_TOOL_OUTCOME_UNKNOWN, Config, Error, ErrorKind, Event, EventType, Result, Provider, ToolSpec, ToolCall, ToolCallDelta, Request, Stream, Delta, Message, Role, CacheMode, CachePolicy, CacheScope, UNKNOWN, Host, Runtime, RuntimeOptions, build, BuildOptions, BuildOptionsBuilder, WiredTools, AgentScope, ScopeRegistry, ScopedTool, Store, StoreOptions, SqliteLog, Migration, MigrationReport, MIGRATIONS, migrate_file, migrate_value, open_migrated, Call, CallResult, Class, Executor, Registry, Rule, Rules, Tool, ToolMiddleware, Limits, DefaultLimits, Policy, Decision, ApprovalRequest, Approver, AskRequest, Asker, RemoteSandbox, RemoteShell, Sandbox, SandboxPolicy, Enforcement, Workbench, WorkbenchSet, builtin_workbenches, McpAuth, CapabilityDescriptor, CapabilitySource, SessionLease, SessionMeta, Dispatch, EventView, Listener, Problem, Hook, HookCall, HookOutcome, Hooks]
may_import: [h-agent-agent, h-agent-config, h-agent-core, h-agent-llm, h-agent-runtime, h-agent-session, h-agent-tool]
must_not:
  - own logic of any kind; this crate is `pub use` and nothing else
  - import h-agent-cli, h-agent-server or h-agent-store
gate: cargo run -q -p archcheck --offline
---

# kernel — 门面，一行 `use` 拿到整个内核

## 做什么

把「打开一条会话日志、建一个 provider、跑一个回合、读回发生了什么」所需的类型，从二十几个 crate 里挑出来
重新导出一次，让二改只需要依赖一个箱子：

```rust
use h_agent_kernel::*;

let log = Store::open(path, StoreOptions { sync_every: 1, no_fsync: true })?;
let mut options = AgentOptions::new(provider, Arc::new(log), model, session, workspace);
options.system = "you are a test".to_owned();
let agent = Agent::new(options)?;
let (result, error) = agent.run("ping");
```

这段不是示意：`crates/kernel/tests/minimal_agent.rs` 就是它，`cargo test -p h-agent-kernel` 会编译并跑
起来——一个自带流式 provider、写真实事件日志、跑完一个回合的最小装配。写在这里的代码过期了，测试先红。

它回答的是「我要嵌入这个内核，第一行 `use` 写什么」，而不是「这个仓库一共有什么」。

## 公开面

`Agent`、`AgentOptions`、`EventLog`、`ToolRunner`、`ToolResult`；`Store`、`StoreOptions`；`Provider`、`ToolSpec`、`ToolCall`，
以及写一个 provider 要用到的 `Request`、`Stream`、`Delta`、`ToolCallDelta`；`Runtime`、`RuntimeOptions`、`Host`；
`build`、`BuildOptions`、`BuildOptionsBuilder`、`WiredTools`；`Call`、`CallResult`、`Class`、`Executor`、`Registry`、
`Tool`、`Rule`、`Rules`；`Config`；`Event`、`EventType`、`Error`、`ErrorKind`、`Result`。

宿主自己实现一条边界时要用到的接缝也在门面上：

- **审批与追问**：`Approver`、`ApprovalRequest`、`Decision`、`Asker`、`AskRequest`、`Policy`。
- **限制与沙箱**：`Limits`、`DefaultLimits`、`Sandbox`、`SandboxPolicy`、`Enforcement`、`RemoteShell`、`RemoteSandbox`。
- **工作台、MCP 与能力描述**：`Workbench`、`WorkbenchSet`、`builtin_workbenches`、`McpAuth`、`CapabilityDescriptor`、
  `CapabilitySource`。
- **回合结果与队列**：`RunResult`、`Inbox`、`Msg`、`Target`、`ContextBudget`、`PruneOptions`、`Pruned`、`AgentDefaults`、
  `Clock`、四类 hook 接缝。消费状态用 `ConsumedWork`、`TurnConsumption`、`TurnWork`、`fold_consumed_work`、
  `is_empty_completion` 读取，不要求宿主自己重读原始事件。
- **缓存与跨进程所有权**：`CachePolicy`、`CacheMode`、`CacheScope`、`UNKNOWN`、`SessionLease`、`SessionMeta`。

`crates/kernel/tests/facade_surface.rs` 只用 `h_agent_kernel::*` 编译并运行这些小接缝：自定义审批/追问/策略/沙箱、
内置工作台、默认值应用、租约获取与消费折叠。少导出一个参数类型，它就会先编译失败。

装配也是承诺的一部分。只导出 `Tool` 而不导出 `build`，宿主就只能自己复制一遍 wiring——那正是这个 crate
要消灭的事。所以装配门也在这里：`BuildOptions::builder(cfg, provider, model, data_dir, workspace, mode)`
进，`WiredTools` 出（registry、policy、executor、runner）。`crates/kernel/tests/host_skeleton.rs` 就是照这条
路走完的事：装配、跑一个真 read-only 回合、确认 `fs_write` 被拒且没落盘、用 `.tool(tool, Class::Read)`
自带工具、用门面自己的 `Runtime` 建 `Host`、无工具宿主拒绝整轮。

两个名字是为了“能写出 impl”才导出的，不是顺手带的：

- `Class`——`BuildOptions::builder(..).tool(tool, class)` 的第二个参数。宿主说不出分类，就等于把工具放进目录
  再让每个受限模式拒绝它。
- `CallResult`——`Tool::call` 的返回类型（`h_agent_tool::Result`），在门面上改这个名字是因为
  `Result` 已经被错误类型占着。少了它，`impl Tool for MyTool` 写不出来。

`Provider` 不在这个列表里实现不了任何东西——它的入参和出参（`Request`、`Stream`、`Delta`）必须一起导出，
否则二改只能反过来依赖 `llm` 包，“一个箱子”就是空话。工具那一侧同理：`ToolRunner` 的 `specs`/`run` 用
`ToolSpec`、`Call`、`ToolResult`。

两个接缝也在门面上，因为「跑一轮、读结果」只是宿主最低限度的需求：

- **观察**：`Dispatch`、`EventView`、`Listener`、`Problem`。日志每追加一行就通知一次，监听器拿到的是一份
  借来的视图——不能写日志、不能否决，抛异常会被记进 `problems` 且后面的人照跑。画 spinner、算 token
  用量、把回合过程镜像到别处，都用它。
- **改写**：`Hook`、`HookCall`、`HookOutcome`、`Hooks`，外加它们要用的 `Message`、`Role`。`pre-step`
  换消息表（`MessagesSeries`/`StartSeries` 还能声明新的请求系列）、`request` 换请求、`pre-tool` 拒一次调用、`post-tool` 换结果、`turn-stopping` 在自然收尾前用 `Steer` 把轮次继续打开。`HookOutcome::Messages` 拿不到
  `Message` 这个名字就构造不出来，所以两个类型一起导出。

`crates/kernel/tests/host_skeleton.rs` 三条测试分别钉住：宿主看着回合跑完整（顺序是 turn/start →
tool/call → tool/result → turn/end，且一个会 panic 的监听器拖不住别人）、`pre-tool` 能拒掉一次读且模型
读到的是钩子自己的 code 与 message、`pre-step` 注入的那行字确实进了 provider 的请求。

出现在这里的名字是承诺：minor 版本内不改含义。不在这里的不是承诺——嵌套模块、只给 CLI 用的 helper、
`docs/guides/30-extension-recipes.md` 里让你去**改**而不是 import 的东西。

## 依赖与边界

只依赖 `runtime`、`agent`、`tool`、`session`、`llm`、`config`、`core`，全是最高的那几层，所以它也在 L3；
同层依赖允许，反过来的边会被 `tools/archcheck` 拒绝。门面自己不持有状态、不装配任何东西：装配在
`runtime::wiring::build`，门面只是把它的名字借出去。

## 不要做

- 不要在这里写逻辑。加了逻辑就有两个地方要改，而这个 crate 存在的唯一理由是「只有一个地方」。
- 不要为了「有人可能会用」而加名字。加一个名字是承诺稳定性，也是最容易承诺过头的一步。
- 不要 import `h-agent-cli`、`h-agent-server` 或 `h-agent-store`；门面一旦拖进
  产品壳或索引，它就不再是内核。