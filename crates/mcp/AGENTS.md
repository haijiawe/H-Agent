# mcp/src 的放置规则

`mcp` 是一个外部协议客户端，不依赖任何 `haijiawe-*` 内部 crate。`src/lib.rs` 放公开类型、客户端循环和模块清单。

- `process/`：启动 stdio 子进程、平台树句柄。平台差异只在这里，不要泄漏到 transport。
- `transport/`：JSON-RPC 编解码、stdio framing、HTTP/SSE。`http` 与 `stdio` 只负责连接和收发，不解释工具语义。
- 新的 wire 形状先放 `transport/jsonrpc.rs`；新传输方式在 `transport/` 建文件，并在 `transport/mod.rs` 注册。

顶层旧的 `crate::jsonrpc`、`crate::stdio` 等路径由 `lib.rs` 重导出；新增代码优先写完整域路径。
