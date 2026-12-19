# basic — 基础层（必选）

事件日志、模型 Provider 接口与回合循环，所有宿主都要接入。安装向导在 `kernel` 模式下必选依赖 `h-agent-kernel`。

- 配置来源：`crates/config`
- 门面与循环：`crates/kernel`、`crates/agent`、`crates/session`、`crates/core`
- 入口：`crates/kernel/src/lib.rs` 的 `pub use` 公共面