# 38 插件导入的持久事务日志与跨进程恢复（ADR）

**状态：已接受（2026-12-27）。**

评审项 I01 指出：`h-agent plugin import` 替换插件目录、技能/专家资产与 `config.json`
MCP 条目时，回滚只依赖进程内内存；进程在移动文件或写配置之间被杀掉会留下半提交状态；
预检与取得锁后的提交之间也可能被别的写者改动。本次把一次真实导入的提交过程落成磁盘
日志，使下一次真实导入能在导入锁内恢复半事务，并在锁内重验预检结果。

## 1. 决定

- **先取得导入锁再恢复，dry-run 不碰日志。** 真实 `plugin import` 在 `${data_dir}/.plugin-import.lock`
  内先调用 `recover_pending_import`，再准备源；`--dry-run` 仍严格只读，不取锁、不恢复。
- **阶段化日志。** 日志固定写到 `${data_dir}/.plugin-import-txn.json`（`version: 1`），
  记录插件名、时间戳、阶段（`Prepared` → `Committed`）、每个资产条目的旧/新指纹与
  staged/backup 路径，以及本次涉及的 MCP server 名称的 before/after 值与 before 首次出现索引。
  不记录无关 MCP server，避免回滚覆盖并发更新。
- **预检与提交分离，但提交前在锁内重验。** staging 前对目标插件/技能/专家资产记录 SHA-256
  指纹，对涉及的 MCP server 名称记录当前值；取得配置锁后再比较当前值，若被并发修改则清理
  staging 并拒绝提交，让用户重跑以保留新改动。
- **失败即回滚，启动即恢复。** 提交阶段任意一步失败（含配置写回失败）都会撤销配置锁后按
  日志逆序回滚资产与配置；若回滚本身失败则把两个错误合并返回。进程被杀留下的日志在下次
  真实导入时自动恢复：`Prepared` 回滚到旧状态，`Committed` 只清理 backup/staged/journal；
  成功后删除日志，清理失败且已提交时保留 `Committed` 日志并在报告 `warnings` 中明示。
- **保留用户更新，冲突显式暴露。** 恢复按指纹识别条目：目标仍是旧状态则无需动作，仍是新
  状态则回滚，既非旧也非新（恢复中断后被用户修改/新建）则保留目标与 backup、config 同名
  值被改则保留新值，均返回包含冲突路径的错误并保留日志，需操作者处理，绝不覆盖用户更新。
- **重复恢复幂等。** 恢复自身被中断后再次运行，对已回到旧状态、backup 已消失或仅剩 staged
  条目的情况均按当前指纹判定并继续完成；全部恢复后再次调用是无操作。

## 2. 兼容性与升级边界

- 该日志是 `h-agent-cli` 内部持久格式，只用于插件导入事务恢复，不是用户数据。旧版本
  不认识该文件会忽略它；升级到本版本不会迁移或改写已有插件资产，首次真实导入才会读取并
  清除残留日志。
- 日志版本不等于 `1` 或 JSON 损坏时拒绝自动恢复并保留文件，错误信息包含日志路径，避免
  猜测旧格式语义。后续若要改变日志结构，须先写兼容性决策并提供显式升级/拒绝路径。
- `.json.lock` 配置写锁与导入锁的持有顺序固定为“导入锁 → 配置锁”；配置写入失败会
  清理临时文件，不留下无法重试的残片。

## 3. 回归

- `pluginimport::tests::interrupted_commit_is_recovered_without_losing_unrelated_config_updates`
- `pluginimport::tests::recovery_preserves_user_changes_and_keeps_journal_for_operator`
- `pluginimport::tests::recovery_resumes_idempotently_after_being_interrupted_mid_rollback`
- `pluginimport::tests::lock_in_revalidation_rejects_concurrent_target_and_mcp_updates`
- `pluginimport::tests::concurrent_same_name_imports_are_serialized_and_leave_one_consistent_install`
- 原有 `force_replacement_rolls_back_when_config_patch_fails` 与只读 dry-run 测试继续通过。