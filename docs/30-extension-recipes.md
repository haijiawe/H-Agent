# 30 二次开发的最小样例

> 面向要在这棵树里加东西的人。下面按改动成本列插件、内置工具、设置页三条路径，
> 每条都给出一个可运行的文件。

## 1. 加一个插件

样例：[`examples/plugins/hello/`](../examples/plugins/hello/README.md)。

它只有一个 `plugin.json` 和一个 Node 入口，工具名是 `greet`。复制目录，改
`plugin.json` 的 `name` 和 `entry`，再改 `callTool` 里的分支。

```text
node scripts/check-plugin-example.cjs
```

门禁会启动样例，走 `initialize` → `tools/list` → `tools/call` → `shutdown`，
并检查 stdout 的每一帧都是 JSON。插件不参与 Rust 构建，没有第二套编译产物。

三条规则：

- stdout 只放 JSON-RPC 帧，诊断走 stderr；
- 每个答复的 `id` 原样回送；
- 工具拒绝执行时返回 `{output, isError: true}`，不是 JSON-RPC error。

## 2. 加一个内置工具

样例：[`crates/tool/examples/echo_tool.rs`](../crates/tool/examples/echo_tool.rs)。

```text
cargo run -p agent-evolution-tool --example echo_tool
```

它实现 `Tool::spec` 与 `Tool::call`，注册进 `Registry`，然后直接调用一次。接进
宿主还要两步：

1. 在 `crates/tool/src/builtin/mod.rs` 注册；
2. 在 `crates/tool/src/safety/policy.rs` 点名允许/审批规则。

没被点名的工具会被兜底策略拒绝。写文件、起进程或问人的工具必须
`parallel_safe() == false`；只读工具才可以并行。

## 3. 加一个设置页面

样例：[`web/src/components/settings/DeveloperSection.tsx`](../web/src/components/settings/DeveloperSection.tsx)。

它给出页面内容需要的部分：导航、i18n、局部状态、CSS 和测试；`SectionShell`
外壳和稳定 id 在 `SettingsPage.tsx` 里。复制后按下面五步接进去：

1. 在 `SettingsPage.tsx` 的 `SECTION_LINKS` 加一项，并在渲染区加一个 `SectionShell`；
2. 给新节一个稳定 `id`，导航和 `aria-controls` 都从它生成；
3. 在 `i18n.ts` 加中文键，`i18n.en.ts` 按中文源串补英文；
4. 样式放 `web/src/styles/panels/settings-refresh.css`，颜色只用 Morrow token；
5. 加一个 `*.test.tsx`，至少钉住“未选中时不挂载子组件”和页面自己的状态。

验证：

```text
cd web
npm run typecheck
npx vitest run src/components/settings/DeveloperSection.test.tsx
```

## 4. 库级复用 runtime

要在另一个宿主里复用工具装配，用稳定门面：

```rust
let runtime = agent_evolution_runtime::Runtime::build(
    agent_evolution_runtime::RuntimeOptions::builder(
        cfg,
        provider,
        model,
        data_dir,
        workspace,
        "workspace-write",
    )
    .log(Some(log_path))
    .exec_sandbox(Some(sandbox))
    .build(),
)?;
let executor = runtime.executor();
let catalog = runtime.catalog();
```

`RuntimeOptions` 是 `BuildOptions` 的稳定别名；builder 的六个必填参数是 cfg、provider、
model、data dir、workspace 和 sandbox，其余字段用 setter 补。`Runtime` 持有 MCP 子进程与插件宿主，
drop 时关闭它们。还没迁移的调用方可以继续使用
`agent_evolution_runtime::wiring::{build, BuildOptions, WiredTools}`，或者用
`Runtime::as_wired` / `Runtime::into_wired` 拿到低层值。

如果宿主还要跑一轮对话，用 `Host`。它拥有 runtime 和 agent，保证 MCP 客户端与插件
宿主不会在第一次工具调用前被 drop：

```rust
let host = agent_evolution_runtime::Host::from_runtime(runtime, agent_options)?;
let (result, error) = host.run("总结这个目录");
```

`Host::from_options(runtime_options, agent_options)` 是“先建 runtime 再建 host”的快捷路径；
`host.agent()` 和 `host.runtime()` 仍可拿到两侧，方便取消、快照或诊断。插件 hooks 会安装在
调用方 hooks 之前，所以调用方不要再把 `runtime.hooks()` 自己复制进 options。
`Host::from_runtime` 会把空的 `tools` 填成 runtime 的执行器；如果空 `tools` 的语义是
“这一轮不提供任何工具”（例如无工具工作台），用 `Host::from_runtime_without_default_runner`。

不依赖 CLI 的可运行样例：

```text
cargo run -p agent-evolution-runtime --example headless_host -- --check
cargo run -p agent-evolution-runtime --example headless_host -- "回答这个问题"
```

`--check` 只构建 host，不发模型请求；真跑一轮需要先设置 `AGENT_EVOLUTION_MODEL`。
并发、关闭顺序、`into_parts()` 与“无工具”的精确边界见
[`31 Host 边界`](31-adr-host-boundary.md)。

### 让一次性命令复用常驻宿主

让一次性命令复用同一个常驻宿主，用 `daemon` 起停，用 `chat --daemon` 发轮次：

```text
agent-evolution daemon start --addr 127.0.0.1:8420 --workspace . --approve web
agent-evolution daemon status
agent-evolution chat --daemon auto "总结这个目录"
agent-evolution daemon stop
```

`web` 是常驻宿主；`daemon start` 启动它并在 `/healthz` 应答后写 `<dataDir>/daemon.json`，
`stop` 用 `POST /api/shutdown` 让它在在飞回合结束后退出。`chat --daemon` 不再构造本地 runtime，
而是打开宿主的 HTTP API，用 `<dataDir>/token` 鉴权，在宿主上建会话、发消息、轮询事件。日志和
会话锁都归宿主，CLI 进程不碰本地日志。`--approve=always` 会自动放行宿主的审批请求，`prompt`
在终端逐条问，`never` 让宿主拒绝需要审批的工具。

`session`、`config` 等不依赖活宿主的命令仍直接读同一个数据目录：宿主停了它们也应该能工作；
把它们改道只会让只读命令多一个失败点。跨 profile 时通过 `AGENT_EVOLUTION_HOME` 选不同的配置与
数据目录。

## 5. 给插件声明权限

`plugin.json` 的 `permissions` 是闭集：`read_prompt`、`read_tool`、`network`、
`filesystem`、`spawn`。空数组表示“只贡献工具，不读宿主数据”；写钩子却漏声明对应
读权限时，运行时会跳过该阶段并在 notes 里说明原因，而不是先给数据再报错。

```json
{
  "name": "redactor",
  "version": "1.0.0",
  "description": "redacts a secret before the model sees it",
  "runtime": "node",
  "entry": "index.js",
  "permissions": ["read_prompt", "read_tool"]
}
```

`network`、`filesystem`、`spawn` 目前是声明而不是内核授权：进程仍以操作者账户运行。
设置面板把它们显示出来，操作者在加载前决定是否接受；远程市场与签名不在这个仓库里。

## 共同门禁

```text
pwsh -File check.ps1
```

协议改动还要过 `node scripts/check-protocol.cjs`。它检查结构体成员、`Option` 的可选性、
基础类型族，以及 `code`/`status`/`decision`/`kind`/`attachment_kind` 的全部字符串常量。

`node scripts/check-quality.cjs` 是另一道预算：生产 Rust（`#[cfg(test)]` 之前）不允许
`unwrap()`、`todo!`、`unimplemented!` 或 `dbg!`；Web 源码不允许 `any` 类型逃逸、
`@ts-ignore`、`@ts-expect-error`、`@ts-nocheck` 或遗留的 `console.log`。`expect`、`panic`、
`allow`、`unsafe` 和 `eslint-disable` 有数量上限，新增会失败，降低后再把上限调低。
`node --test scripts/check-quality.test.cjs` 用四个夹具验证门禁本身。

## 相关

- [`31 Host 边界`](31-adr-host-boundary.md) — 库级宿主的生命周期与并发契约
- [`AGENTS.md`](../AGENTS.md) — 改任何文件前先读
- [`crates/README.md`](../crates/README.md) — 「我想做 X，去哪」
- [`crates/tool/README.md`](../crates/tool/README.md) — 工具边界与策略
- [`crates/plugin/PROTOCOL.md`](../crates/plugin/PROTOCOL.md) — 插件 JSON-RPC 契约
- [`web/src/components/README.md`](../web/src/components/README.md) — 组件功能域
