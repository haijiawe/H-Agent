---
dir: crates/session
layer: L2
role: session log store, projection, compaction, decision watching, and fork
public: [Store, StoreLock, Tail, visit_values, read_values_after, read_values_before, Options, Projection, Snapshot, SessionMeta, SessionLease, DecisionWatcher, Decision, ForkOptions, ForkResult, fork, CompactPlan, Summarizer, TruncatingSummarizer, plan_compaction, compact, compact_log, last_compacted_span, DEFAULT_KEEP_TURNS, DEFAULT_SUMMARY_BYTES, TurnTrace, TraceStage, TraceGap, StageCost, AttemptSummary]
may_import: [h-agent-core, h-agent-config, h-agent-net]
must_not: [h-agent-llm, h-agent-tool, h-agent-protocol, h-agent-server, h-agent-cli]
gate: make arch
---

# h-agent-session

## 做什么

`h-agent-session` 拥有会话日志这一唯一事实来源：`<dataDir>/sessions/<id>.jsonl`。
它负责按行追加事件、在打开时修复被中断写入留下的半行、按序回读、把日志折叠成
`Snapshot`、在日志增长时轮询审批决定、把完整轮次之前的前缀复制成一份新会话，以及
把最早一段完整历史替换成一条摘要记录。

日志是只追加的：本 crate 从不重写已有记录。遇到不认识的 `v`（事件格式版本）时，
`Store::open` 直接返回 `UnsupportedVersion`，不截断、不追加、不改动文件——宁可拒绝
一个未来版本，也不能把它当旧格式写坏。compaction 也一样只追加：`plan_compaction` 是
纯选择器，只决定哪一段序号可以被替换；`compact` 只向日志尾部追加一条
`compaction/summary` 事件，其 payload 用 `replaces: {from, to}` 声明它替身覆盖的范围。
原始事件一条不删，projection 读到该事件后清空消息、只显示摘要及其后的内容。

## 目录

| 目录 | 放什么 |
| --- | --- |
| `log/` | 唯一事实来源的写入侧：`store`、可重建分页索引 `index`、附件块 `blobs`、`fork`、压缩计划与追加 `compact`、坏尾修复 `repair`、跨进程会话租约 `lease` |
| `history/` | 从日志前缀导出的只读视图：`projection`、`view`、共享会话元数据折叠 `meta`、共享事件解码与独立轮次/审批/usage 投影 `fold`、统一分发与隔离的投影注册表 `registry`、审批跟踪 `decision` |

`src/lib.rs` 只放模块清单和 re-export；旧的平面模块名仍由 `lib.rs` 重导出，外部路径不变。

## 公开面

- `Store`：`open(path, Options)`, `append(&Event) -> Result<u64>`, `read_from(after_seq, f)`,
  `last_seq()`, `path()`, `sync()`, `close()`。`append` 补齐 `v/seq/ts/id` 并按
  `Options::sync_every` 落盘；并发追加只会得到连续序号。
- `Store::lock_exclusive()` / `Store::try_lock_exclusive()` / `StoreLock`：在 `locks/<name>.jsonl.lock` 的旁路文件上取跨进程
  排它锁，`append` 与 `open` 的修复/扫描都走同一把锁；同一进程内的不同句柄也
  会被它串行化。`try_lock_exclusive` 遇到别的进程持锁时立刻 `Conflict`，不等待。
  锁不会锁日志本身，读线程不受影响。
- `Tail::open(path)` / `read_after(offset) -> (Vec<Value>, next_offset)`：按字节偏移
  增量读取，只消费完整行；WebSocket 轮询用它避免每帧重读整份日志。
  `visit_values(path, f)` 逐条回放完整记录，`read_values_after` / `read_values_before`
  只保留调用方要的窗口；三者都会扫描到文件尾，未知 `v` 会拒绝整个文件。
- `log::index::EventLogIndex`：为分页读取保存一份**可重建**的已验证前缀：记录已验证到的字节偏移、
  首尾锚点、每条带 `seq` 记录的字节区间与全量事件类型。文件缩短或锚点不匹配时从零重建；
  追加只扫描新增尾部；未知版本仍按整份文件拒绝；`window(...)` 与全量 `visit_values`
  语义一致。缓存可随时丢弃，真相始终是日志文件本身。
- `Options { sync_every, no_fsync }`：`sync_every` 为 0 或 1 表示每次追加都 fsync。
- `SessionLease`：默认 `acquire(data_dir, session_id)` 在 `<data_dir>/leases/<id>.lease`
  上取 OS 文件锁并递增持久 epoch；`ensure_current()` 在每次写前复核 epoch，
  `release()` 在旧句柄仍存活时先放锁。跨机器共享同一 `data_dir` 时用
  `acquire_shared(data_dir, session_id, ttl)`（或 `acquire_configured` 读取
  `H_AGENT_SESSION_LEASE_MODE=shared` 与 `H_AGENT_SESSION_LEASE_TTL_MS`，默认 30000ms）：
  在 `<data_dir>/leases/<id>.shared/` 下以 `create_new` 写不可变编号 epoch 记录
  （owner token、`expires`、`state`），记录释放或过期后下一宿主创建下一编号；后台心跳每
  `ttl/3` 原子刷新 `expires`，`ensure_current()` 校验最高 epoch、owner、状态与未过期，
  `release()` 标记 released 并停心跳，旧宿主据此被 epoch 栅栏挡住。租约不是事件，日志仍是会话事实的唯一来源。
- `log::lease_rpc` 与 `SessionLease::acquire_rpc`：设置 `H_AGENT_SESSION_LEASE_MODE=rpc`
  与 `H_AGENT_SESSION_LEASE_URL`（可选 `H_AGENT_SESSION_LEASE_TOKEN`/`H_AGENT_SESSION_LEASE_CA_FILE`）后走 HTTP 协调器。协议是 `POST /lease/acquire|renew|verify|release` JSON；随附独立二进制 `h-agent-lease-coordinator [--bind host:port] [--advertise <url>] [--peers <url,...>] [--state-file <path>]`（默认 `127.0.0.1:8790`；未传 `--state-file` 时可读 `H_AGENT_SESSION_LEASE_STATE_FILE`）运行 `LeaseCoordinator` + `serve_lease_http`。协调器串行发放单调 epoch、TTL 过期与释放，客户端每 TTL/3 心跳续租，`ensure_current()` 调 `/lease/verify` 校验 owner/epoch/active/未过期并 fail closed；可配 bearer token（常量时间比较）。传 `--state-file` 时每次 acquire/renew/release 原子落盘 `{version:1,records:{...},term,votedFor,log,snapshotIndex,snapshotTerm,commitIndex,members,pendingMembers?}`，启动校验并恢复（含释放/过期墓碑以保持 epoch 单调），非法 session/epoch/版本/JSON/快照索引/成员/联合过渡配置拒绝启动；不传则为内存状态。传 `--peers` 启用 Raft 风格复制集群：节点先经 `POST /raft/prevote` 预投票（不提升 term，健康领导者或近期收到领导者心跳的跟随者拒绝，避免分区节点扰动任期）再正式拉票；节点选举领导者、复制日志并按多数派提交，跟随者转发客户端请求，失去多数派的节点拒绝读写；日志超过 32 条后按已提交状态本机压缩（保留快照索引与尾部日志），落后节点通过 `POST /raft/snapshot` 安装快照追赶（快照同时携带当前成员与进行中的联合配置）。成员变更通过 `POST /raft/membership`（`{"add":"<url>"}` 或 `{"remove":"<url>"}`，每次一个节点，最多 64 个，领导者不能移除自己，跟随者自动转发给领导者）走联合共识两阶段：先提交 `Membership{joint:true}`（后续提交/选举需同时满足旧配置与新配置各自多数派），提交后再提交最终 `Membership{joint:false}` 退出联合配置；若领导者在此期间换届，新领导者接管后自动补提最终配置。新节点用 `--join` 以非投票 joiner 启动（收到领导者复制前不竞选，转正后追平），成员配置随状态文件和快照持久化/安装；联合过渡期间 `/raft/status` 额外返回 `jointMembers`。每个节点使用独立 `--state-file`，配置 token 时全集群一致。边界：这是自研简化 Raft 风格实现，成员变更仍一次一个节点且未做自动重试/批量变更，无流水线复制、Leader Lease 或正式一致性证明，未做真实跨机网络联调；明文 HTTP 仅限回环/可信内网，需要 TLS 或 SSH 隧道。
- `history::registry::ProjectionRegistry`：把事件只分发一次给多个独立领域投影单元（`register`/`register_with`/`apply`/`get`/`get_mut`/`observed_seq`/`stats`/`reset`/`keys`）。每个 `Projection` 单元声明 `KEY`/`VERSION`，单个事件按单元记录的 `observedSeq` 跳过重复，某个单元出错只记录在 `ProjectionStats` 里并继续分发其他单元，`apply` 最后返回第一个错误；`TurnState`、`ApprovalProjection`、`UsageProjection`、`SessionMeta` 已按此接口接入，重复序号跳过前会通知单元（`on_duplicate`），因此 `SessionMeta.duplicates` 与独立折叠一致。
- `Projection` / `Snapshot`：`apply(&Event)` 与 `snapshot()`；未知事件类型计入
  `counters.skipped`，重复序号计入 `counters.duplicates`，已知类型的坏 payload 返回
  `Invalid`。`Snapshot` 可直接序列化为契约 JSON。`SessionMeta` 是 `Projection` 与
  运行时读模型共用的会话级元数据折叠（标题、模型、工作台、审批、沙箱、计划模式、
  工作区、结束状态、重复序号）；`resolve_title`/`title_from_text` 统一标题优先级与裁剪。
- - `TurnTrace::from_events(events, turn)`：单轮诊断时间线。按阶段给出已知耗时：`Queue`（inbox 插入到 `turn/start`）、`Model`（`llm/call` 到 `assistant/message`）、`Tool`（`tool/call` 到 `tool/result`，扣除与之重叠的审批等待）、`Approval`（请求到决定）、`Reclaim`（`turn/end reason=interrupted` 距该轮最后一条活动）、`Retry`（失败 `assistant/attempt` 的 `durationMs` 之和，作为模型等待内的重试成本单独展示）；`primary_wait` 取已知耗时最大的阶段。缺失半边事件、没有轮次边界或没有耗时字段时对应值为 `None` 并在 `gaps` 列出 `TraceGap`，不猜 0；报告只含阶段、毫秒、计数和 token 合计，不含消息正文、工具参数/输出或错误文本。类型：`TurnTrace`、`TraceStage`、`TraceGap`、`StageCost`、`AttemptSummary`。
- `DecisionWatcher`：`new(path)`, `poll(call_id) -> Result<Option<String>>`,
  `poll_full(call_id) -> Result<Option<Decision>>`,
  `poll_approval(approval_id) -> Result<Option<Decision>>`, `close()`。
  只读取上一次完整行之后的新字节；半行留到下次重读。Web 审批用
  `poll_approval` 按随机 approvalId 匹配，避免复用的 callId 命中旧决定。
- `ForkOptions` / `ForkResult` / `fork(&ForkOptions)`：默认切在最后一个 `turn/end`，
  也可指定 `at` 序号；子日志序号从 1 紧密排列、事件 ID 原样复制（§4.1 允许
  `session` 与 `seq` 两处包络变化）、payload 原样保留。
- `CompactPlan { from, to, reason }` / `plan_compaction(events, keep_turns)`：纯函数，
  返回“最早可被替换的完整区间”。它保证切点落在 `turn/end` 上、不拆开
  `tool/call` 与 `tool/result` 的配对、不重压已摘要过的范围，并保留最近
  `keep_turns` 个完整轮次（0 表示 `DEFAULT_KEEP_TURNS`）。无事可做时返回 `to == 0`
  的空计划，而不是错误；`keep_turns` 之外的输入损坏才返回 `ErrInvalidLog`。
- `Summarizer` / `TruncatingSummarizer { budget }`：把一段事件折叠成字符串。默认实现
  是确定性的、离线的：每个事件一行“序号 类型: 摘要”，按 UTF-8 边界裁剪到
  `budget` 字节（0 表示 `DEFAULT_SUMMARY_BYTES`），因此测试和 CLI 无需模型即可压缩。
- `compact(&Store, &CompactPlan, summary, now_ms)`：追加且只追加一条
  `compaction/summary`。计划非法、覆盖范围越界、与既有摘要重叠、摘要为空时一律
  拒绝，且不写任何字节；`now_ms` 为 `None` 时由 store 填入真实时间戳。
- `compact_log(&Store, &dyn Summarizer, keep_turns, min_events)`：读一次日志、低于
  `min_events` 就直接返回 `false`、按计划只把被覆盖的事件交给 summarizer、再追加。
  并发压缩把同一段抢先写掉时返回 `Ok(false)`（视为已完成），不当作错误。
- `last_compacted_span(&Store)`：从日志里读回最新一条摘要的 `replaces` 区间。

## 依赖与边界

只依赖 `h-agent-core`（事件包络、错误种类、ID、canonical JSON）和标准库；`h-agent-config`
是允许的同层依赖，目前不需要。不得导入 L2 以上的 crate，也不得知道 LLM、工具策略或
HTTP 的存在。所有文件 I/O 都限定在打开的那一份日志和 fork 目标文件内，不遍历目录、
不读取配置、不写日志之外的状态。

## 不要做

- 不要重写或压缩已有日志行，也不要在版本不匹配时“修复”文件。
- 不要在库代码里对 I/O 或解析结果使用 `unwrap()`/`expect()`。
- 不要引入 async 运行时、`anyhow`/`thiserror` 或新的第三方依赖。
- 不要把未知事件类型当作错误：未来事件是数据，跳过并计数即可。
- 不要在 `turn/end` 时清理 pending approval：黄金投影要求它保持 pending，直到
  `approval/decision` 显式关闭。
- 不要在摘要为空或计划切在轮次中间时写入：宁可本次不压缩，也不要留下无法回放的日志。
