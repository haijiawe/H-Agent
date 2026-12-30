<div align="center">

# H-Agent

**本地优先的通用 Agent 宿主 · 也能按需装进你自己的项目。**

可回放 · 可审计 · 有边界 · 可嵌入 · 单二进制

[![ci](https://github.com/haijiawe/H-Agent/actions/workflows/ci.yml/badge.svg)](https://github.com/haijiawe/H-Agent/actions/workflows/ci.yml)
[![version](https://img.shields.io/badge/version-1.0.1-0a4a57.svg)](Cargo.toml)
[![Rust](https://img.shields.io/badge/rust-2024%20%7C%20MSRV%201.100.1-orange.svg)](Cargo.toml)
[![License: PolyForm Noncommercial 1.0.0](https://img.shields.io/badge/license-PolyForm%20Noncommercial%201.0.0-orange.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-lightgrey.svg)](docs/manual/overview.md)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](AGENTS.md)

[快速开始](#快速开始) · [接入其他项目](#接入其他项目) · [核心能力](#核心能力) · [为什么是 H-Agent](#为什么是-h-agent) · [自我进化](#自我进化) · [架构](#架构) · [文档](#文档)

</div>

## 快速开始

```powershell
git clone https://github.com/haijiawe/H-Agent.git; cd H-Agent; cargo fetch; cargo build --release -p h-agent-cli --offline
$env:H_AGENT_API_KEY = "sk-..."   # 默认 OpenAI 官方端点；换线路设 H_AGENT_BASE_URL / H_AGENT_PROVIDER
.\target\release\h-agent.exe --model <model> "解释这个仓库的入口，并指出一个真实的边界"
```

> 三步跑出第一个结果。环境要求、Web 界面和完整门禁见 [安装与构建](#安装与构建)。

![H-Agent 构建台会话界面](docs/assets/h-agent-session-20261219.png)

<p align="center"><sub>真实两轮会话：左侧历史会话与最近活动，中间是会话、工具与计划，右侧是子代理团队、任务计划、上下文账和本轮改动。</sub></p>

> **H-Agent 不是又一个聊天壳，也不只能单独使用。** 它是一个本地优先的通用 Agent 宿主：模型线路、会话存储、工具与 MCP、沙箱审批、多智能体、语音、Hook、PTY 终端、构建台 Web UI 和自我进化都在同一个可执行文件里；默认只监听 `127.0.0.1`。默认工作台是「通用」，编程只是其中一个可切换的 profile。当前版本 **1.0.1**。
>
> **它还可以按需装进其他项目：** Rust 项目同进程依赖 `h-agent-kernel`，任意语言用 `h-agent web` 做 sidecar 走 HTTP/WebSocket；也可以让目标项目的 agent 读取 [`skills/h-agent-install/SKILL.md`](skills/h-agent-install/SKILL.md)，先问你要哪些功能，再从 `scripts/integrate/features/` 的功能模块里逐项安装，不用整包搬运。详见 [接入其他项目](#接入其他项目)。

## 30 秒认识

| 你得到什么 | 它怎么做到 |
| --- | --- |
| **一个能回放的会话** | 每个事实都是一行按顺序追加的 JSONL；重启、分叉、压缩、导入、审计都从同一份日志重新长出来 |
| **一套能装进别处的内核** | Rust 同进程嵌入 `h-agent-kernel`，任意语言用 `h-agent web` sidecar；功能模块按需勾选，目标项目的 agent 可先问你要哪些再安装 |
| **一个能收尾的长任务** | 回合预算、检查点、中断恢复和继续/重试路径，不靠“再试一次”把失败盖过去 |
| **一个有边界的执行器** | 工具先过策略，需要时过审批；沙箱约束不足时 fail closed，而不是安静放行 |
| **一条有证据的进化链** | 从真实会话日志发现摩擦 → 隔离修复 → 仓库门禁 → 复测 → 合并或拒绝 |

一句话：**日志是唯一真相，进化必须过门禁。**

## 核心能力

| 能力 | 它解决什么 |
| --- | --- |
| **单二进制** | CLI、HTTP/WebSocket 服务、构建台 Web UI 和静态资源一起发布；默认只监听本机回环地址 |
| **只追加日志** | 每个会话一份 `<dataDir>/sessions/<id>.jsonl`；恢复、分叉、压缩、检查点、定时提问和审计共用同一份真相 |
| **沙箱与审批** | Windows 默认 AppContainer（package SID 管文件、`internetClient` 管网络、Job Object 管进程树与资源），无 AppContainer 时回退写受限令牌；Linux bwrap 优先 / 严格网络 allowlist / Landlock 回退；macOS `sandbox-exec`（`net_allowlist` 经本机代理强制，直连与 UDP 被拒）；一个约束都装不上就拒绝启动 |
| **会话生命周期** | 中断恢复、继续、分叉、压缩、检查点恢复、定时提问、标题刷新、导入、SQLite FTS5 检索 |
| **多模型与语音** | OpenAI-compatible、Anthropic、Gemini、Responses；共用 SSE、取消和用量记录；语音输入与朗读可接多 Provider STT/TTS |
| **工具与扩展** | 内置工具、PTC `run_script`（结构化结果 / 后台作业 / 取消 / 只暴露 `run_script` 的根模式与按需 schema）、MCP（含 `h-agent mcp import` 跨工具导入）、Skills、工作台、专家名册、动态 UI 插件、Office 页面渲染与公式重算 |
| **子代理与团队** | 子代理目录、一次性 / fork / 进程后端、实时信箱与取消、结构化回执、并行 worker、共享任务板（租约与 CAS）；长任务可以拆开跑 |
| **自动化与外围** | 生命周期 Hook（含外部 Hook 可视化）、连接器账号、Webhook/IM 回复桥、GitHub/GitLab forge、分享 / LiveShare、电脑操作治理 |
| **Web 构建台** | 历史会话 / 最近活动、会话与子代理对话、右栏团队 / 任务计划 / 上下文账 / 本轮改动；可停靠文件工作台、运行、计划、手稿、轨迹、后台任务、改动、浏览器预览、桌面投屏和终端（行式终端 + `full-access` 下的持久交互 PTY） |
| **按需接入** | Rust 项目同进程依赖 `h-agent-kernel`；任意语言用 `h-agent web` sidecar 走 HTTP/WebSocket；安装向导按 `scripts/integrate/features/` 的功能模块让用户逐项勾选 |
| **自我进化** | 发现摩擦、隔离修复、全量门禁、复测、代际标签、只读审核 |

子代理在独立中栏里展开对话与回执，右侧信息栏继续显示子代理团队、任务计划、上下文账和本轮改动：

![H-Agent 子代理对话与右侧信息栏](docs/assets/h-agent-details-20261219.png)

## 为什么是 H-Agent

大多数 Agent 把“它做过什么”留在内存、终端滚动条或某个不可复现的调用链里。H-Agent 把这件事反过来：**一个会话的每个事实都是一行按顺序追加的事件日志**。

- **状态不是黑箱。** 日志永不重写；未知事件类型可以跳过并计数，未知版本拒绝读取。
- **动作有边界。** 工具先过策略，需要时过审批；该拒绝时拒绝，不把“跑不了”写成“通过”。
- **长任务能收尾。** 回合有预算、检查点和恢复路径，失败会留下可继续的证据。
- **进化要有证据。** 修复必须过仓库门禁；复测变差就拒绝合并；审核读 git diff 和账本，不读口号。

它不是某个模型的聊天壳，也不是把 IDE 插件换一层皮。它是一个**本地优先的通用 Agent 宿主**：模型线路、会话存储、工具执行、沙箱、审批、界面和自我进化都在同一个可执行文件里。产品不假设用户来自哪个行业，也不把「编程」写死成唯一形态；`general` 是默认工作台，`coding`、`writing`、`chat` 和用户自定义的 workbench 都是可切换的 profile。

产品名是 **H-Agent**；可执行文件是 `h-agent`，数据目录默认 `~/.h-agent`。1.x 是正式发布线，不再保留旧命令或旧目录兼容层。

## 安装与构建

### 环境

- Windows 10/11 + MSVC（当前主开发平台）
- Rust 2024，MSRV **1.100.1**（当前 stable 同步）
- Node.js **26.15.1 LTS**（`.nvmrc`、CI 与发布构建；`engines` 兼容下限 `^22.22.2 || ^24.15.0 || >=26.0.0`）
- Git

源仓库路径可以包含中文，但 cargo 的 **target 目录**必须是 ASCII；如果 checkout 路径含中文，把 `CARGO_TARGET_DIR` 指到一个 ASCII 目录（`check.ps1` 会自动设置到 `E:\h-agent-target\h-agent`，避免占用 C 盘）。构建必须使用 MSVC 与 `--offline`。

首次建环境或缓存被清时，先在联网状态跑一次 `cargo fetch`（或 `make deps`）把依赖拉进本地缓存；之后 `cargo fetch --offline --target x86_64-pc-windows-msvc` 可做离线缓存自检。

```powershell
git clone https://github.com/haijiawe/H-Agent.git
cd H-Agent

# 路径含非 ASCII 时执行；纯 ASCII 路径可以跳过
$env:CARGO_TARGET_DIR = "C:\agent-build"

cargo build --release -p h-agent-cli --offline
.\target\release\h-agent.exe --help
```

设置过 `CARGO_TARGET_DIR` 时，二进制在 `$env:CARGO_TARGET_DIR\release\h-agent.exe`。

### 跑一轮

```powershell
# 一轮对话，答案流式写到终端
.\target\release\h-agent.exe "解释这个仓库的入口，并指出一个真实的边界"

# 浏览器界面，默认 http://127.0.0.1:8420
.\target\release\h-agent.exe web
```

首次使用需要配置模型线路；最短路径见
[概述与快速开始](docs/manual/overview.md#2-快速开始)，完整命令见
[参考与运维](docs/manual/reference.md)。

### 跑门禁

```powershell
pwsh -File check.ps1
```

它会跑 `fmt`、`clippy -D warnings`、`archcheck`、Rust 测试、文档链接与契约译文检查，
以及前端的 typecheck、vitest、build 和 bundle budget。真实浏览器门禁由
`tests/browser/check.mjs` 启动本机 Chrome/Edge，覆盖会话页、审批、详情面板、窄屏和手机宽度；
本机用 `node tests/browser/check.mjs --browser <path>` 显式指定浏览器。`make check` 只在装了
GNU make 的机器上可用；没有 make 时直接跑 `check.ps1`，不要声称 `make check` 通过。

## 接入其他项目

- **Rust 同进程**：依赖 `h-agent-kernel` 门面，按需装配回合循环、工具、沙箱、审批、Hooks、多代理等模块。
- **任意语言 sidecar**：拉起 `h-agent web`，通过 HTTP/WebSocket 协议 1 使用完整产品面。
- **让 agent 帮你选装**：目标项目加载 [`skills/h-agent-install/SKILL.md`](skills/h-agent-install/SKILL.md)，或运行 `node scripts/integrate/install-agent.mjs --list` 查看功能目录并让用户勾选。

功能目录按模块分文件夹放在 [`scripts/integrate/features/`](scripts/integrate/features/)（`basic`、`llm`、`tools`、`plugins`、`ptc`、`sandbox`、`workbench`、`approval`、`hooks`、`store`、`multi-agent`、`periphery`、`sidecar-ui`）。其中 `plugins` 说明如何把其他项目自己的工具通过进程外插件、MCP 或 Rust `Tool` 接进内核，`ptc` 说明可选的 `run_script` 语句级脚本工具及其 `ptc.root` 根模式（模型只看到 `run_script`，内部工具经 `tools.<name>(args)` 调用）。详见 [接入内核](docs/guides/33-integrating-kernel.md) 与 [内核基础](docs/guides/32-kernel-basics.md)。

## 自我进化

H-Agent 的自我进化不是“模型说自己变强了”，而是一条有证据、可拒绝的流水线：

```powershell
# 先看会选哪条摩擦、会写什么简报，不跑模型
.\target\release\h-agent.exe self habit --evolve --dry-run

# 从真实会话日志找摩擦，隔离修复，跑门禁，复测通过后合并
.\target\release\h-agent.exe self habit --evolve --apply --recheck

# 只读审核两代：git 改了什么、账本分数怎么动
.\target\release\h-agent.exe self review --fail-on-worse
```

流程是：

1. `habit` 读取 agent 真正写下的会话日志，排出 `H1`…`H5` 摩擦。
2. 选一条摩擦写简报，交给隔离 worktree 里的修复引擎；修复默认只是 proposal。
3. 仓库门禁全绿后，`--apply --recheck` 先复测再合并。
4. 只有 `better` 或 `flat` 才允许合并；`worse` 或读不出计数是 `rejected`，不合并、不打标签、保留 worktree。
5. 合并后代际标签 `evolve/gen-NNNN` 和账本条目一起写入。
6. `self review` 用 `git log`、`git diff --numstat` 和账本对账，`--fail-on-worse` 可以当门禁。

结果值刻意不统一叫“进化了”：

| 结果 | 含义 |
| --- | --- |
| `evolved` | 复测计数变好，已合并并打标签 |
| `evolved-flat` | 已合并，但复测持平；持平不是提升证据 |
| `applied-unverified` | 已合并，但没有复测 |
| `rejected` | 复测变差或读不出计数；没有合并，没有标签 |

审核还会检查两个 ref 的祖先关系，并只把 `HEAD` 历史里的 `evolve/gen-*` 当作主线代际；留在旁支修复工作树上的标签不会被误读成一条代际。完整设计见
[自我进化的代际](docs/records/28-self-evolution-generations.md)。

## 架构

二十八个产品 crate，四层，依赖方向由 `architecture.yaml` 和 `tools/archcheck` 守住：

| 层 | 代表 crate | 责任 |
| --- | --- | --- |
| L0 | `core`、`config`、`markdown` | 事件信封、id、规范 JSON、错误种类、配置与校验、Markdown 加载器共享底座 |
| L1 | `exec`、`sandbox`、`mcp`、`skill`、`net` | 进程、沙箱、MCP、技能发现、HTTP/TLS |
| L2 | `session`、`llm`、`tool`、`agent`、`store` | 日志存储、模型契约、工具执行、回合循环、索引 |
| L3 | `server`、`runtime`、`cli` | HTTP/WebSocket、可复用装配层、`h-agent` 二进制 |

三条不谈判的规则：

- **事件日志是唯一真相。** 行为不在日志里，重启就会丢。
- **读者要能读懂没见过的日志。** 未知类型是数据，未知版本是错误。
- **该 fail closed 就 fail closed。** 一个跑不了的检查是 `SKIP`，永远不是 `OK`。

更细的边界和“新东西该放哪”见
[架构与安全](docs/manual/architecture.md#81-28-个产品-crate四层) 与
[crates/README.md](crates/README.md)。

## 文档

| 文档 | 什么时候读 |
| --- | --- |
| [docs/manual.md](docs/manual.md) | 手册总览：按目标选择分册 |
| [概述与快速开始](docs/manual/overview.md) | 第一次构建、配置、跑一轮 |
| [使用与能力](docs/manual/using.md) | 工具、沙箱、技能、子代理、界面 |
| [架构与安全](docs/manual/architecture.md) | 事件日志、执行流程、crate 分层 |
| [参考与运维](docs/manual/reference.md) | CLI、HTTP/WS、构建、发布、边界 |
| [验证记录与限制](docs/manual/verification.md) | 本机实测证据与明确不声称的能力 |
| [接入内核](docs/guides/33-integrating-kernel.md) | 把 H-Agent 按需接入其他项目：接入形态、功能模块、安装向导 |
| [内核基础](docs/guides/32-kernel-basics.md) | 同进程嵌入与最小装配 |
| [自我进化的代际](docs/records/28-self-evolution-generations.md) | 两代记录、审核输出与门禁语义 |
| [AGENTS.md](AGENTS.md) | 写代码之前必须遵守的规则 |
| [docs/contracts/README.md](docs/contracts/README.md) | 冻结的事件、CLI、HTTP/WS 与 crate 表面 |

## 状态与边界

- 项目仍在早期开发，版本与接口会变；以 `docs/contracts/` 的冻结契约为准。
- **GitHub Releases 的 Windows 二进制用作者自签名证书签名，macOS 二进制未签名/未公证**（自签名不消除 SmartScreen "未知发布者"提示，macOS 会被 Gatekeeper 拦）：先按 [发布产物](docs/ops/release.md#5-校验下载sha256sums) 核对 `SHA256SUMS`，再按 §7 放行；签名实现与证书指纹见同一文档 §7.1。
- Windows 是主开发平台；Linux 与 macOS 由 CI 覆盖，但本机未逐一验证。
- **Windows 沙箱默认 AppContainer，回退时只限制写。** AppContainer 路径用 package SID 管读写、`internetClient` 管网络、Job Object 管进程树与资源；主机没有 AppContainer，或配置了 `net_allowlist` 时，回退到 ACL 受限令牌，此时只限制写、网络仍开放，`enforcement=partial` 会如实报出。Windows 没有按主机名的 allowlist；需要严格 per-host 网络隔离时，用 Linux 的 bwrap 严格路径、容器或远端执行器。
- Web 控制台同时提供行式命令终端与持久交互终端（xterm）：行式终端按会话当前沙箱模式选择对应的 enforcer，宿主无法构建该模式时直接拒绝；持久 PTY 只对 `full-access` 宿主且当前会话仍为 `full-access` 开放，切到 `workspace-write`/`read-only` 的会话会被拒绝，支持原始输入与窗口缩放；独立 `pty` 工具也只在 Windows + `full-access` 注册。
- 交叉目标 release 构建只做编译检查，不链接；真正的原生产物由对应 CI runner 产出。
- `https://` 与自定义 CA 路径已对着脚本化服务器验证；四种 provider 的真实回合走过 loopback 网关，但没有对每家厂商的 TLS 端点逐一验证。

还缺什么、优先级与代价在 [docs/planning/agent-gaps.md](docs/planning/agent-gaps.md)；完整的验证证据与限制见
[验证记录与限制](docs/manual/verification.md)。

## 贡献

欢迎 issue 和 PR。开始之前先读 [AGENTS.md](AGENTS.md)：它写着构建命令、分层规则、事件类型要同步的五处位置，以及“不要为了让 reader 通过去改用例”这类硬约束。

提交前跑完整门禁：

```powershell
pwsh -File check.ps1
```

新增依赖、事件类型、wire 类型或平台集成都有固定落点；不确定时先开 issue，不要先写一层临时代码。

## License

本项目采用 **PolyForm Noncommercial License 1.0.0**（SPDX：`PolyForm-Noncommercial-1.0.0`）：
允许个人学习、研究、实验、业余项目以及慈善、教育、公共研究、公共安全/卫生、环保、政府机构等**非商业用途**，
可修改与分发；**任何商业用途必须另行取得作者授权**，商业授权联系：QQ 1391358293 或 https://github.com/haijiawe 。
分发时必须附带许可条款与 `Required Notice` 声明（见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)）；软件按原样提供，不附带任何担保。
这是源码公开的非商业许可，不是 OSI 认可的开源许可。

第三方组件仍按它们原来的许可证分发：`web/src/vendor/` 与 `web/src/morrow/` 等目录里的 MIT
代码保留原版权与许可声明，不因本项目换证而改变；使用这些第三方部分时以各目录的
`LICENSE` 为准。
