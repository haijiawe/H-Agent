---
dir: crates/runtime
layer: L3
role: reusable agent runtime assembly; owns the bridge, context-tool and wiring modules
public: [bridges, context_tools, wiring, harness, build, BuildOptions, WiredTools, McpAuth, Runtime, RuntimeOptions, Harness]
may_import: [agent-evolution-agent, agent-evolution-config, agent-evolution-context, agent-evolution-core, agent-evolution-exec, agent-evolution-experts, agent-evolution-llm, agent-evolution-mcp, agent-evolution-net, agent-evolution-plugin, agent-evolution-session, agent-evolution-skill, agent-evolution-subagent, agent-evolution-team, agent-evolution-tool, agent-evolution-workbench]
must_not:
  - import agent-evolution-cli or agent-evolution-server
  - own CLI argument parsing or UI state
  - claim a capability that is not registered by the caller
gate: cargo run -q -p archcheck --offline
---

## 目录

| 目录 | 放什么 |
| --- | --- |
| `bridges/` | 把 MCP、插件、子代理等能力桥成工具 |
| `context_tools/` | 上下文压缩/检索暴露给模型的工具 |
| `wiring/` | `build` 装配层：选项、MCP 认证、已接线工具的汇总 |

## 做什么

这里是可复用 agent runtime 的装配层。CLI 仍然拥有命令、OAuth 登录和 memory 的
产品接线；这个 crate 只接收已经配置好的 provider、workspace、data dir、approver、
sandbox、MCP auth 和可选 memory tool，负责把工具与桥接能力装在一起，供其他宿主复用。

当前已经迁入 `bridges`、`context_tools` 和 `wiring`。CLI 通过 `Runtime::build(RuntimeOptions)` 使用它们，
所以 `agent-evolution chat`/`agent-evolution web` 的行为不变；`wiring::build`/`BuildOptions`/`WiredTools`
仍然公开，作为迁移窗口内的低层实现。

## 公开面

稳定入口是 `Runtime::build` 与 `RuntimeOptions`；`Runtime` 暴露 `executor`、`runner`、`catalog`、`names`、
`registry`、`policy`、`plugins`、`hooks`、`notes`、`close`，并保留 `as_wired`/`into_wired` 给尚未迁移的调用方。
如果宿主还要跑一轮对话，用 `Harness::new(runtime, agent_options)`：它把 `runtime.runner()` 填进
`Options::tools`、把插件 hooks 追加到调用方 hooks 之后，再构造 `Agent`；`harness.run(text)` 就是一轮。
`bridges`、`context_tools`、`wiring` 模块，以及 `build`、`BuildOptions`、`WiredTools`、`McpAuth` 仍可用。
`McpAuth` 是宿主注入点：交互式 OAuth 留在 CLI，runtime 只要 token。

## 依赖与边界

只允许依赖 L0–L2 的产品 crate。`agent` 仍然只认识 `ToolRunner`，不认识 `tool`；
`runtime` 负责把 `tool` 的执行器桥接给 `agent`。MCP 子进程、插件宿主和团队 worker
的生命周期由 `runtime` 的持有者负责关闭。

## 不要做

- 不要 import `agent-evolution-cli` 或 `agent-evolution-server`；那会把产品壳重新拖回基础层。
- 不要在库里解析命令行、弹浏览器 OAuth 或打印到 stderr；这些由宿主适配器做。
- 不要把 `memory` 直接接到 `server` 的路由上；memory 存储应下沉为独立接口或 L2 crate。
