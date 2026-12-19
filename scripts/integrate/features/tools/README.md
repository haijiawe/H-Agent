# tools — 工具执行与 MCP

文件读写搜索、Shell、网络读取、图片/PDF、present、worktree、LSP、浏览器会话等工具目录与执行器，含 MCP stdio/HTTP 接入。跨工具 MCP 配置导入的宿主侧配套在 sidecar 中使用：`crates/cli/src/market/mcp_import.rs`、`crates/server/src/http/server/sessions.rs`、`web/src/components/settings/McpImportPanel.tsx`。

- 源码：`crates/runtime`、`crates/tool`、`crates/exec`、`crates/net`、`crates/mcp`
- 入口：`Runtime`、`RuntimeOptions`、`Host`