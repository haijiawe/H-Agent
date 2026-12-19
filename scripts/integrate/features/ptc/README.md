# ptc — PTC 语句级脚本工具（`run_script`）

H-Agent 已经有 PTC 实现：配置里的 `ptc.enabled` 打开后注册 `run_script` 工具。模型一次调用提交一段 JavaScript，程序里的 `tools.fs_read({...})`、`tools.shell({...})` 等语句会顺序调用当前会话真实可用的工具，仍然走同一套策略、审批、输出预算和事件日志；不是绕过工具门的外挂。

- 源码：`crates/tool/src/ptc/`（引擎、`run_script` 适配器、后台作业）
- 装配：`crates/runtime/src/wiring/mod.rs` 的 `ptc.enabled` 分支
- 配置：`crates/config/src/types.rs` 的 `PtcConfig`

## 配置

默认：

```json
{
  "ptc": {
    "enabled": false,
    "root": false,
    "memoryMb": 64,
    "wallMs": 20000,
    "agents": false
  }
}
```

- `enabled`：是否注册 `run_script`；默认关闭。
- `root`：PTC 根模式；默认关闭，并要求 `enabled: true`。开启后模型只看到 `run_script`，其他允许的工具都在脚本内通过 `tools.<name>(args)` 调用；系统提示注入紧凑的 SDK 签名摘要，完整 schema 用脚本内置 `help("工具名")` 按需查。普通工具的直接调用会被拒绝。
- `memoryMb` / `wallMs`：单次脚本堆上限与墙钟上限；0 用默认值。
- `agents`：是否允许脚本内调用 `agent()` / `agents([...])` 启动子代理；默认也关闭，必须显式打开。

打开方式：

```bash
h-agent config set ptc.enabled true
# 可选：只暴露 run_script 的根模式（必须先 enabled）
h-agent config set ptc.root true
# 可选：允许脚本内启动子代理（会走 team 的 worker 路径）
h-agent config set ptc.agents true
```

内核模式（Rust）：

```rust
let mut cfg = h_agent_kernel::Config::default();
cfg.ptc.enabled = true;
// cfg.ptc.root = true; // 只暴露 run_script + 紧凑 SDK 摘要
// cfg.ptc.agents = true; // 需要时再开
```

## 模型看到的工具

`run_script` 的一个参数是 `script`。例如：

```javascript
const read = tools.fs_read({ path: "README.md" });
if (!read.ok) throw new Error(read.output);
const hit = tools.fs_grep({ pattern: "ptc", path: "." });
({ bytes: read.output.length, grep: hit.output });
```

- 返回值是最后表达式的值；超过 64 KiB 会截断并给出说明。
- 脚本内工具调用失败默认返回 `{ ok: false, output, code }`；`throwOnError: true` 改为抛异常。
- 支持 `phase(name, detail)` / `log(message, level)` 进度，`help(name)` 按需返回某个工具的完整 schema，支持 `runInBackground: true` 创建可轮询/取消的持久后台作业。
- 脚本不能递归调用 `run_script`；脚本内每个工具调用仍经过策略与审批。

## 边界

- 默认模式是**附加工具**：开启 `enabled` 后模型同时能看到普通工具和 `run_script`，适合把可批处理的工具调用收敛到一次模型回合。
- `root: true` 是**根注册表呈现**：`tools` 数组只有 `run_script`，直接调用其他工具返回 `root_ptc_tool_refused`；允许的工具仍在 registry 里，由脚本内 `tools.<name>(args)` 调用。它要求 `enabled: true`，且当前工作台不能把 `run_script` 过滤掉（例如 `chat` 工作台 `tools: []` 会构建失败并说明原因）。
- 根模式的系统提示只列每个工具的紧凑签名和一句话描述（不是全量 schema/文档），完整参数 schema 留在脚本运行时里由 `help(name)` 按需读取。