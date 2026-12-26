---
dir: crates/llm
layer: L2
role: provider contract and SSE clients for OpenAI-compatible, Anthropic Messages, Gemini and Responses APIs
public: [Provider, Stream, Request, Message, ToolSpec, Delta, Usage, Aggregator, ProviderError, Client, Options, Api, OpenAiStream, Canceller, CacheMode, CacheScope, CachePolicy, policy_for, host_key, tools_fingerprint, GatedProvider, prefix_group_key, GATE_WAIT]
may_import: [h-agent-core, h-agent-net]
must_not:
  - import a crate from a higher layer
  - claim behaviour that does not exist yet
gate: cargo run -q -p archcheck --offline
---

## 做什么

模型适配层：一个产出 delta 的 `Provider` trait，以及四个共用同一套 TCP/TLS、HTTP 分帧、取消与 SSE 读取的线格式实现：OpenAI 兼容 `/chat/completions`（`H_AGENT_PROVIDER` 未设时的默认）、Anthropic Messages `/messages`（`H_AGENT_PROVIDER=anthropic`）、Gemini `models/{model}:streamGenerateContent?alt=sse`（`H_AGENT_PROVIDER=gemini`）与 OpenAI Responses `/responses`（`H_AGENT_PROVIDER=responses`）。provider 在调用线程上用阻塞 socket——没有 async 运行时。明文 `http://` 走 `std::net::TcpStream`；`https://` 复用 `h-agent-net` 的共享 `TlsStream` 与 `Roots`（固定的 `webpki-roots` CA 包），provider 只保留自己的错误措辞与关闭文案。响应体分帧（`Content-Length`、chunked、取消标志）复用 `h-agent-net` 的 `Body`/`BodyMode`，并保留 provider 自己的关闭文案。

Anthropic 适配器把 system 消息提到顶层 `system`，把连续 tool result 合并成一条 user 消息，并解码 `message_start`/`content_block_delta`/`message_delta`/`message_stop`；tool_use 的 `input_json_delta` 仍走同一个 `Aggregator`。Gemini 适配器用 `contents`/`systemInstruction`/`functionDeclarations`，assistant 是 `model` role，工具结果是 user 的 `functionResponse`，终止看 `finishReason`。Responses 适配器把消息、`function_call` 与 `function_call_output` 编成 `input` items，解码 `response.output_text.delta`、`response.output_item.added`、`response.function_call_arguments.delta`，终止看 `response.completed`/`failed`/`incomplete`。四条线路写出的日志字段完全一样。

### 私有 CA

`Options { ca_file: Some(path), .. }` 把 PEM 文件里的证书加进那份固定包，于是由私有 CA 前置的端点无需关闭公共信任就能通过校验。私有根是**叠加在** `webpki-roots` 之上的；公共包从不被替换。CA 文件缺失、不可读或格式损坏，都会作为一个带类型的 `ProviderError` 报出，其消息点名该文件，但绝不打印文件内容（一个证书包可能和私钥放在一起）。配置文件用可选的 `caFile` 键暴露同一个开关。证书读取、PEM 解析与 TLS 握手都走 `h-agent-net::Roots` / `TlsStream`，provider 只在最外层把错误映射回 `ProviderError`。

### 短期 token

`Options { api_key_provider: Some(Arc::new(|| ...)), .. }` 让每条请求在写头之前取一次凭证，而不是在 `Client::new` 时固定。`h-agent auth` 用它把 OAuth refresh token 换成 access token；长命的 `h-agent web` 不会在启动时钉住一个一小时后过期的 token。返回 `Err(String)` 会变成一条 `transport` 错误，消息只含提供方给的诊断，不含 token 本身。带 provider 时四种线路都发 `Authorization: Bearer`——OAuth 的凭证格式与静态 API key 不同，Anthropic 的静态 key 仍走 `x-api-key`，Gemini 仍走 `x-goog-api-key`。

订阅端点不是另一种线路，只是在同一方言上加约束：`Options.system_prefix` 在 Anthropic body 的 system 最前面放 Claude Code 身份语，`Options.extra_headers` 补 `anthropic-beta`/`user-agent`/`x-app`；`Api::Codex` 仍编 Responses body，但多写 `store:false`，并从 access token 的 `https://api.openai.com/auth.chatgpt_account_id` claim 生成 `chatgpt-account-id`，再加 `OpenAI-Beta: responses=experimental` 与 `originator`。这些值只在真实订阅登录时由 CLI 填入，普通 API key 路径不受影响。

### 前缀缓存的能力表

`cache.rs` 只回答一个问题：**这条线路对前缀缓存承诺了什么**。`CacheMode`（automatic/explicit/unknown）、`CacheScope`（shared/account/unknown）、`CachePolicy`（再加 TTL、静态前缀、是否允许改写历史），内置表里只有厂商文档明确写过的三行（`api.openai.com`、`api.deepseek.com`、`api.anthropic.com`），**都不允许改写历史**；不认识的 host 一律是 `UNKNOWN`，也就是「不知道，因此不许可」。`host_key` 把 base URL 归一成 host（保留端口，IPv6 字面量不吃端口剥离），`tools_fingerprint` 按请求顺序串 name/description/规范 JSON schema 再取指纹。这张表是**声明**，不是探测：它不猜供应商行为，只让循环与 `h-agent trace` 有同一个可引用的答案。`mode = explicit` 时，`anthropic.rs` 在 system、最后一个工具、最后一条消息的最后一个内容块各发一个 `cache_control:{"type":"ephemeral"}` 断点；`automatic` 与 `unknown` 的请求字节不变。

### 路由能力预检（G05 试点，显式开启）

`routing/preflight.rs` 把一次请求需要的模态（文本/图片/音频/视频）、工具调用、隐私与预算，与每条线路的 `RouteProfile` 对照，输出带逐条解释的 `RoutePlan`。能力是三态：`Supported` / `Unsupported` / `Unknown`；空模型目录只表示未发布，不能当成支持。`RouteProfile::from_model_info` 只把目录明确列出的能力标成支持，`RouteProfile::wire` 只声明线格式结构性事实（OpenAI/Responses/Anthropic 不支持内联视频，Gemini 支持三种附件），不会替模型猜。`Fallback::with_policy` 才启用预检，未开启时原有轮转字节不变；启用后只尝试通过预检的线路，被拒线路连 `stream()` 都不会调用。文本线路收到视频时，严格策略直接拒绝并列出 `modality video: unsupported`；`RoutingPolicy { allow_substitution: true, .. }` 才允许降级为显式省略说明，并在计划里记入 `substitutions`，且排在完整支持线路之后。`local_only` 只允许声明 `LocalOnly` 的线路，云端与隐私未知都拒绝；预算同时检查上下文窗口与输入价格，设置了价格上限时未知价格按“不可证明在预算内”拒绝，未设上限时未知价格排在已知价格之后。预检仍然遵守原有不变量：首个非空 delta 之后绝不切换线路重放。

### 并发冷启动闸门

`gate.rs` 的 `GatedProvider` 只在 `static_prefix` 为真且 mode 已知时包住线路：同 `provider + model + system 指纹 + tools 指纹` 的并发请求，第一个当 leader，后来者最多等 2.5 秒；leader 首个流事件到达即放行。它不改变 wire 字节，也不把 user message 放进分组键；`ttl_ms` 缺失时只协调当前一波。CLI 的 `build_provider` 用 `cachewire::policy` 逐条线路决定包不包，未声明的线路完全不受影响。分组键是完整的 system+tools：team worker 目前两者为空，所有 worker 会同组；能否命中取决于首条 user message 共享多少前缀，异构专家没有实测。

## 目录

`src/lib.rs` 只保留模块清单和公开 re-export；实现按“线格式、路由、契约”分目录，模块名保持平面路径。

| 目录 | 负责什么 |
| --- | --- |
| `src/providers/` | OpenAI 兼容、Anthropic、Gemini、Responses 的请求/事件映射和共用 SSE 传输 |
| `src/routing/` | fallback 轮转、能力预检和前缀闸门 |
| `src/contract/` | `Provider`/`Stream`/`Request` 等冻结契约与缓存策略 |

`crates/llm/tests/openai.rs` 直接按路径包含 provider 源文件；移动 provider 后要同步那组 `#[path]`。

## 公开面

冻结的 `contract.rs` 面（`Provider`、`Stream`、`Request`、`Message`、`ToolSpec`、`Delta`、`Usage`、`Aggregator`、`ProviderError`），加上 `openai::Client`：四种 `Api` 共用一个阻塞传输，`Options` 选线格式，`openai::OpenAiStream` 解码 SSE，`openai::Canceller` 从另一个线程关掉阻塞读者。`Client::stream_open` 返回具体流类型，好让调用方拿到 `Canceller`。

## 依赖与边界

不要导入 `h-agent-session`：provider 不该知道日志存在，否则「重放一条流」就没法做单元测试。不要加 async 运行时；流在调用线程上读。

## 不要做

- 不要在 `Cargo.toml` 的工作区预算之外加依赖。
- 不要悄悄换成 async，也不要加 SSE/HTTP 客户端 crate：线格式代码故意只用 std + 工作区 TLS。
- 不要让 API key 出现在错误消息或截断的响应体里。