# Team 目录规则

`crates/team` 是 L2 并行 worker 层：共享任务板、每 worker 邮箱、调度器和确定性报告。它不知道模型、provider、网络或 async 运行时。

## 放置

- 任务板、mailbox、journal、任务图预检、只读投影放 `src/board/`。
- `run` 调度器、并发上界、worker 规格、`WorkerRunner` 接缝和 `workflow` 执行放 `src/execution/`；运行记录 `RunStore` 已抽到 `h-agent-run` crate，这里只 re-export。
- `src/lib.rs` 只放模块清单、公开 re-export 和真正跨两块的共享约束。
- 测试跟源文件放在同一个文件；跨 board/run 的端到端测试留在 `crates/team/tests/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "board/<file>.rs"]` / `#[path = "execution/<file>.rs"]` 指向实现，模块名仍在 crate 根。
- `task_graph.rs` 使用 snake_case 文件名，与模块名一致；`#[path]` 指到 `board/task_graph.rs`。
- 不要改 `crate::board`、`crate::run`、`crate::task_graph` 等调用路径；公开类型继续从 crate 根 re-export。

## 边界

- 任务认领必须带 `expected_revision`，CAS 冲突是 `conflict`，不是静默覆盖。
- worker 没在跑也有 inbox；先发消息、后启动是正常路径。
- 失败是数据：进 `Report::problems` 或单个 worker 的 `ok=false`，不要因为三个成功两个失败就整体 `Err`。
- 门禁：`cargo test -p h-agent-team`、`cargo clippy -p h-agent-team -- -D warnings`、`cargo run -q -p archcheck --offline`。
