---
dir: crates/kernel
layer: L3
role: the one crate a fork depends on; re-exports the pieces a host needs and owns no logic
public: [Agent, AgentOptions, Config, Error, ErrorKind, Event, EventType, Provider, ToolSpec, Host, Runtime, RuntimeOptions, Store, StoreOptions, Call, Executor, Registry, Rule, Rules, Tool]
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

let store = Store::new(StoreOptions::new(path))?;
let agent = Agent::new(AgentOptions::new(provider, store, model, session, workspace))?;
```

它回答的是「我要嵌入这个内核，第一行 `use` 写什么」，而不是「这个仓库一共有什么」。

## 公开面

`Agent`、`AgentOptions`、`ToolRunner`、`ToolResult`；`Store`、`StoreOptions`；`Provider`、`ToolSpec`；
`Runtime`、`RuntimeOptions`、`Host`；`Call`、`Executor`、`Registry`、`Tool`、`Rule`、`Rules`；
`Config`；`Event`、`EventType`、`Error`、`ErrorKind`。

出现在这里的名字是承诺：minor 版本内不改含义。不在这里的不是承诺——嵌套模块、只给 CLI 用的 helper、
`docs/30-extension-recipes.md` 里让你去**改**而不是 import 的东西。

## 依赖与边界

只依赖 `runtime`、`agent`、`tool`、`session`、`llm`、`config`、`core`，全是最高的那几层，所以它也在 L3；
同层依赖允许，反过来的边会被 `tools/archcheck` 拒绝。门面自己不持有状态、不装配任何东西：装配在
`runtime::Runtime::build`，它只是把结果的名字借出去。

## 不要做

- 不要在这里写逻辑。加了逻辑就有两个地方要改，而这个 crate 存在的唯一理由是「只有一个地方」。
- 不要为了「有人可能会用」而加名字。加一个名字是承诺稳定性，也是最容易承诺过头的一步。
- 不要 import `agent-evolution-cli`、`agent-evolution-server` 或 `agent-evolution-store`；门面一旦拖进
  产品壳或索引，它就不再是内核。