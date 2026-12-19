# 功能模块目录

这里一个文件夹就是一个可勾选的接入功能模块。安装器在启动时读取各目录的 `feature.json` 组装 `--list` 目录，并在 `kernel` 模式按所选模块追加 `crates` 依赖；`README.md` 说明该模块的提供内容与源码位置。

| 文件夹 | 功能 | 必选 |
| --- | --- | --- |
| `basic/` | 基础层：事件日志、模型 Provider 接口、回合循环 | 是 |
| `llm/` | 内置模型客户端 | 否 |
| `tools/` | 工具执行与 MCP（含 sidecar 跨工具配置导入） | 否 |
| `plugins/` | 外部插件与自定义工具（stdio JSON-RPC 插件、MCP、Rust 内核自定义 `Tool`） | 否 |
| `ptc/` | PTC 语句级脚本工具 `run_script`（默认关闭，`ptc.enabled` 开启；`ptc.root` 为只暴露 `run_script` 的根模式） | 否 |
| `sandbox/` | 真实进程沙箱 | 否 |
| `workbench/` | 工作台能力包与 `context.progressUpdates` 进度提示 | 否 |
| `approval/` | 审批与追问 | 否 |
| `hooks/` | 事件观察与钩子 | 否 |
| `store/` | 跨会话 SQLite FTS5 检索 | 否 |
| `multi-agent/` | 多智能体与长任务 | 否 |
| `periphery/` | 通用外围能力 | 否 |
| `sidecar-ui/` | 完整产品面（sidecar / Web UI） | 否 |

新增模块：建 `features/<id>/feature.json` 和 `README.md`，确保 `id` 与文件夹名一致；需要追加的 Rust 依赖写进 `crates` 数组（没有就留空数组）。安装器测试会检查每个目录都有 manifest 与说明，且目录列表与清单一致。