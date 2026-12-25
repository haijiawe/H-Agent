# protocol/src 的放置规则

`protocol` 只放服务端与浏览器共享的线格式（JSON 形状），不写行为逻辑，也不依赖 server。

- `lib.rs`：只声明模块并 `pub use protocol::*`，不加实现。
- `protocol/mod.rs`：所有 HTTP 信封、请求/响应、WebSocket 帧、审批 payload 与错误类型；常量也在这里。
- 浏览器对应类型在 `web/src/api/core/protocol.ts`，是手工维护的。改任何线格式字段时，必须在同一次提交里同步 `protocol/mod.rs`、`protocol.ts`、`docs/contracts/api.md` 与相关测试。
- 新增/修改类型后跑 `cargo test -p h-agent-protocol`（含 TypeScript 对齐测试）；不要在工作区依赖预算之外加依赖。