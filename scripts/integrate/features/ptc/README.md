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
    "memoryMb": 64,
    "wallMs": 20000,
    "agents": false
  }
}
```

- `enabled`：是否注册 `run_script`；默认关闭。
- `memoryMb` / `wallMs`：单次脚本堆上限与墙钟上限；0 用默认值。
- `agents`：是否允许脚本内调用 `agent()` / `agents([...])` 启动子代理；默认也关闭，必须显式打开。

打开方式：

```bash
h-agent config set ptc.enabled true
# 可选：允许脚本内启动子代理（会走 team 的 worker 路径）
h-agent config set ptc.agents true
```

内核模式（Rust）：

```rust
let mut cfg = h_agent_kernel::Config::default();
cfg.ptc.enabled = true;
// cfg.ptc.agents = true; // 需要时再开
```

## 模型看到的工具

`run_script` 的一个参数是 `script`。例如：

```javascript
const read = tools.fs_read({ path: "README.md" });
if (!read.ok) throw new Error(read.output);
const hit = tools.fs_grep({ pattern: "ptc", path: "." });
return { bytes: read.output.length, grep: hit.output };
```

- 返回值是最后表达式的值；超过 64 KiB 会截断并给出说明。
- 脚本内工具调用失败默认返回 `{ ok: false, output, code }`；`throwOnError: true` 改为抛异常。
- 支持 `phase(name, detail)` / `log(message, level)` 进度，支持 `runInBackground: true` 创建可轮询/取消的持久后台作业。
- 脚本不能递归调用 `run_script`；脚本内每个工具调用仍经过策略与审批。

## 边界

当前实现是**附加工具**：开启后模型同时能看到普通工具和 `run_script`，适合把可批处理的工具调用收敛到一次模型回合。它不是“只暴露 `run_script`、隐藏其他工具”的根注册表模式；如果宿主需要后者，应在呈现层自行收窄工具表。