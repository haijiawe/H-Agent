# net/src 的放置规则

`net` 是 L1 的阻塞 HTTP(S) 传输层，不知道 provider、session 或 tool。

- `transport/`：连接与协议机械层。`client` 跑请求循环；`http` 解响应头和 body；`proxy`/`tls`/`url` 只做各自的规则。这里不解释业务错误，也不调用模型或工具。
- `convert/`：HTML 到文本（`convert/html.rs`），属于内容转换，不是 socket/TLS 传输。
- `src/lib.rs` 只放模块清单和 re-export；旧的 `h_agent_net::http` 等路径由重导出保留。

新文件先问：它需要 socket/TLS/HTTP framing 吗？需要就进 `transport/`；只是文本转换就进 `convert/` 或新建内容域。
