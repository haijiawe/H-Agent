# 把 H-Agent 内核接入别的项目

这篇文档回答两件事：

1. 其他项目怎么按需接入 H-Agent 的 agent 内核——**先接基础，再挑自己要的功能**；
2. 每个功能模块能带来什么、怎么打开、不选会怎样。

先给结论：**Rust 项目优先依赖 `h-agent-kernel` 同进程嵌入；非 Rust 项目用 `h-agent web` 做本机 sidecar，走 HTTP/WebSocket 协议 1。** 接入不是整包搬运：基础层每个宿主都要，其余模块按项目需要勾选，不用的不要开。

## 1. 先选接入形态

| 方式 | 适合谁 | 拿到什么 | 代价 / 边界 |
| --- | --- | --- | --- |
| **Rust 同进程：`h-agent-kernel`** | 自己的宿主已经是 Rust 应用 | 基础回合循环、事件日志，以及下面所有可选模块的装配入口 | 阻塞式 API，异步 UI 要放到工作线程；内置模型客户端、真实沙箱、HTTP 壳需要另外按需依赖 |
| **本机 sidecar：`h-agent web` + 协议 1** | Node / Python / Go / Java / Tauri / Electron 等任意语言 | 完整产品面：会话、模型、工具、沙箱、审批、文件工作台、终端、子代理、技能、工作台、Web UI 与静态资源 | 需要拉起本机进程；只监听 `127.0.0.1`；单用户本地服务 |
| **CLI 一次性调用：`h-agent "..."`** | 脚本、CI、一次性任务 | 一条命令跑一轮，输出到终端 | 控制粒度最弱，不适合需要结构化事件流和交互审批的宿主 |

不要为了“嵌内核”去 `import h-agent-cli` 或 `h-agent-server`：前者是产品命令行，后者是完整 HTTP 宿主；内核门面 `h-agent-kernel` 刻意不依赖它们。

## 2. 先勾功能：基础 + 按需模块

把 H-Agent 的能力分成三层：**基础（必选）**、**可选功能模块**、**宿主外壳（通常不需要）**。先勾表，再决定接哪条形态。

### 2.1 基础层（每个宿主都必须）

| 基础模块 | 必须提供什么 | 得到什么 | 入口 |
| --- | --- | --- | --- |
| **事件日志** | 一个 `EventLog`（通常就是 `Store` 打开一份 JSONL 日志，先追加 `session/start`） | 只追加的会话真相；每一步都可回放 | `Store` / `EventLog` |
| **模型调用** | 一个 `Provider`（自己实现，或用按需模块里的内置客户端） | 流式文本、工具调用片段、停止原因 | `Provider` / `Stream` |
| **回合循环** | 一个 `Agent`（`AgentOptions`：provider、log、模型、会话号、工作区） | `Agent::run`：一次完整的用户回合，含重试、取消、事件落盘 | `Agent` / `AgentOptions` |

这一层**不包含工具**，也不会启动任何子进程，所以不需要审批器、不需要操作系统沙箱。最小可运行代码见 §3.2；证据是 `crates/kernel/tests/minimal_agent.rs`。

### 2.2 可选功能模块（按项目勾选）

| 想要的能力 | 勾选后得到什么 | 怎么打开 / 需要什么 | 不选会怎样 |
| --- | --- | --- | --- |
| **内置模型客户端** | OpenAI 兼容、Anthropic Messages、Gemini、OpenAI Responses 四条线路，含 SSE、取消、用量、缓存策略、私有 CA | 宿主额外依赖 `h-agent-llm`，构造 `h-agent_llm::Client::new(Options)`；也可以用环境变量 `H_AGENT_BASE_URL` / `H_AGENT_API_KEY` | 自己实现 `Provider` 就行；只影响“谁来发请求”，不影响回合循环 |
| **工具执行**（文件读写搜索、Shell、网络读取、图片/PDF、present、worktree、LSP、浏览器会话等） | 工具目录、策略、执行器，以及内置工具集；`batch` / `run_script` 也在这一层 | 用 `Runtime` + `Host` 装配（§3.3）；`RuntimeOptions::builder(...)` 会根据沙箱档位筛出可用工具与策略 | 只做纯聊天 Agent；没有工具目录，模型不会被广告工具 |
| **工作台能力包** | 按用途收窄工具白名单和提示词：`general`（默认）、`coding`、`writing`、`chat` 等 | `builtin_workbenches()` + `.workbench(Some(pack))`；不传等于不做能力包收窄 | 工具面更大，提示词不带工作台约束；`chat` 包可以做成无工具聊天 |
| **审批与追问** | `Approver` 处理 `Decision::Ask`；`Asker` 注册 `ask_user`；计划模式的 `exit_plan_mode` 复用审批通道 | `.approver(Some(...))`、`.asker(Some(...))`；交互式宿主把 UI 结果映射成 `Ok(true)` / `Ok(false)` | 默认 fail-closed：没人可问时所有 `ask` 一律拒绝；没有 `Asker` 时不注册 `ask_user` |
| **真实进程沙箱** | 把 `read-only` / `workspace-write` 真正安装到工具启动的子进程上，装不上就失败而不是降级放行 | 宿主额外依赖 `h-agent-sandbox` 与 `h-agent-runtime`，把 `tool_sandbox_with_spec(...)` 传给 `.exec_sandbox(Some(...))`（§3.4） | `exec_sandbox: None` 时子进程按宿主自身权限运行，只适合测试 harness 或完全信任的宿主 |
| **自定义工具** | 宿主自己的工具进入模型工具目录，并受策略和审批管 | `BuildOptions::builder(...).tool(Arc::new(MyTool), Class::Read)`，实现 `Tool` 并声明 `Class` | 只能用内置工具 |
| **事件观察与钩子** | 只读监听每个事件（进度条、用量、镜像）；或在 `pre-step`、`request`、`request-error`、`pre-tool`、`post-tool`、`turn-stopping` 改写请求、否决工具、收尾前继续 | `Dispatch` + `Listener`；`Hooks` + `Hook` | 回合仍能跑，但宿主无法实时展示或介入；只有 `Host::from_runtime` / `from_options` 这类宿主接缝才能拿到 hooks |
| **会话高级控制** | 取消、步间 steering、持久 inbox/followup、计划模式、常驻注册表、步内模型切换 | `Cancel`、`Inbox`、`Hooks`、`AgentRegistry`、`AgentFactory`、`AgentHandle`；部分需要 `AgentOptions` / 宿主循环配合 | 只跑一次性 `agent.run(...)`；单轮也能用取消与步数上限 |
| **跨会话检索（SQLite FTS5）** | 在 JSONL 之外建一份可删可重建的 SQLite 搜索索引 | 宿主额外依赖 `h-agent-store`，或直接用 `h-agent web` 的搜索路由 | 已有 JSONL 事件日志和会话级投影；只是没有跨会话全文搜索 |
| **MCP / 插件 / 技能 / 专家** | 接 stdio/HTTP MCP 服务；加载 JSON-RPC 插件；发现 Markdown 工作台与技能；专家名册 | `Config` 的 roots 与 `plugins.enabled` 等配置，加上 `RuntimeOptions` 的 `mcp_auth` 等 setter；插件默认关闭；见 `scripts/integrate/features/plugins/README.md` | 不配置就不加载；它们是扩展面，不是回合循环必需 |
| **PTC 语句级脚本工具** | 可选的 `run_script`：一次模型调用运行 JavaScript 程序，内部 `tools.<name>(args)` 调用仍受策略、审批与日志约束；`ptc.root` 可切到只暴露 `run_script` 的根模式（紧凑 SDK 摘要 + `help(name)` 按需 schema）；支持后台作业与进度 | `Config.ptc.enabled = true`（默认关闭）；`ptc.memoryMb` / `ptc.wallMs` 控制资源，`ptc.root` 开根模式（需 `enabled` 且工作台允许 `run_script`），`ptc.agents` 另控脚本内子代理；见 `scripts/integrate/features/ptc/README.md` | 模型只能逐个调用工具；不影响基础循环 |
| **多智能体与长任务** | 子代理目录/创建/fork/恢复/取消/实时控制；团队任务板与并行 worker；目标（Goal）、定时调度、工作流运行记录与恢复 | 需要更大的装配面：按需依赖 `h-agent-subagent`、`h-agent-team`、`h-agent-goal`、`h-agent-schedule`、`h-agent-run` 等，或直接用 sidecar 的对应路由 | 只做单 Agent；小型宿主不要默认接这一层 |
| **通用外围能力（periphery）** | 连接器登记、通用 Webhook/IM 桥、view/chat 分享链接、Forge 绑定、语音输入与朗读（多 Provider STT/TTS）、桌面工具策略与动态 UI 插件（§7） | 通过 `h-agent web` 的 `/api/periphery/*` 管理接口与设置页「扩展与集成」使用；安装向导 `--features periphery --connectors feishu,github` | 未选时这些外围能力保持关闭，内核与 sidecar 基础功能不受影响 |

### 2.3 三个推荐组合

| 组合 | 勾选什么 | 适合 | 起步依赖 |
| --- | --- | --- | --- |
| **A. 极简问答** | 基础层 + 内置模型客户端（或自己的 `Provider`）；不接工具 | 只要一个能流式回答、事件可回放的内嵌助手 | `h-agent-kernel` + `h-agent-llm` |
| **B. 本机编码/办公助手** | A + 工具执行 + 工作台 + 审批 + 真实沙箱 + 钩子 | IDE 插件、桌面工具、项目内助手，需要读写文件/跑命令 | `h-agent-kernel` + `h-agent-llm` + `h-agent-sandbox` + `h-agent-runtime` |
| **C. 完整产品 / 多智能体** | 直接用 `h-agent web` sidecar，或按 §2.2 接上多智能体、MCP、插件、Web 控制台 | 不想重写会话 UI，想直接用文件工作台、终端、子代理、团队、桌面投屏 | 不需要宿主依赖 Rust crate；按协议 1 接入即可 |

### 2.4 选择原则

- **不想手写选配：用安装向导**。先运行 `node <H-Agent>/scripts/integrate/install-agent.mjs --list` 拿到功能目录，让用户选形态（`kernel` / `sidecar`）和可选功能，再按选择安装：

  ```bash
  node <H-Agent>/scripts/integrate/install-agent.mjs \
    --target <你的项目> --mode kernel --features llm,tools,sandbox,hooks --h-agent <H-Agent>
  ```

  `kernel` 模式只往目标 `Cargo.toml` 的 `[dependencies]` 追加选中功能需要的 `h-agent-*` 依赖，并生成 `src/h_agent_integration.rs`；选 `tools` / `plugins` 时会附一个可编译的自定义 `HostTool` + `with_host_tool(builder)` 骨架，选 `ptc` 时 `default_config()` 会打开 `ptc.enabled`，并注释给出只暴露 `run_script` 的 `cfg.ptc.root = true` 根模式开关。`sidecar` 模式只写 `.h-agent/integration.json` 与 `H-AGENT-INTEGRATION.md`。选中 `periphery` 时向导会再问要登记哪些连接器（`--connectors feishu,github` 或 `none`），把选择写进 `.h-agent/connectors.json` 与文档里的 `h-agent connector install` 命令。其他项目的 agent 可加载 `skills/h-agent-install/SKILL.md`，它会先问用户要哪些功能再安装。

- **功能目录按模块分文件夹**：每个可勾选功能在 `scripts/integrate/features/<id>/` 有独立目录，内含 `feature.json`（标签、说明、`crates`、展示顺序）与 `README.md`（提供什么、源码位置）；安装器的 `--list` 直接读取这些目录，所以其他项目按目录查看和选择模块即可。`tools` 模块含 MCP 跨工具配置导入的宿主侧配套，`workbench` 模块含 `context.progressUpdates` 多步进度提示；具体使用走下面的 Rust 依赖 / sidecar 接口，不复制整个 H-Agent 源码目录。

- **宿主侧 Cargo 只加真正用到的箱子**：`h-agent-kernel` 是唯一必选；`h-agent-llm`、`h-agent-sandbox`、`h-agent-runtime`、`h-agent-store` 按需加。多智能体、工作台数据、插件、MCP 等能力大多已经通过内核/运行时装配面可用，取舍靠 `BuildOptions` / `Config` / workbench，而不是另外发明开关。
- **不需要的功能不要打开**：不传 `.workbench` 就不收窄，但也不该把用不到的工具和 roots 全塞进去；不配 `plugins.enabled` 就不会加载插件；不提供 `asker` 就不会出现 `ask_user`。
- **安全相关的可选默认要选**：只要开了工具或子进程，审批器与真实沙箱就不是“锦上添花”；`ask` 默认拒绝，`exec_sandbox: None` 只适合测试。
- **想省接入成本就选 C**：完整产品面已经由 `h-agent web` 提供，宿主只实现客户端，不用在 Rust 里重造子代理、团队和 UI。

## 3. Rust 同进程接入

### 3.1 依赖什么

`h-agent-kernel` 是唯一必须依赖的箱子：它只做 `pub use`，把 `Agent`、`Store`、`Runtime`、`Host`、`Tool`、`Provider`、`Hooks`、`Approver` 等宿主需要的类型从二十八个 crate 里重新导出。门面里的名字是稳定性承诺，minor 版本内不改含义。

```toml
[dependencies]
# 必选：基础层与装配入口
h-agent-kernel = { path = "../H-Agent/crates/kernel" }

# 按 §2.2 勾选后才需要：
h-agent-llm = { path = "../H-Agent/crates/llm" }          # 内置模型客户端
h-agent-sandbox = { path = "../H-Agent/crates/sandbox" }  # 真实操作系统沙箱
h-agent-runtime = { path = "../H-Agent/crates/runtime" }  # 沙箱桥接等运行时辅助
# h-agent-store = { path = "../H-Agent/crates/store" }    # 跨会话 SQLite 索引
```

如果两个项目不在同一棵树，把 `path` 换成 `git = "https://github.com/haijiawe/H-Agent.git"`。要求 Rust 2024、MSRV `1.100.1`；内核没有异步运行时，`Provider`、`Agent::run`、`Host::run` 都是同步阻塞调用，宿主自己决定放到哪个线程。

### 3.2 最小路径：只跑通一个回合

对应组合 A。最小装配只需要四件东西：**一个 `Provider`、一条 `EventLog`、一份 `AgentOptions`、一个 `Agent`**。

```rust
use std::sync::Arc;
use h_agent_kernel::{
    Agent, AgentOptions, Event, EventLog, EventType, Provider, Store, StoreOptions,
};

let store = Arc::new(Store::open(&log_path, StoreOptions::default())?);
store.append(&Event::new("sess-1", EventType::SESSION_START, None))?;
let log: Arc<dyn EventLog> = store;

let provider: Arc<dyn Provider> = Arc::new(
    h_agent_llm::Client::new(h_agent_llm::Options {
        api_key: std::env::var("H_AGENT_API_KEY")?,
        ..Default::default()
    })?,
);

let mut options = AgentOptions::new(
    provider,
    log,
    "gpt-4.1-mini", // 模型名
    "sess-1",
    "/path/to/workspace",
);
options.system = "你是一个嵌入在宿主里的助手。".to_owned();

let agent = Agent::new(options)?;
let (result, error) = agent.run("帮我看看当前目录");
println!("{}", result.text);
```

这段代码的编译级证据在 `crates/kernel/tests/minimal_agent.rs`：它不 import 门面以外的箱子，跑完真实事件日志，并断言日志里有 `turn/start`、`llm/call`、`assistant/message`、`turn/end`。`cargo test -p h-agent-kernel` 会编译并执行它；文档里的代码如果过期，这个测试会先红。

`Provider` 也可以自己实现：只需要 `fn stream(&self, request: &Request) -> Result<Box<dyn Stream>>`，按 `Delta` 流式返回文本、工具调用片段和 `stop_reason`。不想接真实模型时，照抄测试里的 `Canned` / `Scripted` provider 即可。

### 3.3 推荐路径：带工具、工作台、审批和沙箱

对应组合 B。真正给用户用的宿主不要自己拼装工具注册表：让 `Runtime` 把沙箱模式翻译成工具集与策略，再让 `Host` 把 `Runtime` 和 `Agent` 绑在一起（`Host` 会先于你自己的 hooks 安装插件 hooks，并让 runtime 活到回合结束）。

```rust
use std::sync::Arc;
use h_agent_kernel::{
    builtin_workbenches, AgentOptions, Config, Event, EventLog, EventType, Host,
    Provider, Runtime, RuntimeOptions, Store, StoreOptions,
};

let cfg = Config::default();
let workbenches = builtin_workbenches()?;
let general = workbenches.get("general").cloned();

let runtime = Runtime::build(
    RuntimeOptions::builder(
        &cfg,
        Arc::clone(&provider),
        "gpt-4.1-mini",
        data_dir.clone(),
        workspace.clone(),
        "workspace-write", // read-only | workspace-write | full-access
    )
    .log(Some(log_path.clone()))
    .provider_name("my-host")
    .workbench(general.as_ref())
    // 交互式宿主应传自己的 Approver；None 表示没人可问时 ask 一律拒绝
    .approver(None)
    .build(),
)?;

let mut options = AgentOptions::new(
    Arc::clone(&provider),
    log,
    "gpt-4.1-mini",
    "sess-1",
    workspace,
);
options.system = "你是一个有工具的助手。".to_owned();

let host = Host::from_runtime(runtime, options)?;
let (result, error) = host.run("读一下 README 并总结");
```

要点：

- `RuntimeOptions::builder(cfg, provider, model, data_dir, workspace, sandbox)` 只强制六个参数，其余用 setter 补齐。完整可用字段见 `crates/runtime/src/wiring/options.rs` 的 `BuildOptions` / `BuildOptionsBuilder`。
- `Host::from_runtime` 在 `options.tools` 为空时自动装上 `runtime.runner()`；它不会替你应用 `[context]`/`[cache]` 默认值，需要默认值时用 `Host::from_options(runtime_options, agent_options)`，或者先调用 `runtime.apply_agent_defaults(&mut options)`。
- `workbench` 决定工具白名单和提示词半边。内置有 `general`、`coding`、`writing`、`chat` 等包；不传 `workbench` 等于不做能力包收窄。`builtin_workbenches()` 返回的 `WorkbenchSet` 要活到 `Runtime::build` 结束。
- 完整装配的编译级证据在 `crates/kernel/tests/host_skeleton.rs`：装配、跑一个 `read-only` 回合、确认 `fs_write` 被拒且没落盘、通过 `BuildOptions::builder(...).tool(tool, Class::Read)` 注册宿主自定义工具、用 `Host` 跑一轮、无工具宿主拒绝整轮。

### 3.4 勾了工具后要补的两件事

**① 审批器 `Approver`（以及追问 `Asker`）**

`BuildOptions::approver` 为 `None` 时，所有 `Decision::Ask` 调用都会按 fail-closed 拒绝，这是无人值守宿主想要的行为；交互式宿主必须实现 `Approver` 并传进去：

```rust
use h_agent_kernel::{ApprovalRequest, Approver};

struct MyApprover;
impl Approver for MyApprover {
    fn approve(&self, _request: ApprovalRequest) -> Result<bool, String> {
        // 把你的 UI 审批结果映射成 Ok(true) 放行 / Ok(false) 拒绝
        Ok(false)
    }
}
```

需要模型向用户追问时再传 `Asker`（`ask_user` 工具只在提供了 `asker` 时注册）。计划模式的 `exit_plan_mode` 会复用同一个审批通道；没有审批器时拒绝退出、保持计划模式。

**② 真实进程沙箱**

`BuildOptions::exec_sandbox` 为 `None` 时，工具启动的子进程按宿主自身权限运行；这只适合测试或完全信任的 harness。生产宿主应依赖 `h-agent-sandbox` 与 `h-agent-runtime` 构造真正安装到子进程上的限制：

```rust
use std::sync::Arc;
use h_agent_sandbox::{Enforcer, Mode, Spec};

let spec = Spec {
    workspace: workspace.clone(),
    // 嵌入到别的二进制时，平台 re-exec wrapper 要指向宿主自己的可执行文件
    wrapper: Some(std::env::current_exe()?.display().to_string()),
    ..Spec::new(Mode::WorkspaceWrite)
};
let enforcer: Arc<dyn Enforcer> = h_agent_sandbox::new(spec.clone(), None)?.into();
let sandbox = h_agent_runtime::tool_sandbox_with_spec(enforcer, spec);

let runtime = Runtime::build(
    RuntimeOptions::builder(&cfg, provider, model, data_dir, workspace, "workspace-write")
        .exec_sandbox(Some(sandbox))
        .build(),
)?;
```

注意：sandbox 的 re-exec helper 要求宿主进程在 `main` 第一句调用 `h_agent_sandbox::maybe_exec_helper()`；如果平台限制装不上，`h_agent_sandbox::new` 会失败（fail closed），不会静默放行。Windows 的 AppContainer、Linux 的 bwrap/Landlock、macOS 的 Seatbelt 能力矩阵见 `crates/sandbox/README.md`。

### 3.5 宿主扩展点（按需接）

| 想做的事 | 接缝 |
| --- | --- |
| 注册自己的工具 | `BuildOptions::builder(...).tool(Arc::new(MyTool), Class::Read)`，实现 `Tool`；必须声明 `Class`，否则受限模式会拒绝它 |
| 观察每个事件（进度条、用量、镜像到别处） | `Dispatch` + `Listener`；只读、不能否决，单个监听器异常会计入 `Problem` |
| 改写请求 / 注入消息 / 拒绝工具 / 改工具结果 / 收尾前继续 | `Hooks`（`pre-step`、`request`、`request-error`、`pre-tool`、`post-tool`、`turn-stopping`） |
| 自定义模型线路 | 实现 `Provider`，返回自己的 `Stream` |
| 会话分叉、压缩、取消、审批、计划模式 | `Agent::run`、`Cancel`、`Hooks`、`ApprovalRequest` / `Approver`、`Asker` |
| 只读投影会话状态 | `h-agent-session` 的 `Projection`；`h-agent-kernel` 已导出 `SessionMeta`、`SessionLease` 等核心类型 |

`h-agent-kernel` 的公开面由 `crates/kernel/src/lib.rs` 的 `pub use` 清单定义；不在清单里的嵌套模块和 CLI 专用 helper 不是稳定承诺。想直接看具体签名，读 `crates/kernel/README.md` 与 `crates/kernel/tests/facade_surface.rs`。

## 4. 非 Rust 项目：本机 sidecar + 协议 1

对应组合 C。其他语言的宿主不需要重新实现内核，把 `h-agent` 当作本机子进程即可：

```powershell
h-agent web --no-browser --addr 127.0.0.1:8420 `
  --workspace <你的项目路径> --model <模型名> `
  --sandbox workspace-write --approve web --workbench general
```

`--workbench` 是最直接的功能选择开关：`chat` 适合无工具对话，`writing` 收窄到写作类工具，`coding` / `general` 放开更大工具面；模型能用的工具也受 `--sandbox` 与 `--approve` 约束。sidecar 暴露的是完整协议面，但你的客户端只需要调用自己用到的路由。

接入步骤：

1. 启动 `h-agent web`，等待 stderr 打印 `h-agent web: serving ...`；默认只绑定 `127.0.0.1`，非回环对端会被拒绝。
2. 读认证 token：`<dataDir>/token`（默认 `~/.h-agent/token`），或者从启动输出的 `token=` URL 中取；之后每个请求带 `Authorization: Bearer <token>`。
3. 每个 `/api/*` 请求带 `X-H-Agent-Protocol: 1`；`POST` / `DELETE` 还要带 `Origin: http://127.0.0.1:8420`。
4. 创建会话：`POST /api/sessions`；发消息：`POST /api/sessions/{id}/messages`，必须带 `Idempotency-Key`；订阅事件与流式输出：`GET /api/sessions/{id}/stream`（WebSocket，浏览器侧用子协议 `h-agent.v1`，非浏览器客户端用 `X-H-Agent-Protocol: 1`）。
5. 审批：`POST /api/sessions/{id}/approvals/{approvalId}`；取消与插话：`POST /api/sessions/{id}/cancel`、`POST /api/sessions/{id}/steer`。
6. 其余路由（文件工作台、diff、搜索、终端、子代理、设置、医生检查等）见 `docs/contracts/api.md` 的 §4 路由表；这是协议 1 的兼容承诺。

这条路同时自带 Web UI 静态资源，所以你的应用也可以直接打开 `h-agent web` 输出的 URL 作为内嵌控制台，而不自己写会话界面。

### 4.1 零 HTTP：`h-agent sdk`（stdio JSON-RPC 2.0）

如果宿主只需要“把一句话交给内核并把流式结果拿回来”，不想开端口、管 token 或处理 WebSocket，可以起 `h-agent sdk` 子进程：

```powershell
h-agent sdk --workspace <你的项目路径> --model <模型名> --mode read-only
```

协议是**每行一个 JSON 对象**的 JSON-RPC 2.0；stdout 只有协议帧，日志与诊断只走 stderr。典型流程（`->` 是宿主写入 stdin，`<-` 是内核写到 stdout）：

```json
-> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1"}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"1","serverInfo":{"name":"h-agent","version":"..."},"capabilities":{"sessions":true,"streaming":true,"cancel":true,"queue":true,"tools":true,"resume":true,"editorContext":true,"workspaceDiff":true}}}
-> {"jsonrpc":"2.0","id":2,"method":"session/new","params":{"workspace":"/path/to/project","model":"...","mode":"workspace-write"}}
<- {"jsonrpc":"2.0","id":2,"result":{"sessionId":"sdk-20261219-...","workspace":"...","model":"...","mode":"workspace-write","tools":["..."],"resumed":false}}
-> {"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"sdk-20261219-...","text":"帮我看看这个项目"}}
<- {"jsonrpc":"2.0","id":3,"result":{"accepted":true,"queued":false,"sessionId":"sdk-20261219-..."}}
<- {"jsonrpc":"2.0","method":"session/turnStarted","params":{"sessionId":"...","requestId":3}}
<- {"jsonrpc":"2.0","method":"session/delta","params":{"sessionId":"...","requestId":3,"text":"..."}}
<- {"jsonrpc":"2.0","method":"session/event","params":{"sessionId":"...","event":{"type":"tool/call","turn":1,"step":1,"payload":{...}}}}
<- {"jsonrpc":"2.0","method":"session/turnFinished","params":{"sessionId":"...","requestId":3,"ok":true,"stopReason":"completed","finalAnswer":"..."}}
```

- **回合是异步的**：`session/prompt` 立即确认，结果通过 `session/turnStarted`、`session/delta`、`session/event`、`session/turnFinished` 通知返回；`stopReason` 为 `completed`、`cancelled` 或 `error`。
- **取消与排队**：回合进行中继续发 `session/prompt` 会进入该会话队列（响应 `queued: true`）；`session/cancel` 取消当前回合，下一轮开始前自动复位取消标记。
- **会话恢复**：`session/resume` 打开 `<dataDir>/sessions/<sessionId>.jsonl` 已有日志继续对话；`session/list` 列出当前活动会话及可用工具；`session/close` 取消并释放该会话的 `Host` 与运行时。
- **权限**：`mode` 走真实沙箱档位（`read-only` / `workspace-write` / `full-access`），默认 `read-only`；宿主传 `system` 可覆盖该会话提示词。
- **编辑器桥接（统一薄层）**：任何编辑器插件都只对接上面这套 SDK，不需要按 VS Code / JetBrains 重写协议或会话管理。`editor/context` 提交当前文件（工作区相对路径或工作区内绝对路径）、`languageId` 与 0 基 `selection`（超出 16 KiB 的选区文本会截断），之后该会话每次 `session/prompt` 自动附带 `<editor_context>` 块，`file` 传 `null`/空串即清除。展示改动时调用 `workspace/changes` 取 Git 改动列表、`workspace/diff` 取单文件 unified diff（与 `GET /api/sessions/{id}/diff` 同一实现）；打开文件、渲染 diff 与把 `session/turnFinished` 结果写回面板仍由编辑器客户端负责，内核不碰 UI。
- **关闭**：`shutdown` 取消全部会话、等 worker 收尾并退出；stdin 关闭同样触发清理。CLI 契约见 `docs/contracts/cli.md` §2.23。

## 5. 功能清单：内核这边有什么

完整逐项清单见 `docs/guides/32-kernel-basics.md`；下面按接入视角压缩成一张表，并标出它在“按需选择”里的定位。

| 能力域 | 定位 | 提供什么 | 主要入口 |
| --- | --- | --- | --- |
| **事件日志与会话存储** | 基础 | 只追加 JSONL（`<dataDir>/sessions/<id>.jsonl`）；完整历史投影；多投影注册表；压缩与工具结果裁剪；fork / 续接；跨进程 `SessionLease`；日志迁移；SQLite FTS5 索引（索引 crate 不在内核门面内）；写盘语义检查点（每步前、模型请求前、工具组执行前，失败即停且不伪造工具执行）；标题 revision 防过期覆盖 | `Store` / `EventLog` / `SessionMeta` / `SessionLease`（`h-agent-session`、`h-agent-store`） |
| **回合循环与执行控制** | 基础 + 可选 | `Agent::run`；流式文本/推理/工具参数；重试与步数上限；取消并收口工具调用；工具调用配对；重复调用防护；步间 steering、持久 inbox/followup；计划模式；常驻会话的模型切换；多步任务进度提示（`context.progressUpdates`，默认开） | `h-agent-kernel` 的 `Agent`、`AgentOptions`、`AgentRegistry`、`RunResult`、`Inbox`、`Cancel` |
| **模型接入** | 基础接口 + 可选客户端 | `Provider` 契约；内置 OpenAI 兼容、Anthropic Messages、Gemini、OpenAI Responses 四条线；SSE、取消、用量记录、前缀缓存策略、私有 CA | `h-agent-kernel::Provider`；内置客户端在 `h-agent-llm::Client` |
| **工具与安全** | 可选（开了工具就需要审批/沙箱） | 工具注册/目录/执行器；策略 `Policy` 与审批 `Approver`；追问 `Asker`（`ask_user_question` 支持 `waitMs` 非阻塞待答，迟到回答从下一回合以用户消息到达）；文件读写搜索、Shell（子进程 `H_AGENT_SHELL` / `H_AGENT_WORKSPACE` / `H_AGENT_HOME` / `H_AGENT_SESSION_ID` 可信环境标识）、网络读取、图片/PDF、present、worktree、LSP、浏览器会话等内置工具；`batch` / `run_script`；三档沙箱；MCP stdio/HTTP 接入与跨工具配置导入（`h-agent mcp import` / `GET|POST /api/mcp/import`，支持 Codex、Claude Code、Kimi Code、ZCode、Antigravity，不复制环境变量/请求头/凭据）；大输出预算可配置（`tools.spillBytes` / `tools.spillPreviewBytes`，头尾等分预算、Unicode 安全，默认 32 KiB / 4 KiB，0 关闭落盘） | `Tool` / `ToolRunner` / `Registry` / `Policy` / `Approver`；装配走 `RuntimeOptions::builder`；沙箱在 `h-agent-sandbox` |
| **运行时装配** | 可选（用工具时） | 把配置、沙箱档位、工作台、MCP、技能、子代理、插件 hooks 装成一个 `Runtime`；`Host` 绑定 `Runtime` + `Agent`；作用域工具收窄；轻量宿主状态投影 | `Runtime::build`、`RuntimeOptions`、`Host`、`AgentScope` |
| **多智能体与长任务** | 可选（大型宿主 / sidecar） | 子代理目录/创建/fork/恢复/取消/实时控制；进程内与进程外 worker；团队共享任务板、并行 worker、租约；目标（Goal）与定时调度（rrule 子集）；工作流运行记录、后台运行与恢复 | `h-agent-subagent`、`h-agent-team`、`h-agent-goal`、`h-agent-schedule`、`h-agent-run`、`h-agent-runtime::bridges` |
| **扩展机制** | 可选 | Markdown 工作台与技能发现；专家/团队名册；stdio JSON-RPC 插件宿主；六个 hooks 接缝；事件观察者；带摘要校验的市场安装 | `h-agent-workbench`、`h-agent-skill`、`h-agent-experts`、`h-agent-plugin`、`Hooks`、`Dispatch` |
| **宿主接口（随仓库交付）** | 宿主外壳（通常不需要改） | `h-agent` CLI；`h-agent web` HTTP/WebSocket 服务和 Web 控制台（会话、工具、子代理、交付、成本、团队、文件工作台、终端、浏览器预览、桌面只读投屏）；Tauri 桌面壳 | `crates/cli`、`crates/server`、`web/`、`apps/desktop` |

### 内核边界（不是内核基础的东西）

- `crates/server` 是 HTTP/WS 传输；`crates/cli` 是命令行与产品接线；`web/` 是浏览器界面；`apps/desktop` 是独立 Tauri 壳。
- `crates/store` 的 SQLite 索引是派生数据，可删可重建，不在 `h-agent-kernel` 门面里；需要跨会话搜索时单独依赖 `h-agent-store`，或者直接用 HTTP 接口。
- 具体模型客户端在 `h-agent-llm`，具体操作系统沙箱在 `h-agent-sandbox`，二者都没有被 `h-agent-kernel` 重新导出。
- 公开契约与事件格式冻结在 `docs/contracts/`（`events-v1.md`、`api.md`、`cli.md`）；事件日志是唯一真相，任何宿主都不要自己另写一份会话状态。

## 6. 接入检查清单

- [ ] 先按 §2 勾选组合（A / B / C），只保留真正需要的模块。
- [ ] Rust 项目先跑通 `cargo test -p h-agent-kernel`，照着 `minimal_agent.rs` 跑一轮，再照 `host_skeleton.rs` 接 `Runtime` + `Host`。
- [ ] 决定 sandbox 档位，并传入真实的 `exec_sandbox`；不要在 `workspace-write` / `read-only` 下让 `exec_sandbox` 保持 `None`。
- [ ] 交互式宿主实现并传入 `Approver`（以及需要的 `Asker`）；无人值守宿主明确接受 fail-closed 行为。
- [ ] 约定会话日志目录和 `<dataDir>/sessions/<id>.jsonl` 命名；同一会话跨进程写入前获取 `SessionLease`。
- [ ] 非 Rust 宿主按 `docs/contracts/api.md` 实现协议 1：Bearer token、`X-H-Agent-Protocol: 1`、`Origin`、`Idempotency-Key`、WebSocket 流。
- [ ] 确认许可证：H-Agent 采用 PolyForm Noncommercial 1.0.0，商业用途需要另行取得作者授权（联系 QQ 1391358293 或 https://github.com/haijiawe ），并随分发附带 `LICENSE` 与 `NOTICE`。

## 7. 产品级外围（可选，不随内核默认开启）

这些能力属于 CLI/Web 宿主外壳（`crates/cli/src/periphery/` + 服务端 `periphery` 桥），内核本身不依赖它们；宿主通过 `Options.periphery_admin` 一次性接入，未安装时相关路由返回 503，不会假装可用。

| 能力 | 配置/存储 | 入口 | 说明 |
| --- | --- | --- | --- |
| **连接器 connectors** | `<dataDir>/connectors/<name>/connector.json` + `<dataDir>/connectors/accounts.json` | `h-agent connector catalog\|list\|install\|remove\|check\|run\|verify\|accounts\|connect\|disconnect\|run-account`；`GET/POST /api/periphery/connectors`、`DELETE /api/periphery/connectors/{name}`、`POST /api/periphery/connectors/{name}/verify`、`GET/POST /api/periphery/connectors/accounts`、`DELETE /api/periphery/connectors/accounts/{id}` | 通用清单：登记第三方 CLI、技能名与提示词；可固定版本（`--pinned-version`）、技能提交/摘要（`--skill-commit`/`--skill-digest`）和可信主机（`--trusted-host`），`verify` 精确校验 CLI `--version` 与 SKILL.md 摘要并报 `ok`；账号生命周期 `connect/disconnect/run-account` 持久化 label、授权链接（仅 https 且主机受信，否则 422 `untrusted_host`）、`configured/linked` 状态与最近运行结果；同一账号同一时刻只允许一个租约（冲突 `ACCOUNT_BUSY`/409）；`run` 前校验固定版本否则 `VERSION_MISMATCH`/409；注入 `H_AGENT_CONNECTOR`/`H_AGENT_ACCOUNT_ID`/`H_AGENT_ACCOUNT_HOME` 等环境变量。内置 feishu/dingtalk/github/gitlab 模板，设置页可安装、校验、管理账号 |
| **Webhook** | `<dataDir>/webhooks.json` + 投递日志 `<dataDir>/webhooks/deliveries.jsonl` | `POST /api/webhooks/{source}`（无 Bearer）；`PUT/DELETE /api/periphery/webhooks/sources/{name}`、`GET /api/periphery/webhooks` | 通用签名入站，不绑定厂商：每个来源独立 `secret`、`header`（默认 `X-Hub-Signature-256`）、`enabled`、`deliveryHeader` 与工作区/模型/提示词；编辑时省略 secret 保留旧值；来源隔离按 `source + deliveryKey` 查重，payload 不能复用其它来源的会话，显式 `sessionId` 必须属于当前来源（否则 403），消息幂等键带来源前缀，`workspace` 只取来源配置或宿主默认值、payload 不能覆盖；投递日志保留最近 200 条（含 `deliveryKey`）；`X-H-Agent-Delivery`/自定义头/正文哈希做幂等，同键重试沿用原会话并返回 `deduplicated`，不会重复建会话 |
| **IM 桥** | `<dataDir>/im.json`（`connectors[]`）与 `<dataDir>/im/chats.json`（含 `lastDeliveredSeq` 游标） | `POST /api/im/{connector}/inbound`（无 Bearer）；`PUT/DELETE /api/periphery/im/connectors/{name}`、`POST /api/periphery/im/send\|poll`、`GET /api/periphery/im` | 通用可配置桥：`authMode` 支持 `secret`/`hmac`/`none`（HMAC 可配签名头、前缀、时间戳头与偏差上限）；字段路径支持点分与数组下标；`replyTemplate` 可自定义 JSON 出站模板；`autoReply` 由后台线程每 2s 轮询会话事件并回发最终 assistant 消息，失败保留游标下轮重试 |
| **分享 Liveshare** | `<dataDir>/shares/<id>.json` | `h-agent share create\|list\|revoke [--tier view\|chat]`；`GET/POST/DELETE /api/periphery/shares*`；公开 `GET /api/shares/{token}` 与 `POST /api/shares/{token}/messages`（无 Bearer） | 两层分享：`view` 只读快照；`chat` 可发言（正文非空且 ≤16000 字符，按 share+messageId/正文哈希幂等，走宿主同一投递守卫）；TTL 默认 24h、上限 30 天，可撤销；`write` 仍返回 422；前端公开页为 `#/share/<token>`，每 2s 刷新，chat 层带输入框 |
| **语音输入与朗读** | `<dataDir>/voice/`：Provider 配置、偏好与本地 SenseVoice 模型缓存；兼容 `H_AGENT_ASR_CMD` | `h-agent voice <file> [--provider --language --json]`、`h-agent voice --status [--json]`、`h-agent voice --speak <text> --out <wav>`；`GET /api/periphery/voice`、`POST /api/periphery/voice/transcribe\|tts`、`PUT /api/periphery/voice/preferences`、`PUT\|DELETE /api/periphery/voice/providers/{scope}/{id}`、`POST /api/periphery/voice/stt/prepare\|cancel` | 通用 Provider 模型：STT 内置 `deepseek-asr`、`openai-whisper`、`groq-whisper`（OpenAI-compatible `/audio/transcriptions` 可增删）与本地 `command`（`H_AGENT_ASR_CMD` 模板含 `{input}`）、`sensevoice-local`（管理下载并校验 ONNX/tokens/Silero VAD，准备态有进度/取消/失败详情；推理调本机 `sherpa-onnx-offline`，缺二进制显示 `unavailable runtime-required`）；TTS 内置 `deepseek-tts`（stella/tide）与 `openai-tts`（`/audio/speech`，PCM 输出），可配本地 `command-tts`（模板需 `{output}` 与 `{text_file}`/`{text}`，输出 16-bit 单声道 PCM WAV）。`auto` 按顺序选第一个就绪 Provider，显式 Provider 失败不回退、不写会话事件；浏览器录音转 16 kHz 单声道 PCM16 WAV 后上传，助手消息可分段朗读/停止，设置页「接入与扩展」可管理 Provider、选择偏好、试听与准备本地模型；8 MiB 上限、密钥只存 `<dataDir>/voice` 且接口只回脱敏状态 |
| **动态 UI 插件** | `<dataDir>/plugins/<name>/plugin.json` 的 `contributes.ui` + `<name>/ui/`（旧 `<dataDir>/ui-plugins/<name>/` 仍兼容） | `GET /api/periphery/ui`；`GET /api/periphery/ui/{plugin}/{asset}`；`GET /api/plugins`；设置 → 插件节 | 仅静态文件、拒绝路径逃逸，响应带严格 CSP；在设置页插件列表点击对应插件行后，用独立面板弹层中的 `sandbox="allow-scripts"`（无 `allow-same-origin`）iframe 渲染；模式通过 `plugins:` 引用外部插件时会按模式激活并在缺失时报错 |
| **Forge 绑定与轮询** | `<dataDir>/forge/bindings.json`；token：环境变量 `GITHUB_PAT`/`GITHUB_TOKEN`/`GH_TOKEN` 或 `GITLAB_TOKEN`/`GL_TOKEN`、`H_AGENT_CREDENTIALS`、GitHub 凭据文件 | `h-agent forge list\|bind\|refresh\|remove`；`GET/POST /api/periphery/forge/bindings`、`POST /api/periphery/forge/bindings/{id}/refresh`、`POST /api/periphery/forge/refresh`、`DELETE /api/periphery/forge/bindings/{id}` | 通用 URL 解析：GitHub `/pull/<n>` 与 GitLab（含嵌套 group）`/-/merge_requests/<n>`，自动推导 GitHub/GitLab（含自托管）API 基址；轮询归一化 state/draft/branches/author/mergeable 并记录 `lastError`；后台线程每 60s 刷新全部绑定；`h-agent pr --publish` 仍保留 GitLab provider |
| **CUA 策略与活动流** | `<dataDir>/computer-policy.json`、`<dataDir>/computer/activity.jsonl` | `computer` 工具；`GET /api/periphery/computer`、`PUT /api/periphery/computer/policy`、`DELETE /api/periphery/computer/activity` | 策略 `mode: allow-all\|allowlist`，`allowedApps`/`allowedWindows` 支持大小写不敏感 `*`/`?` 通配；`authorizedApps` 按进程、`authorizedWindows` 按窗口标题（`*`/`?` 通配）持久授权允许控制，命中其一即可，默认关闭 `allowSystemInput`，未授权时写类动作返回 `computer_input_disabled`；写动作前必须先观察窗口（`computer_observe_first`），动作后标记待复观察，取消/出错会释放按住的鼠标键盘（`action=release` 也可手动释放）；拒绝返回 `computer_denied` 并写活动日志；设置页可编辑全部策略字段、查看/清空最近 100 条活动 |
| **SDK stdio 入口** | 无额外文件（复用 `<dataDir>/sessions/*.jsonl`） | `h-agent sdk [--workspace --data-dir --model --mode]` | 每行一个 JSON-RPC 2.0 帧的嵌入接口；会话新建/恢复/关闭、异步 prompt、流式 delta/事件通知、取消、排队、工具清单；统一编辑器桥接（`editor/context`、`workspace/changes`、`workspace/diff`，复用 HTTP 侧 git diff 实现）；默认 `read-only`，宿主无需 HTTP/WebSocket |
| **PTC 脚本语义** | 会话日志 `workflow/run` 与工具 `meta.scriptRun`；后台作业 `<workspace>/.h-agent/runs/<id>/run.json`（`kind: ptc`） | `run_script` 内的 `phase(name, detail?)`、`log(message, level?)`；`runInBackground`、`job`、`cancel`、`list` 控制参数 | 脚本结果带 `stopReason`（`completed`/`cancelled`/`timeout`/`error`/`limit`）与结构化 `value`；进度 `phases`/`logs` 各保留至多 128 条并报告 `droppedProgress`；`Host` 装配通过 `Runtime::bind_cancel` 把会话取消令牌接到脚本探针；`runInBackground: true` 立即返回 `jobId`，后台运行带独立取消令牌与租约心跳，轮询 `job`、取消 `cancel`、列出 `list`，也可被 `job action=runs kind=ptc` 与 `job kill` 观察；内层调用明细存于 run record，不重放为主会话实时事件
| **桌面/终端/Office 补充工具** | 无额外存储 | `computer`、`pty`、`office_render`、`office_recalculate` | `computer` 见上；`pty` 按 agent 所有权隔离会话、单活跃发送（`pty_send_active`）并报告等待原因（`ready`/`output`/`session_exit`/`timeout`/`inferred_idle`/`stdin_read`/`accepted`）；Linux 上安静窗口后通过 `/proc` 判断前台进程组是否阻塞在 `read(0)`/`readv(0)`，是则返回 `stdin_read` 与 `meta.inputWaiting=true`，其他平台回退为 `inferred_idle`；`office_render` 用本机 LibreOffice 把 docx/xlsx/pptx 渲染为 pdf/png 到临时目录并报告缺失字体，绝不修改输入；`office_recalculate` 在临时 profile 中重算 xlsx 公式并输出可读副本 |
| **前端与安装向导** | 同一次安装写入 `<target>/.h-agent/integration.json`，可另写 `.h-agent/connectors.json` | 设置 → 接入与扩展；`install-agent.mjs --features periphery --connectors feishu,github` | 所有外围面板都在设置页内：连接器、Webhook（含投递日志）、IM（认证/字段路径/模板/自动回发/测试发送）、分享（view/chat/复制/撤销）、Forge、桌面策略、语音 Provider 管理与试听（选择偏好、准备本地模型、错误提示）与助手消息朗读按钮；安装向导把 `periphery` 作为可选功能，选中后会询问要登记的连接器并生成 `h-agent connector install` 命令 |

## 相关文档

- [内核基础功能清单](32-kernel-basics.md)
- [h-agent-kernel README](../../crates/kernel/README.md)
- [runtime 装配层 README](../../crates/runtime/README.md)
- [HTTP/WebSocket 协议契约](../contracts/api.md)
- [扩展最小样例](30-extension-recipes.md)