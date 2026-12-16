# runtime/src 的放置规则

runtime 是“把下层能力装成一组工具”的装配层；它不拥有 CLI 参数，不打开会话日志，也不决定会话生命周期。

- `bridges/`：每一种外部能力（MCP、插件、子代理）一个桥接实现。桥只做协议适配和工具描述，不要在这里读配置或决定策略。
- `context_tools/`：把上下文的压缩、检索能力暴露成模型可调用的工具。
- `defaults/`：配置到循环默认值的唯一解析点（`[context]` 预算与提示缝、`[cache]` 策略与裁剪、`session://` 读取）。CLI 的 `contextwire`/`cachewire`/`sessionrefs` 只做 re-export；宿主通过 `AgentDefaults` 或 `Runtime::apply_agent_defaults` 获取同一结果，不要在别处再写一份。
- `wiring/`：`build` 与 `BuildOptions`/`WiredTools`。策略收窄（哪些工具可见）应集中在 `wiring`，不要散到各个桥里。`wiring/options.rs` 拥有 `BuildOptions` 与 `BuildOptionsBuilder`；新宿主用 builder，低层调用方仍可直接构造。
- `exec_sandbox.rs`：sandbox `Enforcer` 与 exec `Sandbox` 的唯一桥；别的模块不要各自复制这层适配。
- `host.rs`：把已装配的 `Runtime` 与一轮 `Agent` 绑成一个生命周期对象。`Host` 不解析参数、不打开日志、不选择 provider；它只保证 runtime、tool runner 和插件 hooks 活到这一轮结束。`from_runtime` 会填默认 runner；只有像 Web 无工具工作台这种“`None` 就是没有工具”的宿主才用 `from_runtime_without_default_runner`。
- `src/lib.rs`：模块清单和公开 re-export；保持 `Runtime`、`RuntimeOptions`、`Host`、`build`、`BuildOptions`、`WiredTools` 的公开路径稳定。

新增一个可接线能力时，先加桥，再在 `wiring` 里显式点名；缺省关闭，缺少工具是 discoverable，永远不会成功的工具不是。
