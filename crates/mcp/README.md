---
dir: crates/mcp
layer: L1
role: external MCP client — stdio and Streamable HTTP transports, protocol 2025-06-18
public:
  - PROTOCOL_VERSION
  - Transport
  - Server
  - ToolDef
  - CallResult
  - Content
  - ServerInfo
  - Notification
  - change_surface
  - Logger
  - NoopLogger
  - Error
  - Dial
  - dial
  - Client
  - ErrServerGone
  - ErrProtocolVersion
may_import: []
must_not:
  - import any haijiawe crate, including haijiawe-core
  - put stderr bytes into the JSON-RPC stream
  - handshake inside Dial
  - use the real network in tests
gate: cargo test -p haijiawe-mcp --offline
---

## 做什么

一个阻塞的、基于线程的 MCP 客户端，覆盖两种传输：走子进程的 JSON-RPC 2.0（一行一个 JSON 对象）和 Streamable HTTP（POST 一份 JSON 文档，读回一份 JSON 文档或一条 SSE 流）。`Dial` 只负责连上，握手指 `initialize`。进程/会话不存在与协议版本不支持，是刻意分开的两种失败。

## 目录

| 目录 | 放什么 |
| --- | --- |
| `process/` | 起子进程、平台树句柄（`process_unix` / `process_windows`） |
| `transport/` | JSON-RPC 编解码（`jsonrpc`）、stdio 传输（`stdio`）、HTTP/SSE 传输（`http`、`sse`） |

`src/lib.rs` 只放模块清单、公开类型和客户端循环；旧的顶层模块名由 `lib.rs` 重导出。

## 公开面

`Transport::{Stdio,Http}` 与 `Server` 描述对端；`dial`/`Dial` 接收一个 `&Server` 和一个 `Arc<dyn Logger>`，返回 `Box<dyn Client>`。`Client` 有 `initialize`、`tools`、`call`、`subscribe`、`unsubscribe`、`notifications`、`close` 和 `clone_handle`（同一条连接上的第二个持有者，好让 `close` 能打断一次在飞的调用）。结果用 `ServerInfo`、`ToolDef`、`CallResult`、`Content` 和 `Notification`。`subscribe` 只在服务器声明 `resources.subscribe` 时发请求；未声明是带名字的协议错误，不是静默失败。通知按到达顺序进一个有界队列（128 条，最旧先丢；单条参数超过 64 KiB 会被替换成截断标记），`notifications()` 一次取走并清空。`Error` 是带类型的；`ErrServerGone` 与 `ErrProtocolVersion` 是两个哨兵字符串。`Logger` 接收 stderr 与诊断信息——它永远收不到协议字节。

## 依赖与边界

没有任何 haijiawe 内部依赖，连 `haijiawe-core` 都没有：MCP 是一套外部协议，不该被绑到内部的事件类型或错误类型上。外部依赖是线上 JSON 用的 `serde`/`serde_json`，以及 HTTPS 用的 `rustls`/`rustls-pki-types`/`webpki-roots`，全部来自工作区预算。HTTP/1.1 分帧、分块解码、SSE 和那个小小的本地测试服务器都在这里实现，因为预算里没有 HTTP 客户端 crate。

边界是「线协议客户端，不是策略」：本 crate 不决定哪些工具被允许，不持久化任何东西，也不知道会话或审批的存在。OAuth 也不在这里：它需要浏览器、回环回调和受保护的 token 文件，全部由 `haijiawe-cli` 的 `mcp_oauth` 模块负责，本 crate 只接收注入的 `Authorization` 头。通知队列只在内存里：stdio 由读线程持续收集；HTTP 在服务器声明变更面（`resources.subscribe` 或任一 `listChanged`）时，初始化后开一条常驻 GET SSE 流，读线程把通知放进同一个队列。GET 流被服务器拒绝（405/404/非 SSE）时不重试；流结束或读超时后按退避重连，不重放已经错过的通知。没有常驻 GET 的服务器仍只收集当次 POST SSE 里的通知。`close` 会阻止后续入队，但已经阻塞在 GET 读上的线程要等到下一次 15 秒读超时才退出。

## 不要做

- 不要加 tokio 运行时或 async API。两种传输都是阻塞的，每连接一个线程。
- 不要把 stderr 混进协议流。它只进 `Logger`；而 stdout 上一行格式错误会直接杀掉这条连接。
- 不要让单次调用的超时变成粘性的。一次超时的调用之后连接仍然可用；一个死掉的服务器则不可用。
- 不要加会去连真实主机的测试。HTTP 测试用 127.0.0.1 上的裸 TCP，TLS 只通过构建信任根库来验证。