# experts/src 的放置规则

- `support/`：只放多个读取器可能共用的机械层：frontmatter 解析、文件读取、错误类型、引用/路径工具。这里不决定“专家/团队是什么”。
- `roster/`（`roster/mod.rs`）：专家与团队的业务读取、校验和提示词拼装。
- `src/lib.rs` 只放模块清单和 re-export。

新文件先问：它是“读 Markdown 的机械层”还是“专家/团队语义”？前者进 `support/`，后者进 `roster/` 或新域。
