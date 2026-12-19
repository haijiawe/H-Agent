# hooks — 事件观察与钩子

`Dispatch` / `Listener` 只读监听已落盘事件；`Hooks` 在 `pre-step`、`request`、`request-error`、`pre-tool`、`post-tool`、`turn-stopping` 改写请求、否决工具或收尾前继续。

- 钩子契约：`crates/agent/src/events/hooks.rs`
- 外部 Hook 接线：`crates/runtime/src/wiring/external_hooks.rs`