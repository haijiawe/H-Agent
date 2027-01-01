# 概述与快速开始

> 本页说明 H-Agent 的定位、技术栈与版本基线，并给出第一次构建和运行的路径。
> 返回 [手册总览](../manual.md)｜下一篇 [使用与能力](using.md)

## 1. 概述

`H-Agent` 是一个本地通用的 Agent 宿主：一个可执行文件、一条只追加的事件日志、一个只监听
loopback 的 HTTP/WebSocket 服务，以及一层可选的图形外壳。工具跑在沙箱里，每个动作先过策略、
需要时过审批；会话可以中断、恢复、分叉、压缩、导入和检索，也可以派生子代理。默认工作台是
`general`；`coding`、`writing`、`chat` 和用户自己的 workbench 只是可切换的 profile。

| 事实 | 取值（2026-12-02 本机实测） |
| --- | --- |
| 产品形态 | 单二进制 + loopback HTTP/WebSocket 服务 + 可选桌面壳 |
| 产品 crate | 28 个（分层见 [架构与安全](architecture.md) 第 8 节），另有 2 个门禁 crate |
| 跟踪文件 | 以 `git ls-files | wc -l` 为准（随提交变化，不写死） |
| 出身 | 独立的 Rust 实现，不依赖任何外部源码树；行为判据冻结在 `tests/` 与 `docs/contracts/` |

### 1.1 技术栈与版本基线

| 层 | 选型 | 说明 |
| --- | --- | --- |
| 核心语言 | Rust 2024，MSRV 1.100.1，MSVC，离线构建 | 同步阻塞模型；不引入 async runtime |
| 服务端 | 内置 HTTP/1.1 + WebSocket 服务 | 只监听 loopback；每连接一个线程 |
| 数据层 | 只追加 JSONL 事件日志；可重建 SQLite 索引（FTS5） | 日志是唯一真相；索引删除后可重建 |
| 模型接入 | OpenAI-compatible、Anthropic Messages、Gemini、Responses；SSE 流式 | provider 契约集中在 `h-agent-llm` |
| Web 前端 | React 19.3.1、TypeScript 7.1.2、Vite 8.4.5、Vitest 5.1.2 | 不使用 UI/CSS 框架；转录虚拟列表自研，回合导航用 `@tanstack/react-virtual`；Monaco 按需加载 |
| 桌面壳 | Tauri 3 alpha（`tauri-runtime-wry`） | 独立 Cargo workspace；不进入 `check.ps1` |
| 沙箱 | Windows Job Object + `WRITE_RESTRICTED` 受限令牌 + Low 完整性标签；Linux bubblewrap 优先、Landlock 回退；macOS `sandbox-exec` | 约束不足时 fail closed |
| 构建与 CI | Cargo/MSVC/offline；Node 26.15.1（`.nvmrc`；`web/package.json` engines `^22.22.2 || ^24.15.0 || >=26.0.0`）；GitHub Actions | Rust 1.100.1 为最低工具链 |

选型遵循三条约束：单机运行、可离线构建、可审计。事件日志是唯一真相，SQLite 只做可重建索引；服务端保持同步阻塞模型，不引入 async runtime；前端不引入 UI/CSS 框架，构建产物在编译期嵌入二进制。

这张表是本手册的**唯一版本基线**：Rust 版本来自根 `Cargo.toml` 的 `rust-version`，Node 来自
`.nvmrc` 与 `web/package.json` 的 `engines`，前端包版本来自 `web/package.json`。其他页面
提到具体版本时，若与本节冲突，以本节为准；验证记录会保留当时的版本号。

## 2. 快速开始

### 2.1 构建

```powershell
cargo build --release -p h-agent-cli --offline
```

- `bin/h-agent.exe` **不是** cargo 产物，是手工重建的发布件（内嵌 `web/dist`），见 [bin/README.md](../../bin/README.md)。
- 重新出一次发布件：

  ```powershell
  cd web; npx vite build; cd ..
  cargo build --release -p h-agent-cli --offline
  Copy-Item target\release\h-agent.exe bin\h-agent.exe
  ```

  完成后核对两个文件的 SHA-256 一致，再拿它做任何真机验证。
- 三条硬约束（都是实测出来的，见本节 §2.6）：
  构建路径必须全 ASCII；只能用 MSVC；必须 `--offline`（crates 来自 rsproxy 镜像）。

### 2.2 检查环境

```powershell
h-agent doctor
```

11 项检查，每项给 `OK` / `WARN` / `SKIP` 和一句解释。**`SKIP` 不是 `OK`**：它说的是
「这项没验」，不是「这项没问题」。

| 检查 | 回答什么 |
| --- | --- |
| config | 用的是默认配置还是某个 `config.json` |
| data dir | 数据目录在哪、可写不可写 |
| workspace | 当前工作区路径、是不是 git 仓库 |
| git | 找到的 git 可执行文件 |
| sandbox | 这台机器上的遏制由什么提供（Windows 是 job object + write-restricted token） |
| disk | 数据目录所在卷的剩余空间 |
| model | 有没有配置模型（没配会 `SKIP`，并且 `h-agent web` 会因此拒绝启动） |
| mcp | 配了哪些 MCP 服务器 |
| proxy | 有没有走代理（`HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`；`h_agent_net` 会自动读取） |
| pty | shell 走管道还是 pty（当前是管道：交互式程序不会渲染） |
| office | docx/xlsx/pptx/转换各自可用不可用 |

### 2.3 跑一轮

```powershell
agent "解释一下工作区里策略默认拒绝的那条规则"
```

`h-agent "<prompt>"` 是 `h-agent chat` 的简写。常用旗标：

| 旗标 | 作用 |
| --- | --- |
| `--model <name>` | 指定模型（否则用配置里的 `model`） |
| `--session <id>` / `--resume <id>` / `--fork <id>` | 新开 / 继续 / 在最后一个完成回合处分叉 |
| `--continue` | 继续当前工作区里最新的会话，省去复制 id |
| `--cache-friendly` | 跳过日志压缩，并在发送前报告系统/工具前缀是否漂移；常与 `--continue` 连用 |
| `--workbench <slug>` | 换能力包（默认 `general`；日志里记下之后以日志为准） |
| `--sandbox <mode>` | `read-only` / `workspace-write` / `full-access` |
| `--approve <mode>` | `never` / `always` / `prompt`（chat 默认 `never`） |
| `--goal <text>` + `--max-rounds <n>` | 持续追一个目标，直到它结束或轮数用尽 |
| `--no-tools` | 不给任何工具 |
| `--json` | 输出一份结构化报告而不是正文 |
| `--no-compact` | 不在 200 事件处压缩日志 |

`--cache-friendly` 不会改变上游的缓存模式，也不会替你选会话；它只做两件本地事：跳过会重写历史的日志压缩，在请求发出前把 `systemFingerprint` 和 `toolsFingerprint` 与上一条 `request/context` 对比并报告漂移。要复用同一会话，和 `--continue` 或 `--resume` 连用。缓存 TTL 仍由线路决定，`h-agent cache probe` 测到的才是这一条线路的真实下界。

不带 prompt 时从 stdin 读到 EOF，所以 `echo hi | h-agent chat` 可用。
退出码：0 完成、1 错误、2 用法、130 取消。

### 2.4 开界面

```powershell
h-agent web --workspace D:\proj --model <name> --sandbox workspace-write --approve web
```

- **必须给 `--model`**，否则进程打印
  `h-agent web: no model configured: pass --model <name> or set "model" in config.json` 并退出 1。
- 只监听 loopback（默认 `127.0.0.1:8420`）；启动后打印一个带 token 的 URL，
  打开之后 token 被应用收进内存，地址栏里就看不到了。
- 其它旗标：`--addr`、`--workbench`、`--no-browser`。`--ssh <target> --ssh-workspace <dir>
  --sandbox full-access` 把 `shell` 与终端发到远端；再加 `--ssh-fs` 会把文件树、编辑器保存/
  还原、diff、搜索与终端一起接到同一棵远端树（见 [使用与能力](using.md) 的 §5）；`--ssh-sandbox` 再加一层远端
  `bubblewrap` 的 workspace-write 约束与远端超时（见 [使用与能力](using.md) 的 §5）。

### 2.5 配置与数据目录

- home 目录：`$H_AGENT_HOME`，没设就是 `~/.h-agent`。
- 线路：`H_AGENT_BASE_URL`（默认 OpenAI 官方地址）、`H_AGENT_API_KEY`；
  `H_AGENT_PROVIDER` 把同一个客户端切到别的线格式：
  `anthropic`（或 `claude`）→ `POST <base>/messages`，`x-api-key` + `anthropic-version: 2023-06-01`；
  `gemini`（或 `google`）→ `POST <base>/models/{model}:streamGenerateContent?alt=sse`，`x-goog-api-key`；
  `responses`（或 `openai-responses`）→ `POST <base>/responses`，Bearer。
  不设就是 OpenAI 兼容 `/chat/completions`。四条线路共用同一套传输、取消、缓存读数与日志字段。
  同一个选择也能写进 `config.json` 的 `provider`（`openai`、`anthropic`、`gemini`、
  `responses`、`codex`，或订阅目录里的任意 id）；配置里非空时优先于
  `H_AGENT_PROVIDER`。`baseUrl` 非空时覆盖预设与默认端点，否则 `H_AGENT_BASE_URL` 仍优先于预设。
  `caFile` 现在同时作用于 LLM 客户端与工具 HTTP 客户端，私有 CA 前置的端点不再需要关闭校验。
- 配置里的 `fallback` 是一串有序线路：`chat`、`web`、`team`、`subagent` 都走它。下一条会在两种情况接手：
  当前线路的流**打开失败**，或流已打开但**还没有发出任何 delta** 就失败；一旦已经发出内容，中途失败不会重放，
  因为消费者已经看到了半句话。每条可写 `name`、`provider`、`model`、`baseUrl`、`apiKeyEnv`；`apiKeyEnv`
  缺失时启动即失败，并指出是哪一条。线路自己的 `baseUrl` 或与 primary 不同的 `provider` 会清掉
  primary 的 OAuth 与 primary base URL，避免把 A 的 token 或端点当成 B 的。换 provider 的路由
  要用 `apiKeyEnv` 提供自己的凭据（或端点本身不要求认证），否则请求会失败，而不是偷用 primary
  的 token。`provider_name` 仍只标 primary，不把实际切换过的线路说成 primary。
- 可观测性默认关闭。设 `H_AGENT_OTEL_FILE=<path>` 后，每个回合结束追加一行
  OpenTelemetry 形状的 JSON（`h-agent.turn`，含 `gen_ai.*` token 与 `h-agent.turn.*`）；
  collector 的 filelog receiver 或 `jq` 都能读。也可以直接设
  `H_AGENT_OTLP_ENDPOINT=http://127.0.0.1:4318/v1/traces`，同一个 span 会以 OTLP/JSON
  POST 给 collector（两个 sink 可同时开；导出失败只报一次、不影响回合）。要成本数字再设
  `H_AGENT_PRICE_INPUT_PER_M`、`H_AGENT_PRICE_OUTPUT_PER_M`、`H_AGENT_PRICE_CACHED_PER_M`
  （USD/百万 token）；没设价格时 span 写 `h-agent.cost.priced=false`，不编一个 0 美元。
- 订阅线路由 `crates/config/src/subscription/mod.rs` 的目录驱动：`provider` 或
  `oauth.preset` 都可以直接写线路 id，目录同时决定 wire 协议、默认 `baseUrl` 和认证方式。
  已有 OAuth 预置：`anthropic`（Claude 订阅）、`openai-codex`（ChatGPT/Codex）、`kimi`、
  `xai`、`openrouter`、`github-copilot`。已经迁进 agent 的订阅：`workbuddy`；以及
  API-key 线路 `relayone`、`opencode-zen`、`claude-api`、`cline-pass`、`command-code`、
  `opendesign`、`qianwen-token-plan`、`alibaba-token-plan`、`tencent-tokenhub`、
  `xiaomi-mimo`、`volcengine-ark`、`qianfan-token-plan`、`longcat`、`opencode-go`、
  `ollama`、`step-code`。地区/套餐变体用后缀区分，例如
  `alibaba-token-plan-intl`、`xiaomi-mimo-sgp`、`volcengine-ark-agent`、
  `step-code-oversea`。别名（`qwen-token-plan`、`bailian-token-plan`、`ark`、
  `step-plan`、`opencode`、`codex-chatgpt` 等）会归一到目录里的规范 id。
- API-key 线路：key 先放 `H_AGENT_API_KEY`，在 `oauth.preset` 选同名预置后执行
  `h-agent auth login`，key 会写入 agent 自己的 token 文件（Windows 上是 DPAPI），
  之后启动不再需要这个环境变量。同一线路要并存多个账号时，登录/查状态/登出都加
  `--account <name>`，写的是该账号自己的文件；默认账号不加这个旗标。`--account`
  只对本次命令生效，不改 `config.json`。`claude-api` 走 Anthropic Messages；其余 API-key
  线路走 OpenAI Chat，`opencode-zen` 走 Responses。`workbuddy` 走 OpenAI Chat，
  默认 CN 端点是 `https://copilot.tencent.com/v2`；`h-agent auth login` 会打开它的
  浏览器授权页并轮询插件端点，token 与刷新都在 agent 内完成。WorkBuddy 的 chat
  路径是 `<backend>/v2/chat/completions`，不是 `/v1`。GLM Coding Plan 用
  `glm-coding-plan`（国区）/`glm-coding-plan-intl`（国际区）：登录先向
  `https://zcode.z.ai/api/v1/oauth/cli/init` 开一个 flow，打开返回的授权页，轮询
  `.../poll/{flow_id}` 拿到 OAuth token，再在业务面换出一把
  `agent-glm-coding-plan` 的 Coding Plan key，全部写入 agent 的 token 文件。
  不想走浏览器时可用 `glm-coding-plan-key`/`-key-intl`，把 BigModel/Z.ai 的
  Coding Plan key 放进 `H_AGENT_API_KEY`。MiniMax Code 用 `minimax-code`（CN）/
  `minimax-code-global` 的 RFC 8628 设备码，客户端是公开的 `mcode-public`，
  设备请求带 PKCE S256；模型面是 Anthropic Messages，base 为
  `https://agent.minimax.cn/mavis/api/v1/llm/v1`。Qoder、Antigravity、AWS Quick
  仍依赖各自的浏览器授权或本机登录态：Qoder 的推理面是 COSY 签名私有协议，
  agent 目前没有对应的 wire 客户端，不能只靠 `H_AGENT_API_KEY` 启动。
- 配置：`<home>/config.json`。顶层键：
  `profile`、`model`、`provider`、`baseUrl`、`caFile`、`dataDir`、`sandbox`、`debug`、`mcp`、`skills`、
  `subagent`、`sandboxAccess`、`search`、`memory`、`plugins`、`experts`、`workbench`、`team`、
  `store`、`cache`、`verify`、`context`、`oauth`、`fallback`、`endpoint`、`key`。
- `search.provider`：空 或 `json` 时，`search.endpoint` 是 JSON POST 地址；`duckduckgo`
  （或 `ddg`）使用内置的免 key DuckDuckGo HTML 结果页；`bing` 使用免 key 的 Bing
  HTML 结果页，`endpoint` 都可覆盖 URL。默认仍是“没配就没有 `web_search`”——查询会
  离开本机，不应由默认值替操作者决定。写一个空的 `"search": {}` 表示选择内置
  DuckDuckGo；完全不写这个段才没有工具。`provider:"json"` 却没有 `endpoint` 会在
  加载时报错，避免拼写错误静默变成“无搜索”。
- `search.fallbacks`：可选数组（最多 4 项），每项与主搜索同样写 `provider`/`endpoint`/`key`，
  代表 `research` 额外查询的后端。`research` 会把每条查询同时发给主后端与全部 fallback，
  按归一化 URL 合并命中，并在来源下写 `- Search engines: json, bing` 之类标明命中它的后端；
  单个后端失败只记入 `Search failures`，不影响其余后端的结果。`web_search` 仍只查主后端。
  没有 `fallbacks` 时行为与单后端完全一致。
- `memory.embedding`：默认不存在，`memory` 工具按词法打分。写成
  `{"endpoint":"https://api.example/v1/embeddings","model":"text-embedding-3-small",
  "apiKeyEnv":"OPENAI_API_KEY","timeoutSecs":20,"maxEntries":64}` 后，显式带 `query`
  的 `recall` 会改走 OpenAI-compatible embeddings 的混合排序：词法名次与 embedding
  名次按 RRF（`k = 60`，每路 `1/(60+名次)` 求和）融合，再乘一个最多 +5% 的轻度新近
  加权（按条目 `seq`），结果 `meta.retrieval` 写 `hybrid-rrf`。两路都靠前的事实比只有
  一路排第一的事实更靠前：只靠 embedding 会丢掉精确关键词，只靠词法不会跨措辞。
  若把 `endpoint` 写成保留值 `"local"`（`model` 仍需非空，建议 `"local-hash-v1"`），
  则改走内置离线哈希向量：小写词元 + 字符 2/3-gram 经带符号 FNV 特征哈希进 256 维并
  L2 归一化，不联网、不读模型文件、不要求 `apiKeyEnv`，同一文本跨机器确定；它给拼写
  错误和词形变化提供模糊相似度（不是神经网络语义模型），结果 `meta.retrieval` 写
  `hybrid-rrf-local`。`endpoint` 与 `model` 要么都写、要么都不写，只写一半会在加载时报错；`apiKeyEnv` 为空则不发送 `Authorization`；
  `maxEntries` 只给最新的条目打分，默认 64、上限 512。向量不写第二条记忆存储，但会在
  `<dataDir>/memory/embeddings.json` 保存有上限的派生缓存（模型 + 文本的 FNV 键 → 向量，
  上限 4096 项 / 16 MiB，不保存记忆原文）；同一进程跨查询、以及重启后的新检索器都只嵌入
  新增条目与当前查询，缓存损坏、缺失或不可写时静默重算。远端请求失败、超时或返回维度不一致时，
  本次召回回退到词法排序，并在结果的
  `meta.retrieval` 写 `lexical-fallback`、`meta.retrievalError` 写原因。系统提示里的
  自动记忆注入仍然只走词法，避免每一轮都发网络请求。配置了但环境变量缺失时，
  `memory` 工具仍能用，`meta.retrievalNote` 会说明 embedding 为什么没参与。向量名次在候选数
  小于 96（默认 64 条）时仍用精确余弦线性扫描；当操作者把 `maxEntries` 调到 96 及以上时，
  对当前窗口使用确定性多表 LSH 近似检索（固定种子稀疏带符号随机投影生成 8 张 8-bit 表，
  查询只对同桶候选做精确余弦，未命中条目按原顺序排在候选之后；候选为空、查询为零向量
  或维度不符时回退全量精确扫描），不持久化索引文件。
- `memory.autoExtract`：默认 `true`。每个**完成**的回合结束后，`chat` 与 `web` 会再用
  同一个 provider 做一次不带工具的结构化调用，从“用户说了什么 + 助手最后说了什么”
  里提取最多 3 条持久偏好/项目事实；低于 0.75 置信度、疑似密钥、空文本、与现有条目
  完全相同的候选都会被丢弃，取消或失败的回合不提取。`web` 在后台线程里做，回答不
  等第二次调用；`chat` 在进程退出前同步做。失败只写 `web.log` 或 stderr，绝不把回合
  判成失败。按 token 计费的环境可以写 `"memory":{"autoExtract":false}` 关掉，此时仍可
  由模型显式调用 `memory` 工具。
- 记忆写入会做词法近义归并：归一化后相同的文本只算一条，短文本不会覆盖更详细的旧
  条目；新文本更具体、高重叠或只换了一个值时，先追加带 `supersedes` 的新条目，再
  追加 forget 旧条目。面板会把新条目标成“已合并旧记忆”。比较不调用 embedding，没
  有共享词的两个事实仍可能并存。
- 历史重复不会在读取时消失，但可以显式整理：
  `h-agent memory compact --dry-run` 先看会忘记哪些；去掉 `--dry-run` 才追加 forget
  行，原条目一个字节都不改。它默认整理 `global`，项目记忆要带
  `--scope project --workspace <path>`；`h-agent memory list` 看当前活条目，
  `h-agent memory forget <id>` 手动忘一条。Web 记忆面板的“整理重复”也先 dry-run
  列出“旧 #seq → 保留 #seq”，确认后才追加 forget 行。`compact` 只在没有近义重复时
  什么都不写。
- `oauth`：`preset` 可选订阅目录里的任意 id；OAuth 预置会填入该订阅登录的公开端点
  与厂商公开客户端 ID，API-key 预置只记录线路名与 base，不发起 OAuth。也可以不用预设，自己填
  `clientId`、`tokenUrl`、`authorizeUrl`（回环授权码 + PKCE）或
  `deviceAuthorizationUrl`（设备码）、可选 `clientSecret`、`scope`、`audience`、
  `redirectUri`、`tokenFile`、`tokenStyle`（`form` 或 `json`）。`tokenFile` 不填时，
  内置线路的默认账号令牌落在 `<dataDir>/oauth/<canonical-line>.json`，命名账号落在
  `<dataDir>/oauth/<canonical-line>.<account>.json`；账号名是 1–32 位 ASCII 字母、
  数字、`_` 或 `-`，空名字就是默认账号。`oauth.account` 与 `tokenFile` 互斥；显式
  填写 `tokenFile` 就是单文件覆盖，不享有按账号分离，账号名不能与它同时使用。
  预置只负责协议，
  不包含任何账号凭据；登录仍要操作者在浏览器里完成。显式字段覆盖预置，方便把
  预置指向本地测试服务。API-key 预置：先设 `H_AGENT_API_KEY`，`h-agent auth login`
  只把它写入 token 文件，不发起 OAuth；之后请求优先用 token 文件里的 key，
  没有配置预置时才回退到环境变量。`claude-api` 不会带 Claude Code 的 OAuth
  身份头，只有 `anthropic` 订阅预置才带。
  `workbuddy` 没有 OAuth client id 与 RFC 8628 token URL：`region` 选 `cn`（默认）
  或 `intl`，登录时 `POST <backend>/v2/plugin/auth/state?platform=cli` 拿 state 与
  authUrl，再轮询 `GET <backend>/v2/plugin/auth/token?platform=cli&state=...`，刷新走
  `POST <backend>/v2/plugin/auth/token/refresh`，带 `x-refresh-token` 和
  `x-auth-refresh-source`（CN 为 `plugin`，`.workbuddy.ai` 为 `workbuddy`）。
  token 文件额外保存 `domain` 与 `backend`；chat 请求带 `x-domain`、`x-product: SaaS`、
  `x-ide-name: CodeBuddyIDE`、`x-requested-with` 和 CodeBuddy CLI 的 user-agent。
  `intl` 端点还要求 `x-conversation-id`、`x-conversation-request-id`、
  `x-conversation-message-id`、`x-request-id`、`acp-connection-id` 这一组请求头，
  agent 会在构造客户端时生成。
  `glm-coding-plan` 也不是 RFC 6749：`region` 只用来选 `zai`（国际区）或
  `bigmodel`（国区）provider；`h-agent auth login` 自己开 flow、打印授权页、
  轮询 flow、换 Coding Plan key，token 文件的 access token 是换出来的
  `{apiKeyId}.{secretKey}`。`minimax-code` 用标准设备码，但设备请求额外带
  PKCE S256 challenge，轮询带同一个 verifier；两个预置都不需要客户自己注册应用。
  `h-agent auth login --manual-code` 为 Anthropic 这类使用远程 copy-code 回调的提供方
  提供手动路径：打印授权 URL，然后从 stdin 读浏览器给出的 `code#state`，不绑回环端口。
  `h-agent auth login` 写入 token，`h-agent auth status/logout` 查看或删除；访问 token
  在每次 LLM 请求前按需刷新，同一进程内用互斥锁、跨进程用 `<token>.lock` 文件锁
  串行化。Windows 上 token 文件用当前用户的 DPAPI 加密（文件前缀
  `H_AGENT_DPAPI_1`），Unix 上是 `0600`；旧明文 JSON 仍可读。
  `anthropic` 预置在请求上补 Claude Code 身份头与 system 前缀；`openai-codex`
  用 ChatGPT 后端 `/backend-api/codex/responses`，并从 access token 的
  `https://api.openai.com/auth.chatgpt_account_id` 取账户头发
  `chatgpt-account-id`，body 带 `store:false`。`openrouter` 换回的是永久 API key，
  没有刷新；API-key 目录里的线路只保存静态 key，同样没有刷新；`workbuddy`
  用浏览器 state/poll 登录并按 `x-refresh-token` 刷新；其余 OAuth 预置按 refresh token 刷新。
  `github-copilot` 先用 GitHub 设备码拿
  GitHub access token，再换短期 Copilot token；GitHub token 作为 refresh token 保存，
  `proxy-ep` 决定动态 API host，显式 `baseUrl`/`H_AGENT_BASE_URL` 会覆盖它。
  设备码流程要求 `github.com:443` 可达；如果 `api.github.com` 能通而 `github.com`
  超时，`auth login` 会在设备码轮询处报连接超时，这不是 token 交换代码的问题。
  需要走代理时设置 `HTTPS_PROXY=http://host:port`（也认 `HTTP_PROXY`/`ALL_PROXY`）；
  只支持 `http://` 代理，不读取 Windows 的 WinHTTP/WinINET 系统代理设置，
  `https://` 代理会被明确拒绝而不是降级。环境代理自动绕过 loopback 并遵守
  `NO_PROXY`。
- `store.fsync`：`turn`（默认）或 `every`。`turn` 把写盘攒成每 64 条一次、并且每轮
  结束必落一次；`every` 每条都落。差别只在**未完成**的一轮遇到蓝屏/掉电时能丢多少，
  进程自己崩了不丢（字节已在页缓存里）。本机实测两者 append 吞吐差约 15 倍
  （[bench.md](../ops/bench.md)）。
- `cache.providers[]`：给内置表不认识的线路声明缓存行为，键是 host（忽略端口），
  一条声明**替换**该 host 的内置行：
  `{"host":"gateway.example.com","mode":"automatic|explicit|unknown",
  "scope":"shared|account|unknown","ttlMs":300000,"staticPrefix":true,
  "allowsHistoryRewrite":false}`。`allowsHistoryRewrite` 管的是「这条线路改历史之后
  还能命中吗」，默认 `false`——没量过就不要假定它宽容。`mode:"explicit"` 只在
  Anthropic Messages wire 上生效：system、最后一个工具、最后一条消息的最后一个内容块
  各打一个 `cache_control:{"type":"ephemeral"}` 断点；OpenAI 兼容、Gemini、Responses
  线路不会因为这一行多出任何字节。`api.anthropic.com` 内置为 `explicit`，其余私有的
  Messages 网关保持 `unknown`，要显式打开就自己声明并先量过。
- `cache.prune`：`{"enabled":false,"keepRecent":3,"maxOutputBytes":2048}`。开了以后
  每次请求会把**较旧**的工具结果截到 `maxOutputBytes` 字节，**只影响发出去的字节**，
  日志与 `tool/result` 一个字符都不改。线路声明 `allowsHistoryRewrite:false` 时它
  拒绝执行，并在 `request/context.pruneBlocked` 上写明；`h-agent trace` 会出一条
  `prune blocked on N requests (policy forbids history rewrite)`。
- `context`：`{"contextWindowTokens":0,"compactAtTokens":0,"reserveOutputTokens":4096,
  "maxOutputTokens":0,"imageTokens":2048,"maxImages":20,"maxImageBytes":20971520}`。
  `0` 表示未知/不启用。窗口已知且没有显式
  `compactAtTokens` 时按 `(窗口 - reserve) * 80%` 得到压缩点；`maxOutputTokens > 0`
  会随每次请求发给 provider。预算估算按 ASCII 3 字节/token、非 ASCII 1 字符/token、
  图片 2048 token、工具 schema 与 tool call 参数都计入；它是保守上界，不是账单。
  一次请求的图片另受 `maxImages` / `maxImageBytes` 限制：超限时从最旧的图开始卸载，
  模型收到一段文本标记，原记录不动，卸载事实记为 `image/offload`。`maxImageBytes`
  按线上 base64 文本长度算（`ceil(bytes/3)*4`），因为图在请求里就是 base64。
  窗口未知时仍退回字节阈值 `compact_after_bytes`（默认 512 KiB）。
- 数据目录默认就是 home，典型内容：

  ```
  sessions/<id>.jsonl   会话日志，只追加
  index.db              SQLite 派生索引，删了能重建
  token                 界面用的 bearer token
  plugins/  skills/  experts/  workbenches/   各类扩展的扫描根
  ```

### 2.6 工具链约束（本机实测）

这些是在本机**测出来**的，不是选出来的：

- **最低 rustc 是 1.100.1**，写在 `Cargo.toml` 的 `rust-version` 里。依赖树本身只要求 1.89/1.88
  （`rusqlite 0.43` 要 1.89、`libsqlite3-sys 0.40` 要 1.88）；这次是把整个工作区主动统一到当前
  stable 1.100.1，不再把依赖的旧下限当成项目下限。整套测试在 1.100.1 上通过
  （`cargo test --workspace --offline`）。
- **Web 构建用 Node 26.15.1 LTS**，写在根目录 `.nvmrc` 和 `ci.yml` / `release.yml` 的
  Node 版本里；`web/package.json` 的 `engines` 对齐前端依赖的真实下限
  `^22.22.2 || ^24.15.0 || >=26.0.0`。浏览器工具的
  运行时下限仍是 Node 22：`browser_helper.mjs` 只需要 Node 22 的全局 `WebSocket`，不需要 26。
- **target 目录必须是全 ASCII 路径，而且它由环境决定，不写在树里。** 当 target 落在
  `D:\魔改版Agent框架\...` 这类路径里时，每个要编 C 的 crate 都会死在 `cl.exe` 的
  `D8050 ... 未能将命令行放入调试记录中`。曾经提交过一个
  `target-dir = "D:/agent-target/h"`，看起来是修法，结果弄坏了第一个 Linux CI job——
  在那台机器上 `D:/...` 是一个**含冒号的路径段**。所以 `.cargo/config.toml` 什么都不钉：
  `check.ps1` 在发现本 checkout 路径不是全 ASCII 时会推导 `CARGO_TARGET_DIR`，CI 每个 job 自己设，
  而裸 `cargo build` 需要你自己 export。它必须是环境变量而不能只是 `build.target-dir`，
  因为 e2e 会 spawn 真的 `h-agent` 二进制、并通过 `CARGO_TARGET_DIR` 找到它。
- **只能用 MSVC。** GNU 工具链装了但是坏的：
  `error calling dlltool 'dlltool.exe': program not found`。构建失败不许靠「换成 GNU」来「修」。
- **只能离线。** crate 来自 `D:\Rust\.cargo\config.toml` 里的 rsproxy 镜像，本机连不上 `crates.io`。
  用 `--offline`。加一个不在本地缓存里的依赖会报一个看起来像证书错误的失败。
- **交叉目标是编译检查，仅此而已。** 装了 `x86_64-unknown-linux-gnu` 与 `aarch64-apple-darwin`，
  本机没有这两个 triple 的链接器。`aarch64-unknown-linux-gnu` 与 `aarch64-pc-windows-msvc` 没装。
  `make release` 检查除 `h-agent-cli` 之外的每个 crate；排除它是因为 `rustls`/`ring` 需要本机没有的
  目标 C 编译器（`cc`）。原生 CLI 由 `cargo build --release --offline` 覆盖。
