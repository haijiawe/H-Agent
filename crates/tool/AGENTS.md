# Tool 目录规则

`crates/tool` 是 L2 工具层：`Tool` trait、注册表、执行器、策略、审批和内建工具。它不写事件日志，也不依赖 agent/server/session。

## 放置

- 工具契约放 `src/boundary/`；审批、asker、batch、executor、registry、远端 shell、截断、状态目录常量 `state.rs` 放 `src/execution/`；路径、策略、receipt 放 `src/safety/`；LSP 放 `src/lsp/`。
- 内建工具先选 `src/builtin/files/`、`src/builtin/runtime/`、`src/builtin/media/`、`src/builtin/data/`、`src/builtin/charts/`、`src/builtin/office/`、`src/builtin/web/`、`src/builtin/workspace/`、`src/builtin/session/` 中的一个。
- `src/lib.rs` 只保留模块清单和公开 re-export；`src/builtin/mod.rs` 只保留内建工具清单、`Options`、`all()` 和跨工具 re-export；不要往两个根新增实现文件。
- 多个工具共用的纯 helper 放到被最多工具使用的目录，优先 `src/execution/` 或 `src/safety/`；不要为了“共享”把它放回 `src/` 根。
- 测试跟源文件放在同一个文件；跨工具集成测试留在 `crates/tool/tests/`。

## 模块路径

- 每个模块在 `src/lib.rs` 用 `#[path = "boundary/<file>.rs"]` / `#[path = "execution/<file>.rs"]` / `#[path = "safety/<file>.rs"]` 指向实现，模块名仍在 crate 根，例如 `pub mod policy;`。
- 每个内建工具在 `src/builtin/mod.rs` 用 `#[path = "<dir>/<file>.rs"]` 指向实现，模块名仍在 `builtin` 下，例如 `pub mod fs;`。
- 不要改 `crate::policy`、`crate::registry`、`crate::builtin::fs` 等调用路径；`super::*` 和 `crate::builtin::...` 都依赖这个平面命名。
- `browser_helper.mjs` 与 `browser.rs`、`browser_session.rs` 同目录，`include_str!("browser_helper.mjs")` 才能直接工作。

## 边界

- 新增工具要同时在 `src/safety/policy.rs` 里给规则；没被点名的工具会被兜底规则拒绝。
- 工具结果必须经过 `truncate`；不要产出无界输出。
- 没有对应能力时不要注册平台工具：缺一个工具是可发现的，一个永远失败的工具不是。
- 门禁：`cargo test -p h-agent-tool`、`cargo clippy -p h-agent-tool -- -D warnings`、`cargo run -q -p archcheck --offline`。
