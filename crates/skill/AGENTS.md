# skill/src 的放置规则

- `support/`：只放多个读取器可能共用的机械层：frontmatter 解析、文件读取、错误类型、引用/路径工具。这里不决定“技能是什么”。
- `scanner/`（`scanner/mod.rs`）：扫描技能目录、读取 `SKILL.md`、去重并构造 `Set`。
- `src/lib.rs` 只放模块清单和 re-export。

新文件先问：它是“读 Markdown 的机械层”还是“技能发现语义”？前者进 `support/`，后者进 `scanner/` 或新域。
