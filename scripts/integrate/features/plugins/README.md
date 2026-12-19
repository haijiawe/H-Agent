# plugins — 外部插件与自定义工具

这个模块把“别的项目自己的工具”接进 H-Agent。三条通用路径共用同一个工具注册表、工作台过滤和 `tool_search` 长尾机制：

## 1. 进程外插件（任意语言）

适合 Node、Python、Go、Rust 或原生可执行文件。插件是 `<dataDir>/plugins/<name>/plugin.json` 加一个入口脚本/程序，宿主通过 stdin/stdout 说 JSON-RPC 2.0；插件不能直接访问宿主内存。

```bash
h-agent plugin doctor                 # 看插件根目录和可用运行时
h-agent plugin new my-tool            # 生成可运行骨架（node / python / exec）
h-agent plugin new my-tool --runtime python
h-agent plugin call my-tool greet --args '{"name":"world"}'
h-agent config set plugins.enabled '["my-tool"]'
```

- 最小完整样例：`examples/plugins/hello/`
- 协议：`crates/plugin/PROTOCOL.md`
- 注册进模型工具表的名字是 `<plugin>.<tool>`（例如 `my-tool.greet`），不会和内置工具撞名。
- 插件默认关闭；只有 `Config.plugins.enabled` 里点名的插件才会启动。插件根目录默认 `<dataDir>/plugins`，可用 `plugins.dir` 覆盖。
- 插件也能贡献 prompts 和 before_turn / before_tool / after_tool hooks；没有声明权限时宿主会跳过对应 hook 并留说明。

内核模式（Rust）同样通过 `Config` 打开，不需要复制插件宿主：

```rust
let mut cfg = h_agent_kernel::Config::default();
cfg.plugins.enabled = vec!["my-tool".to_string()];
```

## 2. MCP 服务

已有 stdio / HTTP MCP 服务不用改造成插件，直接写进 `Config.mcp` 或用 `h-agent mcp import` 从其他工具导入；工具名带 `mcp__<server>__<tool>` 前缀。详见 `scripts/integrate/features/tools/README.md`。

## 3. Rust 内核里的自定义工具

Rust 宿主把自己的工具实现成 `h_agent_kernel::Tool`，通过 `BuildOptions::builder(...).tool(...)` 注入；必须同时声明 `Class`，让策略知道它是只读还是写入：

```rust
use std::sync::Arc;
use h_agent_kernel::{Call, CallResult, Class, Tool, ToolSpec};

struct MyTool;

impl Tool for MyTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::of("my_tool", "my host project's tool")
    }

    fn call(&self, call: Call) -> CallResult {
        CallResult::ok(format!("got {}", call.args))
    }
}

let builder = h_agent_kernel::BuildOptions::builder(&cfg, provider, model, data_dir, workspace, mode)
    .tool(Arc::new(MyTool), Class::Read);
```

编译级完整示例见 `crates/kernel/tests/host_skeleton.rs`，内核门面见 `crates/kernel/README.md`。

## 跨语言宿主怎么接

- 只想把自己的工具接给 H-Agent 用：走上面的插件或 MCP。
- 想让自己的程序调用 H-Agent 内核：Rust 用 `h-agent-kernel`；其他语言用 `h-agent web` sidecar 协议 1，或 `h-agent sdk` 的 stdio JSON-RPC 2.0（`initialize` / `session/new` / `session/prompt` / 事件通知）。