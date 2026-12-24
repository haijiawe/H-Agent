---
dir: crates/plugin
layer: L2
role: plugin host — child processes speaking JSON-RPC 2.0 over stdio, contributing tools, prompts and hooks
public:
  - Host
  - Loaded
  - LoadOptions
  - ProcessIsolation
  - SpawnPolicy
  - PERMISSIONS
  - Manifest
  - Runtime
  - Connection
  - Stopped
  - Error
  - Kind
  - Result
  - Handshake
  - Capabilities
  - ToolSpec
  - ToolOutput
  - PromptSpec
  - Request
  - Message
  - is_valid_name
  - is_hook_phase
  - PROTOCOL_VERSION
  - DEFAULT_MAX_BYTES
  - DEFAULT_TIMEOUT_MS
  - HOOK_PHASES
  - CLOSE_GRACE
may_import: [h-agent-core, h-agent-mcp]
must_not:
  - spawn anything from Host::start or discover — a listing is not consent to execute
  - accept a reply whose id is not the id of the call in flight
  - leave a child running after a timeout, an initialize failure, or a drop
  - read a command line from plugin.json instead of deriving it from runtime plus entry
  - register plugin tools directly into h-agent-tool — the CLI wires names and schemas, calls come back here
gate: cargo test -p h-agent-plugin --offline
---

## 目录

| 目录 | 放什么 |
| --- | --- |
| `host/` | 子进程生命周期与 JSON-RPC 连接：`host/mod.rs` 是 `Host`，`host/connection.rs` 是 stdio 读写与关闭宽限 |
| `manifest/` | `plugin.json` 的解析与名称/运行时校验 |
| `protocol/` | 消息、handshake、hook phase 与协议版本 |
| `shared/` | 插件错误的分类与可重试判断（`shared/error.rs`） |

`src/lib.rs` 只放模块清单和 re-export；旧的 `plugin::connection` 路径由重导出保留。

## 做什么

把一个外部进程变成 harness 的能力来源。插件在自己选的语言里实现 `tools/list`、
`tools/call`、`prompts/list`、`prompts/get`、`hooks/run` 和 `shutdown`，宿主只讲
JSON-RPC 2.0，一行一个对象，UTF-8，`\n` 结尾。协议写在 `PROTOCOL.md`，那份文档是
契约：照它写的插件必须能跑，参考实现 `tests/reference-node/index.js` 就是照它写的。

插件不是 MCP 服务器。MCP 只暴露工具，插件还能交 prompt（系统提示片段）、hook
（回合与工具前后跑，可以改 payload，也可以否决一次工具调用）和工具装饰器；生命周期
也由宿主驱动（`load`/`unload`），不是一个自己要加入的会话。差别在能力，不在线上格式。

`Host::start` 只记下根目录，`discover` 只读 `plugin.json`。两者都不 spawn：列目录不是
执行授权，和 `h-agent-skill` 只读 `SKILL.md` 是同一条纪律，而这里的产物是程序。`load`
才起子进程并做 `initialize`，`unload` 发 `shutdown`、关 stdin、等两秒、再杀。

一个宿主可以读**多个根**（`add_root`）：插件要么被手工放进 `<dataDir>/plugins`，要么被
`h-agent market install` 解到 `<dataDir>/market/bundles`，两条路装出来的都是插件，宿主必须
都看得见，否则 market 那句"install plugin bundles"就止于一个没人加载的目录。market bundles
目录里也可能放着 `kind: skill` / `kind: workbench` 的 bundle——它们没有 `plugin.json`，
`discover` 只读 `plugin.json`，自然不会把它们当成插件。CLI 的
`host_of` 与 chat/web 接线都把 market 的 bundles 目录加成第二个根。**同名出现在两个根里
会被拒绝而不是按顺序挑一个**：两份目录可能是不同的代码，跑错那份比起不来更糟——discover
把两份都撤下、报一条点名两条路径的冲突，`load` 随之拒绝。缺失的第二个根不是错误（多数机器
只走其中一条路）。

子进程死了不靠看门狗发现：下一次调用在写之前 `try_wait`，管道断了就报
`child_exited`，并把最后一行 stderr 附在消息里。没人调用的插件不需要被盯着，而为
「发现故障」存在的线程本身也会故障。

## 公开面

`Host`：`start`/`add_root`/`root`/`roots`/`discover`/`load`/`load_with`/`unload`/`unload_all`/`loaded_names`/`is_loaded`/
`handshake`/`capabilities`/`tools`/`call_tool`/`prompts`/`prompt_text`/`run_hook`/
`all_tools`/`command_line`，以及 `with_logger`/`set_timeout`/`set_max_bytes`/
`set_protocol_version` 和三个对应的读取器。

`Manifest`+`Runtime`（`read`、`command_line`、`is_valid_name`）、`Connection`+`Stopped`
（自己搭测试用）、`Handshake`/`Capabilities`/`ToolSpec`/`ToolOutput`/`PromptSpec`/
`Request`/`Message`/`ProviderSpec`/`ProviderModelSpec`/`ProviderModelCatalog`/
`ProviderFailureRequest`/`ProviderRetryAdvice`/`ProviderStatus`、`Error`+`Kind`（`Kind::code()` 是 CLI 打印的稳定字符串）、
`is_hook_phase`、`validate_provider_models`、`PROTOCOL_VERSION`/`DEFAULT_MAX_BYTES`/`DEFAULT_TIMEOUT_MS`/
`HOOK_PHASES`/`CLOSE_GRACE`。

`Host` 的 provider 相关方法：`providers`、`provider_auth_start`、`provider_auth_poll`、
`provider_auth_complete`、`provider_accounts`、`provider_account_select`、
`provider_prepare_request`、`provider_models`、`provider_request_failure`、
`provider_request_failure_global`、`provider_status`、`plugin_http`。`Runtime::Command` 允许清单用
显式 `command` argv 启动（不经过 shell）；`httpRoutes` 能力对应 `http/handle`；通配权限 `"*"`
由 `Manifest::allows` 视为全部权限。

`Manifest.permissions` 是一个闭集，解析时校验、运行时可查询（`Host::permissions`）：
`read_prompt` 允许 `before_turn` 看到用户消息，`read_tool` 允许 `before_tool`/`after_tool`
看到调用与结果；`read_env` 允许继承宿主完整环境变量，未声明时只保留解释器/系统必需变量；
`network`/`filesystem`/`spawn` 在宿主有 OS 沙箱后端时由 runtime 适配到 `ProcessIsolation` 实际约束子进程（未声明则禁网/只读；Windows AppContainer 下未声明 `spawn` 时作业对象限制活动进程数从而拒绝创建子进程，Linux/macOS 目前只记 note）。需要 OS 隔离却装不上时 fail closed：模式/宿主跳过该插件并记 note，CLI 命令返回失败；只有 `h-agent plugin ... --unsandboxed` 显式退出隔离（或宿主没接执行沙箱、或真实启动探测失败）才退回只做环境隔离；探测失败会打印备注。`plugin start/call/dev` 默认沙箱化；Windows 下 Node 插件会由宿主补 `--preserve-symlinks`/`--preserve-symlinks-main`，私有运行时复制到 `<dataDir>/plugin-runtime`。`Host::load_with(LoadOptions)`
接收模式配置（随 `initialize.params.config` 下发）、显式环境变量、权限交集、私有数据目录与
隔离适配器；`spawn_with_policy` 先应用隔离再设置 stdio 管道，因为 enforcer 可能把命令改写为
重新执行的 wrapper。没有声明对应读权限的钩子阶段会被 runtime 跳过并记一条 note——先给数据
再报错会把一次权限错误变成一次数据泄露。模式级权限名单只能与清单取交集，不能提权。

失败是一个封闭词表，每个码指向不同的人：`unknown_plugin`、`bad_manifest`、
`unsupported_runtime`、`spawn_failed`、`not_initialized`、`protocol_error`、`timeout`、
`child_exited`、`too_large`、`bad_response`，外加 `io`。加一个码是一次带测试的文档
变更，不是调用点随手写的字符串。

### 复跑那次测量

`examples/ipc_cost.rs` 是 §2.3 那组数字的来源，留在仓库里是为了让「跨进程很便宜」
这句话可以被推翻而不只是被引用：

```text
cargo run --release -p h-agent-plugin --example ipc_cost --offline
```

它起一个临时 Node 插件，每档载荷做 2,000 次 `tools/call`（丢前 100 次预热），
同时打印一行**进程内对照**——同样的 `serde_json` 编解码但不过管道。两行相减才是
边界的价钱。它不写基线、不让构建失败：这是给人看的测量，不是 `tools/bench` 那六项
门禁，动它会连带动冻结的基线格式。

先 `cargo build --release -p h-agent-plugin --bin h-agent-plugin-native` 的话，它还会
追加一段**原生插件对照**（`runtime: "exec"`，20 次 spawn 采样）。实测原生启动
p50 约 8.5–9.8 ms、Node 约 43–46 ms，约 5 倍；per-call 地板约减半。两者都不到一次
模型调用的 4%，所以语言不是按性能选的——见 ADR-0003 §2.6。

### 内存是另一根轴，别拿延迟的数字回答它

`examples/memory_cost.rs` 是 §2.7 那组数字的来源。上面全是**时间**，而内存是这次
重写真正的卖点，所以它必须单独量：

```text
cargo build --release -p h-agent-plugin --bins --offline
cargo run --release -p h-agent-plugin --example memory_cost --offline -- 120 3
```

第一个参数是持有秒数，第二个是同时挂几个 Node 插件（用来量**边际成本**）。它打印
自己的 pid 并挂住子进程，你在另一个 shell 里采样它和它的孩子——三个 runtime 用
**同一种方法**量，比较才公平。工作集含共享的映像与 DLL 页，**私有字节才是真实增量
成本**，两个都记。

实测空插件：Node **55.9 MB 工作集 / 19.1 MB 私有**、Python 12.6 / 7.5、原生
4.4 / **0.7**，而宿主自己 6.1 / 1.8。Node 自报 `heapTotal` 只有 6 MB——**另外 50 MB
是「作为 Node」的地板价**，跟作者写了什么无关。三个 Node 插件是 167.7 / 57.5，
**边际成本等于首次成本，一点不共享**。

所以「多插件共用一个解释器」值得量而不是推断：一个 Node 进程装 3 个实例实测
55.6 / 19.7，省 112 MB 工作集 / 37.8 MB 私有。**但共用的代价是崩溃与卡死不再隔离**，
且协议要加 plugin id——那是设计决定，不是顺手能做的优化。

### 三种 runtime 都被真跑过

`node`/`python` 由 `tests/reference-node/` 与十行 Python 冒烟覆盖；`exec` 由
`src/bin/h-agent-plugin-native.rs` 覆盖——那是一个能跑的最小原生插件（echo/fail/fill），
`tests/host_it.rs` 里三个用例走它验证握手、两种失败形状、以及 discover 不 spawn。
在它存在之前 `exec` 只被测过「字符串能解析」，argv 少一段也不会有测试发现。

`node` 还有第四个用例 `a_typescript_entry_runs_with_no_build_step`：`.ts` 入口零构建
跑通（Node ≥ 23.6 擦类型），Node 缺失或过老时走 `skip()` 而不是假 OK。

## 依赖与边界

只依赖 `h-agent-mcp`（`Logger`/`NoopLogger`，宿主必须接受调用方给的日志汇）和
`serde_json`（线上格式）。层位置 L2，向下依赖 L1 的 `h-agent-mcp` 是合法的。

`h-agent-mcp` 的传输（`stdio`/`jsonrpc`/`Conn`）是 `pub(crate)`，公开面只有 MCP 形状的
`dial`/`Client`（`initialize`/`tools`/`call`/`close`）和 MCP 的版本串。要复用它，要么把
它的隐私面撕开，要么把插件协议掰成 MCP 客户端——后者等于让 L1 带上插件知识，两边都
比在这里重写一份 400 行的 stdio 传输糟。所以：日志汇复用，传输自建，结构照抄它已经
证明过的那套（读线程 + stderr 泵 + 退出回收，全部可 join）。

不依赖 `h-agent-core`：它的 `ErrorKind` 是事件日志和 HTTP 信封已经在说的封闭词表，插件
失败在里面没有位置（没有哪个事件类型承载「插件超时」）。等真需要共享 id 类型再接。

**不要做**：不要把插件工具直接注册进 `h-agent-tool`——那会让 `h-agent-tool` 依赖宿主
生命周期。CLI 的接线只把 `<plugin>.<tool>` 名字和 schema 交给注册表，调用时回到
`Host`，见 `crates/runtime/src/bridges/mod.rs` 的 `PluginTool`。

## 不要做

- 不要在 `discover`/`start` 里 spawn：列目录不是执行授权，和 `h-agent-skill` 只读
  `SKILL.md` 是同一条纪律，而这里的产物是程序，更甚。
- 不要接受 id 不匹配的回复。插件若在同一根管道上并发发多个回复，接受「差不多的
  id」等于把一次调用的结果交给另一次调用。
- 不要在超时后等待：杀掉并报 `timeout`。一个忽略过 deadline 的子进程会再忽略一次，
  而调用方的线程被卡住比丢掉它在飞的中间状态更糟。
- 命令只能来自受控形状：`node`/`python`/`exec` 的 argv 由 runtime 与受校验的 `entry`
  推导；`runtime: "command"` 只接受清单里的非空字符串数组（不经 shell），绝不把任意
  字符串拼成命令行。
- 不要在 `plugin doctor` 里硬编探测名单。它曾经无条件探 `node` 与 `python`：只装了
  原生插件的机器上会打印两个谁也不需要的 runtime，而在没装解释器的机器上会报两行
  missing，同时对真正被依赖的那个二进制一个字都不说。探测集合必须从 manifest 推导，
  `exec` 查 entry 文件在不在——**不能拿 `--version` 去探插件**，那不在协议里。
- 不要为了「省一次往返」去改协议或改边界。§2.3 在真栈上测到的是空结果 37 µs、4 KiB
  56 µs、64 KiB 231 µs，相对一次 1,203 ms 的模型调用是 0.003%——一次往返从来不是
  瓶颈，让插件变难写才是代价。反过来也别把它当免费：跟进程内调用比它贵 10–30 倍，
  而且 §2.3 明确说了热循环里几千次小调用该批量化或改用 Rust 写，不是搬动宿主。
- 不要在 `Drop` 之外留下子进程；也不要开无法 join 的线程。
- 不要按调用 spawn。真正贵的是启动：spawn + handshake 实测 36–45 ms，约单次调用的
  1,000 倍。`chat` 整轮持一个 `Host`、只有 `load` 起进程，这条纪律才是保住性能的那条；
  传输方式不是。
- 不要拿延迟的数字回答内存问题。它们是两根轴：一次调用 37 µs 可以忽略，而一个 Node
  插件进程实测 19.1 MB 私有、**第二个又是 19.1 MB**（§2.7）。宿主自己 1.8 MB，所以
  「agent 只用 6 MB」这句话只在**没启用插件**时成立，引用它必须带这个限定词。
- 不要为了省内存把几个插件塞进一个进程，除非同时接受崩溃与卡死不再隔离、并给协议加上
  plugin id。实测能省 112 MB 工作集（3 个插件），但今天「崩一个只死一个」是遏制故事的
  一部分，那是设计决定而不是优化。
