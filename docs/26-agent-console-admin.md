# 26 Agent 控制台：管理面缺口与第一批实施

**状态：第一批、队列查看/单条撤回/排序/暂停/来源与时间、Provider 读写路径（按线路与账号令牌文件）与健康探测、工作树/恢复点、工作台技能与专家过滤、定时任务修改/暂停/排队运行、PR/verify 结果与 PR 创建、系统 GitHub 凭据、Team 派工/停止/重试/依赖/名册/日志/runner 级取消、子代理新建/追加一轮/停止、成本与上下文视图、Provider 已见模型、Skills/MCP 安装与启停已实现（2026-12-03）；Provider 写路径与技能/MCP 变更需要重启或新会话生效；上游价格表仍不伪造**

**读法：** 本文按时间追加，后一节会覆盖前一节的边界；判现状时看最新日期与代码，不要只读某一句“未做”。表内门禁数字都是各节日期的快照，不是当前读数；当前值见 [manual/verification.md](manual/verification.md)。

[25 号任务书](25-agent-console.md) 把 `web/` 从单会话监督台补成了 Agent 控制台，
但它把范围锁在“派活、监督、验收、控制、复用”五个闭环里。随后对前端与后端的
审计回答了另一个问题：**作为单机本地 Agent 控制台，核心闭环完整；作为全功能
Agent 产品，不完整。** 这篇不是把审计结论再抄一遍，而是把缺口变成一张有先后、
有边界、有验收办法的施工图，并记录第一批已经落地的三组写路径：目标/定时、队列、
Provider。写路径的共同前提没有变：**界面上的每个按钮，都必须对应一条服务端已经
证明的写路径或一份已经存在的持久状态。**

判断标准只有一句：**界面上的每个按钮，都必须对应一条服务端已经证明的写路径或
一份已经存在的持久状态。** 没有路由就不画按钮，没有持久化就不假装它会被记住。

## 1. 缺口矩阵

| 缺口 | 现在有什么 | 本批 | 为什么 |
| --- | --- | --- | --- |
| 目标创建 / 结束 | `GET /api/sessions/{id}/goal` 只读；`agent-evolution goal start/end` 能写日志 | **做** | 目标本来就是 `goal/*` 事件，写路径可以复用日志锁与现有折叠，不需要新的信任边界 |
| 定时任务创建 / 修改 / 删 / 暂停 / 排队运行 | `GET /api/delivery/schedules.ts` 只读；`agent-evolution schedule add/remove` 能写注册表；面板已能创建、编辑、暂停/恢复、删除、为下一 tick 排队一次运行 | **已做** | 注册表仍是 `agent-evolution-schedule` 的 `tasks.json`；浏览器只排队，不自己开回合，触发仍归 `agent-evolution schedule run` |
| Provider / 模型账号管理 | CLI 有登录、密钥、OAuth；`GET /api/providers/providers.ts` 读快照；设置页可切换已有线路/账号、写 API key、启动浏览器登录；`POST /api/providers/probe` 发一次最小真实请求 | **读写与探测都已做** | 写路径复用按线路与账号的受保护令牌文件与 `agent-evolution auth` 的 OAuth 流程；切换前核对 token 的 `preset`，请求时再核对一次，避免把上一条线路的 bearer 发给新 host；探测只打当前或内置线路，失败仍是 200，只回状态与固定说明 |
| Provider 已见模型 | `GET /api/providers/models` 扫会话日志头部，按模型数不同会话 | **已做（工作区口径）** | `agent_evolution_llm` 没有 `/models` 列表 API，内置线路目录也没有模型字段；因此只报告本机真正用过的模型，不联网、不冒充供应商目录 |
| 成本 / 上下文视图 | `GET /api/sessions/{id}/usage` 折出上游回报的 token 与最后一次上下文；会话头「详情」打开右栏后，在「成本」分面查看 | **已做（只报已知）** | 没有价格表就不算钱；`reportedMessages` 为零时明确显示“不可知”，不是 0 元 |
| 会话详情右栏 | 工具、子代理、交付、成本、团队五个分面收进右栏「详情」页；页内一行小页签，只有访问过的分面挂载 | **已做** | 不再占对话底部五行；交付表单和成本刷新在切页签后仍保留；没有计划或团队时各自说“没有”，不画空板 |
| Skills / MCP 安装与启停 | `GET /api/skills`、`GET /api/mcp`；技能改名为 `SKILL.md.disabled`，MCP 写 `config.json` 的 `disabled`；安装复制本地技能目录或写 MCP 条目 | **已做（最小真实）** | 没有市场协议就不假装有：技能安装只接受本地目录，复制后必须被扫描器接受；MCP 写入加 `config.json.lock`、整份校验、`.json.bak`；不下载、不解析版本、不做签名 |
| 工作台 `skills:` / `experts:` | 包字段早已解析并上报，但装配层不过滤 | **已做** | 装配层按非空列表裁剪 `skill` / `expert` 工具；空列表表示不限制；缺失 slug 进启动诊断；团队只在全员保留时留下 |
| PR / CI / review queue | CLI 的 `agent-evolution pr`/`verify` 把结果写进 `<dataDir>/reports/sessions/<id>/`；`GET …/delivery` 只读；会话页有结果面板与创建 PR 表单；`POST …/pr/publish` 启动写入进程，令牌可随请求走 stdin，也可用系统凭据 | **已做** | 令牌不进 argv、环境变量、日志或回执；spawn 后的结果归 `reports/pull-requests/<session>.log`。`GET/POST/DELETE /api/github/credential` 把**一个**令牌存进 Windows Credential Manager（`agent-evolution:github:token`），状态路由只回 `available/saved/backend/note`，永不回 token；没有内置 GitHub App，也没有仓库级审批队列 |
| 每会话 worktree | `worktree` 工具可由 agent 调用；会话级路由与面板已接 | **已做** | 路由复用同一 `WorktreeTool`，工作区来自 `session/start`；写动作受 `workspace_write` 约束 |
| Team 控制 | `GET /api/collaboration/teams.ts`、`GET /api/teams/{board}` 只读；`GET /api/teams/roster` 名册、`GET /api/teams/{board}/log` 后台日志；`POST /api/collaboration/teams.ts` 派工、`POST /api/teams/{board}/stop` 停止、`POST /api/teams/{board}/retry` 重跑；板 JSON 带 `blockedBy`，前端有“依赖”列与“重试待办” | **已做（runner 级）** | 派工进程带 `--cancel-file`，停止先写取消文件，运行器在下一个 worker 边界停住并把未开始 worker 的任务退回 pending；3 秒内没退出才杀进程树。重跑复用同一板，跳过 `completed`，重新认领 `pending`/`failed`。旧板停止只写取消文件并回 `requested:true`，服务不猜 pid |
| Team 名册与日志 | CLI 的 `agent-evolution team list --json` 被同步调用，日志来自 `<dataDir>/reports/teams/<board>.log` | **已做** | 名册只读 Markdown 扫描；日志最多 1 MiB，超长标 `truncated`，缺失 404，板名拒绝路径穿越 |
| Checkpoint / 文件级回滚 | `checkpoint` 工具写 `.agent-evolution/checkpoints`；会话级 `/fork` 已有；列出/恢复/丢弃已接 | **已做** | 复用 `checkpoint::list/restore/discard`，不另写一套快照规则；部分恢复如实返回 `partial` |
| Memory / 子代理控制 | 记忆读写路由已有；子代理只读树、追加一轮、取消标记；`POST /api/sessions/{id}/subagents` 新建纯对话子代理，服务端先写目录行 | **已做** | 派工对 `continuable` 子代理启动 `agent-evolution subagent prompt` 进程；停止写 `<child>.cancel`，运行器在下一次轮询时停；新建的 child 是 one-shot 且没有工具，浏览器不伪造 runner 协议 |
| 消息队列界面 | 持久 inbox 与 `agent/inbox` 折叠已在后端；面板可查看、单条撤回、在队列内上移/下移、暂停/恢复投递 | **已做** | 全部只读日志再追加一行；暂停是一行控制行，只阻止下一次领取，不取消已运行回合 |

## 2. 第一批：目标与定时任务

### 2.1 目标

目标不是服务器状态，而是会话日志里的三行事件：`goal/created`、`goal/continued`、
`goal/ended`。本批新增两条写路由，仍然只追加事件，不重写日志：

| 方法 | 路径 | 请求 | 成功 | 失败 |
| --- | --- | --- | --- | --- |
| `POST` | `/api/sessions/{id}/goal` | `{ "text": "...", "maxRounds": 10 }`（`maxRounds` 可省，默认 10） | `201` + `{ "goal": {...} }` | 404 会话不存在；409 已有进行中的目标；422 文本为空、轮数为 0 或没有正文；400 文本超限或缺少 `text` 成员 |
| `POST` | `/api/sessions/{id}/goal/end` | `{ "reason": "complete" \| "blocked" \| "cancelled", "note": "..." }`（`note` 可省） | `200` + `{ "goal": {...} }` | 404 会话不存在；409 没有进行中的目标；422 原因不认识；400 备注超限 |

规则：

1. **一次只开一个目标。** 已经有 `active` 目标时，第二次创建是 409，不是悄悄把
   前一个目标覆盖掉。目标结束后可以再开一个新目标；折叠取最近的 `goal/created`。
2. **结束只写 `goal/ended`。** `complete`、`blocked`、`cancelled` 是操作者能说的
   三个词；`exhausted` 是循环自己的预算结论，不由界面代写。
3. **创建目标不会自动开一轮。** 它只记录“接下来要往哪走”；下一轮仍由用户发消息、
   CLI 的 goal 回合或既有 runner 触发。界面不把“记录”说成“已开始执行”。
4. **检查与追加在同一把会话锁里。** 两个并发的“开始目标”不能都看到“没有目标”
   然后各写一行；锁内读折叠、锁内追加，和 `rename` / `archive` 的写法一致。
5. **事件仍是唯一真相。** 成功响应里的 `goal` 是追加后重新折叠出来的，不是处理器
   自己拼的视图；刷新、重启、fork 后读者看到的都是同一份日志。

### 2.2 定时任务

定时任务注册表是 `<dataDir>/schedule/tasks.json`，CLI 与 HTTP 读写同一份文件。
触发记录是旁边的 `<dataDir>/schedule/deliveries.jsonl`，一行一次触发
（`{taskId, atMs, firedMs, session, ok, code}`，`session` 是会话日志的 join key），
上限 200 行、超限丢最旧；`agent-evolution schedule history [--id] [--limit] [--json]` 读它。
`tasks.json` 的格式不变：`runs` 与 `lastRunMs` 只回答“跑过几次、上次何时”，
回答不了“昨天 09:00 这一次到底跑没跑”，那份历史才放在旁挂文件里。
本批新增：

| 方法 | 路径 | 请求 | 成功 | 失败 |
| --- | --- | --- | --- | --- |
| `POST` | `/api/delivery/schedules.ts` | `{ "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "...", "target": "s_..." }`（`target`、`startMs` 可省） | `201` + 完整 `GET /api/delivery/schedules.ts` 报告 | 422 规则解析失败、规则或提示为空、`startMs` 为负；409 注册表拒绝；500 注册表读写失败 |
| `DELETE` | `/api/schedules/{id}` | 无 | `200` + 完整报告 | 404 没有这个任务；500 注册表读写失败 |
| `PATCH` | `/api/schedules/{id}` | `{ "rule"?: "...", "prompt"?: "...", "startMs"?: 0, "paused"?: true }` | `200` + 完整报告 | 422 空对象、规则解析失败、空提示、负 `startMs`；404 没有这个任务；500 注册表读写失败 |
| `POST` | `/api/schedules/{id}/run` | 无 | `200` + 带 `runRequestedMs` 的完整报告 | 404 没有这个任务；500 注册表读写失败 |

规则：

1. **先解析，再落盘。** 与 `agent-evolution schedule add` 一样，规则解析失败时一个字节都不写；
   一条永远无法触发的规则比没有规则更糟。
2. **写后返回完整报告。** 创建/删除都复用只读路由的 `report()`，客户端不需要再发
   一次 GET，也不会看到“写成功但列表还是旧的”的中间态。
3. **`nextMs: null` 是事实。** 规则没有下一次触发时仍然是 `null`，不是错误；报告
   里的诊断行原样显示，不解析成 UI 状态。
4. **Web 管理计划，不直接开回合。** 暂停/恢复与修改只写注册表；“立即运行”只把
   `runRequestedMs` 排队，真正投递仍由 `agent-evolution schedule run`（或外部定时器）完成。
   这样浏览器不需要一条自己启动模型回合的权限。
5. **目标是可选的。** 界面默认把新任务指向当前会话；注册表本身允许没有 target，
   由 CLI 的 tick 决定新建会话还是继续已有会话。

### 2.3 队列查看、单条撤回、排序与暂停

队列不是新状态，是 `agent/inbox` splice 行与控制行的折叠结果。本节四条路由：

| 方法 | 路径 | 请求 | 成功 | 失败 |
| --- | --- | --- | --- | --- |
| `GET` | `/api/sessions/{id}/inbox` | 无 | `200` + `{ "nextTurn": [...], "nextStep": [...], "lastSeq": 17, "paused": false }` | 404 会话不存在；500 日志读不懂 |
| `POST` | `/api/sessions/{id}/inbox/cancel` | `{ "id": "..." }` | `200` + `{ "id": "...", "cancelled": true, "seq": 18 }` | 404 没有这条待处理消息；422 id 为空；500 写日志失败 |
| `POST` | `/api/sessions/{id}/inbox/move` | `{ "id": "...", "toIndex": 0 }` | `200` + `{ "id": "...", "toIndex": 0, "seq": 19 }` | 404 没有这条待处理消息；422 索引越界或没变化、id 为空；500 写日志失败 |
| `POST` | `/api/sessions/{id}/inbox/pause` | `{ "paused": true }` | `200` + `{ "paused": true, "seq": 20 }`；已是目标状态时 `seq: 0` | 404 会话不存在；422 空正文；400 `paused` 缺失或不是布尔；500 写日志失败 |

规则：

1. **撤回只删一条。** 未知或已被领取的 id 是 404，且不追加任何行；不能把错误 id
   解释成“清空队列”。
2. **折叠与追加同一把锁。** 两次并发撤回不能都按同一份 splice 前索引去删；第二次
   会发现索引已不成立。
3. **已被领取的不在列表里。** 这里的“待处理”由日志决定，不是进程内队列；一条消息
   被轮次领取后从投影消失，记录里仍有它产生的 `user/message`。
4. **来源与时间来自日志，不靠猜。** 新行在 `inserted` 里带 `source`，折叠时把
   信封 `ts` 记为 `at`；旧行两者都省略，面板显示“来源未记录”，不补成“user”或
   1970。移动会原样带过这两个字段。
5. **排序只在同一条队列内。** `move` 用一行 splice 替换旧位置到新位置之间的整段，
   不会让消息重复或消失；跨 `nextTurn` / `nextStep` 搬动会改变模型何时看到它，
   属于另一条承诺，路由直接拒绝。
6. **暂停是日志行，只挡下一次领取。** `pause` 写一行 `{"paused": bool}`，`GET` 的
   `paused` 是折叠结果；暂停期间队列照常列出，`kick` 与回合内 `nextStep` 注入都
   领取不到，但已经运行的回合不被取消。旧读者缺少 `paused` 分支时跳过该行，不会
   把它当成一条消息。

### 2.4 Provider 状态与写路径

设置页的“模型与线路”分成两半：读的是进程快照，写的是磁盘配置。五条路由都只
面对 loopback，并复用现有 `prepare_post` 的 Origin、协议头与 JSON Content-Type
检查；服务端只看到 `Admin` trait，读 `config.json` 与令牌文件的代码仍全部在
`agent-evolution-cli`。

| 方法 | 路径 | 请求 | 成功 | 失败 |
| --- | --- | --- | --- | --- |
| `GET` | `/api/providers/providers.ts` | 无 | `200` + 线路、账号、模型、协议、端点、凭据来源、备用线路与内置线路/账号目录 | 405 非 GET；内嵌服务器返回 `available:false`，不是错误 |
| `POST` | `/api/providers/select` | `{ "provider": "anthropic", "account": "work", "model": "..." }`（`account`、`model` 可省或为空） | `200` + `{ provider, account, label, model, restartRequired:true, message }` | 400 不是内置线路或账号名非法；409 目标线路/账号没有自己的凭据或 token 属于别的线路；501 没有写入口 |
| `POST` | `/api/providers/key` | `{ "provider": "relayone", "account": "work", "key": "...", "model": "..." }` | `200` + 同上写响应 | 400 空 key、超过 16 KiB、含控制字符或账号名非法；409 该线路不接受 key；501 没有写入口 |
| `POST` | `/api/providers/oauth` | `{ "provider": "anthropic", "account": "work" }` | `202` + `{ id, provider, account, state:"starting" }` | 400 未知线路或账号名非法；409 API-key 线路或同一线路/账号已有进行中的登录；501 没有写入口 |
| `GET` | `/api/providers/oauth/{id}` | 无 | `200` + `{ id, provider, account, state, url, code, message }` | 404 没有这个登录；501 没有写入口 |

规则：

1. **快照不是实时查询。** `GET` 的数据在 `agent-evolution web` 启动时由 CLI 组装；写路由
   只改磁盘，当前进程的 provider 仍是启动时建好的，所以每条成功响应都带
   `restartRequired:true`，页面明说“重启后生效”。
2. **不发布秘密。** 读快照的 `credential` 只写 `token-file` / `environment` /
   `missing` / `inherited`；`token-file` 只在令牌的 `preset` 与当前线路规范化后
   一致时出现，空文件、别的线路的令牌或读不出的文件都写 `missing`。写响应没有
   key 或 token 字段；OAuth 轮询只返回授权 URL、用户码与状态。配置路径、令牌路径
   与环境变量名都不进响应。
3. **HTTP crate 不读配置。** `agent-evolution-server` 只调用 `AdminHandle`；`ProviderAdmin`
   是唯一读写 `config.json` 与令牌文件的地方。内嵌服务器没有 admin 时返回
   `501 not_implemented`，不伪装成写成功。
4. **切换不借令牌。** `select` 只接受内置线路；它先用目标线路的配置探测令牌文件，
   要求 token 的 `preset` 与目标线路规范化后一致。没有凭据或属于别的线路都是 409，
   界面提示“先登录或写 key”，而不是把旧 bearer 带过去。
5. **请求时再核对一次。** `ProviderAdmin` 的检查挡不住两个进程同时改配置与令牌；
   `Runtime::access_token` 在每次取 token 时重新比较 token 的 `preset` 与当前线路，
   不一致就拒绝发送。这是最后一道门，失败是明确错误，不是静默降级到别的凭据。
   读快照也做同一 `preset` 核对，只返回“这条线路是否有可用凭据”，不读取或显示 token 值。
6. **key 只进受保护文件。** `set_key` 只接受 API-key 线路；空 key、超过 16 KiB、
   含控制字符的 key 在写任何文件前就被拒绝。key 作为 `StoredToken.access_token`
   写入现有受保护令牌文件，`preset` 记为目标线路；它不写入 `config.json`、不进
   日志、不回显。若令牌已写而配置失败，错误会明说“key 已写入但 config 未更新”。
7. **OAuth 在后台线程，页面轮询。** `begin_oauth` 只接受 OAuth / WorkBuddy 线路；
   同一线路已有 `starting` / `waiting` 登录时是 409。登录复用 `agent-evolution auth` 的
   流程但不自动打开浏览器；`LineSink` 只保留 `open:` 与 `code:` 两行，token 即使
   被上游误打印也不会经状态路由回显。登录完成时在配置锁内再确认当前线路仍是目标；
   如果操作者已经切走，令牌不写入，状态返回失败，避免登录结果覆盖新的选择。
8. **配置是原子的 patch。** 写配置保留未知成员，只改 `provider`、非空 `model`、
   清空 `baseUrl`、设置 `oauth.preset`，并删除 12 个属于旧 preset 的 OAuth 字段
   （`clientId`、`authorizeUrl`、`tokenUrl`、`scope`、`redirectUri` 等）；
   `tokenFile` 与 `region` 保留。临时文件先经 `Config::load` + `validate`，再写
   `config.json.bak`，最后 rename。`cfg` 锁覆盖 select/key/登录完成整个“检查凭据 →
   写令牌 → 写配置”区间，`write_lock` 再串行化临时文件周期；两个写请求不能把
   一条线路的令牌和另一条线路的 config 交错落盘。
9. **按线路与账号令牌文件。** 内置线路默认写到
   `<dataDir>/oauth/<canonical-line>.json`，切换线路、写 key 或登录只改目标线路/账号
   的文件，不再替换上一条线路或另一个账号的凭据；切回旧线路/账号不需要重新登录。
   命名账号写到 `<dataDir>/oauth/<canonical-line>.<account>.json`，账号名是
   1–32 位 ASCII 字母、数字、`_` 或 `-`，空名字是默认账号；命名账号没有旧文件回退。
   `oauth.tokenFile` 仍是显式的单文件覆盖，与账号名互斥；设置它就不要期待按线路/
   账号并行。改造前的 `<dataDir>/oauth.json` 只在记录着当前线路同一个 `preset` 时
   作为默认账号的只读回退；别的线路的旧 token 不会被借用，`logout` 也只删除匹配
   当前线路/账号的文件。设置页显示每个线路已发现的账号；输入新账号名后写 key 或
   登录即建立该账号。`agent-evolution auth login|status|logout --account <name>` 用同一条
   路径，只对本次调用选择账号，不改 `config.json`。
10. **目录不是承诺。** `lines` 只列内置线路；自定义网关仍出现在 `provider` /
    `label`，但 `select` 不接受它，客户端不得假定每个 id 都能切换。

## 3. 设计约束

1. **秘密只落在按线路的受保护令牌文件。** 本批新增的 API key 作为 `StoredToken`
   写入当前线路的 `<dataDir>/oauth/<preset>.json`，或操作者显式设置的
   `oauth.tokenFile`（DPAPI / 受限权限），不写入 `config.json`、不进入事件日志、
   不进入前端存储。浏览器提交的 key 只经 loopback 请求体到 CLI，提交后组件立即
   清空；OAuth 回调仍走现有回环 + PKCE 流程。
2. **写路径必须有 Origin / 协议头检查。** 本批所有 POST / DELETE 都走现有
   `prepare_post` 的同一套检查；没有绕过，也没有“本地所以不用检查”。
3. **错误要能分辨。** 409 是“状态冲突”（已有目标 / 没有目标），422 是“请求本身
   不成立”，500 是“磁盘或注册表坏了”。界面按状态给出不同的下一步，不把三者
   都写成“操作失败”。
4. **不抬高首屏预算。** 目标面板与定时任务表单都在现有懒加载的
   `SessionUtilities` chunk 里；不为两个表单新增 eager import 或 npm 依赖。
5. **测试用真实 HTTP。** 路由测试走 loopback 监听与真实 token，不直接调用处理器；
   组件测试只证明界面行为，不替代服务端契约。

## 4. 仍未做

| 看起来顺手的事 | 为什么不做 |
| --- | --- |
| 从网络安装/升级 Skill 或 MCP | 当前只复制本地目录、只写本地条目；下载需要来源校验、版本、签名与失败回滚，属于市场/插件协议，不能用一个“安装”按钮冒充 |
| 把 Provider 令牌也搬进系统钥匙串 | GitHub 令牌已进 Windows Credential Manager；Provider 令牌仍按线路/账号写受保护文件，迁移需要一次性读取旧文件、逐条写钥匙串并保留回退，不能在这一轮顺手改 |
| 从界面给新子代理配工具 | 新建的 child 是纯对话、无工具；工具集、深度与权限仍由会话里的 `subagent` 工具决定，浏览器没有这套上下文 |
| 重启后停旧团队 | 服务只持有本进程启动的子进程句柄；重启后 pid 可能被复用，凭目录名猜 pid 会杀掉无关进程。旧板现在只写取消文件并回 `requested:true`，不会假装已停 |
| 从一次探测推断线路模型目录 | 探测回答“此刻是否应答”，不回答“有哪些模型”；`GET /api/providers/models` 只报告本机用过的模型 |

## 5. 下一批的顺序

这一批把上一版列的三项都做成了最小真实路径；再往前需要新协议而不是新按钮：

1. **市场级安装。** 来源、版本、签名、卸载与回滚，接 `agent-evolution market`，不再复制目录。
2. **系统钥匙串里的 Provider 凭据。** GitHub 那一条已经进了 Windows Credential Manager；下一步是把按线路/账号的 Provider 令牌也迁进去，并保留旧文件回退。
3. **按线路的模型清单。** 需要供应商提供列表 API 或一份带来源与日期的目录；没有
   来源就不编。

## 6. 完成定义

- `POST /goal`、`POST /goal/end`、`POST /schedules`、`DELETE /schedules/{id}` 在
  `crates/server/src/http/routes.rs` 有行，`crates/server/tests/routes_table.rs` 全部能问到。
- 目标：空文本、0 轮、重复开始、无目标结束、未知原因都有测试；成功路径读回
  的事件与 `GET /goal` 一致。
- 定时任务：非法规则不落盘、创建后列表出现、删除后列表消失、删除不存在的 id
  是 404；注册表损坏仍是诊断而不是 500/空列表混淆。
- Provider：`GET /api/providers/providers.ts`、`POST /api/providers/select`、`POST /api/providers/key`、
  `POST /api/providers/oauth`、`GET /api/providers/oauth/{id}`、`POST /api/providers/probe`
  在 `ROUTES` 有行，`routes_table` 全部能问到；快照携带当前线路、模型、协议、端点、
  凭据来源、备用线路与目录；内嵌服务器是 `available:false`，写路由与探测没有 admin 时是
  `501 not_implemented`；响应中不出现 key/token/令牌路径/环境变量名或上游正文。
- Team：`GET /api/teams/roster`、`GET /api/teams/{board}/log` 只读；派工进程带
  `--cancel-file`，`stop` 先写取消文件；测试证明取消计划不进入 runner、已认领任务退回
  pending、transcript 记录 `cancelled before start`。
- GitHub 凭据：`GET/POST/DELETE /api/github/credential` 在 `ROUTES` 有行，
  `routes_table` 全部能问到；状态只含 `available/saved/backend/note`，POST 校验
  20–4096 个 ASCII 字符且不含空白，非法是 422；没有 CLI 宿主是 501；非 Windows 是
  `available:false` 且拒绝保存，不写无保护文件。
- Provider 写安全：没有目标线路凭据的 `select` 是 409；token 的 `preset` 与目标
  不一致时 `select` 是 409，且 `Runtime::access_token` 在请求时再次拒绝；key 为空、
  超长、含控制字符时不写任何文件；写配置保留未知成员并清理旧 preset 字段；登录
  只接受 OAuth 线路，同一线路并发登录是 409；OAuth 状态只回 URL、用户码与状态；
  `select`/`set_key`/登录完成在同一个配置锁内完成凭据检查与落盘；迟到的登录不得
  覆盖已经发生的线路切换；只读快照的 `token-file` 必须与当前线路的 `preset` 一致。
- 前端：目标面板能创建/结束并刷新父级 chip；定时面板能创建/删除并刷新列表；
  设置页能切换线路、写 key（提交后清空）、显示 OAuth 授权 URL/用户码与轮询结果；
  无 writer 时退回只读提示；失败显示服务端句子；没有目标/没有任务时各自说自己的话。
- `npm run typecheck`、`npx vitest run`、`npm run build`、相关 `cargo test`
  全绿；没跑过的门禁不写成通过。

## 7. 验收记录

### 2026-12-02 第一批

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 文档计数 | `node scripts/check-doc-counts.cjs` | `ok (26 crates, 31 docs, 40 event types, 39/57/8 conformance files)` |
| 文档链接 | `node scripts/check-links.cjs` | `418 relative links and 1145 backticked paths in 139 files`，全部解析 |
| 译文结构 | `node scripts/check-translations.cjs` | 3 对译文结构一致 |
| 格式 | `cargo fmt --all --check` | 通过 |
| Clippy | `cargo clippy --offline --workspace --all-targets -- -D warnings` | 通过；本机需先设 `RUSTC_STAGE=1`，见下 |
| 服务端测试 | `cargo test --offline -p agent-evolution-server --tests` | 24 个测试二进制、245 条测试，0 失败 |
| 新增路由测试 | `cargo test --offline -p agent-evolution-server --test goal_route --test schedule_route --test routes_table --test http_conformance` | goal 12、schedule 8、routes 3、conformance 3 全过 |
| 前端测试 | `cd web; npx vitest run` | 118 个文件、1141 条测试全绿 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run audit:i18n` | 通过；eager 682819 raw / 213105 gzip，未超预算 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target-p1\debug\agent-evolution.exe` | 13/13 PASS，含 `goal panel open close` |

浏览器证据已随旧审计归档移除
与 `...-700.png`；门禁在关闭目标面板之后截图，所以截图证明的是外壳与窄屏，
目标面板本身由 `PASS goal panel open close` 的文本断言证明。

### 2026-12-02 队列查看与单条撤回

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 服务端全量测试 | `cargo test --offline -p agent-evolution-server --tests -- --test-threads=1` | 25 个测试二进制、245 条测试，0 失败；`inbox_route` 3 条 |
| 格式与静态检查 | `cargo fmt --all --check`、`cargo run -q -p archcheck --`、`cargo clippy --offline -p agent-evolution-agent -p agent-evolution-server -p agent-evolution-cli --all-targets -- -D warnings` | 通过；本机仍需 `RUSTC_STAGE=1` |
| 前端测试 | `cd web; npx vitest run` | 119 个文件、1144 条测试全绿；`InboxPanel.test.tsx` 3 条 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run budget`、`npm run audit:i18n` | 通过；eager 683951 raw / 213310 gzip，total 1479083 gzip，未超预算；unknown 键为空 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 14/14 PASS，新增 `inbox panel open close` |
| 文档计数 | `node scripts/check-doc-counts.cjs` | `26 crates, 32 docs, 40 event types, 39/57/8 conformance files` |
| 文档链接与译文 | `node scripts/check-links.cjs`、`node scripts/check-translations.cjs` | 425 条相对链接、1160 条反引号路径、3 对译文结构全部通过 |

浏览器证据已随旧审计归档移除
与 `...-700.png`；门禁在关闭队列面板后截图，队列面板本身由
`PASS inbox panel open close` 的文本断言证明（`输入队列`、`下一轮`、`下一步`、
`没有待处理的消息`、`已被领取的消息不在这里`）。

### 2026-12-02 Provider 只读状态

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 服务端全量测试 | `cargo test --offline -p agent-evolution-server --tests` | 26 个测试二进制、253 条测试，0 失败；`providers_route` 3 条、`routes_table` 3 条、`http_conformance` 3 条 |
| Agent 全量测试 | `cargo test --offline -p agent-evolution-agent` | 142 条测试，0 失败 |
| 核心契约 | `cargo test --offline -p agent-evolution-core --test contract` | 3 条通过；事件目录与语料计数未漂移 |
| 格式与静态检查 | `cargo fmt --all`、`cargo run --offline -q -p archcheck --`、`cargo clippy --offline --workspace --all-targets -- -D warnings` | 通过；本机仍需 `RUSTC_STAGE=1` |
| 前端测试 | `cd web; npx vitest run` | 121 个文件、1153 条测试全绿；`ProviderSection.test.tsx` 4 条、`providers.test.ts` 4 条、`SettingsPage.test.tsx` 26 条 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run budget`、`npm run audit:i18n` | 通过；eager 686705 raw / 214077 gzip，total 1481374 gzip，未超预算；`missingEn: []`、`unknown: []` |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 15/15 PASS，新增 `provider panel open close` |
| 文档计数 | `node scripts/check-doc-counts.cjs` | `26 crates, 32 docs, 40 event types, 39/57/8 conformance files` |
| 文档链接与译文 | `node scripts/check-links.cjs`、`node scripts/check-translations.cjs` | 425 条相对链接、1160 条反引号路径、3 对译文结构全部通过 |

浏览器证据已随旧审计归档移除
与 `...-700.png`；门禁在关闭设置页后截图，Provider 面板本身由
`PASS provider panel open close` 的文本断言证明（`当前进程`、`fake`、
`由环境或令牌决定`、`环境变量`、`这一页只读`），并验证了关闭设置页后回到原会话。

### 2026-12-02 Provider 切换、写 key 与浏览器 OAuth

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 服务端全量测试 | `cargo test --offline -p agent-evolution-server --tests` | 26 个测试二进制、257 条测试，0 失败；`providers_route` 7 条、`routes_table` 3 条、`http_conformance` 3 条 |
| CLI 全量测试 | `cargo test --offline -p agent-evolution-cli` | 432 条测试，0 失败；`provideradmin` 9 条、OAuth token 隔离 1 条、API-key 写 1 条 |
| 格式与静态检查 | `cargo fmt --all --check`、`cargo run --offline -q -p archcheck --`、`cargo clippy --offline --workspace --all-targets -- -D warnings` | 通过；本机仍需 `RUSTC_STAGE=1` |
| 前端全量测试 | `cd web; npx vitest run` | 121 个文件、1158 条测试全绿；`ProviderSection.test.tsx` 6 条、`providers.test.ts` 7 条 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run budget`、`npm run audit:i18n` | 通过；eager 689172 raw / 214633 gzip，total 1483997 gzip，未超预算；`missingEn: []`、`unknown: []` |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 15/15 PASS；`provider panel open key write close` 真实提交了一个临时 key，观察到“已写入”并确认输入框清空 |
| e2e acceptance | `cargo test --offline -p agent-evolution-e2e --test acceptance` | 12 条通过；`run_chat` 的 20s 超时把卡住的子进程变成普通失败，不再挂住整个 workspace 门禁 |
| 文档计数 | `node scripts/check-doc-counts.cjs` | `26 crates, 32 docs, 40 event types, 39/57/8 conformance files` |
| 文档链接与译文 | `node scripts/check-links.cjs`、`node scripts/check-translations.cjs` | 425 条相对链接、1160 条反引号路径、140 个文件；3 对译文结构全部通过 |

**边界修复。** 这一轮补了三类并发/状态边界：

- `select`、`set_key` 与 OAuth 完成都在 `cfg` 锁内完成“检查凭据 → 写令牌 →
  写配置”，`write_lock` 只负责临时文件周期；两个写请求不能交错成“config 是 A、
  token 是 B”。`provideradmin` 的并发测试用两个线程各写一条 API-key 线路 25 轮，
  每轮重新读盘断言 provider 与 token `preset` 相同。
- OAuth 后台登录完成时再确认当前线路仍是目标，或登录开始时记录的
  `provider` / `preset` / `baseUrl` 三字段未变；操作者已切走则返回失败且不写令牌，
  不让一个迟到的登录把 config 切回旧目标，也不在同一条线路上白丢一次登录结果。
- `CredentialProbe` 现在读取 token 的 `preset` 后才报告 `token-file`；别的线路留下的
  文件、空文件、读不出的文件都报告 `missing`。只读快照仍不返回 token 值。

浏览器证据已随旧审计归档移除
与 `...-700.png`；门禁在关闭设置页后截图，Provider 写路径由
`PASS provider panel open key write close` 的行为断言证明。该门禁只验证了
API-key 写入与页面状态；真实外部 OAuth 授权（Anthropic/Codex/WorkBuddy 的
真实账号往返）没有在本机执行，OAuth 路由与轮询由服务端 fake admin、组件测试与
现有 OAuth 流程单测覆盖。不能把这部分写成“真实登录已验证”。

### 2026-12-02 Provider 按线路令牌文件

| 项 | 命令 | 结果 |
| --- | --- | --- |
| CLI 全量测试 | `cargo test --offline -p agent-evolution-cli` | 437 条测试，0 失败（lib 388、CLI 集成 48、store_policy 1）；`oauth::tests` 37 条、`provideradmin` 10 条、`providers::tests` 7 条 |
| 服务端全量测试 | `cargo test --offline -p agent-evolution-server --tests` | 257 条测试，0 失败 |
| workspace（不含 sandbox） | `cargo test --workspace --offline --exclude agent-evolution-sandbox` | 2369 条测试，0 失败；`agent-evolution-sandbox` 的 AppContainer 用例未包含，原因见下方环境注记 |
| e2e acceptance | `cargo test --offline -p agent-evolution-e2e --test acceptance` | 12 条通过 |
| 前端全量测试 | `cd web; npx vitest run` | 121 个文件、1158 条测试全绿 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run budget`、`npm run audit:i18n` | 通过；eager 689172 raw / 214633 gzip，total 1483997 gzip，未超预算 |
| 格式与静态检查 | `cargo fmt --all --check`、`cargo run --offline -q -p archcheck --`、`cargo clippy --offline --workspace --all-targets -- -D warnings` | 通过；构建仍出现 `os error 145` 的增量目录清理警告，不是 lint 失败 |
| 文档门禁 | `node scripts/check-links.cjs`、`node scripts/check-translations.cjs`、`node scripts/check-doc-counts.cjs`、`node scripts/check-protocol.cjs` | 425 条相对链接、1160 条反引号路径、3 对译文结构、57 个协议形状全部通过 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 第二次 15/15 PASS；第一次在等待审批对话框时超时，未改代码，重跑通过 |
| 浏览器证据 | 旧审计归档已移除；当时还截了 `...-700.png` | 15 项全过；Provider 面板真实提交临时 key，看到“已写入”并确认输入框清空 |

**这一轮验证了什么。** `oauth::tests` 覆盖：每条内置线路默认写自己的
`<dataDir>/oauth/<canonical-line>.json`；旧 `<dataDir>/oauth.json` 只对同 `preset`
可读，别的线路不能借用；显式 `oauth.tokenFile` 不会回退去借旧文件；`logout` 只删除
本线路的旧文件；跨线路 token 不会在请求时被发送。`provideradmin` 覆盖：A 写 key、B 写 key、切回 A 再切回 B，均不需要重新
登录，且各自的 `stored_preset` 与线路匹配。没有执行真实外部 OAuth 账号往返，也
没有执行同一线路多账号。

**本机环境注记。** `proc-macro2 v1.0.107` 的构建脚本在当前 Windows 主机上清理
`OUT_DIR/probe` 时会报 `目录不是空的 (os error 145)`，全新 target 与已有 target 都
复现。设置 `RUSTC_STAGE=1` 让它的探测短路后，Clippy 与服务端全量测试都能跑完；
这不是仓库改动，也不改变 lint 或测试的判据。不设该变量时，不能把这两项写成通过。

**全量 workspace 注记。** 一次 `cargo test --workspace --offline` 在本机 10 分钟窗口
内没有跑完，停在 `agent-evolution-sandbox` 的三个 AppContainer 用例（都显示 running over
60 seconds）；这不是断言失败。`cargo test --workspace --offline --exclude
agent-evolution-sandbox` 的其余 workspace 全部通过。不要把整仓全绿写成已发生；AppContainer
在真实用户目录上分配 ACE 的耗时是这台机器的环境边界。

### 2026-12-03 控制面补齐：工作台过滤、定时任务、队列排序/暂停、工作树/恢复点

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 完整门禁 | `pwsh -NoProfile -File check.ps1` | `check: ok`；fmt、clippy、links、doc-counts、protocol、translations、arch、workspace test、eval、web typecheck/test/build/budget 全部通过 |
| 服务端 inbox 路由 | `cargo test --offline -p agent-evolution-server --test inbox_route -- --test-threads=1` | 8 条通过；上移/下移/跨队列隔离/拒绝不落行，加暂停保持可见、二次暂停不落行、缺 flag 与未知会话不落行 |
| Agent inbox 折叠 | `cargo test --offline -p agent-evolution-agent inbox -- --test-threads=1` | 12 条通过；新增 `a_pause_row_is_folded_and_does_not_touch_either_queue`、`move_reorders_in_one_splice_without_losing_or_duplicating_a_message` |
| Agent kick 暂停 | `cargo test --offline -p agent-evolution-agent --test agent a_paused_queue -- --test-threads=1` | 1 条通过；暂停时 kick 不领取、不落 `turn/start`，恢复后从队头跑一次 |
| 路由表 | `cargo test --offline -p agent-evolution-server --test routes_table -- --test-threads=1` | 3 条通过；`/inbox/move`、`/inbox/pause` 都可被 `GET /api/control/capabilities.ts` 问到 |
| 前端 | `cd web; npx vitest run` | 122 个文件、1165 条测试全绿；`InboxPanel.test.tsx` 5 条 |
| 前端类型与构建 | `npm run typecheck`、`npm run build`、`npm run budget` | 通过；eager 693341 raw / 215383 gzip，total 1487568 gzip，未超预算 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 15/15 PASS；`inbox panel open close` 内包含暂停、横幅、恢复三段断言 |

浏览器证据已随旧审计归档移除
与 `...-700.png`。

**这一轮补了什么。**

- **工作台过滤。** `pack.skills` / `pack.experts` 非空时裁剪 `skill` / `expert`
  工具看到的集合；空列表表示“不限制”，缺失 slug 进启动诊断。团队只在全员保留时
  留下，避免把半支团队画成完整团队。
- **定时任务。** 面板可修改规则/提示/开始时间、暂停/恢复、为下一 tick 排队一次
  运行；浏览器仍不直接开回合。
- **工作树 / 恢复点。** 会话级路由复用同一个 `WorktreeTool` 与
  `checkpoint::list/restore/discard`；只读服务器拒绝写，恢复返回 `partial:true`
  时如实显示失败路径。
- **队列排序。** `POST /api/sessions/{id}/inbox/move` 用一行 `agent/inbox` splice
  重排同一队列；未知 id、越界、原地移动都是 4xx 且不落行；跨 `nextTurn` /
  `nextStep` 搬动被拒绝。面板只在有至少两条待处理消息时启用上移/下移。
- **队列暂停。** `POST /api/sessions/{id}/inbox/pause` 写一行
  `{"paused": bool}` 控制行；`GET …/inbox` 回 `paused`，面板显示暂停横幅并保留
  队列。暂停只阻止下一次领取，`kick` 与回合内 `nextStep` 注入都停下，已运行回合
  不取消；恢复后从队头继续。已经是目标状态时 `seq: 0` 且不落行。

**边界（2026-12-02）。** 暂停不提供“取消当前回合”，也不跨进程调度 worker；它只保证下一次领取
看不到消息。跨 `nextTurn` / `nextStep` 的搬迁与来源/时间显示仍未做。Provider 健康
检查当时也仍未做；2026-12-03 已落地 `POST /api/providers/probe`，见后文，不能再用
这句判断当前能力。

### 2026-12-03 队列消息来源与时间

`agent/inbox` 的新行在 `inserted` 里带 `source`，折叠时把信封 `ts` 记为 `at`；
`GET /api/sessions/{id}/inbox` 的 `Item` 增加可选 `source` / `at`，面板在提示下方
显示“来源 … · 时间 …”。旧行两者都省略，显示为未记录，不猜“user”、不补 1970。
`move` 的 splice 会带上原值，所以重排不会把入队时间改成移动时间。

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 完整门禁 | `pwsh -NoProfile -File check.ps1` | `check: ok` |
| Agent inbox 折叠 | `cargo test --offline -p agent-evolution-agent inbox -- --test-threads=1` | 13 条通过；新增来源/时间在移动后保留、旧行不补值 |
| 服务端 inbox 路由 | `cargo test --offline -p agent-evolution-server --test inbox_route -- --test-threads=1` | 8 条通过；暂停测试同时断言 `source` 与 `at` |
| 前端 | `cd web; npx vitest run` | 122 个文件、1165 条测试全绿；`InboxPanel.test.tsx` 5 条 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 15/15 PASS |

浏览器证据已随旧审计归档移除
与 `...-700.png`。

### 2026-12-03 PR/verify 只读结果、Team 与子代理控制

这一批只补已经能证明的读写边界，不给界面增加它不能兑现的按钮。

**交付报告缓存。** `agent-evolution verify --session <id>` 写
`<dataDir>/reports/sessions/<id>/verify.json`，`agent-evolution pr --session <id>` 写同目录的
`pr.json`；两者都是 `{version:1, recordedAt, report}` 的缓存，命令的 stdout 与退出码
仍是权威。`GET /api/sessions/{id}/delivery` 只读这两个文件：不存在时两个字段都省略，
未知版本、坏 JSON 或缺字段返回 500，不把损坏缓存说成“没跑过”。会话页的“交付检查”
默认收起，展开只展示 verify 计数/命令/失败输出和 PR 标题/分支/改动数/发布状态；它
不运行命令，也不创建 PR。

**Team 与子代理控制。** `POST /api/collaboration/teams.ts` 用 `--board` 把名册里的队伍派到一块新板，
`POST /api/teams/{board}/stop` 只停止这个服务进程启动且尚未结束的团队；已结束或不是
本进程启动的板返回 409，绝不猜 pid。子代理侧，`POST …/subagents/{child}/prompt` 对
父会话目录里的 `continuable` 子代理启动 `agent-evolution subagent prompt`，
`POST …/interrupt` 写 `<dataDir>/sessions/<child>.cancel` 供运行器轮询。所有四条
控制路由都在解析请求前检查 `Origin`/`Content-Type`；没有 CLI 进程宿主时返回 501，
而不是假装已经派工。

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 完整门禁 | `pwsh -NoProfile -File check.ps1` | `check: ok` |
| 控制路由 | `cargo test --offline -p agent-evolution-server --test control_route` | 6 条通过；含 Origin 拒绝、202/409/422/501、真实取消标记 |
| 交付路由 | `cargo test --offline -p agent-evolution-server --test delivery_route` | 5 条通过；含无记录、未知版本、路径式 id、只读方法 |
| CLI 记录 | `cargo test --offline -p agent-evolution-cli --lib` | 407 条通过；报告写入的包装、覆盖与路径校验有 3 条单测 |
| 前端 | `cd web; npm test` | 124 个文件、1180 条测试全绿 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 16/16 PASS；新增交付空面板与团队派工表单断言 |

浏览器证据已随旧审计归档移除
与 `...-700.png`。

### 2026-12-03 名册与日志、真实子代理回合、Provider 探测、Team runner 取消

**Team 名册与日志。** `GET /api/teams/roster` 同步调用 `agent-evolution team list --json`，
把 `roots/teams/members` 原样交给派工下拉；`GET /api/teams/{board}/log` 读
`<dataDir>/reports/teams/<board>.log`，最多 1 MiB，缺失 404，板名不是单个路径段也
404。前端在派工输入上挂 `datalist`，每个板增加“日志”展开区；截断时显示 `truncated`
提示，不把截断日志说成完整日志。

**子代理 prompt 的真实端到端。** CLI 集成测试启动真实 `agent-evolution web`，父会话写一份
`subagent/catalog`（version 3、`continuable`），子日志写 `session/start`、
`subagent/descriptor` 和一轮已完成的 turn；POST
`/api/sessions/{id}/subagents/{child}/prompt` 返回 202 后，子日志确实追加了第二轮
`turn/start` 与 `user/message`，脚本化 provider 收到 1 次请求。测试断言的是子日志，
不是路由返回值。

**PR 缓存。** `pr` 的两条 CLI 测试现在都读
`<dataDir>/reports/sessions/<id>/pr.json`：成功路径核对 `version:1`、`recordedAt`、
`report.session.id`、`report.git.clean`、`report.markdown` 与 stdout 一致；失败路径
也写缓存，`report.error` 含 “no such session log”，`report.git` 为 null。

**Provider 探测。** `POST /api/providers/probe` 接受可空的
`provider/account/model`，空 provider 表示当前线路，空 account 对当前线路沿用
`cfg.oauth.account`，空 model 用 `cfg.model`；目标配置清空 fallback 后发送一条
`Reply with OK.`、`max_tokens:1` 的最小请求。失败仍是 200 + `ok:false`，`status`
是上游 HTTP 状态或 0，message 只给固定说明。设置页的“测试当前线路”只传空 provider，
因为快照里显示的名字不一定等于 CLI 配置里的 canonical alias；把显示名当请求参数会
在 `fake`/`openai` 这类运行期别名上误报“unknown provider line”。

**Team runner 级取消。** `agent_evolution_team::Plan` 增加共享 `Arc<AtomicBool>`；worker
在拿到并行许可后先看标志，已取消就不进入 runner，写
`worker/end note="cancelled before start"`，并把已认领任务 `reopen` 到 pending。
`agent-evolution team run --cancel-file <path>` 用 100 ms 轮询文件；控制面的 stop 先写
`<dataDir>/reports/teams/<board>.cancel`，等 3 秒让未开始的 worker 收尾，超时才杀
进程树。已在 runner 中开始的那一个 worker 不会被从背后杀掉，这是这条取消承诺的边界。

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 完整门禁 | `pwsh -NoProfile -File check.ps1` | `check: ok`（日志 `D:\agent-evolution-target\check-all-final.log`） |
| Team 取消 | `cargo test --offline -p agent-evolution-team --test run` | 22 条通过；新增取消后 runner 0 次、任务回 pending、transcript 有记录 |
| Team 解析 | `cargo test --offline -p agent-evolution-cli --lib teamcmd` | 9 条通过；`--cancel-file` 被保留 |
| 控制路由 | `cargo test --offline -p agent-evolution-server --test control_route` | 8 条通过；含名册与日志 |
| Provider 路由 | `cargo test --offline -p agent-evolution-server --test providers_route` | 8 条通过；含无正文探测与不回显 key |
| CLI 集成 | `cargo test --offline -p agent-evolution-cli --test cli` | 50 条通过；含真实子代理第二轮、真实探测、PR 缓存 |
| 前端 | `cd web; npm test` | 124 个文件、1188 条测试全绿 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 16/16 PASS；新增名册 datalist 与真实探测断言 |

浏览器证据已随旧审计归档移除
与 `...-700.png`。

### 2026-12-03 系统 GitHub 凭据

系统钥匙串里的 GitHub 令牌落地为**一个可复用身份**：Windows Credential Manager 的
`agent-evolution:github:token`。`agent-evolution github status|save --token-stdin|remove` 负责保存与撤销；
`GET/POST/DELETE /api/github/credential` 供控制台读写状态，所有响应只含
`available/saved/backend/note`；`pr --publish` 在请求没带令牌时按
`--token-stdin` → 环境变量 → `AGENT_EVOLUTION_CREDENTIALS` → 系统凭据的顺序取用。非 Windows
只有 `available:false` 的显式拒绝，没有文件兜底。

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 完整门禁 | `pwsh -NoProfile -File check.ps1` | `check: ok`（日志 `D:\agent-evolution-target\check-github-cred2.log`）；fmt、clippy、links、doc-counts、protocol、translations、arch、workspace test、eval、web typecheck/test/build/budget 全过 |
| 凭据模块 | `cargo test --offline -p agent-evolution-cli --lib github_credential` | 2 条通过；真实 Windows Credential Manager 用唯一 target 做读不存在 → 写 → 读回 → 状态 saved → 删除 → 读回 None |
| CLI 集成 | `cargo test --offline -p agent-evolution-cli --test cli` | 51 条通过；新增 help、缺命令、`save` 缺 `--token-stdin`、`status` 误带 `--token-stdin` |
| 控制路由 | `cargo test --offline -p agent-evolution-server --test control_route` | 16 条通过；凭据路由保存/读取/删除且不回显令牌、无 CLI 501 |
| 路由表 | `cargo test --offline -p agent-evolution-server --test routes_table` | 3 条通过；三条凭据路由都能被 `GET /api/control/capabilities.ts` 问到 |
| 真实 CLI A/B | `agent-evolution github save --token-stdin --json` 后 `status`、`remove` | 保存后 `saved:true`，`cmdkey /list:agent-evolution:github:token` 能看到目标；删除后回到 `saved:false`；测试令牌用完即删 |
| 真实 Web A/B | 临时 `AGENT_EVOLUTION_HOME` 启动 `agent-evolution web`，GET/POST/GET/DELETE 凭据路由 | `before=False saved=True after=True removed=False`；响应正文 `token_leaked=False`，说明服务端确实落到同一个系统凭据；过短令牌返回 422 且 `saved` 仍为 false |
| 前端 | `cd web; npm run typecheck`、`npx vitest run DeliveryPanel/SessionView` | typecheck 通过；两文件 17 条通过（DeliveryPanel 7、SessionView 10） |
| 全量前端 | `check.ps1` 内的 `npm test` | 124 个文件、1193 条测试全绿 |
| 浏览器门禁 | `node tests/browser/check.mjs --binary D:\agent-evolution-target\debug\agent-evolution.exe` | 16/16 PASS；交付面板新增 `GitHub 系统凭据`、状态行与 token 输入框断言 |

**门禁里修掉的真实问题。** 第一次完整 `check.ps1` 在
`delivery::tests::a_report_is_wrapped_with_a_version_and_a_time` 失败：同一进程内两个
测试用“pid + 毫秒”拼临时目录，Windows 上撞名后一个 `Drop` 删掉了另一个正在使用的目录，
报 `PermissionDenied`。改为进程内原子序号后，`delivery::tests` 连续 5 轮并发通过，完整
门禁重跑为 `check: ok`。

**边界（这次 2026-12-03 交付）。** 没有跑真实“保存令牌 → 服务端发布 PR → git push → 创建 GitHub PR”的外部往返；
那会真的推送分支。当前证明的是：CLI 与真实 Web 服务都能读写同一个系统凭据、响应不回显，
以及 PR 发布在空令牌时会读取它（Admin fake 与 CLI 代码路径）。当时非 Windows 只有单元测试
里的诚实 stub，尚未在 Linux CI 上编译验证；现在 `test ubuntu-latest` 已编译整个
workspace，但这不等于真实 GitHub 凭据后端在 Linux 可用——它仍然只在 Windows 上走系统凭据。

浏览器证据已随旧审计归档移除
与 `...-700.png`；16 项全过，交付面板的凭据状态来自真实
`GET /api/github/credential`，输入框存在，门禁未提交任何令牌。
