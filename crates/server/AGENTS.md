# Server 目录规则

`crates/server` 是 L3 HTTP/WebSocket crate。它读会话日志、追加 HTTP intake 记录，把轮次交给 `TurnRunner`；不要在这里放 provider、工具注册表或 agent 循环。

## 放置

- 新文件先选 `src/http/`、`src/admin/`、`src/session/`、`src/collaboration/`、`src/workspace/`、`src/delivery/`、`src/knowledge/` 中的一个。
- 不要往 `src/` 根新增 `.rs`；根只放 `lib.rs`，冻结的 API 边界在 `src/api/mod.rs`。
- 一个 HTTP 路由的 wire shape 和它的读取逻辑放在同一功能目录；跨路由共享的传输设施放 `src/http/`。
- 测试跟路由模块同文件（`#[cfg(test)] mod tests`）；需要从源码编译私有模块的集成测试，用 `#[path = "../src/<dir>/<file>.rs"]` 指向新位置。

## 模块路径

- `src/lib.rs` 是唯一模块清单。每个模块用 `#[path = "<dir>/<file>.rs"]` 指向功能目录，但模块名仍留在 crate 根，例如 `pub mod workspace_route;`。
- 不要为了搬文件改 `crate::server`、`crate::routes`、`crate::workspace_route` 这些调用路径；外部调用方也依赖它们。
- `src/http/server.rs` 的子模块用 `#[path = "server/<file>.rs"]` 显式指向 `src/http/server/`；不要再加一层隐式目录查找。

## 边界

- `src/api/mod.rs` 是冻结边界，改它要同步 `docs/contracts/api.md` 和契约测试。
- 路由表 `src/http/routes.rs` 是声明；真正分派在 `src/http/server/sessions.rs`，新增路由必须同时改两处，否则 `tests/routes_table.rs` 会红。
- 门禁：`cargo test -p h-agent-server`、`cargo clippy -p h-agent-server -- -D warnings`、`cargo run -q -p archcheck --offline`。
