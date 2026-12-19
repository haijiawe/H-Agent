# workbench — 工作台能力包与进度提示

按用途收窄工具白名单与提示词（general / coding / writing / chat 等），并按 `context.progressUpdates`（默认开启）在带工具的宿主回合里加入多步进度指引：开工前与自然检查点通过 `progress` 工具给 1–2 句进展。

- 工作台数据：`crates/workbench`
- 配置默认值：`crates/config/src/types.rs`
- 提示词装配：`crates/cli/src/memory/memory_prompt.rs`（CLI/Web 宿主）；内核宿主组装系统提示时复用同一规则