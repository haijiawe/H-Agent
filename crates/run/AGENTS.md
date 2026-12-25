# run/src 的放置规则

`run` 只拥有“一次后台运行整体处于什么状态”：运行记录、原子存储、单次运行文件锁与名称校验；不启动进程、不调度工作、不理解工作流步骤或会话日志。

- 实现都在 `lib.rs`；新增记录字段时同步 `RunRecord` 的序列化默认值、`README.md` 公开面与测试。
- 所有 `run.json` 读改写必须经 `<runId>/run.lock`（`save`、`save_with_guard`、`heartbeat`、`request_cancel`、`orphan*` 等已有入口）；不要在锁外直接写文件。
- 进程存活判断由调用方以闭包传入，保持本 crate 不接触进程 API。
- 进度细节（步骤输出、进程日志）留在任务板或日志里，不要塞进 `RunRecord.result`。