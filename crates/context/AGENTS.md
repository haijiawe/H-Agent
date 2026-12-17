# context/src 的放置规则

`context` 是纯数据结构与规则层：不读文件、不起线程、不调用模型。

- `compression/`：可寻址压缩本身。`block` 定义区间、摘要和重叠规则；`wire` 定义 `context/compressed` 事件和 surface op 的编码。两者一起改，否则计划与日志会漂移。
- `ledger/`：登记已压缩区间，回答“这段是否已被隐藏”和“摘要里有没有这个词”。
- `prune/`：工具输出的裁剪规则，和 block 的“可还原压缩”不是同一件事。
- `sources/`：提示侧上下文（当前时间与 `@path` 引用文件）；`render` 是纯函数，不读工作区以外的路径。

`src/lib.rs` 只放模块清单和 re-export；旧的 `h_agent_context::block` / `wire` 路径由重导出保留。
