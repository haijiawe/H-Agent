---
dir: crates/run
layer: L2
role: durable run records shared by workflows and process jobs
public: [RunRecord, RunStatus, RunStore, RUN_FILE, DEFAULT_LEASE_MS, MAX_NAME_LEN, valid_name]
may_import: [h-agent-core]
must_not: [process spawning, model or session knowledge, scheduling policy]
gate: cargo test -p h-agent-run --offline
---

# h-agent-run

## 目录

| 目录 | 放什么 |
| --- | --- |
| `src/` | `lib.rs`：运行记录、原子存储、单次运行文件锁与名称校验 |

## 做什么

`h-agent-run` 拥有一件事：**一次后台运行整体处于什么状态**。它把运行记录原子写到
`<root>/<runId>/run.json`，回答运行名、种类、状态、起止时间、持有进程、租约、
持久取消请求与结果；一次运行的进度细节仍由其任务板或进程表负责。

记录写入统一经过 `<runId>/run.lock` 文件锁，心跳续租、取消请求和终态结算不会互相
覆盖；锁由打开的文件句柄持有，进程退出即释放。租约过期或持有进程消失的运行由调用方
标记为 `orphaned`，从不假装仍在运行。

## 公开面

- `RunRecord`：`id`、`kind`、`name`、`status`、`started_at`、`finished_at`、
  `owner_pid`、`error`、`lease_until`、`cancel_requested`、`result`；`settle`、
  `renew_lease`、`lease_expired`、`lease_expired_now`、`is_orphan_candidate`。
- `RunStatus`：`running` / `completed` / `incomplete` / `failed` / `cancelled` /
  `orphaned`，`as_str` 与 `is_terminal`。
- `RunStore`：`new`、`root`、`run_dir`、`record_path`、`save`、`save_with_guard`、
  `load`、`list`、`heartbeat`、`request_cancel`、`orphan`、`orphan_stale`、
  `reconcile_orphans`、`prune_terminal`、`prune_terminal_older_than`。
  `save_with_guard` 在锁内比较旧记录后再写，供恢复视图避免覆盖活着的 owner；
  `orphan_stale`/`reconcile_orphans` 在锁内按 owner 存活与租约统一结算孤儿；
  `prune_terminal` 只删除完成时间早于截止点的终态记录文件（运行中与无时间记录保留）。
- `valid_name` / `MAX_NAME_LEN`、常量 `RUN_FILE`、`DEFAULT_LEASE_MS`。

## 依赖与边界

只依赖 `h-agent-core`（错误、时间）与 `serde`/`serde_json`。进程存活由调用方以闭包传入，
本 crate 不启动或杀死进程，不调度工作，也不理解工作流步骤或会话日志。各功能仍保留自己冻结的清单格式（例如
`.h-agent/jobs/<id>.json`），但状态机与锁语义在这里统一。

## 不要做

- 不要把运行进度细节（步骤输出、进程日志）塞进 `RunRecord.result`；进度留在任务板或
  日志里，`result` 只放终态摘要。
- 不要在未持有 `<runId>/run.lock` 的情况下读改写 `run.json`；`save`/`heartbeat`/
  `request_cancel`/`orphan` 已串行化，直接写文件会重新引入覆盖竞态。
- 不要把未知运行状态猜成 `running`；读不懂的清单应由调用方显式判为孤儿或失败。