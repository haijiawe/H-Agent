# plugin/src 的放置规则

插件是子进程，不是库；这个 crate 只负责起进程、说 JSON-RPC、按清单加载。

- `host/`：`host/mod.rs` 持有 `Host`/`Loaded` 和插件生命周期；`host/connection.rs` 只负责一条 stdio 连接、超时与关闭宽限。连接不解析语义，语义在 `protocol/`。
- `manifest/`：解析 `plugin.json`，校验名称和 runtime。清单读不懂就是拒绝加载，不是猜默认值。
- `protocol/`：`PROTOCOL.md` 的镜像。请求/响应、hook phase、能力声明都改这里，并同步改 `PROTOCOL.md` 和 `tests/reference-node/`。
- `shared/error.rs`：错误分类放 `shared/`，供 host、connection、manifest 共用。

`src/lib.rs` 只放模块清单和 re-export；旧的 `plugin::connection` 由重导出保留。不要在 `host/` 里 import `h-agent-mcp`，那会把 MCP 的知识带进插件宿主。
