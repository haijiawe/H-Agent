---
name: h-agent-install
description: 把一个项目接入 H-Agent agent 内核（Rust 同进程嵌入或本机 sidecar）。当用户说“给这个项目装我的 agent 项目 / 接入 H-Agent 内核 / 安装 H-Agent 能力”时使用；必须先询问用户要哪些功能，再按选择安装。
---

# 给项目安装 H-Agent

目标项目里不要一次性把全部能力塞进去。按下面顺序执行，**功能选择必须由用户决定**。

## 1. 先问用户要哪些功能

如果用户没有明确给出接入形态或功能清单，先运行安装器列出目录：

```bash
node <H-Agent>/scripts/integrate/install-agent.mjs --list
```

然后用选择题问用户（基础层已必选，不重复问）。功能清单按模块放在 `<H-Agent>/scripts/integrate/features/<id>/`，每个目录有 `feature.json` 与 `README.md`，需要了解某项能力时直接读对应目录。

1. **接入形态**：`kernel`（项目是 Rust，同进程嵌入 `h-agent-kernel`）还是 `sidecar`（任意语言，用 `h-agent web` + 协议 1，开箱拿到完整产品面）。
2. **可选功能**（可多选）：`llm` 内置模型客户端、`tools` 工具执行与 MCP（含跨工具配置导入）、`plugins` 外部插件与自定义工具（stdio JSON-RPC 插件 / MCP / Rust `Tool`）、`ptc` PTC 语句级脚本工具 `run_script`（含只暴露 `run_script` 的 `ptc.root` 根模式与紧凑 SDK 摘要）、`sandbox` 真实进程沙箱、`workbench` 工作台能力包与 `context.progressUpdates` 进度提示、`approval` 审批与追问、`hooks` 事件观察与钩子、`store` 跨会话 SQLite 检索、`multi-agent` 多智能体与长任务、`periphery` 通用外围能力、`sidecar-ui` 完整产品面。
3. 也可以请用户直接选预设：`minimal`（基础 + 模型客户端）、`coding`（编码/办公助手）、`full`（全部）。

用户没选的功能不要擅自加。用户选 `multi-agent` 或 `sidecar-ui` 时，提醒 kernel 模式不包含完整产品面，若项目不是 Rust 或想要现成 UI，建议改选 `sidecar`。

## 2. 按用户选择安装

在同一项目里运行（把 `<H-Agent>` 换成 H-Agent 源码/安装目录，把 `<project>` 换成当前项目目录）：

```bash
node <H-Agent>/scripts/integrate/install-agent.mjs \
  --target <project> \
  --mode <kernel|sidecar> \
  --features <用户选的 id，逗号分隔，可含预设名> \
  --h-agent <H-Agent>
```

不确定路径时先 `--dry-run` 给用户看要写什么，再正式执行。

安装器会：

- 写 `.h-agent/integration.json`（所选形态、功能、依赖清单，重复运行安全）；
- 写 `H-AGENT-INTEGRATION.md`（本项目的接入步骤）；
- `kernel` 模式：往 `Cargo.toml` 的 `[dependencies]` **只追加**所选功能需要的 `h-agent-*` path 依赖，并生成 `src/h_agent_integration.rs` 骨架；
- `sidecar` 模式：不改 `Cargo.toml`，按 `H-AGENT-INTEGRATION.md` 用 `h-agent web` 启动。

如果 `h-agent web` 不在 PATH，先让用户确认 H-Agent 可执行文件位置，或按 H-Agent 仓库 `docs/guides/33-integrating-kernel.md` 用 cargo 构建。

## 3. 装完验证并收尾

1. `kernel` 模式：在 crate 根加入 `pub mod h_agent_integration;`（或告诉用户加），运行 `cargo check`；失败时把真实报错报给用户，不要声称已通过。
2. `sidecar` 模式：运行 `H-AGENT-INTEGRATION.md` 里的启动命令（或 `--help` 验证二进制存在）。
3. 汇报：选了哪些功能、写了哪些文件、验证命令与结果；未选的功能保持关闭。