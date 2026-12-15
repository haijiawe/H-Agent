# Subagent 目录规则

`crates/subagent` 是 L2 子代理执行层：一个有界并发池、全新的 child 会话日志、持久身份、取消和跨进程后端。它不依赖 CLI/server，也不持有父会话的 transcript。

## 放置

- 新文件先选 `src/catalog/`、`src/lifecycle/`、`src/runner/`、`src/tool/` 中的一个。
- `src/lib.rs` 只保留模块清单和公开 re-export；不要往 `src/` 根新增实现文件。
- 目录/名字/descriptor/权限放 `catalog/`；child 日志、归档、续跑、锁和取消放 `lifecycle/`；真正跑 child 的池、后端、provider、worktree、timing 放 `runner/`；工具 schema、结构化输出和错误码放 `tool/`。
- 测试跟源文件放在同一个文件；跨进程/端到端测试留在 `crates/subagent/tests/`。

## 模块路径

- 每个模块在 `src/lib.rs` 用 `#[path = "<dir>/<file>.rs"]` 指向实现，模块名仍在 crate 根，例如 `pub mod runner;`。
- 不要改 `crate::subagent::runner`、`crate::subagent::tool` 等调用路径；`crate::continuation` 这类 crate 内引用也依赖平面命名。
- `Runner`、`Options`、`ChildRun`、`Timing` 等公开类型继续从 crate 根 re-export；搬文件不改变 API。

## 边界

- 不引入 async 运行时；取消靠 `Canceller`，child 在 stream 边界轮询。
- child 不继承 approver：`Decision::Ask` 必须 fail closed。
- child 只看自己的 prompt，不读父会话 transcript；日志是唯一真相。
- 门禁：`cargo test -p haijiawe-subagent`、`cargo clippy -p haijiawe-subagent -- -D warnings`、`cargo run -q -p archcheck --offline`。
