# Sandbox 目录规则

`crates/sandbox` 是 L1 进程围栏：决定这台机器能限制什么，并安装对应的执行器。它不知道会话、工具或模型。

## 放置

- Windows Job Object / AppContainer、Linux Landlock、macOS Seatbelt、no-op 和不支持平台放 `src/platform/`。
- 模式与路径到 `Spec` 的解析放 `src/policy/`。
- `src/lib.rs` 只放公开面（`Mode`/`Spec`/`Support`/`Enforcer`）、跨平台装配和常量。
- 平台实现只在 `cfg(target_os)` 下编译；测试跟源文件放在同一个文件，真实系统调用测试留在 `crates/sandbox/tests/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "platform/<file>.rs"]` / `#[path = "policy/resolve.rs"]` 指向实现，模块名保持 `crate::appcontainer`、`crate::job_windows`、`crate::resolve`。
- 不要改 `crate::appcontainer`、`crate::windows` 等调用路径；`appcontainer.rs` 和 `job_windows.rs` 之间有 `super::` 引用。
- 公开类型继续从 crate 根导出；新增平台时同时补 `cfg` 分支和 `unsupported` 回退。

## 边界

- `full-access` 是明确声明的 no-op；其他模式必须真的执行，做不到就返回 `Unavailable`，绝不静默降级。
- 一个执行器不能声称它没有安装的限制；`Support` 的每个维度都要有真实机制。
- 门禁：`cargo test -p haijiawe-sandbox`、`cargo clippy -p haijiawe-sandbox -- -D warnings`、`cargo run -q -p archcheck --offline`。
