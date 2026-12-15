# LLM 目录规则

`crates/llm` 是 L2 模型适配层：冻结的 `Provider` 契约、四种线格式、fallback 和前缀闸门。只用阻塞 socket，没有 async 运行时。

## 放置

- 线格式（OpenAI 兼容、Anthropic、Gemini、Responses）和共用 SSE 放 `src/providers/`。
- fallback 轮转和 `GatedProvider` 放 `src/routing/`。
- `Provider`/`Stream`/`Request`/`Message`/`Delta` 等契约与缓存策略放 `src/contract/`。
- `src/lib.rs` 只放模块清单和公开 re-export；不要往根新增实现文件。
- 测试跟源文件放在同一个文件；需要按路径包含 provider 源文件的集成测试留在 `crates/llm/tests/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "providers/<file>.rs"]` / `#[path = "routing/<file>.rs"]` / `#[path = "contract/<file>.rs"]` 指向实现，模块名仍在 crate 根。
- 不要改 `crate::sse`、`crate::anthropic`、`crate::gate` 等调用路径；`openai.rs` 直接引用 `crate::anthropic`/`crate::gemini`/`crate::responses`。
- 公开类型继续从 crate 根 re-export；新增 provider 时同时更新 `Api` 分支和 `openai.rs` 的分派。
- `tests/openai.rs` 的 `#[path = "../src/providers/<file>.rs"]` 必须跟实际目录一致。

## 边界

- 不引入 async 运行时；provider 在调用线程上阻塞。
- 四条线路写出的日志字段必须一致；provider 特有选项留在 provider 模块。
- 不在第一个 delta 之后 replay 到另一条线路。
- 门禁：`cargo test -p haijiawe-llm`、`cargo clippy -p haijiawe-llm -- -D warnings`、`cargo run -q -p archcheck --offline`。
