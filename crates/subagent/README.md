---
dir: crates/subagent
layer: L2
role: M5 U3 subagent runner — bounded-pool delegation with fresh child logs, durable identity, and fail-closed children
public:
  - Options
  - Runner
  - CallContext
  - Delivery / SendReceipt
  - control_tools / LIST_NAME / WAIT_NAME / SEND_NAME / INTERRUPT_NAME / CODE_WAIT_TIMEOUT / CODE_NO_CHILD / CODE_NOT_AUTHORIZED / CODE_BUSY
  - Canceller
  - Logger / NoopLogger
  - ChildRun
  - DEFAULT_MAX_ACTIVE / DEFAULT_MAX_DEPTH / DEFAULT_MAX_STEPS
  - spec / tool_schema / DelegateArgs
  - TOOL_NAME / CODE_FAILED / CODE_DEPTH_EXCEEDED / CODE_BAD_OUTPUT
  - structured_spec / STRUCTURED_OUTPUT_TOOL / CODE_TERMINATED
  - CatalogEntry / CATALOG_META / SUBAGENT_CATALOG_VERSION
  - Descriptor / Mode / Inherit / ToolFilter / SUBAGENT_DESCRIPTOR_VERSION
  - is_agent_name / join_agent_path / parent_agent_path / NameError / ROOT_AGENT_NAME
  - is_child_id / new_child_id / child_log_path / format_stamp
  - Backend / ProcessBackend / BackendRequest / BackendOutcome / BACKEND_PROTOCOL_VERSION / DEFAULT_BACKEND_TIMEOUT
  - Node / Diagnostic / descendants / render_tree / resolve_name
  - Timing / of_log / of_child
  - Caller / Verdict / check / ancestry / describe_ancestry
  - Code / from_kind / from_error / ERROR_CODES
  - admit / is_archived / DEFAULT_REASON / archive::payload
  - modules catalog / descriptor / list / names / backend / cancel_file / timing / authority / error_code / archive (fold + render + walk + project + adjudicate + spawn + cross-process interrupt markers + archived-session admission)
may_import:
  - h-agent-core
  - h-agent-session
  - h-agent-llm
  - h-agent-tool
  - h-agent-agent
  - serde
  - serde_json
must_not:
  - tokio or any async runtime
  - the parent conversation transcript by default (children see only their prompt; `inherit:"fork"` is an explicit one-time copy of the parent's completed turns)
  - an approver for children by default (Decision::Ask must fail closed; only an explicit host-injected child approver may answer, and the Web one posts into the parent's card)
  - editing an event log after append
gate: cargo test -p h-agent-subagent --offline
---

## 做什么

把 Go 的 `internal/subagent` 原样搬到 Rust。对外只暴露一个 `subagent` 工具：模型给它一段**自包含**的任务描述，它开一个全新的 child session（新 id、新 jsonl），用同一套 provider 跑一轮 agent，然后把 child 日志里**最后一条非空 `assistant/message`** 作为工具结果返回。

关键行为：

- child 日志在 `<data_dir>/sessions/<childID>.jsonl`，`session/start` 携带 `parent`、`depth`、`startedBy:"subagent"`，seq 从 1 连续递增。child 的 id 是**新铸造的**，绝不复用父日志的事件 id（W1 的 fork 陷阱只属于 `h-agent-session::fork`）。
- 并发：一个计数信号量，容量由 `Options::max_active` 决定（0 取默认 **1**，即 Go oracle 钉住的串行行为；对齐 DSH 的 8 就把它设大）。同时最多 N 个 child 在跑，其余排队；排队期间被取消会立刻醒来返回 `cancelled`，不占用 slot，也不创建日志。**与 DSH 的差别**：DSH 在超限时抛 `ACTIVATION_LIMIT_REACHED`，这里改为排队——本工具是同步的，模型已经要求了这份工作，排队比拒绝更诚实。
- 深度：`depth >= max_depth`（`max_depth=0` 视为 1）时工具**仍然注册**，但每次调用都返回 `Code="depth_exceeded"`、`Meta{depth,maxDepth}`，让模型读到原因。
- 取消：父会话用 `Canceller::cancel_all`，单个 `callId` 用 `Canceller::cancel_call`。child 写 `turn/end{cancelled}`；one-shot 再写终态 `session/end{aborted}`，continuable 保持日志打开可续跑。工具返回 `Code="cancelled"`，`meta` 带 `mode`/`resumable`/`sessionId`，正文说明任务未完成以及应续跑同一会话还是新建子代理。
- 参数：`prompt` 必填，`system`/`model`/`schema`/`continuable`/`label`/`resume`/`inherit`/`background` 可选，未知字段一律 `bad_args`；任何参数错误都在写日志之前被拒绝。`resume:<childId>` 让这次调用去续跑那个 continuable child（见下），此时 `schema` 不可再设（创建时已定）；`resume` 与 `background:true` 可以同时用，续跑这一轮在后台执行并立即返回已知的 `sessionId`。`inherit` 默认 `fresh`，只有显式 `fork` 才复制父会话历史（见下）；`resume` 时拒绝设置 `inherit`。`background:true` 异步启动一个 child：本地路径在工具调用返回前就同步建好 child 日志与 id；声明 `preallocates_child_id` 的后端（内置进程后端）也会在返回前预分配 child id、名字与 `subagentCatalog` 行，并由 worker 使用同一个 id，结果立即带 `sessionId`/`mode`/`resumable` 与 catalog，父代理无需等结算就能记录/定位它（不支持预分配的自定义后端沿用旧行为，快照为空）；结算稍后以父日志 `next-turn` inbox 消息到达（通知带同一个 `session:` 行；continuable child 还带 `subagent resume=<id>` 续跑提示）；后台路径与前台一样接受 `system`/`model` 覆盖，并按 `continuable` 选择模式（默认 one-shot，收尾写 `session/end`；要之后继续同一会话就传 `continuable:true`）；`schema`/`receipt` 同样生效：结算消息里携带 `Structured result: <json>`，若 child 带 `schema` 完成却没交回执，结算消息追加 `bad output` 说明（收尾正文不算回执）。
- **可选 fork 上下文**：`inherit:"fork"` 走本地进程内路径，在 child 自己的 `session/start` 与 `subagent/descriptor`（带 `forkedFrom`/`forkedAtSeq`/`forkedEvents`）之后，把父日志截至最后一条 `turn/end` 的已完成轮次白名单事件一次写入 child 日志：`turn/start`、`turn/end`、`user/message`、`assistant/message`、`tool/call`、`tool/result`、`compaction/summary`。进行中的父轮次、父 descriptor/session 头/收件箱/状态行、父 `structured_output` 调用与结果都不复制；`compaction/summary` 的 `replaces` 区间按复制后的子事件重映射到 child seq，没有可替换事件的摘要不复制；`assistant/message` 的 `usage` 去掉，避免把父用量算进 child。`forkedEvents` 记下复制的事件数，`ChildRun.turns`/`text`/`usage`/`structured` 与 timing 投影都只统计边界之后的 child 自己的事件，不把父轮次算成 child 干的活。快照是一次性的：fork 之后父日志新增内容不会进入 child。父日志不存在或没有父会话 id 时在起 child 前失败；进程外后端只有声明 `Backend::forks_parent_history() == true` 的才支持 fork——内置 `ProcessBackend` 会以 `inherit:"fork"` 把请求交给 `h-agent subagent worker`，由 worker 从共享数据目录读父日志复制快照；不声明的第三方后端仍 fail closed（报错说明该 backend 不支持 fork）。`compaction/prune` 不复制，被父缩短过的旧工具结果在 child 里按原始内容出现。`CallContext::inherit` 默认 `Inherit::Fresh`，直接调用 `Runner` 的宿主也可显式选择。
- 结构化结果：`schema`（或 `Options::structured_schema`）存在时，child 注册 `structured_output` 终结工具，必须靠调用它交回结果；调用即视为完成，其后任何工具调用都由“已终结”守卫拒绝（`Code="already_terminated"`）。父侧从 child 日志的 `tool/call.args` 取回该对象放进 `ChildRun::structured`；若 child 结束时从未调用 `structured_output`，工具结果以 `Code="bad_output"` 失败（不是成功）。
- **消费口径与 stopReason**：`ChildRun::apply_facts` 在 fork 边界之后用 `h_agent_agent::fold_consumed_work` 折叠 child 日志：最后一个轮次有模型步骤或认领过 inbox 输入记 `completed`，完整结束但没有任何产出记 `empty`，未完成或被取消记 `aborted`；取消/错误强制 `aborted`。取消且从未运行的 inbox 输入数量进入 `ChildRun::canceled_inputs`，工具结果 `meta` 写出 `stopReason`、`mode`、`resumable`，有取消输入时另写 `canceledInputs`；settlement 使用这个停止原因而不是硬编码 `completed`。`aborted`/`empty` 等未完成结算会明确写出“任务未完成”：continuable 提示用 `subagent resume=<id>` 继续同一会话（保留已完成的工作），one-shot 提示日志已关闭、如需继续工作就带上下文新建子代理。
- child 继承 policy/limits，默认**没有 approver**：需要 `Decision::Ask` 的工具直接以 `no_approver` 失败，不会挂起等待人工批准。宿主可显式注入 `Options::approver`：CLI 只在 `--approve=always` 下注入常驻自动批准器；Web 注入 `WebChildApprover`，它把请求写进**父会话**日志的 `approval/request`（`from:"subagent"`）并等待同一张浏览器审批卡；`prompt` 仍不继承。父执行器不再对 child 已批准的同一次调用二次询问。
- **编辑后自动 verify**：child 的 `AdaptedTool` 在 `fs_write`/`fs_edit`/`fs_apply_patch` 成功后读取父 `ToolRunner::auto_verify()`；只有 child 自己过滤后的工具表里仍有 `verify` 时才跑，descriptor 不允许 `verify` 就不会绕过过滤。折叠是 `h_agent_tool::Result::with_auto_verify`（门面 runner 与 team worker 用的是同一个），`is_edit_tool` 也在那里——child 只决定“何时跑”：验证输出附在编辑结果后，`meta.autoVerify` 记录 `ran/isError/code`；验证失败不改写编辑成功的事实，缺清单只记 `ran=false`。
- **搜索外壳（可选）**：`Options::search/core/catalog` 让 child 也走主 agent 的 `SearchingRunner`：只广告 `core` + `tool_search`，长尾 schema 搜索后才出现。目录由宿主用 `CatalogRender` 渲染，且必须基于 `ToolFilter` 过滤后的 specs；`catalog: None` 时宁可退回“全量 schema”，也不会藏掉工具却不给名字。嵌套 `subagent` 与结构化输出的 `structured_output` 固定留在 core；进程外后端不追加目录，因为它的工具面由 worker 自己决定。
- **持久身份（S1）**：child 起跑时，它自己的日志在 `session/start` 之后写一条 `subagent/descriptor`（`version:3`，`mode:"one-shot"`，`provider:"local"`），log-only、永不进模型历史、survive compaction。父日志一侧的 `subagent/catalog` **由父会话的 agent loop 写，不由本 crate 写**：`Runner` 只是从 `Options::parent_log`（只读）里 fold 已用的同名、用 `names::reserve` 分配一个 `agent-N`、把 `CatalogEntry` 放进 `ChildRun::catalog`，`tool.rs` 再把它塞进 `ToolResult.meta["subagentCatalog"]`，loop 看到这个 meta 才追加事件（同 `contextBlock` 的通道）。没有父日志（例如 team worker）就没有名字、没有 catalog 行——它的 transcript 属于 board，不属于某个 session。
- **冷恢复（S3）**：`continuable:true` 时 child 的 descriptor 写 `mode:"continuable"`，且**不写终态 `session/end`**——它的最后一个 `turn/end` 就是休息态。此后 `Runner::resume(childId, prompt, system, model)` 打开**同一个**子日志、追加一个新 turn，全程只靠 durable 日志、不依赖任何内存中的 activation，所以换一个进程也能续跑。one-shot child、已写 `session/end` 的 child、形态不是 child id 的字符串（`is_child_id`：≤64 字节、仅 ASCII 字母数字与 `-`、非 `.`/`..`）都在写任何事件之前被拒并说明原因。这就是 child 能跨重启活下来的原因：承载它的是日志，不是活着的进程。
- **实时控制（四个控制工具）**：`Runner::control_tools` 在父会话已知时注册 `list_agents`、`wait_agent`、`send_message`、`interrupt_agent`。控制工具按会话重新绑定：子代理不继承父会话那一份（那会越权操作兄弟/父的子树），只有还能继续委派（`depth < maxDepth`）且宿主原本就暴露了对应工具时，才拿到一份以**自己**为父会话的新控制工具。`list_agents` 只列直接子代（父日志 `subagent/catalog` 行 + 尚未入册但 `session/start.parent` 指向本会话的运行中 child），不展开孙辈，每行和 JSON 都带 `mode`、`terminal` 与 `resumable`（如 `turn/end: cancelled` 的 continuable 子代理标为可续跑）；视图读取是逐行流式折叠（`list_agents` 全量、`wait_agent` 按字节游标增量），计数与最后正文不再受尾部窗口大小影响，`send_message`/结算的 inbox fold 与 child facts 也不再先克隆整份事件数组。`wait_agent` 返回最后正文、`status`、`terminal`、`mode`、`resumable`，遇到非 `completed` 终结记录时附一行结算说明（继续同一会话或新建子代理）。`send_message` 用同一个 `Runner::send_message(child_id, text, Delivery)`：在子日志的排他锁内重新 fold inbox 并追加 `agent/inbox` 行（`steer`→`next-step`，`queue`→`next-turn`），避免与正在写的子代理交错；运行中的子代理在下一步前 claim steer，或在当前回合后由 `drain_queued`/`kick` 消费 queue；空闲的 continuable child 会起 detached 线程 `wake`，结算再写入父日志。已结束的子代理返回 `input_closed`；另一进程持锁时，运行中的子代理改走 `<dataDir>/sessions/<child>.inbox` sidecar（带 `.inbox.lock`），运行中的 `Agent` 在下一步/回合 drain 时复制成正式 `agent/inbox` 行，空闲 continuable 子代理等待日志锁后本地追加并 `wake`。`interrupt_agent` 先按子 id 撤销进程内 cancel token，找不到时写 `.cancel` marker 交给跨进程 watcher；对 idle/finished 如实报 `interrupted:false`。`CallContext::steering` 是给团队 worker 之类的调用方在每一步模型调用前注入内存 steering 的钩子。
- **多后端（G7）**：`Providers` 是具名注册表，`Options.backend_name` 选默认那一个；`config.json` 的 `subagent.providers[]` 让操作员把任意讲这套单行协议的程序注册成后端，`h-agent subagent worker` 只是默认的那一个。重名注册被拒（`Conflict`）——「哪份代码跑了我」不该取决于注册顺序。只支持本树自己的单行 JSONL 协议；ACP、Claude Code、Codex 等其他客户端的子代理后端已移除，配置写了会在装配时被跳过并留下说明。
- **进程外后端（S5）**：`Options::backend: Option<Arc<dyn Backend>>` 决定 child **在哪**跑。`None`（默认）就是上面这套进程内路径；`Some(ProcessBackend)` 则把 child 交给另一个进程——目前唯一实现是 `spawn` **我们自己的二进制**的 `h-agent subagent worker`，一行请求 JSON 进、一行响应 JSON 出（`BackendRequest`/`BackendOutcome`，`v=1`，op=`run`/`resume`，请求可选带 `childId`/`dataDir`/`parent`/`label`/`inherit`（`"fork"` 时 worker 从共享数据目录读父日志复制快照，`"fresh"` 或省略为默认），响应可选 `usage` 带上 worker 从自己 child 日志折叠的 token 用量，旧 worker 缺这些字段时仍可解析）。worker 在自己的进程里按请求的 `dataDir` 打开 child 日志、按 `childId` 使用父侧预分配 id、按 `mode` 决定是否保持 continuable，并让 `resume` 也能跨进程继续同一日志；父侧不写 child log，只预留 sibling 名与 catalog 行。它不调用任何 DSH/DS 服务，是一个真正独立的第二进程（自己的内存、崩溃域、环境）。选后端时**不写本地 child log**——那份 transcript 归 worker 所有；父侧仍照旧预留 sibling 名并回填 catalog 行，因为那是父日志的事。并发池与深度上限仍在这一侧生效，后端只决定合法的 child 跑在哪。嵌套 child 强制 `backend: None`（不自我递归）。

## 目录

`src/lib.rs` 仍是唯一模块清单；实现按“目录与身份、生命周期、执行、工具契约”分目录。`#[path]` 只改变文件位置，模块名仍是 `crate::subagent::runner`、`crate::subagent::tool` 这些平面路径。

| 目录 | 负责什么 |
| --- | --- |
| `src/catalog/` | 子代理目录、名字/路径、descriptor、树遍历和 interrupt 权限 |
| `src/lifecycle/` | child id 与日志路径、归档、续跑消息、选项、锁和取消 marker |
| `src/runner/` | `Runner`、进程内/进程外后端、provider 注册表、worktree 和 timing |
| `src/tool/` | `subagent` 工具 schema、结构化结果和错误码词表 |

新增文件先选目录，再在 `lib.rs` 里加 `#[path = "<dir>/<file>.rs"] pub mod <name>;`；模块名不要跟着目录改，`Runner`、`Options`、`run` 等公开面仍从 crate 根导出。

## 公开面

```rust
pub struct Options { /* provider, data_dir, workspace, model, system, tools,
   max_steps, depth, max_depth, max_active, parent_session_id, parent_log,
   clock, now, logger, policy, limits, canceller, structured_schema, backend */ }
pub struct Runner;                       // Arc<Runner> 才能取 tool()
impl Runner {
    pub fn new(Options) -> h_agent_core::Result<Self>;
    pub fn tool(self: &Arc<Self>) -> Arc<dyn h_agent_tool::Tool>;
    pub fn run(&self, &CallContext, prompt, system_override, model_override)
        -> h_agent_core::Result<ChildRun>;
    pub fn run_with_schema(&self, &CallContext, prompt, system, model, Option<Value>)
        -> h_agent_core::Result<ChildRun>;
    pub fn run_child(&self, &CallContext, prompt, system, model, Option<Value>,
                     Mode, Option<&str>) -> h_agent_core::Result<ChildRun>;
    pub fn resume(&self, child_id: &str, prompt, system_override, model_override)
        -> h_agent_core::Result<ChildRun>;
    pub fn send_message(self: &Arc<Self>, child_id: &str, text: &str, Delivery)
        -> h_agent_core::Result<SendReceipt>;
    pub fn wake(&self, child_id: &str) -> h_agent_core::Result<Option<ChildRun>>;
    pub fn interrupt(&self, child_id: &str) -> bool;
    pub fn control_tools(self: &Arc<Self>) -> Vec<Arc<dyn h_agent_tool::Tool>>;
    pub fn max_depth(&self) -> usize;
}
pub struct CallContext { cancel, parent_session_id, workspace, tool_filter,
                         persona, isolate, inherit: Inherit, steering: Option<SteeringHook> }
pub struct ChildRun { id, path, model, steps, turns, text, structured,
                       error, cancelled, name: Option<String>,
                       catalog: Option<serde_json::Value>, mode: Mode }
pub struct Canceller { /* ... */ }        // cancel_all / cancel_call
pub trait Logger { /* debug/info/warn/error，默认空实现 */ }
pub fn spec() -> h_agent_llm::ToolSpec;
pub fn tool_schema() -> serde_json::Value;
pub fn structured_spec(&serde_json::Value) -> h_agent_llm::ToolSpec;
pub const STRUCTURED_OUTPUT_TOOL: &str = "structured_output";
pub const CODE_TERMINATED: &str = "already_terminated";
pub const CODE_BAD_OUTPUT: &str = "bad_output";
```

`Runner::run` 是本 crate 唯一超出工具面的公开入口，给需要直接驱动 child 的宿主使用。`Runner::run_with_schema(ctx, prompt, system, model, Option<Value>)` 允许单次覆盖 schema；`Runner::run_child(..., Mode, Option<&str>)` 额外指定创建模式与 label（`OneShot` 收尾写 `session/end`，`Continuable` 保持打开可 `resume`）。`Runner::resume(child_id, prompt, system, model)` 对一个 continuable child 追加新 turn。空字符串 override 表示“沿用 Options 的值”（对齐 Go 的 `TrimSpace` 语义）。准备阶段失败返回 `Err`；child 已经开跑之后的失败写进 `ChildRun::error`，one-shot 的终态 `session/end` 仍然落盘。

## 依赖与边界

只依赖 `h-agent-core`（事件、id、错误）、`h-agent-session`（日志文件）、`h-agent-llm`（provider 契约）、`h-agent-tool`（registry/executor/policy/limits）、`h-agent-agent`（一轮 agent 循环）、`serde`/`serde_json`（参数与 schema）。全部是 L2 或以下；不引入日志框架、不引入 chrono、不引入时间/临时文件依赖。

与 Go 的差异（因为 Rust 侧的冻结契约不同，逐条记录）：

1. `h_agent_tool::Tool::call(Call)` 没有 `context.Context`；`h_agent_agent::ToolRunner::run` 只返回 `Result<ToolResult>`。因此取消通过 `Options::canceller: Canceller` 传递，每次调用铸造一个 `Cancel` 并按 `callId` 注册；Go 的 `ctx` 参数在 Rust 侧不存在。
2. `h_agent_agent` 没有 `agent.ToolSet{Registry,Policy,Approver,Limits}` 结构，只有 `Option<Arc<dyn ToolRunner>>`。因此 Options 保留 `tools` + `policy` + `limits` + `approver`：`approver` 默认 `None`，child 的 Executor 也默认 `None`；只有宿主显式注入时才不是空（CLI 的常驻授权、Web 的父卡转发器）。
3. Go 的 `Now func() time.Time` 改为 `now: Arc<dyn Fn() -> i64>`（epoch 毫秒）+ 本地 UTC 日历换算；id 形状仍为 `YYYYMMDD-HHMMSS-<8 hex>`。`clock` 单独保留给事件时间戳。
4. Go 的 `*slog.Logger` 改为本地 `Logger` trait + `NoopLogger` 默认实现（依赖预算里没有 log/tracing）。
5. Go 的 `New` 会对负数 depth/max-depth 报错；Rust 用 `usize`，零表示使用默认值，无法表达负数。

## 不要做

- 不要在 child 里默认复用父会话的 transcript、事件 id；child 默认只看得到自己的 prompt，只有父代理显式要求 `inherit:"fork"` 时才获得截至最后一条 `turn/end` 的一次性历史快照。approver 只在宿主显式注入时存在：CLI 的常驻授权，或 Web 写进父会话审批卡的转发器；不能把交互式终端直接带进 child。
- 不要在深度到顶时注销 `subagent` 工具；模型必须能读到 `depth_exceeded` 和 `Meta`。
- 不要用 async runtime 或 sleep 实现超时/取消；等待信号量用 Condvar 通知，取消在流边界轮询。
- 不要在库代码里对 I/O/解析结果 `unwrap()`；测试可以。
- **本校验器不支持完整 JSON Schema**：`structured_output` 的校验只覆盖 `type`/`required`/`properties`/`items` 与 object/array/string/number/integer/boolean（及 null），不处理 `$ref`、`oneOf`、`patternProperties`、数值范围等；不要在文档或调用方暗示它有通用 schema 能力。
- 不要编辑 `architecture.yaml`、根 `Cargo.toml` 或任何其它 crate；本 crate 的登记行由集成方添加：
  `h-agent-subagent: { layer: L2, ... }`。
