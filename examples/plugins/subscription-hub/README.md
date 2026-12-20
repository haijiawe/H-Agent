# subscription-hub

订阅服务线路中心，H-Agent 插件版。线路目录移植自 DSH 插件
[`@eddyskywalker/dsh-chatgpt-subscription`](https://github.com/Aa728848/dsh-chatgpt-subscription) v1.57.0（MIT）的「设置 → 订阅服务」，共 31 条线路：14 条订阅、15 条 API Key、2 条本地登录态。

由 H-Agent 创造模式（Creator workbench）流程制作：`h-agent plugin new subscription-hub --ui` 生成骨架，再实现工具与沙箱面板；协议契约见 `crates/plugin/PROTOCOL.md`。

## 能力边界

DSH 原插件是宿主级插件，会注册模型 provider、接管 OAuth 登录并替换 DSH 内核。H-Agent 插件协议 v1 现在已经支持 `providers/list`：插件能向宿主贡献模型平台定义，宿主把它们当自定义平台（`customProviders`）管理。本插件做到了这一层：

- 31 条线路的目录、分类、登录方式与说明（`catalog.json`，单一数据源）
- 用工具保存每条线路的端点配置（`<plugin-data>/lines.json`）
- **贡献模型平台**：已保存 `baseUrl` 与 `model`、且没有 `enabled:false` 的线路会在 `providers/list` 里返回，id 为 `subscription-hub__<线路 id>`，`api` 支持 `openai` / `responses` / `anthropic`
- `h-agent plugin sync-providers subscription-hub` 把这些平台写入 `config.json` 的 `customProviders`，之后宿主设置页（自定义平台）、模型选择、回退路由与 `h-agent chat --model` 都按现有自定义平台规则工作
- `probe_line` 以 `GET <baseUrl>/models` 探测 OpenAI 兼容网关并列出模型
- `export_env` 生成设置 `H_AGENT_BASE_URL` / `H_AGENT_API_KEY` 与 `h-agent chat --model` 的命令
- `ui/index.html` 静态面板：搜索、分类筛选、线路详情与接入示例（沙箱 iframe，只读展示）

凭据不随 `providers/list` 传递：API Key 由操作者在宿主「自定义平台」面板里填写（保存在宿主凭据文件），而不是从插件 `lines.json` 读取或暴露。原插件的浏览器 OAuth、设备码登录、多账号池、代理、压缩增强与请求转发仍不在本插件范围内。

## 文件

    subscription-hub/
    ├── plugin.json       清单：node 运行时、ui 面板、network + filesystem 权限
    ├── catalog.json      31 条线路目录（改完运行 node ui/build.mjs 重新生成面板）
    ├── index.js          JSON-RPC 2.0 stdio 实现（零第三方依赖）
    ├── ui/index.html     沙箱 iframe 静态面板（由 ui/build.mjs 生成）
    ├── ui/build.mjs      面板生成脚本
    ├── test/smoke.mjs    零依赖冒烟测试（本地假网关验证 probe_line）
    └── README.md

## 工具

| 工具 | 作用 |
| --- | --- |
| `subscription-hub.list_lines` | 列出/筛选 31 条线路，标出已配置与已启用状态 |
| `subscription-hub.get_line` | 查看单条线路详情与已保存配置（API Key 只返回 `hasApiKey`，不回显明文） |
| `subscription-hub.configure_line` | 保存 `enabled` / `baseUrl` / `api` / `model` / `apiKey` / `apiKeyEnv` / `note`；空字符串清除字段 |
| `subscription-hub.probe_line` | 请求 `<baseUrl>/models`，返回状态码、延迟与模型列表；失败返回 `isError: true` |
| `subscription-hub.export_env` | 导出 PowerShell / bash 的 H-Agent 接入命令（不回显已保存的 Key） |
| `subscription-hub.hub_status` | 汇总线路数、分类、已配置/已启用线路、当前贡献的 provider id、数据文件、权限与边界 |

另提供 `providers/list`（向宿主贡献平台定义）与 `prompts/list` / `prompts/get` 的 `subscription-hub` 用法提示。

## 安装与启用

插件目录位于 `<dataDir>/plugins/subscription-hub/`。启用方式二选一：

- 在 `~/.h-agent/config.json` 的 `plugins.enabled` 里加入 `"subscription-hub"`；
- 在自定义工作台的 `WORKBENCH.md` `plugins:` 里列出 `subscription-hub`，需要密钥时在同目录 `plugins.json` 写 `env`（例如 `{"subscription-hub":{"env":{"MAGPIE_API_KEY":"..."}}}`），`apiKeyEnv: "MAGPIE_API_KEY"` 即可读取，无需声明 `read_env`。

## 验证

    h-agent plugin doctor
    h-agent plugin list
    h-agent plugin start subscription-hub
    h-agent plugin call subscription-hub list_lines --args '{"category":"subscription","limit":3}'
    h-agent plugin call subscription-hub hub_status
    h-agent plugin providers subscription-hub
    node test/smoke.mjs

`node test/smoke.mjs` 会起一个本地假 OpenAI 网关，验证握手、31 条线路、API Key 脱敏、`providers/list`、`probe_line` 的 200/401 分支、`export_env` 与 `shutdown`。

## 作为模型平台使用

    h-agent plugin call subscription-hub configure_line --args '{"id":"chatgpt-api","enabled":true,"baseUrl":"http://127.0.0.1:3425/v1","model":"workbuddy-ai/hy4flash-free"}'
    h-agent plugin providers subscription-hub
    h-agent plugin sync-providers subscription-hub

同步后，在 `h-agent web` 平台设置页的「自定义平台」里给 `subscription-hub__chatgpt-api` 填写 API Key（或设置宿主环境变量 `H_AGENT_API_KEY`），选择模型并重启 web 会话即可。之后修改线路配置（`configure_line`）需要重新运行 `sync-providers` 才会更新到宿主；`enabled:false` 的线路不会出现在 `providers/list`。

## 本机网关示例（自己测试用）

把任意线路指向本机 OpenAI 兼容网关（例如 magpie）：

    h-agent plugin call subscription-hub configure_line --sandboxed \
      --args '{"id":"chatgpt-api","enabled":true,"baseUrl":"http://127.0.0.1:3425/v1","model":"<model-id>","apiKey":"magpie"}'
    h-agent plugin call subscription-hub probe_line --sandboxed --args '{"id":"chatgpt-api"}'
    h-agent plugin call subscription-hub export_env --args '{"id":"chatgpt-api"}'

注意：H-Agent 运行时若启用 Windows AppContainer 沙箱，回环地址 `127.0.0.1` 可能被系统拦截（`--sandboxed` 下会看到 `fetch failed`），远程 HTTPS 端点不受影响；验证本机网关可用 `node test/smoke.mjs` 或非沙箱 CLI。`probe_line` 只做连通性探测，不会把 Key 写入日志或回显。