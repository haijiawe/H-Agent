---
dir: crates/kernel
layer: L3
role: the one crate a fork depends on; re-exports the pieces a host needs and owns no logic
public: [Agent, AgentOptions, EventLog, Config, Error, ErrorKind, Event, EventType, Result, Provider, ToolSpec, ToolCall, ToolCallDelta, Request, Stream, Delta, Host, Runtime, RuntimeOptions, build, BuildOptions, BuildOptionsBuilder, WiredTools, Store, StoreOptions, Call, CallResult, Class, Executor, Registry, Rule, Rules, Tool]
may_import: [agent-evolution-agent, agent-evolution-config, agent-evolution-core, agent-evolution-llm, agent-evolution-runtime, agent-evolution-session, agent-evolution-tool]
must_not:
  - own logic of any kind; this crate is `pub use` and nothing else
  - import agent-evolution-cli, agent-evolution-server or agent-evolution-store
gate: cargo run -q -p archcheck --offline
---

# kernel — 门面，一行 `use` 拿到整个内核

## 做什么

把「打开一条会话日志、建一个 provider、跑一个回合、读回发生了什么」所需的类型，从二十几个 crate 里挑出来
重新导出一次，让二改只需要依赖一个箱子：

```rust
use agent_evolution_kernel::*;

let log = Store::open(path, StoreOptions { sync_every: 1, no_fsync: true })?;
let mut options = AgentOptions::new(provider, Arc::new(log), model, session, workspace);
options.system = "you are a test".to_owned();
let agent = Agent::new(options)?;
let (result, error) = agent.run("ping");
```

这段不是示意：`crates/kernel/tests/minimal_agent.rs` 就是它，`cargo test -p agent-evolution-kernel` 会编译并跑
起来——一个自带流式 provider、写真实事件日志、跑完一个回合的最小装配。写在这里的代码过期了，测试先红。

它回答的是「我要嵌入这个内核，第一行 `use` 写什么」，而不是「这个仓库一共有什么」。

## 公开面

`Agent`、`AgentOptions`、`EventLog`、`ToolRunner`、`ToolResult`；`Store`、`StoreOptions`；`Provider`、`ToolSpec`、`ToolCall`，
以及写一个 provider 要用到的 `Request`、`Stream`、`Delta`、`ToolCallDelta`；`Runtime`、`RuntimeOptions`、`Host`；
`build`、`BuildOptions`、`BuildOptionsBuilder`、`WiredTools`；`Call`、`CallResult`、`Class`、`Executor`、`Registry`、
`Tool`、`Rule`、`Rules`；`Config`；`Event`、`EventType`、`Error`、`ErrorKind`、`Result`。

装配也是承诺的一部分。只导出 `Tool` 而不导出 `build`，宿主就只能自己复制一遍 wiring——那正是这个 crate
要消灭的事。所以装配门也在这里：`BuildOptions::builder(cfg, provider, model, data_dir, workspace, mode)`
进，`WiredTools` 出（registry、policy、executor、runner）。`crates/kernel/tests/host_skeleton.rs` 就是照这条
路走完的四件事：装配、跑一个真 read-only 回合、确认 `fs_write` 被拒且没落盘、用 `.tool(tool, Class::Read)`
自带工具。

两个名字是为了“能写出 impl”才导出的，不是顺手带的：

- `Class`——`BuildOptions::builder(..).tool(tool, class)` 的第二个参数。宿主说不出分类，就等于把工具放进目录
  再让每个受限模式拒绝它。
- `CallResult`——`Tool::call` 的返回类型（`agent_evolution_tool::Result`），在门面上改这个名字是因为
  `Result` 已经被错误类型占着。少了它，`impl Tool for MyTool` 写不出来。

`Provider` 不在这个列表里实现不了任何东西——它的入参和出参（`Request`、`Stream`、`Delta`）必须一起导出，
否则二改只能反过来依赖 `llm` 包，“一个箱子”就是空话。工具那一侧同理：`ToolRunner` 的 `specs`/`run` 用
`ToolSpec`、`Call`、`ToolResult`。

出现在这里的名字是承诺：minor 版本内不改含义。不在这里的不是承诺——嵌套模块、只给 CLI 用的 helper、
`docs/30-extension-recipes.md` 里让你去**改**而不是 import 的东西。

## 依赖与边界

只依赖 `runtime`、`agent`、`tool`、`session`、`llm`、`config`、`core`，全是最高的那几层，所以它也在 L3；
同层依赖允许，反过来的边会被 `tools/archcheck` 拒绝。门面自己不持有状态、不装配任何东西：装配在
`runtime::wiring::build`，门面只是把它的名字借出去。

## 不要做

- 不要在这里写逻辑。加了逻辑就有两个地方要改，而这个 crate 存在的唯一理由是「只有一个地方」。
- 不要为了「有人可能会用」而加名字。加一个名字是承诺稳定性，也是最容易承诺过头的一步。
- 不要 import `agent-evolution-cli`、`agent-evolution-server` 或 `agent-evolution-store`；门面一旦拖进
  产品壳或索引，它就不再是内核。