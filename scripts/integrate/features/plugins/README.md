# plugins — 外部插件与自定义工具

这个模块把“别的项目自己的工具”接进 H-Agent。三条通用路径共用同一个工具注册表、工作台过滤和 `tool_search` 长尾机制：

## 1. 进程外插件（任意语言）

适合 Node、Python、Go、Rust 或原生可执行文件。插件是 `<dataDir>/plugins/<name>/plugin.json` 加一个入口脚本/程序，宿主通过 stdin/stdout 说 JSON-RPC 2.0；插件不能直接访问宿主内存。

```bash
h-agent plugin doctor                 # 看插件根目录和可用运行时
h-agent plugin new my-tool            # 生成可运行骨架（node / python / exec）
h-agent plugin new my-panel --ui      # 同时生成 ui/index.html 与 contributes.ui 面板声明
h-agent plugin new my-tool --runtime python
h-agent plugin call my-tool greet --args '{"name":"world"}'
h-agent config set plugins.enabled '["my-tool"]'
```

- 最小完整样例：`examples/plugins/hello/`
- 协议：`crates/plugin/PROTOCOL.md`
- 注册进模型工具表的名字是 `<plugin>.<tool>`（例如 `my-tool.greet`），不会和内置工具撞名。
- 插件默认关闭；只有 `Config.plugins.enabled` 里点名的插件才会全局启动，**或者**被当前模式的
  `WORKBENCH.md` 的 `plugins: [..., my-tool]` 引用而在该模式内激活。插件根目录默认
  `<dataDir>/plugins`，可用 `plugins.dir` 覆盖；`<dataDir>/market/bundles` 作为第二扫描根。
- 模式引用但缺失/加载失败的插件会拒绝构建。模式级配置写在
  `<dataDir>/workbenches/<slug>/plugins.json`：`{"my-tool": {"config": {...}, "env": {...},
  "permissions": [...]}}`；`permissions` 只能缩小清单声明的权限，`config` 随 `initialize`
  下发，`env` 显式注入。插件私有目录为 `<dataDir>/plugin-data/<name>`（`H_AGENT_PLUGIN_DATA`）。
- 权限：`read_prompt`/`read_tool` 控制钩子能看到什么；`read_env` 才继承宿主完整环境变量，
  默认只保留解释器/系统必需变量；`filesystem` 决定可写插件目录与私有数据目录，否则只读；
  `network` 决定联网许可。宿主有 OS 沙箱后端时会按这些声明隔离插件子进程；`spawn` 目前
  只是声明展示。
- 插件也能贡献 prompts 和 before_turn / before_tool / after_tool hooks；没有声明权限时宿主会跳过对应 hook 并留说明。
- 同一份 `plugin.json` 可声明 `contributes.ui: {entry, title}`，把静态界面放在 `<name>/ui/`，与工具共用
  一个包；`h-agent` 设置页的「插件目录」统一列出三类来源并支持一键重扫（`POST /api/plugins/reload`）。
  旧 `<dataDir>/ui-plugins/<name>/plugin.json` 布局继续兼容。
- 设置 → 能力 → 插件内嵌了插件市场，可搜索、一键安装/卸载；安装/卸载会推进能力纪元，下一轮
  自动生效。源码或内嵌前端改动使用 `h-agent source stage|verify|promote|rollback` 两槽闭环，
  旧源码保留在 `<dataDir>/source/backup`。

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