---
dir: crates/agent
layer: L2
role: one-turn agent loop and transcript summarizer; owns event ordering and the consumer-owned tool hook
public: [h-agent-agent]
may_import: [h-agent-core, h-agent-llm, h-agent-session, h-agent-context]
must_not: [h-agent-tool, h-agent-server, h-agent-cli]
gate: cargo run -q -p archcheck --offline
---

## 做什么

从已退役的 Go 树移植过来的单轮 agent 循环与转录摘要器。`Agent::run` 驱动一个 user 轮次：它通过 h-agent-session 重新投影那份只追加日志（不变量 I1），按冻结的 events-v1 顺序发事件（信封里的 step 从 1 开始，payload 里的 index 从 0 开始），只在第一个文本片段到达之前重试 provider 失败，取消时恰好关闭一次流，同时仍然写下 `turn/end`，并把工具调用结果送回模型。`ProviderSummarizer` 把一段有序事件折叠成消息并对其摘要——不用工具、不重试、不回退，且剥掉思考标记。

## 目录

`src/lib.rs` 仍是唯一模块清单；实现按“主循环、上下文投影、事件分发”分目录，模块名保持平面路径。

| 目录 | 负责什么 |
| --- | --- |
| `src/loop/` | `Agent` 主循环、token 预算、共享运行预算（`RunBudget`）、取消、重复调用防护、`ToolRunner` 钩子、`AgentRegistry`/`AgentFactory` 与 `RunCoordinator` |
| `src/context/` | 历史重建、wire payload、turn facts、摘要器和不可信输出包装 |
| `src/events/` | `Dispatch` 观察者、`Hooks` 改写、持久 inbox 与跨进程 sidecar、`ConsumedWork` 轮次消费投影和错误元数据 |

新增文件先选目录，再在 `lib.rs` 里加 `#[path = "<dir>/<file>.rs"] pub mod <name>;`；`Agent`、`Options`、`RunResult` 等公开面仍从 crate 根导出。

## 公开面

`Agent`、`Options`、`RunResult`、`Cancel`，`ToolRunner` 与 `EventLog` 两个 trait 和 `ToolResult` 形状（这就是那个刻意收窄、由消费方提供的工具钩子，如今由 `h-agent-tool` 实现），计划模式的 `PLAN_TOOLS`/`plan_allows`/`EXIT_PLAN_TOOL`/`PlanReview`/`PlanDecision`（`exit_plan_mode` 由循环自己处理：宿主通过 `Options::plan_review` 提供人工审核，批准后同一回合关掉计划模式并写 `plan_mode` 行；没装审核器时 fail closed），payload 常量与 stop/reason 助手，`history` 助手，`err` 元数据助手，两个扩展面——`Hooks`/`Hook`/`HookCall`/`HookOutcome`/`HOOK_PHASES`（六个相位：`pre-step`/`request`/`post-tool` 改写、`request-error` 决定重试、`pre-tool` 否决、`turn-stopping` 在自然结束前 steer，见 `docs/decisions/11-adr-agent-hooks.md`；装了任一 hook 时 `batch` 被拒，`CODE_BATCH_WITH_HOOKS`）与 `Dispatch`/`EventView`/`Listener`/`Problem`（纯观察：每追加一行就 `emit`、在轮次边界 `serial`），常驻面——`Agent::pending`/`enqueue`/`kick`/`when_idle`/`run_maintenance`/`phase` 建在 `inbox` 里的持久队列上（`Inbox`/`Msg`/`Target`，其行是 `agent/inbox`，其维护窗口是 `agent/status`）——以及 `ProviderSummarizer` / `Summary` / 摘要器的错误常量，`ConsumedWork`/`TurnConsumption`/`TurnWork`/`fold_consumed_work`/`is_empty_completion` 消费投影（区分有步骤或认领过输入、空转完成与未完成轮次，并列出被取消且从未运行的 inbox 输入），`AgentRegistry` 与它上面的 owner 作用域工厂 `AgentFactory`/`AgentHandle`/`AgentData`/`CreateMode`（装配完成才发布、初始化失败或取消不留下半成品、句柄只释放自己 owner 的会话；`Restore` 从日志找回模型/provider 选择且不重复写 `model/selection`），和 `RunCoordinator<T>`——按 id 登记、取消和移除在途运行的共享活跃表，供子代理取消器与 HTTP 服务端共用。

## 运行预算与取消（G08 试点）

`loop/run_budget.rs` 提供一个线程安全的共享账本 `RunBudget`（`RunLimits` 限定调用次数、费用微元与截止时间）。`Options::run_budget` 显式设置后，循环在每个模型步骤开始前先取一份 `BudgetLease`：取消、过期或额度耗尽的运行不会打开下一次 provider 请求；耗尽记录 `budget_calls` / `budget_cost` / `budget_unknown_cost`，截止时间按 `timeout` 取消处理。未设置 `run_budget` 时行为与原来完全一致（仅 `max_steps` 与 `cancel`）。

- 嵌套调用持有同一个 `RunBudget` 的克隆即共享总账；`narrow(limits)` 派生一个不超过父级当前剩余的更严格子预算，子预算每次 `try_call` 同时扣除子账本与父账本。两个并发子任务争抢最后一个额度只会有一个成交。
- 价格未知（`CostEstimate::Unknown`）在设有费用上限时直接拒绝，绝不当成 0；未设费用上限时仍记为一次未知价格调用。未上报就丢弃的 `BudgetLease` 保守按未知价格结算，不把预留额度当没花过。
- `Options::run_budget_step_cost` 由宿主声明单步模型费用，默认 `Unknown`。当前尚未接入 CLI 配置与真实计费表，属于显式启用的试点 API。

## 长任务恢复预览（G09 试点）

`loop/recovery.rs` 把日志（以及宿主提供的外部回执、验收结果）折叠成只读的 `RecoveryPreview`，用于重启后先展示再决定如何继续。它区分 `can_continue`（可以向前推进：续跑计划中的步骤、核对未知结果、修复验收）与 `can_redo`（可以重做同一副作用），已确认或结果未知的工具调用永远 `can_redo == false`，列入 `forbidden_redo()`。

- 可恢复点覆盖四类中断位置：`Planning`（step 已开、未发出工具）、`ToolDispatched`（tool/call 已落盘但无结果，或结果异常）、`Receipt`（调用方适配后的外部回执：confirmed/pending/rejected/unknown）、`Acceptance`（验收失败可修可重验，但不会解锁已确认写入）。
- 预览不追加任何日志、不调用工具、不复制工具参数或正文；摘要只含调用 id、工具名、状态与调用方给的 digest。
- 当前是纯函数试点 API，尚未接 CLI/Web 的恢复入口；调用方负责把 `h_agent_tool::ExternalActions` 账本适配为 `ReceiptEvidence`。

## 依赖与边界

只依赖 h-agent-core（事件与错误）、h-agent-llm（冻结的 provider 契约）、h-agent-session（store 与投影）、h-agent-context（工具结果修剪的纯函数）、serde（把带时刻的流记录序列化为 wire JSON）和 serde_json。绝不导入 h-agent-tool 或任何更高层；工具由 `ToolRunner` 提供。历史永远从日志重建——本 crate 不保存会话真相的第二份副本。没有 async 运行时，没有 unsafe；serde 只服务于 events-v1 的 wire 形状，不引入第二套序列化模型。

## 不要做

- 不要在内存里保留队列：一个已经被接受的 prompt 必须活过进程，所以它要进日志。
- 不要为普通轮次写 `agent/status`：每轮两行诊断没有任何读者。
- 已设置 `PromptRecorded` 时不要再写一遍 prompt。
- 不要在文本片段之后重试。
- 不要为被取消的轮次发 `error` 事件。
- 不要把工具调用或推理内容送给摘要器所用的模型。
- 不要退回到编造的摘要文本。
- 不要允许观察者反驳改写者：listener 绝不能改变循环发出的内容——那是 `Hooks` 的事，而且它有记录。
- 不要加 `h-agent-tool` 依赖，也（不经 `may_import` 声明）不要改 `Cargo.toml` / `architecture.yaml`。
- 不要让修剪只活在内存里：`Options::prune` 必须把这次替换写成可重放的 `compaction/prune`（目标 seq、callId、前后字节），折叠时按 seq 替换消息文本；原始 `tool/result` 一个字节都不改。目标不存在、不是工具消息或字节数不匹配时让折叠失败，不能静默假装修剪过。`Options::cache.allows_history_rewrite` 为假时必须拒绝修剪，并在 `request/context.pruneBlocked` 上说出来。
