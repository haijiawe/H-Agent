# 决策与 ADR

这里放“为什么是现在这样”的决策、ADR 与伴随的设计记录。改它们之前先确认对应契约与测试是否要求另一件事。

| 文档 | 回答什么 |
| --- | --- |
| [08-rust-port.md](08-rust-port.md) | 为什么用 Rust、哪个 crate 拥有什么、选型的代价 |
| [09-platform-tier.md](09-platform-tier.md) | 平台层当时缺什么、每一部分用什么写的 |
| [11-adr-agent-hooks.md](11-adr-agent-hooks.md) | agent 钩子为什么只有两个重写缝与一个决策缝 |
| [14-adr-terminal.md](14-adr-terminal.md) | 终端为什么是行式命令通路而不是 shell 复用器 |
| [15-workbenches.md](15-workbenches.md) | 工作台能力包的形状、工具收窄与日志选择 |
| [16-chat-ui-port.md](16-chat-ui-port.md) | 从参考实现移植了哪些界面规则、没搬什么 |
| [17-morrow-shell-port.md](17-morrow-shell-port.md) | Morrow 视觉壳如何接入 H-Agent |
| [19-adr-remote-workspace.md](19-adr-remote-workspace.md) | `--ssh` 为什么只接受双方可写的共享树 |
| [20-adr-remote-filesystem.md](20-adr-remote-filesystem.md) | `--ssh-fs` 为什么把文件面与终端整体换成远端后端 |
| [22-adr-agent-pty.md](22-adr-agent-pty.md) | PTY 为什么是 `h-agent-exec` 的会话原语 |
| [24-adr-prompt-cache.md](24-adr-prompt-cache.md) | 前缀缓存为什么不变量治理、哪些明确不做 |
| [31-adr-host-boundary.md](31-adr-host-boundary.md) | Host 的拥有边界、并发/关闭与 hooks 顺序 |
| [32-adr-healthz-liveness.md](32-adr-healthz-liveness.md) | `/healthz` 匿名只回存活信息，带 token 才回版本与运行时长 |
| [33-adr-approval-deadline-hold.md](33-adr-approval-deadline-hold.md) | 审批/提问的截止时间归 Host，hold 取消定时器而不写事件 |
| [34-adr-skill-discovery-and-attachments.md](34-adr-skill-discovery-and-attachments.md) | `general` 的 `skill` 常驻、附件有界递归清单与加载结果里的技能目录 |
| [35-adr-eval-stats-and-recall-fusion.md](35-adr-eval-stats-and-recall-fusion.md) | eval 的 Wilson 区间、抖动单列与稳定率门禁；记忆召回的 RRF 融合与轻度新近加权 |
| [36-adr-data-chart-office-market-kinds.md](36-adr-data-chart-office-market-kinds.md) | `data_query` 与纯 Rust SVG/PNG `chart`、Office 图片/模板/备注/表格增强/原地编辑、market bundle 的 `kind` |
| [37-adr-release-panic-boundary.md](37-adr-release-panic-boundary.md) | release 为什么保留 `panic = "abort"`、`catch_unwind` 为何只是 unwind 构建的诊断兜底，以及不受信扩展为何必须进程外隔离 |
| [38-adr-plugin-import-transaction.md](38-adr-plugin-import-transaction.md) | 插件导入为什么需要持久事务日志、锁内重验、冲突保留与下次启动恢复 |
| [39-adr-native-ui-high-trust-confirmation.md](39-adr-native-ui-high-trust-confirmation.md) | 原生 UI 为什么默认拒绝、必须显式高信任确认才能导入/更新/启用 |