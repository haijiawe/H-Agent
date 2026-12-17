# session/src 的放置规则

`session` 拥有唯一事实来源（只追加日志）和从它导出的视图。`src/lib.rs` 只放模块清单和 re-export。

- `log/`：所有会写日志或只操作日志字节的东西。`store` 是追加/读取/锁；`blobs` 是附件块；`fork` 复制完整前缀；`compact` 生成计划并追加摘要；`repair` 修复坏尾；`lease` 是会话的 OS 文件锁与持久 epoch，不改日志行。
- `history/`：所有只读折叠。`projection` 把事件折成 `Snapshot`；`meta` 是与运行时共用的会话级元数据（标题、模型、模式、工作区、结束状态、序号门）；`registry` 是按 `observedSeq` 单次分发、失败隔离的投影注册表；`fold/` 放共享事件解码与按领域拆开的独立投影单元（`TurnState`、`TurnHistory`、`TurnPreviews`、`ApprovalProjection`、`UsageProjection`），读者只组合自己需要的单元；`view` 生成会话标题和状态；`decision` 跟踪审批决定。这里不许写文件，也不许引入新的状态。

旧平面模块名由 `lib.rs` 重导出，外部调用方仍可用 `h_agent_session::store` 等路径。新文件先判断它“写日志”还是“读日志”：写进 `log/`，读进 `history/`。
