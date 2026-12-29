---
dir: crates/team
layer: L2
role: parallel workers over a shared task board with a per-worker mailbox
public: [Board, NewTask, Task, TaskPatch, Status, Problem, ProblemKind, ScopeWarning, Message, Drain, Mailbox, Plan, Report, TaskCounts, WorkerReport, WorkerSpec, WorkerResult, WorkerRunner, Call, TaskBoard, RecordingRunner, CommandRunner, run, valid_name, MAX_NAME_LEN, BOARD_FILE, BOARD_VERSION, INBOX_DIR, WORKERS_DIR, DEFAULT_MAX_PARALLEL, Journal, Entry, JournalRead, LeadTxn, JOURNAL_DIR, TeamTaskGraphError, TeamTaskGraphViolation, validate_tasks, validate_board, validate_plan, RunRecord, RunStatus, RunStore, RUN_FILE, DEFAULT_LEASE_MS, Workflow, Step, StepWhen, FailurePolicy, StepReport, Skipped, WorkflowReport, run_workflow, run_workflow_with_cancel, WORKFLOW_VERSION, MAX_PARALLEL, MAX_RETRIES, MAX_TIMEOUT_MS, MAX_STEPS, MAX_WORKFLOW_DEPTH, Claim, ClaimSubmission, Evidence, IndependentReview, OutcomeReview, OutcomeStatus, RecordKind, RejectReason, RejectedRecord, ReviewedClaim, ValueSupport]
may_import: [h-agent-core, h-agent-exec, h-agent-run]
must_not:
  - write session events or open a session log for writing
  - depend on an LLM, a provider, a network client or an async runtime
  - hold a lock, a permit or a thread across the end of `run`
  - treat a write-scope warning as a lock
gate: cargo test -p h-agent-team --offline
---

# h-agent-team

## 做什么

一个 `subagent` 调用只能串行地委托**一件**自足的事。专家团队是另一种形状的工作：几个 worker 同时跑，它们不能抢同一件任务，要能互相留话，最后调用方要拿到**一份**确定的报告而不是 N 份交错的日志。本 crate 就是这三件事：

- **任务板** `<root>/board.json`（格式 v2）。每次状态迁移（`claim`/`complete`/`fail`/`reopen`/`edit`/`set_dependencies`/`reassign`）都要求调用方带上 `expected_revision`，不匹配就是 `conflict`。比较并交换（CAS）才是重点：两个 worker 认领同一件任务，是本 crate 存在的理由，而单靠一把锁只会让后到的认领覆盖先到的。每次写入先对 `<root>/board.lock` 打开句柄并获取操作系统级互斥文件锁（进程退出即释放，残留文件本身不代表持锁），再以原子 create-if-absent 获取 `<root>/board.lease` 跨主机租约（共享文件系统须保证 create-new 原子），在锁内重读磁盘 `board.json` 再做 CAS 与临时文件替换，所以同一台机器上的多个进程及共享同一文件系统的合作主机不会互相覆盖；崩溃主机遗留的 `.lease` 不自动抢占，下一次写入等待 10 秒后带路径与 owner 元数据 fail closed，需操作者清理。读方法每次重读磁盘快照，过期读由 revision 在写时拦截。v1（无租约字段）仍可读，下一次写入按 v2 落盘；高于 v2 的版本拒绝。
- **任务租约与回收**：`Board::claim_with_lease`/`try_claim_with_lease` 给认领加 `leaseUntil`；每次认领递增 `Task.attempts` 并清空旧的 `lastError`，失败由 `Board::fail(id, expected, reason)` 记下原因并重开；任务可带 `maxAttempts` 预算，用尽后进入 `Status::Failed`，自动认领拒绝它直到显式 `reopen`（revision 仍受 CAS 保护），`recover_expired_leases` 过期回收同样记 `lastError` 并在预算用尽时落 `Failed`；`recover_expired_leases(now)` 把过期 `in_progress` 收回 `pending` 并推进 revision，使旧 owner 的完成/重开因 conflict 被拒；`recover_unleased_claims()` 单独把没有 `leaseUntil` 的 `in_progress` 认领收回 `pending`（清空 owner、推进 revision、记 `lastError`，尝试预算用尽落 `Failed`），供启用租约的新一轮接管旧运行器留下的认领；`renew_leases(owners, lease_ms)` 只延长指定 owner 的活动租约，是心跳不是状态迁移，不动 revision。`Plan::task_lease_ms(ms)`（`lease_ms()`/`task_lease_ms` 可查）让调度器在预认领和 `TaskBoard` 动态认领时带租约，运行期间按 `lease/3` 间隔起心跳线程续租，开跑前先回收过期租约与无租约遗留认领并把每一条写进 `Report.problems`。默认无租约、过期与无租约认领不自动回收。用户入口是 `h-agent team run --lease-ms <MS>` 与 team 工具 `leaseMs`。
- **邮箱** `<root>/inbox/<worker>.jsonl`，只追加，每行一条 JSON 消息，按 worker 各有一个游标。worker 没在跑也有邮箱，所以"先发消息、稍后启动"是正常的，不是特例。调度器在启动前 drain 一次交给 `Call.mail`，并把同一个 `Mailbox` 克隆放进 `Call.mailbox`；能轮询的 runner 在运行中继续 `drain` 只会看到启动后新到的消息。`CommandRunner` 不轮询，运行中到达的消息留在 inbox，下一次 dispatch 才投递。
- **调度** `run(&Plan, &Board, &dyn WorkerRunner) -> Report`：`std::thread` 作用域线程（没有 async 运行时，没有线程池 crate），在飞数量有上界（`max_parallel`，默认 4），每个 worker 有自己的转录文件 `<root>/workers/<name>.jsonl`，最后按名字排序的确定性报告。
- **运行中动态认领**：`Call.tasks: Option<TaskBoard>` 把同一个 CAS 任务板交给正在跑的 runner。`TaskBoard::ready`/`try_claim`/`claim_next`/`complete`/`reopen` 都走任务板本身；`WorkerSpec::pull(true)` 允许 runner 在完成起始任务后继续 `claim_next()`，`SubagentWorkers` 会为每个认领到的任务各跑一个子代理并 `complete`；某个动态认领的任务失败时会显式 `reopen` 它并把失败记入 `tasks.failed`，不会把已经成功的起始任务一起翻成失败/重开，起始任务的输出仍保留在报告里。`h-agent team run --pull` 和 team 工具的 `pull` 字段（顶层默认，成员可覆盖）把这个开关接到用户入口。认领/完成/失败计数并进 `Report.tasks`；动态认领时新出现的写作用域重叠也记进 `Report.scopes`；runner 返回时仍开着的动态认领按同一 verdict 收尾（成功完成、失败重开），按 worker 名字隔离，不会把别的 worker 的认领关掉。默认 `pull=false`，原有预认领的确定性顺序不变。

三件东西分开的原因：任务板不关心谁在跑，邮箱不关心任务板，调度不关心模型。`WorkerRunner` 是唯一的接缝，因此并发上界、CAS、邮箱投递都能在没有 provider、没有网络、没有 token 预算的情况下被断言。

**提交前的依赖校验、以及 per-Lead 的操作顺序，是另外两件正交的事。** `task_graph` 在 plan 落盘之前就拒绝三类依赖缺陷——missing（被依赖的任务不在板上）、duplicate（同一 blocker 列了两次）、cycle（含自依赖）——并且每个错误都点名**两个**任务：missing 点名依赖方与被依赖方，duplicate 点名重复的两个，cycle 点名环上相邻的两个。board 自己的 `board_problems` 是**事后**报告，不是提交前的拒绝；`task_graph` 才是。`journal` 给每个 Lead 一个 `<root>/journal/<lead>.jsonl` 追加文件，记录该 Lead 的操作在**哪个顺序**发生，`seq` 每个 Lead 从 1 递增；每次 `transact` 先拿进程内 per-Lead mutex，再拿 `<root>/journal/<lead>.lock` 操作系统文件锁，再以原子 create-if-absent（`O_CREAT|O_EXCL` / `FILE_CREATE`）创建 `<root>/journal/<lead>.lease` 互斥租约，所以在同机进程和共享同一文件系统的主机之间都会在锁内重读最高 `seq`，不会撞号或交错写入；`entries`/`read`/`last_seq` 不加锁、不创建也不等待租约，直接读只追加文件并把未写完的尾行报告为 `torn_tail`，因此只读检查不会被写者或遗留租约阻塞。

**CAS 防并发写，journal 定顺序，两者不互替。** CAS 决定两个并发写谁赢（旧的 `expected_revision` 被拒），它不关心同一 Lead 的先后；journal 不给任何写排他，只把同一个 Lead 的多次操作按调用顺序编号落盘，它对两个 worker 抢同一任务是沉默的。用 journal 代替 CAS，会让两个 worker 互相覆盖认领；用 CAS 代替 journal，则会让同一 Lead 的后续操作被重排到前面——两次写都"成功"，记录却错了。

**`<root>/workers/<name>.jsonl` 不是会话日志。** 法则 1 是"一个日志只有一个写者"：会话事件只能由 `h-agent-session` 的 `Store` 追加，本 crate 一个字节都不写。worker 转录是**团队文件**——路径里没有会话 id，`h-agent-session` 从不打开它，也没有任何事件投影到它上面；它每个 worker 一个文件、由那个 worker 的线程独占写，所以"一个日志一个写者"对它同样成立，只是"日志"指的不是会话日志。把团队转录塞进 `sessions/` 会同时破坏两件事：会话日志的读者会看到不认识的记录，而本 crate 会以为自己被允许写事件。

## 目录

`src/lib.rs` 保留模块清单、公开 re-export 和名字长度约束；实现按“共享状态、调度执行”分目录。

| 目录 | 负责什么 |
| --- | --- |
| `src/board/` | 任务板 CAS、mailbox、Lead journal、任务图预检和只读投影 |
| `src/execution/` | `run` 调度器、并发上界、worker 规格、runner 接缝、后台运行记录 `run_store` 与成果复核 `review` |

`task_graph.rs` 使用 snake_case 文件名，`lib.rs` 用 `#[path = "board/task_graph.rs"]` 指向它，模块名是 `task_graph`。

## 公开面

`view::project(root) -> View` 把 board 与 journal 折成一份只读投影：任务按 id 排序（同一块板两次读必须是同样的字节），每任务带 `waiting_on`（未完成的阻塞者）、`missing`（阻塞者根本不在板上）与 `is_ready()`；`Counts` 给三态计数；`leads` 给每个 Lead 的条目数。`View::render()` 是稳定文本，`h-agent team view <board>` 直接打印它。

- 任务板：`Board`（`open`/`add_task`/`task`/`tasks`/`revision`/`claim`/`claim_with_lease`/`try_claim`/`try_claim_with_lease`/`renew_leases`/`recover_expired_leases`/`recover_unleased_claims`/`complete`/`fail`/`reopen`/`edit`/`set_dependencies`/`reassign`/`ready`/`in_progress`/`warned_scopes`/`board_problems`），`NewTask`、`TaskPatch`、`Task`（含可选 `lease_until`、`attempts`、`last_error`、`max_attempts`）、`Status`（`pending`/`in_progress`/`completed`/`failed`）、`Problem`/`ProblemKind`（`dangling_dependency`/`self_dependency`/`dependency_cycle`）、`ScopeWarning`，常量 `BOARD_FILE`、`BOARD_VERSION`（2）。
- 邮箱：`Mailbox`（`open`/`send`/`drain`/`drain_from`/`path`），`Message { from, to, text, ts }`，`Drain { messages, cursor, skipped, torn_tail }`，常量 `INBOX_DIR`。
- 调度：`run`、`Plan`（`worker`/`member`/`max_parallel`/`mailbox`/`task_lease_ms`/`lease_ms`/`parallelism`/`with_cancel`）、`WorkerSpec`（`new`/`task`/`pull`/`timeout_ms`/`validate`）、`Report { tasks, workers, scopes, problems }`、`TaskCounts { claimed, completed, failed }`、`WorkerReport { name, ok, exit, note, text }`（`text` 为裁剪后的 worker 文本输出，空则省略），常量 `WORKERS_DIR`、`DEFAULT_MAX_PARALLEL`。
- runner 接缝：`trait WorkerRunner`、`Call`（`spec`/`task`/`root`/`transcript`/`mail`/`mailbox`/`cancel`/`tasks`）、`TaskBoard`（`board`/`ready`/`try_claim`/`claim_next`/`complete`/`complete_at`/`reopen`）、`WorkerResult`（`ok`/`failed`/`exit`/`text`）。`Call.cancel` 是 `Plan::cancel_handle` 的同一标志：能停止在飞工作的 runner 应轮询它；不能的仍在 worker 边界生效。`Call.tasks` 在 `run` 调度中总是 `Some`，在 `WorkerAgents` 等没有任务板的调用里是 `None`。随包两个实现：`RecordingRunner`（测试替身，用计数器测量真实并发重叠）与 `CommandRunner`（经 `h-agent-exec` 起一个进程，提示词走 stdin，不轮询实时邮箱、取消标志或动态认领；`pull=true` 时明确拒绝）。
- 成果复核：`OutcomeReview::assemble(task, revision, &[ClaimSubmission], &[IndependentReview])` 只收当前任务当前 revision 的提交与复核；同 key 同值按**去重后的证据摘要**计数（两个 worker 引用同一 digest 只算一份证据，状态为 `SingleSource` 而不是 `Corroborated`），冲突值按不同证据数严格领先才 `Decided`、平手 `Unresolved` 不选赢家；旧 revision 记录进 `rejected`（`StaleRevision`），未来 revision 为 `FutureRevision`，复核者也是该 key 的生产者则为 `SelfReview`，不能覆盖新版结果。类型：`Evidence`、`Claim`、`ClaimSubmission`、`IndependentReview`、`OutcomeReview`、`ReviewedClaim`、`ValueSupport`、`OutcomeStatus`、`RejectedRecord`、`RecordKind`、`RejectReason`。
- 工作流：`Workflow::parse`/`check`/`levels`、`run_workflow` 逐层调度并把已完成步骤视为 resume；文档可声明 `maxParallel`（1..=64）把单层并发上限压到不超过调度器配置，步骤可声明嵌套 `steps`（步骤级 `maxParallel` 限制该嵌套工作流并发，嵌套板位于 `<root>/nested/<id>` 并独立续跑，最深 8 层、总步骤数仍受 64 上限约束），步骤还可声明 `retries`（0..=8）在失败后只重试该步骤，报告用 `attempts` 记录实际尝试次数，也可声明 `when`（默认 `success`，`always` 允许在更早层级失败后仍执行清理/报告步骤且其 `needs` 只作排序不阻塞），还可声明 `timeoutMs`（1..=86400000，只约束该步骤每次尝试：到期翻该 worker 自己的取消令牌，迟到结果也判超时，不影响同层兄弟）与 `onFailure`（默认 `fail` 停止后续；`continue` 让无关的后续步骤继续跑，依赖失败步骤的步骤仍在 `skipped` 里说明原因）；`StepReport.output` 保留 worker 返回的文本（嵌套步骤为子报告 JSON）；`run_workflow_with_cancel` 接受共享取消令牌，已开始层级把令牌交给 `Plan::with_cancel` 与在飞 worker（嵌套运行同样继承），未开始层级在 `skipped` 中说明被取消。
- 后台运行记录：`RunStore`（`new`/`root`/`save`/`save_with_guard`/`load`/`list`/`orphan`/`orphan_stale`/`reconcile_orphans`/`prune_terminal`/`prune_terminal_older_than`/`heartbeat`/`request_cancel`/`record_path`/`run_dir`）在 `<root>/<runId>/run.json` 原子保存 `RunRecord { id, kind, name, status, startedAt, finishedAt, ownerPid, error, leaseUntil, cancelRequested, result }`；`RunStatus` 为 `running`/`completed`/`incomplete`/`failed`/`cancelled`/`orphaned`，`settle` 一次性写终态、清空租约并保存结果，`renew_lease`/`heartbeat` 延长运行中记录的租约，`lease_expired` 按时间判断过期，`request_cancel` 给运行中记录持久化取消请求（其他进程可由心跳观察到），`orphan` 把遗留的 `running` 记录标成 `orphaned`（只改一次）。同一个 `<runId>/run.lock` 文件锁串行化该记录的写入，避免心跳与取消请求互相覆盖；锁由句柄持有，进程退出即释放。它只回答“整个运行怎么样了”，任务板或进程表仍是运行内进度的真相；工作流运行（前台与后台）已使用该布局并由后台独立心跳线程续租、读取取消请求，旧 `job.json` 仍可兼容读取。
- 名字校验：`valid_name`、`MAX_NAME_LEN`。名字会变成文件名，所以这是安全边界而不是格式偏好：`..`、分隔符、盘符、Windows 设备名一律拒绝，不静默清洗（清洗会让两个不同的 plan 撞进同一个邮箱）。
- 依赖校验：`validate_tasks`（`&[Task]`）、`validate_board`（`&Board`）、`validate_plan`（`&Plan`，会打开 plan 根下的 board）。错误枚举 `TeamTaskGraphError`（`Missing`/`Duplicate`/`Cycle`）带 `violation()`/`dependent()`/`dependency()`/`tasks()`/`message()`，分类枚举 `TeamTaskGraphViolation`（`missing`/`duplicate`/`cycle`）。每个错误都带两个任务 id；`validate_plan` 把图缺陷映射成 `ErrorKind::Invalid`。
- journal：`Journal`（`open`/`record`/`transact`/`entries`/`read`/`last_seq`/`path`），`Entry { lead, seq, op, detail, ts }`，`JournalRead { entries, skipped, torn_tail }`，事务体 `LeadTxn`（`record`/`next_seq`），常量 `JOURNAL_DIR`。`transact` 在同一个 Lead 的进程内锁、`<lead>.lock` 文件锁与 `<lead>.lease` 租约内缓冲条目，`Ok` 才一次 `write_all` 落盘，`Err` 则整笔丢弃。`entries`/`read`/`last_seq` 无锁读取，不创建或等待写者租约；并发追加期间可能看到未提交的尾行，由 `JournalRead.torn_tail` 如实报告。租约文件正常释放时删除；持有者崩溃留下的过期 `.lease` 不会被抢占，下一个写事务等待 10 秒后带路径与 owner 元数据报错，需要操作者清理，这是 fail closed 而不是假装仲裁成功。

## 依赖与边界

只依赖 `h-agent-core`（`Error`/`ErrorKind`/`Result`）与 `h-agent-exec`（`Command`/`Pipe`）。**故意不依赖 `h-agent-session`，也不依赖 `h-agent-subagent`**：

- 不依赖 `h-agent-session`：任务板和邮箱是普通文件（临时文件 + rename，或一行一次追加），不是事件流。依赖会话存储会把"要有日志权限"当成"能开一个团队"的前提，而一个没有会话的进程（一个测试、一个批处理工具）也应该能开团队。
- 不依赖 `h-agent-subagent`：`h-agent-subagent` 是**串行**的——容量一，一次一个子进程——那是它"委托一件自足任务"的职责决定的。团队要的是"在飞 N 个"，把它接进来只会得到"串行的 N 倍"。真正该复用的是它的思想（有界并发、失败即失败的记录、不写会话日志），不是它的代码。

不写事件、不调模型、不读时钟以外的环境、不起自己的线程池。`run` 里起的每个线程都在 `std::thread::scope` 内被 join；任何一条失败路径（认领被拒、runner 返回 `Err`、runner panic、转录写失败）都变成报告里的一个字段，而不是让团队挂住或用 `Err` 丢掉已经跑完的结果。`CommandRunner` 的子进程通过 `h-agent-exec` 启动：没有 shell，提示词走 stdin 而不是命令行（提示词任意大、任意含引号，argv 上限与 shell 转义是两个不值得有的问题）。

## 不要做

- **不要在这里跑模型。** `WorkerRunner` 是接缝，模型支持的 runner 属于调用方（lead 的接线工作）。本 crate 只提供 trait、一个测试替身和一个起进程的实现；`CommandRunner` 是"今天就能用"的诚实退路，不是最终形态。
- **不要把写作用域警告变成锁。** 两个 worker 动相邻文件经常没问题、有时是故意的（一个写测试、一个写实现）。因为一条警告就拒绝认领，会教会所有调用方忽略警告，那么真正要紧的那一次就没人读了。所以它只出现在报告里。
- **不要用 `warned_scopes` 当"并发安全"的证明。** 它是前缀比较的**提示**：`crates/team/src` 与 `crates/team/src/board/board.rs` 会命中，`src/a` 与 `src/ab` 不会（按路径分量比较，不是字符串前缀）；非 Windows 上大小写敏感，Windows 上不敏感。它读不懂真正的文件、也不做任何解析。
- **不要把没有共享文件系统的主机当成一个任务板。** 它靠"临时文件 + rename"原子替换、操作系统级 `board.lock` 文件锁与跨主机 `<root>/board.lease` 原子 create-new 租约，对同一台机器上的多个进程及共享同一文件系统且保证 create-new/rename 原子与可见性的合作主机成立（租约回收需要至少一个进程带 `task_lease_ms` 运行或显式调用回收）；不提供跨不可信网络的共识，崩溃遗留的 `board.lease` 不自动抢占、等待 10 秒后 fail closed 并需人工清理。锁由打开的文件句柄持有，进程退出或崩溃后由操作系统释放。
- **不要把 journal 当锁，也不要拿它当状态源。** journal 只回答"某个 Lead 的操作按什么顺序发生"，它不阻止并发写、也不是任务当前状态的真相（真相在 board）。`seq` 的唯一性由 `<lead>.lock` 与 `<lead>.lease` 仲裁到同机进程及共享文件系统上合作的主机（文件系统必须保证 create-new 原子与可见性）；它不提供跨不可信网络的共识、不做租约抢占，也不替任务板做 CAS。
- **不要以为认领只发生在 worker 线程里。** 分配好的任务仍由 `run` 在起线程**之前**按名字顺序替整个 roster 预认领，然后才并发跑；否则同一份 plan 每次会给不同的 worker 拿到那件任务，团队结果就依赖线程调度了。只有显式 `pull(true)` 且 runner 自己调用 `Call.tasks.claim_next()` 的 worker 才会在运行中额外认领，仍走 `Board` 的 CAS；同一件 ready 任务在两个 worker 之间仍然只有一个能成功。CAS 的竞态在它该被测的地方测——`Board::claim` 与 `TaskBoard::claim_next`。
- **不要以为空 roster 是成功。** `Report::ok()` 对"一个 worker 都没跑"返回 `false`：没发生的事不能被读成做完了。
- **不要指望 `Report::problems` 做结构化判断。** 它是给人读的、已排序去重的字符串；要分支就读 `Board::board_problems()` 的 `Problem`。
- **没有做的**：认领冲突的自动退避/重试（CAS 会拒绝，`conflict` 出现在报告里或由 `claim_next` 跳过继续找下一个 ready 任务；`maxAttempts` 只约束失败重开的次数）；租约只在显式开启时生效，默认关闭；以及任何形式的预算、计费或速率限制。实时投递和取消是**合作式**的：本 crate 只把共享 `Mailbox`、`Call.cancel` 与 `Call.tasks` 交给 runner，`SubagentWorkers` 已接入（运行中把新邮件作为 steer 注入下一次模型调用、在取消标志翻转时撤销子代理 token、`pull=true` 时把后续 ready 任务逐个跑成子代理并完成/重开），`CommandRunner` 仍只在启动前投递、不中断已起进程，也不支持动态认领。`Report::scopes` 先取预认领完成后的快照，再合并运行中动态认领期间 `warned_scopes` 观察到的新重叠，按任务对排序去重；它仍然只是告警，不是锁。
