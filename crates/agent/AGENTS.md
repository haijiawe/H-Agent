# Agent 目录规则

`crates/agent` 是 L2 单轮 agent 循环：从只追加日志重建历史、驱动 provider、执行工具钩子、追加事件。它不依赖 `h-agent-tool`，也不持有会话真相的第二份副本。

## 放置

- 新文件先选 `src/loop/`、`src/context/`、`src/events/` 中的一个；`src/lib.rs` 只放模块清单和公开 re-export。
- 主循环、预算、取消、重复调用防护、`ToolRunner`/`EventLog` trait、`AgentRegistry`/`AgentFactory` 与 `RunCoordinator` 放 `loop/`。
- 历史重建、请求 payload、turn facts、摘要器、不可信输出包装放 `context/`；`context/stream.rs` 只负责把一次 provider 流压成带时刻的 wire 记录，不参与历史投影。
- `Dispatch` 观察者、`Hooks` 改写、持久 `Inbox`、消费投影（`consumed.rs` 只读折叠，不复制 inbox splice 校验）和错误元数据放 `events/`。
- 测试跟源文件放在同一个文件；跨轮次/端到端测试留在 `crates/agent/tests/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "<dir>/<file>.rs"]` 指向实现，模块名仍在 crate 根，例如 `pub mod agent;`、`pub mod inbox;`。
- 不要改 `crate::agent`、`crate::history`、`crate::hooks` 等调用路径；`payload.rs` 里的 `crate::agent::Pruned` 也依赖平面命名。
- `Agent`、`Options`、`RunResult`、`Cancel`、`Hooks`、`Dispatch`、`Inbox` 等公开类型继续从 crate 根 re-export。

## 边界

- 事件日志是唯一真相；历史每次从日志重建，不在内存里保留第二份队列。
- 不在第一个文本片段之后重试 provider；取消时仍要写 `turn/end`。
- 观察者不能改变事件内容；改写只能走 `Hooks` 并留记录。
- 门禁：`cargo test -p h-agent-agent`、`cargo clippy -p h-agent-agent -- -D warnings`、`cargo run -q -p archcheck --offline`。
