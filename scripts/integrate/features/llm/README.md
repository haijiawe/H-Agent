# llm — 内置模型客户端

OpenAI 兼容、Anthropic Messages、Gemini 与 OpenAI Responses 四条线路，含流式、取消、用量与缓存策略。

- 源码：`crates/llm`
- 入口：`h_agent_kernel::Provider`、`Client::new`