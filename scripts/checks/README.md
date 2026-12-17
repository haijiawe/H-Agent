# scripts/checks

零依赖的 Node 检查脚本；`check.ps1`、`Makefile` 与 CI 从这里调用。

- `check-links.cjs`：markdown 相对链接与反引号仓库路径
- `check-translations.cjs`：契约原文与 `.zh.md` 结构一致
- `check-doc-counts.cjs`：文档、crate、事件与语料计数
- `check-protocol.cjs` / `check-protocol.test.cjs`：协议字段对齐与自测
- `check-quality.cjs` / `check-quality.test.cjs`：生产代码质量预算与自测
- `check-plugin-example.cjs`：示例插件可加载

从仓库根运行，例如 `node scripts/checks/check-links.cjs`。