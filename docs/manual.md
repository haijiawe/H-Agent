# agent 手册

> 本文档面向使用者、维护者和评审者，说明 agent 的定位、运行方式、能力边界与验证方法。
> 它不是决策记录（`docs/08`–`docs/24`），也不是交接文档（[13-handover.md](records/13-handover.md)）。
> 当本文档与代码、契约或实测结果不一致时，以代码、契约和实测为准，并将差异视为文档缺陷。

## 怎么读

这棵树里的文档按用途分开，不要从第一页顺读到最后一页。先选一个目标：

| 你想 | 读 | 类型 |
| --- | --- | --- |
| 第一次构建、跑一轮、开界面 | [概述与快速开始](manual/overview.md) | 教程 + 解释 |
| 查工具、沙箱、目标、技能、子代理、界面 | [使用与能力](manual/using.md) | 操作指南 + 参考 |
| 理解事件日志、执行流程、crate 分层、安全模型 | [架构与安全](manual/architecture.md) | 解释 |
| 查 CLI、HTTP/WS、构建、发布、边界 | [参考与运维](manual/reference.md) | 参考 |
| 看本机实测证据与明确不声称的能力 | [验证记录与限制](manual/verification.md) | 记录 |

三条常见路径：

- **只想跑起来**：读 [概述与快速开始](manual/overview.md) 的 §2，再按 §2.5 配置模型与数据目录。
- **要改代码**：先读 [../AGENTS.md](../AGENTS.md)，再读 [架构与安全](manual/architecture.md) 和 [docs/README.md](README.md)。
- **要判断能不能依赖**：读 [参考与运维](manual/reference.md) 的 §11 与 [验证记录与限制](manual/verification.md)。

## 手册分册

### [概述与快速开始](manual/overview.md)

定位、技术栈与版本基线、构建、`doctor`、跑一轮、开界面、配置与数据目录、工具链约束。

### [使用与能力](manual/using.md)

内置工具与条件工具、沙箱与审批、计划模式、目标与定时任务、技能/专家/MCP/插件/市场、
子代理与团队、上下文压缩、工作台、终端、前缀缓存，以及浏览器界面。

### [架构与安全](manual/architecture.md)

只追加事件日志、单轮执行流程、二十八个产品 crate 的分层、契约与语料、fail-closed 安全模型。

### [参考与运维](manual/reference.md)

CLI 命令表、HTTP/WS 路由、协议与认证、构建验证发布、推送方式、边界与未实现项、延伸阅读。

### [验证记录与限制](manual/verification.md)

本机与 hosted runner 上实际跑过的证据，以及这个构建明确不声称的能力。这里保留历史记录，
不是待办清单。

## 版本与事实

- **精确版本只维护一处**：[概述与快速开始 §1.1](manual/overview.md#11-技术栈与版本基线)。
  其他页面提到具体版本时，若与那一节冲突，以那一节为准；历史测量记录会保留当时的版本号。
- **文件数、crate 数、事件数、语料数由脚本核对**：`scripts/checks/check-doc-counts.cjs` 会读取
  `architecture.yaml`、`crates/core/src/contract/event.rs` 和 `tests/conformance/cases/`，不从散文里猜。
- **契约是冻结的**：事件格式、CLI 文本、HTTP/WS 协议和 M4–M6 的 crate 表面在
  [contracts/](contracts/README.md)；改它们要同时改译文和语料。

## 文档地图

| 在哪 | 回答什么 |
| --- | --- |
| [../README.md](../README.md) | 项目首页：定位、快速开始、仓库结构、文档入口 |
| [../AGENTS.md](../AGENTS.md) | 一次改动必须遵守的规则：三法则、六反模式、依赖预算、推送方式 |
| [README.md](README.md) | `docs/` 的总索引：决策、记录、对比、运维、契约 |
| [contracts/](contracts/README.md) | 七份冻结契约 |
| [13-handover.md](records/13-handover.md) | 接手这棵树时先读的现状与坑 |
| [agent-gaps.md](planning/agent-gaps.md) | 还缺什么、优先级与代价 |
| [bench.md](ops/bench.md)、[ci.md](ops/ci.md)、[release.md](ops/release.md) | 性能、CI、发布的具体记录 |

## 维护规则

1. 新增或修改功能时，先改代码与测试，再改本手册对应分册；不要只改 README。
2. 精确版本、事件数、crate 数、语料数不要在多处手写；能由脚本核对的就交给脚本。
3. 新增事件类型要同时改五处：`EventType::ALL`、`contracts/events-v1.md` 的目录行与 §4、
   `tests/conformance/cases/events/` 的用例、用例计数、以及 `docs/README.md` 的语料计数。
4. 删掉一篇文档时，先改 `docs/README.md` 与所有引用它的链接，再删文件。
5. 每次文档改动跑 `node scripts/checks/check-links.cjs` 与 `node scripts/checks/check-doc-counts.cjs`；
   涉及契约时再跑 `node scripts/checks/check-translations.cjs`。
