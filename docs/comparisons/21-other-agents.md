# 其他开源 agent：每种只借一件事

> **这份文档要回答的问题**：除了 DSH，还有哪些开源 agent 值得看；它们各自最强的一件事是什么；哪些能用来补 H-Agent 的 agent 能力，哪些只是产品面。
>
> **记录日期**：2026-11-29。星数、版本、许可证都会变，下面只写公开页面上的约数；引用前先复核仓库。
> **口径**：只看 agent 运行时、工具、上下文、沙箱、会话与编排。UI、桌面壳、移动端、插件市场、账户、遥测、语音不计入「agent 能力」。

## 证据级别（先读）

这不是八份逐行源码审计。哪些是源码、哪些只是文档，必须分开：

| 对象 | 读到了什么 | 级别 |
|---|---|---|
| DSH | `packages/core/agent-loop/src/agent.ts`、`index.ts`、`inbox.ts`、`assistant-stream.ts` | 逐行源码 |
| H-Agent | `crates/agent/src`、`crates/tool/src/builtin`、`crates/session/src` 等 | 逐行源码 |
| Codex CLI | `codex-rs/core/src/apply_patch.rs`、`codex-rs/core/src/tools/mod.rs`；其余靠第三方源码分析 | 部分源码，未读完整个 core loop |
| mini-SWE-agent | `src/minisweagent/agents/default.py` | 逐行源码 |
| OpenHands | 论文与官方 runtime 文档，未读 `agent_controller` | 文档级 |
| Aider | repo map 文章与官方文档，未读 `aider/repomap.py` | 文档级 |
| OpenCode / Crush / Goose / Gemini CLI | README、官方文档、架构文章 | 文档级 |

所以下面的「值得借」是方向判断，不是「他们的核心代码已经逐行证明 H-Agent 必须这么做」。真正能证明四缺的，是 H-Agent 自己的源码，见下一节。

## 四缺是四个闭环，不是四个工具

- **能改**：H-Agent 有 `fs_edit`，但只有字面替换；`fs_apply_patch` 已经补上「多文件、整份补丁先试应用」的编辑闭环，但写盘阶段不是跨文件事务，I/O 中途失败会明确报 `partial`。
- **能跑**：H-Agent 有 `shell`，但它是同步的；`job` 已经补上「启动、读输出、中断、杀进程树」的执行闭环，作业表仍只活在当前 harness 进程里。
- **能看**：H-Agent 有 `fs_read`/`fs_grep`/`browser_check`，但都是文本或一次性页面；`session_trace` 让历史日志可回看，`repo_map` 给出代码结构，`browser_session` 给出持久页面，`lsp` 再给精确跳转与诊断。
- **能回滚**：H-Agent 有 append-only 事件日志，能回滚对话；`checkpoint` 补上工作区改前快照与恢复。日志不是文件快照，两者仍然不能互相替代。


## 先记录：H-Agent 的补强顺序

上一轮按「动作空间 / 上下文 / 持续时间」三条线排过一版，结论没有变：

| 优先级 | 能力 | 为什么 | 成本 |
|---|---|---|---|
| P0 | 后台 jobs | 起 dev server、长测试、构建后继续干活，而不是一直等命令结束 | 中 |
| P0 | `apply_patch` | 多文件、按 hunk 失败即回滚；比 `fs_edit` 的字面替换稳 | 小 |
| P0 | session query / trace 工具化 | 长任务里回看「上次哪个工具失败、哪一步改了什么」 | 小 |
| P1 | 持久浏览器会话 | 多步网页操作：打开、点击、输入、截图、关闭 | 中 |
| P1 | 只读 LSP | 定义、引用、诊断；比 grep 更懂代码结构 | 中 |
| P1 | PTY | 交互式终端、REPL；jobs 的进阶版 | 中大 |
| P2 | 外部 agent 后端 | ACP / Codex / Claude Code 这类专门 agent | 不做：已移除，委派只用自己的子代理 |

**先做三件**：`apply_patch`、后台 jobs、session trace 工具化。P0 三件已落地；P1 的 checkpoint、repo_map、只读 LSP、持久浏览器与 Windows PTY 也已落地。  
**不要抄**：DSH 的 419 包运行时、34k session 迁移链、13k LLM 适配层、JS workflow、Office、插件 HMR。权限预设已按本产品改造成会话内三档（全局默认仍由启动参数决定，设置页不放全局开关）；理由见 [agent-gaps.md](../planning/agent-gaps.md) 的汇总表。

## 八个对标对象

星数为公开页面约数，仅表示量级，不是能力排名。

| 项目 | 形态 | 它最强的一件事 | 对 H-Agent 的结论 |
|---|---|---|---|
| [OpenAI Codex CLI](https://github.com/openai/codex) | Rust，Apache-2.0；`codex-rs` 100+ crate；CLI/TUI/exec/app-server/云共用一个 thread 引擎 | 把 `apply_patch`、`execpolicy`、平台沙箱、rollout 恢复、app-server 拆成独立层，同一引擎服务多个 surface | 最接近 H-Agent 的同类。借 `apply_patch` 和「策略/执行/沙箱分离」；不借 100+ crate 的包装 |
| [OpenCode](https://opencode.ai/) | 开源，MIT；终端/桌面/移动/SDK；200+ provider；多会话、插件、MCP、Skills、自定义 agent | 一个 agent 同时服务 TUI、桌面、移动和 SDK，多会话并行，产品面完整 | 产品面不是 H-Agent 要的。只借「headless session / SDK 作为一等入口」这一点；H-Agent 已有 server，不必重做 |
| [Crush](https://github.com/charmbracelet/crush) | Go，FSL-1.1-MIT（source-available，不是 OSI 开源）；单二进制；LSP + MCP + 项目级会话 | 单二进制终端 agent，把 LSP 和 MCP 都当上下文源，而不是只当工具 | 借 LSP；单二进制 H-Agent 已有。许可证不是 OSI，不要直接搬代码 |
| [Aider](https://aider.chat/) | Python，Apache-2.0；终端结对编程；Git 原生 | **repo map**：tree-sitter 抽符号，按引用关系排序，塞进固定 token 预算；每次改动自动提交，lint/test 回灌 | 借 repo map 与「改动即提交」的审计思路；不要默认自动提交，H-Agent 的 `pr`/`worktree` 已是另一条路 |
| [OpenHands](https://github.com/All-Hands-AI/OpenHands) | Python/React，MIT；Agent Server + SDK + Docker sandbox；Agent Canvas | 每个任务一个 Docker 沙箱，里面同时有 bash、IPython、Chromium；事件流把动作与观察分开 | 借「浏览器是沙箱里的持久资源」和「sandbox backend 可替换」；不借整套 Docker 平台 |
| [mini-SWE-agent](https://github.com/SWE-agent/mini-swe-agent) | Python，MIT；约 100 行 agent class | 只有 bash、线性历史、每条动作独立 `subprocess.run`；在 SWE-bench Verified 上仍 >74% | 用来做评测基线，提醒「loop 可以很小」；不要因此砍 H-Agent 的事件日志、沙箱、子代理 |
| [Goose](https://github.com/aaif-goose/goose) | Rust，Apache-2.0；桌面/CLI/API；MCP-first | 所有扩展都是 MCP server；recipes/subrecipes 把一次成功会话固化成可分享、可重跑的任务包 | 借 recipe 的「任务包」形状与 subrecipe 隔离；不借桌面/市场。H-Agent 的 `goal`/`team`/`skill` 已覆盖大半 |
| [Gemini CLI](https://github.com/google-gemini/gemini-cli) | TypeScript，Apache-2.0；终端 + VS Code；MCP、subagents、A2A、sandbox、shadow Git checkpoint | 子代理工具隔离 + policy engine + 每次文件改动前的 shadow Git checkpoint | 借「子代理只拿自己的工具」与「改前 checkpoint」；A2A 先不接。注意 consumer 档已在 2026-06 切到 Antigravity CLI |

补充两个不算「coding agent」的参照：

- **SWE-agent** 是 ACI（Agent-Computer Interface）的源头：linter-guarded editor、简洁反馈、防畸形命令。它已进入维护模式，主线交给 mini-SWE-agent；H-Agent 的 `fs_edit` 与 `apply_patch` 就是 ACI 的同类。
- **OpenClaw / Hermes** 这类多 agent 网关、自改进 agent，和 H-Agent 不是同一物种；**LangGraph / AutoGen / CrewAI** 是 agent 框架，不是 harness。拿它们的行数和 H-Agent 比没有意义。

## 按能力归类：真正能借的只有五类

1. **代码编辑的 ACI**：Codex 的 `apply_patch`、SWE-agent 的 linter-guarded edit、Aider 的「改动即提交」。H-Agent 缺的是前者的结构化补丁，不是缺一个编辑器。
2. **代码上下文**：Aider 的 repo map 是全局符号索引；LSP 是精确跳转。H-Agent 现在有 `repo_map`（regex 启发式、按引用计数与 focus 排序）与只读 `lsp`（定义、引用、悬停、pull 诊断），但都不是 tree-sitter/language-server 全量索引；**code map 先保持轻量版**，不要一上来引入 tree-sitter 全家桶。
3. **持续执行**：Codex 的 rollout/resume、OpenHands 的 Docker 常驻、Crush 的单二进制。H-Agent 的 session log 已经能恢复对话，但**进程**不能跨命令存活；jobs 是补这一块的。
4. **浏览器与沙箱**：OpenHands 把 Chromium 放进沙箱，Codex 把 sandbox 做成可复用命令。H-Agent 有本地三档沙箱和远端 bubblewrap，也有 `browser_check`（一次性）与 `browser_session`（持久页面，进程本地）；缺的是把浏览器本身关进沙箱，而不是缺会话。
5. **编排与隔离**：Gemini 的子代理工具隔离、Goose 的 subrecipes、Codex 的 multi-agent 委派。H-Agent 的 `child_tools`、`max_depth`、`team` 已有骨架；先补工具隔离的测试，不要先造 A2A。

## 对 H-Agent 的新增结论

- **P0 已落地**：`fs_apply_patch`、后台 `job`、只读 `session_trace`。
- **P1 已落地**：启发式 `repo_map`、写盘前自动 `checkpoint`、持久 `browser_session`、只读 `lsp`、跨平台 `pty`（Windows ConPTY / Unix POSIX PTY）。
- **P1 的边界**：`repo_map` 是 regex 启发式，不是 tree-sitter；`checkpoint` 只存工作区内相对路径；`lsp` 只来自显式配置、只做 pull 诊断；`pty` 只在 `full-access` 注册，会话表是进程本地的（重启丢失，日志保留）。
- **P2**：外部 agent 后端（ACP/A2A/Codex/Claude Code）不做，已主动移除；委派只用自己的子代理。
- **不做**：OpenCode 的桌面/移动/SDK 产品面、Goose 的桌面/市场、Gemini 的 A2A 全栈、OpenHands 的 Docker 平台、Codex 的 100+ crate 包装、Crush 的 FSL 代码。

一句话：**H-Agent 的 loop 已经够用；P0 补完「能改、能跑、能看历史」，接下来补「能看结构、能回滚」，而不是再写一个更大的 harness。**
