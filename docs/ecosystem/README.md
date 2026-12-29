# 23 开源生态 —— 对树外的人承诺什么，不承诺什么

状态：已交付，2026-11-29；2026-12-07 复核，基线仍是写作时的公开树 `c2bbe74`，复核时仓库 HEAD 为 `5a7ac14`（HEAD 以 `git log -1` 为准）；文中的命令与文件可以在这棵树上复核。

这篇文档回答一个比“怎么加插件”更大的问题：**当一个人不读 Rust 源码，只依赖 `H-Agent` 的文档、事件、命令和协议来写东西时，哪些部分不会在下一次提交里悄悄改变？** 这棵树的目标是性能、开源生态和完整的 agent 能力，但生态不是把 API 数量堆上去；生态是让别人敢在你的接口上投入时间。所以这里先划稳定面，再说扩展点，最后说不承诺的部分。

## 1. 稳定契约：会先改文档，再改代码

下面这些面被 `docs/contracts/`、`tests/conformance/` 和 `tools/archcheck` 共同约束。改它们不是普通重构，必须先改冻结文档、再改实现、最后让语料变绿。

| 面 | 冻结在哪里 | 承诺的形状 |
| --- | --- | --- |
| 事件日志 v1 | [contracts/events-v1.md](../contracts/events-v1.md) | 信封、`seq`、`turn`、时间戳与各事件载荷；读取器必须能重放旧日志 |
| CLI 文本与退出码 | [contracts/cli.md](../contracts/cli.md) | 命令名、帮助文本的可解析部分、`0/1/2/130` 的含义 |
| HTTP / WebSocket | [contracts/api.md](../contracts/api.md) | 路径、状态码、帧形状；前端和外部客户端按它写 |
| 插件协议 | `crates/plugin/src/protocol/mod.rs` 的 `PROTOCOL_VERSION` | 当前为 `1`；握手、请求/响应、错误码和工具描述都在这个版本内 |
| 技能与工作台 | `h-agent-skill`、`h-agent-workbench` | `SKILL.md` 的 frontmatter、目录发现顺序、工作台 `WORKBENCH.md` 的字段 |
| 市场包 | `h-agent-market` 的 bundle 格式 | `h-agent market pack` 产出的目录/清单可被 `install` 读取；安装只落文件，不执行代码 |

三条兼容规则比表格本身更重要：

1. **事件 v1 只增不改。** 新事件类型可以加；已有字段的含义不能改，已有字段不能删。读取器遇到不认识的类型必须能跳过，而不是拒绝整条日志。
2. **插件协议按版本谈。** 主机在 `initialize` 里报 `PROTOCOL_VERSION`；不匹配的插件必须在握手阶段被拒绝，而不是运行到一半才崩。加字段可以，改已有字段的语义要升版本。
3. **配置缺失即默认，显式零即零。** `config.json` 的新段必须能被没有它的旧文件加载；`0` 在容量类配置里是“不设限”，不是“没填所以用默认”。这条规则是 `crates/config` 的测试在守的，不是口头约定。

## 2. 扩展点：现在就有的入口

### 插件

```bash
h-agent plugin new hello                 # 生成一个能握手、能调用一个工具的插件
h-agent plugin new mytool --runtime ts  # TypeScript 入口（Node 擦类型运行，无需构建）
h-agent plugin new mypy --runtime python
h-agent plugin dev hello                 # 保存文件后自动重启子进程并重新握手
h-agent plugin import <path>             # 导入其他 agent 的插件包（Claude Code / Codex / Gemini CLI / Qwen Code / Kimi Code / DSH / Cursor / OpenCode / Windsurf / Continue / Roo / Cline / Copilot / Kiro / Goose / OpenHands / VS Code 扩展 / JetBrains / Dify / Coze）
h-agent plugin list                      # 看已安装的插件、运行时和状态
h-agent plugin start hello               # 启动并打印握手
h-agent plugin call hello hello --args '{"name":"world"}'
h-agent plugin stop hello
h-agent plugin doctor                    # 插件根目录，以及机器上有哪些运行时
```

`new` 默认写 Node 插件，`--runtime ts`、`--runtime python` 和 `--runtime exec` 分别写 TypeScript（清单仍为 `runtime: "node"`、入口 `index.ts`，需要 Node ≥ 22.18 / 23.6 或 24+ 的类型擦除）、Python 与原生可执行插件。生成目录自带零依赖 SDK：Node/TS 是 `sdk.mjs` + `sdk.d.mts`（导出 `startPlugin` / `definePlugin`，处理逐行 JSON-RPC 帧、id 回显、握手、工具分发、异步 handler 与 shutdown），Python 是 `sdk.py`（`serve_plugin(name, version, tools, call_tool)`）。生成的插件不是空壳：它回答握手并暴露一个工具，所以上面这条 `call` 在生成后就能跑通。`h-agent plugin dev` 轮询插件目录（忽略 `node_modules` 等缓存），在文件变化并稳定后停止旧子进程、重新启动并握手；编辑导致启动失败时打印错误并继续监听，下一次有效保存自动恢复；`--once` 只握手一次后退出，`--json` 逐行输出 `ready` / `reloaded` / `error` 事件。面板 `ui/` 资产指纹写入插件目录的 `ui.revision`，设置页在面板打开期间低频轮询目录并在 revision 变化时原地重载 iframe；原生 `contributes.client` 同样带 `client.revision`，Web 运行时在入口、CSS 或修订变化时先卸载上一代贡献，再用修订化 URL（含相对 import 依赖图）加载新代，旧 v1 清单回退使用插件版本。`h-agent plugin doctor` 只探测机器上真实存在的运行时，不猜；`h-agent plugin import` 的报告带 `compatibility`（探测依据、适配等级、缺口与版本来源），原生、声明式、DSH 子集和混合包各自有可解释结论。

插件是**独立进程**，通过 stdio 上的 JSON 协议与主机通信。主机的工具注册表在会话建立时装配；一个会话的插件集合不会在 turn 中途变化。这是有意的：运行中的 agent 不应因为磁盘上多了一个目录就换掉工具。

兼容导入不改变这个进程边界。`h-agent plugin import <path>`（`<path>` 可为插件目录、单个 Dify/Coze/Goose/Kiro 的 `.yml`/`.yaml`/`.json` 文件、本地 `.tar`/`.tar.gz`/`.tgz` 或 VS Code `.vsix` 归档，或 `npm:<pkg>[@version|tag]`、`github:owner/repo#ref`、`git+<url>#ref`、tarball URL 与裸 npm 包名；远程源在导入时下载，npm 校验 SHA-1/sha256，`update` 按记录的规格重新获取）把外部包拆到 H-Agent 已有的原生位置：技能与外部 `agents` 进 `<dataDir>/skills`（外部 agents 同时落为 `<dataDir>/experts/*.md` 原生专家，强制其映射后的 `tools` allow-list 与 `model`），外部 `commands` 同时提供生成技能、Web 斜杠菜单条目和 `command_<slug>` 工具（展开 `$ARGUMENTS`/`$N`/`` !`cmd` `` 行内 shell，并把 `allowed-tools` 限制到调用它的那一轮），MCP 进 `config.json`（含 `includeTools`/`excludeTools` 过滤），context、Gemini `excludeTools` 和三类钩子（`UserPromptSubmit -> before_turn` 可阻断或追加 context）由生成的 Node 适配器通过标准插件协议提供。它识别 H-Agent 原生插件、Agent Plugins 1.0 / OpenAI Codex、Claude Code、Gemini CLI、DSH / Cordis bundle，以及 Cursor（`.cursor-plugin/plugin.json`、`rules/*.mdc`）、OpenCode（`opencode.json(c)`、`.opencode/`）、Windsurf/Devin（`.windsurf`/`.devin`）、Continue（`.continue/`）、Roo Code（`.roo`/`.roomodes`）、Cline（`cline.plugins`/`.cline/`）、GitHub Copilot/VS Code（`.github/plugin/plugin.json`、`.github/{prompts,agents,instructions,skills}`、`com.github.copilot/`）、VS Code 原生扩展（目录或 `.vsix` 归档；`contributes.languageModelTools`/`chatParticipants` 与 `vscode` shim）、JetBrains（`plugin.xml` 元数据/action 索引）、Qwen Code（`qwen-extension.json`）、Kimi Code（`kimi.plugin.json`）、Kiro（`.kiro` agents/steering/skills/hooks/MCP）、Goose（`recipe.yaml`/`.goose/recipes`）以及 OpenHands（`.openhands` microagents/skills/agents/hooks/MCP）、未命中专属格式时的通用 Agent 包兜底（`AGENTS.md`/`SKILL.md`/MCP/hooks 等通用目录约定）以及 Dify/Coze 导出（提示词与节点大纲生成技能）；导入器不执行源包，`.h-agent-import.json` 记录它拥有的技能、MCP、命令、过滤规则、DSH/Cline/OpenCode 运行时条目和钩子，`--force` 只事务替换自己创建的目录。Cline AgentPlugin、OpenCode 与 VS Code 扩展代码由适配器随附的 `vendor_runtime.mjs` 在独立 Node 子进程中加载（未构建 TS/TSX 同样使用内置 sucrase），支持注册工具与 `beforeRun`/`beforeTool`/`afterTool`、`tool.execute.before/after`、`vscode.lm.registerTool` 等常用钩子，未知 API 方法记录 warning 并安全忽略；TUI/GUI/RPC、VS Code 编辑器/UI、模型参数改写等宿主专有扩展不迁移。

DSH / Cordis bundle 额外支持一个进程外运行时子集：解析 `dsh.bundle` patch YAML（`insert`/`disable`/`remove`）与 `dsh.server`，把可加载的 Node/JS 模块复制进适配器插件，生成 `cordis_runtime.mjs` 与 `@deepseek-ai/{dsh-tools,cordis,schemastery}` shim，把 `ctx.tools.register`、工具守卫、`tools/pre-execute`、`tools/post-execute`、`agent/pre-step` 经 JSON-RPC 桥接到 H-Agent 的 after-list-tools / invoke / before_tool / after_tool / before_turn 钩子。它不是完整的 Cordis 服务图：未构建的 `.ts/.mts/.cts/.tsx` 由随插件 staging 的内置 sucrase 3.35.1（`sucrase.bundle.cjs`）在加载模块时转译，覆盖 enum、泛型、`satisfies`、JSX 等完整 TS/TSX 语法，JSX 走 automatic runtime 指向 `@h-agent/cordis-jsx-runtime`（插件自带 React 时优先使用其 `react/jsx-runtime`，没有则返回普通元素描述）；Node 22.15+ 通过 `module.registerHooks` 加载，22.13–22.14 走 `module.register` 加载线程，只有 sucrase 缺失或旧 Node 才回退到 `stripTypeScriptTypes` / 本地 `typescript`/`esbuild`。未知服务以惰性 no-op 代理降级而不崩溃，`ctx.tools.restrict` 真正裁剪工具面，`presentAs` 支持 `native`/`ptc`/`both`（`ptc` 工具从原生 schema 隐藏并拒绝直接调用，只能在 `run_script` 脚本里调用），`before_tool` 的 `ask` 透传宿主审批面板（同意才执行、拒绝/无审批则 deny），`systemPrompt.register` 文本在 `before_turn` 注入独立 context，`config` 中的 `!!js` 表达式（含 `!!js/function`、`!!js/regexp`）与动态/非布尔 `disabled` 条件都在条目挂载前由运行时求值（静态 `disabled: true` 在导入时剔除，动态条件为真时跳过挂载）。声明 `dsh.client` 的 Web 客户端 bundle 会复制为导入插件的 `client/h-agent-dsh-bundle.js`（同目录的相对 chunk/静态资源一并复制进 `client/`，单文件上限 16 MiB，sidecar 上限 512 文件 / 32 MiB）并生成 `client/h-agent-dsh-client.js`（清单写入 `contributes.client.entry`）：运行时在浏览器里模拟 `window.__ModuleLoader__` lazy-CJS（多个适配器并发激活时通过页面级队列串行求值，避免全局加载器互相覆盖）、React/jsx-runtime、`@deepseek-ai/dsh-client-ui-slots/client`、`@deepseek-ai/dsh-client-store`、`@deepseek-ai/dsh-client-ui-primitives/client`（`Switch`/`Checkbox` 渲染为可点击的 `role="switch"`/`role="checkbox"` 控件，`Input`/`SegmentedTabs`/`StateDot`/`TerminalBlock`/`DetailDocument`/`Toast`/`Modal`/`Portal`/`Menu`/`MenuItemButton`/`ConnectionIndicator`/`ShortcutKeys`/`Tag` 也有可交互渲染，`Icon*`/`PluginArtwork*`/`FishLogo` 渲染为内联 SVG 图标，`Tooltip` 附加 `title`，`useDismissOnOutsidePointer`/`useModalLayer`/`closeTopModal`/`isBehindModal`/`writeClipboard` 提供真实交互行为，槽位 props 的 `useDocumentPortal` 返回可渲染 Portal 组件），槽位组件渲染失败时诊断会带上槽位名与条目 id，`shortcuts.register` 条目带 `keys`/`aria` 字段；把 `sidebar.panellist`/`main`、设置项、插件详情、输入区、用户正文与侧栏等常见 DSH 槽位映射到 H-Agent 原生槽位（`uiConversation.userText` 注册的规则与 `conversation.user.text.node` 组件经原生 `conversation.user.text` 槽位合成为用户正文渲染）；未映射槽位与未知 `@deepseek-ai/dsh-*` 模块按惰性兼容代理降级并记录在 `globalThis.__H_AGENT_DSH_CLIENT__`（DSH 外壳与上游设置/侧栏包内部结构槽单独记入 `structuralSlots`；`remote.pluginManager` 的 `listBundles`/`listPlugins`/`setBundleEnabled` 已桥接到 H-Agent `/api/plugins` 与 enable/disable 接口，`pluginInventory`、`modules.entries`（state/retry）、`configForms`、`layout.selectPanel`（导航到 `#/p/<plugin>/dsh-panel-<id>`）和 `remoteAccess.whenAccess` 的 generator disposer 也已接通，`readBundleDetail` 由 `/api/plugins` 的插件说明、工具、权限与项目页合成 Markdown 详情，`setPluginEnabled` 与包级启停共用接口，`removeBundle` 调用 H-Agent `POST /api/plugins/{name}/remove` 卸载插件包，`inspect`/`installBundle` 先 dry-run 再经 H-Agent `POST /api/plugins/import` 导入本地插件目录、归档、npm/git/注册表规格或 tarball URL（支持 `registry` 覆盖），`updateBundle` 在指定版本时以 `name@to` 重新导入、否则经 `POST /api/plugins/{name}/update` 从记录的源码重新导入，`registries` 报告 npmjs 与 npmmirror 回退源，`listVersions` 查询 npm registry 列出可更新版本，`pluginRegistryProbe.fastest` 对两个 registry 竞速，`cancelInstall`/`waitForInstall` 报告没有 DSH 安装事务，`configForms.describe()` 提供带 `ui-settings` namespace 视图的合法 store；本地事件总线让 `ctx.on`/`ctx.emit` 与 `remote.$on`/`$emit` 同进程互通并通过页面级 `h-agent:dsh-event` 在多个适配器间转发，`plugin-manager/changed`、`connection/reset` 与设置变更广播走该通道，`modules.entries.retry` 触发 `connection/reset` 事件，`remote.$host.isLoopback` 报告本机连接，`modules.entries.releaseChange`/`dismissRelease`、`configForms.developerTools` 与 `connection.reconnect` 提供本地状态，`remote.settings.describe` 返回合法文档（`namespaces` 含 `ui-settings` 视图、`writable: true`、`hasDocument: true`），`remote.settings.mutate` 按 revision 校验写入 `ui-settings.enabled`（`set`/`unset`，持久化到页面 `localStorage` 的 `h-agent.dsh.ui-settings` 并通过 window 事件跨插件同步），`openSettingsDocument` 导航到 H-Agent 设置页并返回 `opened: true`，`configForms.describe` 提供带 `ensure` 与 `hasDocument` 的 describe 面，`configForms.get("ui-settings")`/`developerTools` 与共享 `ui-settings` 状态同步（未服务的 namespace 返回 `unavailable`，`whileServed` 跟随 served 集合注册/撤销），`shortcuts.register` 把条目发布进 `catalog` store；其余未桥接宿主服务仍按惰性代理降级并记入 `inertServices`/`inertServiceCalls`），插件卸载时撤销全部槽位与样式。非 Web/无法解析的 `dsh.client`、超过 16 MiB 的客户端 bundle/资源或超过 sidecar 预算的客户端目录仍会保持 `partial: true` 并给出 warning；含裸 `import` 的 ESM 客户端 bundle 会被改写到生成的 `h-agent-dsh-shims/`（未知命名空间成员按源码访问补齐），缺失模块与未知服务在运行时以惰性兼容代理降级并记入 `diagnostics`。外部 agent 定义落为原生专家并强制工具隔离与模型；需要完整进程内语义的部分仍须手工改写为 H-Agent 插件。

除了工具、提示词与钩子，声明 `providers` 能力的插件还能回答 `providers/list`，向宿主贡献模型平台定义（`openai` / `responses` / `anthropic` 三种线协议之一）。`ProviderSpec.auth` 默认是 `host`（凭据在宿主面板填写）；设为 `plugin` 时，声明 `providerAuth` / `providerMiddleware` 的插件自己负责设备码 OAuth 登录、账号池、令牌刷新与每请求凭据，宿主只通过 `providers/auth/*`、`providers/accounts/*` 与 `providers/request/prepare` 这条通用 JSON-RPC 通道调用它：`h-agent plugin auth ...`、`h-agent plugin accounts ...`、`h-agent plugin sync-providers <name>` 与 `h-agent plugin providers <name>` 是现成入口。声明 `providerModels` 的插件还能用 `providers/models/list` 提供可刷新的动态模型目录（同步配置时替换静态 `models`），声明 `providerRetry` 的插件通过 `providers/request/failure` 对失败请求给出重试/退避/错误码建议，声明 `providerStatus` 的插件通过 `providers/status` 向设置页自定义平台列表提供原生状态卡（等级、摘要与最多 16 条明细）；三者分别解除“模型目录写死”“重试只看 HTTP 状态表”和“插件状态只能在 iframe 里显示”的宿主限制。`providers/request/failure` 的失败归类也覆盖宿主自带的非插件平台。声明 `httpRoutes` 的插件可以通过 `http/handle` 响应宿主同源转发的 `/api/plugins/<name>/route/*` 请求；清单的 `contributes.client` 声明原生 ES 模块客户端（相对 `<插件>/client/`，`GET /api/periphery/client/<name>/<asset>` 同源公开分发（与静态 `ui` 资源相同，因浏览器 `import()` 不能附带 Bearer 头；插件工具与路由仍鉴权），无 iframe 沙箱 CSP），Web 端运行时加载模块并开放设置分区、独立页面、侧栏、输入区、插件行详情、工具视图、模型选项、右栏页与标题槽位，同时支持 `ctx.effect` 自动登记/撤销副作用、`ctx.locale` 词典注册、`ctx.modelDirectories` 模型目录、`ctx.sidebarRight` 右栏开关、`ctx.remote.workspaceFiles` 当前会话文件桥接，以及模块导出/注册的 `presets`、`widgets`、`planMode`、`codemode` 四类扩展；停用插件会按 DSH 卸载语义撤销全部贡献（含旧 `contributes.ui` 静态面板入口与已打开面板层）；清单还支持通配 `"*"` 权限与显式 `command` argv runtime。插件返回的凭据材料只用于本次 HTTP 请求，不写进 `config.json`，宿主内核不知道任何订阅线路细节。协议细节见 [crates/plugin/PROTOCOL.md](../../crates/plugin/PROTOCOL.md)。

### 市场包

```bash
h-agent market search <keyword>
h-agent market install <name>
h-agent market install <name>@<version> --force   # 升级并保留回滚快照（最多 5 个）
h-agent market rollback <name>                    # 换回最新快照
h-agent market rollback <name> --snapshot 0001    # 换回指定较旧快照
h-agent market verify <name>
h-agent market remove <name>
```

`install` 解包到 `<dataDir>/market`，并把包里的插件目录接到插件根。它不运行安装脚本，也不改用户的 `PATH`。一个包能做什么，在 `pack` 的清单里已经写死；装完之后能调用什么，由插件协议决定。`--force` 是事务性替换：先校验新 tarball 并完整解包，再移开旧目录；旧版本若被用户改过则拒绝替换，任何一步失败都会恢复旧目录和安装记录并提示旧版本未变。替换成功后旧版本保存在 `<market>/.previous/<name>/snapshots/<id>/`（每个 bundle 保留最近 5 个，旧版扁平目录按 `0000` 读取），`rollback` 校验当前安装与快照后换回所选快照（默认最新，`--snapshot <id>` 指定较旧快照），并丢弃所选及更新的快照；被编辑过的当前文件或快照会让回滚拒绝。索引保留历史版本，所以显式安装旧版本仍是另一条回滚路径；`name` 不带版本只在索引里只有一个版本时成立（不支持区间，也不会替你猜“最新版”）。索引里的 `engines` 字段目前只是发布者声明，不参与解析或安装时的版本约束；插件与宿主的运行时兼容由插件握手里的 `protocolVersion` 强制把关。`list --json` 与 `search --json` 会带 `author`、`homepage`、`kind`、`source`、`signedBy`、`signatureStatus`（搜索还带 `sha256`），`list --json` 另带 `previousVersion` 与 `history`。

### 技能与工作台

- 技能：`<dataDir>/skills/<name>/SKILL.md`，frontmatter 描述名称、触发与工具需求。技能是给模型读的指令，不是可执行代码。
- 技能的扫描根来自配置 `skills.roots`，按顺序拼接（`~` 展开，不落盘改写）。另有 `skills.workspaceRoots`（默认 `false`）：打开后，工作区自己的 `.agents/skills` 与 `.skills` 会追加在配置根**之后**，且只有目录真实存在时才加——一个克隆下来的仓库不能只靠放一个目录就给这次会话塞进指令。打开时启动诊断会逐条列出加了哪个工作区根。随树发布的 `skills/office` 不自动发现：装在哪台机器、哪个前缀下都是猜测，需要时把它写进 `skills.roots`。
- 工作台：`<dataDir>/workbenches/<slug>/WORKBENCH.md`，frontmatter 之后是提示词正文（字节原样）。工作台收窄一个会话可见的工具集合；会话跑在哪个包里由日志里的 `workbench` 事件决定，不是由当前进程的默认值决定。
- 内置六个工作台（`general` / `chat` / `coding` / `writing` / `ptc` / `creator`）始终可达；扫描根里的同名包是**覆盖**，不是替换整个集合。

## 3. 性能：只承诺可复现的数字

这棵树不宣称“全局最快”。它承诺的是：**每个性能主张都能用树里的工具在同一种机器上复现，并且门禁知道自己在容忍什么。**

```bash
make bench-run          # 跑十项指标，和 scripts/bench/baseline.json 对比
make bench-record       # 记录当前平台的一条基线
make bench-check        # 门禁：回归超过容差就非零退出
cargo run --release -q -p h-agent-bench -- -append-profile
```

最后一条是诊断，不是门禁：它把 `session_append_batch` 拆成 no-fsync、每 100 条一次 fsync、每条一次 fsync 三段。若 no-fsync 与 batched 接近，瓶颈在编码/分配；若 per-event fsync 塌陷而 batched 仍高，瓶颈在设备刷盘延迟。**这解释了为什么同一个指标会在不同机器/不同负载下出现数量级差异，也防止把一个环境噪声当成代码回退去“修”。**

性能数字的读法：

- 只比较同一平台、同一构建类型（release）、同一 `rustc` 的记录；跨平台数字只作背景。
- 六个指标各在自己的子进程里测两次，取较好的一次；上一项的页缓存和一次外部负载不会单独决定门禁。
- `value` 是最快阶段，`p50/p95` 是所有阶段的分位；单看 `value` 会掩盖抖动。
- 设备瓶颈的行有绝对 `floor`（`session_append_batch ≥ 25k/s`、`session_replay_10k ≥ 100k/s`），Windows 启动有 `ceiling`（≤ 50 ms，2026-12-25 由 12 ms 放宽以容忍满载开发机）。边界内是环境噪声，越过边界才是回退；与历史值的百分比只作诊断。
- 没有同工具、同模型、同轨迹的 A/B，就不能把“启动快”推广成“agent 循环更快”。启动时间和工具密集型回合是两件事。

## 4. 贡献门禁：提交前必须过的门

```bash
make check
```

它依次跑格式、lint、链接检查、译名检查、架构依赖检查、测试和 bench 门禁。几条容易被忽略的：

- **链接检查**：文档里的相对链接必须能解析；新增文档要进 [docs/README.md](../README.md) 的索引。
- **译名检查**：同一概念在中文文档里用同一个词；不要一边“工作台”一边“工作区”。
- **`tools/archcheck`**：crate 的 import 方向不能反向。生态扩展应落在 `plugin` / `skill` / `workbench` / `market` 这些叶子或适配层，不要让它们反过来依赖 `cli`。
- **`tests/conformance/cases/**` 不改**：那是外部实现用来验证兼容性的语料。实现要过语料，不是语料迁就实现。

## 5. 明确不承诺的部分

- **会话跨版本自动迁移。** 事件 v1 保证读取器能读旧日志；不保证未来某个版本会自动把旧日志改写成新结构。需要迁移时会有独立命令和独立文档。
- **插件热插拔 / 运行中换工具集。** 当前一个会话在建立时装配工具，turn 中途不换。要换就开新会话，或等后续的显式重载设计。
- **崩溃后的自动拉起 / 开机自启。** `h-agent web` 是唯一常驻宿主；`h-agent daemon start/stop/status` 管它的正常生命周期（`daemon.json`、`/healthz`、`POST /api/shutdown`），但不是一个系统服务管理器：宿主崩溃后 `daemon status` 会把旧状态报成 stale，需要 `daemon stop` 清理后重新 `start`。`chat --daemon` 只连接已经启动的宿主，复用它的 runtime、工具与 MCP 连接。日志归属跟着宿主：daemon 回合的日志在宿主的数据目录，不在 CLI 进程里。`session`、`config` 等命令仍走本机数据目录：它们不需要一个活着的宿主，宿主停了也应该能读；把它们全部改道只会让只读命令多一个失败点。`session`/`config` 与宿主的共同点只是同一个数据目录，不是同一条 HTTP 连接。
- **DSH 的 393 包插件 OS。** 这棵树不追求包数量。它追求的是“一个插件协议、一个事件格式、一条可复现的性能门禁”。
- **异步运行时 / tokio 作为默认。** 当前 loop 是同步的；引入 async 会改变取消、审批和日志顺序的语义，必须作为独立 ADR，而不是顺手替换。

## 6. Roadmap：下一步补什么

按“对生态的边际收益”排序，而不是按实现难度：

1. **跨 profile 的显式数据目录**：`daemon start` 目前和 `web` 一样从配置解析数据目录，没有 `--data-dir`；多份配置要切换时，先改 `H_AGENT_HOME` 或配置。
2. **工具密集型 loop benchmark**：现有十项测的是存储、编码和读路径；缺一项“多工具、多轮、带流式”的端到端指标，才能支撑“agent 循环性能”的主张。
3. **会话迁移工具**：独立命令，读旧事件、写新结构、保留原始日志；先有工具再有自动迁移。
4. **OpenTelemetry 导出**：把 turn、工具调用、审批等待变成 span；只导出元数据，不导出提示词与用户内容。

**不做的方向：** 进程内 Provider 适配器注册表。插件贡献平台定义走的是 `providers/list` + `customProviders` 这条数据通道，足以接 OpenAI / Responses / Anthropic 三种兼容端点；订阅类插件需要的 OAuth、账号池与令牌续期由插件自己的进程做，宿主通过通用的 `providers/request/prepare` 中间件拿每次请求的短期材料，因此宿主不需要认识任何具体平台。只有非标准线协议或宿主注入 Rust provider 实现时才需要 `Host::from_runtime` / `RuntimeOptions` 这条注入点，再加一层按名字解析的注册表只会增加抽象。

## 7. 给外部贡献者的最小检查单

在提 PR 之前，至少回答：

- 我改的是稳定契约吗？如果是，`docs/contracts/` 和 conformance 语料是否一起改了？
- 我的新配置在旧 `config.json` 缺席时是什么行为？显式 `0` 又是什么行为？
- 我的插件/技能在握手失败、运行时缺失、目录不存在时，是否给出可操作的错误，而不是静默跳过？
- 我声称的性能数字，是否附了平台、构建类型、命令和原始输出？
- `make check` 是否真的跑过，而不是“应该能过”？

这五个问题答不上来，代码可以先不合；答得上来，这棵树才值得别人把插件和技能放进来。
