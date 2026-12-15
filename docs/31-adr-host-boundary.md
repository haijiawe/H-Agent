# 31 Host 的使用边界（ADR-0010）

**状态：已接受（2026-12-13）。**

这篇回答一个问题：一个不读 `crates/cli` 的宿主，应该把 `Host` 当成什么、不该当成什么。
`Host` 是 runtime 与 agent 的组合门面，不是 CLI 的替代品，也不是 daemon。

## 1. 决定

| 问题 | 决定 | 原因 |
| --- | --- | --- |
| `Host` 拥有什么 | 一个 `Runtime` 和一个 `Agent` | 工具句柄、MCP 客户端、插件宿主与 loop 必须同生共死；分开持有已经造成过“第一次工具调用前 runtime 被 drop”的实际缺陷 |
| 字段 drop 顺序 | `agent` 先，`runtime` 后 | 任何还活着的工具句柄都不能晚于服务它的 MCP/插件宿主退出 |
| 空 `tools` 的含义 | 默认由 `Host::from_runtime` 填成 runtime runner；要表达“这一轮没有工具”必须用 `from_runtime_without_default_runner` | `None` 在两种宿主里含义相反；一个隐式默认会让无工具工作台静默多出 `batch` |
| hooks 顺序 | 插件 hooks 先，调用方 hooks 后 | 这是 CLI 的实际顺序；调用方不应再复制 `runtime.hooks()` |
| 并发 | 一个 `Host` 同一时间只跑一轮；调用方负责串行 | `Agent` 的常驻状态、审批和日志顺序都以“一轮一个所有者”为前提；`Host` 不提供并发调度 |
| 会话与租约 | 由宿主适配器负责 | `Host` 不打开 session log，也不抢 `SessionLease`；这些都是 CLI/Web 的职责 |
| provider、model、sandbox | 由宿主适配器决定 | `Host` 只接收已经构造好的 `Provider`、`RuntimeOptions` 和 `Agent::Options`；它不解析配置、不读 keychain、不探测远端 |
| 观测与关闭 | `agent()`/`runtime()` 可借用；`close()` 或 drop 关闭；`into_parts()` 把两个生命周期交还调用方 | 借用是只读的；`into_parts()` 之后顺序责任转移给调用方 |

`Host` 不是：

- 不是 CLI 的参数解析器；
- 不是会话存储或租约管理器；
- 不是 provider 注册表；
- 不是后台 daemon；跨进程常驻是独立进程与协议的问题，不是给 `Host` 加一个线程。

## 2. 最小可运行路径

不依赖 CLI 的样例在
[`crates/runtime/examples/headless_host.rs`](../crates/runtime/examples/headless_host.rs)：

```text
cargo run -p agent-evolution-runtime --example headless_host -- --check
cargo run -p agent-evolution-runtime --example headless_host -- "回答这个问题"
```

它按下面的顺序装配，任何一步失败都应在自己的适配器里给出可操作错误：

1. 读取 config，构造 `Provider`；
2. 用 `RuntimeOptions::builder(cfg, provider, model, data_dir, workspace, sandbox)` 建 runtime；
3. 打开 session log，构造 `Agent::Options`；
4. 用 `Host::from_runtime(runtime, agent_options)` 把两者绑在一起；
5. 调 `host.run(prompt)`，`result` 和 `error` 同时看；
6. 退出前让 `Host` drop，或显式 `host.close()`。

需要先看 catalog 再写 system prompt 的宿主，可以先 `Runtime::build`、读
`runtime.catalog()`，再把 runtime 交给 `Host::from_runtime`。需要自定义 runner 的宿主
保留自己的 `options.tools`，不要用 `from_runtime` 的空值填充。

`from_runtime` 填进去的那个 runner 就是 CLI 用的那个，三件事都在里面：

- `auto_verify`：`cfg.verify.after_edit` 为真、registry 里又有 `verify` 时，改完文件会跑一次
  `verify`。结果挂在 `[auto verify]` 下、`meta.autoVerify` 记 `ran/isError/code`；工作区没有
  `.agent-evolution/environment.json` 时报 `ran:false, reason:"no environment manifest"`，不会把
  “没跑”写成“跑过”。什么时候跑（这轮开了、调用是编辑、编辑没失败）由 `ExecutorRunner` 决定；
  折叠本身是 `agent_evolution_tool::Result::with_auto_verify`，因为门面、子代理、team worker
  三个 runner 都要用同一份——它们此前各有一份拷贝，已经漂了（一份把 verify 的 `truncated`
  传上去，一份没传）。
- `search: true` 工作台的形状：只广告 `core` + `tool_search`，长尾按需加载。
- 配套的提示词半边：`runtime.as_wired().system(base)` 给出“包正文 + 原生工具目录 + 你的 base”。
  包正文里写着“目录会附上”，所以这两个半边要一起用，否则提示词在指一个不存在的东西。

这套东西原先只在 `cli/chat/chat/turn.rs` 里，用一个只有 CLI 见过的 `ToolRunnerAdapter` 实现。
宿主走门面拿到的 runner 因此既没有 `auto_verify`，也没有 search 形状，而 CLI 一切正常——同一份
config，两种行为，差别只在宿主那一侧出现。现在 CLI 也改成 `runtime.runner()`，适配器已删除，
`crates/runtime/src/wiring/tests.rs` 用测试钉住三件事（改文件后 `[auto verify]`、无清单时如实报没跑、
`core + tool_search` 形状）。

### 看见一轮，和改一轮

`Host::run` 返回的是结果，不是过程。宿主需要过程（画 spinner、算用量、把回合镜像到别处）时用
`Dispatch`：日志每追加一行就通知一次，监听器拿到借来的 `EventView`，不能写日志也不能否决；一个
监听器 panic 只把自己记进 `problems`，后面的照跑。这是**观察**。

要真改动就走 `Hooks`：`pre-step` 换消息表，`request` 换请求，`request-error` 要一次重试，
`pre-tool` 拒一次调用（`HookOutcome::DenyTool`，模型读到的是钩子自己的 code 与 message），
`post-tool` 换结果。这是**改写**，每一次改写都落一行 `hook/rewrite`，所以“谁动了这个请求”是
可查的，而不是靠猜。`pre-tool` 不能改写参数：模型发出去的参数已经进日志了。

两套类型都在门面上（`Dispatch`/`EventView`/`Listener`/`Problem`、`Hook`/`HookCall`/`HookOutcome`/
`Hooks`，以及构造替换消息用的 `Message`/`Role`），`crates/kernel/tests/host_skeleton.rs` 三条测试分别
钉住：宿主看着回合跑完（顺序 turn/start → tool/call → tool/result → turn/end，且一个 panic 的监听器
拖不住别人）、`pre-tool` 拒掉一次读且模型读到钩子的原话、`pre-step` 注入的字确实进了 provider 的请求。

## 3. 不承诺的部分

- **不保证并发安全。** `Host` 没有内部 turn 队列；两个线程同时 `run` 是调用方的错误，
  不是 `Host` 会替你串行化的事情。
- **不保证跨进程复用。** 关掉进程，MCP 连接和插件宿主就结束；要跨命令复用，走
  `agent-evolution daemon start`，再用 `chat --daemon` 连它。`Host` 本身不负责 daemon 的
  生命周期，`agent-evolution daemon start/stop/status` 才是那层。
- **不替你决定权限。** `Host` 会使用传入的 `exec_sandbox` 与 approver；`None` 就是
  “没有约束/没有人”，不是“自动安全”。
- **不把 `into_parts()` 当普通拆分。** 拆开后 runtime 先 drop 会让 agent 持有失效工具句柄；
  这是调用方重新承担的契约，不是 `Host` 的推荐用法。
- **不给工具就是没有工具。** 用 `from_runtime_without_default_runner` 且 `tools` 为空时，
  模型若仍发出 `tool_call`，这一轮以 `ErrorKind::Refused`（`tool_unavailable`，
  “no tools are configured for this session”）结束，不写 `tool/result`。拒绝，而不是一条
  看起来答过、其实没跑的结果——两条都在 `crates/kernel/tests/host_skeleton.rs` 里钉着。

## 4. 协议壳：为什么没有 ACP

2026-12-13 的决定：不把 ACP、SDK 或第二种 stdin/stdout Agent 协议塞进内核。当前对外的
协议入口只有两类，另有第三类由调用方自己组：

| 入口 | 它是什么 | 谁拥有 |
| --- | --- | --- |
| `Host` | 库级门面：一轮、一个 runtime、一个 agent | 库宿主 |
| `agent-evolution daemon` + HTTP/WS | 跨进程常驻宿主 | CLI/server |
| Tauri、脚本、第三方的 ACP 壳 | 调用 `Host` 或现有 HTTP API 的适配器 | 树外代码 |

理由：ACP 在 [09-platform-tier.md](09-platform-tier.md) §6 与
[13-handover.md](13-handover.md) 的「非目标」里已经明确排除；把它加进内核会同时带来
第二套会话身份、第二套取消语义和第二个 provider 配置面。内核已经提供了 `Host` 和
`/api/*` 两个稳定接缝，一个 ACP 适配器应当是一个独立 crate/进程，解析协议、翻译成
`Host` 调用，而不是让 `crates/agent` 认识 ACP。

这条边界不是“永远不做协议”：要做时，先有真实调用方与一条一致性用例，再在新 crate
里实现；`crates/core`、`crates/session`、`crates/agent` 不出现 ACP 类型。

## 5. 验证

- `crates/runtime/src/host.rs` 的 `host_owns_the_runtime_for_the_whole_turn` 证明一轮内
  runtime 与 agent 同生共死。
- `headless_host --check` 证明不依赖 CLI 的装配路径能建立 host 并看到工具目录。
- `cargo test -p agent-evolution-runtime --lib --offline` 与 `pwsh -File check.ps1` 是合并门禁；
  后者还覆盖 Web 的常驻宿主路径。
