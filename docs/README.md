# docs —— 这里有什么，以及先读哪一篇

这棵树是 `H-Agent`，一个 Rust 实现：二十七个 crate 架在一条只追加的事件日志之上，[architecture.yaml](../architecture.yaml) 说明哪个 crate 可以 import 哪个，[tools/archcheck](../tools/archcheck) 在依赖边指向上层时让构建失败。冻结的东西是 [contracts/](contracts/README.md)——v1 事件格式、CLI 文本、HTTP/WS 协议以及 M4–M6 的 crate 接口面——因为一个要由别的实现来遵守的承诺不能悄悄挪动。[tests/](../tests) 下的语料才是证明 Rust 读取器守住了这个承诺的东西：43 个事件用例、57 个 HTTP 用例、8 个 WS 用例、5 份 fixture 日志、`tests/golden/` 与 `crates/agent/tests/golden/` 下的 3 个 golden，以及内联在 `crates/llm/tests/openai.rs` 里的 SSE 转录——全部语言中立。

文档按用途分目录存放：`manual/` 是手册分册，`decisions/` 是决策与 ADR，`records/` 是执行记录与交接，`planning/` 是路线与缺口账本，`guides/` 是扩展与内核清单，`ops/` 是构建、发布和测量记录，`comparisons/` 是对比记录，`ecosystem/` 是对树外的人承诺什么，`contracts/` 是冻结契约，`assets/` 是截图与设计稿。当前 `docs/` 下共 68 篇 Markdown。根目录只保留本索引与 [manual.md](manual.md) 手册总览；`ls docs` 看到的是分类目录，不再是一长串编号文件。

## 从这里开始

| 如果你想 | 读 |
| --- | --- |
| 知道这棵树是什么、怎么构建 | [../README.md](../README.md) |
| 想快速知道这棵树能做什么、agent 有哪些能力 | [manual.md](manual.md)（手册总览；分册见 [manual/](manual/README.md)） |
| 看内核基础功能一共分哪些、各自归哪个 crate | [guides/32-kernel-basics.md](guides/32-kernel-basics.md)（按能力域列的内核基础功能清单） |
| 把内核接入自己的项目、看这边有哪些功能 | [guides/33-integrating-kernel.md](guides/33-integrating-kernel.md)（基础/可选功能按需选配、同进程嵌入与本机 sidecar） |
| 从别人手里接过这棵树 | [records/13-handover.md](records/13-handover.md) |
| 知道一次改动必须遵守哪些规则 | [../AGENTS.md](../AGENTS.md) |
| 知道什么被冻结、不许动 | [contracts/README.md](contracts/README.md) |
| 理解 agent 执行层 | [comparisons/agent-comparison.md](comparisons/agent-comparison.md)，然后 [planning/agent-gaps.md](planning/agent-gaps.md) |
| 规划下一块工作 | [planning/agent-gaps.md](planning/agent-gaps.md)（缺什么的账本） |
| 改内核时按什么顺序、哪些明确不做 | [planning/kernel-plan.md](planning/kernel-plan.md) |
| 搭 SSH 远端工作区 | [decisions/19-adr-remote-workspace.md](decisions/19-adr-remote-workspace.md)（共享树怎么接、只读树为什么被拒）；远端文件工具与 `web --ssh-fs` 的文件面/终端见 [decisions/20-adr-remote-filesystem.md](decisions/20-adr-remote-filesystem.md) |
| 判断某个文件/功能是被删了，还是从没存在过 | [records/removals.md](records/removals.md)（删除与改名台账） |
| 在这棵树里加一个工具、插件或设置页面 | [guides/30-extension-recipes.md](guides/30-extension-recipes.md)（三个可运行的最小样例与门禁） |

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

## 文档分类

| 目录 | 内容 | 入口 |
| --- | --- | --- |
| `decisions/` | ADR 与设计决策：Rust、平台层、hooks、终端、工作台、界面移植、远端、PTY、缓存、Host、技能发现与附件、eval 统计与召回融合、数据查询与图表/Office 深度/market 三类 bundle | [decisions/README.md](decisions/README.md) |
| `records/` | 执行记录、交接与删除台账 | [records/README.md](records/README.md) |
| `planning/` | 路线图、缺口账本与内核计划 | [planning/README.md](planning/README.md) |
| `guides/` | 扩展最小样例与内核基础清单 | [guides/README.md](guides/README.md) |
| `ops/` | 性能、CI、发布与界面负载记录 | [ops/README.md](ops/README.md) |
| `comparisons/` | 其他 agent / 参考实现对比 | [comparisons/README.md](comparisons/README.md) |
| `ecosystem/` | 对树外用户的稳定契约与非目标 | [ecosystem/README.md](ecosystem/README.md) |
| `manual/` | 使用者与维护者手册分册 | [manual/README.md](manual/README.md) |
| `contracts/` | 冻结契约原文与 `.zh.md` 译文 | [contracts/README.md](contracts/README.md) |
| `assets/` | 截图与独立设计稿 | [assets/README.md](assets/README.md) |

## 契约 —— 冻结的接口面

[contracts/](contracts/README.md) 目录里有七个入口文件：
[events-v1.md](contracts/events-v1.md)、[cli.md](contracts/cli.md)、[api.md](contracts/api.md)、
[m4-surface.md](contracts/m4-surface.md)、[m5-surface.md](contracts/m5-surface.md)、
[m6-surface.md](contracts/m6-surface.md) 和目录自己的 [README.md](contracts/README.md)；
对应中文译文以 `.zh.md` 与原文成对保存。

## 状态，照着诚实的读法

`已交付` 是文档自身的证据，不是这张表的看法。`部分交付` 的文档会写清哪些已进、哪些刻意没造；历史交接与执行记录保留当时的数字，但顶部会指向当前状态。文档之间冲突时，以代码、冻结契约和可复核运行记录为准；这张索引或某篇文档与事实不符时，改文档而不是改测试去迁就它。

## 别让这份索引烂掉

`h-agent help` 的用法文本结尾会点名这个文件（[crates/cli/src/lib.rs](../crates/cli/src/lib.rs) 里的 `USAGE`），而 `cargo run -q -p archcheck --offline` 会在它点名的某个 `docs/<file>.md` 不在磁盘上时让 `docs.missing` 失败。新文档在这里或分类 README 里加一行；删掉一篇，意味着要在同一次改动里先改那行用法文本与相关链接。

开头的计数是最容易悄悄烂掉的东西。检查办法是 `node scripts/checks/check-doc-counts.cjs` 会递归统计 `docs/**/*.md`，并且 `crates/core/tests/conformance.rs` / `crates/core/tests/contract.rs` 会核对事件用例与语料计数，对不上会让门禁失败。

**状态同步规则：** 改一篇文档顶部的状态或完成范围时，同一次改动里改其分类 README 或本索引对应行。历史记录里的旧数字不重写，但要就近标成「某日期快照」并指向当前来源；不要让一句旧「未做」在索引或交接文档里单独存在。