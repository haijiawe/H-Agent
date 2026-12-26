# 37 release 的 `panic = "abort"` 与故障边界（ADR）

**状态：已接受（2026-12-27）。**

评审项 Q04 指出：根 `Cargo.toml` 的 `[profile.release]` 使用 `panic = "abort"`，而
`crates/tool/src/execution/executor.rs`、`crates/agent/src/loop/tool.rs` 等位置用
`catch_unwind`/线程 `join` 把 panic 转成工具错误或 worker 失败。两者在 release 下不等价：
abort 遇到 panic 直接终止进程，`catch_unwind` 分支没有机会运行；debug/测试里的隔离结论
不能直接外推到 release。

## 1. 决定

- **保留 `panic = "abort"`，不改成全仓 unwind。** release 的二进制大小、栈展开开销与
  “内置代码 panic 是宿主 bug”的语义保持不变；本次不为兜底 panic 修改全仓策略。
- **release 的故障边界是进程，不是 `catch_unwind`。** 单工具 `catch_unwind`、并行 batch
  的 `join`、team worker 的 `catch_unwind`、workflow/dispatch listener 的隔离只在 unwind
  构建（debug/测试）下生效，属于诊断/尽力而为能力；release 下内置代码 panic 视为宿主故障，
  整个进程退出，由守护者或用户重启。
- **不受信扩展必须在独立进程。** 第三方插件走 stdio JSON-RPC 子进程；MCP、DSH、Cline/
  OpenCode/VS Code 适配器运行时也由子进程承载。子进程 abort、退出或超时只会让宿主得到
  `child_exited`/`timeout` 等错误，不影响宿主和其它插件；不引入 `cdylib` 或同进程 WASM
  来替代进程边界。
- **原生客户端 UI 仍是受信宿主代码。** `web/src/plugins/runtime.tsx` 的原生插件在宿主
  realm 执行，不能当作不受信子进程隔离；它的信任前提另行约束。

## 2. 实测（2026-12-27）

在仓库外用零依赖探针 crate（Rust 1.100.1 stable，Windows）做受控独立进程对比：子进程内
执行 `std::panic::catch_unwind(|| panic!("simulated in-process worker panic"))`，父进程
只观察子进程结果，不共享任何状态。

| 构建 | 子进程结果 | 父进程 |
| --- | --- | --- |
| debug（`panic = "unwind"`） | `catch_unwind` 捕获 panic，打印 `child survived catch_unwind=true`，退出码 `0` | 存活，读到退出码 `0` |
| release（`panic = "abort"`） | 无 stdout，进程被终止，退出码 `-1073740791`（`0xC0000409`） | 存活，读到退出码 `-1073740791` |

结论：release 下 `catch_unwind` 收不到 panic；只要崩溃发生在子进程，父/宿主仍按正常退出
路径处理。

## 3. 回归与文档

- `crates/plugin/tests/host_it.rs` 新增
  `a_plugin_that_aborts_its_process_does_not_take_the_host_down`：插件在 `tools/list` 中
  `process.abort()`，宿主收到 `child_exited`，另一健康插件仍可继续调用。
- `Cargo.toml`、`crates/tool/src/execution/executor.rs`、`crates/agent/src/loop/tool.rs`、
  `crates/runtime/src/bridges/mod.rs`、`crates/team/src/execution/run.rs` 的注释指向本 ADR；
  `docs/manual/architecture.md` 安全模型补充该边界。
- 回滚点：本改动只涉及注释、文档与测试；若将来决定改 release panic 策略，先更新本 ADR
  与 `Cargo.toml`，再调整相应的错误路径测试。