# CLI 目录规则

`crates/cli` 是 L3 二进制 crate。用户看到的是 `agent <command>`；代码按命令所属的功能域分目录。

## 放置

- 新文件先选 `src/chat/`、`src/memory/`、`src/office/`、`src/collaboration/`、`src/market/`、`src/admin/`、`src/delivery/`、`src/eval/`、`src/remote/`、`src/goal/`、`src/shared/`、`src/auth/`、`src/workspace/`、`src/web/` 中的一个。
- 不要往 `src/` 根新增 `.rs`；根只放 `lib.rs`、`main.rs` 和已有的 `habit/`、`self_cmd/`（模块名仍为 `selfcmd`）。
- 跨命令复用的适配器放 `src/shared/`；只服务一个命令的实现留在该命令目录。
- 测试跟源文件同文件（`#[cfg(test)] mod tests`）；跨 crate 的集成测试留在 `crates/cli/tests/`。

## 模块路径

- `src/lib.rs` 是唯一模块清单。每个模块用 `#[path = "<dir>/<file>.rs"]` 指向功能目录（目录入口是 `self_cmd/mod.rs`），但模块名仍保持在 crate 根，例如 `pub mod chat;`；新建或重命名模块文件时用 snake_case，比如 `config_cmd.rs`、`session_cmd.rs`。
- 不要为了搬文件改 `crate::chat`、`crate::memorycmd` 这类调用路径；外部依赖 `h_agent_cli::evalcmd` 等也依赖这些平面路径。
- 移动文件时同步更新 `lib.rs` 的 `#[path]`、README 的目录表和所有文档里的完整路径。

## 边界

- `USAGE` 是冻结契约（`docs/contracts/cli.md` §2.2），不要改字节；新增命令先改契约和测试。
- `main.rs` 只做 stdio 与退出码适配；行为放库，测试才能不 spawn 进程。
- 需要跑 CLI 门禁时：`cargo test -p h-agent-cli`，再加 `cargo fmt --all -- --check` 和 `cargo clippy -p h-agent-cli -- -D warnings`。
