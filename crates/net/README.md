---
dir: crates/net
layer: L1
role: blocking HTTP and HTTPS client, plus HTML to text
public: [Client, ClientOptions, Response, Url, Roots, TlsStream, Connection, Head, Body, BodyMode, connect, connect_via, Proxy, read_head, read_bounded, parse_pem_certificates, parse_status, status_slug, to_text, article_text, host_without_port, port_from_authority, DEFAULT_TIMEOUT, DEFAULT_MAX_BYTES, MAX_REDIRECTS, ERR_ABORTED]
may_import: [h-agent-core]
must_not:
  - import any crate above L1
  - depend on an async runtime
  - decide that a non-2xx status is an error
gate: cargo test -p h-agent-net --offline
---

## 做什么

一个建立在 `std::net` 与 `rustls` 之上的阻塞式 HTTP/1.1 客户端，没有 async 运行时，也没有 HTTP crate。它负责那些容易出微妙错误的部分：TLS 信任根（公共 webpki 根，外加可选的 PEM 文件）、有次数上限的重定向跟随、整个请求一个 deadline 而不是每次读一个超时、响应体的字节上限、分块传输解码，以及 `http://` 代理的 CONNECT 隧道。

`to_text` 把 HTML 页面变成散文：丢掉从不承载文本的元素（`script`、`style`、`noscript`、`template`、`svg`、`iframe`），把块级标签变成换行，解码散文里真的会出现的实体，并折叠连续空行。

`article_text` 在 `to_text` 之上做无依赖的静态 Readability 正文抽取：先建一棵容错元素树（记录父节点，忽略不配对闭合标签，未闭合元素在祖先闭合处收尾），移除注释与 `script`/`style`/`noscript`/`template`/`svg`/`iframe`，并丢弃 `nav`/`footer`/`aside`/`form` 站点外壳，优先取最外层 `<article>`，否则 `<main>`，嵌套同标签只计外层；渲染选定容器时过滤其内部的 `button`/`select`/`textarea`/表单等标签以及 class/id 负向控件（share/related/comments/ads 等）。都没有时按 Readability 段落传播打分：对每个 `p`/`pre`/`blockquote` 段落计算 `1 + 逗号数 + min(字数/100, 3)`，加到父容器并把一半加到祖父容器；每个候选块（`article`/`main`/`div`/`section`/`td`/`th`/`blockquote`/`pre`/`body`）先得标签基础分与 class/id 权重（只解析 `class`/`id` 属性，不把 `href` 等无关属性当线索），再按链接密度降权；负向标签容器让位于任意非负向候选。选中主候选后聚合合格兄弟块（同 class、达到主分 20% 或正向 class 且段落达标），从而拼接被拆到兄弟容器的正文；没有足够段落（不足 60 字）时回退旧结构启发式，再回退去外壳后的整页文本。它只决定保留哪些已有散文，不生成新文本；仍是静态 HTML 抽取，不执行脚本，因此脚本生成的 DOM 与 Shadow DOM 不在本函数范围内（`research` 对含脚本/iframe/声明式 shadow root 的薄壳 HTML 会先用本地无头浏览器渲染并把开放 shadow root 与同源 iframe 拼平，再把合成 HTML 交给本函数）。

## 目录

| 目录 | 放什么 |
| --- | --- |
| `transport/` | HTTP 客户端循环（`client`）、响应 framing（`http`）、代理（`proxy`）、TLS（`tls`）、URL 规则（`url`） |
| `convert/` | `html`：HTML 到文本的转换，不属于传输层 |

`src/lib.rs` 只放模块清单和 re-export；旧的顶层模块名由 `lib.rs` 重导出。

## 公开面

`Client` 的 `get`/`post`/`post_json`/`post_json_with_headers`；`ClientOptions`（`timeout`、`max_bytes`、`user_agent`、`max_redirects`、`ca_file`、`proxy`）；`Proxy`（`parse`、`address`、`authorization`）；`Response`（`status`、`headers`、`url`、`body`、`truncated`、`text()`、`header()`、`is_success()`、`error_summary()`）；`Url`（`parse`、`join`、`origin`、`request_target`、`absolute_target`）；信任根 `Roots` 与共享 TLS 流 `TlsStream`（`new`，由 `read`/`write` 驱动同一套握手与取消轮询）；`to_text`；`article_text`；`status_slug`；以及给需要直接讲线格式的测试用的底层 `connect`/`connect_via`/`read_head`/`Body`。

## 依赖与边界

依赖预算是有意为之的：`rustls` + `rustls-pki-types` + `webpki-roots`，别的一概不要。`h-agent-llm` 的 provider 传输直接复用这里的 `Roots` 与 `TlsStream`，所以二进制里只有一份 TLS 实现，而不是两份；两边只在错误措辞、截止时间与 HTTP 分帧上保留各自边界。

非 2xx 状态码是**数据**，不是错误：响应带着状态码返回，由调用方决定。只有传输层失败——DNS、TLS、连接、deadline——才是 `Err`。已经到达一些字节后在传输中途断掉的响应体，以 `truncated` 返回而不是被丢弃，因为一个「大体成功了」的 200 比什么都没有更有用。

连接会尝试域名解析出的**每一个**地址，而不是只试第一个。Windows 上 `localhost` 和 `github.com` 都常把 IPv6 排在前面；一台没有 IPv6 路由的机器如果只连第一个地址，就会在 IPv4 明明可达的情况下超时。

代理只支持 `http://[user:pass@]host[:port]`：HTTPS 目标先发 `CONNECT host:port`，收到 2xx 后才开始 TLS；HTTP 目标直接在代理连接上发绝对 URL，并带 `Proxy-Authorization`。userinfo 里的 `%HH` 会先解码，只写用户名时补一个空密码分隔符。`https://` 代理会需要第二套 TLS 配置，所以明确拒绝而不是当成明文 HTTP 降级。`Client::new` 在 `ClientOptions.proxy` 为空时读取 `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`（大小写都认），环境代理自动绕过 loopback 并遵守 `NO_PROXY`；显式传入的 `Proxy` 是操作者的决定，会应用到所有目标、忽略 `NO_PROXY`。

凭据永远不进 URL。`post_json_with_headers` 存在的目的就是 `Authorization` 头，而当重定向离开原始 origin 时凭据会被丢掉——否则一个搜索 key 会跟着 `Location` 跑到写它的人那里去。`User-Agent`、`Accept`、`Accept-Language` 这类浏览器形状的头不随 origin 丢弃：Bing 会把 `www.bing.com` 重定向到 `cn.bing.com`，没有它们会直接 400。

## 不要做

- 不要加 async 运行时或 HTTP crate；整件事的意义就是一条小到可以审计的请求路径。
- 不要把状态码变成 `Err`；404 意味着什么由工具层决定。
- 不要在仍然发送调用方凭据的情况下，跟随重定向到另一个 origin；只有浏览器形状的头可以跟过去。
- 不要同时写默认请求头和调用方同名请求头：重复的 `User-Agent` 会让一些搜索站点直接 400。
- 不要让 `to_text` 或 `article_text` 长成一个 HTML 解析器。它们是无依赖的散文提取器；真正的解析器是一项依赖，也是大得多的攻击面。