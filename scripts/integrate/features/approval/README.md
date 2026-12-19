# approval — 审批与追问

`Approver` 处理工具审批，`Asker` 注册 `ask_user`；没人可问时默认拒绝（fail closed）。交互式宿主负责把界面回答映射为批准/拒绝。

- 工具策略与追问：`crates/tool`、`crates/tool/src/execution/asker.rs`
- 浏览器宿主审批与超时：`crates/cli/src/web/approvals.rs`