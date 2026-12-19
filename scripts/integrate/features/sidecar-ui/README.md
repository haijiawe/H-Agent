# sidecar-ui — 完整产品面（sidecar / Web UI）

不写 Rust 宿主，直接用 `h-agent web` 提供会话、文件工作台、终端、子代理、技能、MCP 导入设置与 Web 控制台；外部程序通过协议 1（HTTP/WebSocket）接入。

- 服务：`crates/server`
- Web：`web/src`
- 侧车命令：`crates/cli/src/web`
- MCP 跨工具导入：`crates/cli/src/market/mcp_import.rs`、`web/src/components/settings/McpImportPanel.tsx`