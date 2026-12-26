# 工作台模板示例

这里的 `WORKBENCH.md` 可以直接复制到数据目录的 `workbenches/<slug>/WORKBENCH.md`
（默认 `~/.h-agent/workbenches/`），下一轮对话自动出现在工作台列表。新增一套工作台
只需要写这个 Markdown 包，不改 Agent 循环，也不改内核代码。

- `research/`：只读研究模板。组合现有的网页/文件/PDF/表格工具，要求结论绑定来源、片段与时间，
  说明口径冲突和不确定项，交付前核对引用。
- `finance/`：财务/运营核对模板。组合现有的 `data_inspect` / `data_query` / `chart` / 文件编辑
  与 `present`，要求先确认口径，复算勾稽，异常单列，交付可复算结果。

包里的 `tools` 只列当前构建提供的工具名；缺少哪个工具时，装配阶段会按 `missing_tools`
明确报错，不会把它当成可用。`deny` 里的能力不会进入有效工具表，模型没有调用入口。