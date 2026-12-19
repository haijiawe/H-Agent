# scripts/integrate — 其他项目接入 H-Agent 的安装向导

给目标项目按功能选择安装 H-Agent 内核或 sidecar。入口是 `install-agent.mjs`，配套技能文档在 `skills/h-agent-install/SKILL.md`，接入说明见 `docs/guides/33-integrating-kernel.md`。

## 目录

| 路径 | 负责什么 |
| --- | --- |
| `install-agent.mjs` | 读取功能目录、向用户提问/解析参数、写入 Cargo 依赖与接入骨架 |
| `install-agent.test.mjs` | 安装器单测（功能解析、幂等、dry-run、连接器、模块目录校验） |
| `features/` | 一个可勾选功能一个文件夹；每个文件夹有 `feature.json` 与 `README.md` |

`features/<id>/feature.json` 是安装器唯一的功能清单来源：`id` 必须等于文件夹名，`order` 控制展示顺序，`required` 标记必选，`crates` 是 `kernel` 模式要追加的依赖，`label` 与 `description` 用于提问和文档。新增功能时新建文件夹即可，不要回到脚本里写死数组。