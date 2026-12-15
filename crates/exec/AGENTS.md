# Exec 目录规则

`crates/exec` 是 L1 进程原语：把一个命令变成一个可观察、可终止的进程树，并提供桌面截图/输入。它不知道 shell 语义、工具、会话或沙箱实现。

## 放置

- 新文件先选 `src/process/` 或 `src/desktop/`；`src/lib.rs` 只保留公开面、模块清单和真正跨两类的主实现。
- 子进程启动、stdin、输出捕获、编码、环境、进程树/进程组、PTY 放 `process/`。
- 窗口枚举/聚焦、桌面截图、键鼠输入放 `desktop/`。
- 平台选择器（`cmdline.rs`、`pty.rs`、`tree.rs`）和对应的 `*_windows.rs` / `*_unix.rs` / `*_unsupported.rs` 必须留在 `process/` 同一层；`#[path]` 是相对选择器所在目录解析的。
- 测试跟源文件放在同一个文件；真实子进程/ConPTY 测试留在 `crates/exec/tests/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "process/<file>.rs"]` 或 `#[path = "desktop/computer.rs"]` 指向实现，模块名保持 `crate::process`、`crate::computer`。
- `Command`、`Result`、`Runner`、`Pipe`、`Sandbox`、`PtyOptions` 等公开类型继续从 crate 根导出。
- 平台文件只在 `cfg` 分支里编译；不要让 `process/` 之外的文件直接引用它们。

## 边界

- 非零退出码是数据，不是 `Err`；只有启动失败、超时、取消、非法参数和 sandbox 拒绝才报错。
- PTY 在 Windows 是真实 ConPTY，其他平台返回 typed unsupported，不退化成管道。
- exec 不知道任何具体沙箱实现，只暴露 `Sandbox` trait。
- 门禁：`cargo test -p haijiawe-exec`、`cargo clippy -p haijiawe-exec -- -D warnings`、`cargo run -q -p archcheck --offline`。
