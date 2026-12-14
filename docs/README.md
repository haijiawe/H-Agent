# docs —— 这里有什么，以及先读哪一篇

这棵树是 `agent-evolution`，一个 Rust 实现：二十六个 crate 架在一条只追加的事件日志之上，[architecture.yaml](../architecture.yaml) 说明哪个 crate 可以 import 哪个，[tools/archcheck](../tools/archcheck) 在依赖边指向上层时让构建失败。冻结的东西是 [docs/contracts/](contracts/README.md)——v1 事件格式、CLI 文本、HTTP/WS 协议以及 M4–M6 的 crate 接口面——因为一个要由别的实现来遵守的承诺不能悄悄挪动。[tests/](../tests) 下的语料才是证明 Rust 读取器守住了这个承诺的东西：43 个事件用例、57 个 HTTP 用例、8 个 WS 用例、5 份 fixture 日志、`tests/golden/` 与 `crates/agent/tests/golden/` 下的 3 个 golden，以及内联在 `crates/llm/tests/openai.rs` 里的 SSE 转录——全部语言中立。

下面每一篇文档主要属于三类：**决策**（decision）记录某件事为什么是现在这样，并且不该自行改变；**记录**（record）是对已经发生的工作的叙述，带提交和数字，预期是收尾而不是继续延长；**手册**（handbook）面向使用者与维护者，按任务组织，不替代决策与记录。一个已经执行完的计划留在树里就是记录，因为它里面的验收标准是那份工作形状唯一的书面出处。

编号从 08 开始，01–07 留给早期原型阶段的记录，那些记录没有随本树发布。保留这些编号而不是重新压实，是为了让既有引用（`docs/contracts/` 里、各 crate README 里、提交里的引用）仍能解析；缺号是历史编号，不代表文档丢失。后面的文档提到某个缺号时，会给出它实际指的是哪一段。

2026-12-06：历史审计归档已随旧名清理移除；执行记录里不再保留它的路径，只说明当时的证据已移除。

`ls docs` 会显示 38 个 Markdown 文件名，看不出它们的区别；下面的分节就是目录列表无法充当的那份索引。依次是：手册（怎么用）、规划（还没发生的）、决策（为什么长这样）、生态（对树外的人承诺什么）、执行记录（造了什么、证据是什么）、对比（本树与参考实现的关系）、运维（怎么构建、怎么发布、怎么测）、以及冻结的契约。

## 从这里开始

| 如果你想 | 读 |
| --- | --- |
| 知道这棵树是什么、怎么构建 | [../README.md](../README.md) |
| 想快速知道这棵树能做什么、agent 有哪些能力 | [manual.md](manual.md)（手册总览；分册见下） |
| 从别人手里接过这棵树 | [13-handover.md](13-handover.md) |
| 知道一次改动必须遵守哪些规则 | [../AGENTS.md](../AGENTS.md) |
| 知道什么被冻结、不许动 | [contracts/README.md](contracts/README.md) |
| 理解 agent 执行层 | [agent-comparison.md](agent-comparison.md)，然后 [agent-gaps.md](agent-gaps.md) |
| 规划下一块工作 | [agent-gaps.md](agent-gaps.md)（缺什么的账本） |
| 改内核时按什么顺序、哪些明确不做 | [kernel-plan.md](kernel-plan.md) |
| 搭 SSH 远端工作区 | [19-adr-remote-workspace.md](19-adr-remote-workspace.md)（共享树怎么接、只读树为什么被拒）；远端文件工具与 `web --ssh-fs` 的文件面/终端见 [20-adr-remote-filesystem.md](20-adr-remote-filesystem.md) |
| 判断某个文件/功能是被删了，还是从没存在过 | [removals.md](removals.md)（删除与改名台账） |
| 在这棵树里加一个工具、插件或设置页面 | [30-extension-recipes.md](30-extension-recipes.md)（三个可运行的最小样例与门禁） |

## 手册分册 —— 使用者与维护者的主线

[manual.md](manual.md) 是总览；正文按用途拆成五册，避免把教程、操作指南、参考与解释混在
一个文件里：

| 分册 | 回答什么 | 类型 |
| --- | --- | --- |
| [概述与快速开始](manual/overview.md) | 定位、技术栈与版本基线、构建、首次运行 | 教程 + 解释 |
| [使用与能力](manual/using.md) | 工具、沙箱、目标、技能、子代理、工作台、界面 | 操作指南 + 参考 |
| [架构与安全](manual/architecture.md) | 事件日志、执行流程、crate 分层、安全模型 | 解释 |
| [参考与运维](manual/reference.md) | CLI、HTTP/WS、构建、发布、边界 | 参考 |
| [验证记录与限制](manual/verification.md) | 本机实测证据与明确不声称的能力 | 记录 |

`ls docs` 只数顶层 Markdown；`manual/` 下的分册不计入上面那个 37，但同样受
`check-links.cjs` 检查。

## 规划 —— 还没发生的

| 文档 | 回答什么、谁读 | 状态 |
| --- | --- | --- |
| [27 通用 Agent 路线](27-general-agent-roadmap.md) | 从本地 Agent 宿主到通用工作台还缺什么、按什么顺序补、每波的验收——下一轮规划者 | 提案（2026-12-02）；Office 原生 CLI 已支持 DOCX/XLSX 读写与 PPTX 标题/要点读写，其余未开工 |
## 决策 —— 为什么长成这个样子

| 文档 | 回答什么问题、谁读 | 状态 |
| --- | --- | --- |
| [08 技术栈](08-rust-port.md) | 为什么用 Rust、哪个 crate 拥有什么、选型的代价——crate 作者 | 已交付 (ADR-0002) |
| [09 平台层](09-platform-tier.md) | 平台层当时缺什么、每一部分用什么写的——下一轮规划者 | 部分交付 (ADR-0003；P1–P4 已进，有一项刻意没做) |
| [11 agent 钩子](11-adr-agent-hooks.md) | 为什么恰好有两个重写缝和一个决策缝、每个缝不许做什么 | 已交付 (ADR-0004，W5 + D 波) |
| [14 终端 ADR](14-adr-terminal.md) | 为什么终端是一条行式命令通路而不是 shell 复用器、为什么不逐命令审批、它的非目标是什么——面板与服务器作者 | 已交付 (ADR-0005) |
| [15 工作台](15-workbenches.md) | 能力包是什么形状、工具怎么被收窄、会话跑在哪个包下为什么由日志决定、哪些声明还没生效——crate 与前端作者 | 部分交付（后端与前端阶段一/二已进：停靠 chrome、四个包声明页、跨包计划页、停靠状态持久化与左栏版本号已接；仍未做中列对话完整呈现层重构与词条收编，见该文 §8） |
| [16 参考界面移植](16-chat-ui-port.md) | 从参考实现搬了哪些布局规则与令牌、刻意没搬什么、归属与许可、行为差异——界面作者；这是来源记录，不是产品验收口径 | 已交付（三列外壳、令牌与亮暗主题、左栏、新建页、头部切换器、外观、右栏停靠 chrome、文件/终端/手稿页、计划页、改动双区、结构化附件、长会话分页、分叉与压缩摘要卡等；明确未搬项见 §7） |
| [17 Morrow 壳移植](17-morrow-shell-port.md) | 把 Morrow 的视觉壳装进 Agent Evolution、保留 React/Vite/Rust、不引入 Electron/Zustand，以及分波实现与验收——界面作者 | 预览壳已接入 `web/src/morrow`（85 文件；默认生产壳仍是 `#/morrow` 预览路由，未提升为生产壳） |
| [18 Morrow 执行单](18-morrow-shell-execution.md) | 源码已固定到哪个提交、七个波次各改哪些文件、每波的命令与停止条件——实现者开工前读 | 部分执行：85 文件预览壳已接，真实会话已接、画布仍为空态；生产壳未替换，未移植模块见执行单 §「对照」 |
| [19 远端工作区](19-adr-remote-workspace.md) | 默认 `--ssh` 为什么只跑在一棵双方可写的活的共享树上、怎么接这棵树、只读远端树为什么被明确拒绝——远端模式操作者与后续实现者 | 已接受 (ADR-0006；共享树探测 `4ff8bd3` 已交付) |
| [20 远端文件系统](20-adr-remote-filesystem.md) | `chat --ssh-fs`/`web --ssh-fs` 为什么把文件工具与浏览器文件面整体换成远端后端、哪些工具在远端模式缺席、路径边界与它不是什么——远端模式操作者与后续实现者 | 已接受 (ADR-0007；代码、库级 live test、真实 chat 回合与真实 web 文件面/终端/模型工具回合已交付) |
| [22 agent PTY](22-adr-agent-pty.md) | PTY 为什么是 `agent-evolution-exec` 的会话原语、为什么只在 Windows `full-access` 注册、Unix 与受限模式缺什么——后续实现者与运维 | 已接受 (ADR-0008；ConPTY 与真实 PowerShell 会话已交付；Unix typed unsupported) |
| [24 前缀缓存](24-adr-prompt-cache.md) | 前缀缓存为什么按不变量治理、W1–W9 各改哪里与怎么验收、哪些明确不做——下一轮实现者 | 已实现 (ADR-0009；W1–W9 已实现并接线；探针实测 `ttl >= 35m`；界面徽标已上；显式 `cache_control` 已接 Anthropic Messages；续热仍缺实测上界，未做) |
| [31 Host 边界](31-adr-host-boundary.md) | `Host` 拥有什么、空 `tools` 与 hooks 顺序怎么解释、并发/关闭/`into_parts()` 的边界——库级宿主作者 | 已接受 (ADR-0010；Web、CLI chat 与 headless 示例已迁移到 Host) |

## 执行记录 —— 造了什么，以及证据

| 文档 | 回答什么问题、谁读 | 状态 |
| --- | --- | --- |
| [28 自我进化代际](28-self-evolution-generations.md) | 每一代 `evolve/gen-NNNN` 改了什么、分数怎么变、怎么用本地标签与账本复核——维护者与下一轮进化 | 已记录两轮真实代际（G9/G10 → 技能），含失败尝试与边界 |
| [29 可视化执行](29-agent-visual-execution.md) | 执行步骤怎么折成回合/步骤/工具/审批/子代理、为什么改为对话内联、哪些边界刻意没跨——界面与后端作者 | 前端改为内联执行组（2026-12-09）；服务端投影未开工 |
| [10 agent 对齐](10-agent-parity.md) | 补齐 agent 缺口的波浪计划：范围、契约改动、每波的验收 | 已交付 (W1–W6、S1–S5、A–E、G1–G8、H1–H7) |
| [12 子代理移植](12-subagent-port.md) | 深度子代理移植 (S1–S5) 交付了什么，含进程外 worker | 已交付 (S1–S5) |
| [agent 缺口](agent-gaps.md) | 参考实现有、本树没有的东西，逐条给出状态和代价——规划时打开的那本账；表内条目是参考，不是产品承诺 | 参考对照项已交付；编码 Agent 后端已补 environment/escalation/hooks/trace/eval/verify/pr 草稿与 PR 发布，并落地真实浏览器门禁（`tests/browser`）与本地/远端 `browser_check`（含显式 `allowRemote`）；远端 shell（SSH）、`chat --ssh-fs` 的远端文件工具与 `web --ssh-fs` 的远端文件面/终端/交付面板已落地，远端 `read_image`/`environment`/`present`/`worktree`/`browser_check` 与 opt-in `--ssh-sandbox` 也已补齐；P1 的 `checkpoint`、`repo_map`、`lsp`、`browser_session`、`pty` 已落地；仍欠 Firefox/Safari（§K） |
| [13 交接](13-handover.md) | 树现在站在哪、什么刻意没造、哪些坑已经吃掉过几个小时——给下一个接手的人 | 历史交接（状态截至 2026-11-21；顶部有 2026-12-07 当前状态指针） |
| [25 Agent 控制台](25-agent-console.md) | 浏览器的任务组合、命令面、审批风险卡、交付验收台与上下文账各做什么，哪些依赖后端而刻意不做——界面与后端作者 | 已实现（2026-12-02） |
| [26 控制台管理面](26-agent-console-admin.md) | P0 之后还缺哪些管理能力、为什么先做目标与定时任务、Provider/PR/worktree/checkpoint 各卡在哪——下一批实现者 | 第一批与后续管理面已实现（2026-12-03）：队列、Provider 读写与探测、工作树/恢复点、工作台过滤、定时任务、PR/verify、GitHub 凭据、Team、子代理、成本/上下文、模型目录、Skills/MCP 安装与启停；剩余边界见该文 |
| [apps/desktop](../apps/desktop/README.md) | 包住 Web UI 的 Tauri 2 窗口：怎么启动服务、为什么是独立 workspace、为两个窗口创建缺陷付了多少代价——桌面壳负责人 | 已交付 |

## 生态 —— 对树外的人承诺什么

| 文档 | 回答什么问题、谁读 | 状态 |
| --- | --- | --- |
| [23 生态](23-ecosystem.md) | 哪些接口是稳定契约、插件/市场/技能从哪进、性能只承诺什么、哪些事明确不做——插件作者与外部贡献者 | 已交付 |

## 对比 —— 本树与参考实现的关系

| 文档 | 回答什么问题、谁读 | 状态 |
| --- | --- | --- |
| [21 其他开源 agent](21-other-agents.md) | 除 DSH 外还该看谁、每种只借一件事——规划者 | 记录（2026-11-29） |
| [dsh vs agent-evolution](dsh-vs-agent-evolution.md) | 两个代码库实际差在哪，按 rc.5 源码逐层对照——设计读者 | 已交付 |
| [dsh 对比](dsh-comparison.md) | 装好的 rc.1 CLI 在这台机器上有多快、测量是怎么做的——性能主张，以及上文引用数字的出处 | 已交付（测量记录） |
| [agent 对比](agent-comparison.md) | 两套 agent 循环差在哪——两个各自演化出来的设计（DSH 与本树） | 已交付 |

## 运维 —— 怎么构建、怎么发布、怎么测

| 文档 | 回答什么问题、谁读 | 状态 |
| --- | --- | --- |
| [bench](bench.md) | 构建是不是比基线慢了、三条基线从哪来——性能负责人 | 已交付 |
| [perf](perf.md) | 一次模型调用的 TTFT/decode 怎么拆、模型/工具/循环各占多少、DSH 同模型对照到哪一步——性能负责人 | 测量记录（2026-12-13） |
| [ci](ci.md) | CI 跑什么、每轮跑到了什么、哪些只是排练过——工作流编辑者 | 已交付 |
| [release](release.md) | 一个产物声称什么、不声称什么——发布构建者 | 已交付 |
| [web-ui](web-ui.md) | 10k 事件的转录能不能稳住 60 fps——转录负责人 | 已交付 |
| [office](office-run.md) | Python 版 Office 技能当时产出了什么、缺了什么——历史记录 | 历史记录（已被原生 `agent-evolution office` 取代） |

## 契约 —— 冻结的接口面

[contracts/](contracts/README.md) 目录里有七个文件：
[events-v1.md](contracts/events-v1.md)（信封、载荷、重放）、
[cli.md](contracts/cli.md)（命令、帮助文本、退出码）、
[api.md](contracts/api.md)（HTTP/WS 路径、状态码、帧）、
[m4-surface.md](contracts/m4-surface.md)（索引、导入、分叉、压缩）、
[m5-surface.md](contracts/m5-surface.md)（MCP、技能、子代理）、
[m6-surface.md](contracts/m6-surface.md)（沙箱层级、危险清单、doctor），
外加目录自己的 [README.md](contracts/README.md)。

## 状态，照着诚实的读法

`已交付` 是文档自身的证据，不是这张表的看法。[08](08-rust-port.md) 和 [bench](bench.md) 的抬头行曾经自相矛盾（"accepted, in progress" 底下配一张每波都已进场的波次表；"no baseline has been recorded" 底下配一个有三行的基线文件），做法是改正它们，而不是留着一个已知的谎。[09](09-platform-tier.md) 是 `部分交付`：P1–P4 已进；它当时刻意没造纯 Rust 文档写出器，这个判断已在 2026-12-02 被 [27](27-general-agent-roadmap.md) 改写为“原生 Rust、CLI 先行”，并落地为 `agent-evolution office` 的 DOCX/XLSX 读写与 PPTX 标题/要点读写。
[ci](ci.md) 与 [release](release.md) 作为文档已交付，两者现在描述的都是真跑过的运行，在托管 runner 上，带 run id。
[office](office-run.md) 是同一类历史记录，对象是 Python 版 Office 技能：随树发布的指令当时产出了什么、缺了什么、什么从未被验证。
[dsh vs agent-evolution](dsh-vs-agent-evolution.md) 一开头就写明版本边界——它读的是 rc.5 源码，却复用 rc.1 的性能数字，并在下任何结论之前先声明这一点；[dsh 对比](dsh-comparison.md) 则是那些数字及其测量方法所在之处，这就是两者分成两个文件而不是一个的原因。
[agent 对比](agent-comparison.md) 把同一份 rc.5 源码收窄到 agent 执行层：循环形状、inbox、扩展点、流式记账、取消、子代理、team/goal 与压缩。它把两者当作两个各自演化的设计来读，所以不同之处是设计差异，不是移植 bug；
[agent 缺口](agent-gaps.md) 是参考实现有而本树没有的东西的账本，评级 P0–P2，规划下一波时打开的就是它。当这张表和某篇文档冲突时，文档是事实来源，表才是 bug。
[agent 对齐](10-agent-parity.md) 是跟着缺口账本走的执行路线图：它把语言选择定下来（单一 Rust 内核、插件本体任意语言、TypeScript 前端），把工作切成 W1–W6 波，并写明每一波的契约改动、测试与验收——**它点名的每一波现在都已建成**（W2 后来发现冻结契约已经满足，所以不需要写代码），而它之后的那些波（子代理的 S1–S5、A–E、G1–G8 与 H1–H7）关掉了账本剩下的部分。
[13 交接](13-handover.md) 是一份自带保质期的记录：它的计数、它的门禁结果、它的二进制大小都是在交接提交上测的，所以后来的读者应当重跑 `check.ps1` 而不是相信这些数字；不失效的部分是那份坑的清单。

## 别让这份索引烂掉

`agent-evolution help` 的用法文本结尾会点名这个文件（[crates/cli/src/lib.rs](../crates/cli/src/lib.rs) 里的 `USAGE`），而 `cargo run -q -p archcheck --offline` 现在会在它点名的某个 `docs/<file>.md` 不在磁盘上时让 `docs.missing` 失败。新文档在这里加一行；删掉一篇，意味着要在同一次改动里先改那行用法文本。

开头那段里的计数是最容易悄悄烂掉的东西，所以值得点出来：每加一个事件类型事件语料就长大一次，而这个文件里的数字曾经错过。检查办法是 `Get-ChildItem tests/conformance/cases/*`，并且 `crates/core/tests/conformance.rs` 会断言事件数，所以对不上会让构建失败，而不是安静地留在这里。

**状态同步规则：** 改一篇文档顶部的状态或完成范围时，同一次改动里改本索引对应行。历史记录（13、18、25、26 等）里的旧数字不重写，但要就近标成「某日期快照」并指向当前来源；不要让一句旧「未做」在索引或交接文档里单独存在。
