# agent 插件协议，版本 1

插件是一个子进程，在 stdin 与 stdout 上以换行分隔的 JSON-RPC 2.0 说话。每行一个 JSON
对象，UTF-8，以 `\n` 结尾。不美化打印、不带长度前缀、不批量、不用 `Content-Length`
头。行尾的 `\r` 会被容忍并剥掉，所以一个 Windows 编辑器写出的文件不会弄坏插件。

stdout **只**承载协议帧，别的什么都没有。一个走到 stdout 的 `print`/`console.log`/
`println!` 就是一个畸形帧；诊断信息走 stderr，宿主会捕获并记录它，但从不解析它。这是
一个本来能用的插件最常见的失败方式，所以它是本文档的第一条规矩。

本文档就是契约。只照着这个文件写出来的插件必须能用，宿主也不得要求这个文件没有写出的
任何东西。`tests/reference-node/` 下的参考插件就是照它写的；如果两者不一致，其中一定有
一个是 bug。

## 为什么是进程，为什么是 JSON-RPC

插件用什么语言写是插件作者的选择：Node、Python、shell 脚本、Rust。为进程边界付代价的
全部理由就在这里，也正因为如此，传输层是换行分隔的 JSON 而不是更高效的东西。本机实测
一次 stdio JSON-RPC 往返：空结果 80.6 µs、4 KB 118.3 µs、64 KB 343.7 µs（2,000 次往返，
Node 父进程到 Node 子进程，见 `docs/decisions/09-platform-tier.md` §2.3）。对照一次模型往返约
1,200 ms，一次插件调用占一轮的 0.007%：一千次才 80 ms。所以速度**不是**把插件写得更难的
理由——但它是不把插件放进「几千次极小的调用」这种热循环里的理由（§2.3 说的是同一件事：
要么批量，要么就把那一个用 Rust 写）。

## 1. 清单文件

一个插件是一个包含 `plugin.json` 的目录：

```json
{
  "name": "example",
  "version": "1.0.0",
  "description": "它做什么，一行",
  "runtime": "node",
  "entry": "index.js"
}
```

| 字段 | 必需 | 规则 |
| --- | --- | --- |
| `name` | 是 | `^[a-z0-9][a-z0-9._-]{0,63}$` —— 一个 slug，因为它会成为工具名前缀 |
| `version` | 是 | 自由文本；被记录与上报，不参与比较 |
| `description` | 是 | 一行；操作者挑插件时读的就是它 |
| `runtime` | 是 | `node`、`python`、`exec`（由解释器加 `entry` 推导 argv）或 `command`（使用清单里的 `command` 数组作为完整 argv） |
| `entry` | node/python/exec 必需 | 相对插件目录的路径，且不得离开该目录；`command` runtime 不需要 |
| `command` | `command` runtime 必需 | 非空字符串数组，每项不含控制字符；直接作为子进程 argv，不经过 shell |
| `contributes.ui` | 否 | 一个界面贡献：`{ "entry": "index.html", "title": "面板标题" }`；`entry` 相对 `<插件目录>/ui/`，不得逃逸。兼容顶层 `ui` 写法（旧 `ui-plugins/` 布局） |
| `contributes.client` | 否 | 原生客户端模块贡献：`{ "entry": "client.js", "css": "client.css" }`；`entry`/`css` 相对 `<插件目录>/client/`，必须是存在的安全相对路径。宿主通过 `GET /api/periphery/client` 列表与 `GET /api/periphery/client/<name>/<asset>` 同源分发，不套 iframe 沙箱 CSP。`GET /api/periphery/client/*` 与静态 `ui` 资源一样无需 Bearer 令牌（浏览器 `import()` 无法附带认证头；资源是已安装插件代码，不含用户数据），插件的工具调用与 HTTP 路由仍需正常鉴权。原生 UI 在宿主页面 realm 内运行，拥有与内置界面相同的访问能力：真实导入与启用都需要显式高信任确认（CLI `--trust-native-ui`、API/HTTP `trustNativeUi: true`、设置页确认层），未确认时 import/update/enable 均拒绝；`dryRun` 与 `PluginImportReply`/`PluginUpdateReply` 用 `nativeUi` 报告该能力，停用不需要确认 |
| `permissions` | 否 | 权限声明数组；接受 `read_prompt`、`read_tool`、`read_env`、`network`、`filesystem`、`spawn`，或通配 `"*"` 表示全部授予；默认空。`"*"` 是显式放开，不是默认值 |

一个包可以同时是工具插件和界面插件：`runtime`/`entry` 提供 stdio 工具，`contributes.ui`
声明一个在前端沙箱 `iframe`（`sandbox="allow-scripts"`，无 `allow-same-origin`）里渲染的静态面板。
`h-agent plugin new <name> --ui` 会同时生成两者，并由 `GET /api/plugins` 统一列出。

模式通过 `WORKBENCH.md` 的 `plugins:` 列表组合插件：列出某个外部插件名即在该模式激活它，
不列则只有 `config.json` 的 `plugins.enabled` 能全局启用。被模式引用但缺失或加载失败的插件会
让运行时构建直接失败（`requires plugin "<name>"`），不会静默跳过；插件贡献的提示词需要
`read_prompt` 权限，工具以 `<plugin>.<tool>` 注册并走动作审批。

### 权限、模式配置与隔离

| 权限 | 效果 |
| --- | --- |
| `read_prompt` | 允许 `before_turn` 钩子读到用户原话；不允许时该钩子直接跳过 |
| `read_tool` | 允许 `before_tool` / `after_tool` 钩子读到工具名、参数和结果；不允许时跳过 |
| `read_env` | 继承宿主完整环境变量。**不声明时只保留解释器/系统必需变量**（`PATH`、`PATHEXT`、`SystemRoot`、`HOME`/`USERPROFILE`、`TEMP`、`TMP`、`LANG` 等），API key 等宿主密钥不会泄漏给插件 |
| `network` | 允许子进程联网。宿主有 OS 沙箱后端时，不声明则禁止网络 |
| `filesystem` | 允许写入插件目录与私有数据目录（及每进程临时目录）。不声明时以只读方式运行，工作目录是插件目录 |
| `spawn` | 允许启动子进程；Windows AppContainer 沙箱下未声明时作业对象限制活动进程数（插件自身加 wrapper），子进程创建会被拒绝，Linux/macOS 目前只在运行时备注提示 |
| `*` | 通配全部权限；用于操作者明确选择不加限制的插件（等价于同时声明上面六项） |

模式级配置写在 `<dataDir>/workbenches/<slug>/plugins.json`，键必须是该模式 `plugins:` 列出的
外部插件名；每个条目可包含：

```json
{
  "weather": {
    "config": { "units": "metric" },
    "env": { "WEATHER_KEY": "secret" },
    "permissions": ["network"]
  }
}
```

- `config`：任意 JSON，原样放进 `initialize` 的 `params.config`（缺省 `{}`）。
- `env`：显式注入子进程的环境变量（字符串值），即使未声明 `read_env` 也能收到。
- `permissions`：模式级许可名单，只能**缩小**清单已声明的权限——宿主取交集，不能借模式配置提权。
  内置插件、未列在该模式 `plugins:` 中的键、未知字段或未知权限都会在启动任何插件前报错。

宿主为每个插件创建私有数据目录 `<dataDir>/plugin-data/<name>`（`initialize` 的 `params.dataDir`，
也通过 `H_AGENT_PLUGIN_DATA` 提供）。声明 `filesystem` 时可写这里；未声明时该目录只读挂载。
宿主有可用 OS 沙箱后端时按上述 `network`/`filesystem`/`spawn` 声明启动子进程（Windows AppContainer /
Linux Landlock / macOS Seatbelt 等）；需要 OS 沙箱却装不上时 **fail closed**：模式/宿主拒绝加载该插件，
`h-agent plugin start/call/...` 命令直接失败，不会启动不受约束的子进程。只有显式 `--unsandboxed`
（CLI）或宿主本身没有接入执行沙箱时，才退回只做环境隔离，并在运行时备注里明确写明。
`h-agent plugin call <name> <tool>` 与 `plugin start <name>` 默认就带 OS 沙箱（`--sandboxed` 仍接受以兼容旧脚本）。
宿主在启用 OS 沙箱前会做一次带超时的真实启动探测（`os_sandbox_available`）：若机制存在但子进程在容器里
无法启动（探测超时/失败），按“宿主没有可用执行沙箱”处理，退回环境隔离并写运行时备注，避免所有插件加载卡死。
Windows 下 Node 插件在 AppContainer 内会由宿主自动加 `--preserve-symlinks`
与 `--preserve-symlinks-main`（`realpathSync` 无法逐级 lstat 卷根）；非只读隔离时运行时会按
`<dataDir>/plugin-runtime` 准备私有运行时副本，避免向系统级 Node/Python 目录写 ACL 失败。

命令行是**推导**出来的，从不从清单里读：

| `runtime` | argv |
| --- | --- |
| `node` | `node <plugin-dir>/<entry>` |
| `python` | `python <plugin-dir>/<entry>` |
| `exec` | `<plugin-dir>/<entry>`，直接执行（必需可执行） |

一个能指定任意命令行的清单，就是一个能被改成运行任意命令的清单。所以 `runtime` 是一个
封闭集合，拼命令行是宿主的事。

清单在解析期会被拒，用三种码之一；它们刻意分开，因为每种是把不同的人送到不同的地方：

| 拒绝原因 | 码 | 发生了什么 |
| --- | --- | --- |
| `name` 不合模式，或 `version`/`description` 为空 | `bad_manifest` | 作者把插件的身份写错了 |
| `entry` 是绝对路径，或向上爬（`../`） | `bad_manifest` | 这个插件会逃出自己的目录 |
| `runtime` 不是 `node`/`python`/`exec`/`command` | `unsupported_runtime` | 操作者装了这个宿主启动不了的东西；消息里会列出可接受的值 |
| `entry` 缺失或为空 | `spawn_failed` | 文档能读，但没有指名任何要跑的东西 |

`plugin.json` 不存在或不是合法 JSON 都是 `bad_manifest`，并点名那个文件。

子进程以插件目录为工作目录运行，所以它能找到自己的文件。默认只继承解释器与操作系统必需的
环境变量（见上表 `read_env`），并收到 `H_AGENT_PLUGIN_DATA` 指向的私有可写目录；模式
`plugins.json` 的 `env` 用来显式注入插件需要的凭据。不能依赖宿主自己的 API key 等环境变量。

## 2. 生命周期

1. `Host::start(root)` 与发现过程只读清单。**在某个插件被显式加载之前什么都不启动**
   ——列出一个目录并不等于同意执行里面的东西。
2. `Host::load(name)` 启动子进程并发送 `initialize`。
3. 握手成功后宿主发一条 `initialized` **通知**（没有回复）。
4. 宿主调用插件在 `capabilities` 里声明的任何方法，一次一个。
5. `Host::unload(name)` 发一个 `shutdown` **请求**，最多等 500 ms 它的回复，关掉 stdin，
   最多等 2 s 进程退出，然后杀掉它。它会报告退出是否干净。

在 `initialize` 成功之后任何时刻退出的插件，会在下一次调用时被发现，并报成
`child_exited`，同时引用最后一行 stderr。这里没有健康检查，也没有监视线程：没人调用的
插件不需要被盯着，而一个专门用来发现失败的线程本身就是一个会失败的线程。

对未加载的插件调 `unload` 返回「无事可做」而不是错误，第二次 `unload` 是空操作：一个
在析构函数里卸载一次、又显式卸载一次的调用方，行为是合理的。

## 3. 方法

每个请求有 `jsonrpc`、`id`、`method`，可选 `params`。每个回复有 `jsonrpc`、**同一个**
`id`，以及 `result` 或 `error` 二者之一，不能都有。

id 的规矩是精确的：回复的 id 与在途调用不一致就是 `protocol_error`，不是「差不多」。
否则一个把回复多路复用又搞混了的插件，会让一次调用的结果被静默地交给另一次调用。

### `initialize`

参数（后五个字段可选，旧插件可以忽略它们）：

```json
{
  "protocolVersion": 1,
  "client": { "name": "h-agent", "version": "0.1.0" },
  "config": { "units": "metric" },
  "mode": "coding",
  "dataDir": "/data/plugin-data/example",
  "permissions": ["read_prompt", "read_tool", "network"],
  "isolation": { "name": "windows-appcontainer", "enforcement": "full" }
}
```

`config` 来自当前模式的 `plugins.json`（缺省 `{}`），`mode` 是当前模式 slug，`dataDir` 是
插件私有目录，`permissions` 是实际生效的权限（清单声明与模式许可名单的交集），`isolation`
是宿主实际安装的操作系统隔离后端（没有安装时该字段缺席）。这些都只是信息；插件应该按
`config` 调整行为，但不要把敏感默认值硬编码在插件里。

结果：

```json
{
  "protocolVersion": 1,
  "name": "example",
  "version": "1.0.0",
  "capabilities": { "tools": true, "prompts": true, "hooks": ["before_turn", "before_tool", "after_tool"], "providers": false, "providerAuth": false, "providerMiddleware": false, "providerModels": false, "providerRetry": false, "providerStatus": false, "httpRoutes": false }
}
```

`protocolVersion` 必须是 `1`。答别的版本——或者回一个像 `-32000` 这样的 JSON-RPC 错误
——会让宿主以 `protocol_error` 拒绝这个插件并杀掉子进程。不要「大体上」同意：一个 v1 的
宿主和一个差一点点就对上的 v2 插件，会在某个要紧的地方不一致，而不一致会被用户发现。

`capabilities` 是宿主知道**什么不该问**的方式：

| 字段 | 默认 | 含义 |
| --- | --- | --- |
| `tools` | `false` | 插件会答 `tools/list` 与 `tools/call` |
| `prompts` | `false` | 插件会答 `prompts/list` 与 `prompts/get` |
| `hooks` | `[]` | 这个插件运行的阶段；只有 `before_turn`、`before_tool` 与 `after_tool` 存在 |
| `providers` | `false` | 插件会答 `providers/list`，向宿主贡献模型平台（见下文） |
| `providerAuth` | `false` | 插件会答 `providers/auth/*` 与 `providers/accounts/*`，自己管理平台凭据与账号池（见下文） |
| `providerMiddleware` | `false` | 插件会答 `providers/request/prepare`，在宿主每次模型请求前提供短期凭据、baseUrl 或请求头（见下文） |
| `providerModels` | `false` | 插件会答 `providers/models/list`，为贡献的平台提供可刷新的动态模型目录（见下文） |
| `providerRetry` | `false` | 插件会答 `providers/request/failure`，对失败请求给出重试/退避/错误码建议（见下文） |
| `providerStatus` | `false` | 插件会答 `providers/status`，向宿主设置面板提供平台健康状态卡（见下文） |
| `httpRoutes` | `false` | 插件会答 `http/handle`，由宿主把同源 `GET/HEAD/POST /api/plugins/<name>/route/*` 请求转发给它（见下文） |

省略了 `prompts` 的插件永远不会被要提示词。调用一个插件没有声明的方法，是宿主的 bug，
不是插件的 bug。

### `initialized`

宿主发给插件的一条通知：没有 `id`、没有回复、没有参数。它确认握手。插件可以忽略它。

### `tools/list`

参数：无。结果：

```json
{ "tools": [ { "name": "echo", "description": "says it back", "schema": { "type": "object" } } ] }
```

`schema` 是一个 JSON Schema 对象，描述调用时的 `arguments`；schema 缺席被读成 `{}`，
永远不是 `null`。工具名由宿主加上命名空间成 `<插件>.<工具>`，所以插件不可能遮蔽一个
内置工具。

### `tools/call`

参数：`{ "name": "echo", "arguments": { "text": "hi" } }`（`arguments` 默认 `{}`）。

结果：`{ "output": "模型会读到的文本", "isError": false }`

`output` 是字符串，逐字透传——包括首尾空白，因为宿主不编辑模型读到的东西。

`isError: true` 表示调用**跑了而且失败了**：`output` 是模型应当看到的消息。这不是协议
错误。这个区分要紧，因为工具级的失败通常在教模型一件事（「那个路径不存在」），而传输坏
了是在教操作者。所以一个失败的工具必须用 `isError` 回答，而不是用 JSON-RPC 错误。

`tools/call` 返回 JSON-RPC 错误的意思是「我根本没法尝试」——工具名不认识（`-32602`）、
参数不对（`-32602`），或插件内部有 bug（`-32603`）。

### `prompts/list` 与 `prompts/get`

`prompts/list` 参数：无。结果：

```json
{ "prompts": [ { "name": "greeting", "description": "给模型看的一行" } ] }
```

`prompts/get` 参数：`{ "name": "greeting" }`。结果：`{ "text": "一段系统提示片段" }`

提示词是内容，不是代码。宿主按操作者配置的顺序把它们拼起来，从不解释它们。

### `providers/list`

参数：无。结果：

```json
{
  "providers": [
    {
      "id": "subscription-hub__chatgpt-api",
      "label": "ChatGPT API",
      "api": "openai",
      "baseUrl": "http://127.0.0.1:3425/v1",
      "models": [
        { "id": "workbuddy-ai/hy4flash-free", "name": "Hy4 Flash Free" }
      ]
    }
  ]
}
```

插件用这个方法向宿主贡献**模型平台定义**。宿主把它们当作自己的自定义平台（`customProviders`）
同一种东西：`h-agent plugin providers <name>` 可以查看，`h-agent plugin sync-providers <name>`
会把它们写入 `config.json`，之后模型选择器、`h-agent chat --model`、回退路由与自定义平台设置页
都按现有规则工作。

字段的约束与宿主 `customProviders` 的校验一致：

| 字段 | 必填 | 约束 |
| --- | --- | --- |
| `id` | 是 | 必须是 `<插件命名空间>__<本地 id>`，1..=64 个 ASCII 小写字母、数字、`-` 或 `_`，且以字母或数字开头。插件名里的 `.` 等非 `[a-z0-9_-]` 字符在命名空间里换成 `-`；这样插件之间、插件与内置线路之间都不会撞名。 |
| `label` | 是 | 非空，最多 200 字节，不含控制字符。 |
| `api` | 是 | 只能是 `openai`、`responses` 或 `anthropic`。这是宿主当前能说的三种线协议。 |
| `baseUrl` | 是 | `https://`，或本机网关允许 `http://127.0.0.1` / `http://localhost`；不能含空白或控制字符。 |
| `models` | 是 | 至少一项；每项 `{ "id": "...", "name": "..." }`，`id` 非空、无首尾空白、不重复，`name` 可省略。 |
| `auth` | 否 | `host`（默认）或 `plugin`。`plugin` 表示该平台凭据由插件提供，必须同时声明 `providerMiddleware` 能力；`sync-providers` 写入配置时带 `auth: "plugin"` 与 `plugin: "<插件名>"`。 |

**凭据不在这张表里，这是有意的。** `ProviderSpec` 用 `deny_unknown_fields` 解析，带
`apiKey`、`apiKeyEnv`、`headers` 之类的字段会直接判成 `bad_response`：插件进程不能借宿主的
手去读一个它没有权限读的环境变量并发到自己的端点。默认 `auth: "host"` 时 API key 由操作者在
宿主的「自定义平台」面板里填写（存在宿主凭据文件里），或通过宿主的 `H_AGENT_API_KEY` 提供。
插件自己的工具里要探测线路，可以用插件私有数据目录里自己保存的配置；这与宿主发请求用的凭据
是两件事。需要 OAuth 登录、账号池或令牌自动续期的插件改为声明 `auth: "plugin"`，凭据只通过
下面的 `providers/request/prepare` 以短期请求材料的形式交给宿主，不写进 `config.json`。

约束不满足的条目会让整个 `providers/list` 回答被判成 `bad_response`，而不是静默跳过——一个
写错 id 或端点的插件应该在 `plugin providers` 时就看到原因。没有声明 `providers` 的插件
不会被问这个方法。

### `providers/auth/start`、`providers/auth/poll`、`providers/auth/complete`

声明 `providerAuth` 的插件用这三组方法驱动自己的登录流程。`provider` 参数总是宿主的全名
（`<插件命名空间>__<本地 id>`）；宿主会校验命名空间后原样转给插件。凭据（access token、
refresh token、cookie、设备码本身）只能留在插件私有 `dataDir` 里，**不得出现在返回值、日志或
错误消息里**。

- `providers/auth/start` 参数 `{ "provider": "...", "account": "可选账号 id" }`，结果是一个
  `ProviderAuthState`：`{ "flowId", "state": "pending"|"done"|"failed", "url", "verificationUrl",
  "userCode", "account", "message", "pollIntervalMs", "expiresIn" }`。`url`/`verificationUrl`
  与 `userCode` 是给操作者看的指令；`pollIntervalMs` 是建议轮询间隔（0 表示宿主默认），
  `expiresIn` 是剩余秒数（0 表示未知）。
- `providers/auth/poll` 参数 `{ "provider": "...", "flowId": "..." }`，每次调用执行一次上游
  轮询并返回同样的状态结构；完成时插件应把账号原子写入自己的数据目录并把状态置为 `done`。
- `providers/auth/complete` 参数 `{ "provider": "...", "flowId": "...", "code": "..." }`，用于
  需要手动粘贴授权码的流程；纯设备码流程可以返回 `state: "failed"` 并说明改用轮询，这不是
  协议错误。
- 宿主不解释 `url`、`userCode` 或 `message`，只把它们展示给操作者并限制长度；轮询的
  `account` 必须是合法的账号 id（1..=128 个非空白 ASCII 字符，不含控制字符）。

### `providers/accounts/list` 与 `providers/accounts/select`

- `providers/accounts/list` 参数 `{ "provider": "..." }`，结果
  `{ "accounts": [{ "id", "label", "active", "note" }], "activeAccount": "...",
  "rotationStrategy": "manual"|"round-robin"|"", "message": "..." }`。`accounts` 最多 64 项；
  `note` 用于展示脱敏信息（如「API Key」「OAuth · user@example.com」），绝不能带 token 或 key。
- `providers/accounts/select` 参数 `{ "provider": "...", "account": "..." }`，结果
  `{ "activeAccount": "..." }`。账号 id 必须由插件在 `list` 里返回过，否则宿主判为
  `bad_response`。

### `providers/request/prepare`

声明 `providerMiddleware` 的插件在宿主每次模型请求前收到一次准备调用（聊天请求与模型目录
查询各一次）。参数 `{ "provider": "...", "model": "...", "phase": "chat"|"models" }`，结果：

```json
{
  "apiKey": "short-lived-token",
  "authScheme": "bearer",
  "baseUrl": "https://api.example.com/v1",
  "headers": { "X-Client-Version": "1.0" }
}
```

所有字段可选：省略 `apiKey` 时宿主不会回退去读 `H_AGENT_API_KEY` 或凭据文件——插件拥有
凭据，就必须自己给出（或返回 `authScheme: "none"` 明确不带凭据）。`authScheme` 只能是
`bearer`（默认）、`x-api-key`、`x-goog-api-key` 或 `none`；`baseUrl` 只允许 `https://` 或
本机 `http://127.0.0.1` / `http://localhost`，可用来按账号或区域选择网关。宿主会拒绝：

- 超过 32 个 header、header 名超过 64 字节或值超过 4096 字节、含控制字符或换行的条目；
- 由宿主掌控的 header 名（大小写不敏感）：`host`、`content-length`、`transfer-encoding`、
  `connection`、`upgrade`、`te`、`trailer`、`content-type`、`accept`、`authorization`、
  `x-api-key`、`x-goog-api-key`、`cookie`；
- 超过 32768 字节或含控制字符的 `apiKey`。

插件返回错误时该次模型请求直接失败，宿主不会回退到宿主 key。宿主只把准备好的材料交给本次
请求的 HTTP 客户端，不写入 `config.json`、不进入日志或工具输出。宿主侧通过 CLI
`h-agent plugin auth start|poll|complete` 与 `h-agent plugin accounts [select]` 暴露这些能力；
Web 的 `/api/providers/oauth` 也会对 `auth: "plugin"` 的自定义平台委托给同样的插件方法。

### `providers/models/list`

声明 `providerModels` 的插件可以为自己的平台返回**实时或缓存的模型目录**。宿主在
`h-agent plugin providers <name>` 展示、`h-agent plugin sync-providers <name>` 写入
`config.json` 时先取 `providers/list` 的静态描述，再用本方法替换其中的 `models`；模型面板
对插件托管平台执行“获取模型”时也会经 `providers/request/prepare` 走同一个平台运行时。

参数：`{ "provider": "<插件命名空间>__<本地 id>" }`。结果：

```json
{
  "models": [
    { "id": "qwen3-coder-plus", "name": "Qwen3 Coder Plus" },
    { "id": "glm-4.6", "name": "GLM-4.6" }
  ]
}
```

约束与 `providers/list` 的 `models` 完全一致：至少 1 项、最多 500 项，`id` 非空、无首尾
空白、不重复，`name` 最多 200 字节。返回空数组、重复 id 或格式错误会判为 `bad_response`，
宿主不会用它覆盖已有配置。插件应尽量从本地缓存或内置目录回答，不要在这个调用里做长时间
网络探测；需要刷新时由插件自己的面板/工具触发并写回缓存。

### `providers/request/failure`

声明 `providerRetry` 的插件会在宿主一次模型请求失败后收到错误归类询问。宿主传入的是已经
裁剪过的上游错误摘要——**不会传请求头、API Key、提示词或用户内容**：

参数：

```json
{
  "provider": "subscription-hub__qoder",
  "model": "qwen3-coder-plus",
  "phase": "chat",
  "status": 429,
  "code": "rate_limit_exceeded",
  "retryable": true,
  "retryAfterMs": 1200,
  "body": "{\"error\":{\"message\":\"...\"}}",
  "message": ""
}
```

`phase` 为 `chat` 或 `models`；`body` 最多 16384 字节、`message` 最多 1000 字节（均会按
UTF-8 边界截断）。结果：

```json
{
  "retryable": true,
  "retryAfterMs": 3000,
  "code": "upstream_queue_full",
  "message": "上游排队已满，稍后重试"
}
```

每个字段都可省略，空对象 `{}` 表示保留宿主自己的 HTTP 状态分类。`retryAfterMs` 必须
≤ 3600000；`code` 最多 128 字节；`message` 最多 1000 字节。这个回调是**尽力而为**的：插件
未声明能力、进程退出、超时或返回格式错误时，宿主继续抛出原始上游错误，不会因为归类回调
把一次请求失败替换成另一种失败。用户主动取消的请求不会触发该回调。

`provider` 字段是宿主平台标识：插件命名空间内（`<plugin>__<local>`）的请求走命名空间校验，
宿主自带的非插件平台（如 `anthropic`、`openai`）也会把平台名直接传给声明了 `providerRetry`
的插件请求归类建议（`Host::provider_request_failure_global`）。插件对不认识的平台可以返回
`{}` 保留宿主默认分类；插件失败不影响原错误。

### `providers/status`

声明 `providerStatus` 的插件为某个平台返回一张**健康状态卡**。宿主在设置页的“自定义平台”
列表里原生渲染它（不需要插件 iframe/HTML），用来展示账号数、登录是否过期、配额、最近一次
探测结果等插件自己知道的状态。它是只读、尽力而为的：宿主不会因为状态失败而阻止列表加载。

参数：`{ "provider": "<插件命名空间>__<本地 id>" }`。结果：

```json
{
  "level": "warn",
  "summary": "2 个账号中 1 个令牌已过期",
  "details": ["当前账号：default", "最近探测：HTTP 401"],
  "updatedAt": 1735689600000
}
```

`level` 只能是 `ok`、`info`、`warn` 或 `error`；`summary` 必须非空且不超过 200 字节；`details`
最多 16 项、每项不超过 200 字节；三者都不能包含控制字符。`updatedAt`（Unix 毫秒）可选。
状态卡里**不能**出现 API Key、令牌、邮箱以外的敏感标识或提示词内容。插件未声明能力、进程
退出、超时或返回非法形状时，宿主只是不显示状态卡，不影响平台列表与模型请求。

### `http/handle`

声明 `httpRoutes` 的插件接收宿主转发的同源 HTTP 请求。宿主路由：

- `GET|HEAD|POST /api/plugins/<name>/route/<path>?<query>`：`<path>` 不存在时规范为 `/`。
  非 GET/HEAD 请求必须带同源 `Origin`（与请求 `Host` 精确匹配），否则返回 403。
  宿主先做 Bearer/Cookie 鉴权，再把 `Authorization`、`Cookie`、`Host`、`Content-Length`、
  `Connection` 过滤掉、其余请求头转小写后转发；`body` 以 UTF-8 文本传入。
- 响应会过滤 `Content-Length`、`Transfer-Encoding`、`Connection` 与 `X-H-Agent-*` 头。

参数：

```json
{
  "method": "POST",
  "path": "/probe",
  "query": { "verbose": "1" },
  "headers": { "content-type": "application/json", "origin": "http://127.0.0.1:8437" },
  "body": "{\"id\":\"chatgpt-api\"}"
}
```

结果：

```json
{
  "status": 200,
  "headers": { "Content-Type": "application/json; charset=utf-8" },
  "body": "{\"ok\":true}"
}
```

`method` 必须是大写 token（≤16 字符），`path` ≤2048 字符且无控制字符，`query`/`headers`
各最多 64 项，请求 `body` ≤2 MiB，响应 `body` ≤4 MiB；`status` 默认 200。宿主只转发、
不替插件解释路径。插件未声明 `httpRoutes`、未启用或不是外部可加载插件时返回 404/501。

### 原生客户端模块（`contributes.client`）

`contributes.client` 是插件对宿主前端的**原生 ES 模块**贡献，不经过 iframe。它运行在宿主页面
realm 内，与内置界面拥有相同的访问能力（可调用宿主接口和已认证 API），因此安装与启用都要求
**显式高信任确认**，而不是普通 `contributes.ui` 面板的受限 iframe 沙箱：

- CLI：`h-agent plugin import <path> --trust-native-ui`（不带该标志时真实导入会拒绝并说明风险；`--dry-run` 仍可报告 `nativeUi: true`）。
- HTTP：`POST /api/plugins/import`、`POST /api/plugins/{name}/update` 与 `POST /api/plugins/{name}/enable` 接受 `trustNativeUi: true`；缺少时按高信任说明拒绝（`422`），停用不受限。
- 设置页：带 `client` 的插件显示“原生 UI（宿主页面内运行 · 高信任）”标记，点击启用先弹出 `role="alertdialog"` 确认层，说明其与普通 iframe 面板的权限差异；取消则不发送请求，确认后才带 `trustNativeUi: true` 启用。
- DSH 兼容适配器只转发操作者显式传入的 `trustNativeUi`，不会自动授予；未传入时错误会回传给操作者。

宿主在设置页插件列表加载/切换/重载后派发 `h-agent:plugins-changed`，Web 端 `pluginRuntime` 重新读取
`GET /api/plugins`，对每个 `enabled !== false` 且带 `client` 的插件动态
`import(<baseUrl>/api/periphery/client/<id>/<entry>)`，注入可选 CSS，并调用模块导出的
`activate(ctx)`（或 default）。模块卸载时调用注册函数返回的 disposer 并移除 link。
停用插件与 DSH 卸载语义一致：`pluginRuntime.sync` 跳过 `enabled === false` 的插件，撤销
其槽位、locale、模型目录、右栏页、preset/widget/planMode/codemode 与已打开页；若停用发生在
模块 `import()` 或异步 `activate()` 期间，加载完成后会回滚刚注册的贡献并删除样式 link。
旧 `contributes.ui` 静态面板入口同样受 `enabled` 约束：停用插件会隐藏“打开面板”并关闭已打开的
面板层，宿主整体兜底，不依赖插件自己清理。

`ctx` 提供：`React`、`plugin`（`{ id, name?, version?, description? }`）、
`effect(execute, label?)`（立即执行并自动登记返回的 disposer，便于按 DSH 习惯包裹一组注册，
卸载时统一撤销）、
`registerSlot(slot, { id?, label?, title?, lead?, icon?, group?, order?, page?, tool?, render })`
（返回 disposer）、`settings.registerSection(section)`（`settings.section` 的别名）、
`locale.register(namespace, { zh?, en? })` / `locale.t(namespace, key, params?)` /
`locale.getLocale()` / `locale.subscribe(listener)`、`modelDirectories.register({ id?, title?, models })`、
`sidebarRight.openTab(tab, { props? })` / `sidebarRight.closeTab(tab?)`、`remote.workspaceFiles`
（`sessionId`、`list(path?)`、`read(path)`、`write(path, text, expectedSha256?)`、`search(query)`、
`paths(query, limit?)`，无活动会话时同步抛错，不猜会话 id）、`presets.register({ id?, name, description?,
workbench, model?, order? })`、`widgets.register({ id?, title, description?, icon?, order?, render })`、
`planMode.register({ id?, label, description?, order?, onChange(active, { sessionId }) })`、
`codemode.register({ id?, label, description?, tools?, order?, run({ input, sessionId }) })` 与
`codemode.list()`、`api.callTool(tool, args)`、`api.route(method, path, init?)`、
`api.routeJson(method, path, body?)`、`navigate('/p/<plugin>/<page>')`、`openSettings('pluginId:section')`。

客户端模块也可以直接命名导出 `presets`、`widgets`、`planMode`、`codemode`（数组、单个对象，或
`(ctx) => ...` 工厂）；宿主在 `activate(ctx)` 之后自动注册并纳入同一份 disposer 生命周期。
`render(props)` 收到宿主传入的槽位 props（设置分区为空对象；侧栏为 `{ collapsed, openSettings }`；
输入区为 `{ draft, insertText }`；`conversation.user.text` 为 `{ text, facts }`；
`conversation.input.model.options` 为 `{ model?, setModel?, draft,
context }`；`plugins.item` 为 `{ plugin }`；`tool.call.toolview` 为 `{ tool, arguments, args, output,
errorCode, done, failed, status, meta, row }`；右栏页为 `{ sessionId, tab, ...openedProps }`；页面为
`{ plugin, page, subpath, path }`；小组件为 `{ plugin, navigate, openSettings, React }`）。

支持的槽位：`settings.section`、`page`（`#/p/<plugin>/<page>`）、`sidebar.top`、`sidebar.footer`、
`composer.left`、`composer.right`、`composer.overlay`、`plugins.item`、`tool.call.toolview`、
`conversation.user.text`、`conversation.input.model.options`、`sidebar.right.pane.tab`、
`sidebar.right.pane.title`、`sidebar.right.tab.document`。其中 `conversation.user.text` 按 `order`
取第一个贡献替换用户消息正文的默认纯文本渲染（经典对话流与 Morrow 对话流都生效），其余正文节点仍由插件返回的 React 树负责；没有贡献时
保持宿主默认渲染；`sidebar.right.pane.tab` 与 `sidebar.right.tab.document` 进入右栏
停靠面板，tab key 为 `plugin:<plugin>:<id>`，已打开页的 props 存在运行时快照里；`sidebar.right.pane.title`
使用与目标页相同的 `<id>` 注册，收到与页相同的 props 外加 `tabId`，只替换该页的页签标题（同插件的其它
右栏页仍用自己的 label）；`tool.call.toolview`
按 `tool` 精确匹配全名或本地工具名（`plugin.tool` / `plugin__tool` 的后缀），命中后替换默认工具卡正文；
`plugins.item` 渲染在设置页对应插件行内（可省略 `only.id` 表示该插件全部贡献），同时宿主展示已注册
preset/widget/planMode/codemode 数量；`modelDirectories` 的模型并入模型下拉框（同 id 以宿主目录优先）。
`ctx.locale` 由宿主 i18n 的当前语言驱动；`sidebarRight.openTab` 通过窗口事件请宿主打开右栏，首页/设置页
等无活动会话时忽略；`planMode` 的 `onChange` 在输入区计划开关变化时触发，开启时插件标签显示在输入区
工具栏提示位。宿主对贡献做了错误边界隔离：一个插件模块抛错不会拖垮其他槽位或主界面。权限与信任边界与
工具插件相同：安装即信任，资源与宿主同源，不附加 iframe 沙箱 CSP。

### `hooks/run`

参数：`{ "phase": "before_turn" | "before_tool" | "after_tool", "payload": { ... } }`

结果：`{ "payload": { ... } }` —— 可能被改过的 payload，它会替换宿主那一份。payload
永远是一个 JSON 对象，答案也必须是一个；一个返回字符串或数组的钩子会被判成
`bad_response`，因为一轮的上下文不能变成一个字符串。

想让 payload 保持原样的钩子就原样返回它。想加一个字段的钩子返回加了该字段的整个对象
——宿主**不**合并；返回的对象就是新的 payload。失败的钩子会被上报，payload 保持不动：
一个坏掉的钩子必须没有能力改变一轮。

三个阶段是一个封闭集合。一个回答了它没有声明的阶段的插件，是宿主永远不会去问的插件。

**`before_turn`**：payload 是 `{turn, step, text}`，`text` 是这一轮的用户原文。返回同一个
对象并把 `text` 换掉，就是这一轮改写。`step == 0`（提示词提交）时还可以返回：

- `block: true` 与可选 `reason`：拒绝这一轮并以 `hook_denied` 结束；后续步骤上的
  `block` 被忽略，避免在工具循环中途把已经开始的回合打断。
- `context` 字符串：宿主把它作为独立的 `[hook context]` 用户消息追加一次（上限
  16,000 字符），不修改原始用户文本；只在 `step == 0` 生效。

`block` 优先于文本改写与上下文。

**`before_tool`**：payload 是 `{turn, step, callId, tool, args}`，`tool` 是宿主命名空间里的
全名（例如 `reference.echo`）。钩子可以返回同一个对象并加上 `deny: true` 与一个
`reason` 字符串，这一次调用就不会启动；结果是 `hook_denied`，不是 JSON-RPC 错误。
它也可以返回 `ask: true` 与 `reason` 请求宿主审批：宿主通过当前审批面板询问操作者，
同意后继续走工具自身的策略与审批，拒绝、无审批通道或审批失败都按 `hook_denied` 结束。
它**不能**改写 `args`（`tool/call` 已经把模型给的参数写进日志），也**不能**放行一次
被策略拒绝的调用：这个钩子在策略与审批之前跑，插件只能收窄，不能扩大权限。

**`after_tool`**：payload 是
`{turn, step, callId, tool, args, result: {output, isError, code, truncated, meta}}`。
钩子返回同一个对象并把 `result` 换掉，就是改写了模型将读到的那份结果——脱敏一个字段、
追加一条提示、把一个错误换成更短的。图片 `parts` 不在 payload 里，宿主会保留它们，钩子
既不能丢也不能伪造。这个阶段只对真的跑过的调用运行；被策略拒绝、被 `before_tool` 否决、
被跳过或取消的调用没有 `after_tool`。

`result.meta` 可以加自己的注解，但宿主会还原三类**控制面**字段：`conclude`、
`contextBlock`、`subagentCatalog`，以及 `code: cancelled`。这些字段会让循环结束一轮或追加
`context/compressed` / `subagent/catalog` 记录；它们只能由真正拥有那个事实的工具设置，
装饰器不能伪造。

一个工具阶段的钩子失败，不把整步打断：那次调用仍然得到一条 `tool/result`，`code` 是
`hook_failed`。`before_tool` 失败意味着工具没有跑；`after_tool` 失败意味着工具跑了，但
结果被扣下不发——一个可能正要脱敏的装饰器没有完成，不能把原文漏给模型。对比之下，
`before_turn` 失败仍然让这一步以 `hook_failed` 结束，因为那里没有已经发生的工具副作用
需要收尾。

这里没有单独的 `decorate` 方法，因为装饰器恰好就是「在工具之后运行、返回改动过的
`result` 的钩子」；第二个方法就是同一个调用配第二套要保持同步的规则。

### `shutdown`

宿主发给插件的请求：没有参数，结果 `{}`。**答它，然后以状态 0 退出。** 宿主等 500 ms
拿回复，然后关 stdin；一个一直读到 EOF 的插件也会自己退出。在 `shutdown` 时退出，是让
`unload` 报告干净退出的原因；无视它的插件会在两秒后被杀掉。

Node 的一条注意事项，是被坑出来的：在 `process.stdout.write` 之后立刻
`process.exit(0)`，在管道上可能把回复截断。改成在写回调里退出：

```js
process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: message.id, result: {} }) + '\n',
  function () { process.exit(0); });
```

## 4. 错误

一个 JSON-RPC 错误对象是 `{ "code": <整数>, "message": "<文本>", "data": <任意> }`。

| 码 | 含义 |
| --- | --- |
| `-32700` | 解析错误：那一行不是 JSON（`id` 为 `null`） |
| `-32600` | 非法请求：不是 JSON-RPC 请求 |
| `-32601` | 方法不存在 |
| `-32602` | 参数非法 |
| `-32603` | 插件内部错误 |
| `-32000` | 插件无法满足这个请求（例如不支持的协议版本） |

插件在回复里可以用任何数字；宿主上报这个数字和这条消息，但不解释它们。宿主从不把插件
错误映射成 panic，也从不重试：重试一次插件已经执行过的调用，就是让一次工具调用变成两个
副作用。

### 宿主自己的失败码

这些是 `Error::code()` 返回的、也是 CLI 打印的东西，一个码对应一个修法：

| 码 | 该动的人 |
| --- | --- |
| `unknown_plugin` | 操作者：插件根目录下没有这个名字的目录 |
| `bad_manifest` | 作者：`plugin.json` 不存在、无法解析，或违反了某条写明的规则 |
| `unsupported_runtime` | 作者/操作者：`runtime` 不是受支持的四个之一 |
| `spawn_failed` | 操作者：清单没有指名要跑什么，或解释器不存在 |
| `not_initialized` | 调用方：这个插件从来没有被 `load` 过 |
| `protocol_error` | 插件：id 不对、版本不对、既没有 result 也没有 error、钩子阶段不认识 |
| `timeout` | 插件：在期限之内没有回答；子进程已被杀掉 |
| `child_exited` | 插件：它死了，或者关掉了自己的管道 |
| `too_large` | 插件：某条回复超过了字节上限；那一行被丢掉，没有缓冲 |
| `bad_response` | 插件：它答了，但答的不是这个方法该返回的东西 |

`bad_response` 会引用畸形回复的前 200 字节——够认出一个乱跑的 `console.log` 或一段栈，
又短到不会变成一个五兆字节的错误消息。

### 插件主动发出的消息

插件可以在任何时候发通知（`{"jsonrpc":"2.0","method":"..."}`，没有 id）；宿主记录并跳过
它们。插件主动发的**请求**会用 `-32601` 加一句「本宿主不接受回调」来回答，而不是被丢弃：
一个在等永远不来的回复的插件会一直挂到它自己的期限。按设计这里没有回调面——见 §6。

## 5. 上限

| 上限 | 默认 | 超出时 |
| --- | --- | --- |
| 回复字节 | 4 MiB | `too_large`；过长的那一行被计数并丢弃，从不缓冲 |
| 请求字节 | 4 MiB（同一个上限） | `too_large`；宿主拒绝写出该帧 |
| 调用期限 | 10 s | `timeout`；子进程被杀掉、句柄关闭 |
| stderr 单行 | 4 KiB | 记录前用 `[truncated]` 截断 |
| stderr 尾部 | 200 行 | 最老的被丢掉；只为诊断保留尾部 |
| `close` 的耐心 | 500 ms + 2 s | 等 `shutdown` 回复，然后关 stdin 等退出，然后杀掉 |

回复上限是**边读边**执行的，不是读完再判：一个写了 5 MiB 一行的插件，如果先缓冲整行，
那 5 MiB 的分配已经花掉了，而那正是这个上限要防的失败。超过上限的字节被计数并丢弃，
并且那一行会被排空到换行符，这样流仍停在帧边界上，插件之后仍然可用。

`timeout` 与 `too_large` 都会指名插件和方法：一句没有名字的「某个插件超时了」，会让
操作者去翻他装的每一个插件。

## 6. 这个协议刻意没有的东西

- **没有流式。** 一次工具调用返回一个结果。流式需要一套取消设计，而现在没有插件需要它；
  一个活儿很久的插件应该写个文件然后返回路径。
- **没有宿主回调。** 插件不能让宿主跑工具、读文件或开始一轮。那个方向会把插件变成第二个
  agent，而插件的意义是比宿主小。
- **除 `capabilities` 之外没有能力协商。** 没有版本区间，没有可选方法集。插件要么说 v1，
  要么被拒。
- **除了 stdio 没有别的传输。** 没有 socket、没有 HTTP、没有共享内存。想当服务器的插件
  可以自己起一个；宿主不需要知道。
- **没有自动重启。** 死了的插件会一直死着，直到再次调用 `load`。背着调用方重启，会重放
  它看不见的副作用。