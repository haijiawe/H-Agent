# workbench/src 的放置规则

- `support/`：只放多个读取器可能共用的机械层：frontmatter 解析、文件读取、错误类型、引用/路径工具。这里不决定“工作台是什么”。
- `pack/`（`pack/mod.rs`）：读取 `WORKBENCH.md`、内置包、工具收窄和目录条目。
- `store/`（`store/mod.rs`）：把工作台包写回磁盘（`Draft` 序列化并回读校验）。
- `src/lib.rs` 只放模块清单和 re-export。

新文件先问：它是“读 Markdown 的机械层”还是“工作台语义”？前者进 `support/`，后者进 `pack/`、`store/` 或新域。
