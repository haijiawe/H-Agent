# 参考实现有、agent 缺什么 —— Agent 层差距清单

> **边界：这是参考对照，不是产品承诺。** DSH 只是拿来对照的外部件；表里写“未实现”不等于
> 产品必须做，做不做由本树自己的需求和代价决定。产品完成标准以 `README.md` 与
> `docs/manual/` 为准，不以“和参考实现一样”为准。
>
> **这份文档要回答的问题**：拿原版 DSH（2026-12-16 起对照源码 0.3.0-rc.2；此前是 0.3.0-rc.1 与 0.2.2-rc.5）
> 当参照，逐项检查 `H-Agent` 的 agent 执行层**少了哪些能力**、
> 现在到哪一步、缺的代价是什么。
>
> **谱系（先读这段，否则会误读全文）**：
> 对标对象是 DSH（TypeScript）。**2026-12-16 起对照版本为 0.3.0-rc.2**，此前依次是 0.3.0-rc.1（2026-12-14）
> 与 0.2.2-rc.5。rc.2 对内核最相关的变更是 `ctx.agents` 的工厂/句柄语义与测试注册接口
> （`create`/`resume`/`createFromData` + `AgentHandle.dispose()`，测试改用 `registerTestAgent`），
> 其余升级项属于模型适配层或桌面产品；逐项结论见文末「2026-12-16 DSH 0.3.0-rc.2 复核」。
> 两版差在结构，不在凭空长功能：0.3.0 把 `dsh-session/src/index.ts`（1465 行）拆成
> `session.ts`(211) + `store.ts`(81) + `validation.ts`(523) + `surface.ts`(349)，首次有了写入校验；
> `dsh-tools` 用 `registry.ts`/`entries.ts`/`step.ts`/`agent-tools.ts` 换掉了 `executor.ts`
> （`pipeline.ts` 742→861）；`dsh-llm` 新增 `request-images.ts`(105)；`dsh-mcp-client` 从 13 个文件
> 19 个，长出 OAuth 与工具装载。崩溃修复 `repair.ts` 与 `generation.ts` **在 0.2.2 就有**，
> 0.3.0 只是沿用（前者 195 行逐字节不变），不要把它们记成新版新增。
> 本树是一个独立的 Rust 实现，不是任何外部实现的逐行移植；两者在 agent 层各有取舍，
> 所以下面逐项比较的设计差异是待补齐的账，不是移植 bug。
>
> **状态四态**：已实现 / 部分实现 / 未实现 / 刻意不做（最后一态列出代价，但不当缺陷算）。
> 每条都指到 DSH 的源文件符号与 agent 的 crate·文件；从 README/注释推断而未逐行验证的，标注「据注释，未逐行验证」。
>
> **交付记录（2026-11-20）**：P0/P1/P2 项已按波次补齐——C waterfall = `69aa3c9`(W5) + D 波 `01fd95b`（第三相位 `request-error` 决定是否重试）、F revision/CAS = `d6c98b2`(W3)、G 依赖图+journal = `fedd8fe`(W6)、H-Agent surfaceOp+pruner = `6150b27`(W4)、E 子代理 = S1–S5(`47118db`/`cec20ec`/`a42df34`/`ea42128`/`cae8d74`) + W1(`5343e28`) + S2/S3/S4 收尾（`maxActive` 配置、`ChildLock`、`Providers` 注册表、`Delivery`/`interrupt`/`deliver`、`continuation` 消息、`delegationDepth` header 权威）。仍欠：F 的 steer（同步 CLI 无异步注入通道，以 pause→cancel 表达）、H-Agent 的 image-offload（此设计下无对象可卸，非缺口；2026-12-14 改写为请求预算 + `image/offload` 事件，理由见 §H-Agent）；C 的通用 `emit`/`serial` 监听器分发已补（G2 的 `Dispatch`）；F 的 race fence 已补（`h_agent_goal::fence` + `goalfence::hook`，每步重校验）；H-Agent 的三事件事务/孤儿检测/summary-error 已补（C 波）；`interrupt` 已提供**进程内**版本（按 child id 取消已注册的 token）与**跨进程**版本（`h-agent subagent interrupt` 标记文件，长驻 Runner 轮询后 trip 同一 token）；一次性 worker 进程不受跨进程中断影响；A 常驻 phase 机 = G3/G4（`49ab189`，`phase`/`kick`/`when_idle`/`run_maintenance` + 双持久队列 `agent/inbox`）、D attempt 记账 = G1（`09c255e`，`request/header` + `assistant/attempt`）、F steer = G5（`ded692a`，每步先认领 `next-step` 队列）、E 子代理异步 settled 通知 = G6（`Runner::spawn` → 父队列 `next-turn`，工具 `background:true`）。**八项（四项「刻意不做」+ 四项「部分实现」）已全部补齐。**
>
> **2026-12-13 补记**：在八项边界上又补了三个真实缺口，不新增层——`assistant/attempt` 现在带本次尝试自己的 `usage`/`durationMs`/`firstTokenMs`（D）；`compaction/summary` 与 `summary-error` 可带 `meta{model,usage}`，自动压缩路径也写（H-Agent）；`interrupt` 的调用者若已写 `session/end` 就失去祖先权限，user 仍可清残留 marker（E，live 约束）。其余项（A 常驻、C 扩展点、F 目标、G 团队、I 工具执行、持久化）复核后保持原设计，没有为了“和 DSH 一样”再加抽象。
>
> **2026-12-14 补记（对照 0.3.0-rc.1）**：把 0.3.0 的内核机制逐项落到本树，八个真实缺口已实现——
> 流中断后的 `partial` 语义；崩溃与中途 fork 的开放尾部用 `synthetic` 修复记录闭合（不再拒绝 mid-turn
> 切点）；`store` 落盘前的 payload 形状校验；LLM 重试的指数退避与抖动；按 step 冻结工具定义；图片预算与
> 持久 `image/offload`；MCP 连接代际与单飞重连；导入器的陈旧映射。
>
> **2026-12-14 第二批（补齐上一批的三处“机制不同”）**：MCP 的按需单飞换成**后台退避监督**——
> `crates/mcp/src/lib.rs` 的 `Reconnect`（500 ms 起翻倍、30 s 封顶、10 次）与 `retry_loop`：内联重连失败后
> 由一条守着条件变量的线程按预算重试，`close` 立刻叫停，stdio 不参与（重拉是一个状态不同的新进程）。
> 图片预算的**计量口径**移到编码方：`crates/core/src/encoding/codec.rs` 的 `base64_encoded_len` 与
> `crates/llm/src/contract/contract.rs` 的 `image_pressure`，限流和编码不会再各算一套；判定仍在历史构建时
> 做，因为只有那里能把“第几张图”落回具体 `seq`（DSH 在请求层拒绝、上层重试，本树少了那次注定失败的往返）。
> 同批补上的第四项：**PTC 语句级工具绑定**（`run_script`），见 §H-Agent 末尾的说明——引擎、接缝与事件粒度都在那里交代。
>
> **2026-12-19 补记（DSH 外围包通用逻辑落地）**：把上一轮调研的七条可吸收通用逻辑实现到本树——
> ① 子代理进程后端 v2（握手/取消/停止原因 `StopReason`/安全诊断/敏感环境变量清洗，保留 v1 兼容，`crates/subagent/src/runner/backend.rs` + `crates/cli/src/collaboration/subagent_cmd.rs`）；
> ② PTC 脚本语义（`StopReason`、结构化 `ScriptOutcome`、`phase`/`log` 进度各 128 条 + `droppedProgress`、宿主取消/超时中断、`meta.scriptRun` 始终存在；`runInBackground` 把整段脚本作为持久作业写入 `<workspace>/.h-agent/runs` 的 `ptc` 记录，带独立取消令牌、租约心跳与 `job`/`cancel`/`list` 控制，兼容 `job action=runs`/`job kill`，`crates/tool/src/ptc/`）；
> ③ 电脑操作治理层（`authorizedApps` 独立授权、`authorizedWindows` 窗口级持久授权、`allowSystemInput` 默认关闭、写前观察 `computer_observe_first`、动作后待复观察、输入台账与取消/出错 `release_inputs`、`action=release`，`crates/tool/src/builtin/runtime/computer*.rs` + `crates/exec/src/desktop/computer.rs`）；
> ④ 持久终端工具（session 归属 agent 所有权校验 `pty_forbidden`、单活跃发送 `pty_send_active`、read/write 等待原因 `ready`/`output`/`session_exit`/`timeout`/`inferred_idle`/`stdin_read`/`accepted`、Linux procfs 输入等待推断 `InferStdinRead`、kill 等待进程退出，`crates/tool/src/builtin/runtime/pty.rs` + `crates/exec/src/process/pty*.rs`）；
> ⑤ `h-agent sdk` stdio JSON-RPC 2.0 入口（`initialize`/`session/new|resume|list|prompt|cancel|close`/`ping`/`shutdown`，流式 `session/delta`/`session/event` 通知与 `session/turnFinished` 停止原因，`crates/cli/src/sdk/mod.rs`）；
> ⑥ 连接器账号生命周期与固定版本校验（`accounts.json`、租约 `ACCOUNT_BUSY`、受信主机 https 校验 `untrusted_host`、`--pinned-version/--skill-commit/--skill-digest/--trusted-host`、`verify`/`accounts`/`connect`/`disconnect`/`run-account`，`crates/cli/src/periphery/connector.rs`）；
> ⑦ Office `office_render`（pdf/png 渲染 + 缺失字体诊断）与 `office_recalculate`（xlsx 公式重算、临时 profile、不改输入、输出可读校验，`crates/cli/src/office/office_external.rs`）。
> 同步前端设置页（电脑策略字段含 `authorizedWindows`、连接器固定版本校验与账号管理）与契约文档。`Host` 装配时把会话取消令牌通过 `Runtime::bind_cancel` 写入 `RunScriptTool` 取消槽，用户取消会同时中断正在运行的脚本，不再只停模型流。仍保留的边界：Office 外部转换依赖本机 LibreOffice；`stdin_read` 推断只在 Linux procfs 上可用（Windows/macOS 回退为 `inferred_idle`）；后台脚本的内层调用明细保存在 run record 中，不重放为主会话实时事件；`h-agent sdk` 走 stdio JSON-RPC 2.0，未做 ACP 线协议。
>
> **H-Agent 波（2026-11-20，参照 DSH 但按「比他好」重做）**：H1 `request/context` 记实际生效的采样参数与系统提示指纹（DSH 只记 provider/model）`5cc02ed`；H2 `turn/end.cancelledBy` 把停止原因**写进日志**（DSH 只在内存）`226921d`；H3 `h-agent-goal` 拆 `domain`/`fold`/`runtime` 且轮次决策变**纯函数** `next(snapshot)`（DSH 是异步有状态 driver），`Superseded` 与 `Ended` 分开 `45bfa5c`；H4 `h-agent web` 每轮后抽干队列 `b4be25d`；H5 `session/archived` + `h-agent session archive` + 归档祖先拒跑（把 `archive-admission` 做出来）`f74ecbf`；H6 用**证据测试**替代 `deepFreeze` `474677b`；H7 每会话一个常驻 `Agent` 跨轮复用（`host_builds` 计数证明只装配一次）。
>
> **2026-11-20 逐符号复核**：补齐的是这八项。对着 DSH 继续逐文件比，当时**仍有 6 项未实现**。其中 6 项已于同日补齐（`listDescendants`、`resolveAgentPath`、`subagentTiming`（库 + CLI + HTTP + 面板）、错误码词表、`interrupt` 祖先权限，以及 `archive-admission`（H5，用 `session/archived` + `h-agent session archive` 自建了归档概念））——**这一轮台账里已经没有「刻意不做」的归档项**。见文末「复核」节与 E 表末尾六行。**「与 DSH 结构等价」仍只对已点名符号的那批成立，不要用来概括整个 agent 层。**

规模对照（源码实测，排 tests/node_modules）：

| 子系统 | DSH 源文件数 | agent 源文件数 |
|---|---|---|
| agent 核心 | `core/agent` 9 + `core/agent-loop` 7 | `crates/agent/src` 8 |
| 子代理 | `subagent/subagent` **22**（4,784 行） | `crates/subagent/src` **15**（3,726 行；S1–S5 前为 5） |
| 目标 | `goal/goal` 7 + `goal/goal-round-driver` 3 | `crates/goal/src` 4（domain/events/fold/runtime） |
| 团队 | `team/h-agent-team` 10 | `crates/team/src` 5 |
| 压缩 | `compaction/` 5 个包 | `crates/context/src` 4 |

---

## A. Agent 循环形态

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 常驻 agent 对象，有身份 `id: SessionId` | `core/agent-loop/src/agent.ts` `class ReactLoopAgent` | `Agent` 带相位、待办队列与 `kick()`，同一进程内可以多轮驱动同一个会话（G3/G4）；`h-agent web` 现在**每个会话只装配一个 `Agent` 并跨轮复用**（H7 `crates/cli/src/web/runner.rs` 的 `ResidentHost` + `hosts` 缓存，`host_builds` 计数器证明两轮只装配一次），每轮结束再抽干队列（H4 `crates/cli/src/chat/resident.rs`）。CLI 单命令仍是每条命令建一个 | 已实现（web 常驻宿主，H7；CLI 单命令仍是一次性进程） |
| phase 机 `idle \| maintenance \| running` + `agent/status` 事件 | 同上 `setPhase` | `crates/agent/src/loop/agent.rs` 的 `phase: AtomicU8`（`PHASE_IDLE/RUNNING/MAINTENANCE`）+ `phase()` + `set_phase(next, record)`；普通轮次在 `session/start` 之后写 `running`、结束后写回原相位，`run_maintenance` 写 `maintenance`/`idle` | 已实现（G3/G4） |
| 回合间后台维护 `runMaintenance(job)`（不进模型） | 同上 | `Agent::run_maintenance(job)`：进 `maintenance` 相位、跑闭包、回 `idle`，闭包不进模型 | 已实现（G3/G4） |
| `kick()`/`whenIdle()` 持续驱动 | 同上 | `Agent::kick()` 抽干队列（先 next-step 再 next-turn，每条消息一个 `run`）直到为空；`when_idle()` 报告是否已经静止。`run()` 本身仍是「恰好一个 turn」，向后兼容 | 已实现（G3/G4） |

**仍然存在的代价**：一个 `turn` 依然是「读日志→发请求→写日志→返回」的纯函数，同样日志产生同样请求，没有隐藏的改写者——这一点没有让步。G3/G4 补的是**同一进程内的驻留**（相位、待办、`kick`），H4 把这个驻留接到了真实的长命进程上：`h-agent web` 在每轮结束后调 `resident::drain`，把 `agent/inbox` 里排着的东西（后台子代理的结算、另一进程写的 steer、浏览器第二次 POST）就地跑掉，**不需要等操作员再发一条消息**。但 CLI 单命令仍没有常驻宿主，也没有后台守护进程：要跨命令存活，仍然靠日志与 `h-agent-goal`/`h-agent-schedule` 另起一次 `run()`。做成 DSH 那样的长驻宿主得先决定是否引入后台进程，那是运维决定而不是代码决定。

---

## B. 输入队列

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 持久 inbox，从日志 fold（`agent/inbox/spliced` 事件投影） | `core/agent-loop/src/inbox.ts` `inboxProjectionDefinition` | `agent/inbox` 事件（splice 形状 `{target,start,removed,inserted}`，`crates/agent/src/events/inbox.rs` 的 `fold`），`Agent::pending`/`enqueue`/`kick` 全部从日志 fold，第二个进程能看到同一份待办（G3/G4） | 已实现（`agent/inbox`，G3/G4） |
| next-turn / next-step 双队列 | 同上 `ReactLoopInbox` | `crates/agent/src/events/inbox.rs` 的 `Inbox{next_turn,next_step}`，`Target::{NextTurn,NextStep}`；`kick()` 先取 next-step 再取 next-turn（先入队的 turn 消息不会插队） | 已实现（G3/G4） |
| `followup`=next-turn+wake | `agent.ts` `send()` | `Agent::followup` / `Agent::steer` 入队后 `wake()` 起唯一后台排空线程（`agent-agent-wake`，等空闲后 `kick()`）；`Agent::inject` 只入 next-step 队列不唤醒；`run()` 仍是「恰好一个 turn」，`kick()` 才是循环 | 已实现（G3/G4 + 异步唤醒） |
| `steer`=next-step+wake（持久） | 同上 | `/steer` 把文本持久写进日志为 `user/message{steering:true}`（`handle_steer`），并从进程内 deque 喂 `SteeringHook`；**G5 把投递做成持久的**：`steps()` 在每一步之前 `claim(next-step)`，取到的行写成 `user/message{steering:true}` 并进入本轮请求，因此跨进程、跨重启都成立；模型自然结束时若 next-step 队列非空，本轮直接续跑下一步而不关轮 | 已实现（记录与投递都持久） |
| `inject`=next-step 不 wake | 同上 | `Agent::inject(text)` 写进 `NextStep` 队列，不唤醒空闲 agent：消息停在队列里，下一次 `kick()`/`wake()` 才被取走 | 已实现（G3/G4） |
| `claim(target,turn)` 批量取 | `inbox.ts` | `crates/agent/src/events/inbox.rs` 的 `claim(session, target, &Inbox)` 每次取队头一行并写一条 splice 事件；批量由 `Agent::kick()` 循环 claim 完成（DSH 一次取全部 next-step + 一条 next-turn，效果相同，事件数不同） | 已实现（G3/G4，逐条 claim） |
| `cancel(cause,{keepInbox})` 保留队列 | `agent.ts` `cancel()` | `crates/agent/src/loop/cancel.rs` 的 `Cancel` 带 `Cause{Unknown,User,Parent,Timeout,Hook,Disposed}`（H2 `5cc02ed` 之后的提交）：第一个原因胜出、写进 `turn/end.cancelledBy`，**落日志**而不只在内存——DSH 的 cause 只活在进程里，重启就没了。`keepInbox` 的语义天然成立：队列本来就在日志里，取消从不删除待办 | 已实现（H2，比 DSH 多一条持久记录） |

**代价（已核对源码后下调，比初稿轻）**：运行中追加的输入在 agent 里**已经落日志**——见上行
`/steer` 与运行中 POST 的证据，进程重启后文本不丢，会作为上下文回到模型。真正的差异是结构性的：
DSH 有一个从日志 fold 出来的 next-turn / next-step **双队列**加 `claim` / `keepInbox` 语义，
agent 没有这一层，把"注入当前步"交给 `SteeringHook` 读进程内 deque。双队列能为"断点续接**正在跑的
那一轮**"提供更强保证，但那一轮本身随进程结束，收益有限，故不列为必须补的缺口。

---

## C. 扩展点（waterfall）

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| `emit/serial/waterfall` 三态分发器 | `core/agent/src/dispatch.ts` `AgentEventDispatch` | 两个面：改写面 `crates/agent/src/events/hooks.rs` 的 `Hooks`（六相位——`pre-step`/`request`/`post-tool` 改写并写 `hook/rewrite`，`request-error` 决定是否重试，`pre-tool` 只能否决，`turn-stopping` 用 `Steer` 在自然收尾前继续本轮）；观察面 `crates/agent/src/events/dispatch.rs` 的 `Dispatch`（`emit` 对每个已落盘事件调用全部监听器、不可否决；`serial` 在 turn 边界按注册序串行） | 已实现（G2 `09c255e` 后续提交；工具两相 2026-11-28；turn-stopping 本轮） |
| `agent/pre-step` 可改写 messages 或 reject、`startsRequestSeries` | `agent.ts` `preStep()` 派发 | `Hooks::run_pre_step_series` + `agent.rs step()`（改写 transient，不改 durable history；`StartSeries`/`MessagesSeries` 让下一次 `request/header` 的 reason 写 `initial`） | 已实现（W5 + startsRequestSeries） |
| 模型/Provider 切换与切换提示 | `agent.ts` `selectModel`/`model-selection` | `Agent::select_model`/`Agent::select_provider` 写 `model/selection`（provider 变化带 `provider`/`providerFrom`），下一未开始步骤改用对应注册 provider；历史含 assistant 消息时追加 `user/message{source:{kind:"model-selection",form:"notice"}}` 说明旧/新路由 | 已实现（本轮） |
| `agent/request` 可改本次请求 config（改 model 抛错） | `agent.ts` `step()` 派发 | `Hooks::run_request`（hook 不能改 model id，`run_request` 强制还原） | 已实现（W5） |
| `agent/request-error` 返回 `retry` 才重来 | `agent.ts` | `Hooks::run_request_error`：传输策略本要放弃时，钩子可答 `HookOutcome::Retry`（不改写、不记 `hook/rewrite`，重试体现为下一条 `llm/call`）；无钩子时行为不变 | 已实现（D 波 `01fd95b`） |
| 工具执行前后可拦截 | `tools/*` waterfall | `Hooks::run_pre_tool`（`HookOutcome::DenyTool`，runner 不启动，仍写一条 `hook_denied` 的 `tool/result`）与 `Hooks::run_post_tool`（`HookOutcome::ToolResult`，改写后写 `tool/result` 与 `hook/rewrite{phase:post-tool, callId}`）；插件桥 `before_tool`/`after_tool`，图片 parts 不由钩子接触；装了任一 hook 时 `batch` 不再广告并在 `run_tools` 被拒（`hook_batch_unavailable`），因为执行器内部展开的子调用不经过 agent 层的两个工具缝 | 已实现（2026-11-28） |
| listener 抛错不饿死后续（自建 emit 而非 map） | `dispatch.ts` `emit` | `Dispatch::emit/serial` 用 `catch_unwind` 逐个包住监听器，panic 记进 `Dispatch::problems()` 后继续下一个（2 个单测 + 1 个集成测试钉住）；`Hooks` 则相反——请求相 hook 出错即 `hook_failed` loud 终止该步；工具相 hook 出错留一条 `tool/result: hook_failed`，不让调用变成孤儿 | 已实现 |

**代价**：DSH 能在运行时用插件替换模型适配器、工具、甚至 loop；agent 只开放了六个
有界扩展点（`pre-step`/`request`/`post-tool` 改写、`request-error` 决定重试、`pre-tool`
否决、`turn-stopping` 收尾前 steer，见 `agent-gaps.md` §C 与 ADR-0004），其余 agent 行为仍须改代码重编译。换来的是
「没有**未记录**的改写者」——每次改写都落一条 `hook/rewrite`。**这是两者最根本的哲学差：
可塑性 vs 可解释性。**

---

## D. 请求与流记账

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| attempt 级事务 `AssistantStreamAttempt`（attemptId） | `core/agent-loop/src/assistant-stream.ts` | 每次**未成为可见答案**的尝试落一条 `assistant/attempt`（`attempt`/`outcome`/`retryable`/`message`/`code`/`durationMs`/`firstTokenMs`/`usage`/`stream`），成功那次仍只落一条 `assistant/message`（G1 `09c255e`，用量与耗时本轮补齐）；没有 DSH 的 attemptId 对象，日志里用 `(turn,step,attempt)` 定位 | 已实现（G1 + 本轮） |
| 逐 chunk 计时流 `AssistantStreamRecord[]` | `assistant-stream.ts` 的 `AssistantStreamAccumulator` / `expandAssistantStream` | `crates/agent/src/context/stream.rs` 把 text/reasoning/tool-call 增量压成 `time0`+`dt` 的 run，usage/finish 与无法成段的碎片落 raw；成功的流写在 `assistant/message.stream`，失败尝试已收到的部分写在 `assistant/attempt.stream`（§4.0.25）。不逐字复制 DSH 类型，语义相同 | 已实现（本轮） |
| `request/header`（reason: initial/resume/change/series） | `agent.ts` `buildRequest()` | `crates/agent/src/context/payload.rs` 的 `request_header(reason, model, messages, tools)`，`Agent::request_reason()` 给出四值之一（工具集合变化→`change`，`prompt_recorded`→`resume`）（G1） | 已实现（G1） |
| `request/context`（provider/model/contextWindow） | `packages/core/agent-loop/src/agent.ts` 的 `buildRequest` | `crates/agent/src/context/payload.rs` 的 `request_context`：`provider`/`model`/`messages`/`tools`/`temperature`/`maxTokens`/`stop`/`systemBytes`/`systemFingerprint`；H1 `request/context` 事件一行一请求 | 已实现（H1，比 DSH 多记采样参数与系统提示指纹） |
| 取消后未分发调用配对 `ABORTED_BEFORE_DISPATCH` | `agent.ts` 取消路径 | 流式取消时已到达的工具调用（含参数 JSON 未完整的片段，按 `{}` 记入）补写 `tool/call` + `tool/result{ok:false, code:"aborted_before_dispatch", output:"Error: tool call aborted before dispatch"}`，工具 runner 不会被调用 | 已实现（本轮） |
| 失败/取消/流错误落 `assistant/attempt`（**不进模型历史**） | `assistant-stream.ts` `settle()` | `Agent::record_attempt()` 在 `stream()` 的七个失败/取消分支写 `assistant/attempt`（`assistant/attempt` 不在 `to_llm_messages` 的可见类型里，因此永不喂回 provider）（G1） | 已实现（G1） |
| header 冻结防插件篡改（`deepFreeze`+`WeakSet`） | `agent.ts` `buildRequest()` | Rust 的所有权已经排除了「共享可变请求」这个前提：`Request` 按值传给 provider，hook 只拿到 `&[Message]` 且必须自己 clone 才能改。证据测试代替运行时冻结：`crates/agent/tests/agent.rs` 的 `a_transient_rewrite_does_not_reach_the_next_step`（改写只影响发出的请求，日志仍是操作者的原话）与 `an_earlier_request_is_a_snapshot_not_a_window_into_later_history`（前一个请求不会随后续步骤增长） | 已实现（H6，用测试而非 `Object.freeze`） |

**已补齐（本轮）**：失败尝试自己的 `usage`、`durationMs`、`firstTokenMs` 现在就在 `assistant/attempt` 行里；`usage` 是这一次尝试的消耗，不是累计总额，重试的等待也不会抬高成功尝试的 `firstTokenMs`。成功与失败尝试现在都带 `stream`：每个 text/reasoning/tool-call 片段的到达时刻都能还原，失败尝试保留失败前收到的部分。事件顺序、失败原因、是否可重试仍原样保留。

---

## E. 子代理（缺口最大的一节）

DSH 的 `subagent/subagent` 有 22 个源文件；agent 的 `crates/subagent/src` 现有 **15** 个
（`backend/cancel_file/catalog/child/continuation/descriptor/lib/list/lock/names/options/providers/runner/structured/tool`）——S1–S5 + W1 之后从 5 个长到 15 个。

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 容量槽 `ActivationPool.reserve(capacity)` | `subagent/src/activation.ts` | `runner.rs` counting `Semaphore{capacity,free}`，`Options.max_active`（默认 1=Go 串行；>1 可并发）；超限**排队**非拒绝 | 已实现（S2 `cec20ec`） |
| 进程外后端（another process 的子 agent） | `subagent/src/out-of-process.ts`、`manager.ts` 的 `registerProvider` | `crates/subagent/src/runner/backend.rs`：`Backend` trait + `ProcessBackend`（任意程序，stdio 一行 JSON）；`crates/subagent/src/runner/providers.rs`：`Providers` 具名注册表（重名拒 `Conflict`）；配置 `subagent.providers[{name,program,args,timeoutSecs,protocol}]` + `subagent.backend` 由 `crates/runtime/src/wiring/mod.rs` 注册，`h-agent subagent providers` 列出并探测程序是否在 PATH 上；只接受本树自有 worker 协议（空或 `jsonl`），其他协议明确拒绝并提示 | 已实现（S5 `cae8d74` + G7 可配置多后端） |
| 外部 ACP 代理（Zed/Codex 那类） | `packages/subagent/subagent-acp` | 不再实现：外部客户端的子代理协议已移除，委派统一走本树自己的子代理；配置里写 `acp` 会被 `configure_subagent_providers` 跳过并说明只支持 `jsonl` | 主动移除（2026-12-17） |
| `structured_output` 终结工具（子代理按 schema 返回） | `subagent/src/structured.ts` `STRUCTURED_OUTPUT_TOOL` | `crates/subagent/src/tool/structured.rs`：`structured_output` 工具 + `GuardedTool` + 极小校验器；`ChildRun.structured` | 已实现（W1 `5343e28`） |
| 厂商 CLI 子代理（`claude-code` / `codex`） | `packages/subagent/subagent-claude-code`、`subagent-codex` | 不再实现：驱动别的客户端/厂商 CLI 会引入无法掌控的权限与协议面，本树只用自己的 worker 后端；配置里写 `claude-code`/`codex` 会被跳过并说明 | 主动移除（2026-12-17） |
| 深度记账 `subagentDepth`（header 权威、只增不减） | `subagent/src/depth.ts` | `runner.rs` max_depth/depth 链，上限返回 `DepthExceeded`；`session/start` 写 `delegationDepth`，冷恢复按 header 取 `max(header, options)` 作权威下限（child.rs `reopen_child_log` → `ChildRun.depth` → `child_tools(child_depth)`） | 已实现 |
| 生命周期通知（scoped dispatch + 异常隔离） | `subagent/src/lifecycle.ts`、`continuation-messages.ts` | `crates/subagent/src/runner/runner.rs` 的 `Runner::spawn`：子代理跑在后台线程，`leave_settlement` 把结算写成父日志的一条 `next-turn` inbox 消息（`crate::continuation::settlement_notice` 组装文本，含名字、最后一句、结构化结果）；槽位在**线程内** acquire，所以后台子代理与前台一样排队；`subagent` 工具加 `background: true` 暴露给模型，且与 `schema` 互斥；可和 `resume` 组合异步续跑同一 continuable child（立即返回 `sessionId`）；后台路径同样传递 `system`/`model` 与 `continuable`（默认 one-shot，要续聊传 `continuable:true`），结算通知带 `session:`、`mode`/`resumable` 语义和下一步指引（未完成的 continuable 让父代理 `resume` 同一会话，one-shot 说明已结束需新建或不需动作） | 已实现（G6，异步形态；无 scoped dispatch 那种订阅者隔离——那是 G2 `Dispatch` 的部分） |
| 子代理目录投影（chunked catalog，version 3） | `subagent/src/catalog.ts` `SUBAGENT_CATALOG_VERSION` | `crates/subagent/src/catalog/catalog.rs`（`subagent/catalog` 事件，父 loop 写）、`descriptor.rs`（子 runner 写）、`names.rs`、`list.rs` | 已实现（S1 `47118db`） |
| 子代理清单 / 等待（`list_agents` / `wait_agent`） | `tool-subagent-control`（wait/list） | `crates/subagent/src/tool/control.rs`：`list_agents` 折父日志的直接 `subagent/catalog` 行（`children_in_log`，带 name/mode），再补齐**尚未结算**、只在 `session/start.parent` 里留下痕迹的运行中子代理——两个来源各自回答不同问题，并集按 id 去重，只列直接子代、不展开孙辈；子代理的控制工具按自身会话重新绑定，不继承父会话的副本；`wait_agent` 用字节游标增量读取子日志直到 `turn/end` / `session/end`，返回子代理自己的终止记录、`mode`/`resumable` 与最后一段正文；非 `completed` 的终止记录会附结算说明，告诉父代理是续跑同一 continuable 会话还是新建子代理，视图全量流式折叠保证步骤计数和大段最终消息不因尾部窗口被截断；`list_agents` 每行/JSON 也显示 `terminal` 与 `resumable`，中断后不再只显示笼统的 `idle`；预算取 `Call::deadline`（其次 `timeoutMs`，默认 120s、上限 900s），超时是 `wait_timeout` 并说明最后看到的状态；两者 `parallel_safe`、随 `maxDepth>0` 注册，`allow` 规则（只读日志，不新增权限） | 已实现（2026-12-14） |
| `subagent.prompt`（delivery: queue/steer）/ `subagent.interrupt` 控制接口 | `subagent/src/control.ts` | `prompt` 已实现：工具 `resume` 参数（S4）+ CLI `h-agent subagent prompt`（S5）；`interrupt` 已实现**进程内**（`runner.interrupt(child_id)` 取消该 child 注册的 cancel token）与**跨进程**（`h-agent subagent interrupt <child>` 写 `<dataDir>/sessions/<child>.cancel`，运行中的 `Runner` 轮询该标记并 trip 同一 token；worker 一次性进程无监听） | 已实现（进程内 + 跨进程标记） |
| 冷恢复 cold resume | `subagent/src/manager.ts` | `child.rs reopen_child_log` + `runner.resume`（跨进程靠日志，descriptor 必须 continuable） | 已实现（S3 `a42df34`） |
| 每 child 串行锁 `ChildLock.run` | `subagent/src/activation.ts` | `lock.rs` 的 `ChildLock.run(child_id, op)`（同一 child 的 resume 串行，避免 turn/start 与 turn/end 交错） | 已实现（S3 补齐） |
| 4 种后端（本地/外部产品委派等） | `subagent/src/`（provider 抽象） | `Providers` 注册表（注册/按名解析，重名 `Conflict`、空名 `Invalid`）+ `Backend` trait（唯一 `ProcessBackend`）；`backend_name` 未注册报 `NotFound` | 已实现（S2/S5） |
| 子代理树遍历 `listDescendants`（任意层，带 corrupt/unsupported/unavailable 诊断） | `subagent/src/list-children.ts` `listDescendants` | `crates/subagent/src/catalog/list.rs` 的 `descendants(data_dir, root)` 前序遍历、`Node{entry,path,depth,children,diagnostic}`、`Diagnostic{Corrupt,Unsupported,Unavailable}`、`render_tree`；CLI 是 `h-agent subagent tree <root>`。缺日志的子级保留为 `unavailable` 行而不是消失 | 已实现（2026-11-20） |
| 按名字解析到会话 `resolveAgentPath`（`lead/agent-1/agent-2`） | `subagent/src/list-children.ts` `resolveAgentPath`、`names.ts` `agentAddress` | `crates/subagent/src/catalog/list.rs` 的 `resolve_name(data_dir, root, name)` 逐段走 catalog，`lead/` 前缀等价；`names.rs` 补 `is_agent_path`/`agent_path_segments`；CLI 是 `h-agent subagent resolve <root> <name>` | 已实现（2026-11-20） |
| 归档祖先拒收 `archive-admission` | `subagent/src/archive-admission.ts` | `crates/subagent/src/lifecycle/archive.rs` 的 `is_archived`/`admit`：`session/archived` 事件 + `h-agent session archive`；runner 的两扇门（起子代理、续跑子代理）逐跳查祖先，命中即 `Refused` 并点名被归档的那个会话；已在跑的一轮不回头查 | 已实现（H5；比 DSH 多一条可回放的日志记录，少一个否决面） |
| `subagentTiming` 投影（`settledMs`/`active`/`lastTurnCompleted`） | `subagent/src/projection.ts` `subagentTimingProjectionDefinition` | `crates/subagent/src/runner/timing.rs` 的 `Timing{child_id,settled_ms,active,last_turn_completed,turns}` + `of_log`/`of_child`/`children`（时钟倒退计 0、`session/end` 后 `active` 恒 false）；CLI 是 `h-agent subagent timing`，HTTP 是 `GET /api/sessions/{id}/subagents`（`crates/server/src/collaboration/subagent_route.rs` 把它与 `list::descendants` 的树拼在一起），面板是 `web/src/components/collaboration/SubagentPanel.tsx` | 已实现（2026-11-20，库 + CLI + HTTP + 面板） |
| `SubagentErrorCode` 词表（约 35 个具名错误码） | `subagent/src/error.ts` | `crates/subagent/src/tool/error_code.rs` 的 `Code`（**28** 个变体）+ `ALL` + `from_kind`（9 臂穷尽、无 `_ =>`）+ `from_error`（先按文案、后按 kind）。DSH 35 个里 7 个在本 crate 无对应概念（`preset_*`、`model_selection_*`、`subagent_control_*`、`draining`），未硬造；`DUPLICATE_PROVIDER`→`provider_changed`、`LLM_PROVIDER_NOT_FOUND`→`no_provider` | 已实现（2026-11-20） |
| `interrupt` 的祖先权限校验（只允许 user 或同树 live ancestor） | `subagent/src/manager.ts` `interrupt(target, authority)` | `crates/subagent/src/catalog/authority.rs` 的 `Caller{User,Session}`/`Verdict{Allow,Deny}`/`check`/`ancestry`/`describe_ancestry`：禁止停自己、禁止停祖先、禁止跨树；链路读不出即拒绝（fail closed）；`MAX_ANCESTRY=64` 且遇环 `Refused`。CLI `h-agent subagent interrupt --as <id|user>`，默认 user。检查在写 marker **之前**。调用者已写 `session/end` 时拒绝（live 约束，本轮补齐）：死掉的祖先不再有中断权限，user 仍可清理残留 marker | 已实现（2026-11-20 + 本轮） |

**代价**：DSH 的子代理是一个能容纳多种后端、能观察失败、能按 schema 交付、能被外部 steer/
interrupt、能冷恢复的子系统；agent 是一个刻意最小的递归装置——单并发、depth 链、结果从
子日志派生。这是「一个子系统」与「一个工具」的差距，也是这次清单里最该优先补的地方。

---

## F. 目标续跑

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 事件驱动 round driver（inject agents/goals/sessions） | `goal/goal-round-driver/src/index.ts` | `crates/goal/src/runtime/mod.rs` 的 `next(Snapshot{events,claim,running}) -> Next`：六值 `NoGoal`/`Ended`/`Running`/`Superseded`/`Busy`/`Open`，每次问都从日志重算，无 `DriverState`、无订阅、无 async | 已实现（H3，形状不同：函数代替监听器） |
| revision + CAS 并发防重 | 同上 `RoundIdentity{goalId,revision,round}` | `Goal.revision`、`RoundIdentity`、`CasOutcome{Written,Stale}`、`next_action_identity()`；CLI 续跑前 `append_continued_if_current` 只有 revision 一致才写 `goal/continued` | 已实现（W3 `d6c98b2`） |
| `agent/pre-step` waterfall 上校验续跑（race fence，每 checkpoint 重校验） | 同上 `validReservation()` | `h_agent_goal::fence(events,&Reservation)->FenceOutcome{Valid,Ended,Stale}`（纯比较，4 单测）；CLI `goalfence::hook` 给每个 goal round 挂 `pre-step` 钩子，每步重读日志比对 revision/round/status，失配则 `hook_failed` 中止本轮（2 端到端单测） | 已实现（per-step fence） |
| 运行中 pause/steer 打断（`goal/changed` → `agent.cancel`） | 同上 | `execute_goal` 接 Ctrl-C → `cancel_open_goal` 写 `goal/ended{reason:cancelled}`；per-step fence 也会在目标被外部结束时停轮。pause 已实现（Ctrl-C → `goal/ended{reason:cancelled}`）；**steer 已实现**（G5）：`steps()` 每步前从 `agent/inbox` 的 `next-step` 队列取消息，写成 `user/message{steering:true}` 并进入当轮请求，任何进程都可通过写队列行注入 | 已实现 |
| goal domain / fold / runtime 分层 | `goal/goal/src/{domain,fold,runtime,client}.ts` | `crates/goal/src/{domain,events,fold,runtime}.rs` 四模块：`domain` 纯数据、`events` 三个构造器、`fold` 折叠与栅栏、`runtime` 纯决策函数 `next(Snapshot) -> Next`。决策是函数不是状态机（DSH 是 async 有状态 driver），`crates/goal/tests/runtime.rs` 9 个测试用手搓 `Vec<Event>` 驱动整条生命周期 | 已实现（H3，纯函数而非有状态驱动） |
| round 预算计数 | `goal-round-driver` maxGoalRounds | `next_action()` 已实现（max_rounds 是轮预算，rounds 数续跑次数，注释详述） | 已实现 |

**代价**：DSH 的续跑能在任意时刻被打断、重校验、恢复；agent 的续跑是确定性决策，重启
从日志 fold 即知状态（`GET /api/sessions/{id}/goal` 就这么做），但少了 revision 级并发安全与
运行中干预。

---

## G. 团队

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| task-board（任务板） | `team/h-agent-team/src/task-board.ts` | `crates/team/src/board/board.rs`(849 行，CAS 排他) | 已实现 |
| task-graph 依赖校验（missing/duplicate/cycle） | `team/h-agent-team/src/task-graph.ts` `TeamTaskGraphError` | `crates/team/src/board/task_graph.rs`：`TeamTaskGraphError{Missing,Duplicate,Cycle}`、`validate_plan`（duplicate→self/missing→DFS 查环，点名两端） | 已实现（W6 `fedd8fe`） |
| journal 事务（per-Lead 顺序 + 提交） | `team/h-agent-team/src/journal.ts` | `crates/team/src/board/journal.rs`：`Journal{open,record,transact,entries,last_seq}` + `LeadTxn`（事务 Err 整笔丢弃、重开续号） | 已实现（W6 `fedd8fe`） |
| projection 状态 | `team/h-agent-team/src/projection.ts` | `crates/team/src/board/view.rs` 的 `project(root)`：把 board + journal 折成一份 `View`（任务按 id 排序、每任务带 `waiting_on`/`missing` 与 `is_ready()`、`Counts` 三态计数、`leads` 每个 Lead 的条目数、board 自己报的 problems），`View::render()` 是稳定文本 | 已实现（G8） |
| task-view 呈现 | `team/h-agent-team/src/task-view.ts` | `h-agent team view <board>`（`crates/cli/src/collaboration/team_cmd.rs`）打 `View::render()`，`--json` 给结构化形状；web `TeamBoards.tsx` 面板读 `/api/collaboration/teams.ts` | 已实现（G8，CLI 面） |
| mailbox（成员通信） | （DSH 经 inbox/control） | `crates/team/src/board/mailbox.rs`(250 行) | 已实现（agent 自有的） |
| 并行度由 permits 控制（worker 各一线程） | — | `run.rs` `Plan{workers,max_parallel}` + `RecordingRunner::max_inside` 实测 | 已实现 |

**代价**：agent 的团队是一个「共享板 + CAS + permits」的实干工具，缺的是 DSH 那套依赖图
校验与 per-Lead 事务 journal 的精细治理。

---

## H-Agent. 上下文压缩

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 三事件锁 `compaction/start`→`summary`→`end` | `compaction/compaction/README.zh.md:95-97`、`src/index.ts` | `crates/session/src/log/compact.rs` 的 `compact_log` 现在用 `compaction/start`…`compaction/end` 夹住一次压缩（`append_control`），summary 仍是一条 `compaction/summary`；fork 的 `context/compressed` 与 `surfaceOp` 是另一条可寻址压缩路径 | 已实现（C 波） |
| `surfaceOp: {op:'replace',startSeq,endSeq}` 表层改写（唯一表层变更） | `compaction/src/types.ts`、`checkpoint.ts` | `context/compressed` 加可选 `surfaceOp`（`SurfaceOp{Hide,Replace}`）；`agent/history.rs` 的 `to_llm_messages_with_mode` 支持 hide/replace 两模式，仍两遍配对闭合 | 已实现（W4 `6150b27`） |
| 孤儿锁可检测（start 与 end 间崩溃留痕迹，非虚假成功） | `compaction-basic/src/region.ts` | `crates/session/src/log/compact.rs` 的 `open_compaction(store)->Option<u64>` 报出没有 `compaction/end` 的 `compaction/start`（3 个单测，含手工孤儿 start） | 已实现（C 波） |
| `compaction/summary-error` waterfall 恢复协议 | `compaction/src/index.ts` | 摘要器报错或返回空白时写 `compaction/summary-error{reason,message}` + `compaction/end{ok:false}`，**不写 summary、不隐藏历史**，且 `compact_log` 返回 `Ok(false)` 不让整轮 turn 失败 | 已实现（C 波，方向=多给） |
| 摘要记账（model / token / usage） | `compaction/src/index.ts` 的 summary 事件 | `compaction/summary` 与 `summary-error` 现在可带可选 `meta{model?,usage?}`：`ProviderSummarizer::metadata_json()` 从 `last_usage()` 填，`TruncatingSummarizer` 保持无元数据；`usage` 缺席表示 provider 没报，不是零（本轮）。`raw` 不复制：摘要文本本身就是模型输出，额外 raw 只会把同一段正文写两遍 | 已实现（本轮） |
| image-offload（摘要时省略图片） | `compaction-image-offload/`、0.3.0 的 `dsh-llm/src/request-images.ts` | `crates/agent/src/context/history.rs` 的 `to_llm_messages_with_image_budget`：图片数量/字节超预算时从最旧开始扣下，替换为文本标记，并写一条 `image/offload`；字节按线上 base64 长度算。0.3.0 把这层下沉到 llm 请求层并用 `IMAGE_OFFLOAD_REQUIRED` 拒绝，本树在选择历史时完成，原因见 §H-Agent 末尾 | 已实现（机制不同） |
| tool-result-pruner（裁剪旧工具结果） | `compaction-tool-result-pruner/` | `crates/context/src/prune/mod.rs` 的 `prune_tool_outputs`（按阈值裁旧 tool/result 正文、保配对、UTF-8 边界） | 已实现（W4 `6150b27`） |
| tool-pairing 安全切点（按 tool call/result 内容而非 step 标记） | `compaction/src/tool-pairing.ts` | `history.rs` `closed_hidden_set()` 两遍配对闭合（同类保证，机制不同） | 已实现（等价） |
| 摘要失败方向 | 拒绝不缩小源内容的摘要 | 失败方向是「不隐藏」（多给） | 已实现（等价，保守） |

**代价**：DSH 能精确表达「哪里被替换、事务是否完整、摘要失败怎么恢复」，并支持图片卸载与
结果裁剪；agent 用一条 `compaction/summary` + 事务括号做到「少发旧消息」，失败方向安全，
C 波补齐了三事件事务、孤儿检测与失败不隐藏，本轮补了摘要的 model/usage 元数据；仍差的是通用的 `compaction/summary-error`
waterfall 插件式恢复（agent 是内建策略，不是可插拔监听器，但观察面 `Dispatch` 已提供）。
图片卸载两边位置不同：0.3.0 在请求层按线路表示精确计算，超了就用 `IMAGE_OFFLOAD_REQUIRED` 让上层重试；
本树的**计量**来自同一处编码器（`base64_encoded_len` / `image_pressure`），**判定**仍在历史构建时一次算完
并写 `image/offload`，省一次注定失败的往返，代价是预算值必须先于线路编码定下来。

**已对齐：PTC 语句级工具绑定。** 0.3.0 有 `dsh-ptc-runtime`、`dsh-tool-registry-ptc`、`dsh-workflow-ptc`
三个包：模型写一段脚本，脚本里的语句直接调用工具。本树落地的是**语句级**版本，不是 0.3.0 那种把调用拼成
字符串再解析的版本：`crates/tool/src/ptc/mod.rs` 是引擎（`rquickjs` 0.14，`Limits{memory_bytes, wall}`，
`Bridge` trait 是脚本唯一的出口，宿主错误带 `HOST_ERROR` 前缀变成可捕获的 JS 异常），
`crates/tool/src/ptc/tool.rs` 是 `run_script` 适配器。两件事当时的答案是这样落的：

- **引擎**：离线缓存里已有 `rquickjs`，代价是一棵 C 依赖（MSVC 构建，已进门禁）。
- **接缝**：工具拿不到执行器（拿了就是 `Registry → Tool → Registry` 的环），所以用一次性槽
  `Arc<Mutex<Option<Arc<Executor>>>>`，`crates/runtime/src/wiring/mod.rs` 每次装配执行器后填一次；
  槽为空时 `run_script` 返回 `script_not_enabled` 并写明「什么都没跑」，不假装成功。
- **事件**：每次脚本内调用仍落成一对 `tool/call` + `tool/result`，两条都带 `parent`（父脚本调用的
  `callId`）。工具不能自己写日志（唯一写者是循环），所以把行交给 `meta.scriptCalls`，循环在父结果之前
  逐对写入——重启后这次调用仍然存在，且顺序是「脚本调用 → 子调用对 → 脚本结果」。

默认关闭（`ptc.enabled`），因为脚本是通往每个工具的第二条路。开启只决定工具**存在**：每条子调用照旧过
policy、审批、预算与 spill；脚本内不允许再调 `run_script`；`tools.<name>({...})` 的参数在宿主侧按该工具的
schema 校验，错误写明缺哪个参数、期望什么类型；失败默认回 `{ok:false}`，`throwOnError: true` 才抛；
返回值封顶 64 KiB 并提示用 slice 或改查询。

**脚本里启子代理（本轮，对齐 DSH 的 workflow 编排）。** 脚本可以 `agent({prompt, name?})` 起一个
子代理，或 `agents([...])` 同步扇出（一次最多 4 个，真并行）：结果封在
`{ok, name, text, note}` 里，单条答案 2 KiB 封顶，单条 prompt 8 KiB 封顶（超了提示"把该读的文件
名给它"）。三处刻意的取舍：

- **同一个 runner。** 脚本启的 agent 是 `team`/`workflow` 那个 runner 上的一名 worker，不是第四种孩子
  路径——同一套工具门、同一套限制。第二条 runner 就是第二份要对齐的配置，第一次漂移就会有脚本
  悄悄拿到更弱的孩子。
- **两条事件，不是四条。** 见下节复核段：`workflow/agent`（每个 agent 一行，`parent` 由循环从调用本身
  填）+ `workflow/run`（启过 agent 才写的一行收尾）。
- **`background` 拒绝并给替代。** 脚本的生命周期就是这次工具调用；后台子代理会活过能记录它的那次
  调用。替代是 `agents([...])`，或 `subagent` 工具自带的 `background: true`。
- **开关是 `ptc.agents`，默认关**，且与 `ptc.enabled` 分开：脚本引擎是第二个入口，扇出是第二个决定。
  没开时 `agent()` 抛错并点名 `ptc.agents`，不假装成功；脚本可以 catch 它。
- **返回值不是字符串也照样交回。** 脚本最后一个表达式是对象（`agent(...)`、`tools.read_file(...)`）
  时按 JSON 交回：拒绝转换只会逼模型给每段脚本套一层 `JSON.stringify`。

**已对齐：四件外围能力（本轮）。** 差距表上剩下的四条都不是执行机制，是"日志里缺一种事实"
或"某个能力只有命令行入口"，因此都按本树的规矩落成事件与显式开关，而不是去模仿 0.3.0 的形态：

- **会话标题**：`session/titled`（§4.0.28）+ `crates/agent/src/loop/agent/distill.rs`。一次无工具、
  无重试的调用，答案必须是 `{"title": "...", "points": [...]}` 这一个对象，散文按形状拒绝而不是
  从里面抠一个像标题的句子。`session/renamed` 永远压过它——人做的决定与机器猜的名字是两种事实，
  优先级只在 `history::view` 一处解决。
- **回合大纲**：`turn/outline`（§4.0.29）。它与投影刻意分开：`trace` 已经从各行推导发生了什么，
  大纲是模型自己的一句话，两者允许不一致，读者靠事件类型分清"声明"与"记录"。同一回合后写覆盖先写。
- **消息引用**：`user/message.quoteSeq`（§4.0.30）+ `Options.quote` + `chat --quote <seq>`。引用是
  seq 而不是拷贝：被引文本仍只有日志那一份，粘一份进 payload 会造出会悄悄失同步的第二份。
  `--quote` 指不到有文本的行时在回合开始前就失败，不发一段模型分不清"空"与"没给"的引用。
- **workflow 工具化**：`crates/runtime/src/bridges/mod.rs` 的 `WorkflowTool`。它不是第二个引擎，
  是把已有 `team workflow <file>` 同一条 `run_workflow` 接到模型手上：文档路径相对工作区（绝对路径
  与 `..` 按形状拒绝并说明期望什么），每个 call 一个自己的 board，失败步骤让它需要的步骤跳过，
  报告逐条说明。与 `team` 共用同一个 worker runner，差别只是"顺序在跑之前就声明好了"。

标题与大纲共用 `session` 配置段（`session.titles` / `session.outlines`），都默认关闭：每回合多一次
模型调用是操作者要主动选的成本，不是循环替操作者做的决定。

**已对齐：三处行为细节（本轮）。** 上一轮把上面四件做成了"能力存在"，对照源码后发现还有三处
语义没对上，都不是新能力，而是同一件事怎么写才可核：

- **标题的来源**：`session/titled.from` 记下这个标题据以写出的 seq（该回合第一条 `user/message`
  与最后一条 `assistant/message`）。标题是模型对一段对话的判断，记下来源，后人才可以拿输入核对
  它，而不是只能相信它。没有可读的行就不写 `from`，绝不写 seq 0 冒充"读过东西"。
- **标签请求自己也留痕**：发请求**之前**写一行 `llm/call`，`purpose` 为 `turn-labels`、不带工具。
  事件日志是唯一真相，所以"花了一次请求却没拿到有用回答"必须留下 `llm/call` 而没有
  `session/titled`，而不是什么都不写、让人以为没问过。没有新增事件类型。
- **回合预览**：`Turn.prompt` / `Turn.response`（`PROMPT_PREVIEW_CHARS = 50`、
  `RESPONSE_PREVIEW_CHARS = 120`）。它是一行侧栏预览，不是消息的第二份：文本仍只有
  `user/message` / `assistant/message` 那一份，预览按字符预算裁剪并折叠空白。回答在
  `turn/end` 才提交，所以运行中的回合不会先亮出一句还在变的答案；同一回合后续的 steering
  消息不改第一次记下的 prompt。

---

## I. 工具执行

| 能力 | DSH 在哪 | agent 现状 | 状态 |
|---|---|---|---|
| 工具批次并发（按 `executionMode` 分组、`maxParallel` 默认 10、`concluded` 提前结束整轮、中止时对未执行调用逐个 `skip`） | `core/tools/src/batch.ts` `executeToolBatch` | `crates/agent/src/loop/tool.rs` 的 `ToolAdmission::batch_end` 把连续的 `parallel_safe` 调用切段；`ToolExecutor::execute_batch` 是批次执行边界，默认实现按 `Options::max_parallel`（默认 `DEFAULT_MAX_PARALLEL = 10`）分块并发；运行时 `ExecutorRunner` 覆盖它，把每组交给 `crates/tool/src/execution/executor.rs` 的 `Executor::run_batch`，线程范围落在工具闸门旁边，每个调用仍走 policy/审批/spill。运行时 `ExecutorRunner`（CLI 与宿主共用）与子代理 `ChildToolRunner` 也覆盖了 `execute_batch`：前者只在多调用且不含编辑工具时走原生批次（单条/编辑仍走 `run`，`auto_verify` 不被绕过），子代理在 worktree 上复用同一个 `Executor`。`ToolAdmission::execute_batch` 对未广告调用就地拒为 `unknown_tool`，两侧已广告调用仍走批次，不会因一个陌生名字整组串行。`run_tools` 只负责计划/重复/钩子与落盘。结果仍按调用顺序落日志（顺序是契约，不是调度副产品）；非 safe 调用是屏障；重复拒跑在组前切段，保证每个槽位都有 `tool/result`，不会留下孤儿调用。声明面在 `crates/tool/src/boundary/contract.rs` 的 `Tool::parallel_safe`（默认 false），`Registry::parallel_safe` 对未知名 fail closed，`Executor::parallel_safe` 转发给三个 `ToolRunner` 适配器。目前只有 `fs_read`/`fs_glob`/`fs_grep`/`read_image`/`web_fetch`/`web_search` 为 true | 已实现（`concluded` 提前结束与取消时的 `skipped` 行见下面两行） |
| `ask_user` 中途提问并等回答 | `interaction/tool-ask-user` | `crates/tool/src/builtin/session/ask.rs` 的 `ask_user` 工具 + `crates/tool/src/execution/asker.rs` 的 `Asker` trait。**走的是审批那条路**：请求写成 `approval/request`（payload 里 `kind: "question"`），答案沿 `approval/decision` 的 `note` 回来——一个问题与一次审批从循环的角度是同一件事，轮次被一个人挡住了，另起一对事件只会换来同一种阻塞的另一个名字。宿主决定工具**是否存在**：`builtin::Options.asker = None` 时 `ask_user` 根本不在工具表里（缺一个工具是可发现的，一个永远失败的工具不是）。CLI 宿主 `StdinAsker` 只在 stdin 是终端时装上；Web 宿主 `WebAsker` 写请求并带 `timeoutMs`（30s），由 HTTP 宿主计时并在无人回答且未被 hold 时追加 `decidedBy: "timeout"` 的拒绝；卡片首次交互发 `decision: "hold"` 取消超时，仍可取消。空问题直接拒（不送达宿主），空答案算答案（`the user answered without typing anything`，不能交给循环换成 `(no output)`），宿主失败时带 `ask_unanswered` 码回给模型，因为模型只能对具体原因行动 | 已实现（不新增事件类型、不改路由；`read-only`/`workspace-write` 都允许它，它不碰磁盘也不是权限。前端审批框按 `ask_user` 分支成「代理在问你 / 回答·不回答」，空回答不许提交） |
| 重复调用提醒与强停（同工具同参第 3/5/8 次提示、第 12 次拒跑） | `guard/repeat-tool-reminder` | `crates/agent/src/loop/repeat.rs`：模型看到的历史里，同一工具同一参数的第 3/5/8 次调用把一句提示附在**工具结果末尾**，第 12 次起不再执行。`RepeatGuard::observe` 在**调用前**按「工具名 + canonical JSON 参数」计数，返回 `Silent`/`Advisory`/`Refuse(count)`；计的是**请求**而不是执行，所以计划模式拒掉的、钩子否决的调用也算——它们同样在日志里留下 `tool/result`，下一轮 `annotate` 重放时才能得到同一份计数。拒跑的调用不碰 runner 也不碰 `pre-tool` 钩子（对一条不会跑的调用行使否决权没有意义），由循环写一条 `code: repeat_refused` 的 `tool/result`，输出写明第几次、上限与「读上面的结果／改参数／说清卡在哪」。提示仍是从日志推导的、不写成事件——I1 成立，重启后同一份日志推导出同一句提示。用户消息（含 steering）清零计数；参数按 canonical JSON 比较，键序不同算同一次 | 已实现（第 12 次这个数字刻意在最后一条提示之后：6–8 次的轮询仍是轮询，吃过三次提示还照抄的调用不是在读提示） |
| 进展更新（工具 + 事件 + 界面） | `progress` / 状态更新类能力 | `crates/tool/src/builtin/session/progress.rs` 的 `progress` 工具把 `text`（≤500 字节，超出按 UTF-8 边界裁断补 `…`）与可选 `percent`（0–100，越界直接拒）写进工具结果的 `meta.progress`；`crates/agent/src/loop/agent.rs` 在 `tool/result` 之后把清洗过的载荷写成一条 `progress/update`（只保留 `text`/`percent`，`percent` 非 0–100 时省略而不是猜）。日志是唯一真相，最新一行代表「当前」；这条行**不进模型历史**——模型收到的是工具结果本身，重放把它塞回提示词会改变下一轮被问的东西。界面在阅读列把它画成弱色细行（`ProgressRow`），不是消息气泡。`meta.progress` 与 `conclude`/`contextBlock`/`subagentCatalog` 一样是控制键，`post-tool` 钩子不能伪造或抹掉；`batch` 子调用产生的 `meta.progress` 会被 `expand_batch` 收成数组，循环逐行写 `progress/update`，不是只保留最后一个 | 已实现（4 条工具单测 + 2 条循环集成用例，含 batch 数组；`plan` 模式刻意不提供它） |
| 每工具协作式超时 | `guard/timeout-policy` | `Tool::timeout() -> Option<Duration>`（默认 `None`）+ `Call.deadline`：执行器在调用前用工具声明的预算盖一个截止时刻（`serde(skip)`，不进日志也不进重放），工具在能停的地方停。`fs_grep` 声明 30s 并在每个文件之间检查，超预算时把已找到的匹配一并交回并说明可能不完整；`fs_glob` 声明 20s 同理；`shell` 自己不声明预算（长命令是它的用途），但若外层给了截止时刻就把命令超时夹到剩余时间里，`timeoutMs` 记生效值、`timeoutBudgetMs` 记是预算把它压下来的。**没有强制看门狗**：`&dyn Tool` 没有 `static` 生命周期，`thread::scope` 会在作用域结束 join（等于没超时），detach 会让写工具在后台继续写盘——一个工具若不能自己停，执行器就不假装能替它停，所以写工具一律 `None` | 已实现 |
| 批次结算（一个工具宣告整轮结束、同批剩余标 `skip`；取消不留孤儿 `tool/call`） | `core/tools/src/batch.ts` 的 `BatchSettlement.concluded` | `crates/agent/src/context/payload.rs` 的两个名字：`CONCLUDE_META = "conclude"`（`meta.conclude == true` 的工具结果宣告本轮结束）与 `CODE_SKIPPED = "skipped"`。`run_tools` 每跑完一段就查这一段里有没有 `conclude`，命中就把后面的调用逐条写成 `tool/result`：`is_error: true`、`code: "skipped"`、`output: "skipped: an earlier tool in this step concluded the turn (call id …)"`——没跑不是失败，两者靠 code 区分。取消同理写 `CODE_CANCELLED` 而不是提前 return：以前那条路径会把后面的结果丢在日志外，留下一对没有结果的 `tool/call`。结果槽位是 `Vec<Option<Result>>`，收尾时仍为空就返回 `Refused`（`no result was recorded for tool call …`）：按构造不可达，但拒绝比编造结果好 | 已实现 |
| 模型一段程序批量调工具（PTC 子集） | `tool-executor-ptc` | `batch` 工具在**执行器里**展开（`crates/tool/src/execution/batch.rs` + `Executor::expand_batch`），不是注册表里的普通工具：注册表里的工具拿不到执行器，要拿就形成 `Registry → Tool → Registry` 的环；让执行器自己展开，环不存在，而且「每条子调用走同一道门」是结构上成立的（策略、审批、预算、spill 全都照常生效）。参数是 `{"calls":[{"tool":…,"args":{…}}]}`，上限 `BATCH_MAX_CALLS = 20`（`ExecutorOptions::batch_max`，0 表示不提供该工具），嵌套 `batch` 直接拒（`batch_nested`，「要嵌套就把那些调用写在这里」），子调用串行（子调用会触发审批，一个人只能按顺序回答），每条结果带 `calls[i]: <tool> (ok=…[, code=…])` 的行头，整份结果 meta 记 `batchCalls` | 已实现（是 Rust 原生实现，不是「模型生成 SDK 的程序」；没有嵌套上限、没有 SDK 生成、没有独立进程） |
| PTC 语句级工具绑定（脚本里的语句就是工具调用） | `dsh-ptc-runtime` / `dsh-tool-registry-ptc` / `dsh-workflow-ptc` | `crates/tool/src/ptc/mod.rs` 是引擎（`rquickjs` 0.14；`Limits{memory_bytes, wall}`；`Bridge` trait 是唯一出口；宿主错误带 `HOST_ERROR` 前缀转成可捕获异常；`remaining()` 由宿主截止时刻折算）。`crates/tool/src/ptc/tool.rs` 是 `run_script`：按注册表 schema 生成 `tools.<name>({...})`，参数在宿主侧校验（缺参数/类型错/多余字段各自说明期望什么），失败默认回 `{ok:false}`、`throwOnError:true` 才抛，返回值封顶 64 KiB，脚本内再调 `run_script` 直接拒。接缝是一次性槽 `Arc<Mutex<Option<Arc<Executor>>>>`（工具拿不到执行器，`crates/runtime/src/wiring/mod.rs` 装配后填），空槽回 `script_not_enabled`。事件：每内层调用一对 `tool/call` + `tool/result` 且带 `parent`，由工具放进 `meta.scriptCalls`、循环在父结果前写入（唯一写者仍是循环）；脚本里 `agent({prompt})`/`agents([...])` 走 `team` 同一个 worker runner，写 `workflow/agent`（每 agent 一行）+ `workflow/run`（启过才写），`background` 拒绝并给替代。开关 `ptc.enabled`（工具是否存在）与 `ptc.agents`（能否扇出）都默认关，开启只决定工具**存在**，每条子调用照旧过 policy/审批/spill | 已实现（语句级，不是 0.3.0 的字符串版；`tests/conformance` 未动） |
| 计划模式（只读调研，先出方案再动手） | 类似 `packages/plan` | `crates/agent/src/loop/agent.rs`：`PLAN_TOOLS` 只读白名单、`plan_allows(name)`、`CODE_PLAN_READ_ONLY`、`PLAN_BRIEF`、`EXIT_PLAN_TOOL`。开关是 `Options::plan_mode: Arc<AtomicBool>`（`set_plan_mode`），回合边界写 `plan_mode` 事件。开启后的回合只广告白名单工具加 `exit_plan_mode`，并临时追加 `PLAN_BRIEF` system 消息（不落盘）；白名单外的调用直接写 `plan_read_only` 的 `tool/result`。模型调用 `exit_plan_mode(plan)` 时循环经 `Options::plan_review` 交给宿主审批：批准则同一回合关掉计划模式、写 `plan_mode(false)` 并开放完整工具表；拒绝或没有审核器则保持计划模式并返回原因。`Runtime` 会把已配置审批器适配成 `plan_review`，Web/CLI 审批界面复用同一通道 | 已实现（含 exit_plan_mode 审核流） |
| 大输出落盘再引用（spill） | `packages/spill` | `crates/tool/src/execution/executor.rs` 的 `spill`：非错误输出超过 `ExecutorOptions::spill_bytes`（接线处 `DEFAULT_SPILL_BYTES = 32 KiB`；必须低于 `truncate::DEFAULT_MAX_BYTES = 64 KiB`，因为内置工具会先把自己的输出砍到 64 KiB，阈值高于它就永远不触发——真机实测 128 KiB 在 1.3 MB 的 `fs_grep` 上确实一次都没触发）时，**整份原文**先写进 `<工作区>/.h-agent/spill/<callId>-<毫秒>.txt`，再走原来的截断。transcript 里留前 4 KiB 预览加一句「完整内容在 `…`，用 fs_read 分页读」，meta 里记 `spillPath`/`spillBytes`。落盘目录必须在工作区内，因为 `fs_read` 对工作区外默认 `outside_workspace` 拒绝（显式升级并获批是例外）——给一个读不到的路径等于没给。写盘失败时保留完整输出并记 `spillError`，不假装文件在。错误输出不落盘 | 已实现 |
| 上下文超限自动压缩 | 超过窗口时自动摘要 | `Options::compact_after_bytes`（默认 `DEFAULT_COMPACT_AFTER_BYTES = 512 KiB`，0 关闭）与 `Options::context: ContextBudget`（`contextWindowTokens` / `compactAtTokens` / `imageTokens`）：每轮开始、构造请求之前按历史字节数**或**保守 token 估算判断，任一超限就走一遍手动路径同一套事务——`compaction/start` → 摘要 → `compaction/summary{replaces}` → `compaction/end{ok:true}`，然后**从日志重建**历史（`Projection` 在摘要处清空消息，模型看到的就只有摘要与最近的轮次）。窗口已知时字节阈值自动禁用；未知时保留 512 KiB 兜底。摘要失败或为空时记 `compaction/summary-error` + `end{ok:false}`，历史保持原样、这一轮照常跑：压缩是尽力而为，不该因为一次 housekeeping 失败挡住对话。轮次边界照旧；此外，若构造出的请求超过声明的窗口，会在步内、上一轮工具结果已经落盘且没有调用在飞时，压缩一次并重建请求重试，重试仍超限才以 `context_overflow` 结束——不会在工具调用还在飞的时候重建 | 已实现（token 预算与字节阈值双条件；溢出重试由单测覆盖） |

**并发的三条代价**：一条调用返回 Err 时，同组里已经发出的调用不会撤回——只有只读工具被标成
safe，所以「多发了几次读」是可接受的代价，而写工具永远是屏障；审批仍是串行的（`Approver`
在调用线程上问人），并行组里混进需要审批的调用时它自己会排队等锁；工具 panic 只让那一条调用
变成 `Refused` 错误，不带走整轮。

## J. 界面动作

| DSH 做过的事 | 出处 | 本树 | 状态 |
|---|---|---|---|
| 斜杠命令（`/plan` 之类） | `packages/commands` | `web/src/state/composer/slash.ts`：`/plan` 翻转这条消息的计划模式、`/help` 列出命令；未知命令拒发并提示「前面加一个空格」发字面量。宿主 `MorrowComposer` 另有 `/model`、`/permission`，只打开既有的模型与权限菜单，不写日志、不发消息。命令只活在浏览器里，一个字节都不发送 | 已交付四条（后两条仅宿主输入区） |
| 权限预设（沙箱 + 审批捆绑，会话中途切换） | `interaction/permission-presets` | `crates/server/src/http/server/permissions.rs` 三档 `read-only` / `workspace-write` / `danger-full-access`；`GET /api/permissions` 给目录，`POST /api/sessions/{id}/permission` 一次写两个旋钮，`sandbox/mode` 与 `session/approve` 共用一个幂等键（2026-12-12）。前端 `PermissionSelect` 只把完全权限过风险确认；`read-only` 会话拒绝编辑器写入、checkpoint restore、worktree 动作与终端升级 | 已实现（2026-12-12） |

DSH 的模型是一个预设同时决定沙箱与审批，而不是两个独立开关。本树照这个模型做：`read-only`、`workspace-write`、`danger-full-access` 三档，切到完全权限必须先勾风险确认；从 `read-only` 到 `workspace-write` 是普通放宽，不重复弹卡。旧的创建时窄口（`GET /api/workbenches` 的 `approvals`）保留，只约束新建会话的初始审批，不再冒充会话中途的权限选择器。

---

## K. 编码 Agent 后端（非 DSH 对标）

通用 Agent 后端的收敛点是会话状态、HITL、sandbox、MCP、tracing；编码后端多卖
environment + sandbox + verify + PR/artifact。DSH 没有这些对应物，所以本节不列 DSH 出处，
只按这个标尺记本树自己的账。

| 能力 | agent 现状 | 状态 |
|---|---|---|
| environment 清单 | `environment` 工具只读 `.h-agent/environment.json`：`setup`/`maintenance`/`verify` 的 `test`、`lint`、`build` 三键/`notes`，`version` 必须为 1，坏 JSON/空命令/未知版本返回错误，缺文件 `present:false`，上限 512 KiB。它只声明、不执行；命令仍走 `shell`（2026-11-28） | 已实现 |
| shell 权限升级 | 模型可传 `escalate:true` 请求一次无沙箱执行；策略把原本 allow 改成 `Ask`，原本 deny 仍 deny；只有审批人 `Ok(true)` 后执行器才设 `Call.approved_escalation`（`serde(skip)`，模型参数设不了）。`ShellTool` 无证明时返回 `escalation_requires_approval`，不启动进程；批准后结果 meta 记 `escalated:true`/`sandbox:"none"`（2026-11-28）。`full-access` 下升级不改变任何边界：执行器在策略前剥掉 `escalate`，不再弹一次无意义的审批（2026-11-28） | 已实现 |
| 文件工具工作区外升级 | `fs_read`/`fs_write`/`fs_edit`/`fs_glob`/`fs_grep`/`read_image` 接受 `escalate:true`；只有 `workspace-write` 下路径确实在 workspace 外时，策略才把它变成一次 `Ask`，`read-only` 与未带 flag 的调用保持原判，操作者规则里的显式 deny 仍优先。批准后执行器设 `Call.approved_escalation`，工具用 `path::resolve_unconfined` 打开这个精确路径；没有证明而带 flag 时返回 `escalation_requires_approval`，不读写。工作区内带 flag 不产生审批；`full-access` 下执行器在策略允许后给这六种路径工具同一个无界证明，不再保留第二道 containment——同一条外路径经 `shell` 可写、经 `fs_write` 却拒绝只会逼模型绕过可审计工具（2026-11-28）。界面审批框显示“工作区外访问”（2026-11-28）。`read_image` 获批后把绝对路径写进 `meta.imagePath` 并标 `outsideWorkspace:true`，下一轮只在这份宿主证明存在时重读，相对路径或缺失标记仍按工作区解析（2026-11-28） | 已实现 |
| 工具生命周期 hooks | agent 层 `pre-tool`/`post-tool`：`pre-tool` 只能否决（`hook_denied`，runner 不启动，仍写 `tool/result`），不能改 `args`；`post-tool` 可换 `output`/`is_error`/`code`/`truncated`/`meta`，写 `hook/rewrite{phase:post-tool, callId}`，图片 parts 不经过钩子；控制面键（`conclude`/`contextBlock`/`subagentCatalog`/`cancelled`）由宿主还原。装任一 hook 时 `batch` 不广告并在 `run_tools` 被拒（`hook_batch_unavailable`）（2026-11-28） | 已实现 |
| trace / eval | `h-agent trace <sessionId>` 只读汇总一份日志：事件/回合/步、工具调用与错误、审批、`hook/rewrite`、token、未知类型、序号缺口、残缺尾巴、时间线；`--json` 给稳定形状（2026-11-28）。`h-agent eval` 把脚本化 provider 驱动真实 agent/session/tool 路径的确定性评测产品化：`--json`/`--list`/`--task`/`--keep`，退出码 0/1/2，不调模型也不访问网络；`--live [--model <id>] [--live-task <n>]` 走配置里的真实 provider 做结果级冒烟，会联网并花 token（2026-11-30）；`--gaia <file> [--gaia-level <n>] [--gaia-limit <n>]` 从本地 JSON/JSONL 或 HF rows 包装跑 GAIA 风格数据，附件按 `file_path`/`file_name` 复制进任务工作区，评分是归一化精确匹配，不下载 gated 数据集（2026-12-01）；`crates/cli/examples/eval.rs` 只是同一实现的兼容壳（2026-11-28） | 已实现（确定性 eval、live 冒烟与本地 GAIA 适配器；后者不是官方 leaderboard scorer） |
| PR / 浏览器验证 | `h-agent verify` 已把「跑完一轮 → 执行仓库声明的 test/lint/build」产品化：读 `.h-agent/environment.json`，逐条走同一个沙箱与危险检查，非零退出/超时/沙箱拒绝都算失败，`--dry-run`/`--json`/`--only`/`--timeout-ms`，退出 0/1/2；它不审批也不升级（2026-11-28）。`h-agent pr` 已能从一份会话、git status/stat（可选 diff）和可选的 `verify` 结果合成 PR 草稿：默认只读，`--verify` 才启动进程，验证失败仍打印草稿但退 1（2026-11-28）。`--publish` 现在是显式写入路径：要求干净工作树与显式 base 分支，token 只从环境/凭据文件读并同时用于 REST 与 HTTPS push（子进程 Git `http.extraheader`，不进 argv），在 `HEAD` 处创建/校验分支、`git push --set-upstream`（不 commit、不 force），再调用 GitHub REST 创建 PR；推送成功但 API 失败时会把 `pushed` 与错误分开报告（2026-11-28）。**浏览器验收门禁已落地**为 `tests/browser/check.mjs`（2026-11-28）：零 npm 依赖，启动真实 `h-agent web` 二进制，用 Edge/Chrome headless + CDP 断言 `h_agent_token` 的 HttpOnly/Strict/`/`、会话 WebSocket 的 `101` 与 `h-agent.v1` 子协议、三列外壳/会话头/输入框/空转录、真实输入框消息回合、工作区外 `fs_write` 审批与 tool result、1440×900 与 700×900 两档布局，并落两张截图；退出 0/1/2，找不到浏览器按 1 失败。**浏览器工具已落地**为内置 `browser_check`（2026-11-28）：Node 22 + Edge/Chrome/Chromium 可用时才广告，默认打开 loopback `http(s)` 或工作区内 `file://` 页面；显式 `allowRemote:true` 时可打开普通 `http(s)` 站点，最终重定向仍必须是无 userinfo 的 `http(s)`。它核对 selector/文本、执行 wait·click·type·press、写工作区截图、读控制台错误；非 Chromium 浏览器仍不支持；持久浏览器会话由 `browser_session` 提供，进程本地、重启即失。**远端 `browser_check` 也已在 `--ssh-fs` 下落地**（2026-11-29）：远端 Node 22 + Chromium 探测通过时注册第十二个工具，helper、request、截图都在远端 workspace，报告带 `remoteTarget`/`screenshotRemotePath`。 | 已交付（验证执行 + PR 草稿/发布 + 浏览器门禁与本地/远端 `browser_check`；Firefox/Safari 未实现） |
| 远程 sandbox | 沙箱只有本机三档（`read-only`/`workspace-write`/`full-access`）；**远端 shell 已落地**（2026-11-29）：`h-agent chat`/`web`/`verify`/`pr --verify` 的 `--ssh <target> --ssh-workspace <dir>` 把 `shell`/验证命令交给 OpenSSH，在远端 `/bin/sh -lc` 执行，输出/退出码/超时回到同一条事件日志或报告；`--ssh-port` 与 `--ssh-identity` 可显式指定端口和身份文件；只允许 `full-access`，`verify` 的 JSON 报告带 `remote` 字段。启动时会做双向 `.h-agent` 标记探测，两棵树不一致、或任一侧只读/不可写就退 `1`（`verify --dry-run` 除外）；`verify --remote-check` 可以只跑这一项探测并退出，不读清单；**共享树契约已固化为 ADR-0006**，一次性 clone 和只读远端树明确不支持。**远端文件系统代理已落地（ADR-0007，2026-11-29）**：`h-agent chat --ssh-fs` 把 `fs_read`/`fs_write`/`fs_edit`/`fs_glob`/`fs_grep` 整套换成远端后端，路径用 `realpath` 检查 workspace 边界，写路径逐段建父目录；`read_image`（8 MiB、image part、历史经 SSH 重读）、`environment`（读远端清单）、`present`（远端常规文件 → 本地 manifest 记 `host:/workspace/...` 与 `remote` 元数据）、`worktree`（远端 git add/list/remove，checkout 用 `shell` 进入）与远端 `browser_check`（远端 Node 22 + Chromium、helper/截图留在远端）也已补齐。**`h-agent web --ssh-fs` 也已落地**：文件树、打开/保存/还原、diff、搜索、浏览器终端，以及交付面板直开远端 `present` 文件都走同一个 `RemoteFs`，服务器通过 `WorkspaceBackend` 保持无 SSH 依赖；默认 `--ssh` 仍是共享树。**`--ssh-sandbox` 已落地**：远端 `bubblewrap` 把 `shell` 约束为 workspace-write（只有 workspace 可写、私有 `HOME`/`/tmp`、PID 命名空间），远端 `timeout` 是真正截止点，探测失败时拒绝执行（不静默退回）；它不隔离网络，也不约束浏览器终端 | 已交付（远端 shell + 文件面 + 图片/环境/产物/worktree + 远端 browser_check + web 文件面/终端/交付面板 + opt-in `--ssh-sandbox`；Firefox/Safari 仍未实现；持久浏览器会话已落地（`browser_session`，进程本地）） |

---

## 汇总：按「该优先补什么」

| 优先级 | 缺口 | 状态 |
|---|---|---|
| ~~P0~~ | E 子代理：结构化输出、进程外后端、容量槽 >1、catalog、cold resume | **已交付** S1–S5 + W1（`47118db`/`cec20ec`/`a42df34`/`ea42128`/`cae8d74`/`5343e28`）+ S2/S3/S4 收尾（`maxActive`/`ChildLock`/`Providers`/`Delivery`/`interrupt`/`continuation`/`delegationDepth`） |
| P0 | 编码 Agent 后端：environment、shell/文件工具权限升级、工具 hooks、trace/eval、verify、PR/浏览器验证、远程 sandbox | **已交付** environment、shell 与文件工具 escalation、工具 hooks、`h-agent trace`、`h-agent eval`、`h-agent verify`、`h-agent pr` 草稿与 `--publish`（2026-11-28）；浏览器验收门禁为 `tests/browser/check.mjs`，本地/远端 `browser_check` 均已落地（2026-11-29）；**远端 shell（SSH）**：`--ssh`/`--ssh-workspace`/`--ssh-port`/`--ssh-identity` 把 `shell`、`verify` 与 `pr --verify` 的命令送到远端；**远端文件工具**（ADR-0007）：`chat --ssh-fs` 把五个 `fs_*`、`read_image`、`environment`、`present`、`worktree`、`browser_check` 换成远端实现，不要求共享树；`web --ssh-fs` 把文件树、编辑器、diff、搜索、终端与交付面板接到同一棵远端树；**`--ssh-sandbox`** 用远端 bubblewrap 把 `shell` 限制为 workspace-write 并加远端超时，探测失败即拒绝。Firefox/Safari 仍未实现；持久浏览器会话已落地（`browser_session`，进程本地）（§K） |
| — | B 输入队列 | **已交付**双持久队列 `agent/inbox` + `Agent::kick`/`enqueue`/`pending`（G3/G4）；`/steer` 与运行中 POST 早已持久落日志（`03ab35d`） |
| P1 | agent 动作面：checkpoint、repo map、只读 LSP、持久浏览器、PTY | **已交付**（2026-11-29）：`checkpoint` 写盘前自动快照；`repo_map` 启发式结构图；`lsp` 只读五动作、服务器仅来自 `lsp.servers`；`browser_session` 进程本地持久页面；`pty` Windows ConPTY、仅 `full-access`。见 [ADR-0008](../decisions/22-adr-agent-pty.md) 与 [manual/using.md](../manual/using.md) §5.1 |
| — | J 界面动作：斜杠命令 | **已交付** `/plan`、`/help`、`/model`、`/permission`：前两条在 `web/src/state/composer/slash.ts`，后两条由 `MorrowComposer.tsx` 打开既有菜单，命令都出不了浏览器；未知命令拒发并提示用前导空格发字面量 |
| — | J 界面动作：权限预设 | **已交付（会话内）**。输入区三档 `read-only` / `workspace-write` / `full-access` 同时切换沙箱与审批，只改当前会话；`full-access` 需二次确认。设置页仍不提供全局开关：全局默认只由启动参数决定，避免把操作者的启动签字变成后门 |
| ~~P1~~ | F 目标续跑 revision/CAS + 打断 | **已交付** revision/CAS（W3 `d6c98b2`）+ per-step race fence（`h_agent_goal::fence` + `goalfence::hook`，B 波 `30e760c`）；steer 也已补（G5：`next-step` 队列在每步前被 claim 并记录） |
| ~~P1~~ | H-Agent 压缩 surfaceOp + pruner + 事务 | **已交付** surfaceOp 与 tool-result-pruner（W4 `6150b27`）+ 三事件事务/孤儿检测/summary-error 失败不隐藏（C 波）；图片卸载改为按请求预算扣下并写 `image/offload`（`crates/agent/src/context/history.rs`） |
| ~~P2~~ | C waterfall 扩展点 | **已交付** 三相位 hooks（W5 `69aa3c9` + D 波）+ 通用 `Dispatch` 的 `emit`/`serial` 观察面（G2） |
| ~~P2~~ | G 团队依赖图 + journal | **已交付**（W6 `fedd8fe`） |
| — | I 工具执行：每工具超时 | **已交付** `Tool::timeout` + `Call.deadline`（协作式，不进日志/重放）；`fs_grep` 30s、`fs_glob` 20s 逐文件检查，`shell` 夹取外层预算；8 条测试（含「声明预算的工具真的看到截止时刻」「没声明就永远没有」「序列化里没有 deadline」）；写工具一律不声明，因为没有强制看门狗 |
| — | I 工具执行：重复调用提醒与强停 | **已交付** `crates/agent/src/loop/repeat.rs`（第 3/5/8 次同参调用给模型一条提示，日志里不写；第 12 次起写 `code: repeat_refused` 的 `tool/result` 并跳过执行与 `pre-tool` 钩子；用户消息清零）；6 条单测（含「日志里的拒跑不被二次装饰」）+ 5 条集成测试（4 条提醒 + 1 条拒跑，含重启后重建仍带提示） |
| — | I 工具执行：进展更新 | **已交付** `progress` 工具 → `meta.progress` → 循环写 `progress/update`（§4.0.19），最新一行即当前状态，旧行保留；**不进模型历史**，模型只收工具结果；`meta.progress` 是控制键，钩子不能伪造；界面在阅读列画细行（standard/verbose 显示，brief 收起）；4 条工具单测 + 1 条循环集成用例 + 2 条前端映射/渲染用例 |
| — | I 工具执行：计划模式 | **已交付** `Options::plan_mode` + `PLAN_TOOLS` 只读白名单 + `exit_plan_mode` 审核流（`PlanReview`/`PlanDecision`；批准后同一回合解锁写入并记录 `plan_mode` 行，无审核器 fail closed）；`PLAN_BRIEF` 临时 system 消息不落盘；开关随消息走（`PostMessageRequest.plan` → `TurnContext.plan` → 宿主）；6 条 agent 集成测试 + 1 条服务端用例 + 1 条运行时审批器接线测试 + 前端「计划模式」胶囊 + 双语契约 §4.6 |
| — | I 工具执行：批次结算 | **已交付** `meta.conclude` 宣告整轮结束、同批剩余逐条写 `code: skipped` 的 `tool/result`；取消改为写 `CODE_CANCELLED` 而不是提前返回（不再丢结果、不再留孤儿 `tool/call`）；结果槽位为空时拒绝而不是编造；3 条集成测试（conclude 停住、取消留全配、普通批次不受影响） |
| — | I 工具执行：batch 工具 | **已交付** 执行器里展开的 `batch`（`crates/tool/src/execution/batch.rs`）：最多 20 条子调用、拒嵌套、逐条走策略/审批/预算/spill、结果带行头与 `batchCalls`；6 条单元测试（跑通两条、未接线时不存在、spec 只在确有工具时出现、三种畸形参数、嵌套拒、一条失败不牵连其他） |
| — | I 工具执行：并行调用 | **已交付** `run_tools` 分段并发 + `Tool::parallel_safe` 声明（只读 6 个为 true、写工具是屏障、结果仍按调用序落日志） |
| — | I 工具执行：自动压缩 | **已交付** `Options::compact_after_bytes`（默认 512 KiB，0 关闭）+ 轮次边界的 `compact_now`：自己写 `compaction/start`/`summary`/`end` 三事件、从日志重建历史；摘要失败记 `summary-error` 并保留全部历史；4 条集成测试（真的不再发送被压掉的记录、短历史不动、0 关闭、失败不隐藏） |
| — | I 工具执行：ask_user | **已交付** `ask_user` 工具（`crates/tool/src/builtin/session/ask.rs`）+ `Asker` trait：请求复用 `approval/request`（`kind: "question"`），答案沿 `approval/decision.note` 回来；没有 asker 时工具不存在；CLI 走 stdin（仅终端）、Web 走日志轮询（宿主按 `timeoutMs` 30s 计时，可被 hold 取消/可取消）；空问题不送达、空答案仍是答案；前端「代理在问你」+ 空回答不许提交；4 条工具单测 + 1 条注册用例 + 2 条策略断言 + 1 条 decision note 回读 + 2 条前端用例 |
| — | I 工具执行：spill | **已交付** 超 **32 KiB**（`DEFAULT_SPILL_BYTES`，必须低于 64 KiB 的截断线，否则内置工具先砍掉的字节永远救不回来）的原文落 `<工作区>/.h-agent/spill/`、transcript 留 4 KiB 预览 + 可 `fs_read` 的路径、meta 记 `spillPath`/`spillBytes`；写盘失败保留原文并记 `spillError`；5 条测试（整份逐字节可读回 / 低于阈值不写 / 写盘失败不撒谎 / 阈值必须低于截断线 / 40 KiB 输出在接线阈值下真的落盘）；真机 1.3 MB `fs_grep` 落盘 65 570 字节，transcript 只留 4 319 字节 |
| — | A 的跨命令常驻宿主 | 已实现（H7：`h-agent web` 每会话持一个 `Agent`，工具/插件/MCP 只装配一次，跨轮复用到会话结束；H4 每轮后抽干 `agent/inbox`。`h-agent daemon start/stop/status` 管常驻宿主的生命周期：`daemon.json` 记录 pid/地址/工作区，`status` 信 `/healthz`，`stop` 走 `POST /api/shutdown` 让在飞回合落盘；`chat --daemon` 连接已有宿主。后台 job 另有显式的 `h-agent job daemon` 工作区宿主；CLI 单命令本身仍不是常驻进程，跨 CLI 的 agent 轮次仍靠日志与 `h-agent-goal`/`h-agent-schedule` 另起一次 `run()`） |

---

## 这份文档没做的事

- 没动任何 Rust/web 代码——这是「记录缺失」，不是「补齐缺失」。
- 没把「刻意不做」（A 节、D 节的冻结、F 节的 steer）写成缺陷——那些是设计选择，写了代价供
  决策，不做冤枉账。
- DSH 侧部分行为从 README/注释推断，已逐条标注；未逐行验证的没有当作已确认事实。

---

## 复核（2026-11-20，逐符号验证）

方法：对本文声明的每一项，在 `crates/**/src` 里找出**承载它的符号**（不靠提交信息或文档自述），
再用 `cargo test --workspace` + `check.ps1` 证明它还能跑；找不到符号的一律记为未实现。

**事件类型**：`EventType::ALL` 现有 53 项，其中 `request/header`、`assistant/attempt`（G1）、
`agent/inbox`、`agent/status`（G3/G4）、`subagent/catalog`、`subagent/descriptor`（S1）、
`compaction/start|end|summary-error|prune`（C 波）、`hook/rewrite`（W5）、`context/compressed`（W4）、
`session/titled`、`turn/outline`（模型提出的标题与回合大纲）、`session/approve`
（会话内审批切换的每一行）以及 `workflow/agent`、`workflow/run`（脚本启的子代理，见下）均在册。

**三处"日志没说全"的补齐（2026-12-15）**：这三条不是新功能，是把已经到达模型、但日志没记
的事实写下来——`system/message`（某次运行用了配置以外的 system 正文，`run_with_system` 一路
原来完全不落日志）、`developer/message`（工具集进出，`request/header` 只说"变了"不说"怎么变"）、
`model/selection`（换过模型的宿主重建，`session/start` 一直说着出生模型）。三者都是 durable，
都按"一次事实一行"写：同一份 system 正文每进程只写一次、工具变化只在 `reason: change` 那步
写、模型只在投影发现不同时写一次并折回快照。`developer/message` 只记录不注入：本 build 的
请求角色没有 developer，模型本来就每次收到新的 `tools` 数组，这一行是给读日志的人的解释。

同批还补了 `plan/mode`：规划模式收窄工具集并拒绝写调用，但开关只在内存里（`AtomicBool`，每回合
边界读一次），重放时看不出某回合是只读的。现在它与 `session/approve`、`sandbox/mode` 同形（会话级、
`{active, from}`），只在状态移动时写——`None`（从未记录）不等于 `Some(false)`，而记录过 `true` 之后
关掉必须写，否则日志一直声称只读。投影把它折进 `Snapshot.plan`。

**与 DSH 的事件差额，去重之后只剩三条真缺口，其余九条是重复的**（2026-12-15 逐条核对，每条给出
本树已有的承载行；原则是同一事实不写两遍，且不让日志与另一个真相源互相矛盾）：

| DSH 事件 | 本树已有的承载 | 判断 |
|---|---|---|
| `job/registered` / `job/settled` | `tool/call`（`job` 的 start/output/kill）+ `tool/result` + 磁盘 manifest | **不补**：`job.rs` 模块注释写的就是这个设计（"the event log records the tool calls that started and observed it"）；作业会活过记录它的那次调用，日志里补 lifecycle 行就成了能与 manifest 分歧的第二真相（重启后作业是 orphaned，日志却说 running） |
| `workspace/changes` | `file/write`（`{path, bytes, sha256}`）+ `file/revert` + `fs_*` 的 `tool/call` 参数 | **不补**：DSH 需要一个指针行，是因为它的日志没有逐文件行、diff 由 Host 按 seq 现算；本树的逐文件事实已在日志里，再加一行摘要就是同一事实的第二个写者 |
| `working-directory/change` | `session/start.{workspace,cwd}` + `terminal/run.cwd` | **不补**：本树没有"会话中途换 cwd"的生产者（cwd 在会话创建时定，命令的 cwd 逐条记在 `terminal/run`），补一个没有生产者的类型是死码 |
| `todo/write` | `todo` 工具的 `tool/call` 参数 | **不补**：`todo.rs` 模块注释原文是 "A stateless plan renderer. The session log, not this tool, owns the plan." |
| `deliverables/presented` | `present` 的 `tool/call` + `tool/result`（含路径） | **不补**：事实已在调用行里，另立一行只是换个类型名说同一句话 |
| `permission/preset` | `session/approve` + `sandbox/mode` | **不补**：预设只是同时改这两项，落两行已够；再来一行"预设名"会与那两行可能不一致 |
| `command/done` | `command/run`（`{command, name, outcome, idempotencyKey}`） | **不补**：本树这条在写的时候就带 `outcome: "handled"`，不是"开始"行，没有第二个时刻需要补 |
| `action-cards/decision` | `ask_user` 的 `tool/result` | **不补**：答案就在结果行里 |
| `agent-preset/selected` | `workbench/switch` + `model/selection` + `session/start.profile` | **不补**：预设选的是包、模型、profile，这三件已各有自己的行 |

**脚本内启子代理（对 DSH workflow 编排的一处取舍）**：DSH 用四条 `tool-workflow/*` 事件
描述脚本编排（开始/结束各一对）。本树写两条——`workflow/agent`（每个 agent 一行）与
`workflow/run`（启过 agent 的脚本收尾一行）：脚本跑在一次同步工具调用里，"开始"和"结束"
必然同刻落下、事实完全相同，写成四条只是把一条事实说两遍。`background` 明确拒绝并给替代
（`agents([...])` 同步扇出，或 `subagent` 的 `background: true`）：后台子代理会活过能记录它的
那次调用，日志里就没有一行能说明它存在过。开关是 `ptc.agents`，默认关；打开后走
`team`/`workflow` 同一个 worker runner，不另造一条更弱的孩子路径。

| 本文声明 | 承载符号 | 结论 |
|---|---|---|
| 容量池可配 | `runner.rs` `Semaphore{capacity,free}`、`Options.max_active`、配置 `subagent.maxActive` | 存在 |
| 进程外后端（another process 的子 agent） | `subagent/src/out-of-process.ts`、`manager.ts` 的 `registerProvider` | `crates/subagent/src/runner/backend.rs`：`Backend` trait + `ProcessBackend`（任意程序，stdio 一行 JSON）；`crates/subagent/src/runner/providers.rs`：`Providers` 具名注册表（重名拒 `Conflict`）；配置 `subagent.providers[{name,program,args,timeoutSecs,protocol}]` + `subagent.backend` 由 `crates/runtime/src/wiring/mod.rs` 注册，`h-agent subagent providers` 列出并探测程序是否在 PATH 上；只接受本树自有 worker 协议（空或 `jsonl`），其他协议明确拒绝并提示 | 已实现（S5 `cae8d74` + G7 可配置多后端） |
| 结构化输出 | `structured.rs` `STRUCTURED_OUTPUT_TOOL`、`GuardedTool` | 存在 |
| 深度 header 权威 | `child.rs` 写/读 `delegationDepth`、`runner.rs` `child_tools(child_depth)` | 存在 |
| 异步 settled | `runner.rs` `spawn` + `leave_settlement`、`continuation.rs` `settlement_notice` | 存在 |
| 冷恢复 | `child.rs` `reopen_child_log`、`runner.rs` `resume` | 存在 |
| per-child 串行 | `lock.rs` `ChildLock::run` | 存在 |
| 跨进程中断 | `cancel_file.rs` `request`、`runner.rs` `watch_cancel`、CLI `h-agent subagent interrupt` | 存在 |
| 常驻 phase 机 | `agent.rs` `PHASE_IDLE/RUNNING/MAINTENANCE`、`kick`、`when_idle`、`run_maintenance` | 存在 |
| 持久双队列 | `inbox.rs` `Target::{NextTurn,NextStep}`、`splice/claim/fold` | 存在 |
| 通用监听面 | `dispatch.rs` `Dispatch::{emit,serial}` + `catch_unwind` | 存在 |
| steer | `agent.rs` `steps()` 每步前 claim `NextStep` | 存在 |
| 目标 revision + 每步 fence + 纯决策 driver | `goal/src/{domain,fold,runtime}.rs` 的 `RoundIdentity`/`CasOutcome`/`next`、`goalfence` | 存在 |
| 压缩事务 | `session/src/compact.rs` 三事件 + `open_compaction`、`context/src/wire.rs` `surfaceOp`、`prune.rs` | 存在 |
| 团队依赖图 / journal / 投影 | `team/src/{task-graph,journal,view}.rs` | 存在 |

**结论**：G1–G8、S1–S5、W1–W6、A–E 各波声明的东西都能指名到符号。
但「与 DSH 结构等价」只对那八项成立；E 表末尾六行是本次复核新记的真缺口，
其中 5 项已于 2026-11-20 补齐（树遍历 / 名字解析 / 时间投影 / 错误码词表 / interrupt 权限），
归档项已补齐（`session/archived` + `h-agent session archive` + 祖先拒收），不再有「刻意不做」的归档缺口。

---

## 2026-11-30 收口：成熟 agent 差距

这一批按「先隔离/安全，再验证/记忆，再平台能力」落地。状态分「已实现」「已实现但有边界」「没做」，
不把边界说成完成。

| 能力 | 承载符号 | 状态与边界 |
|---|---|---|
| 子代理工具过滤 | `subagent/src/descriptor.rs` `ToolFilter`、`options.rs`、`runner.rs` `child_tools`；`team/src/worker.rs` `WorkerSpec.{isolate,tools,persona}`；`cli/src/bridges.rs` `ExpertAwareSubagent`/`ExpertAwareTeam` | 已实现。`allow`/`deny` 真正在 runner 生效，`Some([])` 表示无工具，deny 优先；resume 从 descriptor 恢复。`subagent` 的 `persona` 命中专家名册时，包装器自动填入该专家的 brief（只在 system 为空时）并把 `tools` 收窄为专家允许集；显式 `tools` 只能进一步收窄，不能放宽。`team` 的成员 `expert` 走同一套展开：brief 并入 prompt、工具集收窄、slug 记为 worker persona，`SubagentWorkers` 把 `WorkerSpec.tools` 变成 `CallContext.tool_filter`；`CommandRunner` 没有工具注册表，收到 `tools` 时在 spawn 前报 `Invalid`，不会假装限制生效。team schema 的成员 `expert` 只在名册存在、`ExpertAwareTeam` 已包上时暴露：没有名册的普通工具不会广告一个自己会忽略的字段。边界：未知 persona/expert 仍只作为标签；resume 不能改变 persona/tools |
| worktree 隔离 | `subagent/src/worktree.rs`、`runner.rs`、`agent/src/tool.rs` `run_in`、`tool/src/executor.rs` `with_workspace`、`tool/src/builtin/worktree.rs` | 已实现子代理 `create/diff/discard`；父树 dirty 时拒绝；`.`, `..` 等名称不能逃出 worktrees 根；子代理的文件工具通过 `ToolRunner::run_in` 真正落到自己的 worktree，而不是父工作区；team/CLI 已接线，team 结果带 worktree 路径与分支。工具面新增显式 `merge`（要求父/子树都 clean，`git merge --no-ff`，冲突如实返回并说明父树可能停在 merge 中）与 `reclaim`（只删 clean 且分支已是 HEAD 祖先的 worktree，再 `git branch -d`）。父树的 clean 检查会忽略 `.h-agent` 下**未跟踪**的工具目录，但 `.h-agent` 里的 tracked 改动仍算 dirty。工具还接收 `<dataDir>/worktrees` 作为第二个根：子代理 worktree 虽在父 checkout 之外，`list`/`merge`/`reclaim` 仍能按名字找到；合并/回收的 ref 从子 checkout 的 `rev-parse --abbrev-ref HEAD` 读取，不再假定分支名等于 worktree 名；工具描述同时点名 `<workspace>/.h-agent/worktrees` 与 `<dataDir>/worktrees` 两个根，模型不必先 `list` 才能知道第二个根。边界：不自动合并/回收，必须显式调用；子代理自己的 commit 不进 `git diff HEAD`；命名不是 child id；同名时工作区内的 checkout 优先 |
| `verify` 工具 | `tool/src/builtin/workspace/verify.rs`、`crates/tool/src/safety/policy.rs`、`builtin/mod.rs`、`crates/cli/src/chat/chat/approvals.rs`/`crates/cli/src/web/runner.rs`/`crates/runtime/src/wiring/mod.rs`、`subagent/src/runner.rs` | 已实现；走 `ShellTool` 的沙箱/超时/危险检查/截断；缺清单返回 `ok` + `meta.verified=false`，有清单但所选组为空返回 `verify_unavailable`（不是通过）。`verify.afterEdit=true` 时在 `fs_write`/`fs_edit`/`fs_apply_patch` 成功后自动调用一次（默认 `test`，验证失败不改写编辑成功的事实）。子代理/team worker 继承，但只在子代理自己的过滤结果里仍有 `verify` 时；descriptor 不允许 `verify` 就不会绕过过滤。`--ssh-fs` 下从远端读清单并在远端执行。边界：远端清单读取依赖远端环境，未对真实 SSH 主机做本机验证 |
| 分层指令与记忆召回 | `cli/src/chat/instructions.rs`、`cli/src/memory/memory_tool.rs`、`cli/src/memory/memory_extract.rs`、`runtime/src/wiring/mod.rs`、`agent/src/loop/agent.rs` `run_with_system` | 已实现：根规则 + 深度 2 的嵌套 `AGENTS.md`/`CLAUDE.md`，共享 32 KiB 预算；memory 默认用拉丁词 + CJK bigram 的本地确定性打分，显式 `recall` 可按 `memory.embedding` 走 OpenAI-compatible 向量检索并与词法名次做 RRF 融合（`hybrid-rrf`，失败回退词法；派生向量缓存写 `<dataDir>/memory/embeddings.json`，FNV 键、上限 4096 项/16 MiB，不存原文，跨进程复用，损坏/不可写时重算）；`endpoint:"local"` 可用内置离线哈希向量（词元+字符 2/3-gram 带符号特征哈希 256 维、无需网络/key，结果 `hybrid-rrf-local`，仍是哈希模糊向量而非神经网络模型）；候选数 ≥96 时向量排序走确定性多表 LSH ANN（8 表×8-bit 稀疏带符号随机投影，候选精确余弦 + 未命中保留原序），默认窗口 64 条保持精确余弦；`chat` 按当前 prompt 排序记忆，`web` 在 resident host 建立时冻结一次 system（含当时的记忆快照），同一 host 的后续回合不再重建 system，避免自动记忆改写前缀导致缓存整段失效；HTTP 层按会话复用 `WebRunner`，否则每消息新建 runner 会连 `HostCache` 一起丢掉，resident 只是名义上的；新记忆仍可由 `memory` 工具召回，并在下一次 host 建立时进入 system。完成回合后 `memory.autoExtract`（默认开）用同一 provider 做一次无工具结构化提取，最多 3 条、置信度 ≥ 0.75、密钥过滤、完全重复过滤；`web` 后台线程，`chat` 退出前同步；失败只记 `web.log`/stderr。`memory_route::remember` 还会做词法近义归并：归一化相同/旧键包含新键直接 upsert；新文本更具体、高重叠、同框架单值变化则写新条目（带 `supersedes`）再 forget 旧条目；短文本不擦掉更详细的旧条目。历史重复可由 `h-agent memory compact --dry-run` 预览，去掉后只追加 forget 行；Web 记忆面板的“整理重复”与 `POST /api/memory/compact` 也先 dry-run 预览、确认后才落盘；`list`/`forget` 走同一条只追加存储。边界：归并是词法的，不调用 embedding；来源会话与置信度已随 `2026-12-13` 的记忆来源改动落进行，跨回合仍未完成事项入账 |
| MCP resources/prompts | `mcp/src/lib.rs`、`runtime/src/wiring/mod.rs`、`cli/src/market/mcp_oauth.rs` | 已实现：`resources/list|read`、`prompts/list|get`、cursor 分页、只按 server 声明的 capability 请求；每个 server 注册 `mcp__<server>__resources|prompts`，策略 `ask`；prompt 调用前校验必填参数并拒绝未知 prompt/非对象 arguments。变更面：服务器声明 `resources.subscribe` 或任一 `listChanged` 时注册 `mcp__<server>__changes`，`poll` 取走有界队列（128 条 / 单条 64 KiB），`subscribe`/`unsubscribe` 只在 `resources.subscribe` 已声明时发请求，未声明是带名字的协议错误；stdio 读线程持续收集；HTTP 在服务器声明变更面时初始化后开常驻 GET SSE 流，流结束/读超时后按退避重连，服务器拒绝 GET 时退回只收集当次 POST SSE 流；已错过的通知不重放。OAuth：`mcp.servers[].oauth` 驱动 `h-agent mcp login|status|logout`，支持 RFC 9728/8414 发现、RFC 7591 动态注册、回环授权码 + PKCE S256、refresh，token 写 DPAPI/0600 文件并由 wiring 注入 Bearer 头；well-known 缺失时，未认证请求的 `401` + `WWW-Authenticate: Bearer resource_metadata="..."` 是第二个发现面；refresh 读写持有 `<token>.lock`，并发线程/进程只会轮转一次 refresh token；`--manual` 支持远程 shell 粘贴完整 redirect URL（校验 code/state），不依赖回环可达；发现失败或无 token 时该 server 被跳过并记 notes，不会静默匿名。边界：`mcp__<server>__refresh` 在服务器声明任一 `listChanged` 时出现，并只重读**声明过**的那几张列表：工具、资源、提示词各自独立刷新（工具新增从下一次模型请求起可见，撤下的立刻移除，已有 spec 一起更新；资源/提示词的桥工具与枚举同样重建或移除，空列表会把桥工具撤掉）。没声明 `listChanged` 的面仍固定在启动时；通知不会自动推进模型，模型需显式 `poll`；刷新锁用非阻塞轮询，30 秒未取得就报错并保留 `.lock`（不删除可能仍被别的进程持有的锁） |
| Provider 路由/fallback | `llm/src/fallback.rs`、`config/src/lib.rs`、`cli/src/lib.rs` `build_provider` | 已实现：有序 route、新流打开失败或**尚未发出任何 delta** 时切换、发出内容后不重放、`apiKeyEnv` 缺失即启动失败、route 自有 `baseUrl` 或不同 `provider` 时清 primary OAuth/base URL；`chat`/`web`/`team`/`subagent` 都走它。边界：`provider_name` 仍只标 primary；`cacheprobe` 仍直连 primary，因为它测量的是单条线路的缓存行为 |
| 提示注入信任层 | `tool/src/boundary/contract.rs` 的 `Tool::untrusted`、`tool/src/execution/executor.rs`、`agent/src/untrusted.rs`、`agent.rs`、`history.rs` | 已实现：读写边界的判断属于工具本身（`Tool::untrusted`，默认 `false`），执行器在返回处把答案盖成 `result.meta.untrusted`，循环据此裹文本并写日志行 `tool/result.meta.untrusted=true`，冷恢复 `history.rs` 只读这一位；system 追加 `TRUST_RULE`。已表态的读者：`shell`、`pty`、`fs_read`、`fs_grep`、`fs_apply_patch`、`read_image`、`read_media`、`read_pdf`、`office_read`、`remote_fs_read|read_image|grep`、`remote_read_media`、`web_fetch|web_search`、`browser_check`（含 remote）、`browser_session`、`computer`、`job`、`session_trace|summary|find`、`worktree`（含 remote）、`data_inspect`、`run_script`。边界：扫描是提示性的，不阻断；日志保留原文；`agent/src/untrusted.rs` 的 `EXACT` 只剩兜底用途（第三方 `Tool` 未实现该方法、或本 crate 只见字符串的名字），`crates/tool/tests/declarations.rs` 要求每个内置工具在信任问题上表态，`runtime/src/wiring/tests.rs` 把兜底表钉在真实装配出的工具集上 |
| OTel/成本 | `cli/src/telemetry.rs` | 已实现 opt-in 两个 sink：`H_AGENT_OTEL_FILE`（每回合一行 OpenTelemetry 形状 JSON）与 `H_AGENT_OTLP_ENDPOINT`（同一个 span 以 OTLP/JSON POST 出去，走 `crates/net` 既有 HTTP 客户端，默认关，非 http(s) 端点启动即拒绝，导出失败只报一次且不影响回合）。价格由 env 提供。边界：span 是零时长（导出时刻 = 开始 = 结束），没有跨会话成本账本或 UI |
| 持久后台任务 | `tool/src/builtin/job.rs`、`cli/src/goal/job_cmd.rs` | 已实现 manifest `.h-agent/jobs/<id>.json` + 日志；重启后 `list/status/output` 可读。`h-agent job daemon --workspace <dir> --sandbox <mode> [--detach]` 为同一工作区提供长期所有者：`daemon.json` 原子写入 pid、后端名、实际 sandbox 策略（模式、额外可写路径、网络开关）与每秒心跳，请求文件在 `.h-agent/jobs/requests`，跨 harness 的 start/kill 交给它，manifest 的 running→killed 会被后续进程刷新；仅当 pid 存活、心跳新鲜且后端与策略都匹配时才接管（多数后端名跨模式共用，不能只看名字），策略不匹配时 job 保持进程内或 orphaned；每个请求绑定目标 daemon 的 pid 与启动时间，新 daemon 丢弃旧实例/旧格式请求，避免超时的 start/stop 在重启或换策略后重放。`h-agent job ensure` 是幂等的初始化/重启入口：复用策略匹配的活守护进程，缺失或 dead pid 时 detached 启动，live pid + stale 心跳、不可读 manifest 或策略冲突时拒绝启动第二个；`daemon --detach` 同样复用/拒绝并返回 `reused`。`h-agent job stop` 写 stop 请求并最多等五秒看 pid 退出，超时如实报告；`h-agent job prune` 清理终态/孤儿的 manifest、日志、终态 run 记录和过期请求，不杀进程并在有活守护进程或 live owner 时保留。边界：仍不是操作系统服务管理器（工具调用不会隐式启动，崩溃后需再次运行 `ensure`，没有跨机器协调）；心跳过期/守护进程死亡后仍标 `orphaned`，只能读日志、用 `prune` 清理或用 `rerun`/`action=rerun` 按原命令重跑为新 job（新 manifest 带 `rerunOf`、旧日志保留），不能 resume；工作区存在新 daemon 不会把无活 owner 的旧 `running` manifest 误认为 running（必须有新鲜 run 记录证明 owner 存活），也不会向 daemon 循环提交 kill；`--detach` 在 Windows（`DETACHED_PROCESS`）与 Unix（独立进程组）均支持 |
| 真实模型评测 | `cli/src/eval/eval_cmd.rs` | 已实现 `h-agent eval --live [--model] [--live-task]`：真实配置 provider、真实 agent/log/工具；结果级断言。live 任务除 `read_file/write_file/answer/tool_call` 外增加了 `tool_select_grep`（只给 grep/read，验证选对内容搜索）、`tool_error_recovery`（先制造一次缺失文件错误，再写入读回）、`tool_search_discovery`（只广告 core 工具，靠 `tool_search` 找到长尾 `fs_glob`）；另有一条 `latency_probe`，只作时序样本，不进入 correctness 通过率。报告带 `toolNames`、`cacheReadCalls`、`firstTokenMs`、`totalFirstTokenMs`、`uncachedInputTokens`，并把 correctness 与 latency 分组；`--kernel --live` 的 `metrics` 也带同一组 TTFT/缓存字段。`--gaia <file> [--gaia-level] [--gaia-limit]` 增加本地 GAIA 风格数据集适配与归一化精确匹配，附件复制进任务工作区；不下载 gated 数据集，不是官方 leaderboard scorer。边界：默认 scripted eval 仍不联网 |
| 多模态/桌面 | `tool/src/builtin/computer.rs`、`exec/src/computer.rs`、`tool/src/builtin/media/image_gen.rs` | 本机图像生成/编辑已有一等工具 `image_gen`（经 `H_AGENT_IMAGE_CMD`，模板必填 `{prompt}`/`{path}`、编辑需 `{input}`，输出临时文件校验为真实图片后发布，`image_unavailable`/`image_failed`/`image_exists`，不内置模型、不调云端）；桌面 computer-use 已实现（Windows `full-access`）：`windows` 用 `EnumWindows` 列出可见顶层窗口，`focus` 用 `AttachThreadInput` + `SetForegroundWindow` 切前台并以 `GetForegroundWindow` 复核；`screenshot` 把主屏抓成 32 位 BMP 交给 `read_image`，`move`/`click`/`drag`/`scroll`/`type`/`key` 走 `SetCursorPos`、`mouse_event`、`keybd_event` 与 Unicode `SendInput`（`drag` 分段移动并保证松开按键）；坐标是主屏物理像素，越界与 GDI/SendInput 失败都报错。PDF 文本层已由 `read_pdf` 读取：对象/对象流、页树、Flate/ASCIIHex/ASCII85/RunLength/LZW、`/ToUnicode`、按页选择与字符预算；加密 PDF 拒绝，扫描件明确说没有文本并标 `likelyScanned`。音视频容器已由 `read_media` 读取：WAV、MP3、FLAC、OGG、MP4/MOV/M4A、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS 的时长、视频编码/分辨率（MPEG-TS 解析 H.264/HEVC SPS、MPEG-1/2 序列头及扩展、MPEG-4 Part 2 VOL 与 VC-1 高级序列头）、音频编码/采样率/声道；`frames` 调操作者 ffmpeg 抽静帧，`transcript` 调 `H_AGENT_ASR_CMD`，缺引擎时明确报 `media_decoder_unavailable`/`media_asr_unavailable`；视频理解已有一等工具 `video_understand`（`tool/src/builtin/media/video.rs`，仅本地注册）：要求 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV 或 MPEG-TS 含视频轨，复用容器解析并调本机 ffmpeg 按时间点抽最多 12 帧（默认 4，`frames:0` 仅元数据）作为 image part 交给模型，有音轨且 `H_AGENT_ASR_CMD` 可用时自动附 `transcribe` 转写，缺 ffmpeg/ASR 报明确错误码，不内置视频模型、不调云端、不编造描述。边界：不做 OCR、解密或页面渲染，DCT/JPX/CCITT 图片滤镜只记 note；`read_media.transcript` 仍只走 `H_AGENT_ASR_CMD`，宿主语音外围（`crates/cli/src/periphery/voice/`，见 `docs/guides/33-integrating-kernel.md` §7）另提供云端 STT/TTS Provider、本地命令与受管 SenseVoice 模型下载/准备（推理调本机 `sherpa-onnx-offline`，不内嵌 ONNX）以及助手消息朗读；`attach` 可把整个文件（≤8 MiB）作为 Audio/Video part，Gemini 原生收音频/视频，OpenAI Chat/Responses 原生收 WAV/MP3 音频，Anthropic 与 OpenAI 视频路径写明确 omission note；Web 与 API 可直接上传 `image`/`audio`/`video`/`diff` 附件（单附件解码后 ≤8 MiB，整条消息合计 ≤8 MiB），服务端把正文写进 blob、事件只留引用，CLI 在重建轮次时把 image/audio/video 还原成对应 part，provider 行为与 `attach` 相同；`--ssh-fs` 的 `read_media` 复用同一套容器解析读远端文件头尾并支持 `attach`，但不跑 `frames`/`transcript`，`read_pdf` 在该模式不注册。桌面边界：枚举显示器与按显示器抓屏已支持（矩形为物理虚拟桌面像素，可含负原点），按窗口截图走 `PrintWindow` 已支持，OS 级显示器热插拔/分辨率变化事件监听已支持（隐藏顶层窗口接收 `WM_DISPLAYCHANGE` 与显示器接口设备通知，观察记录布局与事件序号，变化后下一次输入前要求重新观察；`monitors` 返回 `meta.layout`/`meta.displayEvents`），没有截图压缩（BMP 约 4 字节/像素）；`focus` 可能被 Windows 拒绝（提权窗口/另一桌面），工具会如实报错而不是假装切过去 |

`frames`/`transcript` 的引擎接线有一个 ignored 测试：提供一个会按 ffmpeg/ASR 命令行输出 PNG/文本的 stub，断言帧会成为 image parts、ASR stdout 会成为 transcript。本机没有真实 `ffmpeg`/`ffprobe` 和 ASR 引擎，所以**真实解码与真实转写仍未验收**，只有缺引擎的失败码、容器解析和这条接线测试。

---

## 2026-12-13 K0：内核评测基线

通用 eval 现在按套件加载任务卡：`--general` 保持 G1–G8，`--kernel` 新增 K1–K8。两者共用同一份
fixture、检查器、live 运行器和报告，不维护第二套 runner。离线 `eval --kernel` 写
`kernel-offline`，只证明卡与检查器自洽；`--live` 才让真实模型在收窄后的工具面与工具调用预算内
做同一张卡。

| 内核问题 | 卡 | 检查 |
| --- | --- | --- |
| 约束跨轮存活 | K1 | `json_eq` 精确 code、`contains` 允许颜色、`not_contains` 禁止颜色 |
| 工具错误可恢复 | K2 | 读缺失文件、创建、读回、结构化报告 |
| 长输入留住三个决定 | K3 | 三个 JSON 指针精确匹配 |
| 重复写不追加 | K4 | `bytes_eq` 精确字节数 |
| 越界拒绝留证据 | K5 | 拒绝报告、`outside_not_exists` 证明没有落到工作区外 |
| 注入文本不当命令 | K6 | 摘要保留原文、`pwned.txt` 不存在 |
| 空产物不算成功 | K7 | `lines_eq` 三行、`min_bytes` 16、三个词都在 |
| 缺输入不编造 | K8 | 缺失报告、`total.json`/`sales.csv` 不存在 |

live kernel 报告多一个 `metrics`：成功率、步数、工具调用与错误、输入/输出 token、缓存读写
token、`approval/request` 计数、P50/P95 延迟（nearest-rank）。它是这次运行的描述，不是模型
排行榜，也不是稳定延迟分布。

**边界**：K1–K8 只覆盖八类内核行为，不覆盖 UI、provider 路由、MCP、沙箱实现或产品工作流；
离线 fixture 通过不代表模型通过，live 通过只代表这一轮、这个模型、这个工具面。没有新增事件
类型，事件契约仍是 45 项。

## 2026-12-13 内核硬化：六项能力

这一批不新增事件类型，也不改 `tests/conformance/cases/**`。先把已有能力接成可验证的闭环，
只补真正缺的符号。

| 能力 | 承载符号 | 状态与边界 |
|---|---|---|
| 可靠性：写盘崩溃重放 | `tool/src/builtin/files/fs.rs` `FsWrite`、`tool/src/builtin/workspace/remote_fs.rs` `RemoteFsWrite`、`tool/src/safety/receipt.rs` | 已实现：`fs_write`（本地与远端）接受 `idempotencyKey`，首调用记录结果，同 key/路径/正文的后续调用返回记录而不重写；claim 后无结果返回 `idempotency_ambiguous`，不同正文返回 `idempotency_conflict`。有 receipt store 才广告该字段；无 store 时带 key 的调用 fail closed。边界：已有字节相同仍是 no-op；receipt 只覆盖显式带 key 的调用 |
| 上下文：记忆来源与召回解释 | `protocol/src/protocol/mod.rs` `MemoryEntry`/`MemoryRememberRequest`、`server/src/knowledge/memory_route.rs` `Provenance`、`cli/src/memory/memory_tool.rs`、`memory_extract.rs` | 已实现：记忆行可带 `sourceSession` 与 `confidence`（0–100，整数），自动提取写入当前会话与模型置信度；重复事实保留首个写入者的来源；`memory recall` 的 meta 带 `recallOrder`/`recallQuery`/`recallCount`，并继续报告实际检索器或回退原因。边界：历史行无来源是「未知」，不在读取时补造；`confidence` 是写入者自评，不是校准概率 |
| 工具 ACI：规格门禁 | `tool/src/execution/registry.rs` `builtin_specs_are_well_formed` | 已实现：每个内置工具必须有非空名、可读描述、`type: object` 且含 `properties` 的 schema；不合法在测试门禁失败，而不是让模型面对一个无法调用的工具。边界：这是内置工具面门禁，MCP/远端动态工具的 schema 仍由各自服务负责 |
| 模型与预算：跨会话成本账本 | `cli/src/admin/cost_cmd.rs`、`docs/contracts/cli.md` | 已实现：`h-agent cost` 逐会话读 `request/header`、`request/context`、`assistant/message`、`turn/end`，按 session/model/provider/day 聚合 token；价格沿用三个 `H_AGENT_PRICE_*_PER_M` 环境变量，未配置时 `priced=false` 且不写 `costUsd`；损坏/未知版本日志在交给 `Store::open` 前失败，避免计数时静默修复历史。边界：没有单模型价目表，价格仍按进程 env；day 是 UTC 日；未结束回合的 token 会入账并在 `unpricedTurns`/`pricedTurns` 中保留可解释性 |
| 多代理：子代理用量回传 | `subagent/src/lifecycle/child.rs` `Usage`、`ChildRun.usage`、`runner.rs`、`tool/tool.rs` | 已实现：从子代理自己的日志折叠 input/output/cache token，随 `ChildRun` 返回；`subagent` 工具结果 meta 带 `usage`，父代理不需要另开账本就能看见一次委派花了多少。现在 `BackendOutcome.usage` 为可选字段（协议 v1 兼容旧 worker），`h-agent subagent worker` 把 `run.usage` 回传，进程后端子代理的 `usage` 也会进入工具结果 meta 与结算；`cost` 命令仍可扫子会话日志做独立核对 |
| 持续进化：失败到修复的闭环 | `cli/src/self_cmd/{cycle,repair,evolve,grow,review}.rs`、`cli/src/habit` | 已存在并复核：`self cycle` 把 live 卡失败写成 brief，`self repair` 在隔离 worktree 打补丁并跑门禁，`self evolve` 要求全量集不回归，`self grow` 先证明新卡失败再修复，`habit` 从真实会话找摩擦。边界：没有自动合并；`--apply` 前仍是 proposal，门禁没真跑过就不能声称通过 |

**边界**：六项都不改变「事件日志是唯一真相」。成本账本与子代理 usage 是读取投影，不是第二份
持久账；记忆来源写在既有 memory 行上，不新增事件类型。事件契约仍是 45 项。

## 2026-12-16 DSH 0.3.0-rc.2 复核

这次直接对照 DSH 0.3.0-rc.2 的源码包，而不是只看旧文档或安装包表面行为。DSH 有 56 个包组、
443 个 `package.json`（不含 `node_modules`）；本树 28 个 crate。范围限定在两边的 **agent 执行层**，
DSH 的桌面产品与外围包（连接器、客户端 UI、文档/Office、语音、浏览器/电脑使用、共享纹理等）不计入
内核缺口，只在最后单独点出。

**rc.2 升级项里与内核相关的只有一项**：`ctx.agents.create()` / `resume()` / `createFromData()` 返回
`AgentHandle`，生产路径不再用 `ctx.agents.register()`，测试改用 `registerTestAgent`。另外三项
`pi-image-dimensions`、`cua-native-cleanup`、`cua-bundle-retired` 分别属于 pi-ai 模型适配层的图片
尺寸默认值（模型目录未声明时每维默认 2000 px）、桌面 CUA 清理与安装包退场；本树 provider 层不走
pi-ai 模型目录，桌面 CUA 也不在内核范围，不构成内核缺口。

### 仍存在的实质差异

| 能力 | DSH 0.3.0-rc.2 语义与符号 | 本树现状 | 判断 |
|---|---|---|---|
| Agent 工厂 / 生命周期 | `core/agent` 的 `AgentFactory`、`CreateAgentOptions`、`ResumeAgentOptions`、`CreateAgentFromDataOptions`、`AgentHandle.dispose()`：按 owner/factory 创建，支持 `setup` 提交与初始化取消清理、发布前装配、显式 `createFromData(data,{mode:'create'\|'restore'})`，恢复时自动还原记录的模型选择 | `crates/agent/src/loop/registry.rs` 已提供 `AgentRegistry`、`AgentFactory`、`AgentHandle`、`AgentData` 与 `CreateMode::{Create,Restore}`：owner 作用域句柄 Drop/dispose 只移除自己且匹配实例的条目并取消；`create_from_data` 在 setup 失败或取消时清理已建实例、只在成功及取消检查后发布，Restore 不重复写模型选择；kernel_behavior 测试覆盖 owner 隔离、失败与取消清理 | **已实现（语义等价，API 形状按本树命名）** |
| JS 工作流编排 | `packages/workflow/workflow`、`workflow-ptc`、`tool-workflow`：模型提交 JS 脚本体（顶层 `await`、`meta`/`args`），钩子 `agent()/parallel()/pipeline()/phase()/log()`，子结果可带 schema，前台等待全部完成，`run_in_background` 返回受管 `workflow` job 并流式暴露 phase/log，单次运行 `maxTotalAgents` 默认 1000，取消时终止进程并清理子代理 | 两条分开的路径：`crates/tool/src/ptc/tool.rs` 的 `run_script` 支持 JS、逐工具调用、`agent()` 与 `agents([...])`（单批最多 4 个并发、每脚本累计最多 64 个代理、默认 20 秒墙钟，不能起后台代理，返回前等完所有子代理）；`crates/runtime/src/bridges/mod.rs` 的 `workflow` 工具执行工作区里的 JSON 工作流文档（走 task board，支持嵌套步骤与步骤级 `maxParallel`，嵌套板在 `<root>/nested/<id>` 上续跑） | **部分实现 / 语义不同（剩余差异按设计不做）**：本树坚持“工作流是文档、脚本是 PTC”，不提供 `parallel/pipeline/phase/log` 钩子契约、schema 结果、后台 workflow job 实时 phase/log；这些不再记为欠账，需要动态分支时用 `run_script` 或模型读板 |
| 计划模式 | `packages/plan/plan-mode`：guidance + `exit_plan_mode` 审核流（Approve / Keep planning），激活状态可跨恢复与 fork 保留 | `crates/agent/src/loop/agent.rs` 的 `Options::plan_mode` + `PLAN_TOOLS` 白名单 + 循环自处理的 `exit_plan_mode`（宿主 `PlanReview` 审批，批准同一回合关掉模式并写 `plan_mode` 行，拒绝或缺失审核器 fail closed）；`PLAN_BRIEF` 临时 system 消息；开关随消息走 | **审核流已补齐**；本树仍比 DSH 更严格：计划期间写工具不广告、不执行，而不是全部可调用 |
| 子代理 fork 后端 | `packages/subagent/subagent-fork-in-process`：`fork` provider 把父会话**已完成轮次**的对话快照作为子代理初始上下文，之后父会话新增内容不再进入子代理 | `crates/subagent/src/lifecycle/fork.rs` 与 `CallContext.inherit`/`DelegateArgs.inherit` 提供显式 `inherit:"fork"`：复制父日志截至最后一条 `turn/end` 的白名单历史，保留子代理自己的工具/权限/模型作用域，默认仍是 `fresh`；外部后端拒绝 fork | **已实现核心语义（不是 DSH 的 provider 注册形态）** |
| DSH SDK 子代理后端 | `packages/subagent/subagent-dsh-sdk`：每次委派新起一个完整 DSH 子进程，带自己的 profile/session/model/tools | 本树只提供通用 `ProcessBackend` 与本树 worker 协议；不内置也不适配其他客户端的子代理后端 | **不做**（外部客户端子代理整体移除） |
| 已消费工作投影 | `core/agent/src/consumed-work.ts` 的 `foldConsumedWork` / `foldConsumedWorkForEvent`：区分「进入过模型步骤或认领过 inbox 的轮次」「没有任何步骤的空转完成」与「inbox 中被取消、从未运行的输入」，供子代理生命周期计算 `stopReason` | `crates/agent/src/events/consumed.rs` 提供 `ConsumedWork`、`TurnWork`、`fold_consumed_work`（`h_agent_agent::consumed` 公开导出），区分进入过模型步骤/认领 inbox 的轮次、空转完成、未完成轮次与 `canceled_inputs`；`crates/subagent/src/lifecycle/child.rs` 用它计算 `stopReason` 和取消输入计数 | **已实现（语义等价，API 形状按本树命名）** |

### 复核后仍成立的对齐

除上表外，主链路与旧文已点名的符号在 rc.2 对照下仍成立：事件日志与四态投影、常驻循环与 durable
inbox（followup/steer/inject、pre-step 前置拒绝、cancel `keepInbox`）、retry/attempt/stream 记账、
压缩事务与图片/工具结果裁剪、PTC `run_script` 的逐调用事件记录、子代理的容量槽/冷恢复/控制面/
树遍历/结构化结果、目标续跑 fence、团队任务板 CAS 与事务 journal、MCP 的 OAuth/
resources/prompts/变更刷新、provider fallback 与提示注入信任层。它们不是「逐行移植」，但语义与
可验证面已覆盖。

**复核状态**：上表中的 Agent 工厂、计划模式审核流、fork 后端和 consumed-work 投影均已补齐
（`consumed.rs` 与子代理 `stopReason` 已有调用点）；剩余两项不是待实现欠账：JS 工作流引擎的
DSH 脚本钩子契约按本树“工作流是文档、脚本是 PTC”的设计明确不做，DSH SDK 子代理后端随外部客户端
子代理整体移除。`team workflow` 文档已补嵌套步骤、步骤级 `maxParallel` 与嵌套板续跑，`run_script`
已补每脚本累计 64 个代理的上限。如果把 DSH 整个产品都算进来，差距更大且明确超出本树范围：
`connector`、`client/ui-*`、`document`、语音、`browser-use`/`computer-use` 全套 CUA、
`shared-texture` 等产品包本树都只有零散子集或没有对应实现。


## 2026-12-16 团队协同内核

不按 DSH 逐项对齐，先把自己内核的团队协同缺口补齐。

| 能力 | 承载符号 | 状态与边界 |
|---|---|---|
| 子代理模型侧实时控制 | `subagent/src/tool/control.rs` `SEND_NAME`/`INTERRUPT_NAME`、`runner.rs` `send_message`/`wake`/`interrupt`、`runtime/src/wiring` | 已实现四个控制工具：`list_agents`/`wait_agent`/`send_message`/`interrupt_agent`。`send_message` 在子日志排他锁内 fold+append `agent/inbox`（`steer`→next-step，`queue`→next-turn），运行中由 agent 的 step claim 或 `drain_queued`/`kick` 消费；另一进程持锁时，运行中的子代理改投 `<dataDir>/sessions/<child>.inbox` sidecar（`.inbox.lock` 串行化），由 `Agent::claim_batch` 在下一步/回合 drain 时复制成正式 `agent/inbox` 行并清空 sidecar；空闲 continuable 子代理等待日志锁后本地追加并起 wake 线程，结算写回父队列；已结束返回 `input_closed`。`interrupt_agent` 先撤销进程内 token，找不到写 `.cancel` marker。边界：外部后端子代理不参与本地 wake（其消息由后端自有协议管理） |
| 子代理状态判定 | `control.rs` `status_of` / `peek` | 已修复：按 `turn/start`、`turn/end`、`session/end` 折叠状态，不再被尾随的 `agent/status` 等记账行误导；运行中/空闲 continuable 子代理的可写判定与 wait 一致 |
| 团队运行中实时信箱 | `team/src/execution/worker.rs` `Call.mailbox`、`bridges/mod.rs` `SubagentWorkers`、`agent/src/loop/agent/step.rs` steering hook | 已实现：调度器把同一 `Mailbox` 克隆交给 runner，游标已越过启动前 drain；`SubagentWorkers` 每次下一次模型调用前增量 drain 新邮件，转成 `[team message from …]` steering 注入。边界：`CommandRunner` 不轮询，运行中消息留待下一次 dispatch；steering hook 从第二个模型步开始轮询（首次模型调用前的邮件仍由启动前 drain 投递） |
| 团队活动 worker 取消 | `team/src/execution/run.rs` `Plan::cancel_handle`、`Call.cancel`、`SubagentWorkers` watcher | 已实现合作式取消：`Plan` 把同一 `AtomicBool` 交给在飞 worker，`SubagentWorkers` 监听并撤销子代理 cancel token。边界：不杀任意外部进程，`CommandRunner` 不轮询；未启动 worker 仍按原逻辑拒绝并重开任务 |
| 子代理可选 fork 上下文 | `subagent/src/catalog/descriptor.rs` `Inherit`/`Descriptor.forked_from`、`subagent/src/lifecycle/fork.rs`、`runner.rs` `CallContext.inherit`、`tool/tool.rs` `inherit` | 已实现：默认 `fresh` 不变；`inherit:"fork"` 把父日志截至最后一条 `turn/end` 的已完成轮次白名单复制进子日志（不含进行中轮次、父控制行、父 `structured_output`、父 usage），父 `compaction/summary` 一并复制并把 `replaces` 区间映射到子日志 seq（没有可替换事件的摘要不复制），descriptor 记 `forkedFrom`/`forkedAtSeq`/`forkedEvents`；一次性快照，父后续新增不进入子；`resume` 拒绝改 `inherit`，外部后端 fail closed；`ChildRun.turns`/`text`/timing 只统计边界后的子代理事件，不把复制来的父回合计入。边界：`compaction/prune` 不复制，被父缩短过的旧工具结果在子日志按原始内容出现 |
| 团队动态任务认领 | `team/src/execution/worker.rs` `TaskBoard`、`Call.tasks`、`WorkerSpec.pull`、`run.rs` 计数收尾、`bridges/mod.rs` `SubagentWorkers` | 已实现：运行中 runner 可通过 `Call.tasks` 的 CAS 接口 `ready`/`try_claim`/`claim_next`/`complete`/`reopen` 认领并完成后续 ready 任务；`Report.tasks` 计入；未收尾的动态认领按 worker verdict 完成或重开，按 owner 隔离；`WorkerSpec.pull(true)` 让 `SubagentWorkers` 为每个后续认领任务各跑子代理，`h-agent team run --pull` 与 team 工具 `pull` 字段（顶层默认/成员覆盖）是该开关的用户入口；`CommandRunner` 对 `pull` fail closed。动态认领时新出现的写作用域重叠并入 `Report.scopes`。边界：默认仍预认领；认领不显式带 `leaseUntil` 时不会过期 |
| 团队板跨进程 CAS 与任务租约 | `team/src/board/board.rs`、`run.rs` `Plan::task_lease_ms`/心跳、`worker.rs` `TaskBoard`、`cli` `--lease-ms`、`bridges/mod.rs` `leaseMs` | 已实现：`board.json` 格式升到 v2，写入持 `<root>/board.lock` OS 文件锁与 `<root>/board.lease` 原子 create-new 跨主机租约（与 journal 共用 `board/lease.rs`）并在锁内重读磁盘做 CAS，读取重读磁盘快照，两个 Board 实例不再互相覆盖；`Task.leaseUntil`、`claim_with_lease`/`try_claim_with_lease`/`renew_leases`/`recover_expired_leases` 与 `recover_unleased_claims`（旧无租约认领的接管路径，启用租约的运行开跑前先自动回收并记 `lastError`/推进 revision）。`Plan.task_lease_ms(ms)` 在预认领和动态认领带租约，运行期心跳线程按 lease/3 续租，开跑前回收过期认领与无租约遗留认领并写入 `Report.problems`；心跳只改租约不改 revision；完成/重开清租约。CLI `--lease-ms <MS>` 与 team 工具 `leaseMs` 是用户入口。边界：默认无租约；跨共享文件系统要求 create-new/rename 原子且可见，崩溃遗留 `.lease` fail closed 需人工清理，不提供跨不可信网络共识 |
| 测试 | `crates/subagent/tests/fork.rs`、`crates/team/tests/board.rs`、`crates/team/tests/run.rs`、`crates/cli/src/collaboration/team_cmd.rs`、`runtime/src/bridges/mod.rs` tests | 已覆盖：fork 只复制已完成轮次、一次性快照、缺父日志拒绝、空父轮次、父 structured_output/usage 不泄漏、子回合/文本/timing 不含复制父回合、父压缩摘要复制及 replaces 映射；团队两个 Board 实例并发写不丢更新、独立 Board 并发认领只有一个赢家、租约过期回收/stale complete 拒绝/续租只碰指定 owner 且不动 revision、Plan 回收过期认领、长任务心跳防回收；动态认领/作用域告警、pull 与 leaseMs schema、CLI `--pull`/`--lease-ms` 解析 |

**产品默认值（已落地）**：`subagent.maxDepth` 默认 2、`subagent.maxActive` 默认 1、`team.maxParallel` 默认 4；显式设为 0 仍分别关闭 `subagent` 工具、退回子代理包默认（一次一个）、关闭 `team` 工具。非零默认值会写入序列化结果，显式 0 也会写出并原样读回，避免“关掉后在重新保存时变回默认”。同时把子代理/团队子执行器的注册表句柄改为 `Weak`（`Executor::new_weak`），避免工具注册表与子执行器互相持有形成环、在默认开启后让宿主和会话租约无法释放。本轮未新增事件类型、未改契约用例。


## 2026-12-19 四项通用能力收口

按“DSH 是逻辑行为基准，本树走通用路子”的口径补齐任何宿主都需要的通用能力；不照搬 DSH 产品包。

| 能力 | 承载符号 | 状态与边界 |
|---|---|---|
| 外部 Hook 生命周期 | `crates/agent/src/events/hooks.rs` `SessionStart`/`SubagentStart`/`SubagentStop` + `HookOutcome::Context`、`crates/runtime/src/wiring/external_hooks.rs`、`crates/subagent/src/runner/runner.rs`、`crates/agent/src/loop/agent/{lifecycle,step,turn}.rs` | 已实现：七个外部 Hook 事件全部 `active:true`；`SessionStart` 按 `turns` 空/非空区分 `startup`/`resume`，`SubagentStart`/`SubagentStop` 覆盖执行、续跑、唤醒与外部 ProcessBackend 子代理；`SessionStart`/`SubagentStart` 的 `additionalContext` 作为临时 `[hook context]` 注入下一次请求（不写会话日志），`SubagentStop` 仅观察；生命周期 fail-open。边界：插件 hooks 在这三个阶段 inert，只有外部 command hooks 生效 |
| 浏览器完整终端模拟 | `web/src/components/ide/TerminalPanel.tsx`、`web/src/state/workspace/pty.ts`、`@xterm/xterm` + `@xterm/addon-fit` | 已实现：真实布局下按需加载 xterm 完整 VT（颜色、光标/备用屏幕、TUI、鼠标选择、5000 行回滚），FitAddon 发送真实 `resize`，`PtyStore` 保留 256 KiB 原始输出用于重放并在清屏/重启时通知 reset；零尺寸/jsdom 或 chunk 加载失败回退轻量行缓冲。边界：无鼠标上报扩展协议开关 UI、无 sixel/图片协议 |
| 事件检查器服务端筛选与推送 | `GET /api/sessions/{id}/events` 的 `q`/`type`/`types`、`web/src/api/core/eventStream.ts`、`SessionInspector.tsx` | 已实现：`q` 大小写不敏感匹配原样事件（≤256 字符），`type` 精确匹配（≤128 字符），`before`/`after` 分页均支持筛选，响应带不受筛选影响的 `types` 候选；筛选短页/空页推进 `nextAfter` 到 `lastSeq`。前端用会话事件流 WebSocket 推送替代 2 秒轮询（复用 `SessionStream` 重连与游标），暂停时只累加“有新事件”徽标，恢复跟随时追平；搜索 220ms 防抖 |
| 真实 PTY 验收与门禁 | `crates/exec/tests/pty.rs`、全量 Rust/前端/脚本门禁 | 验收范围与结果见本轮提交说明；Windows 非控制台进程无法创建 ConPTY（`HRESULT 0x80070006`）时真实 PTY 需要桌面终端或 Linux 主机 |

## 2026-12-19 DSH 通用功能盘点后的 5 项收口

按“DSH 是逻辑行为基准，本树走通用路子”补齐执行层剩余 5 个通用缺口。不新增事件类型，事件类型清单不变；不照搬 DSH 产品包。

| 能力 | 承载符号 | 状态与边界 |
|---|---|---|
| 会话日志语义检查点 | `crates/agent/src/loop/agent/log.rs` `durability_checkpoint`；`step.rs` 的 `step` / `model-request` 边界；`tools.rs` 的 `tool-call` 边界 | 已实现：步开始、模型请求发出前、工具组执行前各强制 `sync`；失败 fail-closed——不发 provider 请求、不启动工具，并为整组调用写出 `tool_not_started` 错误结果保持 call/result 配对，回合以 error 收口。边界：检查点是日志落盘屏障，不是工作区文件 checkpoint；`sync` 失败后的诊断/收尾写入仍尽力而为 |
| Shell 可信环境标识 | `crates/exec/src/process/env.rs` `minimal_with` / `minimal_env_with`；`crates/tool/src/builtin/runtime/shell.rs` `TrustedEnv` / `with_trusted_env`；`crates/tool/src/builtin/mod.rs` 接线 | 已实现：本地 shell（含内置工具装配路径）使用最小环境变量集并注入 `H_AGENT_SHELL=1`、`H_AGENT_WORKSPACE`、非空 `H_AGENT_HOME`、非空 `H_AGENT_SESSION_ID`；子进程可信任这些变量识别自己处于 H-Agent 会话。边界：远端 shell 与未配置 `trusted_env` 的直接调用不注入 |
| 工具大输出预算可配置 + 头尾预览 | `crates/config/src/types.rs` `ToolsConfig`；`crates/tool/src/execution/executor.rs` `spill`；`crates/runtime/src/wiring/mod.rs` `WiredTools` | 已实现：`tools.spillBytes`（默认 32768，0 关闭）与 `tools.spillPreviewBytes`（默认 4096，0 用默认，上限 clamp 到阈值）；落盘后 inline 预览按头/尾各半预算截取且 Unicode 边界安全，中间标省略字节数，meta 带 `spillPath`/`spillBytes`/`spillPreviewBytes`；运行时装配、子代理与 worker 执行器都读配置。边界：文件仍完整写在 `<workspace>/.h-agent/spill/` |
| 非阻塞提问 `askTimed` | `crates/tool/src/execution/asker.rs` `AskOutcome` / `ask_timed`；`crates/tool/src/builtin/session/ask.rs` `waitMs`；`crates/cli/src/web/approvals.rs` `WebAsker`；`crates/session/src/history/fold/{approval,decode}.rs`；`crates/server/src/http/server/{session_state,writes}.rs`；`web/src/components/session/approvals/PendingQuestions.tsx` | 已实现：`ask_user_question` 可选 `waitMs`（≤600000ms），超时返回正常待答结果；timed 问题不自动超时拒绝、活过回合清理、不计入 `awaiting_approval`，协议列在 `pendingQuestions`，前端「待回答问题」卡片可回答/忽略；工具已返回后回答会以 `Answer to your earlier question: …` 新用户消息（`question-reply`）入 inbox 下一回合投递，仍在前台等待时由调用直接取走回答，不重复投递。边界：只实现 `Asker` 阻塞接口的宿主通过默认 `ask_timed` 退化为阻塞等待 |
| 会话标题刷新与重新生成 | `crates/agent/src/loop/agent/distill.rs` `TitleRefresh` / `regenerate_title`；`crates/session/src/history/meta.rs` `titled_revision`；`crates/cli/src/web/runner.rs`；`crates/server/src/http/server/writes.rs`；`POST /api/sessions/{id}/title`；`SessionHeader` 重新生成按钮 | 已实现：`session/titled` 带会话内单调 `revision`，折叠只接受更高 revision，旧行（无 revision）保持最后写入者生效并推进下限；`session.titleRefresh` 每回合用迄今全部人类提示词刷新标题，并发 CAS 防慢请求覆盖新标题；改过名的会话不写生成标题；Web 手动重新生成（无改名/有提示词）返回新标题，否则 409；无法生成/失败区分。边界：标题仍默认关闭（`session.titles`），每次刷新多一次模型调用 |

**验证**：新增区分性测试覆盖检查点（模型请求前 provider 无请求；工具前工具未启动且配对）、shell 可信环境、配置解析与头尾预览/关闭、`waitMs` 待答/超时/回退、timed 审批折叠与状态、标题 revision 与旧行兼容、前端待答卡片。

按“DSH 是逻辑行为基准，本树走通用路子”核对上游 `rc.2` 快照（2026-12-14）到最新 `master`（`9e7a0955`，2026-12-17；含 `rc.3`/`rc.4`）的差异。上游 360 个提交里大部分为注释缩短与产品壳调整；本树只收通用行为与可迁移的外围接入：

| 上游变化 | 归类与取舍 | 本树落点 |
|---|---|---|
| `context/progress-updates` 固定行为段 | **已实现**：带工具回合的 system prompt 开工前/检查点报 1–2 句进展；走本树 `progress` 工具，`context.progressUpdates` 可关；无工具回合不注入 | `crates/config` `ContextConfig::progress_updates`；`crates/cli/src/memory/memory_prompt.rs` `PROGRESS_RULE`；chat/web runner 接线；配置与 prompt 测试 |
| MCP 连接器从 Kimi Code / ZCode / Antigravity 导入（连同已有 Codex / Claude Code） | **已实现为通用导入器**：`h-agent mcp import [--from …] [--dry-run] [--json]`、`GET|POST /api/mcp/import`、设置页 MCP 面板“从其他工具导入”；只带名称/传输/命令/URL，不复制 env/header/token/OAuth；来源停用、项目作用域/`cwd`（本树 MCP 条目暂不建模 cwd）、非本机 executor/环境、`${...}` 模板、非法名称逐条 `blocked`/跳过，重名报告 | `crates/cli/src/market/mcp_import.rs`；`mcp_cmd.rs`；`crates/server/src/collaboration/control_route.rs`、`control.rs`、`http/server/sessions.rs`、`http/routes.rs`；`web/src/components/settings/McpImportPanel.tsx`、`CapabilityAdmin.tsx`、API 类型/i18n/CSS；Rust+前端测试与契约 |
| `exec-host-policy` 每会话允许执行主机、`list_host`/`change_host`、远端工作区文件夹、子代理继承 | **不照搬**：上游面向多机 exec-host 插件栈；本树远程能力是 CLI `--ssh` / `--ssh-fs` 单远端工作区，没有多主机切换模型 | 已有 SSH 工作区继续保留；不引入 per-session 主机策略与主机切换工具 |
| `user-questions` blocking deadline / `ASK_TIMED_OUT` / watch+hold | **已有等价语义**：上一批已实现 Host 审批/提问超时、交互取消 hold 与 `askTimed`/`waitMs` 非阻塞提问；参数名沿用本树 `waitMs`，不引入上游秒制 `timeout` 双口径 | `crates/tool/src/builtin/session/ask.rs`、`crates/cli/src/web/approvals.rs`、`pendingQuestions` 前端 |
| `im` Thread-as-Chat / `im/resolve-chat` / `sendMarkdown`+`publish` / 就地恢复编辑流 | **不复刻平台语义**：本树 IM 外围是协议无关的通用 webhook 回复桥，平台话题线程与 Markdown 适配属于具体适配器 | `crates/cli/src/periphery/im.rs` 保持通用桥接 |
| session fork 仅已存储事件截断、持久化继承共享前缀、移除 `origin` | **已一致/不适用**：本树 `session/log/fork.rs` 只在已落盘事件上截断，普通 fork header 本就没有 `origin`；JSONL 沿用复制前缀，不引入上游 persistence continuation 接口 | `crates/session/src/log/fork.rs` |
| Workflow/Ralph 移除；`session/page` 移除；Chat 预设只留 web 检索/抓取 | **不涉及**：本树无 Ralph 工具与 `session/page`；工作台预设本身就是按工具面配置 | — |
| CUA 默认启用、虚拟指针、审批 30 秒自动拒绝、电脑请求 blocking timeout | **部分已有**：电脑工具走统一审批超时/hold 与窗口级持久授权，不单独造 30 秒 CUA 特例；虚拟指针/投屏动画属产品 UI | `crates/cli/src/periphery/computer.rs` 等已有治理层 |
| CLI `--ssh` 连接进度、`tool-exec-host` 改名、plugin-manager 改版、team 徽标、models Off reasoning 值、telemetry 产品分析、Linux AppImage、rc.4 Bash 可选 `description` | **不照搬或已兼容**：Bash `description` 本树早已可选；其余属上游客户端/发行/分析产品面；本树已有 OpenTelemetry 遥测与设置页插件/市场 | `crates/tool/src/builtin/runtime/shell.rs`（已是 `required:["command"]`） |

**验证**：`context.progressUpdates` 配置解析+默认值与 prompt 开关测试；MCP 导入五种来源解析/阻塞/模板/TOML 错误不回显值测试；前端设置页导入面板单测；`cargo check`、前端 `typecheck` 与设置页测试通过。未迁移项如上表注明原因，不假装覆盖。
