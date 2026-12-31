> 本文件是 [api.md](api.md) 的中文翻译。**英文原文是规范**：两者冲突时以英文为准，并回来修本文件。
> 原文里用反引号标的字段名、路径、命令、错误码一律不译，它们必须与代码逐字一致。

<!--
Porting note (Rust tree). This document was frozen while the Go implementation
was the reference, so its code samples are Go. The behaviour it pins — the event
envelope, the CLI surface, the HTTP/WS API, the crate surfaces — is what the Rust
crates implement, and the language-neutral conformance corpora under
tests/conformance/cases/ are what proves it. Read Go signatures as history:
the Rust signatures live in the crates' README.md files.
-->
# agent HTTP + WebSocket API 契约，协议版本 1

> **中文导读。** 这份契约管一件事：`h-agent web` 对外暴露的 HTTP + WebSocket 面（协议版本 1）。
> 浏览器 UI、桌面壳、任何脚本客户端都只按这份文本工作；一旦有客户端按协议 1 发布，服务端就不能单方面改它。
>
> 怎么读：§1 是整个面的形状；§2 讲认证（loopback 之外一律拒绝、`?token=` 会换成 cookie）；
> §3 讲协议协商（`X-H-Agent-Protocol: 1`，WebSocket 上等价的是子协议 `h-agent.v1`）；
> §4 一条路由一节，每节给方法、请求体、成功响应、以及每种失败的状态码与错误码；
> §5 是错误信封（`{code, message, details?}`）；§6 讲哪些还能改、哪些不能。
>
> 几个术语：**token** 是启动时打印到 stderr 的凭据，`GET /?token=` 之后变成 `h_agent_token` cookie；
> **Idempotency-Key** 是 `POST /messages` 的必填头，缺了返回 428 而不是默默重放；
> **lastSeq** 是这条会话日志当前的最大 `seq`，客户端拿它判断自己有没有落后；
> **「不只是 GET」** ——同一路径不同方法常常对应不同能力（`/file` 的 GET 读、PUT 存），405 是真实答案。
>
> 改动时必须同步四处：① `crates/protocol/src/protocol/mod.rs` 的 wire 类型；
> ② `web/src/api/core/protocol.ts`——**没有生成器**，是手工维护的镜像，必须同一次提交改；
> ③ `crates/server/src/http/server.rs` 的 handler；
> ④ `crates/server/src/http/routes.rs` 的 `ROUTES` 表——`crates/server/tests/routes_table.rs` 会逐行发真请求，
> 声明了却服务不了会红，服务得了却没声明没人发现。再加一条 `tests/conformance/cases/http/` 用例。

> **已实现。** 协议 1 在 M3 发布，今天由 `h-agent web`（`docs/contracts/cli.md` §2.7）提供服务，
> 它同时从同一个源提供浏览器 UI。`internal/server` 是实现；`web/` 是协议 1 的客户端，
> 而 `internal/protocol` + `web/src/api/core/protocol.ts`（由它生成）是共享的 wire 类型。
>
> 这份文档写在代码之前，它同时仍然是兼容性承诺：一旦有客户端按协议 1 发布，服务端就不能
> 单方面改它。在已发布的服务器与这段文本仍然不一致的地方，那是缺陷，并且它已经在与其相关的
> 那一节里就地标出——那是一份待办清单，不是可以弯曲线格式的许可。
>
> 底下的事件格式是冻结的：`docs/contracts/events-v1.md`。这套 API 是那些事件的传输层，
> 它绝不能暴露无法从日志派生的状态。

版本：**1**。通过 `X-H-Agent-Protocol` 头协商（§3）。

---

## 1. 面的形状

- 传输：HTTP/1.1（接受 HTTP/2），**仅限回环地址**，外加一个用于流式传输的 WebSocket 升级。
- 基地址：`http://127.0.0.1:{port}`。服务器绑定 `127.0.0.1`，绝不绑定 `0.0.0.0`；非回环地址的
  对端在路由之前就被 `403` 拒绝（§2）。
- 内容类型：每个请求体与响应体都是 `application/json; charset=utf-8`。请求体内容类型不是
  它的请求是 `415 unsupported_media_type`。
- 请求体是 UTF-8 JSON 对象。未知的请求成员必须被忽略（前向兼容与事件格式同理）。
- 每个响应都携带 `X-H-Agent-Protocol: 1`。
- 服务器是单用户、本机的：没有多租户概念，没有用户 id。
- 所有状态都从事件日志派生。API 可以缓存投影，但重启后必须仅凭日志重现完全相同的响应。

### 大小写与编码规则

- JSON 成员名是 `camelCase`。
- 时间戳是**整数 Unix 纪元毫秒**（`ts`、`createdAt`、`updatedAt`），绝不是 ISO 字符串，
  绝不是浮点数。
- `seq` 是 JSON 整数；用 IEEE-754 双精度浮点（JavaScript）的客户端在 `2^53` 之上必须按
  `BigInt` 处理它。
- id 是不透明字符串。客户端不得解析它们。
- 缺席的可选成员是省略，而不是 `null`，除非下面的某个 schema 说明某个成员可为 null。

---

## 2. 认证与仅限本机访问

- 首次启动时，服务器生成一个 **32 字节的随机令牌（token）**（256 位，无填充的 base64url），
  并存进 `<dataDir>/token`，权限为仅所有者可访问（`0600`）；之后再启动会复用那个文件。
  服务器本身什么都不打印：`h-agent web` 把 UI 的 URL 打到 stderr，令牌作为它的 `token` 查询
  参数，每次启动打一次，而那个 URL 就是一份凭据（`docs/contracts/cli.md` §2.7）。
- 每个请求都必须出示令牌：或者用 `Authorization: Bearer {token}`，或者（对浏览器客户端）
  用 `HttpOnly` cookie `h_agent_token`。缺失或错误的令牌 → `401 unauthorized`。令牌以
  恒定时间比较。
  - 浏览器在 `GET /` 导航时无法设置 `Authorization`，所以由服务器自己设置 cookie：当它为一个
    `token` 查询参数匹配的请求提供外壳时，响应携带
    `Set-Cookie: h_agent_token={token}; HttpOnly; SameSite=Strict; Path=/`。`token` 参数错误
    或缺席时仍然提供外壳，只是不带 cookie（操作者也可以带外设置它；协议 1 里没有认证路由）。
    正是这一点让 `h-agent web` 打印的那个 URL 端到端可用：包括页面无法附带请求头的
    WebSocket。
- 对端地址不是回环地址的请求，无论令牌如何都以 `403 forbidden` 拒绝。协议 1 里没有
  “绑定到网络”这种模式。
- 改变状态的请求（`POST` 与 `DELETE`）必须携带值为 `http://127.0.0.1:{port}` 或
  `http://localhost:{port}` 的 `Origin` 头；`Origin` 缺失或不匹配 → `403 forbidden`。
  这挡住了浏览器标签页发起的跨站请求伪造。
- WebSocket 升级套用同样的令牌与 `Origin` 检查；被拒绝的升级返回的是升级之前的 HTTP 状态，
  而不是一个 WS 关闭帧。

---

## 3. 协议协商

| 头 | 方向 | 必需 | 值 |
| --- | --- | --- | --- |
| `X-H-Agent-Protocol` | 请求 | 是 | `1` |
| `X-H-Agent-Protocol` | 响应 | 总是 | `1` |

- `/api/*` 请求缺少这个头 → `400`，错误码 `protocol_required`。
- 服务器不讲的版本（例如 `2`）→ `400`，错误码 `protocol_unsupported`。服务器不会回落到
  另一个版本。
- 检查的顺序是可观察的，也是契约的一部分：非回环地址的对端先得到 `403`，然后检查令牌
  （`401`），最后才检查协议头（`400`）。因此，一个既无令牌也无协议头的请求得到的是
  `401 unauthorized`，而不是 `400 protocol_required`——服务器不会告诉一个未认证的调用方
  它讲的是哪个协议。
- `GET /healthz` 免于版本协商且不要求认证（§4.1）；带上有效凭据只会让响应多出构建信息。
- WebSocket 客户端在升级请求上发送这个头；每个服务器帧也携带 `"protocol": 1`，这样剥离
  头的代理无法悄悄降级一条流。
  - 浏览器根本无法在 WebSocket 握手上发送请求头。因此这类客户端改为在
    `Sec-WebSocket-Protocol` 里提供子协议 `h-agent.v1`，而不是发送 `X-H-Agent-Protocol`；
    服务器接受提供了它的握手，并在 `101` 里回显
    `Sec-WebSocket-Protocol: h-agent.v1`（RFC 6455 §4.2.2 要求把选中的子协议点名，否则浏览器
    会判定连接失败）。两种信号任一都满足协商；一个都不带的握手仍然是
    `400 protocol_required`。

---

## 4. 路由

所有路径都在 `{base}` 之下。`{id}` 是一个会话 id；未知的 id 是 `404 not_found`，绝不是
空的 `200`。

| # | 方法 | 路径 | 用途 | 成功 |
| --- | --- | --- | --- | --- |
| 1 | `GET` | `/healthz` | 存活探测，不要求认证，无版本头；带 token 多回构建信息 | `200` |
| 2 | `GET` | `/api/sessions` | 列出会话 | `200` |
| 3 | `POST` | `/api/sessions` | 创建一个会话 | `201` |
| 4 | `GET` | `/api/sessions/{id}` | 一个会话的元数据/投影 | `200` |
| 5 | `GET` | `/api/sessions/{id}/events` | 一页事件 | `200` |
| 6 | `POST` | `/api/sessions/{id}/messages` | 提交一条用户消息 | `202` |
| 7 | `POST` | `/api/sessions/{id}/approvals/{approvalId}` | 回答、暂缓或释放一个审批 | `200` |
| 8 | `GET` | `/api/sessions/{id}/stream` | WebSocket：快照，然后是实时事件 | `101` |
| 9 | `POST` | `/api/sessions/{id}/cancel` | 停止正在运行的那一轮 | `202` |
| 10 | `POST` | `/api/sessions/{id}/steer` | 把文本注入正在运行的那一轮 | `202` |
| 11 | `GET` | `/api/sessions/{id}/attachments/{attachmentId}` | 一个附件的字节 | `200` |
| 12 | `GET` | `/api/control/capabilities.ts` | 这个进程能提供什么，与会话无关 | `200` |
| 13 | `GET` | `/api/collaboration/teams.ts`, `/api/teams/{board}` | 这台机器跑过的团队看板 | `200` |
| 14 | `GET` | `/api/sessions/{id}/goal` | 这个会话仍在努力达成的目标 | `200` |
| 15 | `GET` | `/api/delivery/presents.ts` | 模型交给操作者的文件，最新的在前 | `200` |
| 16 | `GET` | `/api/sessions/{id}/subagents` | 这个会话委派出去的子代理 | `200` |
| 17 | `GET` | `/api/sessions/{id}/files` | 会话工作区里的一个目录 | `200` |
| 18 | `GET` | `/api/sessions/{id}/file` | 那个工作区里的一个文件，以文本形式 | `200` |
| 19 | `GET` | `/api/sessions/{id}/diff` | 那个工作区里 git 知道的改动；`?path=` 把它收窄到一个文件的各行 | `200` |
| 20 | `PUT` | `/api/sessions/{id}/file` | 把编辑过的缓冲区保存进那个工作区 | `200` |
| 21 | `POST` | `/api/sessions/{id}/revert` | 把一个文件恢复到提交时的字节 | `200` |
| 22 | `GET` | `/api/sessions/{id}/search` | 那个工作区里包含 ?q= 的行 | `200` |
| 23 | `GET` | `/api/sessions/{id}/terminal` | WebSocket：跑一行命令，把它的输出实时回传 | `101` |
| 24 | `GET` | `/api/workspace/workbenches.ts` | 本进程能让会话跑在哪些能力包下 | `200` |
| 25 | `POST` | `/api/sessions/{id}/workbench` | 换下一轮要跑的能力包 | `201` |
| 26 | `POST` | `/api/sessions/{id}/fork` | 把已完成回合的前缀复制成新会话 | `201` |
| 27 | `POST` | `/api/sessions/{id}/command` | 记录界面接受的一条斜杠命令 | `201` |
| 28 | `POST` | `/api/sessions/{id}/rename` | 给会话改名；折叠时取最后一条 | `201` |
| 29 | `POST` | `/api/sessions/{id}/archive` | 声明它不再开始新工作；幂等 | `201` |
| 30 | `POST` | `/api/sessions/{id}/delete` | 删掉日志本身；唯一一条破坏性路由 | `200` |
| 31 | `GET` | `/api/delivery/schedules.ts` | 这台机器上的定时任务；读不会创建注册表 | `200` |
| 32 | `GET` | `/api/memory` | 某一个作用域下的跨会话记忆 | `200` |
| 33 | `POST` | `/api/memory` | 追加一条记忆 | `201` |
| 34 | `POST` | `/api/memory/forget` | 追加一行忘记某条记忆 | `200` |
| 35 | `POST` | `/api/memory/compact` | 整理历史近义重复；`dryRun` 只预览 | `200` |
| 36 | `GET` | `/api/sessions/{id}/todos` | 这个会话当前正在走的计划 | `200` |
| 37 | `GET` | `/api/sessions/{id}/activity` | 每个工具调用，以及日志给出的结论；`?limit=` | `200` |
| 38 | `GET` | `/api/search` | 在**所有**会话日志里找提到 `?q=` 的消息 | `200` |
| 39 | `POST` | `/api/sessions/{id}/goal` | 记录这个会话要持续追的目标 | `201` |
| 40 | `POST` | `/api/sessions/{id}/goal/end` | 用操作者给的 reason 结束当前目标 | `200` |
| 41 | `POST` | `/api/delivery/schedules.ts` | 先解析规则，再新增一条定时任务 | `201` |
| 42 | `DELETE` | `/api/schedules/{id}` | 删掉一条定时任务 | `200` |
| 43 | `POST` | `/api/providers/select` | 切换到一条已有凭据的内置线路 | `200` |
| 44 | `POST` | `/api/providers/key` | 为一条线路写入 API key 并切过去 | `200` |
| 45 | `POST` | `/api/providers/oauth` | 启动浏览器登录，返回轮询句柄 | `202` |
| 46 | `GET` | `/api/providers/oauth/{id}` | 读取登录地址、用户码与状态 | `200` |
| 47 | `GET` | `/api/providers/providers.ts` | 本进程启动时使用的模型线路；只读快照 | `200` |
| 48 | `GET` | `/api/sessions/{id}/worktrees` | 会话工作区与 harness 根下的工作树 | `200` |
| 49 | `POST` | `/api/sessions/{id}/worktrees` | 创建、删除、合并或回收一个工作树 | `200` |
| 50 | `GET` | `/api/sessions/{id}/checkpoints` | 工作区下的文件级恢复点 | `200` |
| 51 | `POST` | `/api/sessions/{id}/checkpoints/{checkpointId}/restore` | 把捕获的文件放回去 | `200` |
| 52 | `DELETE` | `/api/sessions/{id}/checkpoints/{checkpointId}` | 丢弃一个恢复点 | `200` |
| 53 | `PATCH` | `/api/schedules/{id}` | 修改一条定时任务的规则、提示词、起始时刻或暂停状态 | `200` |
| 54 | `POST` | `/api/schedules/{id}/run` | 为下一条 tick 排队一次手工运行 | `200` |
| 55 | `POST` | `/api/sessions/{id}/inbox/move` | 在同一条队列里移动，或把待处理消息搬到另一条队列 | `200` |
| 56 | `POST` | `/api/sessions/{id}/inbox/pause` | 暂停或恢复两条队列的投递 | `200` |
| 57 | `GET` | `/api/sessions/{id}/delivery` | CLI 最近为这个会话记录的 verify 与 PR 报告 | `200` |
| 58 | `POST` | `/api/collaboration/teams.ts` | 用名册里的一支队伍开一块新板并派工 | `202` |
| 59 | `POST` | `/api/teams/{board}/stop` | 停止这个服务进程启动的团队 | `200` |
| 60 | `POST` | `/api/sessions/{id}/subagents/{child}/prompt` | 给可续的子代理追加一轮 | `202` |
| 61 | `POST` | `/api/sessions/{id}/subagents/{child}/interrupt` | 写子代理轮询的取消标记 | `200` |
| 62 | `GET` | `/api/teams/roster` | CLI 名册里的团队，供派工下拉选择 | `200` |
| 63 | `GET` | `/api/teams/{board}/log` | 一次团队派工的后台日志，有读取上限 | `200` |
| 64 | `POST` | `/api/providers/probe` | 向一条线路发一次最小的真实请求，报告状态与延迟 | `200` |
| 65 | `POST` | `/api/teams/{board}/retry` | 把同一支名册队伍重跑进已有板 | `202` |
| 66 | `GET` | `/api/sessions/{id}/usage` | 从上游真正回报的用量里折出 token 总量、上下文大小与可选费用估算 | `200` |
| 67 | `POST` | `/api/sessions/{id}/pr/publish` | 启动 PR 写入进程，令牌走 stdin | `202` |
| 68 | `POST` | `/api/sessions/{id}/subagents` | 启动一个纯对话子代理并记下目录行 | `202` |
| 69 | `GET` | `/api/providers/models` | 这个工作区真正用过的模型，从会话日志头部计数 | `200` |
| 70 | `GET` | `/api/skills` | 已配置根下启用与停用的技能 | `200` |
| 71 | `POST` | `/api/skills/install` | 把一个本地技能目录复制进第一个根 | `201` |
| 72 | `POST` | `/api/skills/{name}/enable` `/disable`；`PUT` `/api/skills/{name}` | 双向改名 `SKILL.md`；或改写它的描述 | `200` |
| 73 | `GET` | `/api/mcp` | 已配置的 MCP 服务器，含停用条目 | `200` |
| 74 | `POST` | `/api/mcp/install` | 往 `config.json` 加一条 MCP 服务器 | `201` |
| 74a | `GET` | `/api/mcp/import` | 扫描 Codex / Claude Code / Kimi Code / ZCode / Antigravity 用户配置中可导入的 MCP 服务器 | `200` |
| 74b | `POST` | `/api/mcp/import` | 把某个来源里选中的 MCP 服务器写入 `config.json`；报告重名与阻塞项 | `201` |
| 74c | `GET` | `/api/mcp/log` | 最近的 MCP 连接尝试，最新在前（最多 200 条） | `200` |
| 75 | `POST` | `/api/mcp/{name}/enable` `/disable`；`PUT` `/api/mcp/{name}` | 改一条的 `disabled` 标志；或替换它的可编辑字段 | `200` |
| 76 | `POST` | `/api/mcp/{name}/remove` | 删除一条 MCP 服务器 | `200` |
| 77 | `GET` | `/api/github/credential` | 是否已保存 GitHub 令牌；永远不回传令牌本身 | `200` |
| 78 | `POST` | `/api/github/credential` | 把一个 GitHub 令牌写进系统凭据存储 | `200` |
| 79 | `DELETE` | `/api/github/credential` | 删除已保存的 GitHub 令牌 | `200` |
| 80 | `GET` | `/api/control/doctor.ts` | 与 `h-agent doctor` 相同的只读环境检查 | `200` |
| 81 | `GET` | `/api/core/index.ts` | 派生会话索引的总数；索引不存在时 `available:false` | `200` |
| 82 | `POST` | `/api/index/rebuild` | 从会话日志丢弃并重建索引 | `200` |
| 83 | `POST` | `/api/sessions/{id}/retry` | 把最后一条失败的回合作为新尝试重跑 | `202` |
| 84 | `GET` | `/api/providers/catalog` | 实时向上游 `GET /models` 要一份模型目录，只报告对方真的给了什么 | `200` |
| 85 | `POST` | `/api/providers/defaults` | 按模型保存 temperature、top_p、最大输出与思考强度到 `config.json` | `200` |
| 86 | `POST` | `/api/providers/model` | 切换运行进程的模型并写回配置；下一轮直接使用，不用重启 | `200` |
| 87 | `GET` | `/api/providers/model` | 读取下一轮实际使用的模型（热切换后会跟着变） | `200` |
| 88 | `POST` | `/api/providers/effort` | 改下一轮使用的思考强度并写回配置；立刻生效，不用重启 | `200` |
| 89 | `POST` | `/api/workspaces/pick` | 让本机弹出系统文件夹对话框，返回一个可轮询的句柄 | `202` |
| 90 | `GET` | `/api/workspaces/pick/{id}` | 对话框的结果：`waiting` / `done` / `cancelled` / `failed`，`done` 时给出绝对路径 | `200` |
| 91 | `GET` | `/api/permissions` | 权限预设，每个预设同时捆绑一种沙箱与一种审批方式 | `200` |
| 92 | `POST` | `/api/sessions/{id}/permission` | 把两个旋钮一起移到同一个预设；完全权限要过风险门 | `201` |
| 93 | `POST` | `/api/sessions/{id}/feedback` | 记录对一条 assistant 消息的赞/踩 | `201` |
| 94 | `GET` | `/api/sessions/{id}/log` | 下载会话的 JSONL 日志原文 | `200` |
| 95 | `POST` | `/api/sessions/{id}/compact` | 把较早历史折成一条摘要；只读与进行中拒绝 | `200` |
| 96 | `GET` | `/api/market` | `<dataDir>/market` 下已安装的 bundle | `200` |
| 97 | `POST` | `/api/market/search` | 按操作者给的索引搜索；没有内置商店 | `200` |
| 98 | `POST` | `/api/market/install` | 校验索引摘要后安装 bundle；不执行它 | `201` |
| 99 | `POST` | `/api/market/remove` | 卸载 bundle；安装后被编辑的文件会让卸载失败 | `200` |
| 100 | `POST` | `/api/skills` | 在一个已配置根下新建技能目录与 `SKILL.md` | `201` |
| 101 | `DELETE` | `/api/skills/{name}` | 删除一个技能目录；只允许根内真实子目录 | `200` |
| 102 | `POST` | `/api/skills/{name}/open` | 用桌面 shell 打开 `SKILL.md` 或技能目录 | `200` |
| 103 | `POST` | `/api/mcp/{name}/probe` | 真实连接、初始化并列工具，报告连接状态 | `200` |
| 104 | `GET` | `/api/mcp/{name}/oauth` | 查询令牌是否存在、是否有效及其过期时间 | `200` |
| 105 | `POST` | `/api/mcp/{name}/oauth/login` `/logout` | 后台启动浏览器授权；或删除令牌 | `202` / `200` |
| 106 | `GET` | `/api/workbenches` | 本进程可提供的智能体定义，不含提示词正文 | `200` |
| 107 | `POST` | `/api/workbenches` | 用校验过的草稿新建一份自定义定义 | `201` |
| 108 | `GET` | `/api/workbenches/{slug}` | 一份定义，包含提示词正文 | `200` |
| 109 | `PUT` | `/api/workbenches/{slug}` | 替换一份可编辑定义；`DELETE` 删除自定义包 | `200` |
| 110 | `POST` | `/api/shutdown` | 请求常驻宿主在在飞回合结束后停止 | `202` |
| 111 | `GET` | `/api/sessions/{id}/pty` | WebSocket：一条常驻交互 shell（仅完全访问宿主） | `101` |
| 112 | `GET` | `/api/sessions/{id}/guard` | 只读的自动审查、外部 Hook 与终端姿态 | `200` |
| 113 | `POST` | `/api/sessions/{id}/title` | 按迄今的提示词重新生成会话标题 | `200` |
| 114 | `GET` | `/api/plugins` | 插件目录：内置预设模块、已安装进程插件、市集包与界面插件 | `200` |
| 115 | `POST` | `/api/plugins/reload` | 重扫模式与插件并推进能力纪元；下一轮对话自动重建 | `200` |
| 116 | `POST` | `/api/plugins/{name}/enable` | 把进程/市集插件写入 `config.json` 的 `plugins.enabled` | `200` |
| 117 | `POST` | `/api/plugins/{name}/disable` | 把进程/市集插件从 `plugins.enabled` 移除，保留安装文件 | `200` |
| 118 | `POST` | `/api/plugins/{name}/call` | 替插件自己的界面面板调用该进程插件的一个工具 | `200` |
| 119 | `POST` | `/api/plugins/{name}/remove` | 卸载一个进程/市集插件包：删除安装目录并移除全局开关 | `200` |
| 120 | `POST` | `/api/plugins/import` | 用 `h-agent plugin import` 导入器检查（`dryRun`）或安装本地/远程插件包 | `200` |
| 121 | `POST` | `/api/plugins/{name}/update` | 从导入记录的源码目录、归档或远程规格重新导入已导入的插件包 | `200` |
| 122 | `GET` | `/api/memory/history` | 只读记忆审查：current 加 corrected、forgotten 与 expired 历史 | `200` |
| 123 | `POST` | `/api/memory/purge` | 物理抹掉一个作用域里的 forgotten/expired 条目；`dryRun` 只预览 | `200` |
| 124 | `GET` | `/api/memory/explain` | 解释为什么召回：每条的名次、命中词与原因码 | `200` |
| 125 | `GET` | `/api/sessions/{id}/recovery` | 上一轮停在哪：未收尾的停点与哪些动作不能安全重做 | `200` |
| 126 | `GET` | `/api/usage` | 跨会话用量总览：从最近的会话日志折出 token 合计、按模型/线路/工具分组与会话排行，配置价格表后估算费用 | `200` |
| 127 | `GET` | `/api/sessions/{id}/ci` | 用已保存凭据读取会话记录 PR 或指定 repo/ref/pr 的 GitHub CI 与评审状态：合并状态、评审队列、检查与工作流运行 | `200` |
| 128 | `POST` | `/api/sessions/{id}/ci/rerun` | 在显式 `confirm: true` 后请求重跑一次 GitHub Actions 工作流；`failedOnly` 只重跑失败作业 | `202` |
| 129 | `POST` | `/api/market/rollback` | 恢复最新的回滚快照，或 `snapshotId` 指定的较旧快照；当前安装或快照被编辑过时拒绝 | `200` |
| 130 | `POST` | `/api/sessions/{id}/ci/review` | 在显式 `confirm: true` 后提交一次 pull request 评审（`approve`、`request-changes` 或 `comment`） | `200` |
| 131 | `POST` | `/api/sessions/{id}/ci/comment` | 在显式 `confirm: true` 后在 pull request 上发表一条会话评论 | `200` |
| 132 | `POST` | `/api/sessions/{id}/ci/merge` | 在显式 `confirm: true` 后以 `merge`、`squash` 或 `rebase` 合并 pull request | `200` |
| 133 | `POST` | `/api/sessions/{id}/subagents/{child}/retry` | 用已结束子代理的原指令、标签、模式和工具新建一个子代理重跑 | `202` |
| 134 | `POST` | `/api/teams/{board}/tasks/{id}/reopen` | 清空 `in_progress` 任务的认领并退回 `pending`，供重启后接管旧板 | `200` |

### 4.1 `GET /healthz`

不要求认证，无 `X-H-Agent-Protocol`，无请求体。`200`。

未认证的调用方只拿到存活信息，不含构建版本与运行时长：

```json
{"status":"ok","protocol":1}
```

带有效 token（与 `/api/*` 相同的 `Authorization: Bearer <token>` 或
`h_agent_token` cookie）的请求还额外拿到构建版本与运行时长：

```json
{"status":"ok","protocol":1,"version":"1.0.1","uptimeMs":123456}
```

供守护进程使用。它不得触碰文件系统或日志，并且必须在 100 ms 内回答。它对模型提供方什么
都不说：一个没有网络的健康进程仍然报告 `ok`。

### 4.2 `GET /api/sessions`

查询参数：`limit`（默认 50，最大 200）、`cursor`（不透明，来自上一页）、`status`（可选
过滤：`idle|running|awaiting_approval|ended|aborted`）。

```json
{
  "sessions": [
    {
      "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
      "title": "Fix the login redirect",
      "createdAt": 1794787200000,
      "updatedAt": 1794787222110,
      "status": "ended",
      "lastSeq": 15,
      "turns": 2,
      "workspace": "D:/work/demo",
      "model": "deepseek-chat"
    }
  ],
  "nextCursor": null
}
```

`title` 从日志折出，绝不另存：它是第一条**压完空白后非空**的 `user/message` 事件
的文本，连续空白（含换行）压成一个空格并去掉首尾，再按 **60 个 Unicode 字符**截断
——不是字节，一个汉字算一个字符——有内容被截掉时补一个 `…`。空白的消息不占名字：
它没有内容可命名，让它占掉会使这个会话永远没有标题。日志里还没有可用
`user/message` 的会话根本没有标题：整个键省略，客户端必须退回显示 `id`，而不是编
一个标签。折叠只读日志，所以重启后同样的字节折出同样的标题。

`status` 由最近的相关事件派生（`session/start`、`turn/start`、没有决定结果的
`approval/request`、`session/end`、`turn/end`）。最后一页上 `nextCursor` 是 `null`；排序按
`updatedAt` 降序，并列时按 `id` 决出，所以翻页是稳定的。

### 4.3 `POST /api/sessions`

```json
{"workspace":"D:/work/demo","model":"deepseek-chat","profile":"default","approve":"never"}
```

`workspace` 必填，且必须是绝对路径；不存在的目录会被创建（`0755`），而存在但不是目录的
路径会被拒绝。`model` 与 `profile` 可选，缺省时回落到配置。`workbench` 可选，点名这个会话起步时用的
能力包（§4.24）；省略或留空意味着用本服务器的默认包。`approve` 可选，点名会话起步时的
审批模式（§4.24）：`never`、`web` 或 `always`；省略或留空意味着用本服务器的默认值。
服务器只接受进程启动时开放的模式，所以这个字段只能收窄 `--approve`，不能放宽。
服务器追加一个 `session/start` 事件（因此它带 `seq: 1`）并响应 `201`：

```json
{"session":{"id":"s_01jya7c9q3r5t7v9w1x3y5z7ab","createdAt":1794787200000,"updatedAt":1794787200000,"status":"idle","lastSeq":1,"turns":0,"workspace":"D:/work/demo","model":"deepseek-chat"},"lastSeq":1}
```

新会话还没有 `user/message`，所以这个摘要里没有 `title` 键（§4.2）。

错误：`400 bad_request`（缺少 `workspace`、路径不是绝对路径、路径存在但不是目录、或者
未知的 `profile`、或者未知的 `workbench`——后者带
`details: {"workbench":…,"known":[…]}`——或者本进程没有开放的审批模式，带
`details: {"approve":…,"known":[…]}`）、`409 conflict`（同一工作区已经有一个会话处于
`running` 或
`awaiting_approval`）。

> **实现状态。** 这个构建里没有 profile 注册表，只有一个已知取值 `"default"`（空 profile
> 也被接受，含义相同）。其他任何值都以 `400 bad_request` 拒绝，而不是被记录：日志不得
> 声称一个没有任何代码能兑现的预设。等真正的注册表落地时，`internal/server/server.go` 里的
> 白名单（`defaultProfile`）就是唯一会增长的地方。

### 4.4 `GET /api/sessions/{id}`

与 §4.2 中一个元素相同的对象，外加派生细节：

```json
{
  "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "title": "Fix the login redirect",
  "createdAt": 1794787200000,
  "updatedAt": 1794787222110,
  "status": "awaiting_approval",
  "lastSeq": 15,
  "turns": 2,
  "workspace": "D:/work/demo",
  "model": "deepseek-chat",
  "pendingApproval": {
    "approvalId": "apr_01",
    "callId": "call_01",
    "tool": "shell",
    "args": {"command": "rm -rf build"},
    "reason": "destructive command",
    "requestedAt": 1794787301300,
    "timeoutMs": 120000
  }
}
```

除非有一个 `approval/request` 没有匹配的 `approval/decision`，否则省略 `pendingApproval`。
对一个 `running` 会话，在日志追赶期间，同一个请求也可能由缓存回答；响应里的 `seq` 值绝不能
跑在日志前面。

定时提问（`kind: "question"` 且 `timed: true`）不是阻塞审批：它们不进 `pendingApproval`，
也不会把状态变成 `awaiting_approval`。它们按 seq 升序列在 `pendingQuestions`（条目形状相同，
另带 `kind`、`timed`、`waitMs`），为空时省略；每条在回合结束后仍可通过 §4.7 回答，直到被回答
或拒绝。

`title` 与 §4.2 同一条折叠口径：来自本会话日志里第一条文本非空的 `user/message`，
在出现这样一条用户消息之前整个键缺席。

`workbench` 只在日志记录过时出现（§4.25）：当前生效的包，由 `session/start` 与最后
一条 `workbench/switch` 折叠而来。它缺失意味着**没记录**，不是 `general`——读者不得
自己发明一个默认值。

`approve` 只在日志记录过时出现（§4.3、`events-v1` §4.0.21）：会话起步时的审批模式，
由 `session/start` 折叠而来。它缺失意味着**没记录**，由进程默认值决定；读者不得
把它读成 `never` 或 `always`。

### 4.5 `GET /api/sessions/{id}/events`

查询参数：`after`（排他的 `seq`，默认 `0`）、`limit`（默认 100，最大 1000）、`before`
（排他的 `seq`，可选；`after > 0` 时必须为 `0`/缺省）、`type`（可选，精确事件类型，最多 128
字符）、`q`（可选，对原样事件——seq、类型与载荷——的大小写不敏感子串，最多 256 字符）。
`type`/`q` 为空或纯空白视同缺省。

向前与向后是同一个路由：不带 `before` 时从 `after` 往上读（重新同步路径）；带 `before`
时读该 seq 之前最后 `limit` 条匹配事件，仍按升序，方便客户端把更早一页 prepend 到前面。
有筛选条件时页里只放匹配事件；`from > 1` 表示前面可能还有更早的匹配页。

```json
{
  "sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "from": 4,
  "to": 8,
  "lastSeq": 15,
  "events": [ { "v": 1, "seq": 4, "id": "…", "ts": 1794787202098, "session": "…", "turn": 1, "step": 1, "type": "assistant/message", "payload": {"text":"…"} } ],
  "nextAfter": 8,
  "types": ["assistant/message", "session/start", "tool/call", "turn/end"]
}
```

- `events` 是日志里的**原样事件对象**，按 `seq` 顺序，绝不重新序列化成别的形状
  （`docs/contracts/events-v1.md` §2）。
- 当 `after >= lastSeq` 时 `events` 可以是空的；那是 `200`，不是 `404`。
- `from` 是返回的第一个 `seq`，`to` 是最后一个；页为空时两者都是 `0`。`nextAfter` 是客户端
  继续翻页时要作为 `after` 传的值：返回满页时它等于 `to`；筛选后的短页推进到
  `lastSeq`；空的前向页在 `after < lastSeq` 时把 `nextAfter` 设为 `lastSeq`，否则保持
  `after` 不变，让轮询者不再反复询问同一段空区间。向后页设为 `to`（空页时为 `lastSeq`）。
- `types` 是整个日志里出现过的全部事件类型的排序列表，不受当前 `type`/`q` 筛选影响，
  保证筛选后的客户端仍能展示完整的类型选择器。该字段在线上协议里是可选的，以兼容旧服务端。
- 超过上限的 `limit` 被截断到上限，而不是被拒绝。不是正整数的 `limit`，不是非负整数的
  `after`/`before`，`after > 0` 与 `before` 并用，或超长的 `type`/`q`，都是
  `400 bad_request`（`"limit must be a positive integer"` /
  `"after must be a non-negative integer"` / `"before must be a non-negative integer"` /
  `"after and before cannot be combined"` / `"q must be at most 256 characters"` /
  `"type must be at most 128 characters"`）。
- 未知类型的事件原样返回（前向兼容）。

### 4.6 `POST /api/sessions/{id}/messages`

提交一条用户消息，并开始（或继续）一轮。

接受一条消息会在这一轮运行之前先追加 `turn/start`，再追加 `user/message`，两者都携带轮号。
响应里的 `seq` 是 `user/message` 的 seq，不是 `turn/start` 的。

必需的头：`Idempotency-Key: {uuid}`。同一个键重放会返回同样的结果，而不是追加第二条
`user/message`。

发往同一个会话的并发提交是串行化的：每条被接受的消息得到自己的轮号和恰好一对
`turn/start`/`user/message`，所以两个请求永远不会共用一轮。响应在这一轮运行之前就返回了，
所以在上一轮仍在运行时，第二个 POST 会被接受。

如果日志收下了 `turn/start`，但随后的 `user/message` 追加失败，服务器会为那一轮追加带
`"reason":"error"` 的 `turn/end`——日志是只追加的，所以这一轮无法被“取消开启”——并回答
`500`。因此会话保持 `idle`，而不是报告一个没有提示词却在运行的轮；用同一个
`Idempotency-Key` 重试*不会*被去重：失败那次尝试的提示词没有落地，所以重试会开启下一轮
并运行。

如果消息已经被接受之后 runner 自己返回错误，这一轮已经开始了。服务器会追加一条
`error`（带 runner 的错误消息），再追加 `turn/end`，`"reason":"error"`，`steps` 是
这个未收尾轮次里已经出现的 `step/start` 条数。会话回到 `idle`；它永远不会报告一个
runner 已经消失却仍在运行的轮次。已经发出的 `202` 响应不会被改写。

```json
{"text":"Run the package tests.","attachments":[{"kind":"file","path":"notes/todo.md"}]}
```

`text` 必填且非空（最大 256 KiB）；`attachments` 可选，最多 10 项，每项是
`{kind:"file"|"image"|"audio"|"video"|"diff", path?, data?, mediaType?, name?}`。

`plan` 可选，缺省为 `false`。为 `true` 时这一轮只看不改：只向代理提供读取类工具
（`fs_read`、`fs_glob`、`fs_grep`、`read_image`、`read_media`、`video_understand`、`read_pdf`、`office_read`、
`web_fetch`、`web_search`），其余
调用一律以 `plan_read_only` 拒绝，而不是被执行。这个标记属于消息而不属于会话：
下一条消息自己重新决定，省略它的客户端得到的是这个字段出现之前一模一样的行为。
为 `true` 时 `user/message` 行会记下 `plan:true`，使重试仍保持只读；普通消息不写这个
成员，而在这个字段出现之前写下的日志按可写读取。拒绝仍然是一条普通的 `tool/result`。

附件的正文**不**是这一轮事件的一部分。`data`（标准 base64，每个解码后最大 8 MiB——
编码后最多 11 MiB 字符——全部加起来解码后最大 8 MiB；整个请求体上限 16 MiB）被解码并写到
`<dataDir>/blobs/` 下的一个文件里，而 `user/message` 事件只记录
`{kind, id, mediaType, name, bytes, path}`。三个理由，都是量出来的而不是假设的：日志的每个
读者都要为这段 base64 付账（投影、fork、索引，以及每一个返回整条事件行的 `GET /events`
页）；日志是只追加的，所以上传的正文永远无法被删除；而 fork 逐字复制事件，所以一张 6 MiB
的截图会变成 12 MiB。

* `kind:"file"` 指认一个工作区路径，不携带正文。`path` 必填。
* `kind:"image"`、`kind:"audio"`、`kind:"video"` 与 `kind:"diff"` 必须有 `data`。
* CLI 把上传的图片、音频或视频正文变成模型可见的内容分段，把 `diff` 变成模型可以按文本
  读取的引用。音频或视频正文整份传给模型，不做解复用。

正文的字节用 `GET /api/sessions/{id}/attachments/{id}`（§4.11）取回。

响应 `202`：

```json
{"seq":16,"accepted":true,"deduplicated":false}
```

同一个键的重放返回 `200`（不是 `202`），带 `"deduplicated":true` 和原来的 `seq`。错误：
会话已结束或处于 `awaiting_approval` 时是 `409 conflict`；输入格式良好但无法使用（例如
附件太大）时是 `422 unprocessable_entity`；请求体格式错误是 `400 bad_request`；缺少
`Idempotency-Key` 时是 `428 precondition_required`。

### 4.6.1 `POST /api/sessions/{id}/retry`

把最后一轮在 `error`、`cancelled` 或 `interrupted` 之后作为**新**回合重跑。请求没有
正文，要求 `Idempotency-Key: {uuid}`。

服务端从最后一轮的第一条非 steer 的 `user/message` 行读取问题、附件引用和
`plan:true` 标记。它刻意不接受提示词：重试必须重复真正跑过的东西，而不是调用方
现在声称跑过的东西。失败回合本身永不改写。

新的 `turn/start` 保留自己的编号，并记录 `attempt` 与 `retryOf`
（`events-v1.md` §4.0）：被重试回合命名过 attempt 时 `attempt` 为它加一，否则为
`2`；`retryOf` 是被重试回合的编号。新的 `user/message` 复用已记录的问题与附件引用，
并带上调用方这次的新幂等键。

最后一轮仍开放且 runner 还活着时是 `409 conflict`，不追加任何行。最后一轮仍开放、
但 runner 已经不在——宿主死了——先以
`turn/end {"reason":"interrupted","steps":n}` 收尾，再重试。`interrupted` 说的是宿主
消失了，没有谁取消那个回合。已完成的回合是 `409 conflict`：重复它会重复它的副作用。
同一个 key 重放返回 `200` 与 `"deduplicated":true`；首次接受为 `202`，形状与 §4.6
相同的 `{"seq","accepted","deduplicated"}`。其余错误与 §4.6 相同：没有 key 是 `428`，
会话已结束是 `409`，触发限流是 `429`，本进程没有 runner 是 `503`。

### 4.7 `POST /api/sessions/{id}/approvals/{approvalId}`

```json
{"decision":"allow","note":"generated output, safe to remove"}
```

`decision` 是 `allow`、`deny` 或 `hold`；`note` 可选（最大 4 KiB）。
`allow`/`deny` 追加一个 `approval/decision` 事件，并在 `allow` 时恢复被阻塞的
工具调用。`hold` **不追加任何事件**：它取消请求里 `timeoutMs` 武装的宿主定时器，
用于人正在操作卡片的场景；请求保持待决，并 `200` 返回
`{"approvalId":"apr_01","held":true}`。被 hold 的请求会一直阻塞，直到有人发
`allow`/`deny` 或取消该轮次。

回答的响应 `200`：

```json
{"approvalId":"apr_01","decision":"allow","seq":5}
```

定时请求被 hold 的响应 `200`：

```json
{"approvalId":"apr_01","held":true}
```

错误：`404 not_found`（没有这个审批，或它不在待决状态）、`409 conflict`（它已经被回答
过——一次双击不得追加两个决定；回答之后再 hold 同样是冲突）、未知 `decision` 取值是
`400`。这个路由是释放一个被阻塞的工具调用的唯一途径；当请求的 `timeoutMs` 到期且没人
回答、也没有被 hold 时，服务器追加一个 `deny` 决定，带 `decidedBy: "timeout"`。hold
会永久取消该定时器；即使 hold 到达时定时器还没有武装，它之后也不会再触发。

用 `allow` 加非空 `note` 回答定时提问（`approval/request.timed: true`，`timeoutMs` 缺省或为 0）
时，如果发起提问的工具调用已经返回，这段文字还会作为新的用户消息在下一回合投递
（`Answer to your earlier question: …`，inbox source 为 `question-reply`）；若该工具仍在前台
等待，则由这次调用直接取走 note，不会再多排队一条消息。这种提问没有服务端超时：跨回合保持待答，
直到被回答或拒绝。

### 4.8 `GET /api/sessions/{id}/stream` (WebSocket)

在同一个基地址上升级。查询参数 `after`（默认 `0`）用于续传：服务器先发一个快照，然后发
每个 `seq > after` 的事件，然后发实时事件，无空洞、无重复。

关闭码：`1000` 正常，`1002` 协议错误（格式错误、二进制或不受支持的客户端帧；不支持的
opcode），`1011` 服务器失败（包括“客户端太慢”）。服务器每 30 s ping 一次；错过两次 ping
的客户端会以 `1000` 被断开。

策略失败**不是**关闭码：令牌错误或缺失、`Origin` 外来或缺失、非回环地址的对端，全都在升级
*之前*被拒绝，所以客户端看到的是普通的 HTTP 状态——`401 unauthorized`、`403 forbidden`，
或者（`X-H-Agent-Protocol` 缺失/不匹配时）`400 protocol_required` /
`protocol_unsupported`（§2、§3）。协议 1 没有 `1008` 帧：等到套接字打开时，每一项策略检查
都已经通过了。

#### 帧

每一帧都是单个 UTF-8 JSON 对象，带一个 `kind` 判别器。所有服务器帧都携带
`"protocol": 1`。

**`snapshot`** ——永远是一条新连接上的第一帧：

```json
{
  "kind": "snapshot",
  "protocol": 1,
  "lastSeq": 15,
  "session": { "id": "s_01jya7c9q3r5t7v9w1x3y5z7ab", "status": "running", "turns": 2, "workspace": "D:/work/demo", "model": "deepseek-chat", "updatedAt": 1794787222110 }
}
```

快照里的 `session` 对象是 **protocol-1 冻结的流会话对象**：恰好 `id`、
`createdAt`、`updatedAt`、`status`、`lastSeq`、`turns`、`workspace`、
`model` 八个成员。它刻意**不是** HTTP 列表行（§4.2）：`title` 以及 detail 独有的
`workbench` / `pendingApproval` 属于 HTTP 面，不许出现在快照里——
`tests/conformance/cases/ws/` 下的录制逐字节冻住了这些字节，而语料只读。
因此客户端把快照**合并**到从 `GET /api/sessions/{id}` 读到的 detail 上：
快照对 `status` 与 `lastSeq` 权威，它没带的成员保留 HTTP 读到的值。新的
`title` 靠重读 detail 取得，永远不来自流。

**`event`** ——一条被追加的事件，原样，按 `seq` 顺序：

```json
{"kind":"event","protocol":1,"event":{"v":1,"seq":16,"id":"…","ts":1794787300000,"session":"…","turn":2,"type":"tool/call","payload":{"callId":"call_03","tool":"shell","args":{"command":"go test ./..."}}}}
```

**`delta`** ——流式助手输出，成批发送。token（词元）按 `(turn, step)` 聚合，最多每 **50 ms**
冲刷一次（以及在一步结束时），所以客户端永远不会每 token 收到一帧。`text` 是回答通道；
可选的 `reasoning` 成员是模型的思考通道，绝不能并进回答：

```json
{"kind":"delta","protocol":1,"turn":2,"step":2,"seq":16,"text":"One test fails: the loop "}
{"kind":"delta","protocol":1,"turn":2,"step":2,"seq":16,"text":"","reasoning":"I should read the failing test first."}
```

`seq` 是这个 delta 所属助手消息的 `seq`；某一步的 delta 会在那条 `assistant/message` 事件
之前到达。delta 只是提示性的：权威文本是 `assistant/message` 的载荷。重连的客户端必须能
仅凭 `event` 帧重建对话记录。`reasoning` 为空时省略，因此从不流式发送思考的服务器保持
旧的帧形状。

**`error`** ——一个可恢复的流级问题；除非 `fatal` 为 true，连接保持打开：

```json
{"kind":"error","protocol":1,"fatal":false,"error":{"code":"log_read_failed","message":"could not read events.jsonl","details":{"path":"…"}}}
```

客户端 → 服务器的帧仅限于存活信号；一切变更都走 HTTP：

```json
{"kind":"ping"}
{"kind":"pong","protocol":1}
```

其他任何客户端帧都是协议错误（`1002`）。顺序保证：对单个会话，`event` 帧按严格递增的
`seq` 到达，没有空洞。出现空洞就是服务器的 bug；客户端应带 `after` 重连并重新读取
（`GET …/events`）来重新同步。

### 4.9 `POST /api/sessions/{id}/cancel`

取消当前正在运行的那一轮。无请求体；没有请求体的 POST 不需要 `Content-Type`。

```json
{"cancelled":true,"seq":16}
```

- `202` ——一个正在运行的轮被要求停止。`seq` 是调用时刻日志的最后一个 `seq`。
- `409 conflict` ——没有轮在运行。
- 未知会话是 `404 not_found`；没有令牌是 `401`。

这一轮的结束**不是**由这个路由写的。取消 runner 启动时所用的 context 会让循环停止，而循环
自己追加 `turn/end{reason:"cancelled"}`：它拥有“这一轮怎么结束”的记录，两个写者会为一轮
产生两条记录。客户端会看到结束以 `event` 帧的形式到达（§4.8），永远不会出现在这个响应里。

在日志里这一轮仍然打开期间，取消是幂等的：第二次调用还是 `202`，因为日志——唯一的真相
——仍然显示这一轮在运行，而 context 取消是幂等的。一旦 `turn/end` 被追加，答案就是 `409`：
没有什么可取消的了。

`/interrupt` 是刻意不实现的：在一次性步骤的模型下，取消一步*就是*取消这一轮，一个单独的
动词会承诺一个循环并不具备的粒度。

### 4.10 `POST /api/sessions/{id}/steer`

把文本注入已经在运行的那一轮，而不是开启下一轮。

头：`Idempotency-Key` 必填，规则同 §4.6。

```json
{"text":"also check the retry path"}
```

`202` 回答时给出被追加的 `user/message` 的 seq：

```json
{"seq":17,"accepted":true,"deduplicated":false}
```

- 事件在响应**之前**就被追加，形如 `{"text":…,"steering":true,"idempotencyKey":…}`，所以
  即使回答之后立刻崩溃，文本也能存活。steer 永远不开启一轮：它属于已经打开的那一轮。
- 同一个 `Idempotency-Key` 的重放是 `200`，带 `deduplicated:true` 和原来的 `seq`；事件只被
  追加一次。
- `409 conflict` ——没有轮在运行。往虚空里 steer 是一个错误，不是留给下一轮的消息。
- `422 unprocessable_entity` ——`text` 为空或只有空白。
- `428 precondition_required` ——缺少 `Idempotency-Key`；`text` 超过 256 KiB 是 `400`；
  未知会话是 `404`。
- 投递是每轮至多一次：文本进入队列，循环在两步之间取走它。轮结束时仍在队列里的文本会从
  队列中丢弃（它的事件仍留在日志里）；它不会被重放进下一轮。

### 4.11 `GET /api/sessions/{id}/attachments/{attachmentId}`

返回一个附件的正文，与上传时逐字节相同。

`Content-Type` 是发送方声明的 `mediaType`，或 `application/octet-stream`。响应永远是
`Content-Disposition: attachment` 加上 `X-Content-Type-Options: nosniff`：这些字节来自
客户端，浏览器不得在持有令牌的那个源里把它们当文档渲染。`Cache-Control` 是
`private, max-age=31536000, immutable`——一个名字永远指同一个正文。

- `attachmentId` 必须是 32 个十六进制字符；其他任何值都在触碰文件系统之前就是 `404`，
  所以名字不可能变成路径。
- 这个 id 必须出现在**本**会话的日志里。通过另一个会话的 URL 取到二进制块是 `404`，
  不是命中：“不在本会话里”与“从不存在”之间的差别描述的是别人的数据。
- `404 not_found` ——没有这个会话、没有这个引用、或没有这个文件。

### 4.12 `GET /api/control/capabilities.ts`

描述的是**这个进程**，而不是某一个会话，所以它在任何会话存在之前就能回答。它是进程启动时
拍下的快照，不是一次查询：插件在监听器绑定之前只加载一次，所以模型能触及的东西在进程运行
期间不会改变。

```json
{
  "mode": "workspace-write",
  "workspace": "C:/work",
  "model": "deepseek-v4.1-flash",
  "plugins": [{ "name": "counter", "detail": "1.0.0 (node runtime)", "active": false }],
  "experts": [],
  "teams": [],
  "bundles": [],
  "skills": [],
  "mcp": [],
  "tools": [{ "name": "fs_read", "detail": "reads a file in the workspace", "active": true }],
  "events": ["session/start", "session/end", "turn/start"],
  "routes": [{ "name": "GET /api/control/capabilities.ts", "detail": "…", "active": true }]
}
```

每一组总是存在，空数组意味着“没有配置”——绝不是“不支持”。`active` 说明这个构建此刻是否
把该条目提供给模型：一个已安装但被禁用的插件，或一个标记为 `enabled: false` 的名册条目，
会以 `active: false` 出现。那一行正是这个路由存在的理由；描述它才是重点，所以它永远不会
被省略。

最后三组是**词汇表，不是配置**。它们回答“这个构建知道什么”，而且在一台什么都没装的机器上
它们也是真的：

- `tools` 列出无条件注册的工具。只在插件或 MCP 服务器加载之后才出现的工具*不*在其中——
  启动时拍下的快照不可能知道它们。实际到达模型的东西在会话的 `llm/call` 事件里，那才是
  这个问题唯一的权威。
- `events` 列出写入方构建目录里的每一个事件类型，按代码声明它们的顺序。遇到不认识的类型的
  读者可以跳过它；这张列表就是读者发现自己看到的东西比自己更新的一种方式。
- `routes` 列出 HTTP 面：每个路由一个 `"<METHOD> <path>"` 字符串，路径用 `{placeholders}`
  写。加一条路由而不加一行没有代价；一行指向不存在的路由则是一个红的测试，因为一个比它的
  路由活得更久的声明，会让 agent 调用一个 URL，并把由此得到的 `404` 读成自己的错误。

`events` 与 `routes` 由服务器从构建本身填充，所以即使这个进程什么都没接，它们也是正确的。
`tools` 由接工具的那个人填充，因为枚举它们意味着构建它们。

这里没有任何东西在请求路径上启动进程或遍历磁盘：服务器携带的是 CLI 在启动时发现的数据，
因为能发现它的那些 crate 不是这一层可以依赖的。

- 仅 `GET`；其他任何方法都是 `405 method_not_allowed`。
- `detail` 字符串是给人看的，不是稳定的机器接口。机器可读的字段是 `name` 与 `active`；
  其他一切都可能变化。

### 4.13 `GET /api/collaboration/teams.ts` 与 `GET /api/teams/{board}`

描述的是**这台机器**上的团队看板，而不是某一个会话。`h-agent team run` 把一次运行写进
`<dataDir>/teams/<slug>-<YYYYMMDD-HHMMSS>/`，这个路由是浏览器看它的窗口。它只读文件，
什么都不启动：没有 worker 进程、没有看板修复，请求路径上也不会创建目录。

```json
{
  "boards": [
    {
      "board": "release-squad-20261118-002223",
      "team": "release-squad",
      "parallel": 2,
      "createdAt": "2026-11-18T00:22:23Z",
      "tasks": [
        {
          "id": "t1",
          "subject": "Add the teams route",
          "status": "completed",
          "owner": "api-reviewer"
        }
      ],
      "workers": [
        {
          "name": "api-reviewer",
          "ok": true,
          "note": "1 turn(s), session s_abc",
          "events": 2
        }
      ]
    }
  ]
}
```

`GET /api/teams/{board}` 返回其中一个对象，不带外层包装：同样的字段，没有 `boards` 数组。

- `board` 是目录名，也是客户端再次发问时用的键。`team` 与 `createdAt` 是从那个名字里读出来
  的，因为 `board.json` 两者都不带：目录名是 `<slug>-<YYYYMMDD-HHMMSS>`，而 `createdAt`
  是那个时间戳按 UTC 渲染成 RFC 3339 的结果。名字不符合这个形式的目录（`TeamTool` 的桥接
  会按它的 call id 命名）报告自己的修改时间，并在 `diagnostics` 里说明这一点。
- `parallel` 是 `h-agent team run` 一次允许的 worker 数量。没有任何东西把它持久化——
  `--max-parallel`、`team.max_parallel` 和默认值在 CLI 里解析完就被丢弃——所以这个构建写
  下的看板报告 `null`，而不是一个服务器不得不虚构出来的数字。客户端必须把 `null` 渲染成
  未知。
- `tasks` 与 `workers` 是 `board.json` 和 `workers/<name>.jsonl` 里持有的内容，被裁剪成看板
  视图所显示的东西。`tasks[].status` 按写下时的原样透传（`pending`、`in_progress`、
  `completed`）；未分配的任务 `tasks[].owner` 是 `null`。
- `workers[].ok` 与 `workers[].note` 来自那份记录的 `worker/end` 行，`events` 数的是其中的
  JSON 行数：已经结束的 worker 是两行，仍在运行的 worker 是一行。没有 end 行的记录报告
  `ok: null`——**不是** `false`——并在 `diagnostics` 里说明原因：一个还没结束的 worker 并没有
  失败，而一个在运行中途被读的看板不得让每个 worker 看起来都坏了。因此 `ok: null` 的意思是
  “这个构建说不出来”，这是与上面 `parallel` 相同的纪律。
- `diagnostics` 只在出了问题时出现：写了一半的看板、无法解析的 `board.json`、这个构建不读
  的看板版本、缺失的 `workers/` 目录、一行不是 JSON 的内容。健康的看板没有这个键。这些
  字符串是给人看的，不是稳定的机器接口，正如 §4.12 对待 `detail` 那样。
- `boards` 最新的在前，先按 `createdAt`、再按名字排序，所以同一秒启动的两次运行仍然有稳定
  的顺序。
- 从没跑过团队的机器没有 `<dataDir>/teams/` 目录，答案是 `{"boards":[]}`。路由不会创建它：
  一次读取如果创建了目录，就会让“这里跑过团队吗”变得无法回答。
- 一个垃圾看板永远不会让整个路由失败。写了一半或读不了的目录会连同已知的信息和一条诊断
  一起报告，所以单个损坏的看板无法让操作者看不见另外九个。
- `{board}` 必须是一个普通的路径段：不能有 `.`，不能有 `..`，不能有 `/` 或 `\`，不能以点
  开头，不能有 `:`。其他任何值都在构造路径**之前**就是 `404 not_found`，这与 §4.11 对附件
  id 施加的是同一条纪律，所以一个名字无法变成指向隔壁那个令牌文件的路径。
- `404 not_found` ——没有这个看板，或名字不是普通的目录名。
- 仅 `GET`；其他任何方法都是 `405 method_not_allowed`。
- `500 log_read_failed` ——`<dataDir>/teams/` 存在但完全读不了。一个坏看板永远不会是这个。

### 4.14 `GET /api/sessions/{id}/goal`

这个会话正在努力达成的目标，由它日志里的 `goal/created`、`goal/continued` 和 `goal/ended`
记录折叠而成——与 `h-agent goal status` 打印的是同一次折叠。它是对日志的一次读取，别的什么
都不是：一个活在进程内存里的目标，就是一个会被重启丢掉的目标，而“扛过重启”正是目标存在的
理由。

一个从来没有目标的会话：

```json
{"goal": null}
```

一个有目标的会话：

```json
{
  "goal": {
    "id": "g_01jya7c9q3r5t7v9w1x3y5z7",
    "text": "finish the goal route",
    "maxRounds": 10,
    "rounds": 2,
    "status": "active",
    "nextRound": 4
  }
}
```

- `rounds` 数的是**已花掉的续做次数**，不是轮数。第一轮是随 `goal/created` 一起来的，所以
  一个续做过两次的目标处在它的第三轮，并报告 `rounds: 2`。这是日志持有的数字，不是它的人话
  渲染。
- `maxRounds` 是**轮**的预算，不是续做次数的预算：`maxRounds: 2` 买到创建那一轮加上恰好一次
  续做。`Goal::next_action` 执行这条边界（`rounds + 1 >= max_rounds` 意味着停止），而这个
  路由报告它的决定，而不是重算一个。
- `nextRound` 是循环接下来真正会开启的轮次，只有当 `next_action` 说 `Continue` 时才存在。
  对每一个不活跃的目标——`complete`、`blocked`、`cancelled`、`exhausted`——它都是**缺席**的，
  因为那里的一个轮次数字会承诺一个没人会跑的轮。
- `nextRound` 是一个**轮次编号**，与 `maxRounds`、`rounds` 和 `h-agent goal status` 用的是同一
  套编号，其中 `goal/created` 已经花掉了第 1 轮。所以上面的例子（处在第三轮）报告
  `nextRound: 4`，而 `rounds: 0` 的目标报告 `nextRound: 2`。`Goal::next_action` 交回的却是
  一个*续做*索引——小一——而这个路由把那个一加回来。镜像这个字段的客户端不得再加一次：
  `rounds + 2` 是轮次编号，`rounds + 1` 是续做索引，把后者当轮次报告，就是那个让浏览器与
  `h-agent goal status` 对同一份日志产生分歧的差一错误。
- 对一个预算已经花光、但仍是 `active` 的目标，它也**缺席**：`fold` 仍然说 `active`，因为还
  没有 `goal/ended` 被写出来，而 `next_action` 已经说 `Stop { Exhausted }`。
  `status: "active"` 而没有 `nextRound` 是一个真实且预期的答案；它的意思是“预算没了，收尾
  还没写”。客户端必须把它渲染成没有下一轮。不要通过计算 `rounds + 1` 来“修”这一点：在
  `maxRounds: 2` 且已经花掉一次续做的情况下，`rounds: 1` 而没有 `nextRound` 才是真相，而
  `nextRound: 2` 恰恰是这个缺席成员所避开的那个谎。
- `status` 是 `active`、`complete`、`blocked`、`cancelled`、`exhausted` 之一，拼写与
  `h_agent_goal::Status::as_str()` 拼的一致。
- 最近的 `goal/created` 说了算。一个结束了一个目标又开启了另一个目标的会话，报告活着的那个；
  而一条带着更旧 `goalId` 的尾部 `goal/ended` 不会关掉新目标。
- 部分不可读的日志仍然回答 `200`。`fold` 跳过每一条它无法投影的目标记录——没有载荷、载荷
  不是对象、没有 `goalId`、理由它不认识的 `goal/ended`——而这个路由跳过每一行完全不是 v1
  信封的内容，比如一条残缺的尾部或一条外来的记录。答案是那些可读记录折叠出的目标，如果
  它们都没指认一个目标，就是 `{"goal": null}`。它永远不是 `500`：一个坏字节不得让操作者
  看不见一个确实在那里的目标。
- 日志存在但不含任何可读记录的会话是 `404 not_found`，与 `/api/sessions/{id}` 给它的答案
  相同。文件缺失、目录为空、日志空白不是三个不同的答案。
- 路由什么都不创建：没有日志、没有目录、没有锁、没有 store 句柄。读取一个不存在的会话
  不得把它带入存在。
- `404 not_found` ——没有这个会话。`405 method_not_allowed` ——`GET` 或 `POST` 以外的任何方法；
  `Allow` 头是 `GET, POST`。`500 log_read_failed` ——日志存在但它的字节读不了；那不是“没有这个会话”，因为这个会话
  可能完好无损。
- `h-agent goal status --json` 折叠同样的记录，但把 id 叫作 `goalId`，且不带 `nextRound`。
  这个路由是 HTTP 形状；在两者之间移植的客户端要重命名字段，而不是假设它们逐字节相同。

### 4.15 `GET /api/delivery/presents.ts`

模型用 `present` 工具交给操作者的文件。一次交接是一个指针，不是一次传输：工具什么都不复制，
也不往对话里放任何东西，它往 `<dataDir>/presented.jsonl` 追加一行 JSON。这个路由是那份清单
的读侧，也是它唯一的读者。

```json
{
  "presents": [
    {
      "ts": 1732000000000,
      "path": "agent@127.0.0.1:/workspace/reports/q3.md",
      "size": 17,
      "description": "remote report",
      "remote": { "target": "agent@127.0.0.1", "workspace": "/workspace" }
    },
    {
      "ts": 1731990000000,
      "path": "reports/q3.xlsx",
      "size": 20480,
      "description": "the numbers you asked for"
    }
  ],
  "skipped": 0,
  "truncated": false
}
```

- **最新的在前。** 清单是只追加的，所以最新的交接是它的最后一行，也是 `presents` 的第一个
  元素。路由把文件倒过来，而不是按写入顺序返回：打开这份列表的操作者想看到模型刚产出的那个
  文件在最上面，而不是在 200 项深处。
- 一个条目携带清单自己的成员，其形状由工具的写者定义：`ts`（unix 毫秒）、`path`（本地绝对路径；`--ssh-fs` 下的交接是 `host:/workspace/...`）、`size`（交接那一刻的字节数）、`description`（一行，可能为空）。
- `remote` 只在 `--ssh-fs` 交接且清单行携带它时出现：`{ "target": "<user@host>", "workspace": "<远端绝对目录>" }`。本地路径与旧清单行没有它，并且是缺席而不是 `null`。浏览器用精确的 `host:/workspace/` 前缀算出工作区相对路径，再通过同一条远端文件面打开；`remote` 缺失或格式不对时条目保持为文本，不会猜一个主机。
- 缺失的 `ts`、`size` 或 `description` 是一个默认值，不是损坏：`0`、`0`、`""`。同样的默认值
  也适用于类型错误的成员和负数，而条目仍然被返回：一个操作者能打开的交接，比一个严格的
  读者更有价值。`size` 是文件在被呈现时量出的值，不是它现在的值，所以一个此后被删除的文件
  仍然会出现。
- 一行不是 JSON 对象、或它的 `path` 缺失或为空，会被跳过并计入 `skipped`；每一条可读的行
  仍然被返回。一条坏行永远不是 `500`：清单是被追加的，所以写入中途崩溃可能留下一条残缺的
  行，而一个残缺的字节不得让操作者看不见其他交接。
- 最多返回 200 个条目，最多读取 8 MiB 的清单。任一上限把答案截短时，`truncated` 是 `true`，
  答案仍然是 `200`：一份不完整的列表加一个标记，胜过一个什么都不显示的错误。8 MiB 的窗口
  是文件的**尾部**，最新的行就在那里，而在窗口任一边缘被切成两半的行是被丢弃而不是计入
  `skipped`，因为那个切是读者造成的，而 `truncated` 已经说明了它。
- `note` 只在仅凭 `truncated` 无法解释这个答案时出现：清单读不了、不是普通文件、或者是被
  字节上限而不是条目数截断的。其他情况下它缺席，所以平常的答案正是上面的形状。
- **路由什么都不创建。** 为了读取而打开清单，不得创建文件或数据目录。清单缺失时是
  `{"presents":[],"skipped":0,"truncated":false}`——“什么都没被呈现过”是一个事实，不是
  错误，也不是 `404`。一个能凭空造出文件的 `GET` 会回答它自己的问题。
- 路由只从配置的数据目录回答。没有配置数据目录时 `present` 使用的回落路径
  `<workspace>/.h-agent/presented.jsonl` 是另一个路径，在这里提供它会报告这台主机的数据目录
  从未记录过的交接。
- 仅 `GET`；其他任何方法都是 `405 method_not_allowed`。

---

### 4.16 `GET /api/sessions/{id}/subagents`

这个会话委派出去的子代理，附带每个子代理自己的日志所记录的时序。两次读取被连接起来：父会话
的 `subagent/catalog` 行给出形状，每个子代理的日志给出 `settledMs`、`active`、`turns` 和
`lastTurnCompleted`。路由两者都不重算——同一个数字的第二个主人，就是一个以后会不一致的
数字。

```
200 OK
{
  "session": "20261120-143012-ab12cd34",
  "count": 2,
  "subagents": [
    {
      "sessionId": "20261120-143105-0a1b2c3d",
      "name": "agent-1",
      "mode": "one-shot",
      "path": "lead/agent-1",
      "depth": 1,
      "timing": { "settledMs": 4210, "active": false, "turns": 2, "lastTurnCompleted": 1763643003300 },
      "receipt": {
        "answer": "The install section never said which Node version it needs; added.",
        "evidence": [{ "file": "README.md", "line": 42, "note": "install steps" }],
        "tried": ["read README and package.json"],
        "open": ["CI has no Windows matrix"],
        "next": "add the missing CI matrix?"
      },
      "children": []
    },
    {
      "sessionId": "20261120-143140-9f8e7d6c",
      "name": "agent-2",
      "mode": "continuable",
      "path": "lead/agent-2",
      "depth": 1,
      "diagnostic": { "kind": "unavailable", "detail": "…: no session log for this child" },
      "children": []
    }
  ]
}
```

- `count` 是整棵树里的行数，不是直接子代理的数量：“这个会话一共启动了多少子代理”才是读者
  真正在问的问题。
- `path` 相对于根，且总是以 `lead` 开头；`depth` 从根的直接子代理算起，它们深度为 `1`。
- 对于日志无法折叠的子代理，`timing` 缺席。缺席不是零：零会声称这个子代理瞬间结算了，而
  一个日志里还没有已结束轮的子代理根本没有结算。
- 当子代理存在于父会话的目录上、但它的日志无法被读取或分类时，`diagnostic` 出现：
  `corrupt`（坏 JSON、坏信封、不密集的序列、重复的 id）、`unsupported`（没有这个构建能读的
  版本的 `subagent/descriptor`）、`unavailable`（根本没有日志文件）。**这一行留着**：丢掉它
  会让一个坏掉的子代理看起来像一个从不存在的子代理，而这是操作者必须能分辨的那一件事。
- `receipt` 是子代理最后一轮交回的交接回执，也就是父代理据此决定下一步的那几个字段：
  `answer`（结论，必填）、`evidence`（`{file,line,note}`，指向证据）、`tried`（试过什么，
  免得重试同一条死路）、`open`（没解决什么）、`next`（建议的下一步）。它只来自**被接受的**
  `structured_output` 提交：被拒的、超过 16 KiB 的、其它工具的调用都不算；子代理是
  `continuable` 时后一次提交覆盖前一次。没有提交过就省略这个字段，而不是给一个空对象——
  空对象会被读成“交过一张什么都没有的回执”。
- 父会话从未赋予 `name` 与 `label` 时，它们被省略。
- 有日志但没有委派的会话以 `200` 回答 `{"session":…,"count":0,"subagents":[]}`。**完全没有
  日志**的会话是 `404 no such session`，因为“这个会话不存在”和“这个会话没有子代理”是不同
  的答案，而只有调用方知道自己问的是哪一个。
- **路由什么都不创建、什么都不启动**：没有子进程、没有日志、没有目录。它是对一次运行已经
  写下的文件的读取。
- 仅 `GET`；其他任何方法都是 `405 method_not_allowed`。

---

### 4.17 `GET /api/sessions/{id}/files`

会话启动时所在工作区的一个目录。这是编辑器面板读取用来画文件树的东西；在它存在之前，从
浏览器里列一个目录的唯一办法是让模型跑一个工具，那要花掉一轮，并在日志里写下一条
`tool/call`，只为回答一个 UI 自己就能回答的问题。

工作区取自会话自己的 `session/start` 记录（`workspace`，否则 `cwd`），不从别处取：UI 必须
看到与 agent 被告知可以触碰的那棵树完全一致的东西。

实现可以把这棵树解析到一个配置好的后端，而不是本地文件系统：`h-agent web --ssh-fs` 把
§4.17–4.20、§4.21 与终端指向模型 `fs_*` 工具使用的 SSH 工作区。线形状完全相同；在这个模式里
`session/start.workspace` 仍是本地启动路径（它只是一个标签，不是“字节在本地”的承诺），下面每一条
路径与符号链接规则都在后端的树上执行。

```
200 OK
{ "path": "", "entries": [ { "name": "src", "kind": "dir" }, { "name": "README.md", "kind": "file", "size": 1284 } ] }
```

- 查询里的 `path` **相对于工作区**；缺席或为空意味着根。同一个值会以规范化后的形式返回
  （`"src/main.rs"`，绝不是 `"./src"`），所以客户端可以拿它做缓存的键。
- `kind` 是 `"dir"` 或 `"file"`。两者都不是的条目（套接字、管道、设备节点）被省略而不是被
  贴错标签：一个打不开的条目不是文件。
- 目录排在文件之前，然后按名字不区分大小写排序。`.git`、`target`、`node_modules` 被省略：
  第一个不是源码，后两个是构建产物——为了找到 `src` 而列出 4 GB 的 `target` 是一笔错交易，
  而且每一条都要读者多看一眼。
- `size` 只对文件存在。
- 路径规则（§4.17–4.20 共用）：不能以 `/` 或 `\` 开头，不能有盘符或 `:`，不能有 `..` 片段，
  并且——在路径存在之后——它必须规范化到工作区内部，所以一个指到树外的符号链接也会被拒绝。
  被拒绝的路径是 `400 bad_request`。格式良好但缺席的路径是 `404 not_found`；把一个文件当
  目录来问是 `400`。
- **这里什么都不写。** 不创建目录、不触碰文件、不启动进程。保存一个改过的缓冲区是 §4.20
  （`PUT .../file`），它记一条 `file/write` 事件——不是 `tool/call`，因为一个人按 Ctrl+S
  的过程里没有模型。
- 完全没有日志的会话是 `404 no such session`；一个已不在磁盘上的 `workspace` 是
  `404 not_found`（树被搬走了，说出来比编一棵更好）。
- 仅 `GET`；其他任何方法都是 `405 method_not_allowed`。

### 4.18 `GET /api/sessions/{id}/file`

那个工作区里的一个文件，以文本形式。

```
200 OK
{ "path": "src/main.rs", "size": 13, "text": "fn main() {}\n", "truncated": false, "binary": false, "sha256": "…64 hex…" }
```

- `?path=` 必填；缺失或为空是 `400 bad_request`。
- 最多返回 1 MiB 的文件内容。更长的文件会被截断，`"truncated": true` 会说明这一点——答案
  永远不会悄悄把文件的一部分显示得像它的全部。
- 不是 UTF-8 的文件，或含有 NUL 字节的文件，以真实的 `size` 回答
  `{"text": "", "binary": true}` 而不是报错：文件存在，UI 有权被告知这一点，而不是被告知
  它的路径错了。
- `size` 是磁盘上的大小，不是 `text` 的大小。
- `sha256` 是 `text` 里那些字节的摘要，它也是 §4.20 在保存时要回来的令牌。当答案不是整个
  文件时（`truncated` 或 `binary`），它是**空的**：一个只描述第一个兆字节的令牌，会授权一次
  替换掉没人见过的文件其余部分的保存。
- 与 §4.17 相同的路径规则和相同的 404 形状。把一个目录当文件来问是 `400 bad_request`。

### 4.19 `GET /api/sessions/{id}/diff`

那个工作区里 git 知道的改动。不带查询时，它为每个路径回答一行，带上审阅面板决定打开哪个所
需的行数统计；带 `?path=` 时，它回答那一个文件的统一 diff，因为“改了什么”这个问题还有一层
细节，把它拆成两条路由会让列表与细节在“哪些文件变了”上产生分歧。

```
200 OK
{ "files": [ { "path": "src/main.rs", "status": "modified", "additions": 12, "deletions": 3 } ] }
```

```
200 OK   (GET .../diff?path=src/main.rs)
{ "path": "src/main.rs", "status": "modified", "text": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ …", "truncated": false }
```

- `status` 是 git 的词，不是这份契约发明的词：`modified`、`added`、`deleted`、`renamed`、
  `untracked`、`conflicted`。单文件形式多一个：`unchanged`，用于字节与已提交内容一致的路径。
- `additions` 与 `deletions` 来自针对 `HEAD` 的 `git diff --numstat`，对一个没有提交的仓库
  回落到工作树、然后是索引。git 数不了的文件（`untracked`）报告 `0` 和 `0`。
- `text` 是针对 `HEAD` 的 `git diff -U3 --no-color --no-ext-diff`，回落到 `--cached`。
  三个细节是这份契约自己的，它们存在是因为每一种都是“显而易见的答案”错了的情形：
  - 一个**未跟踪**的文件根本没有 `git diff` 输出，所以答案是从文件自己的字节合成出来的，
    每一行加上 `+` 前缀。没有这一点，一个全新文件的审阅者会看到一个空面板，并得出结论说
    没有任何改动；
  - 一个**二进制**文件是被描述（`Binary file <path> (<n> bytes)`）而不是被渲染，因为一张
    PNG 的 diff 是噪声的 diff；
  - `text` 上限 1 MiB，并带 `truncated: true`，与 §4.18 相同的上限和相同的标记。
- 不是 git 仓库的工作区，或一台没有 `git` 的机器，以 `200` 回答 `{"files": []}`：“这里没有
  任何东西被版本化”是关于这棵树的一个事实，不是这次请求的失败。带 `?path=` 时，同一个工作区
  对一个存在的文件回答 `{"status": "unchanged", "text": ""}`。
- 行按路径排序。hunk 是 `git diff` 自己的格式，这份契约只携带那些字节；它不重新解释它们。
- 路径规则是 §4.17 的。与 §4.17 相同的 404 形状。仅 `GET`。

### 4.20 `PUT /api/sessions/{id}/file`

保存一个编辑过的缓冲区。这是这份契约里唯一一条会改变工作区的路由，而且它是**人**的行为，
不是模型的行为：不开启轮、不升起审批提示、不记录 `tool/call`。

```
PUT /api/sessions/abc/file
{ "path": "src/main.rs", "text": "fn main() {}\n", "expectedSha256": "…64 hex…" }

200 OK
{ "path": "src/main.rs", "bytes": 13, "sha256": "…64 hex…" }
```

- `expectedSha256` 是 §4.18 随正文交回的摘要。当它存在时，文件必须仍然哈希到它。不匹配，
  或一个此后被删除的文件，是 `409 conflict`，什么都不写：一个十分钟前打开文件的编辑器，
  不得悄悄撤销一个重写了它的 agent。要创建新文件就省略它。
- `path` 与 `text` 必填；不是 JSON 的请求体，或缺了其中任一个的请求体，是
  `400 bad_request`。路径遵循 §4.17 的规则，每一种走出工作区的方式都是 `400 bad_request`。
- 服务器启动时没有编辑工作区的权限时是 403。规则是：一个以 `read-only` 启动的会话在这里
  拒绝，理由和它的工具拒绝一样：一个能写工具写不了的东西的 UI，会是一个更安静、更宽的沙箱。
- 422 用于大于 1 MiB 的 `text`，以及覆盖一个大于 1 MiB 的既有文件的保存——读者只拿到过后
  者的一段前缀，所以它对其余部分没有权威。
- 409 用于会替换一个首块含 NUL 字节的文件的保存。一个编辑器无法渲染的缓冲区不得替换没人
  见过的字节。
- 404 用于父目录缺失：因为手误创建一棵树不是“保存”的意思。
- 成功时，字节经由同一目录里的一个临时文件写入，然后改名就位，所以读者永远不会观察到写了
  一半的文件。
- **被拒绝的保存什么都不追加。** 只有成功的保存才写一个 `file/write` 事件（见
  `events-v1.md` §4.0.10），而且它是在字节落地*之后*追加的：一行描述从未落地的字节的内容，
  比一次失败的保存更糟。

### 4.21 `POST /api/sessions/{id}/revert`

把一个文件放回 git 为它提交的字节，丢弃工作树里的改动。与 §4.20 一样，这是**人**的行为：
没有轮、没有审批提示、没有 `tool/call`。

```
POST /api/sessions/abc/revert
{ "path": "src/main.rs" }

200 OK
{ "path": "src/main.rs", "bytes": 13, "sha256": "…64 hex…" }
```

- 它不接受 `text`，也不接受 `expectedSha256`。字节来自 git，所以调用方没有什么要送的，也
  没有什么可以声称知道的。
- 服务器启动时没有编辑工作区的权限时是 403，理由同 §4.20。
- 没有已提交的版本可回时是 409 `conflict`：未跟踪的文件、已加入索引但从未提交的文件，或
  不是仓库的工作区。**未跟踪的文件是被拒绝，永远不会被删除**——删掉一个人创建的文件不是
  “回到过去”，而是带着一个令人安心的名字的数据丢失。
- git 拒绝时是 500 `internal`，携带 git 自己的原话（例如 “local changes would be
  overwritten”）。那个理由是能告诉操作者的唯一有用的东西，所以它没有被丢掉。
- `path` 缺失或空白是 400，每一种走出工作区的方式（§4.17 的规则）也是 400。这个路径上的
  `GET` 是 `405`。
- 它同时恢复索引和工作树；只还原一半会让 diff 列表与磁盘产生分歧。
- **被拒绝的还原什么都不追加。** 成功的还原在字节落地*之后*写一个 `file/revert` 事件
  （`events-v1.md` §4.0.11）。它不是 `file/write`：两者都移动字节，但“一个人打了这段字”
  和“一个人把他的编辑扔掉了”是不同的两件事，问“到底发生了哪个”的读者不应被迫去猜。

### 4.22 `GET /api/sessions/{id}/search`

向工作区要那些包含某个子串的行。

```
GET /api/sessions/{id}/search?q=needle
GET /api/sessions/{id}/search?q=needle&limit=50
```

```json
{
  "query": "needle",
  "files": 214,
  "truncated": false,
  "hits": [
    { "path": "crates/core/src/contract/event.rs", "line": 124, "column": 9, "text": "pub const FILE_REVERT: EventType = ..." }
  ]
}
```

- `q` 是子串，大小写不敏感；答案里的每一行都保持**它在磁盘上的写法**，读者可以
  直接粘回文件。
- `column` 从 1 开始，按字符计数而不是字节：满是中文的文件里用字节偏移会指到一个
  字的中间。
- `files` 是实际读过的文件数。它不是装饰：读者靠它区分「没有这一行」和「我没有
  找遍所有地方」。
- 命中数上限或文件数上限触到时 `truncated` 为 `true`。`hits: []` 配
  `truncated: true` 的意思是*还没找到*，不是*不存在*。
- 二进制文件（读到的第一块里有 NUL 字节）和超过 §4.18 那 1 MiB 上限的文件会被
  跳过，而不是只搜一半。
- 不会进 `.git`、`target`、`node_modules`——与 §4.17 省略的是同样三个名字，理由
  也一样：它们不是工作区的源码。
- 不跟随符号链接，所以链接无法把搜索带出工作区。
- `q` 缺失或只有空白时 400 `bad_request`。空查询会匹配每个文件里的每一行，这从来
  不是有人在搜索框里想打的东西；回答它就等于用很慢的方式说「你问的是全部」。
- `limit` 默认 200，会被夹到 1..=200。
- 工作区取自 `session/start`，与 §4.17 完全一致。

### 4.23 `GET /api/sessions/{id}/terminal`（WebSocket）

一个人在键盘前，一次一行命令；stdout 与 stderr 边产生边回传。它不是 shell：没有 PTY，
没有持久会话，也没有交互 stdin（见 `docs/decisions/14-adr-terminal.md` §6）。常驻交互
shell 见 §4.100。

```
GET /api/sessions/{id}/terminal
Sec-WebSocket-Protocol: h-agent.v1
```

与 §4.8 同一个 base URL 上升级，且走**同一个**握手函数（`ws_upgrade`）：认证、`Origin`、
`X-H-Agent-Protocol` 与 `Sec-WebSocket-Accept` 的检查只写一遍，所以一条规则不可能在事件
socket 上成立、在这个 socket 上被忘掉。`h-agent.v1` 被提供了才会回声。

**客户端 → 服务端，两种帧。** 判别字段是 `kind`：

```json
{"kind":"run","command":"cargo test -q","cwd":"crates/core"}
{"kind":"cancel"}
```

`cwd` 是工作区相对路径，可省略；省略或空串是工作区根，并且过的是 §4.17/§4.18 那个
解析器（拒 `..`，拒符号链接逃逸）。同一时刻只跑一条：前一条还在跑时再来一条 `run`
得到 `denied`，不排队。被拒的帧一个事件都不写。

**服务端 → 客户端，四种帧。** 每一帧都带 `"protocol": 1`：

```json
{"kind":"start","protocol":1,"command":"cargo test -q","cwd":"crates/core"}
{"kind":"output","protocol":1,"stream":"stdout","text":"running 12 tests\n"}
{"kind":"exit","protocol":1,"exitCode":0,"durationMs":841,"cancelled":false,"stdoutTail":"…","stderrTail":""}
{"kind":"denied","protocol":1,"reason":"the command is empty"}
```

- `start` 在进程启动**之前**发出：从没收到它的客户端就知道什么都没跑。什么都没跑时
  `exitCode` 为 `-1`；原因（如果有）搭在 `terminal/end` 事件上——这一帧只报数字。
- `output` 一帧只装一条流（`stdout` 或 `stderr`），按完整的 UTF-8 字符切。子进程按
  控制台自己的代码页写出的字节（中文 Windows 上是 GBK——`ping`、`ipconfig` 就是那样写
  的）在 runner 里先解码再进帧，所以 `text` 是 UTF-8，客户端不需要任何代码页表；两条
  尾巴走的是同一套解码。每条流最多回传 **1 MiB**（`TERMINAL_STREAM_BUDGET`）；超过之后
  字节被丢掉，改为每条流发一条说明。
- `exit` 结束这次运行：退出码、耗时、是否被取消，以及两条流各自的末 **4 KiB**
  （`TAIL_BYTES`）——给实时输出已经滚掉之后才来的读者。
- `denied` 拒绝一帧并让 socket 继续可用，所以面板能把原因显示在被拒的那条命令旁边。
  空命令、不存在或跑出工作区的 `cwd`、前一条还在跑时的第二条 `run`、以及记不进日志的
  命令，都从这里回来。
- `cancel` 杀掉正在跑的进程树（`crates/exec`）来结束它，并且**不写第三条事件**：
  `terminal/end` 的 `cancelled: true` 就是记录。关掉 socket 以同样方式取消——一个关掉的
  面板不能留下没人看得见的进程。
- **升级前 403**：服务端以 `read-only` 启动时如此。一个工具跑不了命令的会话，不能提供
  一个能跑的面。与 §4.20 同一道切法，且在查会话 id 之前就判，所以 read-only 服务端对
  不存在的 id 也答 `403`。
- 两条事件都由**服务端**追加：进程启动之前写 `terminal/run`（记不下来的命令不跑），
  结束时写 `terminal/end`——socket 已经断了也照写，因为一条没有结尾的命令就是日志上的
  一个洞。载荷：第一条是 `command` 与 `cwd`；第二条是 `command`、`cwd`、`exitCode`、
  `durationMs`、`cancelled`、`stdoutTail`、`stderrTail`，有原因时再加 `message`。
  这就是 `events-v1.md` §4.0.12 列出的那两行；被拒的命令两行都不写。
- **不逐命令审批，也没有超时。** 键盘前的那个人正是审批提示要保护的对象，所以让他批准
  自己的按键什么都买不到；`cancel` 帧或关掉 socket 是一条运行提前结束的方式。沙箱
  enforcer 装在每一条子进程上，这让这个面比它旁边的 `shell` 工具**更严**，不是更松。
  见 `docs/decisions/14-adr-terminal.md` §5。

---
---

### 4.24 `GET /api/workspace/workbenches.ts`

本进程能让会话跑在哪些能力包下。与 §4.12 一样是进程级的：不带会话 id，答案也不依赖
任何会话。

```json
{
  "workbenches": [
    {
      "slug": "general",
      "name": "通用",
      "description": "不预设行业的助手。答问题、查资料、读代码、改文件都行，右栏按需打开。",
      "emoji": "🧭",
      "dock": "none",
      "tabs": ["files", "terminal"],
      "tools": ["*"],
      "deny": [],
      "skills": [],
      "experts": [],
      "builtin": true,
      "path": "workbenches/general/WORKBENCH.md"
    }
  ],
  "approvals": ["never", "web", "always"],
  "defaultApprove": "web"
}
```

- 一个包一条，顺序就是选择器该展示的顺序：先是内置四个（`general`、`chat`、
  `coding`、`writing`），再是扫描根加进来的。扫描根**按 slug 覆盖**：用户自己写的
  `coding` 替换内置那个，而不会把 `general` 弄丢。
- `dock` 是这个工作台默认打开的面板（`none`、`files`、`terminal`、`manuscript`）；
  `tabs` 是它的停靠面允许展示的集合，除了 `dock` 为 `none` 的情形，它一定包含
  `dock`。两者都是给前端的声明，不是权限。
- `tools` 与 `deny` 是包**要求的**，不是生效集合。生效集合是本构建注册了的工具，
  先按 `tools` 收窄、再按 `deny` 减；包点名了一个本构建没有的工具时，这一轮直接
  失败，而不是安静地少给几个（`docs/decisions/15-workbenches.md` §4）。
- `model` 只在包点名了模型时出现。`skills` 与 `experts` 是声明的 slug：本构建解析
  并上报它们，但还没有按它们裁剪技能名册或专家名册。
- 提示词正文**不在**这个答案里。它是系统提示词，每轮组装，并且已经（裁剪到 128 KiB）
  记在 `session/start.system` 里。目录是给选择器用的；多一个读提示词的地方就是多
  一处真相。
- `workbenches: []` 意味着本服务器不提供任何包，并拒绝每一个具名 slug。这是给
  「忘了接线的调用方」的 fail-closed 默认值，不是一个可以渲染的空名册。
- `approvals` 列出创建请求可以点名的审批模式，按从窄到宽排列。空表示本进程没有开放
  这个选择；此时客户端必须省略 `approve`，而不是发明一个模式。这个列表由启动时的
  `--approve` 上限派生，所以它可能包含 `never` 与 `web`，但不会给一个没带该参数的
  进程凭空加上 `always`。
- `defaultApprove` 是创建请求不点名时使用的模式。进程没有记录时它缺席；读者不得
  用某个模式替代。
- 其他方法一律 `405 method_not_allowed`。

### 4.25 `POST /api/sessions/{id}/workbench`

换**下一轮**要跑的能力包。正在跑的那一轮保留它起步时拿到的工具与提示词。

请求头：`Idempotency-Key` 必填，规则同 §4.6。

```json
{"workbench":"writing"}
```

`201` 回答追加的那条 `workbench/switch` 的 seq：

```json
{"sessionId":"s_01jya7c9q3r5t7v9w1x3y5z7ab","workbench":"writing","from":"general","seq":18}
```

- 事件在响应**之前**追加，形如 `{"workbench":…,"from":…,"idempotencyKey":…}`，
  所以答复之后立刻崩溃，这次切换也还在。
- `from` 是这一行之前生效的包，日志没记录过时是 `null`。它是给读者看的数据：投影
  只折 `workbench`，因为存了 `from` 就得决定保留哪一行的 `from`。
- 同一个 `Idempotency-Key` 重放是 `200`，body 与原来的 `seq` 都一样；事件只追加
  一次。
- `409 conflict`——有一轮在跑（带 `details: {"workbench":…,"turn":…}`），或者会话
  已经结束。在一轮 running 时切换，等于让注册表与提示词在这一轮中途换掉。
- `422 unprocessable_entity`——`workbench` 为空或只有空白。
- `400 bad_request`——未知 slug，带 `details: {"workbench":…,"known":[…]}`。日志
  不得声称一个没有任何代码能兑现的包，与 §4.3 对 `profile` 的规则相同。
- `428 precondition_required`——缺 `Idempotency-Key`；未知会话是 `404`。
- 历史不被重写：先前的轮次保留它们当时跑的包，下一轮从新包重建注册表与系统
  提示词。在 `h-agent web` 里，常驻 host 按会话**且按 slug** 缓存，所以一次切换会
  丢掉旧 host（连带关掉它的 MCP 与插件子进程），而不是继续端出旧工具集。
- 包只减工具，从不授权。沙箱与审批只通过权限路由（§4.90）移动，那条路由会把两个旋钮一起写。

### 4.25.1 `/api/workbenches` — 智能体定义

工作台包就是一份智能体定义：提示词、工具允许/拒绝、技能、专家、MCP 范围与可选的模型覆盖。§4.24 的目录是会话选择器需要的只读视图；这四条路由是编辑器。

- `GET /api/workbenches` 回答 `{"workbenches":[…]}`，不含提示词正文。
- `GET /api/workbenches/{slug}` 回答一份 `WorkbenchDetail`，含 `prompt`。
- `POST /api/workbenches` 写 `<root>/<slug>/WORKBENCH.md`，回答 `201` 与同一份详情。`PUT /api/workbenches/{slug}` 替换它；正文 slug 必须为空或等于 URL slug（否则 `422`）。`DELETE /api/workbenches/{slug}` 删除自定义包，回答 `200` 与 `{name, enabled:false, message}`。
- 正文是 `WorkbenchDraft`：`slug/name/description/emoji/dock/tabs/tools/deny/mcp/search/core/skills/experts/model/prompt`。`tools` 必填且非空；`model` 为 `""` 表示跟随进程；`mcp` 为空/`["*"]` 表示全部服务器，或收窄为名字列表。
- 保存先解析生成后的文档，通过后才把临时文件改名，所以坏草稿不会破坏旧定义。slug 不可改名；要换身份就克隆。内置包没有文件，不能删除。
- 模式级插件配置走 `GET /api/workbenches/{slug}/plugins` 与 `PUT /api/workbenches/{slug}/plugins`：读取返回 `WorkbenchPluginsConfig{slug,path,plugins}`（每项含 id、安装状态、版本、声明/生效权限、config、env），保存接收 `WorkbenchPluginsDraft{plugins:[{id,config,env,permissions}]}`；空条目会被丢弃，全部为空时删除该模式的 `plugins.json`，保存成功推进能力纪元，下一轮对话生效。
- 保存或删除成功后重扫本进程的包集合并推进能力纪元，下一轮对话（以及下一次建会话）即可生效，不必重启宿主。`WorkbenchDetail.pluginDetails` 会把每个组合插件对照插件目录解析：`source` 为 `builtin`/`process`/`market`/`ui`/`missing`，`status` 为 `ready`/`missing`；外部插件还带 `version`、`permissions` 与 `ui`。
- 没有接编辑器的进程（库嵌入方）回答 `501`，未知自定义包 `404`，解析器拒绝的草稿 `422`。

### 4.25.2 `/api/plugins` — 插件目录与重扫

一个插件是一份能力包：stdio 工具运行时（`plugin.json`）、可选的沙箱界面面板（通过 `contributes.ui` 声明，资源在 `ui/`）以及可选的提示词段。模式在 `WORKBENCH.md` 的 `plugins:` 里组合它们；内置预设 id 与已安装外部插件名共用同一命名空间。

- `GET /api/plugins` 回答 `PluginCatalog`：`{plugins:[{id,name,source,status,enabled,description,version,tools,permissions,ui,client,path}],errors?,notes?}`。`source` 为 `builtin`/`process`/`market`/`ui`。`process`/`market` 的 `enabled` 表示是否在 `config.json` 的 `plugins.enabled` 中；内置与纯界面条目恒为 `true`（没有全局进程开关）。`ui` 存在时为 `{entry,title?,revision?}`：`revision` 是面板目录内文件的不透明指纹，每次读取目录都会重算，资产变化时随之变化。`client` 存在时为 `{entry,css?,revision?}`，对 `client/` 目录使用同样的指纹；Web 运行时在 `entry`、`css` 或 `revision` 变化时先卸载上一代模块与样式，再用带 `?v=<revision>` 的 URL 加载新模块和 CSS。没有 `revision` 的旧 v1 清单仍可加载，回退使用插件版本。宿主侧插件调用缓存也按安装修订作键：同名原位更新后，下一次 `/call` 或路由请求会停掉旧子进程并启动新代。发现过程不启动插件进程；与内置 id 同名的外部包会记入 `errors`，不覆盖内置插件。目录不携带提示词正文。设置页的插件面板打开期间会以低频轮询目录，`ui.revision` 变化时原地重载 iframe；面板资产以 `Cache-Control: no-store` 和沙箱 CSP 提供；原生客户端资产同样是 `no-store`，且服务端会给相对模块 import 补上客户端目录修订，使 ESM 模块图一起换代。
- `POST /api/plugins/reload`（与其他 POST 路由同一 Origin 校验）重扫工作台根、推进能力纪元，并返回带 `notes` 的新目录。下一轮对话会重建运行时宿主、重做插件发现与握手，无需重启进程。
- `POST /api/plugins/{name}/enable` 与 `/disable`（同一 Origin 校验）在共享配置锁下改写 `config.json` 的 `plugins.enabled`，校验结果、保留无关字段并推进能力纪元。回答 `MutationReply`（`{name,enabled,message}`），不会同步启停进程。内置模块（`422`）、纯界面插件（`422`）与未知插件名（`404`）会被拒绝；模式 `plugins:` 显式引用的插件仍按模式加载，不受全局开关强制禁用。带原生宿主页面 UI 模块（目录中 `client`，来自 `contributes.client`）的插件启用时必须显式高信任确认：`POST /enable` 请求体为 `{trustNativeUi: true}`（其他插件可省略请求体），否则回答 `422` 并说明原生 UI 运行在宿主页面 realm、不受 iframe 沙箱隔离；停用不需要该标记。
- `POST /api/plugins/{name}/remove`（同一 Origin 校验）卸载一个 `process` 或 `market` 插件包，回答 `MutationReply`（`{name,enabled:false,message}`）。`process` 包仅当目录解析为插件根下的普通直接子目录时才会删除；`market` 包通过市集命令删除，被改过或含记录外文件的包仍会拒绝卸载（`409`）。删除时丢弃缓存的插件宿主、从 `plugins.enabled` 清掉名字、重扫包集合并推进能力纪元，下一轮对话不再看到该插件。内置模块（`422`）、纯界面插件（`422`）、未知插件名（`404`）与带路径分隔符的名字（`422`）会被拒绝。随插件一起导入的技能、专家与 MCP 服务器保存在各自的存储中，卸载插件不会删除它们。
- `POST /api/plugins/import`（同一 Origin 校验，JSON 体 `{path, name?, force?, dryRun?, trustNativeUi?}`）运行与 `h-agent plugin import` 相同的导入器（路径可为插件目录、本地 `.tar`/`.tar.gz`/`.tgz` 归档，或远程 npm/git/tarball URL 规格；远程规格在导入时下载并校验），回答 `PluginImportReply`（`{name,version,description,pluginDir,dryRun,partial,nativeUi,permissions,files,filesTruncated,prompts,promptsTruncated,skills,experts,mcpServers,warnings,skipped,compatibility}`）。`permissions` 列出写入暂存插件清单的规范化权限声明（例如 `read_prompt`、`filesystem`、`network`），供客户端在真实导入前展示。`files` 为将复制进插件目录的包内文件排序清单（不含 `.git`，最多 500 项；触发上限时 `filesTruncated` 为 `true`）。`prompts` 为提示词资产的有界预览（`{kind,name,source,text,truncated}`，`kind` 取 `context`/`skill`/`command`/`expert`，`source` 为包内相对路径或 `generated`，最多 12 项、每项最多 4000 字符）；任一预览被截断或省略时 `promptsTruncated` 为 `true`。`nativeUi` 表示包是否贡献原生同源 UI 模块（`contributes.client`，含 DSH 客户端 bundle 生成的适配器）：这类模块运行在宿主页面内、拥有与内置界面相同特权，不在 iframe 沙箱里；真实导入若为 `nativeUi` 且未带 `trustNativeUi: true` 会被拒绝（`422`），`dryRun: true` 可在不写入、不要求信任的情况下先报告 `nativeUi`，让客户端先做显式确认。`compatibility` 为 `{level,evidence,gaps,versionSource,partial}`：`level` 取 `native`/`declarative`/`compatible`/`subset`/`reference`；`evidence` 列出命中的布局、清单与运行时标记；`gaps` 列出未迁移或只支持子集的能力（例如 DSH/Cordis 运行时子集中未知服务只做惰性代理降级，或混合包里声明式部分原生导入而运行时部分仍是子集）；`versionSource` 指出版本来自哪个清单（没有声明时为默认值）。`dryRun: true` 不写任何文件，用于安装前检查包；真实导入会重扫包集合、丢弃同名插件的旧宿主缓存并推进能力纪元。未带 `force` 覆盖已有包时回答 `409`；空路径回答 `422`。
- `POST /api/plugins/{name}/update`（同一 Origin 校验，可选 JSON 体 `{trustNativeUi?}`）用 `force: true` 从 `.h-agent-import.json` 记录的源码目录、归档或远程规格重新导入已导入的 `process` 包，丢弃旧宿主缓存、重扫包集合并推进能力纪元，回答 `PluginUpdateReply`（`{name,version,description,partial,nativeUi,warnings,compatibility}`）。更新到带原生 UI 的包需要与导入、启用相同的 `trustNativeUi: true` 高信任确认。没有导入记录的包——手写包、市集包与内置模块——会被拒绝（`422`）；未知插件名回答 `404`。
- `POST /api/plugins/{name}/call`（同一 Origin 校验）替插件自己的界面面板调用该进程插件的一个工具：请求体 `{tool,arguments}`，回答 `{output,isError}`（即插件 `tools/call` 的原始结果）。仅 `process`/`market` 插件可调用；内置模块、纯界面插件（`422`）与未知插件名（`404`）会被拒绝。控制层在插件安装目录修订不变时按插件名复用宿主并注入 `plugin-data/<name>` 数据目录，首次调用才启动子进程，原位更新后下一次调用切换到新代；工具自身报错保留为 `isError:true`，启动或传输失败按 `500` 返回。设置页的插件面板通过受限 `postMessage` 桥转发这个路由，iframe 只允许调用自己所属的插件。
- Web 宿主每轮构建前还会比较能力文件指纹（模式文件、插件清单与资源、界面面板、技能文件），所以创造模式直接用文件工具写下的改动下一轮自动生效，无需点击重扫。
- 模式里点名一个插件即启用它，缺失或加载失败会拒绝构建（`requires plugin "<name>"`）。插件工具以 `<plugin>.<tool>` 注册并并入显式工具白名单，`deny` 仍然最后减。
- 没有接管理控制的进程回答 `501`。

### 4.26 `POST /api/sessions/{id}/fork`

把父日志复制到一个新会话，切点必须落在已完成回合的边界上。父日志不被修改；
子日志是真实、可重放的日志，它的 `session/start` 记录 `forkedFrom`、`forkedAtSeq`
和 `forkedAt`。

```json
{"atSeq":35}
```

`atSeq` 可选，默认 `0`：在最后一个已完成回合之后切。`201` 返回新会话摘要和它的
最后 seq，形状与 `POST /api/sessions` 相同：

```json
{"session":{"id":"8b771c84321f284a713839f8a85a33f3","lastSeq":35,"turns":2,"status":"idle","workspace":"…","model":"…"},"lastSeq":35}
```

- 切点必须正好是 `turn/end` 的 seq（或 `0`）；日志里没有这个 seq 时返回
  `400 bad_request "session: fork point is not a seq in the parent log"`，
  切点落在回合内部时返回 `400 "session: fork point falls inside a turn"`。
- 父日志不存在时 `404`；父日志没有已完成回合时 `400`
  （`session: fork needs a completed turn to cut at`）。
- 没有 `Idempotency-Key`：这条路由每次调用都会生成新的子会话 id。重试一次按钮
  就会创建第二个子会话；界面在 fork 进行中会禁用按钮。
- `prepare_post` 仍然生效：回环 `Origin` 必须与服务端口一致，JSON 请求体必须是
  `application/json`。

### 4.27 `POST /api/sessions/{id}/command`

记录界面接受的一条斜杠命令，写成 `command/run`（events-v1 §4.0.16）。它不是
`/messages`：命令是操作者的动作，从不进入模型。

```json
{"command": "/goal ship the login fix"}
```

`201`，内容 `{sessionId, command, seq}`。这个构建不认识的命令是 `422`——这条路由
存的是词汇表，不是任意文本，所以客户端不能想往日志里写什么就写什么。需要
`Idempotency-Key`（缺了 428）；同一个键重放答 `200`，内容取自它已经写过的那一行。

### 4.28 `POST /api/sessions/{id}/rename`

给会话一个操作者选的名字，写成 `session/renamed`（events-v1 §4.0.18）。标题是从日志
**派生**的（§3.4），所以改名不能编辑那条给会话命名的记录；它追加一条，折叠时取最后
一条。

```json
{"title": "把登录页的报错改成中文"}
```

`201`，内容 `{sessionId, title, seq}`，其中 `title` 是**折叠之后的样子**——服务端裁剪
到 60 个字符——所以发了 200 个字符的客户端能知道留下的 60 个是哪 60 个。空标题或纯
空白是 `422`，且一行都不追加。需要 `Idempotency-Key`；重放答 `200`，内容是第一次
记下的那个标题。

改名是标签，不是回合：回合运行中可以改，会话结束之后也可以改，因为这两件事都不是
它描述的对象。

### 4.28.1 `POST /api/sessions/{id}/title`

按迄今全部人类提示词（加最近的助手回答）让模型重新生成会话标题，写成一条 revision 更高的
`session/titled`（events-v1 §4.0.28）。请求体为空或 `{}`；响应 `200`，内容
`{sessionId, title, seq}`。操作者改过名的会话返回 `409 conflict`（改名永远压过生成的标题，
没有可重新生成的）；没有任何人类提示词的会话同样返回 `409 conflict`；provider 或日志失败
返回 `502`。这个路由不追加 `approval/decision`，也不需要 `Idempotency-Key`。

### 4.29 `POST /api/sessions/{id}/archive`

声明这个会话不再开始新工作，写成 `session/archived`（events-v1 §4.0）。

```json
{"reason": "moved to the new branch"}
```

`reason` 可选；为空时整个成员都不写。追加了记录是 `201`，内容
`{sessionId, archived, seq}`；会话**已经**归档过则是 `200`，形状相同——再写一条只会
让折叠为同一个答案多做一次功。

归档是声明，不是生命周期事件：会话仍然可读、**仍然出现在 `GET /api/sessions` 里**并
带 `archived: true`，正在跑的回合保留它的审批与取消令牌。停止回合是 `/cancel`，
另一个动词，另一条记录。

### 4.30 `POST /api/sessions/{id}/delete`

把会话日志从磁盘上移除。这是唯一一条破坏性路由，而它刻意做得很窄：

- **只删日志，别的不动。** 附件正文存在 `<dataDir>/blobs/<随机名>`，不归任何会话
  所有；名字是随机的而不是内容哈希，所以两个会话可能各有一份内容相同的正文。删一个
  会话的 blob 需要一份引用计数，这棵树没有维护。
- **不级联子会话。** 唯一的父子链接是子会话 `session/start` 里的 `parent` 成员；
  子会话有自己的日志，是一个独立的会话。
- **日志不存在是 `404`**，不是静默成功：对一个从来没存在过的 id 答 `200`，等于教会
  客户端它的拼写错误奏效了。

`200`，内容 `{sessionId, deleted: true}`。这里不清任何索引——这个 crate 不依赖
`h-agent-store`，列表路由直接折叠它在磁盘上找到的日志。自己维护索引的调用方要自己重建。

### 4.31 `GET /api/delivery/schedules.ts`

这台机器上的定时任务，以及每条规则算出的下一次触发时刻。它从 `<dataDir>/schedule/`
读——**单数**，与 `h-agent schedule` 写的那个目录一致；写成复数会去读一个没人写的
目录，返回一个看着完全合理的空列表。

```json
{
  "tasks": [
    {
      "id": "t_01jya7c9q3r5t7v9w1x3y5z7",
      "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
      "prompt": "check the overnight logs",
      "target": "s_01jya7c9q3r5t7v9w1x3y5z7",
      "createdMs": 1794700000000,
      "startMs": 1794700000000,
      "lastRunMs": null,
      "runs": 0,
      "nextMs": 1794787200000,
      "paused": false,
      "runRequestedMs": null
    }
  ],
  "path": "…/schedule/tasks.json",
  "diagnostics": []
}
```

- `target` 是触发时要继续的会话；`null` 表示每次开一个新会话，与
  `h-agent schedule add` 不带 `--target` 时的区别相同。
- `nextMs` 为 `null` 表示这条规则没有下一次。这是规则的事实，不是错误；
  `diagnostics` 会带一句点名这条任务的话，免得这一行被误读成“还没到时间”。
- `diagnostics` 也装着这个构建解析不了的行，所以一条坏记录是看得见的，而不是悄悄缺席。
- 读不创建任何东西：注册表不存在时是 `{"tasks":[], …}` 配 `200`，不是打开一个文件准备追加。
- `paused` 是操作者的暂停位；暂停的任务会被 tick 跳过，直到恢复。`runRequestedMs`
  是已排队的手工运行，没有排队时为 `null`。
- 没有**开启回合**的路由：一个会开启回合的 GET 是没人要求的调度器。`POST …/run`
  只排队，触发仍归 `h-agent schedule run` 或外部定时器。

### 4.32 `GET /api/memory`

某一个作用域下活着的记忆条目，折叠自 `<dataDir>/memory/memory.jsonl`——一份独立的
只追加存储，因为记忆是**跨会话**的，不能住在任何一份会话日志里（会话日志随会话一起
删除，而记忆必须活得比它久）。

查询参数：`scope`（`global`、`project` 或 `session`，**默认 `global`**），以及 `workspace`
（`scope=project` 时填工作区；`scope=session` 时填会话 id，留空返回 `422`）。刻意没有
「全部」作用域：一条不带任何限定的查询没有诚实答案，而猜一个会显示别人的工作区。

```json
{"entries": [{"v": 1, "seq": 8, "id": "…", "ts": 1794787200000, "scope": "project", "workspace": "E:/work/alpha", "text": "…", "sourceSession": "20261213-090000-abcd", "confidence": 80}], "path": "…/memory/memory.jsonl"}
```

条目按 `seq` 排序，不按 `ts`。被忘记的 id 不出现。工作区比较是归一化的（Windows 的
扩展长度前缀与末尾分隔符指向同一个目录），所以同一个项目不会裂成两个。

条目还可能带 `sourceSession`（第一次写下它所在的会话）与 `confidence`（`0`–`100` 的
整数，写入者自己的确定程度）。两者都可选；缺失就是来源未知，绝不推断一个值。重复写入
同一事实时保留第一个写入者的来源，不覆盖它。

条目还可能带 `kind`：`"todo"` 表示明确留下、要由后续会话接手的未完成事项；普通事实省略
该字段（缺省即 `fact`）。它由模型工具、自动提取与 `POST /api/memory` 写入，`GET /api/memory`
与 `GET /api/memory/history` 原样返回；重复写入同一活条目时保留第一个写入者的 `kind`。

条目还可能带 `supersedes`：它替换掉的旧条目 id。比较键相同、或旧键包含新键的写入是一次
upsert，不追加任何行。新文本更具体、是高重叠的近义改写、或同一句话只换了一个值时，按
冲突处理：路由先追加带 `supersedes` 的新条目，再追加一行 forget 旧 id。这是词法比较，
不是 embedding 模型；没有共享词的两个事实仍然各自保留。

带 `ttlSeconds` 写入的条目还带 `expiresAt`（Unix 毫秒）。`expiresAt <= 当前时间` 后该条目
不再算活条目：`GET /api/memory` 不返回它，模型侧 `recall` 与系统提示也不注入它，`forget`
对它返回 `404`；历史审查视图把它列为 `expired` 并带 `expiredAt`。原行仍留在盘上以便解释，
但同一段文本在过期后可以重新记住并得到新 id。

### 4.33 `POST /api/memory`

追加一条。`text` 是空白、`scope=project` 却没有 `workspace`、或 `scope=session` 却没有
会话 id，都是 `422`；这些情况下**一个字节都不写**，所以被拒绝的请求不会在日志里留下证据。

```json
{"scope": "project", "workspace": "E:/work/alpha", "text": "先读 AGENTS.md 再改文件", "sourceSession": "20261213-090000-abcd", "confidence": 80}
```

`sourceSession` 与 `confidence` 可选；`confidence` 超出 `0`–`100` 是 `422`，且不写任何行。
可选的 `kind` 取 `fact`（默认）或 `todo`，其他值也是 `422`，且不写任何行。
落盘的行原样回显调用方给出的来源字段。可选的 `ttlSeconds`（`1`–`31536000`）会在写入时
换算成 `expiresAt`（`ts + ttlSeconds * 1000`）；`0`、超过一年或溢出都是 `422`，且不写
任何行。TTL 只对这一次真正落盘的新行生效：重复写入已有活条目时仍返回原行与原 `expiresAt`。

`201`，内容是落盘后的那一行（含分配到的 `seq`）。同一个 scope 与 workspace 里重复写入
仍然活着的同一段文本是一次 upsert：`201` 返回已有的行，**不会追加第二行**。`forget`
之后同一段文本可以重新记住，并得到新的 id 与 `seq`。忘记是另一条路由，它追加自己的一行；
这里什么都不重写已有的行。冲突会写两行（新条目，然后 forget 旧条目），返回的行用
`supersedes` 点名被替换的旧 id。

### 4.34 `POST /api/memory/forget`

追加 `{"forget": "<entry id>"}`。条目从折叠里消失；**记下它的那一行仍然在**，因为
重写整个文件会让一次崩溃吃掉全部记忆，也会让「第 N 行是什么」永远说不清。

```json
{"id": "4fdeef9b8dae37fb0106e60598029c4b"}
```

追加成功是 `200`。id 不在活着的集合里是 `404`——忘一件不存在的事是调用方的错误，不是
一个值得藏起来的空操作；已经过期的条目同样返回 `404`。

### 4.35 `POST /api/memory/compact`

折叠一个作用域里的活条目，为每一条与其他条目重复的记忆追加一行 `forget`。它**不重写
任何一行**：原来的行还在，只是折叠不再返回它们。

请求：`{"scope": "global", "workspace": "", "dryRun": false}`。这里的 `scope` 是必填的
（读路由默认 `global`），因为一次没有作用域的写没有诚实的目标。`scope=project` 时必须
给 `workspace`，缺了是 `422`，且**什么都不写**。`dryRun` 默认 `false`；为 `true` 时只
返回计划，文件一个字节都不改。

```json
{"dryRun": false, "considered": 3, "kept": 2, "forgotten": [{"id": "old", "seq": 1, "text": "…", "keptId": "new", "keptSeq": 2, "keptText": "…"}], "path": "…/memory/memory.jsonl"}
```

最新的活条目胜出；但如果新条目只是旧条目的短版本，则保留更详细的旧条目，退掉这条更短的
新条目。不同作用域或不同工作区的条目永远不互相比较。`considered` 是作用域里的活条目数，
`kept` 是整理后剩下的条数；`forgotten` 按 `seq` 排序。成功整理过一遍之后再跑一次，不会
再找到重复，也不会追加任何行。

### 4.36 `GET /api/sessions/{id}/todos`

这个会话正在走的计划，从它自己的日志里折出来。`todo_write` 是**无状态的**：它
自己不写任何东西，完整列表在调用的参数里，每次调用替换上一次。所以**最新一次带可读
列表的调用就是计划**，而日志是它唯一存在的地方——放在进程内存里的计划，是一次重启就
会丢掉的计划。

从没调用过 `todo_write` 的会话：

```json
{"todos": [], "updatedAtSeq": 0}
```

这是一句事实，不是 `404`。只有日志不存在才是 `404`；读不出来是 `500`，
永远不是空列表。

有计划的会话：

```json
{"todos": [{"text": "read the log", "status": "completed"}, {"text": "write the route", "status": "in_progress"}], "updatedAtSeq": 12}
```

- `status` 取 `pending`、`in_progress`、`completed` 之一。
- `updatedAtSeq` 是这份列表来自的那条 `tool/call` 的 `seq`，客户端不必比
  对文本就能分辨两份计划。它是**序号**不是时间戳：`ts` 是墙钟，它不排序任何东西。
- **最新一次可读的调用胜出**，而被工具拒绝的调用跳过。被拒的调用同样会写一条
  `tool/result`，其中 `ok: false`；它的参数是*被拒绝的那个请求*，把
  它当成当前计划，等于声称 agent 正在走一条它从未接受的步骤。反过来，一条根本没有
  result 的调用**不**跳过：它没有被拒绝，它就是此刻正在写下的计划。
- 不是 `{text, status}` 且状态未知的条目被丢掉而不是猜。所有条目都读不懂的调用，
  当作没有列表。
- 部分损坏的日志照样答 `200`：撕坏的一行、不认识的类型都是被跳过的数据
  （events-v1 法则 2）。而一条 `v` 本版本读不懂的记录会让整份文件被拒绝，答
  `500 log_read_failed`。

### 4.37 `GET /api/sessions/{id}/activity`

会话日志里的每一个工具调用，以及日志给出的结论。`tool/call` 与 `tool/result`
按 `callId` 配对；正是这一对让一次调用的结果可知，配不上的调用保持原样。

```json
{"calls": [{"callId": "call_01", "tool": "fs.read", "state": "ok", "turn": 3, "seq": 42}]}
```

- `state` 只有三种取值：`ok`（result 里 `ok: true`）、
  `error`（result 里 `ok: false`，或者这条 result 本版本读不懂）、
  `running`（**没有配对的 result**）。
- 所以 `running` 的意思是*日志没有结论*。它同时覆盖「还在跑」和「进程死在半路」。
  把这两种情况里的任何一种报成成功，都是日志没做过的断言；需要确定性的调用方必须把
  `running` 当成未知，而不是当成没事。
- `turn` 是这次调用所属的轮次（记录不带 turn 时是 0），`seq` 是那条
  `tool/call` 自己的序号——也是排序键。
- 查询参数：`limit`（默认 **100**，上限 **500**）。非正数或非数字是
  `400 bad_request`，而不是悄悄退回默认值。
- 按 `seq` **降序**排列：最新的在前。截断发生在排序之后，所以 `?limit=10` 永远是
  最新的十次调用。
- 没有耗时成员：`tool/result` 里没有计时，在这里编一个数字，会和真正测出来的
  那个无法区分。
- 配不上任何 `tool/call` 的 `tool/result` 被忽略，而不是被变成一次调用：
  result 说的是「某件事」的结论，凭空造出那件事，比少一行更糟。
### 4.38 `GET /api/search`

在这台机器的**每一条**会话日志里，找提到某个子串的消息。

```
GET /api/search?q=login
GET /api/search?q=login&limit=50
```

```json
{
  "query": "登录",
  "sessions": 12,
  "truncated": false,
  "hits": [
    { "sessionId": "s_…", "title": "把登录页的报错改成中文", "seq": 42,
      "type": "user/message", "snippet": "…把登录页的报错改成中文…", "turn": 1 }
  ]
}
```

- 只搜 `user/message` 与 `assistant/message` 两类记录，文本就是那条记录的 `text` 载荷成员。
  其余类型这条路由一概不看，而未知类型永远不是错误（events-v1 §2）。
- `q` 大小写不敏感地匹配。`q` 缺失或全是空白时是 `400 bad_request`：空查询会匹配每一条日志里
  的每一条消息，那不是人往搜索框里敲的东西——回答它只是绕远路说「你要的是全部」。与 §4.22 同一条规则。
- `sessions` 是**真的读过**多少条会话日志，不是这台机器上有多少条。没有它，`hits: []` 就分不清
  「扫过了但没有」和「我没去看」。
- `truncated` 在触到 `limit` 时为 `true`。`hits: []` 配 `truncated: true` 的意思是**还没找到**，
  不是**不存在**。
- `limit` 默认 20，取值被夹到 1..=100。
- `seq` 是这条记录在它自己那条日志里的序号，客户端据此用 `GET /api/sessions/{id}/events` 把上下文读回来。
- `snippet` 是命中文本前后各约 40 个字符，按字符边界截断，截断处写 `…`；空白被压平，好让一条命中
  渲染成一行。`title` 是折叠出来的会话标题（§4.2），空串表示日志里没有名字——客户端这时退回显示
  `sessionId`，不自己编一个标签。
- 排序是**时间，不是相关度**：新会话在前（会话日志只追加，所以文件的修改时间就是它最后一条记录的时刻），
  同一条会话内部按 `seq` 顺序。相关度需要一个读者无法拿日志核对的打分函数；`seq` 指向的是真实的一行。
- 读不了的会话日志是被报告，而不是致命的：`diagnostics` 里每个读不了的文件一行，其余会话照常出结果。
  记录带**未知版本**的日志会按那个版本被拒绝并同样报告——这份构建不去猜它不认识的格式。只有**每一条**
  日志都失败时答案才是 `500 log_read_failed`：那时的空列表会对着没人读过的日志宣称「没有这条消息」。
- 只读。它不追加事件、不建目录、不建索引、不起进程，所以在一个全新的空数据目录上照样能答——那个答案是
  `hits: []` 配 `sessions: 0`。
- 它不是去掉会话 id 的 §4.22：§4.22 搜的是一条会话工作区里的**文件**，这里搜的是这台机器上每条会话的
  **转录**。两者谁都回答不了对方的问题。

### 4.39 `POST /api/sessions/{id}/goal`

在会话日志末尾记录一个目标，写成 `goal/created`，并返回 `201` 和追加之后 §4.14 会折出的结果。

```json
{"text": "finish the console", "maxRounds": 10}
```

- `text` 必填、非空白、UTF-8，会被 trim；空白是 `422 unprocessable_entity`，
  而正文形状里没有 `text` 是 `400 bad_request`。`maxRounds` 可省，默认
  `h_agent_goal::DEFAULT_MAX_ROUNDS`（10）；`0` 是 `422`，因为一个永远跑不了的
  目标不是预算。
- “是否已有 `active` 目标”的检查和追加在同一把会话锁里。两个并发的 start 因此
  不会各写一条 `goal/created`；第二个返回 `409 conflict`，句子是
  `this session already pursues an active goal`。
- 响应是日志折出来的结果，不是拿请求拼出来的视图。`goal.id` 是追加事件里带的
  id；新目标的 `status` 是 `active`，`rounds` 是 `0`，`nextRound` 是 `2`。
- 它只记录目标，**不开启回合**。下一轮仍来自操作者的消息或 CLI 的 goal 循环，
  所以浏览器不会因为保存一张表单就花掉模型额度。
- 未知会话是 `404 not_found`；日志读不了是 `500 log_read_failed`；追加失败是
  `500 internal`。`405 method_not_allowed` 的 `Allow` 是 `GET, POST`。

### 4.40 `POST /api/sessions/{id}/goal/end`

结束当前目标，写成 `goal/ended`，并返回 `200` 和追加之后折出的结果。目标不再是
active，也不带 `nextRound`。

```json
{"reason": "blocked", "note": "waiting on a token"}
```

- `reason` 只能是 `complete`、`blocked`、`cancelled`。`exhausted` 是回合循环自己
  的预算决定，这里用 `422` 拒绝：操作者不能替循环花掉它没花的预算。
- `note` 可选；会被 trim，全空白视作省略，超过服务端文本上限是 `400 bad_request`。
- 没有 active 目标是 `409 conflict`（`this session has no active goal to end`）；
  第二次 end 因此会被拒绝，而不是追加一条重复记录。
- 未知会话是 `404 not_found`；读失败是 `500 log_read_failed`，追加失败是
  `500 internal`。`405 method_not_allowed` 的 `Allow` 是 `POST`。

### 4.41 `POST /api/delivery/schedules.ts`

新增一条任务，返回 `201` 和写入后 §4.31 会给出的完整报告。

```json
{"rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "check the overnight logs", "target": "s_…", "startMs": 1794700000000}
```

- `rule` 与 `prompt` 必填且会被 trim。`startMs` 是 epoch 毫秒的 DTSTART；省略
  表示“现在，按分钟向下取整”，也就是 CLI 不带 `--start` 时的锚点。`target`
  省略或空白表示每次触发开一个新会话。
- 规则在碰注册表**之前**先解析。引擎跑不了的规则、空白的 `rule`/`prompt`、负的
  `startMs` 都是 `422 unprocessable_entity`，并且不会留下 `tasks.json`。
- 注册表拒绝写入时，注册表自己说冲突是 `409 conflict`；读写失败是
  `500 internal`。两者都不会被报告成空列表。
- 它只写注册表，不触发任务。触发仍归 `h-agent schedule run` 或外部定时器。

### 4.42 `DELETE /api/schedules/{id}`

按 id 删掉一条任务，返回 `200` 和删除后的报告。未知或空白的 id 是
`404 not_found`：一个过期的标签页不能被告诉它的删除成功了。注册表读写失败是
`500 internal`。`405 method_not_allowed` 的 `Allow` 是 `DELETE, PATCH`。

### 4.43 `GET /api/sessions/{id}/inbox`

一个会话的两条持久输入队列，由它的 `agent/inbox` 行折叠而成，用的就是轮次循环
自己那份折叠。排队的消息已经在日志里；这条路由不启动轮次，也不写任何行。

```json
{"nextTurn": [{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "text": "run the tests again", "source": "web", "at": 1764716000000}], "nextStep": [], "lastSeq": 17, "paused": false}
```

- `nextTurn` 在当前轮结束后作为新提示开一轮；`nextStep` 在下一次模型调用前注入。
  两个数组总是存在。空数组是「没有待处理」这个事实，不是 `404`。
- 一条消息只在被轮次领取之前是**待处理**的。领取之后它就不再出现在这个投影里；
  记录里仍有它产生的 `user/message`。
- `id` 是不透明字符串，是 `POST …/inbox/cancel` 接受的成员，也是
  `POST …/inbox/move` 定位的那一行。`text` 是排进队列时写下的提示原文。
- `source` 说明提示从哪来（`web`、`subagent`、`cli` 等）；`at` 是它进入队列的
  时间，毫秒 Unix 时间戳，取自那一行 `agent/inbox` 的信封。字段出现之前写下的
  旧行**两者都省略**：服务端不猜“user”，也不编一个 1970 的时间。移动消息会
  保留这两个值，重排不改写入队历史。
- `lastSeq` 是这份快照折叠到的会话日志最大序号。它用来排序快照，不是时间戳。
- `paused` 为 `true` 表示两条队列都暂停了。暂停时队列仍然列出全部待处理消息，
  只是回合循环不再领取它们。
- 日志不存在是 `404 not_found`；日志字节或版本读不懂是 `500 log_read_failed`，
  绝不是空队列。

### 4.44 `POST /api/sessions/{id}/inbox/cancel`

按 id 撤掉一条还没被领取的消息。请求正文：

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20"}
```

成功时恰好追加一行 `agent/inbox` splice 删掉那一行，然后返回 `200`：

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "cancelled": true, "seq": 18}
```

- `seq` 是追加行的序号，客户端可以先等流上的这一行，再重读队列。
- 未知或已被领取的 id 是 `404 not_found`，且一行都不追加。这条路由不会把错误的
  id 变成整队清空：删掉调用方没有点名的消息，比拒绝更糟。
- `id` 缺失或为空白是 `422 unprocessable_entity`。非 `POST` 是 `405`，`Allow`
  为 `POST`。
- 折叠与追加在同一把会话写锁下，所以两个并发撤回不会都按同一份 splice 前索引
  去删。

### 4.45 `GET /api/providers/providers.ts`

本进程**启动时**使用的模型线路，加上凭据来源与内置线路目录。它是进程事实，不是
会话事实，而且是一份快照：之后改 `config.json` 不会反映在这里，直到进程重启。

```json
{
  "available": true,
  "provider": "anthropic",
  "account": "work",
  "accountSeparated": true,
  "label": "Claude subscription",
  "model": "claude-sonnet-4",
  "api": "anthropic",
  "endpoint": "api.anthropic.com",
  "auth": "oauth",
  "credential": "token-file",
  "contextWindowTokens": 200000,
  "maxOutputTokens": 8192,
  "fallback": [
    {
      "name": "backup",
      "provider": "openai",
      "model": "gpt-backup",
      "endpoint": "api.openai.com",
      "auth": "api-key",
      "credential": "environment"
    }
  ],
  "lines": [
    {
      "id": "anthropic",
      "label": "Claude subscription",
      "api": "anthropic",
      "endpoint": "api.anthropic.com",
      "auth": "oauth",
      "active": true,
      "accounts": [
        {"id": "", "label": "默认", "active": false},
        {"id": "work", "label": "work", "active": true}
      ]
    }
  ],
  "note": "snapshot from process start; edit config.json and restart to change"
}
```

- `available:false` 表示这个服务器是内嵌启动的，没有 provider 快照。路由仍然回答
  `200`：「我说不出自己的线路」是一个事实，不是一个不存在的路由。此时 `provider`、
  `account`、`label`、`model`、`api`、`endpoint`、`auth`、`credential` 都是空字符串，
  `accountSeparated` 是 `false`，两个数组都是空数组。
- `account` 是当前线路内的当前账号；空字符串是历史默认账号。`accountSeparated:false`
  表示 `oauth.tokenFile` 是显式单文件覆盖，账号共享同一个文件，写路由会拒绝非空账号。
- 每个 `lines[]` 的 `accounts[]` 只列出有可读、非空令牌的账号。`id` 是文件后缀
  （默认账号为空），`label` 只用于显示，`active` 标记本进程启动时使用的账号。发现过程
  绝不返回令牌；记录的 `preset` 属于另一条线路的文件不会被列出。
- `credential` 只说明**在哪里**找到了凭据：`token-file`、`environment`、`missing`，
  或 `inherited`（备用线路复用主线路）。只有令牌里的 `preset` 与当前线路一致时才
  报 `token-file`；空文件、读不出的文件或别的线路留下的令牌都报 `missing`。它绝不
  包含 key、token、令牌路径或环境变量名。
- `endpoint` 只保留 authority。空字符串表示主机由环境或短期令牌决定（GitHub Copilot、
  WorkBuddy）。
- `lines` 是内置订阅线路目录，按目录顺序排列；`active` 标出本进程启动时使用的那条。
  不在目录里的 provider 仍会出现在 `provider`/`label` 中；客户端不得假定每个配置 id
  都有一行目录。
- `fallback` 有序。`auth:"primary"` 表示这条复用主线路凭据；`auth:"api-key"` 表示它
  指名了自己的环境变量，`credential` 说明那个变量当时在不在。变量名不由这条路由发布。
- `contextWindowTokens` 与 `maxOutputTokens` 原样来自 `config.context`；零表示未知 /
  用 provider 默认值。
- 非 `GET` 是 `405`，`Allow` 为 `GET`。答案由 CLI 从 `config.json`、订阅目录和令牌
  文件组装；HTTP crate 不读其中任何一个。

### 4.46 `POST /api/providers/select`

把 `config.json` 切到一条**已经有凭据**的内置线路。凭据检查是路由的一部分：令牌文件
记着另一条 preset 的线路会被拒绝，而不是把旧 bearer 交给新线路。

请求：

```json
{"provider": "glm-coding-plan", "account": "work", "model": "glm-5"}
```

`account` 可以缺省或为空，表示默认账号；非空值必须是 1–32 位 ASCII 字母、数字、`_`
或 `-`。`model` 可以缺省或为空；为空表示保留当前配置的模型。成功时 `200`：

```json
{
  "provider": "glm-coding-plan",
  "account": "work",
  "label": "GLM Coding Plan",
  "model": "glm-5",
  "restartRequired": true,
  "message": "written; restart h-agent web to use this line"
}
```

- `provider` 必须是内置目录里的 id。未知 id 是 `400 bad_request`；自定义 gateway 不能
  通过这条路由切换。
- 这条线路/账号没有凭据，或令牌的 `preset` 指向另一条线路，是 `409 conflict`。消息会
  提示去登录或写 key；消息里没有 token，也没有 key。
- 路由只改 `provider`、`account`、非空时的 `model`、`baseUrl`（清空，让线路自己的端点
  生效）和 `oauth.preset`（并删掉属于旧 preset 的 OAuth 字段）。未知 JSON 成员会保留。
  临时文件用下一个进程同一个 loader 校验，替换前写一份备份。
- 显式 `oauth.tokenFile` 不能与非空账号组合；路由在碰凭据文件之前回答
  `400 bad_request`。
- 请求读取令牌时会再核对一次：`Runtime::access_token` 比较令牌的 `preset` 与当前配置
  的线路，不一致就拒绝。并发的配置/令牌替换因此会失败关闭，而不是把旧 bearer 发到
  新 host。
- `restartRequired` 永远是 `true`：正在跑的客户端是启动时建好的。
- 非 `POST` 是 `405`，`Allow` 为 `POST`；没有正文是 `422`。

### 4.47 `POST /api/providers/key`

为一条 API-key 线路保存 key 并切过去。key 只存在于请求里。

```json
{"provider": "glm-coding-plan-key", "account": "work", "key": "…", "model": "glm-5"}
```

- `account` 可以缺省或为空，表示默认账号。形状规则以及与 `oauth.tokenFile` 的互斥
  与 §4.46 相同。
- 成功时 `200`，形状与 §4.46 相同，包含账号。响应绝不含 key、key 的前缀或令牌路径。
- `provider` 必须是 API-key 线路；OAuth 线路是 `409 conflict`。空 key、超过 16 KiB 的
  key，或含控制字符的 key 是 `400 bad_request`。
- key 带着线路的 `preset` 写进受保护的令牌文件，然后才 patch `config.json`。如果
  token 已写而 config 写失败，错误会说明 key 已保存但 config 没更新。
- 每条内置线路的每个账号有自己的受保护令牌文件。写 key 只更新目标线路/账号；切回会
  复用它已保存的 key 或 token，不需要重新登录。显式 `oauth.tokenFile` 是单文件覆盖，
  不享有按账号分离。
- 非 `POST` 是 `405`，`Allow` 为 `POST`。

### 4.48 `POST /api/providers/oauth`

在后台线程启动浏览器登录，返回可轮询的句柄。请求是
`{"provider": "anthropic", "account": "work"}`；`account` 可以缺省或为空，表示默认
账号。成功启动是 `202`：

```json
{"id": "12345-1", "provider": "anthropic", "account": "work", "state": "starting"}
```

- 只接受浏览器登录线路。API-key 线路是 `409 conflict`。
- 同一线路、同一账号已有一个 `starting` 或 `waiting` 的登录时，再启动也是
  `409 conflict`；不同账号可以并行登录。
- 线程会打印授权地址；device 流还会打印用户码，状态路由把它们暴露出来。只有 provider
  授权完成后才保存 token，只有 token 保存成功后才写 `config.json`。
- 如果操作者在完成前切了线路或账号，迟到的 token 会被拒绝，而不是悄悄改回配置。
- 进程在等待授权时退出，句柄就消失了；重新启动一次登录。待完成的登录不会写进会话日志。

### 4.49 `GET /api/providers/oauth/{id}`

返回轮询状态；绝不含 token。

```json
{
  "id": "12345-1",
  "provider": "anthropic",
  "account": "work",
  "state": "waiting",
  "url": "https://claude.ai/oauth/authorize?...",
  "code": "",
  "message": "waiting for browser authorization"
}
```

- `state` 是 `starting`、`waiting`、`done` 或 `failed`。
- `url` 与 `code` 在 provider 流程打印之前为空。它们是给操作者的指引，不是凭据。
- 登录成功以 `done` 结束，消息会说明需要重启。失败以 `failed` 结束；消息是面向
  provider 的原因，不含 token。
- 未知或过期的 id 是 `404 not_found`。非 `GET` 是 `405`，`Allow` 为 `GET`。

### provider 写入口的可用性

写路由在每个构建里都存在。内嵌启动、没有 CLI provider 所有者的服务器回答
`501 not_implemented`，`error.code: "not_implemented"`；它绝不假装写过文件。所有者
存在时，每次写都要经过与其他 POST 路由相同的回环 `Origin`、`Authorization`、
`X-H-Agent-Protocol` 与 `Content-Type: application/json` 检查。

### 4.50 `GET` / `POST` `/api/sessions/{id}/worktrees`

`GET` 列出以会话工作区为根的 git 工作树，外加 harness 自己的根
`<dataDir>/worktrees`：

```json
{
  "worktrees": [
    {"name": "turn-1", "path": "C:/work/.h-agent/worktrees/turn-1", "branch": "turn-1", "managed": false}
  ],
  "root": "C:/work/.h-agent/worktrees",
  "diagnostics": []
}
```

`POST` 接受 `{"action": "create|remove|merge|reclaim", "name": "turn-2"}`。工作区
永远从会话日志的 `session/start` 读取，请求体不能指定另一个目录。`name` 是一个
argv 元素，不是 shell 文本。

- 只读服务器对 `POST` 回答 `403 forbidden`，但仍可列出。
- 未知或缺失的 action、缺失的 name 是 `422 unprocessable`。
- 内嵌启动、没有 CLI 维护所有者的服务器回答 `501 not_implemented`；它不会返回
  一个会被读成「没有工作树」的空列表。
- 非 `GET`/`POST` 是 `405`，`Allow` 为 `GET, POST`。
- 读路由不会为了回答而创建 `.h-agent/worktrees`；根不存在就是空列表。

### 4.51 `GET /api/sessions/{id}/checkpoints`

列出 `<workspace>/.h-agent/checkpoints` 下的文件级快照，最新的在前：

```json
{
  "checkpoints": [
    {"id": "0123456789abcdef0123456789abcdef", "createdAt": 1794873600000, "reason": "edit", "source": "fs_edit", "files": 1, "bytes": 12}
  ],
  "path": "C:/work/.h-agent/checkpoints",
  "diagnostics": []
}
```

恢复点目录不存在是空列表。目录存在但读不了是诊断，因为「没有快照」和「有快照但我
看不见」是不同的事实。

### 4.52 `POST /api/sessions/{id}/checkpoints/{checkpointId}/restore`

恢复每个被捕获的文件，并删除捕获时还不存在的文件。响应是工具的报告，不是「整个恢复
都成功了」的声明：

```json
{
  "restored": ["src/main.rs"],
  "removed": [],
  "partial": false,
  "failed": null,
  "checkpoints": {"checkpoints": [], "path": "C:/work/.h-agent/checkpoints", "diagnostics": []}
}
```

`partial: true` 表示至少一个路径失败；`failed` 指出是哪个。这个路由与其他写路由一样，
要经过权限、回环 `Origin`、协议与 JSON `Content-Type` 检查。

### 4.53 `DELETE /api/sessions/{id}/checkpoints/{checkpointId}`

丢弃快照，并用与 `GET /checkpoints` 相同的形状返回剩余列表。id 是路径段，不是文件
系统路径；未知 id 是 `404 not_found`。非 `DELETE` 是 `405`，`Allow` 为 `DELETE`。

### 4.54 `PATCH /api/schedules/{id}`

修改一条已存任务，返回 `200` 和写入后 §4.31 会给出的完整报告。

```json
{"rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "check the logs", "startMs": 1794700000000, "paused": true}
```

- 每个成员都是可选的；缺席表示“别动它”。空对象是 `422 unprocessable_entity`，
  不会拿一份没变的报告冒充成功。
- `rule` 在保存之前先解析；引擎跑不了的规则、空白的 `rule`/`prompt`、负的
  `startMs` 都是 `422`，已存任务保持原样。
- `paused` 随任务落盘。tick 会跳过暂停任务，但规则、历史和下一次触发时刻仍可读。
- id、`createdMs`、`lastRunMs` 与 `runs` 不可编辑：它们是身份与证据，不是计划字段。
- 未知或空白的 id 是 `404 not_found`。非 `PATCH` 是 `405`，`/api/schedules/{id}`
  的 `Allow` 为 `DELETE, PATCH`。

### 4.55 `POST /api/schedules/{id}/run`

排队一次手工投递，返回 `200` 和完整报告。这条路由**不**开启回合：它把
`runRequestedMs` 写到任务上，下一次 `h-agent schedule run` tick 会投递，即使规则
还没到点或任务已暂停。`mark_run` 会清掉请求并累加 `runs`；计划本身不被改写。
未知 id 是 `404 not_found`。

### 4.56 `POST /api/sessions/{id}/inbox/move`

把一条还没被领取的消息移到它当前队列里的另一个位置；带 `toQueue` 时改为搬到
另一条队列。请求正文：

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toIndex": 0}
```

要搬到另一条队列时加上 `"toQueue": "nextStep"`（或 `"nextTurn"`）：

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toQueue": "nextStep", "toIndex": 1}
```

同队列移动恰好追加一行 `agent/inbox` splice，把旧位置到新位置之间的整段替换成
重排后的同一批消息。跨队列移动按顺序追加两行：先从原队列以 `outcome:"canceled"`
移除该消息，再把同一个 `Msg`（保留 `id`、`text`、`source`、`at`、`plan` 与
`attachments`）插入目标队列。两种成功都返回 `200`：

```json
{"id": "c0a8012f9b4e4d2f8a6c5e1d3b7f9a20", "toIndex": 0, "seq": 19}
```

- `toIndex` 从 0 开始。不带 `toQueue`，或 `toQueue` 等于消息当前所在队列时，
  它相对当前队列，必须小于队列长度且不等于当前索引。`toQueue` 指向另一条队列时，
  它是从 `0` 到目标队列长度（含）的插入位置，所以可以追加到末尾，也可以放进
  空队列。跨队列会改变模型**何时**看到消息：`nextTurn` 排到后面的新回合，
  `nextStep` 在下一次模型调用前注入。
- 未知或已被领取的 id 是 `404 not_found`。同队列索引越界或等于当前索引是
  `422 unprocessable_entity`；跨队列索引超过目标队列长度也是 `422`。`toQueue`
  不是 `nextTurn` 或 `nextStep` 是 `400 bad_request`。被拒绝的移动一行都不追加。
- `id` 缺失或为空白是 `422 unprocessable_entity`。非 `POST` 是 `405`，`Allow`
  为 `POST`。
- 折叠、目标检查与每一次追加在同一把会话写锁下，所以并发领取不会让 splice 指向
  错误的位置。`seq` 是最后追加的那一行（跨队列时是插入行），大于之前的日志序号。

### 4.57 `POST /api/sessions/{id}/inbox/pause`

暂停或恢复**两条**队列的投递。请求正文：

```json
{"paused": true}
```

成功改变状态时恰好追加一行 `agent/inbox` 控制行，然后返回 `200`：

```json
{"paused": true, "seq": 19}
```

- 暂停是日志里的一行，不是内存开关：另一个进程读同一个会话也能看到，重启也不会
  丢。不认识这一行的旧读者会跳过它，而不是凭空造出一条消息。
- 暂停期间 `GET …/inbox` 仍然列出全部待处理消息，并带 `paused: true`。暂停只阻止
  **下一次领取**，同时覆盖 `kick` 与回合内的 `nextStep` 注入。它不会取消已经运行
  的回合。
- 如果队列已经处在请求的状态，路由不追加任何行，返回
  `{"paused": <请求值>, "seq": 0}`。日志不会分配 `0`，所以 `seq: 0` 表示"没有写行"。
- 空正文是 `422 unprocessable_entity`；`paused` 缺失或不是布尔值是
  `400 bad_request`。未知会话是 `404 not_found`。被拒绝的请求一行都不追加。
  非 `POST` 是 `405`，`Allow` 为 `POST`。
- 折叠、状态检查与追加在同一把会话写锁下，两个客户端同时切换也不会针对同一个
  观察到的状态写出两行互相矛盾的控制行。

### 4.58 `GET /api/sessions/{id}/delivery`

CLI 最近为这个会话记录的验证报告与 PR 报告。`h-agent verify --session <id>` 写
`<dataDir>/reports/sessions/<id>/verify.json`；`h-agent pr --session <id>` 在同一目录写
`pr.json`。两个文件都是包装层：`{"version":1,"recordedAt":<ms>,"report":{…}}`。

这条路由只读这两个文件，不启动任何命令。`200` 回答 `{"session":…}`，并在文件存在时带上
`"verify"` 和/或 `"pullRequest"`。两条命令都没跑过的会话两个字段都不出现，这不是错误。
会话日志不存在是 `404`。包装层版本不认识，或文件不是 JSON，是 `500 log_read_failed`，
消息里带上版本号——绝不能把它显示成一个空面板。

### 4.59 `POST /api/collaboration/teams.ts`

用名册里的一支队伍开一块新板派工。请求体：
`{"team":"<slug>","maxParallel":2}`；`maxParallel` 可省略，给定时至少为 1。CLI 进程启动后
`202` 回答 `{"team","board","pid","log"}`，不等团队跑完。板随后出现在
`<dataDir>/teams/<board>` 与 `GET /api/collaboration/teams.ts` 里。

slug 是单个路径段，只含小写字母、数字、`-` 与 `_`；空、含大写、含点或含分隔符都是
`422`。没有进程运行器的服务回答 `501 not_implemented`。服务不会先建板再启动进程：回执里
的板名承诺的是进程已启动，不是某个 worker 已成功。

### 4.60 `POST /api/teams/{board}/stop`

停止这个服务进程启动的团队。`200` 回答 `{"board":…,"stopped":true}`。`404` 表示板名不是
单个路径段。`409` 表示板已经结束，或者不是这个进程启动的——从目录名猜 pid 可能杀掉一个
无关进程。`501` 表示服务没有进程运行器。这条路由终止 CLI 进程；worker 记录与
`board.json` 留在磁盘上，作为这次运行的记录。

### 4.61 `POST /api/sessions/{id}/subagents/{child}/prompt`

给一个已存在的、**可续**的子代理追加一轮。请求体：`{"text":"…"}`，去除首尾空白后不得为
空，最多 16 KiB。`h-agent subagent prompt` 启动后 `202` 回答
`{"child":…,"accepted":true}`；模型的回答属于子代理日志，通过 `GET …/subagents` 读取。
父子关系只来自父会话自己的 `subagent/catalog` 行，不来自调用方。

`404` 表示会话不存在，或这个子代理不是该父会话的孩子。`409` 表示子代理是 `one-shot`。
`422` 表示文本缺失、为空或过长。`501` 表示服务没有进程运行器。第二次派工是另一个进程；
这条路由不会把 HTTP 请求一直挂着，结果出现在子代理日志里，而不在这个响应里。

### 4.62 `POST /api/sessions/{id}/subagents/{child}/interrupt`

写 `<dataDir>/sessions/<child>.cancel`，即运行器在下一次取消检查时轮询的标记。`200` 回答
`{"child":…,"requested":true}`。先按父会话的目录行检查关系；无关 id 是 `404`。标记只是
传输，不是策略：操作者可以中断任意后代，这条路由不会杀服务或父会话。写失败是 `500`。

### 4.63 `GET /api/teams/roster`

CLI 读取的名册：`{"roots":[…],"teams":[{"slug","name","description","members"}]}`。
`roots` 只用于显示，是名册扫描目录；浏览器不会解析它们，也不会经由它们写入。这条路由
不启动进程，也不创建目录。没有 CLI 的服务回答 `501 not_implemented`；扫描失败是
`500 internal`，而不是空列表，因为「读不到名册」和「名册是空的」是两件不同的事。
`teams` 为空是合法答案。

### 4.64 `GET /api/teams/{board}/log`

读取一次 `h-agent team run` 的 stdout/stderr，路径是
`<dataDir>/reports/teams/<board>.log`。`200` 回答
`{"board":…,"log":"…","truncated":false}`；最多返回 1 MiB，超过时仍回答 `200` 并置
`truncated:true`。`404` 表示板名不是一个路径段，或这个板没有日志。日志是进程自己的记录，
不是板上的任务表：日志可能已经存在而板从未出现，界面必须如实显示，不能据此推断成功。

### 4.65 `POST /api/providers/probe`

在一条线路上发一次最小的模型请求，并回答发生了什么。正文可选：
`{"provider":…,"account":…,"model":…}`，每个字段分别默认当前线路、该线路的当前账号
和配置里的模型。指定 provider 时，它必须是当前线路或某个内置订阅线路；不认识的值是
`400 bad_request`。这条探测只清空本次请求的 fallback，避免健康的备用线路掩盖主线路
故障。

状态码是**端点**的结果，不是路由的结果：401、超时或 DNS 失败仍然是 `200`，正文是
`ok:false`，`status` 等于上游 HTTP 状态（没有拿到响应时为 0），`message` 是一句固定的
短说明。`200` 且 `ok:true` 只表示确实收到了响应，不表示回答有用。回答形状是
`{"ok","provider","account","model","status","latencyMs","message"}`，永远不含 token、
key、端点凭据或上游响应正文。没有 CLI admin 的服务回答 `501 not_implemented`。

### 4.66 `POST /api/teams/{board}/retry`

把同一支名册队伍重跑进**已有**的板。请求体：
`{"team":"<slug>","maxParallel":2}`，`maxParallel` 可省。CLI 进程启动后
`202` 回 `{"team","board","pid","log"}`。板不重建：任务行已是 `completed` 的
worker 被跳过，`pending` 或 `failed` 的行重新认领。往 worker 收件箱里写消息是
调用方的事，不是这条路由的事。

服务端派工和重试团队时固定带上 300000 毫秒任务租约（`--lease-ms 300000`）。
runner 运行期间每 `lease / 3` 续租一次；如果 runner 崩溃或机器重启，之后的
重试会先回收过期认领（回 `pending`，尝试预算耗尽则落 `failed`）再重新认领。
没有写租约的旧认领不会被自动回收，仍需 `POST /api/teams/{board}/tasks/{id}/reopen`。

`404` 表示板名不是一段或该板没有 `board.json`。`422` 表示 slug 或
`maxParallel` 非法。`501` 表示服务端没有进程运行器。重跑进行中再发一次不会被
这条路由串行化；挡住两个 worker 抢同一行的是 CLI 的认领。

### 4.67 `GET /api/sessions/{id}/usage`

折出上游真正回报过的 token 计数。`200` 回
`{"session","model","turns","reportedMessages","inputTokens","outputTokens",
"cacheReadTokens","cacheWriteTokens","contextTokens","compactions",
"pricedMessages","unpricedMessages",("costUsd")}`。
`turns` 数 `turn/start` 行；`reportedMessages` 数真正带 `usage` 对象的 assistant
消息。四个 token 总量只从这些对象求和。`contextTokens` 是**最后一条**已回报
消息的输入加输出，不是求和。`compactions` 数 `compaction/end` 行。

`costUsd` 只在服务端配置了价格表时出现。价格表与 `h-agent cost` 相同，取环境变量
`H_AGENT_PRICE_INPUT_PER_M`、`H_AGENT_PRICE_OUTPUT_PER_M`、`H_AGENT_PRICE_CACHED_PER_M`
（USD / 百万 token）：消息带 `uncachedInputTokens` 时只按它计输入，`cacheWriteTokens`
按输入单价、`cacheReadTokens` 按缓存单价；没有 cache 细分时按 `inputTokens` 计输入，
缓存读写不计费。启用定价后每条带 token 的 assistant 消息计为已计价，缺失的单价按 0；
一个价格都没配时 `pricedMessages` 为 0、`unpricedMessages` 为带 token 的消息数，且
回复里没有 `costUsd`——服务端不会编一个美元数。`reportedMessages` 为零时所有 token
字段都是零，因为没有任何回报；界面必须说“不可知”，不能说“$0”。`404` 表示会话日志
不存在；读坏是 `500`。

### 4.68 `POST /api/sessions/{id}/pr/publish`

为一个会话启动 `h-agent pr --publish`。请求体：
`{"repo":"owner/name","base":"main","token":"…","title":"…","draft":false}`。
`repo`、`base` 和非空 `token` 必填；`title`、`draft` 可省。写入进程启动后
`202` 回 `{"session","accepted":true,"log"}`，不是 GitHub 答复之后。日志在
`<dataDir>/reports/pull-requests/<session>.log`。

令牌只走子进程的 **stdin**，不进 argv、环境变量、日志或回执。路由不回显它；
spawn 之后的失败属于日志。`404` 表示会话未知，`422` 表示必填字段为空，
`501` 表示服务端没有进程运行器。

### 4.69 `POST /api/sessions/{id}/subagents`

启动一个对话子代理并写进父会话目录。请求体：
`{"prompt":"…","label":"…","mode":"continuable","tools":["read-only"],"brief":{…}}`；
`prompt` 必填，`label`、`mode`、`tools`、`brief` 可省。`mode` 是 `one-shot`（省略时的默认）或
`continuable`，其它值一律 `422`。`tools` 是内置工具名数组，也认预设词：`read-only`（省略时的
默认：`fs_read`、`fs_glob`、`fs_grep`、`repo_map`、`read_pdf`、`read_image`、`office_read`、`data_inspect`、`data_query`）、
`none` 或空数组（不给任何工具）、`all`（这台机器能构建的全部内置工具，可写文件、执行命令）；
未知工具名、`all` 与其它名字混用都是 `422`，在启动任何进程之前拒绝。`brief` 与 `subagent` 工具的
交接单同形（`goal`/`context`/`files`/`constraints`/`avoid`/`done`，未知字段 `422`），非空时由
`subagent start --brief` 渲染在首条提问下方。`202` 回
`{"session","child","name","accepted":true,"log"}`。**服务端**选 child id 与
下一个 `agent-N` 名字，先把 `subagent/catalog` 行追加进父日志，然后才启动
`h-agent subagent start --mode … --tools <spec> --brief <json> --workspace <工作区>`。子代理在
服务端本次的 `--workspace` 目录里工作：默认只读，能看目录、读文件、在回执证据里引用真实文件，
但不能写、不能执行；也拿不到嵌套派工工具；`--receipt` 仍让它以 `structured_output` 交回回执。

`mode` 与 `tools` 是调用方真正要做的选择。`continuable` 子代理在每次 `turn/end` 之后
不关闭日志，所以之后可以用 `…/prompt` 再追加一轮——被中断、进程崩了、额度用尽，
都还能接着干；`one-shot` 子代理会写 `session/end`，之后再派工是 `409`。目录行记录的
mode 与进程启动时的 mode 是同一个值，两者不可能对不上。

`404` 表示父会话未知，`422` 表示 prompt 为空、mode 不认识、工具名未知或 brief 字段不对，`501` 表示服务端没有
进程运行器。目录行可以先于 child 自己的日志存在；树会显示该行但 timing 为空，不会假装
子代理已经完成。

### 4.70 `GET /api/providers/models`

这个**工作区**真正用过的模型，不是厂商目录。`200` 回
`{"configured","models":[{"model","sessions"}],"scanned","unreadable",
"truncated","note"}`。路由最多读 500 份会话日志、每份只读前 20 行，按
`session/start.payload.model` 的出现次数按不同会话计数。`configured` 是当前
配置里的模型，可能一次都没跑过。

`scanned` 是打开了几份，`unreadable` 是跳过几份，`truncated` 表示触到 500 份
预算。`models` 按会话数降序。没有任何会话的机器回空列表加一条说明——这是事实，
不是错误。路由不联网，也从不声称列的是供应商可用模型。

### 4.71 `GET /api/skills`、`GET /api/skills/{name}` 与 `PUT /api/skills`

CLI 扫描器与停用文件扫描能看到的技能。`GET /api/skills` 回
`{"roots":[…],"skills":[{"name","description","root","dir","path","enabled"}],
"warnings":[…],"skipped":[…]}`。`warnings` 是整个根集合的扫描器诊断（例如根尚不存在），
`skipped` 是被拒绝加载的条目及原因。两者都是数据：一个坏目录不会让整个名册变成失败。
启用技能的 `path` 是 `SKILL.md`；停用的是 `SKILL.md.disabled`。`description`
从实际承载条目的那个文件读 frontmatter，因此停用的技能也会显示描述。

`GET /api/skills/{name}` 只读取一个技能的正文，供内联编辑器使用，回
`{"name","description","body","root","dir","path","enabled","advanced"}`；`body` 是
frontmatter 之后的 Markdown，不含围栏。`advanced` 是编辑器暴露的可选字段：
`argumentHint`、`userInvocable`、`disableModelInvocation`、`context`、`paths`、
`allowedTools`、`license`、`compatibility`；未出现的键用空字符串、空数组或 `null`
表示，`null` 与显式 `false` 不同。未知 frontmatter 字段不在这个对象里，但保存时原样保留。
列表接口不携带正文，避免一次读取把所有脚本塞进响应。

`PUT /api/skills` 替换扫描根。请求体 `{"roots":["D:\\skills","~/shared-skills"]}`；
只接受绝对路径或 `~` 开头的路径，禁止空项、控制字符和重复项。空数组会移除
`skills.roots`，回到默认的 `<dataDir>/skills`。`200` 回与 `GET` 相同的名册，
即已经用新根重扫过；`422` 表示路径不合法。没有 CLI 的服务端回
`501 not_implemented`；扫描失败是 `500`，不是空名册。

### 4.71a `POST /api/skills`

在一个已配置的扫描根下创建技能目录并写入 `SKILL.md`。请求体：
`{"name":"review-notes","description":"Review changes","body":"# Notes","root":"D:\\skills"}`。
`name` 必须是小写字母、数字和连字符，最长 64 字符；`description` 必填；`body` 可省略，
省略时写入一段最小占位正文；`root` 省略时用第一个扫描根，显式给出时必须与当前根完全一致。
`201` 回 `{"name","enabled":true,"message"}`。

目录名就是技能身份；同名目录已存在是 `409`。写完后重新扫描，扫描器不接受这个新技能时
删除目录并失败（通常是 frontmatter 不合法），不会留下半个条目。没有配置根或没有 CLI
分别是 `422` 与 `501`。

### 4.71b `DELETE /api/skills/{name}` 与 `POST /api/skills/{name}/open`

`DELETE` 删除一个技能的整个目录，包括其中的脚本和资源文件。服务端先从扫描结果找到
`dir` 和 `root`，对两者做 `canonicalize`，只有 `dir` 是 `root` 的真实子目录才删除；
根目录本身、越界路径和通过符号链接指向根外的目录都会被拒绝。`200` 回
`{"name","enabled":false,"message"}`；`404` 表示没有该技能；拒绝越界是 `422`。
这是本地文件删除，没有撤销，前端必须先做二次确认。

`POST /api/skills/{name}/open` 让桌面文件管理器打开技能。请求体
`{"target":"file"}` 或 `{"target":"folder"}`；服务端只接受这两个值，路径由扫描结果解析，
调用方不能传路径。文件用系统编辑器/默认程序打开，目录用文件管理器打开。`200` 回
`{"name","target","path","opened":true,"message"}`；技能不存在是 `404`，目标非法或路径
越界是 `422`，桌面 shell 启动失败是 `500`。

### 4.72 `POST /api/skills/install`

把一个本地目录复制进**第一个**已配置技能根。请求体：
`{"from":"D:\\skills\\mine","rename":"mine","force":false}`；`from` 必填，
`rename` 默认取源目录名，目标已存在时除非 `force:true` 否则拒绝。`201` 回
`{"name","enabled":true,"message"}`。

复制后必须被 `h_agent_skill::scan` 看见才算成功；否则删掉新目录并失败。名字不许
含路径分隔符。`422` 表示源不存在、没有 `SKILL.md` 或名字非法；`409` 表示目标
已存在；`501` 表示没有 CLI。

### 4.73 `POST /api/skills/{name}/enable` 与 `POST /api/skills/{name}/disable`；`PUT /api/skills/{name}`

把 `SKILL.md` 改名为 `SKILL.md.disabled`（停用）或改回（启用）。`200` 回
`{"name","enabled","message"}`。不删除任何文件，也从不覆盖已存在的目标文件：
那种情况是 `409`。`404` 表示没有该名字的启用技能（停用）或停用副本（启用）。
变化对**新**会话可见；运行中的会话保留它启动时的工具列表。

`PUT` 保存一个技能。请求体
`{"description":"…","body":"…","newName":"new-name","advanced":{…}}`；`body` 可省略，
省略时正文保持原样；`newName` 为空表示不改名；`advanced` 可省略，省略时磁盘上的
高级字段保持原样。`advanced` 给出的对象会替换这八个常用字段：空字符串、空数组或
`null` 表示删除该键，显式 `false` 也会写成布尔值而不是删除。名称改变时同时移动技能目录并更新
frontmatter 的 `name`，这是扫描器与主流 Agent Skills 实现共同的身份规则。
目标目录已存在时是 `409`；名称为空、超过 64 字符、含大写或下划线等非法字符是
`422`。正文与未知 frontmatter 字段保留，文件保留自己的 BOM 和 CRLF/LF 风格。
停用技能改的是 `SKILL.md.disabled`，改完仍然停用。写回后会重新读取并重新扫描；
扫描器不再接受它时恢复原始文件和目录并让路由失败。`404` 表示没有该技能；
`501` 表示没有 CLI。成功保存会让本进程的 Web 宿主在下一回合重建工具；正在执行的
回合保留旧工具。

### 4.74 `GET /api/mcp`

已配置的 MCP 服务器，含停用条目。`200` 回
`{"servers":[{"name","transport","command","url","env","headers","timeoutMs",
"allowedTools","deniedTools","oauth","enabled","complete","problem"}]}`。`env` 是
`K=V` 字符串列表，`headers` 是字符串映射，`timeoutMs` 为 `0` 表示用包默认值。
`allowedTools` 把桥接限制在这些远程工具名内（空表示允许服务器宣告的全部工具），
`deniedTools` 始终隐藏对应工具且优先于允许列表；匹配的是服务器 `tools/list` 的
原始工具名。`oauth:true` 只表示条目里有
`oauth` 段；它不代表已经拿到令牌，令牌状态是单独查询。`complete` 是**配置完整性**
（命令或 URL 至少有一个），不是连接状态；真实连接由 `probe` 回答。`problem` 是
配置校验器的原话。停用条目仍作为数据被校验，但不会报成启动问题。没有 CLI 的服务端回
`501`；配置读不了是 `500`。

### 4.74a `POST /api/mcp/{name}/probe`

真的连一次 MCP 服务器：`dial` → `initialize` → `tools/list` → `close`。请求体为空
对象即可。`200` 回
`{"name","ok","status","serverName","serverVersion","error","tools":[{"name","description","allowed"}],
"elapsedMs"}`。`status` 是 `connected`、`disabled`、`unconfigured`、`unauthorized`
或 `error`；只有 `connected` 时 `ok:true`，`tools` 是服务器实际宣告的工具。
`tools[].allowed` 为 `false` 表示该条目的允许/禁用列表会隐藏这个工具，便于操作者
看清规则过滤了什么。每次真实探测都会向持久连接日志追加一条记录。
停用条目不启动进程，直接回 `disabled`。stdio 启动失败、HTTP 拒绝握手、`initialize`
或 `tools/list` 报错都会保留 `error` 原文；`timeoutMs` 为 `0` 时单次调用上限是 MCP 包
默认的 60 秒。探测不改变配置，也不缓存结果。没有该条目是 `404`；没有 CLI 是 `501`。

### 4.74b `GET /api/mcp/{name}/oauth` 与 OAuth 登录/登出

`GET` 读令牌文件，不读 `config.json` 的明文。`200` 回
`{"name","configured","authorized","expiresAt","tokenPath","error"}`。`configured:false`
表示条目没有 `oauth` 段；`authorized:true` 表示令牌文件里有非空 access token；
`expiresAt` 是 Unix 秒，`0` 表示服务器没给过期时间。令牌本身永远不回传。
`POST /api/mcp/{name}/oauth/login` 在后台线程启动浏览器授权流程，HTTP 请求立即
回 `202 {"name","enabled":true,"message"}`；完成后前端重新查询状态。`POST
/api/mcp/{name}/oauth/logout` 删除令牌文件并回删除后的同一状态形状；没有令牌时也
是 `200`。`404` 表示没有该服务器；没有 `oauth` 段是 `422`；没有 CLI 是 `501`。

### 4.74c `GET /api/mcp/log`

最近的 MCP 连接尝试，最新在前。`200` 回
`{"entries":[{"at","server","transport","source","status","ok","toolCount",
"hiddenTools","error"}]}`。`source` 为 `runtime` 表示会话装配时的连接尝试，
`probe` 表示真实探测；`status` 为 `connected`、`dial_failed`、
`initialize_failed`、`tools_failed`、`headers_failed` 或 `unauthorized`。
`toolCount` 是服务器宣告的工具数，`hiddenTools` 是被允许/禁用列表隐藏的数量。
日志位于 `<dataDir>/mcp/connections.jsonl`，最多保留 200 条，不含 OAuth 令牌、
请求头值或环境变量。查询参数 `limit` 默认 50，上限 200；`limit=0` 返回全部保留
记录。

### 4.75 `POST /api/mcp/install`

往 `config.json` 加一条服务器。请求体：
`{"name":"fetch","transport":"stdio","command":["npx","-y","fetch"],
"url":"","env":["K=V"],"headers":{"X-Key":"…"},"timeoutMs":30000,
"allowedTools":["fetch"],"deniedTools":["delete"]}`。`name` 与 命令或 URL
二者之一必填；工具列表可选。`201` 回 `{"name","enabled":true,"message"}`。

写入由 `config.json.lock` 串行化，替换前校验整份配置，并保留 `.json.bak`。
重名是 `409`；条目不完整是 `422`。失败时旧文件留在原处。

### 4.75a `GET /api/mcp/import` 与 `POST /api/mcp/import`

`GET` 扫描五份本机用户配置：Codex（`$CODEX_HOME/config.toml` 或
`~/.codex/config.toml`）、Claude Code（`$CLAUDE_CONFIG_DIR/.claude.json` 或
`~/.claude.json`，含用户级与项目级）、Kimi Code（`$KIMI_CODE_HOME/mcp.json` 或
`~/.kimi-code/mcp.json`）、ZCode（`~/.zcode/cli/config.json`）与 Antigravity
（`~/.gemini/config/mcp_config.json`）。`200` 回
`{"sources":[{"kind","label","path","state","error","servers":[{"id","name","project","transport","command","url","disabled","blocked","reason"}]}]}`。
`kind` 为 `codex`、`claude-code`、`kimi-code`、`zcode` 或 `antigravity`；`state`
为 `missing`、`unreadable` 或 `read`。只返回服务器名称、传输方式、命令行或 URL；
环境变量、请求头、令牌与 OAuth 设置不会进入响应，语法错误也不回显文件内容。

需要 H-Agent 尚不支持的语义的条目——项目作用域或 `cwd`、非本机 executor/environment、
`${...}` 模板、不支持的传输方式或非法名称——仍会列出，但标 `blocked:true` 并给出
`reason`。来源配置里停用的条目标 `disabled:true`。

`POST` 请求体：`{"from":"claude-code","ids":["claude-code:0:docs"]}`。只写入所列候选项，
在同一把 `config.json.lock` 下合并写入并校验整份配置。`201` 回
`{"imported":["docs"],"skipped":[{"name":"…","reason":"…"}],"message":"…"}`。
被阻塞、来源里已停用、扫描后已不存在的条目会放进 `skipped`；与 `config.json`
现有条目或同批前项重名的也会跳过并报告。空来源、空选择或未知来源类型是 `422`；
没有 CLI 是 `501`。来源文件缺失或不可读时 CLI 适配器报错，`config.json` 保持不变。

### 4.76 `POST /api/mcp/{name}/enable` 与 `POST /api/mcp/{name}/disable`；`PUT /api/mcp/{name}`

改一条的 `disabled`。`200` 回 `{"name","enabled","message"}`。条目其他内容
不变，不启动也不杀死任何进程：运行中的会话保留启动时连上的服务器。`404` 表示
没有该条目；`501` 表示没有 CLI。写入路径与安装同一套加锁加校验。

`PUT` 替换一条的可编辑字段：`transport`、`command`、`url`、`env`、`headers`、
`timeoutMs`、`allowedTools` 与 `deniedTools`。工具名为空、重复或同时出现在两个
列表里会被拒绝为 `422`。路径里的名字是当前身份，请求体 `name` 会被它覆盖。可选的
`newName` 非空时会迁移条目键：先检查没有别的服务器占用该名，再在同一个
`config.json` 写入新键；冲突是 `409`。命令与 URL 都空是 `422`。`disabled` 与
`oauth` 原样保留，保存命令不会悄悄丢掉授权。与安装同一套加锁、整份配置校验和
`.json.bak`；`404` 表示没有该条目；`501` 表示没有 CLI。

### 4.77 `POST /api/mcp/{name}/remove`

从 `config.json` 删除一条服务器。`200` 回
`{"name","enabled":false,"message"}`。这改的是配置，不是供应商的数据；不卸载
软件包，也不删除令牌文件。`404` 表示没有该条目；`501` 表示没有 CLI。校验失败
时旧文件留在原处。

### 4.78 `GET /api/github/credential`

报告是否已保存一个 GitHub 令牌，但绝不回传它。`200` 回答
`{"available":true,"saved":true,"backend":"windows-credential-manager","note":"…"}`。
`available:false` 表示这个构建没有系统凭据存储（目前是非 Windows 平台），`note`
会说明；这不是“空令牌”。`saved:false` 表示存储存在，但没有
`agent:github:token` 这一条。没有 CLI 的服务器回答 `501`；读取失败是 `500`，不是
`saved:false`。

### 4.79 `POST /api/github/credential`

保存或替换令牌。请求体：`{"token":"ghp_…"}`。令牌必须是 20–4096 个可打印 ASCII
字符，不含空白或控制字符；否则 `422`，旧令牌保持不动。`200` 回答与 §4.78 相同的
状态形状，其中 `saved:true`。

令牌写进操作系统的凭据存储（本构建里是当前 Windows 账户下的 Windows Credential
Manager），永远不写 `config.json`、argv 或日志。响应里永远没有它。`501` 表示没有 CLI。

### 4.80 `DELETE /api/github/credential`

删除已保存的令牌。和其它改变状态的请求一样，请求必须携带 `Origin`（§2）。`200`
回答删除后的状态；本来就没有保存时也是 `200` 且 `saved:false`。`501` 表示没有
CLI；存储失败是 `500`。

### 4.81 `GET /api/control/doctor.ts`

与 `h-agent doctor --json` 相同的只读环境报告。检查不由服务器实现：CLI 在启动时装入一个
句柄，这条路由只负责把它的回答序列化。

- 这条路由会做有界的 I/O（git、一次磁盘统计，以及在配置了模型时向配置的 base URL 发一次
  请求）。它从不写配置、工作区或数据目录。
- `status` 是 `ok`、`warn`、`fail`、`skip` 之一。`skip` 表示检查没有运行，绝不会被报成
  `ok`。
- 检查没有下一步时省略 `hint`。
- 没有 CLI 的内嵌服务器回答 `501`；句柄无法产出报告时回答 `500`，而不是返回一份不完整或
  编造的报告。

```json
{
  "version": "0.4.0",
  "os": "windows",
  "arch": "x86_64",
  "rustVersion": "rustc 1.85.0",
  "configPath": "C:/Users/me/.h-agent/config.json",
  "workspace": "D:/work/demo",
  "durationMs": 55,
  "checks": [
    { "name": "config", "status": "ok", "detail": "C:/Users/me/.h-agent/config.json" },
    { "name": "model", "status": "ok", "detail": "HTTP 200 from the configured base URL" },
    { "name": "mcp", "status": "skip", "detail": "not configured", "hint": "install one to see it here" }
  ]
}
```

### 4.82 `GET /api/core/index.ts`

派生 SQLite 索引的总数，通过与 `h-agent index` 相同的 CLI 句柄读取。服务器自己从不打开
数据库。

- 只有索引文件存在时 `available` 才是 `true`。全新安装回答 `200`、
  `available:false`，且没有 `stats`；它不会为一个可能装着一千份日志的数据目录报零行。
- `db` 是解析后的索引路径。本路由的 `mode` 是 `read-only`。
- 文件存在但读不出来是 `500`；没有 CLI 的内嵌服务器是 `501`。
- `POST` 是 `405`；重建有自己的路由。

```json
{
  "available": true,
  "db": "C:/Users/me/.h-agent/index.db",
  "mode": "read-only",
  "stats": { "sessions": 7, "events": 91, "bytes": 4096 }
}
```

### 4.83 `POST /api/index/rebuild`

丢弃索引并从 `<dataDir>/sessions/*.jsonl` 重新推导，行为和
`h-agent index --rebuild --json` 完全一致。会话日志是只读输入；`sessions/` 下的文件不会被
改写。

- 和其它 `POST` 一样要求 `Origin`；请求体被忽略，可以为空。
- 成功是 `200`，形状与 §4.82 相同，`mode:"rebuilt"`，总数在重建之后测量。
- 重建失败是 `500`；`GET` 是 `405`；没有 CLI 句柄是 `501`。

```json
{
  "available": true,
  "db": "C:/Users/me/.h-agent/index.db",
  "mode": "rebuilt",
  "stats": { "sessions": 7, "events": 91, "bytes": 4096 }
}
```

### 4.84 `GET /api/providers/catalog`

实时向当前线路（或用 query 指定的 `provider` / `account`）发一次
`GET <base>/models`，把上游真的返回的目录转成中性形状。`200` 回：

```json
{
  "ok": true,
  "provider": "openai",
  "account": "",
  "status": 200,
  "latencyMs": 15,
  "models": [
    {
      "id": "workbuddy/deepseek-v4.1-flash",
      "name": "DeepSeek-V4.1-Flash",
      "contextWindowTokens": 1000000,
      "maxOutputTokens": 128000,
      "reasoning": true,
      "reasoningEfforts": ["none", "low", "high", "max"],
      "capabilities": ["tools", "vision", "reasoning"],
      "configured": true
    }
  ],
  "truncated": false,
  "message": "已从上游获取 13 个模型"
}
```

`contextWindowTokens` 与 `maxOutputTokens` 为 `0`、`reasoningEfforts` 与
`capabilities` 为空数组时，含义都是**上游没声明**，不是“不支持”。能力只从上游字段
推导：`supported_parameters` 的 `tools` / `tool_choice` / `reasoning` /
`response_format`、`tool_call`、`modalities.input` 里的 `image` / `audio`；不从模型
名字猜。思考强度兼容 `reasoning_efforts`、`reasoning_levels`、
`supported_reasoning_levels` 等字符串或 `{effort}` 对象。

上游非 2xx、连接失败或响应不可解析仍是 `200`，但 `ok:false`，`status` 是上游状态码
（连不上时为 `0`），`message` 只给一行诊断，不回显上游正文或凭据。响应体最多读
1 MiB，最多保留 500 行，`truncated:true` 表示触到行数预算。该路由不读会话日志，
不缓存旧目录，也不把备用线路的模型冒充当前线路。

### 4.85 `POST /api/providers/defaults`

给**一个模型**保存生成默认值，写入 `config.json`。`provider` 为空表示当前线路，
`model` 为空表示当前模型。这是文件写入，不是热更新，所以响应固定为
`restartRequired: true`。

```json
{
  "provider": "openai",
  "model": "workbuddy/deepseek-v4.1-flash",
  "temperature": 0.3,
  "topP": 0.8,
  "maxOutputTokens": 4096,
  "reasoningEffort": "high"
}
```

响应返回真正写入的那一行，而不是回显请求：

```json
{
  "provider": "openai",
  "model": "workbuddy/deepseek-v4.1-flash",
  "defaults": {
    "temperature": 0.3,
    "topP": 0.8,
    "maxOutputTokens": 4096,
    "reasoningEffort": "high"
  },
  "restartRequired": true,
  "message": "已保存这个模型的生成默认值；重启后生效"
}
```

`temperature` 必须在 `0..=2`，`topP` 在 `0..=1`，`maxOutputTokens` 必须
`>= 0` 且不超过已声明的 `contextWindowTokens`。`reasoningEffort` 只接受
OpenAI / Responses / Codex 协议；Anthropic 与 Gemini 会直接拒绝，而不是保存一个
永远不会发送的旋钮。所有字段都为空时删除该模型的记录。`config.json` 的其余内容
——包括当前线路、`baseUrl`、OAuth preset 与未知成员——原样保留。写盘复用
`/api/providers/select` 的配置锁、`.json.bak` 备份、临时文件与
`Config::validate` 闸门。

### 4.86 `POST /api/providers/model`

切换**运行进程**从下一轮开始使用的模型，同时写回 `config.json`。只改
`model`，当前线路、端点、OAuth preset 与其余未知成员都不动。这不是线路切换，
是热更新：响应为 `runtime: true`，下一轮会用新 id 重建常驻 host；已经开始的
回合仍用它启动时的模型。

```json
{ "model": "workbuddy/deepseek-v4.1-flash" }
```

```json
{
  "model": "workbuddy/deepseek-v4.1-flash",
  "runtime": true,
  "message": "已切换到 workbuddy/deepseek-v4.1-flash；下一条消息生效"
}
```

空 id 返回 `400 bad_request`，切换本身只接受 `POST`。写盘失败时不会改运行态。
provider 客户端仍是启动时构建的那个；要换线路仍走
`POST /api/providers/select`，并按那里的重启语义执行。

`GET /api/providers/model` 读取同一个运行值，不改配置：

```json
{ "model": "workbuddy/deepseek-v4.1-flash", "runtime": true }
```

它故意不是 `GET /api/providers`：那份报告是启动快照，`model` 会一直保持旧值
直到重启。热切换后刷新页面的客户端应读这条路由（或使用 `POST` 返回的 id），
不要继续画 `session/start` 里更旧的 id。

### 4.87 `POST /api/providers/effort`

改**运行进程**从下一轮开始使用的思考强度，并按当前模型写回 `config.json` 的
`modelDefaults`。与 `POST /api/providers/model` 一样，这是热更新：下一轮重建
常驻 host 时读新档位，已经开始的回合不受影响。写入只替换 `reasoningEffort`，
同一行的 `temperature`、`topP`、`maxOutputTokens` 原样保留；空串表示清除该值，
回到提供商默认。

```json
{ "effort": "medium" }
```

```json
{
  "model": "workbuddy/deepseek-v4.1-flash",
  "effort": "medium",
  "applied": true,
  "message": "思考强度已改为 medium；下一条消息生效"
}
```

档位名只接受字母、数字、`-`、`_`，最长 32；其他字符返回 `400 bad_request`。
非 OpenAI / Responses / Codex 协议在非空档位时同样返回 `400`，不会保存一个永远
不会发送的旋钮。写盘失败时运行态不变。

`GET /api/providers` 的报告是启动快照，但其中 `defaults.reasoningEffort` 会被
这条路由改过的**运行值**覆盖，所以刷新页面不会看到旧档位；报告里的其他字段仍是
启动时的值。

### 4.88 `POST /api/workspaces/pick` 与 `GET /api/workspaces/pick/{id}`

让**服务进程所在的桌面**弹出系统文件夹对话框，并把用户选的绝对路径交回来。
浏览器自己拿不到这个值：`showDirectoryPicker()` 返回的 handle 只有单段
`name`，`webkitdirectory` 只有相对的 `webkitRelativePath`，所以只能问本机。

对话框要等一个人回答，所以请求不等：`POST` 只负责开工，立即返回句柄；
`GET` 轮询到 `done` / `cancelled` / `failed` 为止。

```json
{ "start": "E:\\GitHub\\我的项目\\h" }
```

```json
{ "id": "33556-1", "state": "waiting" }
```

`start` 只是对话框的初始目录：该进程看不到它时会被忽略，对话框仍从平台默认
位置打开，请求本身不因此失败。

```json
{
  "id": "33556-1",
  "state": "done",
  "path": "E:\\GitHub\\我的项目\\h",
  "message": "已选择文件夹"
}
```

- `waiting`：对话框仍在屏幕上。
- `done`：`path` 是绝对目录，且这一侧校验过它确实是目录。
- `cancelled`：人把对话框关了。这是答案，不是错误，页面必须保留原来的值。
- `failed`：`message` 说明原因（没有可用显示环境、路径不是目录、对话框超时）。
  页面把这句话原样显示，并把输入框留给手输。

同一时刻只允许一个对话框：第二个 `POST` 返回 `409 conflict`。没有 CLI 的进程
（例如嵌入的 server）两条路由都返回 `501 not_implemented`，`GET` 未知 id 返回
`404 not_found`。`POST` 缺正文返回 `422 unprocessable`。

### 4.89 `GET /api/permissions`

本进程提供的权限预设。一个预设是一次决定，不是两个：选中它会同时移动沙箱与审批方式，
三档预设一次切换沙箱与审批，没有只移动一个旋钮的路由。

```json
{
  "presets": [
    {
      "value": "read-only",
      "name": "read-only",
      "description": "Read the workspace without writing; switch to a wider preset to change files.",
      "sandbox": "read-only",
      "approve": "web"
    },
    {
      "value": "workspace-write",
      "name": "workspace-write",
      "description": "Write inside the workspace and permitted temporary directories; wider retries require approval.",
      "sandbox": "workspace-write",
      "approve": "web"
    },
    {
      "value": "danger-full-access",
      "name": "danger-full-access",
      "description": "Full file access without approval prompts.",
      "sandbox": "full-access",
      "approve": "never"
    }
  ],
  "defaultPreset": "workspace-write",
  "defaultSandbox": "workspace-write",
  "defaultApprove": "web"
}
```

- `defaultPreset` 由进程启动时的组合匹配得到。匹配不到任何预设时字段省略，客户端把会话
  当前的组合显示为一个自定义选择，而不是编一个预设名。
- `defaultSandbox` / `defaultApprove` 是空 `session/start` 记录下来的值。
- `presets: []` 表示本进程没有可切换的预设；客户端不得画出它兑现不了的行。
- 标签由客户端按 `value` 本地化；`name` 是稳定的兜底，不是译文。

### 4.90 `POST /api/sessions/{id}/permission`

切换整个预设。请求头必须带 `Idempotency-Key`，规则同 §4.6。

```json
{"preset":"danger-full-access","confirm":true}
```

`201` 返回现在生效的值，以及每条被写入行的序号：

```json
{
  "sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab",
  "preset": "danger-full-access",
  "sandbox": "full-access",
  "approve": "never",
  "seqs": {"sandbox": 18, "approve": 19}
}
```

- **完全权限必须显式确认。** 目标预设的沙箱是 `full-access`、而会话原本更窄时，`confirm`
  缺失或为 false 就是 `400 bad_request`，不追加任何行。风险卡是客户端那一半，`confirm`
  是请求这一半。`read-only` 与 `workspace-write` 之间移动不是无沙箱升级，不需要确认。
- 两个实际变化的旋钮都在答复**之前**追加：先 `sandbox/mode`，再 `session/approve`，两条
  带同一个 `idempotencyKey`（events-v1 §4.0.23）。因此答复之后崩溃也留下可重放的决定。
- 只写真正变化的旋钮。选择已经在生效的预设是 `200`，`seqs: {"sandbox":null,"approve":null}`，
  不追加任何行。
- 同一个键的重放是 `200`，返回原来的值与序号，从携带该键的行读回；不追加任何行。
- `read-only` 会话拒绝编辑器保存、revert、checkpoint restore 与 worktree 动作，一律 `403`；
  它的终端 socket 也拒绝升级：决定谁能写的是折叠后的沙箱，不是进程标志。
- `400`——未知预设（`details: {"preset":…,"known":[…]}`），或完全权限放宽但没带 `confirm`。
- `409`——会话已经结束。与切换 workbench 不同，这条路由允许在一轮运行时切换：它改的是
  **下一轮**构建的 host，不是正在飞的那一轮。
- `422`——`preset` 为空或只有空白。`428`——缺 `Idempotency-Key`。`404`——未知会话。
- 历史不被重写：先前的行仍说当时生效的值。`h-agent web` 在折叠后的沙箱变化时重建
  常驻 host，而该会话的执行沙箱也来自同一个折叠值。

### 4.91 `POST /api/sessions/{id}/feedback`

记录操作者对一条 assistant 消息的一条评价。请求头必须带 `Idempotency-Key`，
规则同 §4.6。

```json
{"targetSeq":12,"rating":"dislike","note":"漏了回滚步骤"}
```

`201` 返回被追加的 `feedback/record` 行序号：

```json
{"sessionId":"…","targetSeq":12,"rating":"dislike","seq":13}
```

- `targetSeq` 必须指向一条存在的 `assistant/message` 行；序号不存在是 `404`，
  指向别的类型是 `422`。评价只有赞与踩两个词。
- 这一行是操作者批注，不是模型历史：不开启轮次、不调用 runner，agent loop 也
  从不读它。只读会话仍然可以使用这条路由。
- 同一个键重放是 `200`，返回原来的值与序号；同一个键已被别的动作占用是 `409`。
- `422`——目标为空、评级不认识，或备注超过命令上限。`428`——缺
  `Idempotency-Key`。`404`——未知会话。

### 4.92 `GET /api/sessions/{id}/log`

把该会话的 JSONL 日志按原字节返回，`Content-Type` 为
`application/x-ndjson; charset=utf-8`，并带
`Content-Disposition: attachment; filename="<id>.jsonl"`。这是磁盘上的记录，
不是投影：下载它的人可以自己重放或附到缺陷报告里。

`404`——未知会话，或日志文件已不存在。这个路由不写日志、不需要幂等键。

### 4.93 `POST /api/sessions/{id}/compact`

把这条会话较早的完整历史交给当前线路的模型总结成一条 compaction 记录，
留出最近的消息不动。答案说明是否真的写了东西：

```json
{"sessionId":"…","compacted":true}
```

- `compacted:false` 不是错误：日志还没有达到压缩下限，或规划器找不到可替换
  的完整范围。两件事都是事实，客户端不应把它画成失败。
- `403`——当前会话是只读的；摘要是一条写记录。
- `409`——有回合正在运行（或有一个待审批）：压缩会切进用户正等着的提示。
  等回合结束后重试。
- `503`——这个进程没有配置 runner，无法调用模型。
- `501`——这个 runner 不支持按需压缩。`500`——模型或日志在压缩中失败，
  日志保持原样。

### 4.94 `GET /api/market`

返回本地安装记录：

```json
{"root":"C:\\data\\market","bundles":[{"name":"alpha","version":"1.0.0","description":"Demo bundle","author":"Acme","homepage":"https://example.com/alpha","kind":"plugin","source":"https://example.com/index.json","signedBy":"acme","signatureStatus":"verified","previousVersion":"0.9.0","history":[{"id":"0002","version":"0.9.0","replacedAt":"2026-12-12T00:00:00Z","replacedBy":"1.0.0"},{"id":"0001","version":"0.8.0","replacedAt":"2026-12-11T00:00:00Z","replacedBy":"0.9.0"}],"sha256":"…","installedAt":"2026-12-12T00:00:00Z","files":3,"path":"C:\\data\\market\\bundles\\alpha"}]}
```

`bundles` 来自 CLI 自己的列表。每个 bundle 还带 `description`、`author`、`homepage`、
`kind`、`source`、`signedBy`、`signatureStatus` 与 `previousVersion`（记录里没有时输出
空串，例如旧安装或没有回滚快照），以及 `history`：保留的回滚快照，最新的在前，每条含
`id`、`version`、`replacedAt` 与 `replacedBy`（没有时为空数组）。`signatureStatus` 对有签名的记录是 `verified`，否则
是 `unsigned`；更细的状态由搜索报告。`previousVersion` 即 `history` 最新一条的版本。`root` 是 CLI 对这个数据目录实际使用的目录，
不是 server 再猜一次。没有 CLI 控制句柄时返回 `501`。

### 4.95 `POST /api/market/search`

```json
{"index":"https://example.com/index.json","query":"alpha"}
```

返回 `{"query":"alpha","host":"windows/amd64","bundles":[…]}`。每条结果还带 `author`、
`homepage`、`kind`（缺省 `plugin`）、`sha256`、`signedBy` 与 `signatureStatus`
（`verified`、`unsigned`、`unknown-key`、`no-keyring`、`unusable-keyring` 或
`invalid`；keyring 损坏只降级状态，不会让搜索失败）。索引 URL 由操作者
提供；这个构建没有内置商店，也不接账号。缺索引或缺查询词是 `422`；索引读不到
是 `500`，消息来自 CLI。搜索只下载索引，不下载 bundle。

### 4.96 `POST /api/market/install`

```json
{"index":"https://example.com/index.json","name":"alpha@1.0.0","force":false}
```

`name` 必须是精确名字或 `name@version`；区间会被 CLI 拒绝。安装先核对索引里的
`sha256` 与 `size`，再写入 `<dataDir>/market`，返回 `201` 与
`{"name","version","message"}`，从不执行 bundle。`force` 事务性替换已安装副本，
安装后被编辑过的文件仍会拒绝；替换失败时旧版本保持不变，并在错误消息里说明。
成功后旧版本保存在 `<market>/.previous/<name>/snapshots/<id>`（每个 bundle 最多五个；
旧版本写入的扁平目录按快照 `0000` 读取）。索引里没有该
bundle 是 `404`；文件被编辑是 `409`；`index` 或 `name` 为空是 `422`。

### 4.97 `POST /api/market/remove`

```json
{"name":"alpha"}
```

只删除安装时记录的文件，并逐个比对摘要。返回 `200` 与
`{"name","version","message"}`。被编辑过的文件返回 `409`，不会静默删除；未知
bundle 返回 `404`。成功卸载也会清理该名字保留的回滚快照。

### 4.98 `POST /api/shutdown`

不要求请求体。认证、`X-H-Agent-Protocol: 1` 与 loopback 的 `Origin`
都是必需的，和其他 `POST` 一样。成功回答 `202`：

```json
{"stopping":true}
```

服务器取消所有在飞回合，最多等五秒让它们的 `turn/end` 落盘，然后关闭监听。
应答在这段等待开始前写出，所以监督进程看到的是确认，不是超时。非 `POST` 返回
`405` 与 `Allow: POST`；宿主已经在停止时再请求一次也会被接受。这条路由是
`h-agent daemon stop` 结束受管宿主的方式；它不是通用的重启或配置重载原语。
这条路由刻意不出现在 `GET /api/capabilities` 里：它是宿主控制端点，不是 agent 会话
应该发现并调用的能力；`daemon stop` 直接知道这个路径。

### 4.99 `GET /api/desktop/state` 与 `GET /api/desktop/frame`

本机 Windows 完全访问 Web 会话的只读桌面投屏。浏览器拿不到桌面截图，也看不到
指针，所以由服务进程枚举显示器、截取所选屏幕，并报告 `computer` 工具最近一次动作。两条路由都不
接收输入：点击与拖拽仍走工具调用及其审批闸门。

`GET /api/desktop/state` 返回主屏物理尺寸、全部显示器和最近的指针/拖拽活动，不截屏：

```json
{
  "width": 1920,
  "height": 1080,
  "monitors": [
    { "index": 0, "primary": false, "x": -1920, "y": 0, "width": 1920, "height": 1080 },
    { "index": 1, "primary": true, "x": 0, "y": 0, "width": 1920, "height": 1080 }
  ],
  "pointer": { "x": 120, "y": 240, "action": "click", "atMs": 1766000000000 },
  "drag": {
    "fromX": 100,
    "fromY": 200,
    "toX": 300,
    "toY": 400,
    "button": "left",
    "progress": 0.5,
    "active": true,
    "startedMs": 1766000000000,
    "updatedMs": 1766000000200
  }
}
```

`monitors` 按 `monitor` 工具相同的稳定 `index` 列出全部显示器；`x`/`y` 是虚拟桌面
物理坐标，主屏左上角为 `(0,0)`，其他屏幕可以为负数；`width`/`height` 为物理像素。
顶层 `width`/`height` 仍是主屏尺寸，老服务端没有 `monitors` 时视为空数组。
`pointer` 在 `computer` 工具还没碰指针前为 `null`；`drag` 在发生拖拽前为 `null`，
释放后约 1.6 秒被丢弃。`action` 取 `move`、`click`、`drag`、`scroll`；`button`
取 `left`、`right`、`middle`；`progress` 从按下点的 `0.0` 到释放点的 `1.0`。

`GET /api/desktop/frame` 每次请求截取一次屏幕，返回 32 位 BMP
（`Content-Type: image/bmp`、`Cache-Control: no-store`、
`X-Content-Type-Options: nosniff`）。不带查询参数时截主屏；`?monitor=N` 截
`monitors` 中索引为 `N` 的显示器。没有后台推流。`monitor` 不是非负整数
（含负数、空值、小数或非数字）返回 `400 bad_request`；索引不存在返回
`500 internal`，`error.message` 带原因。

没有桌面面的进程（嵌入的 server、只读会话或远程会话）两条路由都返回
`501 not_implemented`。截屏失败返回 `500 internal`，`error.message` 带系统原因。
非 `GET` 返回 `405`。

### 4.100 `GET /api/sessions/{id}/pty`（WebSocket）

一条常驻交互 shell（真实 PTY：Windows 上为 ConPTY，Unix 上为 POSIX PTY），支持按键输入、
光标定位输出与尺寸调整。它与 §4.23 是不同的产品面：命令终端保留两条已记事件与逐命令
沙箱，PTY 不记录逐键事件，因此只在宿主以完全访问启动且不是远端会话时开放。

```
GET /api/sessions/{id}/pty?cols=120&rows=30
Sec-WebSocket-Protocol: h-agent.v1
```

查询参数 `cols` 与 `rows` 设置初始网格；默认 `120x30`，列钳制到 `20..400`，行钳制到
`5..200`。握手与 §4.8/§4.23 使用同一个 `ws_upgrade`。拒绝发生在升级**之前**，以 JSON
错误返回：

- `403 forbidden` —— 该宿主没有接入 PTY 工厂（沙箱化或只读服务；消息会点名完全访问与
  命令终端），或会话是 `read-only`（`"this session is read-only: switch to a wider
  permission preset first"`）。
- `404 not_found` —— 未知会话 id。
- `409 conflict` —— 会话工作区在此宿主上已不存在。

客户端 → 服务端帧：

```json
{"kind":"input","text":"ls\r"}
{"kind":"resize","cols":132,"rows":43}
{"kind":"kill"}
```

`input` 携带 UTF-8 文本（最多 64 KiB；空文本忽略），原样发给 shell。`resize` 校验与查询
参数相同的边界，越界时返回 `denied`（且不调整尺寸）。`kill` 结束 shell 进程。未知 kind、
非法 JSON、超大输入或进程写/调整尺寸失败都会回答一帧 `denied`，并保持 socket 打开。

服务端 → 客户端帧，均携带 `"protocol": 1`：

```json
{"kind":"ready","protocol":1,"pid":4242,"cwd":"C:\\work","cols":120,"rows":30}
{"kind":"output","protocol":1,"data":"<base64 bytes>"}
{"kind":"exit","protocol":1,"exitCode":0}
{"kind":"denied","protocol":1,"reason":"resize needs cols and rows within bounds"}
```

`ready` 在进程存在后发送一次。`output.data` 是合并后 PTY 字节流的带填充 base64，客户端
必须先解码字节，再解释 UTF-8 或终端控制序列。Web UI 把这条流交给按需加载的 xterm.js
做完整 VT 模拟（颜色、光标定位、备用屏幕、鼠标选择与回滚），并保留有上限的原始回放记录，
切换标签页回来时重放屏幕；轻量行缓冲仍作为零尺寸/回退渲染器。监控线程观察到进程退出时发送
`exit`。关闭浏览器 socket 会杀掉 shell（`kill` 幂等），因此关掉的标签页不会留下看不见的
shell。PTY 不写会话事件；要检查历史的客户端使用 §4.23 命令终端或事件日志。

### 4.101 `GET /api/sessions/{id}/guard`

一个会话的只读安全姿态，供护栏抽屉与会话检查器使用：

```json
{
  "sessionId": "s_…",
  "autoReview": {
    "active": true,
    "mode": "auto",
    "processCap": "auto",
    "sandbox": "full-access"
  },
  "externalHooks": {
    "files": ["…/.claude/hooks.json"],
    "hooks": [
      {"event":"PreToolUse","command":"echo pre","matcher":"shell","timeoutSec":12,"active":true},
      {"event":"SessionStart","command":"echo start","timeoutSec":600,"active":true}
    ],
    "notes": []
  },
  "terminal": {"command": true, "interactive": true}
}
```

- `mode` 是会话记录的审批模式，未记录时回落到进程的 `default_approve`；`processCap` 是
  该进程默认值。
- 仅当 `mode` 为 `auto` 且 `processCap` 不是 `never` 时 `active` 为 true。
- `externalHooks` 由 `h_agent_runtime::wiring::external_hooks::report` 生成：`files` 列出
  `.claude/hooks.json`、`.claude/settings.json`、`.claude/settings.local.json` 与
  `.codex/hooks.json` 中存在的文件（或单一的 `H_AGENT_HOOKS_CONFIG` 路径）。`hooks` 按
  `event` 再按 `command` 排序；没有 matcher 时省略。七个事件均已接入：`PreToolUse`、
  `PostToolUse`、`UserPromptSubmit`、`Stop`、`SessionStart`、`SubagentStart`、
  `SubagentStop` 都报告 `active: true`；三个生命周期事件的 command hook 可注入额外上下文
  （`SessionStart`/`SubagentStart`）或观察子代理结束（`SubagentStop`）。`notes` 只携带
  解析/读取警告，排序并去重。
- `terminal.command` 表示 §4.23 命令终端是否接入；`terminal.interactive` 表示 §4.100
  是否接入。两者都不表示当前会话一定能用 —— 只读会话的拒绝仍按路由生效。
- 未知会话返回 `404 not_found`。该路由不写入任何内容，只接受 `GET`。

### 4.102 `GET /api/memory/history`

某个 scope / workspace 的只读记忆审查，与模型工具 `history` 动作使用同一份折叠结果。查询参数：
`scope`（`global`、`project` 或 `session`，默认 `global`）与 `workspace`（`project` 填工作区，`session` 填会话 id）。

```json
{"scope":"global","workspace":"","current":[{"entry":{"v":1,"seq":3,"id":"…","ts":1794787200000,"scope":"global","workspace":"","text":"…"},"state":"current","detail":"current global memory"}],"history":[{"entry":{"v":1,"seq":1,"id":"…","ts":1794787100000,"scope":"global","workspace":"","text":"…","expiresAt":1794787160000},"state":"expired","expiredAt":1794787160000,"detail":"expired at 1794787160000"}],"path":"…/memory/memory.jsonl"}
```

`state` 为 `current`、`corrected`（带 `supersededBy`）、`forgotten`（已知时带
`forgottenAt`）或 `expired`（带 `expiredAt`）。条目按 `seq` 排序。该路由不写任何文件，只接受 `GET`。

### 4.103 `POST /api/memory/purge`

对一个 scope/workspace 的破坏性重写。请求体：`{scope, workspace?, dryRun?}`。
审查状态为 `forgotten` 或 `expired` 的条目连同它们的 forget 标记行一起从
JSONL 中删除；被更正的历史与其他作用域保留。剩余行保持顺序与 id，并从 `1`
开始重新稠密编号。`dryRun: true` 只报告数量，不动文件。重写在与写入相同的
跨进程锁内通过同目录临时文件加 rename 完成。

```json
{"scope":"global","workspace":"","dryRun":false,"removed":1,"rowsRemoved":2,"kept":4,"path":"…/memory/memory.jsonl"}
```

`removed` 是抹掉的记忆条目数，`rowsRemoved` 是随之删掉的 JSONL 行数（含 forget
标记行），`kept` 是重写后文件里剩余的行数。未知 scope 或 project 没给 workspace 返回
`422`，且不写任何东西。

### 4.104 `GET /api/memory/explain`

某个 scope/workspace 的只读「为什么召回」。查询参数：`scope`（`global`、`project` 或
`session`，默认 `global`）、`workspace`（同 §4.102）与 `query`（可选，百分号编码；
字面 `+` 不当作空格）。活条目用与模型召回同一套词法打分（`h-agent-server::memory_recall`）
排序：小写拉丁词与中文二元组命中正文者得高分在前，同分时 `seq` 新的在前；没有可用查询词时
按时间倒序，`order` 为 `newest-first`。

```json
{"scope":"global","workspace":"","query":"MSVC build","order":"relevance","entries":[{"entry":{"v":1,"seq":1,"id":"…","ts":1794787200000,"scope":"global","workspace":"","text":"the build uses MSVC"},"rank":1,"score":9,"matchedTerms":["build","msvc"],"reasons":["current","scope","query-match"]},{"entry":{"v":1,"seq":2,"id":"…","ts":1794787201000,"scope":"global","workspace":"","text":"deploy on Fridays is forbidden"},"rank":2,"score":0,"matchedTerms":[],"reasons":["current","scope","no-query-match"]}]}
```

`rank` 从 1 起；`score` 是命中词长度之和；`matchedTerms` 是正文里命中的小写查询词（已排序）。
`reasons` 每条都含 `current` 与 `scope`，再按情况带 `query-match`、`no-query-match` 或
`newest-first`。该路由只解释这一个作用域的列表（系统提示词会合并 project 与 global），
不调用 embedding 端点，不写任何文件，只接受 `GET`。未知 scope 或 project 没给 workspace
返回 `422`。

### 4.105 `GET /api/sessions/{id}/recovery`

单个会话的只读「上一轮停在哪」视图。折叠由 `h_agent_agent::recovery::recovery_preview`
对日志里最新一轮完成，所以从未跑过回合的机器也能回答；路由不写、不建文件、不加锁。
只有最新一轮还没有 `turn/end` 行时才有 `openTurn` 成员；日志不存在或没有本版本能读的记录
返回 `404 not_found`（与 `GET /api/sessions/{id}`、`GET /api/sessions/{id}/goal` 一致），
日志存在但读不了（字节不可读或记录版本更新）返回 `500 log_read_failed`。

```json
{"session":"s_01jya7c9q3r5t7v9w1x3y5z7ab","turnEnded":true,"canContinue":true,"points":[{"id":"tool:call_1","turn":2,"seq":12,"stage":"tool_dispatched","state":"unknown","summary":"tool write_file (call_1) was emitted with no recorded result; verify before re-running","canContinue":true,"canRedo":false}]}
```

`stage` 取 `planning`、`tool_dispatched`、`receipt`、`acceptance` 或 `turn`；
`state` 取 `completed`、`in_flight`、`unknown` 或 `allowed`。两个权限是分开的事实：
回复与单点上的 `canContinue` 表示运行可以往前推；单点上的 `canRedo` 表示重做该副作用
是安全的。已确认（`completed`）或结果未知（`unknown`）的工具调用永不可重做，即使运行
还能越过它继续。浏览器把未完成的停点显示在中断回合提示条里，并在其中任一点
`canRedo: false` 时于「重试上一轮」前给出核对提示。

### 4.106 `GET /api/usage`

只读的跨会话用量总览。它扫描 `<dataDir>/sessions` 下文件名（去掉 `.jsonl`）是合法会话
id 的日志，按修改时间从新到旧，最多读 200 个，并按与 `§4.67` 相同的规则折叠
（`session/start.model`、`turn/start`、`assistant/message.usage`、`compaction/end`）。
`rows` 按 `input + output` 从大到小列出会话（最多 `?limit=` 条，默认 20、上限 200；
`0` 或非整数返回 `400`）。`omitted` 是因行数上限未列出的已扫描会话数；目录里的日志
超过 200 个扫描上限时 `truncated` 为 `true`。`sessions` 目录不存在是空报告（`200`），
不是 `404`；目录存在但列不出来返回 `500 log_read_failed`。顶层 `priced` 表示服务端
是否配置了价格表；`totals`、每个 `providers` 行与每个 `rows` 行都始终带
`pricedMessages`、`unpricedMessages`，并在计价时带可选 `costUsd`（USD，按消息估算）。

`providers` 按每条 `assistant/message.usage` 之前最近一次 `request/context.provider`
归组；日志从未记录线路时归到空字符串 `""`。`turns` 是该线路有 usage 回报的去重轮数，
按 `input + output` 从大到小排序。`tools` 统计 `tool/call` 次数与 `tool/result.ok=false`
的失败次数，按调用数、失败数、工具名排序；一条 assistant 消息可以调用多个工具，
所以 token 只归到会话/模型/线路，不摊到某个工具上。`unreadable` 列出日志存在但无法
按本版本能读的格式解析的会话 id（例如记录版本更新）；它们不计入合计、模型、线路、
工具与会话排行，而不是当作 0。

```json
{"sessions":3,"unreadable":["future"],"truncated":false,"omitted":1,"limit":2,"totals":{"turns":3,"reportedMessages":3,"inputTokens":100,"outputTokens":11,"cacheReadTokens":0,"cacheWriteTokens":0,"compactions":0},"models":[{"model":"m2","sessions":1,"turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0},{"model":"m1","sessions":2,"turns":2,"reportedMessages":2,"inputTokens":40,"outputTokens":10,"cacheReadTokens":0,"cacheWriteTokens":0}],"providers":[{"provider":"line-a","sessions":1,"turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0},{"provider":"","sessions":2,"turns":2,"reportedMessages":2,"inputTokens":40,"outputTokens":10,"cacheReadTokens":0,"cacheWriteTokens":0}],"tools":[{"tool":"read_file","sessions":2,"calls":2,"failed":0},{"tool":"shell","sessions":1,"calls":1,"failed":1}],"rows":[{"session":"s_b","model":"m2","turns":1,"reportedMessages":1,"inputTokens":60,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0,"contextTokens":61,"compactions":0}]}
```

`unreadable` 列出日志存在但无法按本版本能读的格式解析的会话 id（例如记录版本更新）；
`contextTokens` 是单会话的（最后一条回报消息的上下文占用），不会在 `totals` 里相加。
设置页的「用量」分区渲染这份回复（含按模型、按线路、按工具三张表）。价格表沿用
`§4.67` 的三个 `H_AGENT_PRICE_*_PER_M` 环境变量与同一套回退算法：`priced=false` 时
不出现 `costUsd`，`pricedMessages` 为 0、`unpricedMessages` 数所有带 token 的消息；
`priced=true` 时带 token 的消息计入 `pricedMessages` 与 `costUsd`（未记录的单价按 0）。

### 4.107 `GET /api/sessions/{id}/ci`

只读的 GitHub CI 与评审视图。服务端读取已保存的 GitHub 凭据，本路由既不接收也不回显
token。

未知会话返回 `404 not_found`。`repo` 为空、`pr` 不是正整数，或 `ref` 与 `pr` 都解析
不出来时返回 `422 unprocessable_entity`。省略的 `repo`、`ref`、`pr` 回落到会话记录的
`reports/sessions/<id>/pr.json`：`repo` 依次取 `pullRequest.git.repo`、
`pullRequest.publish.repo`；`pr` 取 `pullRequest.publish.pullRequest.number`；`ref` 取
`pullRequest.publish.branch`，已知 `pr` 时再取 `pullRequest.git.branch`。服务端没有接上
进程运行器时返回 `501 not_implemented`；没有已保存 token 返回 `409 conflict`；GitHub
调用失败返回 `500`。回复把 `pr` 或 `ref` 解析到提交，读取最多 100 条 check-run（溢出由
`checksTruncated` 标记），把旧式提交状态（`legacyState`）以 source=`status` 合并进
`checks`，列出该提交最新的 10 次工作流运行；是 PR 时还返回已提交评审与等待中的评审人。
`state` 的优先级为 pending 高于 failure、failure 高于 success，没有任何回报时为 `none`；
`fetchedAt` 是 epoch 毫秒时间戳。

```json
{"repo":"owner/repo","reference":"main","sha":"abc123","branch":"main","state":"success","legacyState":"success","checks":[{"source":"check-runs","name":"build","status":"completed","conclusion":"success","url":"https://github.com/owner/repo/runs/1","startedAt":"2026-12-29T00:00:00Z","completedAt":"2026-12-29T00:01:00Z"}],"checksTruncated":false,"runs":[{"id":42,"name":"CI","event":"push","status":"completed","conclusion":"failure","branch":"master","headSha":"abc123","url":"https://github.com/owner/repo/actions/runs/42","createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T00:01:00Z"}],"pr":{"number":7,"title":"Fix CI","state":"open","draft":false,"merged":false,"url":"https://github.com/owner/repo/pull/7","branch":"fix/ci","base":"main","requested":["bob"],"reviews":[{"author":"alice","state":"APPROVED","submittedAt":"2026-12-29T00:02:00Z"}]},"fetchedAt":1700000000000}
```

### 4.108 `POST /api/sessions/{id}/ci/rerun`

请求 GitHub Actions 重跑一次工作流运行。JSON 请求体为
`{"repo":"owner/name","runId":42,"failedOnly":false,"confirm":true}`；
`failedOnly` 默认为 `false`。`confirm` 必须是布尔值 `true`：缺失、为 false 或不是布尔值
都返回 `422 unprocessable_entity`，且服务端不会联系 GitHub。未知会话返回
`404 not_found`，`repo` 为空或 `runId` 为 0 返回 `422`，没有已保存 token 返回
`409 conflict`，服务端没有接上进程运行器返回 `501 not_implemented`，GitHub 调用失败返回
`500`。`202` 只表示 GitHub 已接受重跑请求，不代表新运行已经结束。`failedOnly: true`
要求 GitHub 只重跑失败作业，否则重跑整个运行。

```json
{"repo":"owner/repo","runId":42,"failedOnly":true,"accepted":true}
```

交付面板的「CI 与评审」分区调用 §4.107，展示状态、评审队列、检查与工作流运行；它的
「重跑」按钮先展开内联确认，操作者确认后才带 `confirm: true` 发送 §4.108。同一分区
还提供评审、评论与合并：每个动作先展开内联确认，确认后才带 `confirm: true` 发送
§4.110、§4.111 或 §4.112；GitHub 拒绝时确认框与错误保持可见。评审、评论与合并要求
在线服务端接上带已保存 GitHub token 的 CLI admin；只读挂载不显示这些控件。创建 PR
表单同样会在调用 `POST /api/sessions/{id}/pr/publish` 之前要求第二次确认。

### 4.109 `POST /api/market/rollback`

```json
{"name":"alpha","snapshotId":"0001"}
```

恢复 `<market>/.previous/<name>/` 中最新的回滚快照，或可选 `snapshotId`
指定的较旧快照（`snapshotId` 来自 `GET /api/market` 的 `previousVersion`/`history[].id`，省略或为空即取最新），
返回 `200` 与 `{"name","version","message"}`（消息里点名被换下的版本），并推进能力
纪元，让下一回合加载恢复后的文件。交换前会校验选中的快照；当前安装或快照被编辑过时返回
`409` 并保持两个目录现状。比所选快照更新的快照会随被换下的安装一起丢弃，更旧的快照仍可继续回滚。
`name` 为空或缺请求体是 `422`；未知 bundle、未知快照 id 或没有快照的
bundle 是 `404`；没有 CLI 控制句柄是 `501`。回滚不会重置 `config.json` 里的插件配置。

### 4.110 `POST /api/sessions/{id}/ci/review`

提交一次 pull request 评审。JSON 请求体为
`{"repo":"owner/name","pr":7,"event":"request-changes","body":"please add tests","confirm":true}`。
`event` 必须是 `approve`、`request-changes`（或 `request_changes`）或 `comment`。
`body` 在 `approve` 时可空，但 `request-changes` 与 `comment` 必须提供非空正文；
正文上限 65536 字符，且不得包含 NUL。`confirm` 必须是布尔值 `true`：缺失或为 false
都返回 `422`，且服务端不会联系 GitHub。未知会话返回 `404 not_found`，`repo` 为空、
`pr` 为 0、未知 `event` 或缺少必填正文返回 `422`，没有已保存 token 返回
`409 conflict`，服务端没有接上进程运行器返回 `501 not_implemented`，GitHub/网络失败
返回 `500`。`200` 返回回执，`state` 取 GitHub 的评审状态（如 `APPROVED`），`url` 取
该评审的 `html_url`。

```json
{"action":"review","repo":"owner/repo","pr":7,"state":"APPROVED","url":"https://github.com/owner/repo/pull/7#pullrequestreview-1","sha":"","message":""}
```

### 4.111 `POST /api/sessions/{id}/ci/comment`

在 pull request 上发表一条会话评论。JSON 请求体为
`{"repo":"owner/name","pr":7,"body":"thanks","confirm":true}`；`body` 必填，同样受
65536 字符与禁止 NUL 的限制。确认要求、`404`、`422`、`409`、`501`、`500` 与 §4.110
相同。`200` 返回回执，`state` 为 `"created"`，`url` 取评论的 `html_url`。

```json
{"action":"comment","repo":"owner/repo","pr":7,"state":"created","url":"https://github.com/owner/repo/pull/7#issuecomment-1","sha":"","message":""}
```

### 4.112 `POST /api/sessions/{id}/ci/merge`

合并一个 pull request。JSON 请求体为
`{"repo":"owner/name","pr":7,"method":"squash","confirm":true}`；`method` 可省略，默认
`merge`，只能是 `merge`、`squash` 或 `rebase`。确认要求、`404`、`422`、`409`、`501`、
`500` 与 §4.110 相同。`200` 返回回执：GitHub 报告 `merged: true` 时 `state` 为
`"merged"`，否则为 `"not-merged"`，并带上 GitHub 的 `sha` 与 `message`。草稿 PR、
冲突分支与仓库规则会被 GitHub 拒绝并表现为 `500` 失败。合并无法通过本 API 撤销。

```json
{"action":"merge","repo":"owner/repo","pr":7,"state":"merged","url":"","sha":"abc123","message":"Pull Request successfully merged"}
```

### 4.113 `POST /api/sessions/{id}/subagents/{child}/retry`

用已结束子代理自己日志里的首条用户指令、目录或描述符里的标签、目录里的模式以及描述符里的工具
白名单（重新渲染为 `--tools`；空白名单变成 `none`），新建一个子代理重跑。旧子代理日志只读，
新子代理拿到新的 id、同级名字和目录行。`202` 返回与 `POST /api/sessions/{id}/subagents` 相同的形状：
`{"session","child","name","accepted","log"}`。`404` 表示父会话或子代理关系未知；`409` 表示
子代理仍在运行或日志里没有可重放的指令；`422` 表示原来记录的工具已不可用；`501` 表示服务端
没有进程启动器。

### 4.114 `POST /api/teams/{board}/tasks/{id}/reopen`

清空一个 `in_progress` 任务的认领者与租约并退回 `pending`，好让服务重启或崩溃后留下的旧板
可以通过 `POST /api/teams/{board}/retry` 重新接管。尝试次数保留，下次认领仍受 `maxAttempts`
约束。`200` 返回与入队、重试相同的任务形状（`{"board","id","subject","status","owner",
"blockedBy","waitingOn","missing","attempts","lastError","maxAttempts","ready"}`）。`404`
表示看板或任务未知；`409` 表示任务状态不是 `in_progress`（失败任务走重试路由）；`501` 表示
服务端没有进程启动器。

## 5. 错误信封

每一个带正文的非 2xx 响应都恰好使用这个形状：

```json
{
  "error": {
    "code": "not_found",
    "message": "session s_01jya7c9q3r5t7v9w1x3y5z7ab does not exist",
    "details": {"sessionId": "s_01jya7c9q3r5t7v9w1x3y5z7ab"}
  }
}
```

| 成员 | 类型 | 出现 | 含义 |
| --- | --- | --- | --- |
| `error.code` | 字符串枚举 | 总是 | 稳定的机器可读错误码，`snake_case`。 |
| `error.message` | 字符串 | 总是 | 给人看的，单行，英文，无堆栈跟踪。 |
| `error.details` | 对象 | 为空时省略 | 结构化上下文；形状因错误码而异，且可能增长。 |

错误码及其 HTTP 状态：

| `code` | 状态 | 何时 |
| --- | --- | --- |
| `bad_request` | 400 | JSON 格式错误、成员缺失/无效、查询值非法。 |
| `protocol_required` | 400 | `/api/*` 请求缺少 `X-H-Agent-Protocol`。 |
| `protocol_unsupported` | 400 | 头存在，但不是服务器讲的版本。 |
| `unauthorized` | 401 | 令牌缺失/错误。 |
| `forbidden` | 403 | 非回环地址的对端，或 POST 上坏的 `Origin`。 |
| `not_found` | 404 | 未知的会话、审批或路径。 |
| `method_not_allowed` | 405 | 已知路径、方法不对；响应携带 `Allow`。 |
| `conflict` | 409 | 状态不允许该动作（已结束的会话、已回答的审批）。 |
| `unsupported_media_type` | 415 | 请求体不是 UTF-8 JSON。 |
| `unprocessable_entity` | 422 | 合法 JSON，但语义上不可用。 |
| `precondition_required` | 428 | 缺少 `Idempotency-Key`。 |
| `rate_limited` | 429 | 请求太多；`Retry-After` 以秒计。 |
| `internal` | 500 | 意外失败。永不泄漏内部信息。 |
| `not_implemented` | 501 | 路由存在，但这个进程没有接上（例如内嵌服务器里的 provider 写路由）。 |
| `log_read_failed` | 500 | 日志读不了（损坏或不可读的会话文件）；`details` 指出哪里失败了。 |
| `unavailable` | 503 | 正在启动或正在关闭。 |

> **实现状态——一处未了的偏差。**
>
> 1. `internal`：实际发布的取值是 **`internal_error`**（`protocol::code::INTERNAL`），而
>    JSON 编码失败的兜底也使用字面量 `"internal_error"`。上面的契约文本说的是 `internal`；
>    代码说的是 `internal_error`，而改名会打坏每一个按已发布行为写的客户端，所以表里的
>    取值才是客户端实际会收到的。
> 2. `rate_limited` / `429`：**在 W6 里实现了。** 只有
>    `POST /api/sessions/{id}/messages` 受限。预算是按*会话*算的（不是按对端：监听器只绑
>    回环地址，而一个浏览器标签页就是一个会话），默认是一个固定窗口 **120 轮每 60 s**
>    （`h_agent_server::RateLimit::default()`）。响应携带 `Retry-After: <seconds>`，向上取整
>    且永不低于 `1`，外加 `details: {sessionId, limit, windowSeconds, retryAfterSeconds}`。
>    被拒绝的请求**什么都不**追加——计数发生在状态检查之后、第一个事件之前，所以客户端可以
>    靠读日志区分“被拒绝”与“被接受”。因其他理由（`409`、`503`）被拒绝的请求不消耗预算，
>    所以重试一个坏请求仍然会显示它的错误。`RateLimit::disabled()` 是给那些自己驱动服务器
>    的调用方（e2e 脚手架、基准测试）用的，它们知道自己这边的速率。
>
> `method_not_allowed` 曾经是第 1 号偏差：`405` 的回答曾经发的是 `bad_request`。在 M7 修好
> 了——`h_agent_protocol::code` 现在有这个常量，三个地方都在用它。
>
> §2 与 §3 很晚才补上两个浏览器机制：外壳为打印出来的 `?token=` URL 设置 `h_agent_token`
> cookie，而 WebSocket 握手可以用 `h-agent.v1` 子协议而不是 `X-H-Agent-Protocol` 来表明它的
> 版本。两者都不是线协议偏差——两个都是增量的，而不带任一信号的握手仍然是 `400`。它们存在
> 是因为更早的文本描述了一个任何浏览器都做不出来的浏览器流程：在这些落地之前，UI 的流在
> 真实的 Edge 窗口上对着 `401` 永远重试。
>
> 上面的 `log_read_failed` 直到 M7 才出现在这张表里；服务器在 `500` 时发出它，而契约当时
> 没有给它名字。

客户端必须按 `error.code` 分支，绝不按 `error.message`。可以新增错误码；未知的错误码必须按
它们的 HTTP 状态类别处理。

---

## 6. 兼容性与版本管理

- 协议 **1** 只做增量。新的路由、新的响应成员、新的事件类型和新的 `error.code` 取值都是
  兼容的，不提升版本号。
- 破坏性改动（删除/重命名成员、改变类型或语义、改变状态码、丢掉一个路由）需要
  `X-H-Agent-Protocol: 2`，以及一个有文档记载的重叠窗口，在窗口里服务器同时接受两个头值。
- 响应可以随时增加成员；客户端必须忽略未知成员。客户端不得因为未知的事件 `type` 而失败
  （它是透传的）。
- 带认证的 `/healthz` 响应里的 `version` 字段是构建版本（`1.0.1` 那种）而**不是**协议版本；不要用
  它来开关特性。
- 规范在它明确的地方是权威，但最终的实现加上它的一致性测试才是真相（`AGENTS.md`）：当
  它们不一致时，在修代码的同一次改动里修这份文档。

### 这份契约怎么被验证

事件格式有这份文档要求的那套数据驱动用例（`tests/conformance/cases/events/*.json`）；HTTP
面没有。今天存在的东西，以及它们在哪：

1. `internal/server/*_test.go` ——每个路由用 `httptest` 驱动的请求/响应测试（`api_test.go`、
   `sessions_test.go`、`messages_test.go`、`approvals_test.go`、`turncontrol_test.go`、
   `static_test.go`、`intake_test.go`），包括 `405` + `Allow` 的用例和幂等重放的用例。
2. `internal/server/wsclient_test.go` ——一个真实的 WebSocket 客户端跑在手写的升级之上，
   断言帧顺序（snapshot → events → deltas）。
3. 经由 API 的 fixture 重放是被间接覆盖的：events 路由返回原始的日志行（该行的
   `json.RawMessage`），而 `internal/session` 的测试已经钉住了那些字节。
4. 幂等测试是存在的：带同一个 `Idempotency-Key` 的第二次 `POST …/messages` 什么都不追加，
   并回答 `deduplicated: true`（`messages_test.go`）。

相对于上面的计划仍然缺什么：`tests/conformance/cases/http/` 不存在，所以没有语言中立的 HTTP
用例语料，也没有 golden 的 WebSocket 记录 fixture 文件。`internal/server/README.md` 记录了
这份契约留待决定的实现决策。
