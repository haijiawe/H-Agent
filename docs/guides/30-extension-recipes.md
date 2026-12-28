# 30 二次开发的最小样例

> 面向要在这棵树里加东西的人。八条路径按改动成本排列：插件、内置工具、设置页、库级复用
> runtime、插件权限、事件类型、能力包、工具改名。每条都给出一个可运行的文件或一份必改清单。

## 1. 加一个插件

样例：[`examples/plugins/hello/`](../../examples/plugins/hello/README.md)。

它只有一个 `plugin.json` 和一个 Node 入口，工具名是 `greet`。复制目录，改
`plugin.json` 的 `name` 和 `entry`，再改 `callTool` 里的分支。

```text
node scripts/checks/check-plugin-example.cjs
```

门禁会启动样例，走 `initialize` → `tools/list` → `tools/call` → `shutdown`，
并检查 stdout 的每一帧都是 JSON。插件不参与 Rust 构建，没有第二套编译产物。

三条规则：

- stdout 只放 JSON-RPC 帧，诊断走 stderr；
- 每个答复的 `id` 原样回送；
- 工具拒绝执行时返回 `{output, isError: true}`，不是 JSON-RPC error。

## 2. 加一个内置工具

样例：[`crates/tool/examples/echo_tool.rs`](../../crates/tool/examples/echo_tool.rs)。

```text
cargo run -p h-agent-tool --example echo_tool
```

它实现 `Tool::spec` 与 `Tool::call`，注册进 `Registry`，然后直接调用一次。接进
宿主还要两步：

1. 在 `crates/tool/src/builtin/mod.rs` 注册；
2. 在 `crates/tool/src/safety/policy.rs` 的 `DECLARED` 表中给它一个 `Class`；
3. 在 `crates/tool/tests/policy_decisions.rs` 为每个受约束的模式钉一行决策。

没被点名的工具会被兜底策略拒绝。写文件、起进程或问人的工具必须
`parallel_safe() == false`；只读工具才可以并行。

**如果你的工具会改文件**，还有第四步：在 `crates/tool/src/boundary/contract.rs` 的
`is_edit_tool` 里写上它。那一处决定 `verify.after_edit` 会不会在它成功后跑一次 `verify`；
清单只此一份，门面 runner、子代理、team worker 都读它。（此前是两份，已经漂过：一份把
verify 的 `truncated` 传上去，另一份没传。）折叠结果的规则在
`h_agent_tool::Result::with_auto_verify`，`crates/tool/tests/auto_verify.rs` 钉住了它：
缺清单记 `ran:false`、有输出才贴 `[auto verify]`、验证失败不改写编辑成功。

**第 2 步漏了会怎样**：这份代码里真出过一次。`data_inspect` 在默认 21 个工具里，也在
能力包和 CLI 清单里，唯独不在 `DECLARED` 表上——于是 read-only 和 workspace-write 两种
模式下它没有规则、每次调用被兜底 deny：模型看得见、点了永远失败，而没有任何测试报错。
现在 `every_wired_builtin_has_a_class_and_a_pinned_decision` 把三张表绑在一起：
`builtin::all` 的名单 × `policy::declared()` 的分类 × 两个模式的决策表，期望值由
`action_for(mode, class)` 推出而不是抄一遍。改分类就会在这里红。

**不想住进本仓的 builtin 清单？** 那是 fork 的常态，所以装配处有一个口子：

```rust
let options = RuntimeOptions::builder(cfg, provider, model, data_dir, workspace, "workspace-write")
    .tool(Arc::new(MyTool::new()), h_agent_tool::Class::Read)
    .build();
```

`Class` 不是可选的：工具的分类决定每个 sandbox 模式怎么对待它，规则由同一张
`h_agent_tool::action_for` 表算出——和 builtin 用的是同一份，所以扩展不可能比同类
builtin 更松。级别写宽了也没用：read-only 模式对 `Write` 类根本不出规则，兜底拒绝，工具照旧
进目录但每次调用被拒（`code: "denied"`）。两条都在 `crates/runtime/src/wiring/tests.rs`
里（`a_host_can_add_a_tool_without_editing_build`、`an_extra_tool_is_denied_where_the_mode_gives_its_class_no_rule`）。

## 3. 加一个设置页面

样例：[`web/src/components/settings/DeveloperSection.tsx`](../../web/src/components/settings/DeveloperSection.tsx)。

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

要嵌入而又不想学二十几个 crate 的名字，只依赖 `h-agent-kernel`：它是纯 `pub use` 的门面，
`Provider`、`Request`、`Stream`、`Delta`、`Agent`、`AgentOptions`、`EventLog`、`Store`、`ToolRunner` 都在里面。
最小的“自带 provider 跑一个回合”不是示意代码，是 `crates/kernel/tests/minimal_agent.rs`——它编译、也跑：

```text
cargo test --offline -p h-agent-kernel
```

同一道门面也能跑“模型真的调了一次工具”的回合，见 `crates/kernel/tests/tool_turn.rs`：它自己实现
`ToolRunner`、给出一个 `ToolSpec`、让假 provider 发一次 `tool_call`，然后断言 `tool/call` 与
`tool/result` 两行都落进日志。两个细节是为了“不引进新依赖”才存在的，二改时值得知道：

- 零参数工具用 `ToolSpec::of(name, description)`，不要去手写 `schema`。手写要一个 `serde_json::Value`，
  等于为了一个结构体把 `serde_json` 拖进每个宿主；构造器把这份依赖留在 `llm` 里。
- `ToolCall` 是 `ToolRunner::run` 的入参，必须能从门面拿到（`h_agent_kernel::ToolCall`），否则
  二改者写不出一个工具。这类“入参出参要一起导出”的规则在 `crates/kernel/README.md` 有写。

想看着回合跑、或者改一次请求/拒一次调用，也在门面上：`Dispatch`（观察，不能否决）与 `Hooks`
（改写，每次改都落 `hook/rewrite`）。`AgentOptions::dispatch` / `AgentOptions::hooks` 直接赋值即可，
`crates/kernel/tests/host_skeleton.rs` 里有三条可抄的用法。

要在另一个宿主里复用工具装配，用稳定门面：

```rust
let runtime = h_agent_runtime::Runtime::build(
    h_agent_runtime::RuntimeOptions::builder(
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
`h_agent_runtime::wiring::{build, BuildOptions, WiredTools}`，或者用
`Runtime::as_wired` / `Runtime::into_wired` 拿到低层值。

低层那三个名字也在门面上（`h_agent_kernel::{build, BuildOptions, WiredTools}`），所以只依赖
kernel 的宿主同样能装配，不用反过来依赖 `runtime`。要么只加工具，用 builder：

```rust
let wired = h_agent_kernel::build(
    h_agent_kernel::BuildOptions::builder(
        &cfg, provider, "my-model", data_dir, workspace, "read-only",
    )
    .tool(std::sync::Arc::new(MyTool::new()), h_agent_kernel::Class::Read)
    .build(),
)?;
let tools = wired.runner();      // 交给 AgentOptions.tools
```

`crates/kernel/tests/host_skeleton.rs` 把这条路走完并断言：默认工具集装配出来、read-only 回合里
`fs_read` 拿到真内容并落一对 `tool/call` + `tool/result`、`fs_write` 被拒且文件没落盘、`Class::Write`
的宿主工具在 read-only 里同样被拒。`Class` 和 `CallResult` 也是因此才在门面上的——前者是 `.tool()`
的入参，后者是 `impl Tool` 的返回类型。

如果宿主还要跑一轮对话，用 `Host`。它拥有 runtime 和 agent，保证 MCP 客户端与插件
宿主不会在第一次工具调用前被 drop：

```rust
let host = h_agent_runtime::Host::from_runtime(runtime, agent_options)?;
let (result, error) = host.run("总结这个目录");
```

`Host::from_options(runtime_options, agent_options)` 是“先建 runtime 再建 host”的快捷路径；
`host.agent()` 和 `host.runtime()` 仍可拿到两侧，方便取消、快照或诊断。插件 hooks 会安装在
调用方 hooks 之前，所以调用方不要再把 `runtime.hooks()` 自己复制进 options。
`Host::from_runtime` 会把空的 `tools` 填成 runtime 的执行器；如果空 `tools` 的语义是
“这一轮不提供任何工具”（例如无工具工作台），用 `Host::from_runtime_without_default_runner`。

填进去的 runner 就是 CLI 用的那个：`verify.after_edit`（改完文件跑 `verify`，`[auto verify]` +
`meta.autoVerify`）、`search: true` 包的 `core + tool_search` 形状，都在里面；提示词的半边在
`runtime.as_wired().system(base)`（包正文 + 原生工具目录）。别再自己拼这两样——
`crates/cli/src/chat/chat/turn.rs` 与 `crates/cli/src/web/runner.rs` 现在都只调 `runtime.runner()`。
`Host::from_options` / `Runtime::build` 这条路有门面级测试：`crates/kernel/tests/host_skeleton.rs`
（装配、读一轮、写被拒、自带工具、`auto_verify` 透传、无工具宿主拒绝本轮）。

不依赖 CLI 的可运行样例：

```text
cargo run -p h-agent-runtime --example headless_host -- --check
cargo run -p h-agent-runtime --example headless_host -- "回答这个问题"
```

`--check` 只构建 host，不发模型请求；真跑一轮需要先设置 `H_AGENT_MODEL`。
并发、关闭顺序、`into_parts()` 与“无工具”的精确边界见
[`31 Host 边界`](../decisions/31-adr-host-boundary.md)。

### 让一次性命令复用常驻宿主

让一次性命令复用同一个常驻宿主，用 `daemon` 起停，用 `chat --daemon` 发轮次：

```text
h-agent daemon start --addr 127.0.0.1:8420 --workspace . --approve web
h-agent daemon status
h-agent chat --daemon auto "总结这个目录"
h-agent daemon stop
```

`web` 是常驻宿主；`daemon start` 启动它并在 `/healthz` 应答后写 `<dataDir>/daemon.json`，
`stop` 用 `POST /api/shutdown` 让它在在飞回合结束后退出。`chat --daemon` 不再构造本地 runtime，
而是打开宿主的 HTTP API，用 `<dataDir>/token` 鉴权，在宿主上建会话、发消息、轮询事件。日志和
会话锁都归宿主，CLI 进程不碰本地日志。`--approve=always` 会自动放行宿主的审批请求，`prompt`
在终端逐条问，`never` 让宿主拒绝需要审批的工具。

`session`、`config` 等不依赖活宿主的命令仍直接读同一个数据目录：宿主停了它们也应该能工作；
把它们改道只会让只读命令多一个失败点。跨 profile 时通过 `H_AGENT_HOME` 选不同的配置与
数据目录。

## 5. 给插件声明权限

`plugin.json` 的 `permissions` 是闭集：`read_prompt`、`read_tool`、`read_env`、`network`、
`filesystem`、`spawn`（以及表示全量的 `*`）。空数组表示“只贡献工具，不读宿主数据”；写钩子却漏声明对应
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

`read_prompt` 与 `read_tool` 由宿主直接按声明放行；`read_env` 决定是否继承宿主环境变量
（未声明时只保留解释器必需变量）。`filesystem` 与 `network` 不只被记录：宿主有可用 OS
沙箱后端时按权限构造进程隔离（`filesystem` 决定插件目录/私有数据目录/临时目录可写，缺省只读；
缺省 `network` 禁止联网），隔离结果记录 `enforcement`（`full`/`partial`/`none`）。需要 OS
隔离却装不上时 fail closed：模式/宿主跳过该插件并记 note，CLI 命令返回失败；只有显式
`--unsandboxed`（或宿主本身没接执行沙箱、或真实启动探测失败）才退回只做环境隔离并在 notes 中说明。`spawn` 仍是声明：没有可用后端口时，宿主无法在不封死
解释器的前提下阻止子进程；后端不能拒绝子进程而清单未声明 `spawn` 时会产生告警。模式级
`workbenches/<slug>/plugins.json` 可以把权限收窄为清单子集；设置页当前只显示声明/收窄后的权限，
不显示 `enforcement`。托管在线商店不在这个仓库里；市场签名校验使用操作者提供的本地可信密钥环（`--trusted-keys` / `--require-signature`）。

## 6. 加一条事件类型

事件是契约，不是日志格式的自由发挥。`AGENTS.md` 的「我要加东西，该放哪」已经列了那张必改表；
这里补的是它没写到的四处和一条顺序。

1. `crates/core/src/contract/event.rs`：加 `pub const X: EventType = EventType("x/y");`，doc 注释写清
   payload 成员与契约小节号；再加进 `ALL`，并在 `class_for` 里归到 `Durable`（会话事实）、`Live`
   （过程噪声）或 `Capability`。
2. 写者放进循环（`self.emit(turn, step, payload)`）。工具不能 append：它拿不到日志，只能把事实放进
   `tool/result` 的 `meta`，由循环写——`workflow/agent` 就是这么做的。会话级的行用 `turn 0`，回合级
   的行写清 `turn`/`step`。
3. `docs/contracts/events-v1.md` **和** `events-v1.zh.md`：catalogue 表一行、class 表一行、`## 5` 之前
   一个 `### 4.0.NN` 小节，两份文档的类型总数一起改（`fifty-three` / `五十三`）。只改英文那份会被
   `check-translations` 拦下。
4. `docs/planning/agent-gaps.md` 里“事件类型”的计数，以及 `docs/README.md` 的语料计数（与前一条同理，两边数字
   必须同时动）。
5. 想让快照回答这件事，就在 `crates/session/src/history/projection.rs` 的 `apply` /
   `apply_session_event` 加折叠规则；新的快照成员必须带 `#[serde(default, skip_serializing_if = ...)]`，
   否则所有旧 golden 的字节都会变。没有折叠规则的类型会被计成 `skipped`——那是“这个 build 不理解”，
   不是“已经折过了”。

现成的 conformance 用例只读：新类型不需要动 `tests/conformance/cases/`，也不要为了让改动通过去改用例。
要加一条新用例是**新文件**，那就要同步 `crates/core/tests/conformance.rs` 的用例计数和 `docs/README.md`
的语料计数——两处数字一起动。

验证：

```text
node scripts/checks/check-translations.cjs
node scripts/checks/check-doc-counts.cjs
cargo test --offline -p h-agent-core --test contract
```

`contract` 测试拿 `EventType::ALL` 与文档的 catalogue、class 表逐行比对，并检查那个计数词：
“代码加了、文档忘了”是红灯，不靠人记得。

## 7. 加或改一个能力包

包的形状在 `crates/workbench/src/pack/mod.rs`，装配在 `crates/runtime/src/wiring/mod.rs`。

两条硬规则：

- **`tools:` 必填。** 漏了这一行原本会等于“这个 build 的所有工具”，一个只读评审包会悄悄变成能跑
  命令的人格，所以缺 `tools` 是解析错误。要“全部”就显式写 `["*"]`。
- **装配是纯函数。** `missing_tools` 报出包里点了、构建里却没有的名字；`effective_tools` 算出真正
  广播的集合。两者都不读环境，所以失败发生在装配前，不在模型面前。

最小步骤：

1. 写包声明：`name`、`body`（提示词）、`tools`（白名单），按需 `search: true` + `core: [...]`（核心
   直出、长尾走 `tool_search` 按需加载），按需 `mcp` 白名单；
2. 让 `missing_tools` 报一次错——拼错的名字会被指出来，而不是安静地少给一个工具；
3. 工具仍要在 `crates/tool/src/safety/policy.rs` 的 `DECLARED` 表里有一行（一行＝名字、类别、路径），否则兜底策略拒绝它。**包决定
   “看得见”，策略决定“跑得动”**，这两层是故意分开的。

形状的权威描述是 [`15 能力包`](../decisions/15-workbenches.md)。

## 8. 改名或裁剪工具集

工具名是公开契约：模型读它、策略匹配它、计划模式白名单它、前端按它分组。改名要同时动下面这些地方，
漏任何一处都不是编译错误，而是**安全默认值无声变化**：

| 位置 | 漏了会怎样 |
|---|---|
| `crates/tool/src/builtin/**` 里的 `name:` 字面量 | 名字的源头，其余全部派生自它 |
| `crates/tool/src/builtin/mod.rs` 的注册与 `names(options)` | 测试和文档用的排序名单会对不上 |
| `crates/tool/src/safety/policy.rs` 的 `DECLARED` 表（一行一个工具：名字、类别、路径模式） | 从“询问/拒绝”掉进兜底。类别决定三种模式的动作，一行改错会同时移动一批工具，所以决策由 `crates/tool/tests/policy_decisions.rs` 逐条钉住。表经 `pub fn declared()` 暴露成数据，别的 crate 拿它当“这个工具存在”的凭据 |
| `crates/agent/src/loop/agent.rs` 的 `PLAN_TOOLS`（九个只读名） | 计划模式当场变成“什么都不给” |
| `crates/agent/src/context/untrusted.rs` 的 `EXACT` | 该裹 untrusted 标记的输出不裹了，提示注入面变大。首选做法是在工具里覆盖 `Tool::untrusted`（见下），这张表只是兜底 |
| `crates/agent/src/loop/search.rs` 的 `LABELS` 表与 core 列表 | `tool_search` 的中文标签错位，或核心工具不再直出。这张表是数据（`pub const LABELS`），`crates/runtime/src/wiring/tests.rs` 断言每个标签名都能在 `policy::declared()` 里找到，所以改名/删工具时标签会先亮 |
| `web/src/**/approvalRisk.ts` 的 `READ_TOOLS`、`ApprovalDialog.tsx` 的工具分组 | 前端把读当写、把写当读 |

不用改的：`tests/conformance/**` 里的 `"fs_read"` 是历史日志数据，只是字符串，不是登记表——那是
只读目录，改它等于改历史。

验证：

```text
cargo test --offline -p h-agent-tool
pwsh -File check.ps1
```

策略单测按名字断言，所以漏改会在这里先亮，而不是等到线上某次写入没被问。

名单里有两处是**跨 crate 的手写表**——计划模式的 `PLAN_TOOLS` 和信任边界的 `EXACT`——它们离工具本身很远，
改名时最容易漏。所以还有一条接线级检查，跑在真实装配出来的工具集上：

```text
cargo test --offline -p h-agent-runtime the_hand_written_name_lists
```

`the_hand_written_name_lists_name_tools_this_build_wires` 要求这两个表里的每个名字，要么是这次装配真的接上了的
工具，要么是测试里明写的例外（`web_fetch`/`web_search` 只在宿主有网络客户端时存在；`job`/`subagent`/`skill`/
`session_*` 在最小装配里故意不接）。写对了名字但工具没接上，这条先亮。

它也是踩出来的：`is_untrusted` 长期停在改名前的 `read`/`fetch`/`pdf`，于是 `fs_read`、`fs_grep`、`read_pdf`
的工作区内容一直没有被裹 untrusted 标记——安全默认值无声地变成了“不裹”。现在 `EXACT` 只写这次构建真有的
名字，旧拼法留在 `LEGACY` 里，并在注释里说明它不参与校验：多一个死名字不花钱，少一个真名字就漏一次标记。

不过名字表终归是离工具太远的东西，所以信任边界的第一来源是**工具自己**：

```rust
impl Tool for FsRead {
    fn untrusted(&self) -> bool {
        true
    }
}
```

执行器在调用返回处把答案盖到结果的 `meta.untrusted` 上，循环据此决定裹不裹、日志行也据此写；冷恢复只读
日志里那一位，不再自己算一遍。默认是 `false`：只写、只计数、只问人的工具不裹，因为那会把模型的注意力花在
我们自己写的字上。这张表因此只服务两种工具——一个还没实现该方法的第三方 `Tool`，或者一个在这个 crate 里
只剩字符串的名字——加工具时该做的是写方法，不是改表。

`crates/tool/tests/declarations.rs` 要求每个内置工具在这个问题上表态：新工具不进表就 panic，改错就断言失败。

策略表也收成了一张。原来三种模式各写一遍工具名，加一个工具要改三处、还得想清楚哪一档该问；现在是
`policy.rs` 里一行 `(名字, 类别, 路径模式)`，类别（`Read`/`Write`/`Exec`/`Bookkeeping`/`Todo`/`Verify`/
`Script`/`Worktree`/`Network`/`Desktop`/`Lsp`）决定三种模式的动作，“某种模式干脆不给规则、交给兜底拒绝”
与“显式拒绝”是两件事，代码里也分开写着。加工具＝加一行。

代价是类别一改会同时挪动一批工具，而挪动安全默认值是无声的。所以 `crates/tool/tests/policy_decisions.rs`
把三档模式的每条决策单独抄了一遍：改表导致决策变化，先红的是它。

还有一处名字现在只有一个定义：工作区里的 `.h-agent/`。jobs、pty 日志、截图、checkpoint、worktree、
spill 文件全挂在它下面，路径会出现在工具输出里，`worktree` 还按这个前缀过滤 `git status` 的噪音。`crates/tool/src/execution/state.rs` 的 `DIR` 是唯一定义，拼路径走 `state::dir(workspace)`。多段常量（`CHECKPOINT_DIR`、
`ENVIRONMENT_PATH`、`SPILL_DIR`、`WORKTREE_DIR`）没法从常量 `concat!` 出来，所以由同文件的测试钉住：
改了 `DIR` 而漏了它们，测试先红，而不是把一个工作区的状态劈成两个目录。

`config::home_dir()` 里的 `~/.h-agent` 是另一件事：产品自己的根目录，`H_AGENT_HOME` 可以覆盖它，
改名是破坏性的——仓库自己的说法是“这是改名，不是兼容层”，既有本地会话按测试数据处理。

## 9. 换一个索引后端

会话索引（`h-agent index` 背后的那张表）原来只有一种形态：`Store`，绑在 SQLite 上。它现在是
`h_agent_store::Index` 的一个实现，其余同等——接缝只有一处：

```rust
let store: Box<dyn Index> = Box::new(Store::open(options)?);
// 下面全部走 Index::list / stats / search / rebuild / ...
```

`crates/cli/src/admin/index_cmd.rs` 就是这么拿的，它是这个 crate 目前唯一的消费者。换后端＝实现 `Index`
的十个方法，再改上面那一行，其余代码不动。

两件必须先想清楚的事，不是实现细节：

- **分页令牌归后端所有。** `list` 返回 `(rows, cursor)`，游标是后端自己的 token，调用方不许拆开算偏移。
  SQLite 那版是 keyset（`updated_at` + `id`），内存版可以直接用“上一页最后一行的 id”。
- **新鲜度是对日志目录说的，不是对自己的存储说的。** `recorded` / `is_stale` 回答“相对 `data_dir` 里的日志，
  这份投影旧不旧”。一个不读日志的后端只能诚实地说 `is_stale == true`、`recorded == None`，不能假装跟上了。

`crates/store/tests/index_contract.rs` 是模板：里面有一个 90 行的内存后端，和一段两个后端共用的断言
（新建为空 → 写入与覆盖 → 新的在前 → 翻页 → 删除 → 关闭后拒绝）。它同时钉住三件事：契约是对象安全的
（`dyn Index` 能过）、一个不碰 SQLite 的实现能过、以及关闭后的错误仍走 `is_closed` 那个哨兵。改契约时先红的是它。

索引可以整个删掉重建（`Index::rebuild`），所以换后端不需要数据迁移：旧库丢掉，新实现从日志重扫一遍。

## 10. 换一个传输（不开 socket 也能回答）

HTTP 这一侧原本只有一个入口：`accept` 拿到 `TcpStream`，解析、分派、写回都在 socket 上。现在多了一个
数据边界，语义只有一句话：**同一张路由表、同一道 `authorize`、同一次协议检查，连接是可选的。**

```rust
use h_agent_server::{api::{Call, Options}, Server};

let server = Server::new(Options::default())?;
let reply = server.call(
    Call::get("/api/sessions")
        .bearer(token)                                   // authorize 用的就是它
        .header("X-H-Agent-Protocol", "1"),
);
assert_eq!(reply.status, 200);
```

`Call` 是 `method/path/query/headers/body` 五个字段加几个构造器，`Reply` 是 `status/headers/body`
三个字段加 `header()`/`json()`。两者都是纯数据：新传输（内嵌宿主、另一个 listener、测试）自己把字节解析成
`Call`，拿到 `Reply` 再自己写出去，不需要碰 `TcpStream`，也不重新编码。

要换传输，只改一处：`crates/server/src/http/server/runtime.rs` 里的 `route(&self, request, Option<&mut TcpStream>)`。
`dispatch` 现在只是 `self.route(request, Some(stream))`，`Server::call` 是 `self.route(request, None)`。

一个必须接受的限制，也是它诚实的地方：`stream` 与 `terminal` 两条路由要把连接交给协议（WebSocket、
终端），没有连接就**没有**正确行为。它们在有 socket 时照旧接管连接，在 `call` 里返回
`501 not_implemented`，消息里写明“这条路由要把连接交给协议，请在 socket 上回答”。不要把它改成 200
或者空 body——那会让调用方以为回合开始了。

`crates/server/tests/transport_seam.rs` 是这道缝的模板，四个用例钉住两件事：走这扇门拿到的是真答案
（`/healthz` 200、`/api/sessions` 200 且是 JSON），以及这扇门不跳过检查（没凭证 401、凭证错 401、
少协议头 400 `protocol_required`、两条 socket 路由 501 `not_implemented`）。

## 11. 给创建会话加一个字段 / 改一条校验

`POST /api/sessions` 的校验原来是一条 150 行的直线，改一个字段要在里面找位置。现在它是一条**有顺序的清单**：

```text
approved()
  check_workspace()  →  check_profile()  →  check_workbench()
  →  check_no_running_session()  →  check_approve()
```

每个 `check_*` 只回答一个问题、只返回它自己的错误；顺序就是“同时错好几个字段时，调用方先听到哪一个”。
`append_session_start()` 是不做判断的另一半：它只铸 id、写一行 `session/start`、回答摘要。

加一个字段＝三步：写一个 `check_*`（或直接解析成值）、在 `approved()` 里按想要的位置插一行、在
`Approved` 和 `append_session_start()` 的 payload 里带上它。其余代码不用知道。

**顺序是契约，不是风格。** `crates/server/src/http/server/writes.rs` 末尾的 `mod tests` 逐对钉住了它：
每个用例让两个以上字段同时出错，断言先返回的那一个；其中一条还从日志里造出一个“回合未结束”的会话，
证明 `check_no_running_session` 跑在 `check_approve` 之前。改顺序会让这些用例变红——那是对的，
因为客服看到哪个错误变了。

## 共同门禁

```text
pwsh -File check.ps1
```

结尾必须是 `check: ok`。二改用的是同一道门禁：不要为了让改动通过去放宽它（改上限、删用例、跳过一步），
那样下一次就没人能替你验证“契约没被破坏”。

协议改动还要过 `node scripts/checks/check-protocol.cjs`。它检查结构体成员、`Option` 的可选性、
基础类型族，以及 `code`/`status`/`decision`/`kind`/`attachment_kind` 的全部字符串常量。

`node scripts/checks/check-quality.cjs` 是另一道预算：生产 Rust（`#[cfg(test)]` 之前）不允许
`unwrap()`、`todo!`、`unimplemented!` 或 `dbg!`；Web 源码不允许 `any` 类型逃逸、
`@ts-ignore`、`@ts-expect-error`、`@ts-nocheck` 或遗留的 `console.log`。`expect`、`panic`、
`allow`、`unsafe` 和 `eslint-disable` 有数量上限，新增会失败，降低后再把上限调低。
`node --test scripts/checks/check-quality.test.cjs` 用四个夹具验证门禁本身。

## 相关

- [`31 Host 边界`](../decisions/31-adr-host-boundary.md) — 库级宿主的生命周期与并发契约
- [`AGENTS.md`](../../AGENTS.md) — 改任何文件前先读
- [`crates/README.md`](../../crates/README.md) — 「我想做 X，去哪」
- [`crates/tool/README.md`](../../crates/tool/README.md) — 工具边界与策略
- [`crates/plugin/PROTOCOL.md`](../../crates/plugin/PROTOCOL.md) — 插件 JSON-RPC 契约
- [`web/src/components/README.md`](../../web/src/components/README.md) — 组件功能域
