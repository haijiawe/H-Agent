# subscription-hub

订阅服务线路中心，H-Agent 插件版（v1.1.0）。线路目录移植自 DSH 插件
[`@eddyskywalker/dsh-chatgpt-subscription`](https://github.com/Aa728848/dsh-chatgpt-subscription) v1.57.0（MIT）的「设置 → 订阅服务」，共 31 条线路：14 条订阅、15 条 API Key、2 条本地登录态。

由 H-Agent 创造模式（Creator workbench）流程起步，协议契约见 `crates/plugin/PROTOCOL.md`。插件逻辑全部留在这个文件夹里：宿主内核没有任何订阅线路、OAuth 端点或账号池代码，只通过通用插件协议调用它。

## 能力

- 31 条线路目录、分类、登录方式与说明（`catalog.json`，单一数据源）
- 线路配置保存（`<plugin-data>/lines.json`）、`probe_line` 连通性探测、`export_env` 接入命令导出
- **`auth: "plugin"` 模型平台贡献**：通过 `providers/list` 返回 `openai` / `responses` / `anthropic` 平台，`h-agent plugin sync-providers subscription-hub` 写入 `config.json` 的 `customProviders`
- **设备码 OAuth 登录**（`providerAuth` + `providerMiddleware`）：
  - `copilot`（GitHub 设备码 → GitHub token → Copilot 会话令牌，提前 2 分钟续期，403 时回退直接使用 GitHub token）
  - `kimi-code`（设备码 + `refresh_token` 自动续期，带 `x-msh-*` 设备身份头，`kimi_code_cli` 客户端标识）
  - `grok`（OpenID discovery + 设备码 + `refresh_token` 续期，`responses` 线协议与 Grok Build 请求头）
- **账号池**：任意线路可保存多个 API Key 或 OAuth 账号；`manual` / `round-robin` 轮换；凭据只保存在 `<plugin-data>/accounts.json`（0600 权限，临时文件原子替换），工具与协议输出只返回脱敏信息
- **每请求中间件**：宿主每次模型请求（`chat` / `models`）调用 `providers/request/prepare`，插件返回短期的 `{apiKey, authScheme, baseUrl, headers}`；宿主不缓存、不写 `config.json`、不记日志
- `ui/index.html` 静态面板：搜索、分类筛选、线路详情与接入示例（沙箱 iframe，只读展示）

## 文件

    subscription-hub/
    ├── plugin.json       清单：node 运行时、ui 面板、network + filesystem 权限
    ├── catalog.json      31 条线路目录（改完运行 node ui/build.mjs 重新生成面板）
    ├── index.js          JSON-RPC 2.0 stdio 入口：工具 + providers 协议方法
    ├── lib/accounts.js   账号池、设备码 OAuth、令牌刷新、每请求凭据准备（零第三方依赖）
    ├── ui/index.html     沙箱 iframe 静态面板（由 ui/build.mjs 生成）
    ├── test/smoke.mjs    基础冒烟测试（本地假 OpenAI 网关验证 probe_line）
    ├── test/accounts-smoke.mjs  账号池 + Copilot/Kimi/Grok 设备码 + 刷新 + prepare 冒烟测试
    └── README.md

## 工具

| 工具 | 作用 |
| --- | --- |
| `subscription-hub.list_lines` | 列出/筛选 31 条线路，标出已配置与已启用状态 |
| `subscription-hub.get_line` | 查看单条线路详情、已保存配置与账号池概况（不回显明文凭据） |
| `subscription-hub.configure_line` | 保存 `enabled` / `baseUrl` / `api` / `model` / `apiKey` / `apiKeyEnv` / `note`；空字符串清除字段；兼容旧版单 key 写法（作为隐式 `default` 账号） |
| `subscription-hub.probe_line` | 请求 `<baseUrl>/models`，返回状态码、延迟与模型列表；失败返回 `isError: true` |
| `subscription-hub.export_env` | 导出 PowerShell / bash 的 H-Agent 接入命令（不回显已保存的 Key） |
| `subscription-hub.hub_status` | 汇总线路、账号池、当前贡献的 provider id、数据文件、权限与边界 |
| `subscription-hub.login_start` | 为 `copilot` / `kimi-code` / `grok` 启动设备码登录，返回 `flowId`、验证链接与用户码 |
| `subscription-hub.login_poll` | 轮询一次登录流程：`pending` / `done` / `failed` |
| `subscription-hub.login_cancel` | 取消未完成的登录流程 |
| `subscription-hub.account_add` | 添加 API Key 账号（`apiKey` 或 `apiKeyEnv`、可选 `accountId`/`label`） |
| `subscription-hub.account_list` | 列出账号池（脱敏） |
| `subscription-hub.account_remove` | 移除账号 |
| `subscription-hub.account_select` | 选择当前账号 |
| `subscription-hub.rotation_set` | 设置轮换策略：`manual` 或 `round-robin` |

协议方法（宿主 `Host` 调用）：`providers/list`、`providers/auth/start`、`providers/auth/poll`、`providers/auth/complete`、`providers/accounts/list`、`providers/accounts/select`、`providers/request/prepare`，以及 `prompts/list` / `prompts/get`。

## 安装与启用

插件目录位于 `<dataDir>/plugins/subscription-hub/`（或市场安装目录）。启用方式二选一：

- 在 `~/.h-agent/config.json` 的 `plugins.enabled` 里加入 `"subscription-hub"`；
- 在自定义工作台的 `WORKBENCH.md` `plugins:` 里列出 `subscription-hub`。

## 验证

    h-agent plugin doctor
    h-agent plugin list
    h-agent plugin start subscription-hub
    h-agent plugin call subscription-hub hub_status
    h-agent plugin providers subscription-hub
    node test/smoke.mjs
    node test/accounts-smoke.mjs

`node test/smoke.mjs` 验证握手、31 条线路、API Key 脱敏、`providers/list`（`auth: "plugin"`）、旧配置的 `providers/request/prepare`、`probe_line` 的 200/401、`export_env` 与 `shutdown`。`node test/accounts-smoke.mjs` 用本地 mock 授权/资源服务器验证 API Key 账号池、round-robin/manual 选择、Copilot / Kimi Code / Grok 设备码登录、令牌刷新、请求头与脱敏。

## 作为模型平台使用

1. 配置线路并登录/加账号（示例为 Copilot 设备码）：

       h-agent plugin auth start subscription-hub subscription-hub__copilot
       h-agent plugin auth poll subscription-hub subscription-hub__copilot <flow-id> --sandboxed

   API Key 线路示例：

       h-agent plugin call subscription-hub configure_line --args '{"id":"chatgpt-api","enabled":true,"baseUrl":"http://127.0.0.1:3425/v1","model":"workbuddy-ai/hy4flash-free"}'
       h-agent plugin call subscription-hub account_add --args '{"id":"chatgpt-api","accountId":"magpie","apiKey":"magpie"}'

   账号池命令：`h-agent plugin accounts subscription-hub subscription-hub__chatgpt-api`、`h-agent plugin accounts select subscription-hub subscription-hub__chatgpt-api <account>`。

2. 同步到宿主：

       h-agent plugin providers subscription-hub
       h-agent plugin sync-providers subscription-hub

   同步后自定义平台带 `auth: "plugin"` 与 `plugin: "subscription-hub"`；之后宿主每次请求通过插件的 `providers/request/prepare` 取凭据。修改线路配置或账号池后，需要重新运行 `sync-providers` 更新平台列表（baseUrl/模型），然后重启 `h-agent web`。

3. 在 Web 平台设置页（或 `config.json` 的 `provider` 字段）选择 `subscription-hub__<线路 id>` 并选定模型，然后正常使用 `h-agent chat` / `h-agent web`。之后每次请求都由宿主调用本插件的 `providers/request/prepare` 取当前账号的凭据与请求头。

## 备注

- Web 的 `/api/providers/oauth` 对 `auth: "plugin"` 的自定义平台会调用本插件的 `providers/auth/start|poll`，因此同一个登录流程也可以由 Web 面板发起。
- 测试用的本地 mock 端点通过 `SUBHUB_COPILOT_*`、`SUBHUB_KIMI_*`、`SUBHUB_GROK_*` 环境变量覆盖；正常安装环境不设置这些变量，始终走官方 HTTPS 端点。
- Windows AppContainer 沙箱会拦截回环 `127.0.0.1`；验证本机网关请用 `node test/smoke.mjs` 或非沙箱 CLI。`probe_line` 只做连通性探测，不会把 Key 写入日志或回显。