# sandbox — 真实进程沙箱

把 `read-only` / `workspace-write` 真正安装到工具启动的子进程上，安装失败就拒绝运行。

- 源码：`crates/sandbox`、`crates/runtime`
- 入口：`tool_sandbox_with_spec`、`RuntimeOptions::exec_sandbox`