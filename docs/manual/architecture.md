# 架构与安全

> 本页解释 agent 为什么长成这样：事件日志的数据模型、单轮执行流程、crate 分层与安全边界。
> 返回 [手册总览](../manual.md)｜上一篇 [使用与能力](using.md)｜下一篇 [参考与运维](reference.md)

## 3. 数据模型：只追加事件日志

三条法则（[../AGENTS.md](../../AGENTS.md)）：

1. 关于一个会话的每个事实，都是 `<dataDir>/sessions/<id>.jsonl` 里按顺序追加的一行，永不重写。
2. 未知的事件**类型**是数据（跳过并计数）；未知的**版本**是错误（拒绝这个文件）。
3. 该 fail closed 的地方就 fail closed，并说清你没做什么。

落盘时机是这条法则的一部分：一条记录在被 `write` 之后就在文件里、任何读者都读得到，
但「在设备上」是另一个时刻。出厂策略把落盘攒到一轮结束——所以一轮被报告为完成时它
已经持久，而掉电只能拿走**还没完成**的那一轮（`store.fsync` 可改回每条一落）。

当前构建认识 53 种事件（权威清单 [contracts/events-v1.md](../contracts/events-v1.md) 与 `EventType::ALL`）：

| 用途 | 事件 |
| --- | --- |
| 会话 | `session/start`、`session/system`、`session/end`、`session/archived`、`session/renamed`、`session/titled`、`session/approve` |
| 轮与步 | `turn/start`、`turn/end`、`turn/outline`、`step/start`、`step/end` |
| 消息 | `user/message`、`assistant/message`、`assistant/attempt`、`system/message`、`developer/message` |
| 模型调用 | `llm/call`、`request/header`、`request/context`、`model/selection` |
| 工具与文件 | `tool/call`、`tool/result`、`file/write`、`file/revert`、`image/offload` |
| 审批与计划 | `approval/request`、`approval/decision`、`plan/mode` |
| 压缩 | `compaction/start`、`compaction/end`、`compaction/summary`、`compaction/summary-error`、`compaction/prune`、`context/compressed` |
| 钩子 | `hook/rewrite` |
| 目标 | `goal/created`、`goal/continued`、`goal/ended` |
| 子代理与工作流 | `subagent/catalog`、`subagent/descriptor`、`workflow/agent`、`workflow/run` |
| 收件箱与状态 | `agent/inbox`、`agent/status` |
| 终端与沙箱 | `terminal/run`、`terminal/end`、`sandbox/mode` |
| 工作台 | `workbench/switch` |
| 命令与进展 | `command/run`、`progress/update` |
| 反馈 | `feedback/record` |
| 其它 | `error` |

加一个事件类型要同时改五处（`EventType::ALL`、契约的目录行与 §4 小节、一致性用例、
用例计数、`docs/README.md` 的语料计数），少一处就有一条谎——`crates/core/tests/contract.rs`
会替你核对表格与计数。

`index.db` 是派生数据：删掉什么都不会丢，`h-agent index --rebuild` 从日志重新推导。

## 4. 单轮执行流程

1. **组装上下文**：工作台系统提示词 + 工作区根的 `AGENTS.md`（缺省回退 `CLAUDE.md`，
   上限 32 KiB，注入块带 `<!-- project instructions:AGENTS.md -->` 标记）+ 收窄后的
   工具表 + 日志投影（含压缩块）+ 技能与专家名册 + 目标。
2. **调模型**：`llm/call`，流式回包；请求头与上下文摘要记成 `request/header`、`request/context`。
3. **决断**：写 `assistant/message`。没有工具调用就 `turn/end`；有就走下一步。
4. **过策略**：`crates/tool/src/safety/policy.rs` 是点名制——没被点名的工具会被兜底规则静默拒绝。
   命中危险清单的（`rm`、`del`、`format`、`mkfs`、`shutdown`、`curl`、`bash` 之类）转成待批。
5. **执行**：在沙箱里跑，产生 `tool/call` → `tool/result`；输出受截断限制，超限内容溢写到文件。
6. **回到第 2 步**，直到这一轮没有更多工具调用。

轮次之间可以：

- **取消**（`POST .../cancel`）——打断正在跑的这一轮；
- **转向**（`POST .../steer`）——给下一步排队一条消息，不打断当前步，记 `agent/inbox`；
- **压缩**（默认 200 事件触发）——把旧区间折成带名字、可还原、可搜索的块；
- **分叉**（`h-agent session fork`）——在某个 seq 处复制成新会话，默认停在最后一个完成的回合，
  不会带着一个开着的轮次走。

两个改写缝与一个决策缝的设计理由在 [11-adr-agent-hooks.md](../decisions/11-adr-agent-hooks.md)。

## 8. 项目构成

### 8.1 28 个产品 crate，四层

`architecture.yaml` 是权威；下面这张表是同一份信息，外加每个 crate 拥有什么。

| 层 | crate | 拥有什么 |
| --- | --- | --- |
| L0 | `core` | 事件信封、id、规范 JSON、错误种类、摘要 |
| L0 | `config` | 配置文件、home 目录、默认值、校验 |
| L0 | `markdown` | Markdown 加载器共享底座：确定性文本、受限文件读取、拒绝壳与带引号扫描 |
| L1 | `exec` | 起进程、杀进程树、沙箱钩子 |
| L1 | `sandbox` | job object + write-restricted token、bwrap/Landlock、`sandbox-exec` |
| L1 | `mcp` | MCP 客户端：stdio 与 HTTP 两种传输 |
| L1 | `skill` | 技能发现、frontmatter、扫描 |
| L1 | `net` | HTTP GET/POST、TLS 根证书、HTML→文本 |
| L1 | `experts` | Markdown 写的专家/团队名册 |
| L1 | `workbench` | 能力包的解析、工具收窄、日志里的归属 |
| L2 | `session` | 日志存储、投影、压缩、fork、二进制块 |
| L2 | `llm` | provider 契约、SSE 客户端、内容分段 |
| L2 | `tool` | 注册表、执行器、策略、审批、内置工具 |
| L2 | `protocol` | 与界面共享的 wire 类型 |
| L2 | `agent` | 轮次循环、历史、钩子、收件箱 |
| L2 | `store` | SQLite 索引与它的检索 |
| L2 | `run` | 后台运行的持久记录：一次运行的归属、状态与恢复视图 |
| L2 | `subagent` | 目录、描述符、后端、归档、权限 |
| L2 | `goal` | 目标的领域模型、事件、折叠、运行时认领 |
| L2 | `schedule` | rrule 子集与时刻表 |
| L2 | `market` | 索引、摘要校验的安装、能发现篡改的卸载 |
| L2 | `plugin` | 讲 stdio JSON-RPC 的插件宿主 |
| L2 | `team` | 共享工作板、并行 worker、任务图 |
| L2 | `context` | 压缩块、裁剪、账本 |
| L3 | `server` | HTTP/1.1 + WebSocket，全部路由 |
| L3 | `runtime` | 可复用装配层：桥、上下文工具与 tool wiring |
| L3 | `kernel` | 对外稳定的内核门面：重导出打开日志、构造 provider 与跑一轮所需的公开类型 |
| L3 | `cli` | `h-agent` 二进制与它的子命令 |

分层图不是建议：边指向上层时 `make arch` 让构建失败。一个 crate 就是一个边界。

`market` 与 `plugin` 的边界也在这里：L2 `market` 只负责 bundle 的索引、摘要校验、安装/卸载和打包，不启动插件；L2 `plugin` 宿主才在 `plugin start` / `call` 时启动独立进程。CLI 的 `market` 命令只调用 `market` 这一层，索引 URL 由操作者提供，不接账号或在线商店。设置页的 `/api/market` 路由不把 `market` 库拉进 server：server 只持有 CLI 填进来的控制句柄，由 CLI 在自己的进程里跑同一条 `market` 命令并回传 JSON。

### 8.2 其它目录

| 路径 | 是什么 | 规矩 |
| --- | --- | --- |
| `tests/` | 语言中立的判据：一致性用例、fixture、golden | 只读——永远不要改用例去让某个 reader 通过 |
| `tools/` | `archcheck`、`bench` | 只在构建期用，不进二进制 |
| `docs/` | 决策、记录、对比、运维 + 冻结契约 | 分类见 [README.md](../README.md) |
| `web/` | React 界面，构建进 `web/dist` | 界面依赖为零；`web/src/api/core/protocol.ts` 必须与 `crates/protocol` 同一次提交里改 |
| `apps/` | 图形外壳 | 谁都不许 import 它 |
| `skills/` | 随树发布的技能 | 技能是数据不是代码 |
| `workbenches/` | 内置工作台的源文件 | 运行时扫描根在配置里，不是这里 |

**模式与插件**：模式（`WORKBENCH.md`）是角色提示词 + 工具策略 + `plugins:` 装配清单；插件是能力包
（内置预设模块，或 `<dataDir>/plugins`、`market/bundles` 下的外部包，可同时带 stdio 工具运行时与
`contributes.ui` 界面面板）。`crates/workbench` 只做纯声明解析与工具名单计算；`crates/runtime` 按模式
激活外部插件、把插件工具并入白名单并注入其提示词节；`crates/cli` 统一扫描插件目录、提供编辑/目录/
重扫与全局启停接口，并在 Web 宿主每轮构建前比较能力文件指纹；`crates/server` 暴露 `GET /api/plugins`、
`POST /api/plugins/reload` 与 `POST /api/plugins/{name}/enable|disable|remove|update` 以及 `POST /api/plugins/import`（`remove` 卸载进程/市集插件包并删除安装目录，`import`/`update` 复用 `h-agent plugin import` 导入器）。创造模式 `creator` 就是这套机制的默认使用者。
| `examples/` | 能跑的样例（一个插件） | 要么一直能跑，要么删掉 |
| `scripts/` | `sync.cjs`、安装脚本 | 运行时不许依赖它们 |
| `bin/` | 发布二进制，手工重建 | 不是 cargo 产物 |

### 8.3 前端

`web/package.json` 的依赖、版本与数量以 [技术栈与版本基线](overview.md#11-技术栈与版本基线) 为准；
除字体资源外只有四项功能依赖。界面不引入 UI 框架或 CSS 框架是一项决策，不是疏忽：要加功能依赖得先有决策记录。

### 8.4 契约与语料

冻结的东西在 [contracts/](../contracts/README.md)：v1 事件格式、CLI 文本、HTTP/WS 协议、
M4–M6 的 crate 接口面。守约的证明是 `tests/` 下的语料：43 个事件用例、57 个 HTTP 用例、
8 个 WS 用例、5 份 fixture 日志、3 个 golden，全部语言中立。

## 9. 安全模型

按「最坏情况先假设」写：

- **fail closed**：约束不住的沙箱拒绝启动；跑不了的检查报 `SKIP`；没做完的一波不许标成做完。
- **点名制**：没被 `policy.rs` 点名的工具会被兜底规则**静默拒绝**——忘了点名是拒绝，不是放行。
- **危险清单**：删盘、格盘、关机、下载并执行、换 shell 之类的命令会被转成待批，而不是直接跑。
- **审批**：每个需要裁决的动作先写 `approval/request`，再等人；`never` 下直接拒绝。
- **收窄只减不加**：工作台只能减工具，不能授权；沙箱与审批是进程级的。
- **进程故障边界**：release 构建使用 `panic = "abort"`，进程内 `catch_unwind`/线程 `join`
  只在 unwind 构建（debug/测试）下兜底；不受信扩展必须在独立子进程运行，崩溃只报
  `child_exited` 或超时。见 ADR-37。
- **loopback + token**：服务只监听本机，API 要 bearer token，部分端点还要协议头与同源 Origin。
- **日志即审计**：`tool/call`、`tool/result`、`approval/decision`、`file/write` 全在日志里，
  重启后仍在。
