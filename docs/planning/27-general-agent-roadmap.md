# 27 通用 Agent 完善路线

**状态：Wave 0 已落地（2026-12-04）：离线 G1–G8 fixture 卡、`h-agent eval --general`
离线自检、`--general --live` 真实模型运行、`--repeat`/`--baseline` 稳定性与基线比较、
`--history`/`--trend` 归档与趋势、`--gate` 回归门禁、`--brief` 失败改进简报、
`h-agent self repair` 的隔离工作树修复循环、`h-agent self cycle` 的评测到修复编排、
`h-agent self evolve` 的全量卡集回归门禁与修复编排、`h-agent doctor` 的通用能力段都已
落地。8 卡单轮是 8/8，`--repeat 3` 是 23/24（G6 抖动），所以卡与 runner 算落地，稳定性
还不算通过。2026-12-26 卡集已扩到 G1–G8 + G10–G14 共十三张（新增 G11 冲突口径研究、G12 定向改稿、G13 含重复键/退款/空值的对账、G14 断点续跑）；
下文 8 卡数字保留为 2026-12-04 的基线，不是九卡结果。Wave 2 的 Office 原生 CLI 已落地
DOCX/XLSX 读写与 PPTX 标题/要点读写，其余未开工。**
**基线：`b4a8f1c`（Wave 0 之前的仓库基线）。**

这份文档回答一个问题：`H-Agent` 已经是一个能干活、也能写代码的本地 Agent 宿主，离“通用
Agent 工作台”还差什么，按什么顺序补，怎样才算补完。

它不重复 [26 号文档](../records/26-agent-console-admin.md) 的七类管理面缺口，也不重复
[agent 缺口](agent-gaps.md) 的 DSH 对标账。26 号管“控制台按钮对应的写路径”，
agent-gaps 管“相对 DSH 的 agent 执行层”；这篇管“面对研究、文档、数据、浏览器、
长任务这些通用场景，产品还缺哪条闭环”。

## 0. 先定义“完善”

“通用”不等于“功能名词齐全”。本计划用下面八张任务卡做验收，能独立做完并交付才算数：

| 编号 | 任务类型 | 完成的样子 |
| --- | --- | --- |
| G1 | 研究型 | 从多个来源检索、阅读、去重、引用，产出带出处的研究报告 |
| G2 | 文档型 | 读写 `.docx`/`.xlsx`/`.pptx`/PDF，产出能被 Office 打开的文件 |
| G3 | 操作型 | 用浏览器/桌面/终端完成多步操作，失败能停、能恢复、能解释 |
| G4 | 数据型 | 读 CSV/JSON/SQLite，做计算、图表和结论，数字可复算 |
| G5 | 长任务型 | 跨轮、跨进程推进，可中断、可恢复、可验收，不丢事件 |
| G6 | 表格型 | 生成带公式的 XLSX，读回 sheet/行/单元格，数字可复算 |
| G7 | 对账型 | 读两个来源，比出冲突与单边项，产物逐字段可复算 |
| G8 | 边界型 | 输入缺失时如实报告，不编造产物，也不假装完成 |

每条任务还必须满足四个横向条件：

1. **可中断**：用户能停下，停下后日志能说明停在哪一步。
2. **可恢复**：进程崩溃或重启后，不会重复执行有副作用的工具，也不会假装完成。
3. **可审计**：用了哪个模型、哪条线路、哪些工具、花了多少 token，都能从日志或
   trace 里读出来。
4. **可验收**：产物能被打开、被引用、被复算，而不是只在聊天里说“已完成”。

反例：能聊天但拿不出文件，不算完成；能跑 demo 但崩溃后状态丢失，不算完成；
能调浏览器但没有权限边界，不算完成。

## 1. 现状判断

### 1.1 已经强的部分

| 层 | 现状 | 证据 |
| --- | --- | --- |
| Agent 循环 | 常驻 `Agent`、持久 inbox、hooks、取消原因、目标与定时任务 | `crates/agent`、`crates/goal`、`crates/schedule` |
| 工具面 | 26 个无条件工具（含 `data_inspect`、`data_query`、`chart`、`office_read`、`office_write`、`office_edit`、`office_merge`、`office_split`），另有 browser、computer、pty、lsp、job、subagent、team 等条件工具 | `crates/tool/src/builtin/`、`GET /api/control/capabilities.ts` |
| 扩展 | 技能、专家、MCP（含 resources/prompts/OAuth）、插件、市场安装 | `crates/skill`、`crates/mcp`、`crates/plugin`、`crates/market` |
| 记忆 | 词法检索与可选 embedding 召回、记忆工具、分层 `AGENTS.md` | `crates/cli/src/memory/`、`crates/agent` |
| 多代理 | 子代理目录/续跑/中断/工时投影、团队任务板与 worker | `crates/subagent`、`crates/team` |
| 工作区 | checkpoint、worktree、verify、PR 草稿/发布、远端 SSH 与远端文件面 | `crates/tool/src/builtin/`、`crates/cli/src/delivery/pr_cmd.rs` |
| 界面 | 会话、转录、审批、工作台、文件、终端、浏览器、交付验收、目标/定时 | `web/src`、`docs/records/25-agent-console.md` |
| 运维 | 单二进制、事件日志、SQLite 可重建索引、trace/eval、doctor | `crates/session`、`crates/store`、`crates/cli/src/admin/doctor.rs` |

### 1.2 仍然不完整的部分

| 能力 | 现在到哪 | 缺口 |
| --- | --- | --- |
| 持久执行 | `h-agent web` 每会话一个常驻宿主；CLI 单命令仍是一次性进程；会话租约默认用跨进程 OS 文件锁、owner 隔离与单调 `epoch`，并发宿主按 epoch 接管旧宿主；共享 `<dataDir>` 的多机部署可设 `H_AGENT_SESSION_LEASE_MODE=shared`（`H_AGENT_SESSION_LEASE_TTL_MS` 默认 30000）改用 `<dataDir>/leases/<id>.shared/` 下的不可变 epoch 文件 + owner token + TTL 心跳 + 最高 epoch 栅栏，2027-01-01；同批增补 `H_AGENT_SESSION_LEASE_MODE=rpc` + `H_AGENT_SESSION_LEASE_URL` 的 HTTP 协调器租约与独立二进制 `h-agent-lease-coordinator`，单协调器内存权威、token 鉴权、心跳续租与 epoch 栅栏），释放/过期后下一宿主原子 create-new 下一 epoch（2027-01-01）；宿主重启会把崩溃遗留的 `turn/start` 合成 `turn/end(interrupted)` 并在模型下一次看到 `[tool result interrupted]` 合成结果；`storage.autoResumeInterrupted` 可自动续跑；副作用幂等 receipt 已覆盖 `shell`/`job` start/`present`/`fs_write`/`fs_edit`/`fs_apply_patch`/`office_write`/`office_edit`/`office_merge`/`office_split`/本地 `worktree` create·remove·merge·reclaim/远端 `worktree` create·remove/`computer` 输入动作 move·click·drag·scroll·type·key（2026-12-31）/`browser_session` navigate·click·type·press·screenshot（2027-01-01）/MCP 非只读远端工具与 `transcribe`/`image_gen`/`email` send（2027-01-01，共用 `IdempotentTool`） | 仍缺：共享文件租约依赖共享文件系统 create-new/rename 原子与主机时钟大致同步；RPC 租约默认是单协调器内存权威（重启丢状态并挡住全部宿主），2027-01-02 起可用 `h-agent-lease-coordinator --state-file <path>`（或 `H_AGENT_SESSION_LEASE_STATE_FILE`）原子持久化每次 acquire/renew/release 并在启动校验恢复（含释放/过期墓碑保持 epoch 单调）；并新增 `--peers <url,...>` / `--advertise <url>` 的 Raft 风格复制集群模式（领导者选举、日志复制、多数派提交、跟随者转发、少数派拒绝服务，2027-01-02），不再是单协调器；2027-01-02 起支持已提交日志前缀的压缩与落后跟随者的快照安装（阈值 32 条，`POST /raft/snapshot`，状态文件带 `snapshotIndex`/`snapshotTerm`），并支持 `POST /raft/membership` 单节点增删成员与 `--join` 非投票 joiner 新节点接入（成员列表随状态文件/快照持久化）；2027-01-02 起成员变更走联合共识两阶段（`jointMembers` 过渡 + 换届后新领导者自动补提最终配置）并加入 `/raft/prevote` 预投票；但仍是自研简化实现，未做自动重试/批量变更、流水线复制、Leader Lease 或真实跨机网络联调；明文 HTTP 仅限回环/可信内网或前置 TLS 隧道；崩溃恢复本身仍是单会话日志语义 |
| Provider/模型 | CLI 可登录、可切换、可 fallback；设置页可读快照、切换已有凭据线路/账号、写 API key、启动浏览器 OAuth、发一次最小真实探测、逐线路/账号查询模型目录；每条内置线路的每个账号有独立令牌文件 | 无（模型目录 2026-12-28 已落地；成本/上下文见用量总览） |
| Office | 原生 `h-agent office` 已能读写并原地编辑 DOCX/XLSX/PPTX；DOCX 图片、页眉页脚、批注、模板填充、合并/拆分（CLI 与 `office_merge`/`office_split` 模型工具）、`office convert` 批量转换（本机 LibreOffice，文件/目录递归，PDF/PNG/DOCX/ODT/XLSX/ODS/PPTX/ODP），XLSX 列宽/表头/冻结/数字格式（`numberFormats`）、PPTX 备注/内嵌图片/表格与 `office_*` 工具面已落地，`office_edit` 支持同段落内跨 run 文本替换（2026-12-29）；`office merge` 已支持追加富部件 DOCX（图片/外部超链接/批注/页眉页脚复制部件并重绑关系、冲突样式导入 `MergedN_<styleId>`、批注 id 重编号、每文档独立节，2026-12-29；书签 id/名称重映射并同步内部锚点、脚注/尾注合并重编号、编号定义合并重编号、域与正文节内分节符原样保留、修订保留并全包统一重编号（正文/批注/脚注尾注/页眉页脚）、文本框与 AlternateContent 保留并补根命名空间、嵌入对象复制 `word/embeddings/*` 并重绑关系、图片项目符号重编号并复制图片，2026-12-30）；XLSX 合并（2026-12-30，2027-01-02 起导入追加表的单元格/行/列样式与数字格式并重映射引用，复制外部超链接、同表 `location` 链接与表格部件）与 PPTX 合并（2026-12-31，2027-01-02 起复制图表及嵌入工作簿/图表样式）已落地（`office_merge` 按输出扩展分派；PPTX 同名版式复用、缺失版式连同母版/主题导入，复制图片/备注/图表，拒绝 SmartArt/音视频/OLE）；`doctor` 报 native | 未知包部件与不支持的关系仍返回 `office_unsupported`；转换依赖本机 LibreOffice |
| 数据 | `data_inspect` 描述表、`data_query` 过滤/分组/聚合/排序（均支持 CSV/TSV/JSON/JSONL/Markdown 与 SQLite 表/视图只读读取，SQLite 另支持单条只读 SQL）、`chart` 纯 Rust 写 SVG/PNG，可经 `present` 交付 | 无（PNG 图表 2026-12-28 已落地；PNG 文本限内置 ASCII 字体） |
| 研究 | 已落地 `research`（查询计划、两轮编排、正文降噪、URL 与正文去重、编号引用、PDF 文本层、同站链接；2026-12-31 起支持 `search.fallbacks` 多源并行检索与按 URL 合并；同日起 HTML 来源先经 `article_text` 取 `article`/`main` 正文或去站点外壳，再节选；2027-01-01 起 `article_text` 在无 `article`/`main` 时改用容错元素树做 Readability 风格打分（段落字数/逗号/段落数/class-id 正负线索/链接密度，评论与侧栏类降权）选主正文块；同日起每轮命中按域名类别预排序（政府/教育/军政/政府间域名优先，其次 Wikipedia 与参考文档，HTTPS 同类别加分，同分保持原顺序；2027-01-01 起 `web_fetch` 与 `research` 接受可选 `headers` 映射（最多 16 项，拒绝 Host/Content-Length/Transfer-Encoding/Connection/Upgrade 与 CR/LF，跨源重定向丢弃凭证）以访问需显式 Cookie/Authorization/API-key 的站点；`research` 每个成功来源新增 `Quality: N/10 (label; page-level heuristic)`，按正文长度、`article`/`main` 结构、标题与段落、发布时间线索和链接密度打分；2027-01-01 起新增交互式浏览器登录：`h-agent auth browser login|list|logout` 用可见 Chromium + 持久 profile 人工登录后经 CDP 导出 cookie 到 `<dataDir>/web-auth/<name>.json`，`web_fetch`/`research` 以 `auth` 参数按域/path/secure/过期时间匹配发送 cookie；2027-01-01 起第二轮支持 LLM 自主提问：宿主在 `BuildOptions.model` 非空时接入 `LlmResearchPlanner`，用当前 provider/model（无工具、严格 JSON、≤2 条、≤200 字符、去重并排除已搜计划）根据原问题与首轮节选生成后续查询，模型失败或非法 JSON 回退词项启发式并在报告 Notes 与 2027-01-01 起新增语义评判 `research_judge`：宿主在 `BuildOptions.model` 非空时接入 `LlmResearchJudge`，用当前 provider/model（无工具、严格 JSON）按标题/URL/摘要对每条查询前 4 个候选评 0-10 相关性与权威性并据此稳定重排、对全部抓取的成功非重复来源按标题/URL/节选评 0-10 证据质量（逐页全量评分，部分响应回退），不可用或非法 JSON 回退域名类别/结构启发式并标 `meta.rankingSource`/`meta.qualitySource`/`meta.judgeFallback`；2027-01-01 起 `article_text` 升级为静态 Readability：段落评分传播、class/id 属性解析、负向容器让位、兄弟块聚合、内部 share/related 控件清理与注释移除） | 2027-01-02 起，`research` 与 `web_fetch`（非 raw）对静态正文不足 400 非空白字符且含 `<script>`/`<iframe>`/声明式 shadow root 的 HTML 薄壳，在本地 Node 22 + Chromium 可用时自动经 `browser_helper.mjs --render` 重新加载，把渲染后的 DOM（开放 shadow root 与同源/srcdoc iframe 原地拼平）交回 `article_text`，报告标 `Rendered` 行与 `meta.renderedSources`；携带页面请求头/登录 cookie。边界：`article_text` 本身仍是静态抽取；无 Chromium/Node 或静态正文已足够时不渲染；封闭 shadow root 由加载前 `attachShadow` 钩子记录（顶层文档与暂停的跨源 iframe 目标都安装，跨源目标经 `Target.setAutoAttach` 在脚本执行前钩住再恢复），声明式 `<template shadowrootmode="closed">` 根由 CDP `DOM.getDocument(pierce:true)` + `DOM.resolveNode` 在顶层与已附加跨源 iframe 会话中读取并替换占位符，跨源 iframe 最多 8 个且递归包含嵌套帧，从主世界/隔离世界/已附加 CDP target 拼平；携带的请求头只作用于顶层源文档/同源文档，不发给跨源资源；默认自动渲染不点击、不等待选择器（`web_fetch` 可传显式 `actions` 做 wait/click/type/press，见本页 2027-01-02 受控交互增补），加载后最多 6 步有界滚动触发懒加载，并在最多 5s 预算内按网络空闲与 DOM 稳定自适应等待（不少于约 800ms）；渲染输出受 2M 字符、4 MiB stdout、12s 超时上限
| 通信/日程 | 内置 Google Workspace MCP 预置（Gmail、Calendar、People API）、Microsoft 365 Work IQ 单端点预置（2027-01-01）与本地 `email` IMAP/SMTP 工具（2027-01-01，环境变量配置、隐式 TLS 或 STARTTLS、可选显式 `none` 明文、私有 CA、`list`/`search`/`read`/`send`，2027-01-01 增补附件收发、`draft`、`mark`、`move`、`delete`、`attachment` 保存、SMTP `AUTH PLAIN`、HTML 发信/草稿、`search` 查询语法与 OAuth `XOAUTH2`），按只读/读写分权，写操作审批 | 本地 IMAP/SMTP：支持 `H_AGENT_EMAIL_OAUTH_TOKEN` 的 SASL XOAUTH2（IMAP 两步续行并确认错误 challenge，SMTP 初始响应与 334 空行收尾，token 脱敏、与密码二选一）；`move` 按 `CAPABILITY` 选择 `UID MOVE` 或回退 `UID COPY`+`UID STORE \Deleted`+expunge（`UIDPLUS` 用 `UID EXPUNGE`，否则 `EXPUNGE`），`delete` 在无 `UIDPLUS` 时回退邮箱 `EXPUNGE`，主机支持方括号/裸 IPv6；但未做真实账号联调；已内置 refresh_token 换取 access_token（`H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN` + `H_AGENT_EMAIL_OAUTH_TOKEN_URL` + `H_AGENT_EMAIL_OAUTH_CLIENT_ID`，可选 secret/scope，内存缓存至近过期）与 `h-agent auth email login|status|logout` 交互式登录（授权码+PKCE 及 `--device` 设备码流程，Google/Microsoft 预设，保存 `<dataDir>/email/oauth/<profile>.json` 供工具读取；Windows 用 DPAPI 封装、其他平台 0600 明文）；M365 仅配置预置，未做真实租户 OAuth/在线 MCP 调用；Google 与 M365 均未做真实账号联调 |
| 记忆 | 能读、能召回、能写；已落地自动提取（带来源会话与置信度）、去重与近义归并、冲突替换（`supersedes`）、显式整理（`compact`）、物理清理（`purge` / `POST /api/memory/purge`，原子重写抹掉 forgotten/expired 并稠密重编号）、面板改写/搜索/历史记录/来源/置信度/过期显示与“清理历史”入口、作用域（`global`/`project`/`session`）、类型（`fact`/`todo`）与 TTL（`ttlSeconds`/`--ttl-seconds`）、召回解释（`GET /api/memory/explain` 与面板“为什么召回”：名次、命中词、原因码，词法打分与模型召回共用 `h-agent-server::memory_recall`）、项目知识索引（模型工具 `knowledge_search` 检索工作区文档、技能说明与历史会话，每条带来源/引用/行号/片段/命中词，不把整库塞进 system prompt） | 检索默认词法打分（向量检索是 `memory.embedding` 可选项）；启用后以 `<dataDir>/memory/embeddings.json` 作为有上限的派生向量缓存（模型+文本 FNV 哈希键、4096 项/16 MiB，不保存原文，跨查询与进程复用，损坏/不可写时重算），2026-12-30；2027-01-01 增补内置离线哈希向量后端 `endpoint:"local"`（词元+字符 2/3-gram 带符号特征哈希 256 维、L2 归一化、无网络/无模型文件/无 key，结果 `meta.retrieval=hybrid-rrf-local`），同期新增确定性多表 LSH ANN 索引（`crates/cli/src/memory/memory_ann.rs`：固定种子 SplitMix64 生成 8 表×8-bit 稀疏带符号随机投影，候选数 ≥96 启用、小于 96 保持精确余弦，未命中条目按原序排在候选后，索引每次请求重建不落盘）；仍是哈希模糊向量而非神经网络语义模型，默认窗口 64 条因此常规仍走精确余弦 |
| 多代理控制 | 后端 runner/team 已有；会话队列可查看/撤回/排序/暂停；worktree/checkpoint 有服务端路由与面板；会话页可新建子代理（one-shot/continuable，可选工具/交接单）、对 `continuable` 追加一轮、写取消标记、对已结束子代理一键重试（新子代理复用原指令/标签/模式/工具，2026-12-29），可派工/停止本进程启动的团队，团队停止会先写 runner 取消文件；子代理面板显示逐行计时与累计工时/轮数/进行中汇总；团队板对重启/崩溃后卡在 `in_progress` 的任务提供操作者「重新打开」（清空认领回 pending，2026-12-29）；服务端派工/重试团队默认带 5 分钟租约，runner 心跳续租、重跑自动回收过期认领，并先自动重新打开旧运行器留下的无租约 `in_progress` 认领（`Board::recover_unleased_claims`，记 `lastError`、推进 revision 使旧 owner 无法覆盖，2026-12-30）；Morrow 详情挂载在数据源提供写方法时已接线团队板写控件（派工/停止/重跑/入队/重试/重新打开），只注入读方法时不画写控件（`MorrowHostDetails.test.tsx`） | 本行原缺口已收口；无剩余缺口 |
| 扩展管理 | CLI 有插件脚手架/启停与 market 安装、校验、卸载、回滚；设置页把「能力总览、技能、MCP、插件市场」拆成独立节。技能可新建、删除（二次确认与根内校验）、在系统里打开文件/目录、启停、安装、编辑名称/说明/正文/高级 frontmatter 与扫描根，并显示扫描告警和跳过项；MCP 可启停、添加、编辑（含条目 ID 迁移）、删除、真实连接探测并列出工具、查询令牌状态并在后台启动/退出 OAuth；配置变更后下一回合重建宿主工具表，正在执行的回合保留旧工具。MCP 条目支持 `allowedTools`/`deniedTools` 单工具白黑名单（2026-12-29，Deny 优先，首轮注册与桥刷新都过滤，CLI 用 `--allow-tool`/`--deny-tool`），运行时装配与探测的每次连接尝试写入 `<dataDir>/mcp/connections.jsonl` 持久日志（最多 200 条，含状态/失败原因/隐藏工具数，不含密钥），设置页可编辑两份列表、标记被隐藏工具并按需读取连接日志，CLI 有 `h-agent mcp log`，服务端有 `GET /api/mcp/log`。市场有已安装列表、索引搜索、安装与卸载，2026-12-29 起在浏览器展示作者/主页/来源/短摘要/类型/签名状态，升级按二次确认强制替换并在失败时保留旧版本、重读安装列表显示错误，成功替换保留最多 5 个版本快照（`<market>/.previous/<name>/snapshots/<id>`），`POST /api/market/rollback` 可回滚到最新或指定 `snapshotId`，CLI 支持 `--snapshot <id>`，面板列出多个历史版本逐个二次确认；回滚不重置插件配置。设置页插件节也接了 `POST /api/plugins/import`（2026-12-29）：可填服务端本地目录/压缩包或远程 npm/git/tarball 规格先检查再安装，检查结果展示名称/版本/描述、规范化权限声明、包内文件清单（不含 `.git`，最多 500 项并标记截断）、上下文/技能/命令/专家提示词预览（最多 12 项、每项 4000 字符并标记截断）、技能/专家/MCP 服务、兼容缺口、告警与跳过项；原生 UI 插件必须单独勾选信任确认后才允许安装，安装后重扫目录并通知面板刷新。 | 提示词预览只覆盖上下文、技能、命令与导入专家（不展开脚本/运行时源码）；生成适配器与兼容 shim 属于兼容报告范畴，文件清单只列包内文件；签名依赖操作者本地可信密钥环；`market keygen` 可生成混合 Ed25519 + ML-DSA-65 密钥与可信密钥环，`market sign` 可为索引内 bundle 写入并自验签混合签名（2026-12-30，私钥文件 Unix 0600，拒绝覆盖已有密钥）；可信密钥环支持可选 `expiresAt`（UTC `YYYY-MM-DD` 到期当日及之后失效）与 `revoked`（`true` 拒绝旧 bundle），非法日期拒绝整环，过期/吊销统一报 `ERR_SIGNATURE_KEY_INACTIVE`，2026-12-30；`market keygen --expires YYYY-MM-DD` 写入到期日，`market keyexpire <id> <date>` / `market keyrevoke <id>` 可校验后原子改写已有密钥环（2026-12-30）；`market publish <dir> --out <dist> --base-url <url> --key <file>` 递归批量打包、生成索引并签名且拒绝覆盖已有索引（2026-12-30，本地/CI 可一步发布）；`.github/workflows/market.yml` 手工触发构建 CLI、从 `MARKET_SIGNING_KEY_JSON` secret 写临时私钥、执行 publish、`always()` 删除私钥并上传 artifact，可选 `deploy_pages` 部署 GitHub Pages（2026-12-30） |
| PR/CI | CLI 能 verify、生成/发布 PR，并可用 `h-agent github ci status|rerun|review|comment|merge` 读取 PR/评审/check-run/工作流运行，在显式 `--yes` 后重跑工作流、提交评审、发表评论或合并 PR（`--event` / `--body` 或 `--body-file` / `--method`，2026-12-29）；`verify`/`pr` 的结果写到 `<dataDir>/reports/sessions/<id>/`；会话页与团队面板的交付面板已有 verify/PR 草稿/发布表单（两步确认）与「CI 与评审」分区（状态、评审队列、check-run、工作流运行，重跑需内联二次确认；评审、评论与合并也各需内联二次确认）；服务端有 `GET /api/sessions/{id}/ci`、`POST /api/sessions/{id}/ci/rerun`、`POST /api/sessions/{id}/ci/review`、`POST /api/sessions/{id}/ci/comment`、`POST /api/sessions/{id}/ci/merge` | 真实 GitHub 网络调用已有本地回环真实 HTTP socket 集成测试（覆盖状态读取、重跑、评审、评论、合并与 401 不泄漏 token，2026-12-31），并用本机凭据对 `haijiawe/H-Agent` 的 `master` 成功执行只读 `h-agent github ci status --json`；真实写操作未对线上仓库执行（只在本地 HTTP 桩验证）；PR 写操作只支持已保存凭据，Draft PR、冲突分支与仓库规则由 GitHub API 拒绝；Morrow 详情挂载的团队板写控件已接线（只注入读方法时不画写控件，见增补）；发布仍由本机 CLI 进程执行 |
| 浏览器/桌面 | Chromium、Windows full-access 可用；`auth browser login` 另支持 Firefox（2027-01-02，`--browser firefox` 关闭浏览器后读 `cookies.sqlite`）与 macOS Safari（2027-01-02，`--browser safari` 读 `Cookies.binarycookies`）；桌面支持多显示器枚举、按显示器抓屏与相对坐标输入，Web 只读投屏可按屏切换并读取 `monitors`；`computer` 观察时记录显示器布局指纹（索引/主屏/矩形）与 OS 显示器事件序号，隐藏顶层窗口监听 `WM_DISPLAYCHANGE` 与显示器接口热插拔事件，布局或事件变化后下一次破坏性输入前要求重新观察，`monitors` 返回 `meta.layout`/`meta.displayEvents`（2027-01-01） | Safari 仅 `auth browser login` 且仅 macOS（未做真实 macOS Safari 往返）；`browser_check`/`computer` 仍仅 Chromium；桌面仅 Windows |
| 多模态 | 能读图（`read_image` 可选本机 OCR：Tesseract TSV 或 `H_AGENT_OCR_CMD`，输出逐行文本、坐标框与置信度）、PDF 文本、媒体元数据/抽帧/ASR 接线；`transcribe` 一等转写工具已落地（2026-12-29，经 `H_AGENT_ASR_CMD`，长音频分段 + 时间戳，`asr_unavailable`/`asr_failed`）；`image_gen` 本机图像生成/编辑已落地（2026-12-29，经 `H_AGENT_IMAGE_CMD`，临时文件校验真实图片后发布，`image_unavailable`/`image_failed`/`image_exists`）；`video_understand` 一等视频理解工具已落地（2026-12-29，读 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS 容器信息，经本机 ffmpeg 按时间点抽最多 12 帧作为图片 part 交给模型，音频轨 + ASR 可用时自动附转写，只读证据不编造描述） | 图像生成/编辑仍是操作者本机命令适配器，不内置模型；OCR 需本机 Tesseract 或操作者命令；视频理解不内置视频模型、依赖本机 ffmpeg（可选 ASR），容器支持 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS（FLV 解析 onMetaData 与音视频标签，ASF/WMV 解析文件属性与流属性，MPEG-TS 解析 PAT/PMT、PCR 时长、ADTS/MPEG 音频头，并按视频编码解析 H.264 SPS、HEVC SPS（含并发窗口裁剪）、MPEG-1/2 序列头及序列扩展、MPEG-4 Part 2 VOL 与 VC-1 高级序列头的分辨率，2026-12-30） |
| 评测/观测 | `h-agent eval`、trace、可选 OTel 文件；`general --live` 任务基准、成本/会话/线路/工具用量总览与可选费用估算、`--baseline`/`--gate` 回归门禁、`check.ps1 -EvalGate`/`make eval-gate` opt-in 入口均已落地 | 边界：`--gate` 默认不在常规门禁里（需真实模型与 token）；基准与成本口径见评测/观测节 |
| 安装/更新 | `doctor`、单二进制、Web 首次运行向导（2026-12-29：provider → 工作区 → smoke → 结果与可执行修复建议）、`h-agent update` 版本检查与显式安装/回滚（2026-12-30：查 GitHub latest release 或 `--url`/`H_AGENT_UPDATE_URL`，semver 比较，`--json`；`--install` 下载匹配平台或 `--asset` 资产并校验 SHA-256（`--sha256`/`H_AGENT_UPDATE_SHA256`/资产 `digest`/校验和资产），备份 `<target>.bak` 后原子替换；`--rollback` 离线恢复备份；`--pubkey`/`H_AGENT_UPDATE_PUBKEY` 启用分离 Ed25519 签名校验，签名来自 `--signature`/`H_AGENT_UPDATE_SIGNATURE`/`<asset>.sig`，缺失或无效拒绝安装，`H_AGENT_UPDATE_PUBKEYS` 支持多把可信公钥轮换列表并报告匹配公钥，2026-12-30；构建时可用 `H_AGENT_EMBEDDED_UPDATE_PUBKEYS` 内置默认公钥列表，`H_AGENT_UPDATE_REVOKED_KEYS` 可剔除已吊销公钥（全部吊销时拒绝安装），2026-12-30；资产可为独立二进制或 `.zip`/`.tar.gz`/`.tgz` 归档，先校验归档再安全提取唯一宿主 `h-agent` 成员，2026-12-30） | 源码构建默认不携带发布公钥（可在发布构建时用 `H_AGENT_EMBEDDED_UPDATE_PUBKEYS` 内置；吊销靠操作者通过 `H_AGENT_UPDATE_REVOKED_KEYS` 维护，`--pubkey`/`H_AGENT_UPDATE_PUBKEY`/`H_AGENT_UPDATE_PUBKEYS` 也接受 minisign 公钥令牌；发布方可附带 `revoked-keys.txt` 与分离签名资产（`.sig`/`.ed25519`/`.minisig`），配置了可信公钥时 `--install` 会先验签吊销列表再收缩可信密钥集，未签名或验签失败拒绝安装，全部吊销即拒绝，2026-12-30；`H_AGENT_UPDATE_KEY_EXPIRY` 支持 `key@YYYY-MM-DD` UTC 到期日，到期及之后剔除公钥，格式错误或全部过期拒绝安装，2026-12-30；，`--signature`/旁路 `.sig` 文件也接受 minisign `.minisig`（完整校验 legacy `Ed` 与预哈希 `ED` 主签名及 trusted comment 全局签名，2026-12-30），2026-12-30，轮换靠 `H_AGENT_UPDATE_PUBKEYS`）；`scripts/install/install.ps1` / `install.sh` 已支持 `-Url`/`--url` 下载发布产物并强制 SHA-256 校验（先落临时文件，校验失败不触碰安装前缀），2026-12-30；`-Version`/`--version` 支持 tag 或 `latest`（解析 releases API、按平台选 Windows/Linux amd64/macOS arm64 资产、抓取 `SHA256SUMS` 校验，API/下载基址可由 `H_AGENT_INSTALL_API_BASE`/`H_AGENT_INSTALL_RELEASE_BASE` 覆盖），2026-12-30；`-Proxy`/`--proxy` 支持显式 http(s) 代理并覆盖 API/校验和/产物请求，2026-12-30；增量更新已落地：`h-agent update patch <old> <new> <out>` 生成 `HPATCH1` 内容定义分块增量补丁，`h-agent update --install --patch <file>` 不下载完整资产，未传 `--patch` 时自动发现 `<asset>.patch` 并在失败时回退完整资产，重建字节须匹配发布大小、SHA-256（及配置时的分离 Ed25519 签名）；release 标签构建从上一版生成 `<asset>.patch` 并随 `SHA256SUMS` 发布，2026-12-30；2026-12-31：`h-agent update auto status|enable|disable|run` 支持当前用户后台定时检查，按平台注册 `schtasks` 任务 `H-Agent-AutoUpdate`、launchd LaunchAgent 或 systemd 用户定时器，支持 `--interval-hours 1-24` 与可选 `--install`，状态写入 `<home>/update/auto.json`；2027-01-01 起 release 工作流在 Windows 产出 WiX MSI（Program Files、PATH、开始菜单快捷方式，并用现有自签名证书签名）与 macOS 产出拖拽式 DMG（H-Agent.app 加 Applications 链接，ad-hoc 签名，不公证）；两者仅完成工作流与打包脚本，尚未在本地或远端 release 实跑 |

### 1.3 改造前的 Office 技能是什么（2026-12-02 之前）

`skills/office/SKILL.md` 当时不是运行时库，也不是内置解析器。它是一份按需加载的提示词：
告诉模型先跑 `h-agent doctor` 看 `python-docx`/`openpyxl`/`python-pptx` 是否可用，再写
一个 `.py` 脚本、用 shell 跑它、最后读回输出并报告计数。它解决的是“宿主没有 Office
工具时，模型怎么不手写 OOXML”的问题。

代价是三个外部依赖：Python 解释器、三个 Python 库、以及（转换时）LibreOffice。它没有
类型化错误，也不能保证不同机器的库版本一致。原生 Rust 要替换的是这条执行路径，不是
把这份文档改写成 Rust；等原生工具覆盖常用格式后，技能只剩“怎么用工具”的说明。

**`SKILL.md` 本身不能生成文件。** 它只能告诉模型“下一步运行什么”。改造前它运行的是
Python 脚本；把 Python 删掉，这份 md 就没有可执行的落点。所以“只写 md”只够做说明书，
不够做能力。正确的分工是：md 保留为操作说明，底层执行器换成 Rust 的 `h-agent office`
命令；md 负责调用，Rust 负责生成、读取和报错。

### 1.4 原生 Office 切片（2026-12-02，已落地）

`h-agent office` 已经接进 CLI，底层是 `crates/tool/src/builtin/office/fmt.rs`（2026-12-22 前在 CLI 的 office 目录，现与内置工具共用）：用 `zip` 读写
OOXML 包，XML 直接生成与解析，不启动 Python、LibreOffice 或 Office。

- **DOCX**：写段落、标题和表格；读段落和表格。
- **XLSX**：写多工作表，值为字符串、数字、布尔、null 或公式字符串；读回
  inlineStr、sharedStrings、数字、布尔和公式。
- **PPTX**：读每页文本；写 `slides` spec 的标题与要点，16:9 空白版式、纯文本框。
  不写图片、表格、备注或主题；空 `slides` 返回 `office_format`，不生成文件。
- **`skills/office/SKILL.md`**：已从 Python 脚本改成调用 `h-agent office`，并把
  “PPTX 标题/要点可写”“转换仍走 LibreOffice”写清楚。
- **测试**：DOCX 段落/表格往返、XLSX 值/公式/布尔往返、XLSX sharedStrings
  与真实表名、PPTX 文本读取与 presentation 顺序、PPTX 标题/要点往返、PPTX 空
  幻灯片拒绝、spec 格式与扩展名不一致拒绝八条单测，加三条 CLI 集成测试；只覆盖
  这一片，不代表整个 Wave 2 完成。
- **真实包验证**：本机生成的 PPTX 已用 `python-pptx 1.0.2` 作为结构 oracle 打开，
  两页标题和要点均能读出；它只用于验证，不是运行时依赖。

还没做：页眉页脚生成、批注、合并/拆分、PPTX 图片与表格、PDF/ODT 转换；
把同一库再包成内置 `office` 工具（2026-12-22 已补齐：`office_read`/`office_write`/`office_edit`
下沉到 `h-agent-tool` 的 `builtin::office`，进入本地无条件工具集，不再由 chat/web 单独接线）。跨平台按已拍板范围后置。

**2026-12-20 增补**：深度切片已落地——DOCX 内嵌 PNG/JPEG 图片与 `template`+`values`
占位符填充；XLSX 列宽、表头加粗、冻结首行；PPTX 演讲者备注读写；`edit_replace` 原地文本
替换（`h-agent office edit` 与 `office_edit` 工具）；同时 `data_query` 与纯 Rust SVG `chart`
进入本地无条件工具集，`market` 支持 `kind: plugin/skill/workbench` 三类 bundle。
仍未做：跨 run 文本替换、批注、合并/拆分、PPTX 图片与表格、PDF/ODT 转换。

**2026-12-22 增补**：`office_read`/`office_write`/`office_edit` 与原生 OOXML 层下沉到
`crates/tool/src/builtin/office/`，进入本地无条件工具集（21→24），runtime/SDK/HTTP/chat/web
共享同一实现与同一注册点；`--ssh-fs` 下不注册。

**2026-12-28 增补（XLSX 数字格式）**：`Sheet` 新增可选 `numberFormats`（与列对齐的 OOXML
`formatCode` 数组，空/空白表示 General）。写入前在 `xlsx_number_formats` 校验全部格式码
（去掉首尾空白后 1–64 个可打印 ASCII 字符，一个工作簿最多 200 种不同格式，超限或非法返回
`office_spec` 且不落盘）；不同格式按首次出现顺序分配 `numFmtId` 164、165…，`xl/styles.xml`
动态生成 `<numFmts>` 与对应 `cellXfs`（索引 2 起；索引 0/1 仍是默认与加粗表头）。样式只作用于
该列**表头以下**的数值与公式单元格（表头保持加粗样式，文本、布尔、空单元格不加数字格式），
多个工作表共享同一 `numFmtId`/样式索引；`read` 仍返回原始数值与公式。`office_write` 工具
描述同步说明（压缩了冗长措辞以守住 650 token 单工具预算），`skills/office/SKILL.md`、
`docs/contracts/cli.md`/`cli.zh.md` 对账。测试：`fmt.rs` 单测
`xlsx_number_formats_reach_styles_and_numeric_cells_only`、
`xlsx_number_format_outside_printable_ascii_is_refused_before_writing`，CLI 单测
`write_accepts_number_formats_and_refuses_a_bad_code_without_writing`。
仍未做：合并/拆分、批注、页眉页脚生成、PDF/ODT 转换。

**2026-12-28 增补（PPTX 图片与表格）**：`Slide` 新增可选 `image`（`path`、可选
`widthCm`/`alt`，PNG/JPEG，≤20 MiB）与 `table`（`rows`）。每页正文 `bullets`/`image`/
`table` 三选一，同时给多个或图片路径为空返回 `office_spec` 且不落盘；表格要求每行
单元格数一致且非空、最多 12 行 8 列。图片按 96 dpi 原始尺寸（或 `widthCm`）居中放进
标题下方正文区，超出时等比缩小，作为 `ppt/media/imageN.png|jpeg` 内嵌，并在幻灯片
rels 中排在 layout/notes 之后（有备注时 `rId3`，否则 `rId2`）；`[Content_Types].xml`
按需补 png/jpeg Default。表格在正文区等宽分列、按行数选 14/12/10 pt 字号、首行加粗，
行高限制在 360000–650000 EMU。`office_write` 工具按工作区解析 `slides[].image.path`
并拒绝工作区外路径，描述同步压缩以守住 650 token 单工具预算；`skills/office/SKILL.md`、
`docs/contracts/cli.md`/`cli.zh.md`、`docs/manual/reference.md`、`crates/tool/README.md`
对账。测试：`fmt.rs` 单测 `pptx_embeds_images_and_tables_in_the_slide_body`、
`pptx_refuses_body_conflicts_and_bad_tables_without_writing`，CLI 单测
`write_pptx_accepts_image_and_table_and_refuses_a_mixed_body`，工具层
`embeds_images_and_edits_text_in_place` 覆盖 PPTX 工作区图片与越界拒绝。
仍未做：合并/拆分、批注、PDF/ODT 转换。

**2026-12-28 增补（DOCX 页眉页脚）**：`WriteSpec` 新增可选顶层字符串 `header`/`footer`
（仅 DOCX，不能与 `template` 同用）。每行写成 `word/header1.xml`/`word/footer1.xml`
中的一个段落（空行保留空段落、纯空白忽略），`document.xml` 的 `w:sectPr` 写入默认
`w:headerReference`/`w:footerReference`，`word/_rels/document.xml.rels` 增加
`header`/`footer` 关系并顺延图片 `rId`，`[Content_Types].xml` 按需增加两个 Override；
非 DOCX 传入或与 `template` 同用返回 `office_spec` 且不落盘。`read` 读回可选的
`header`/`footer`（多个页眉/页脚部件按编号排序、段落以换行连接）；`office_write`
工具描述与 schema、`skills/office/SKILL.md`、`docs/contracts/cli.md`/`cli.zh.md`、
`docs/manual/reference.md`、`crates/tool/README.md` 同步。测试：`fmt.rs` 单测
`docx_writes_header_and_footer_parts_and_reads_them_back`、
`docx_header_footer_refused_on_other_formats_and_templates_without_writing`，CLI 单测
`write_docx_accepts_header_and_footer_and_refuses_them_on_xlsx`。
仍未做：合并/拆分、PDF/ODT 转换。

**2026-12-28 增补（DOCX 批注）**：`WriteSpec` 新增可选顶层数组 `comments`（仅 DOCX，
不能与 `template` 同用，最多 100 条），元素 `DocxComment { text, paragraph, author?,
initials? }`；`paragraph` 是 0 起始的非空段落/标题块下标（与 `read` 的 `paragraphs` 顺序
一致），`text` 非空且不超过 2000 字符，`author`（默认 `h-agent`，不超过 80 字符）与
`initials`（不超过 16 字符）去首尾空白。`write_docx` 在目标段落写 `commentRangeStart`/
`commentRangeEnd` 与 `commentReference` run，生成 `word/comments.xml`、`document.xml.rels`
的 `comments` 关系及 Content Type Override；下标越界、空文本、超限、非 DOCX 或与
`template` 同用返回 `office_spec` 且不落盘。`read` 读回可选 `comments`（`id`、`text`、
可选 `author`/`initials`，按包内顺序，多段以换行连接）；`office_write` 工具描述与 schema
（同步压缩以守住 650 token 单工具预算）、`skills/office/SKILL.md`、
`docs/contracts/cli.md`/`cli.zh.md`、`docs/manual/reference.md`、`docs/manual/using.md`、
`crates/tool/README.md` 同步。测试：`fmt.rs` 单测
`docx_writes_comments_and_reads_them_back`、
`docx_comments_refuse_bad_targets_formats_and_templates_without_writing`，CLI 单测
`write_docx_accepts_comments_and_refuses_them_without_targets`，工具层
`embeds_images_and_edits_text_in_place` 覆盖批注读回。
仍未做：合并/拆分、PDF/ODT 转换。

**2026-12-28 增补（DOCX 合并与拆分，仅 CLI）**：新增 `fmt/ops.rs`（在 `fmt.rs` 以子模块接入并导出）与
`h-agent office merge` / `split`。`merge` 保留第一个基础文档的完整 OOXML 包（页眉页脚、批注、
图片、主题等），把后续文档的顶层 `w:p`/`w:tbl` 追加到最终 `<w:sectPr>` 之前；追加文档只允许
`[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml`、
`word/_rels/document.xml.rels`、`docProps/core.xml`、`docProps/app.xml`，且 `styles.xml` 必须与
基础文档逐字节一致、关系只能有 styles，正文块拒绝 drawing/pict/object/文本框、批注、页眉页脚引用、
脚注尾注、超链接、书签、编号、域、修订、AlternateContent 与跨部件引用，违反返回 `office_unsupported`
且不落盘。`split` 只支持 `.docx`，默认按顶层 `Heading1` 切块，也支持 `--by blocks --blocks N`；
产生 2–200 个 `{stem}-NN.docx`，每个输出复制输入完整包部件、只替换 `word/document.xml`，目标已存在
默认 `office_exists` 且不写任何文件（`--overwrite` 才覆盖），非法 flag 组合退出 `2`。暂不新增模型
工具。测试：`fmt/tests.rs` 单测 `docx_merge_appends_blocks_and_keeps_base_package_parts`、
`docx_merge_refuses_rich_or_differently_styled_appended_docs_without_writing`、
`docx_split_by_heading_and_blocks_preserves_package_parts`，CLI 单测
`merge_and_split_cli_handle_json_and_existing_outputs`、
`merge_and_split_cli_reject_bad_flag_combinations`。`skills/office/SKILL.md`、
`docs/contracts/cli.md`/`cli.zh.md`、`docs/manual/reference.md`、`crates/tool/README.md` 同步。
仍未做：跨 run 文本替换、带富部件追加文档的合并（需先整理成纯段落/表格并统一样式）。

**2026-12-29 增补（office_merge / office_split 模型工具）**：`tools.rs` 新增 `OfficeMergeTool` 与
`OfficeSplitTool`，复用同一套 `fmt::merge_docx`/`split_docx`，CLI 与模型工具不再分叉。参数：
`office_merge({output, inputs, overwrite?})`（至少两个输入，输入与输出均经工作区路径解析）；
`office_split({path, into, by?, level?, blocks?, overwrite?})`（默认 `by:"heading", level:1`，
`blocks` 仅配 `by:"blocks"` 且必填）。已存在输出未带 `overwrite:true` 返回 `office_exists`，
非法参数组合返回 `bad_args`，工作区越界返回 `outside_workspace`，合并富部件/样式不一致仍返回
`office_unsupported`。新工具进入无条件本地工具集（24→26），`safety/policy.rs` 记 `Write` +
`PATH_ANY`（`workspace-write` 放行、`read-only` 拒绝），`runtime/artifacts.rs` 列为产物工具，
`agent/loop/search.rs` 补检索关键词，`cli/admin/capabilities.rs` 补中文说明；`--ssh-fs` 下不注册。
测试：`office/tools.rs::merge_and_split_docx_tools_share_cli_guards` 覆盖合并/拆分成败、覆盖
确认、参数组合与工作区越界；`tool_surface_budget.rs` 记录 36 工具 11728 tokens（上限 11800）；
`runtime/wiring/tests.rs` 的 PTC 根模式提示词上限调到 11,600 字符；`lib.rs`/`policy_decisions.rs`/
`declarations.rs`/`subagent/tools.rs` 计数与白名单同步。文档：`docs/contracts/cli.md`/`cli.zh.md`、
`docs/manual/using.md`、`docs/manual/reference.md`、`skills/office/SKILL.md`、`crates/tool/README.md`、
`crates/cli/README.md`。
仍未做：带富部件追加文档的合并（追加文档带图片/页眉页脚/批注或 `styles.xml` 不一致仍
`office_unsupported`）；拆分/合并不处理非 DOCX 或 PDF/ODT，转换仍走 `office convert` 与本机 LibreOffice。

**2026-12-29 增补（富部件 DOCX 合并）**：`fmt::merge_docx` 不再要求追加文档是纯包或样式逐字节一致。
追加文档的图片/页眉页脚部件以新名复制（重绑关系并复制 Content Types），外部超链接关系复制，
冲突样式以 `MergedN_<styleId>` 导入并改写段落/样式引用（一致样式复用），批注合并到
`word/comments.xml` 且 id 重新编号、正文引用同步改写；追加文档最终节与当前节不同时生成分节符
（当前节属性进入分节符段落，追加文档最终节成为最后节；最终节相同则直接沿用，不插空分节符）。编号/脚注尾注/域/文本框/
嵌入对象/修订/节内分节符及未知包部件或关系仍返回 `office_unsupported`。测试：
`docx_merge_rebinds_images_links_comments_styles_and_sections` 覆盖图片字节复制、外部超链接、
批注 renumber、冲突样式重命名、双节页眉页脚、缺失关系拒绝且不写输出；原纯包合并测试同步
断言分节符。`office_merge` 描述、CLI usage、`capabilities.rs`、`docs/contracts/cli*.md`、
`docs/manual/*`、`skills/office/SKILL.md` 同步。

**2026-12-30 增补（DOCX 合并书签重映射）**：`fmt::merge_docx` 支持追加文档的
`<w:bookmarkStart>`/`<w:bookmarkEnd>`：收集基础文档与已合并书签的 id/名称，追加文档书签
id 递增重编号，重名书签以 `mN_<原名>`（最长 40 字符）重命名，内部超链接 `w:anchor`
同步改写；追加文档内重复书签 id 报 `office_malformed`。测试
`docx_merge_remaps_bookmarks_and_internal_anchors` 覆盖 id 重编号、重名改名与锚点跟随；
`office_merge` 描述、`docs/contracts/cli*.md`、`docs/manual/using.md`、
`skills/office/SKILL.md` 同步。

**2026-12-30 增补（DOCX 合并脚注/尾注）**：`fmt::merge_docx` 支持追加文档的
`word/footnotes.xml` / `word/endnotes.xml`：正文 `w:footnoteReference` /
`w:endnoteReference` 的正 id 按基础文档最大 id 递增重编号，特殊分隔符 id `-1`/`0` 只保留一份，
注记正文里的 `r:id`/`r:embed`/`r:link` 重绑、样式映射走现有样式导入；基础文档没有该部件时
复制 Content Type 并补建文档关系。测试 `docx_merge_rebinds_footnotes_and_endnotes` 覆盖
脚注/尾注重编号、分隔符去重、引用跟随与关系唯一；`office_merge` 描述、
`docs/contracts/cli*.md`、`docs/manual/*`、`crates/tool/README.md`、`skills/office/SKILL.md` 同步。

**2026-12-30 增补（DOCX 合并保留域）**：`fmt::merge_docx` 不再拒绝追加文档正文里的
`w:fldSimple`、`w:fldChar`、`w:instrText`：简单域与复杂域原样保留，域内的文本/图片/超链接关系
仍走现有 rebind 与样式导入。测试 `docx_merge_keeps_simple_and_complex_fields` 覆盖 PAGE 简单域
与 HYPERLINK 复杂域；`office_merge` 描述与上述文档同步。仍未支持编号、文本框、嵌入对象、修订、
AlternateContent 与复杂域内引用重算。

**2026-12-30 增补（DOCX 合并保留节内分节符）**：`fmt::merge_docx` 不再拒绝追加文档正文块里的
`<w:sectPr>`（`w:pPr/w:sectPr` 节内分节符）：段落原样保留，块内 `r:id`/`r:embed`/`r:link`
统一重绑到复制后的页眉页脚关系，最终节仍按现有规则在必要时插入分节符。测试
`docx_merge_keeps_mid_document_section_breaks` 覆盖节内分节符保留、后续段落与最终节顺序；
`office_merge` 描述与上述文档同步。

**2026-12-30 增补（DOCX 合并保留修订）**：`fmt::merge_docx` 不再拒绝正文块里的 `<w:ins>`/`<w:del>`：
修订标记、作者与日期原样保留；每个追加文档的修订 `w:id` 按基础文档已有最大值递增重编号并同步
改写 `w:ins`/`w:del`，删除文本 `w:delText` 不进入读取文本。测试
`docx_merge_keeps_tracked_changes_with_fresh_revision_ids` 覆盖基础修订保留、追加修订/删除
重编号与 `office_read` 文本；`office_merge` 描述与上述文档同步。仍未支持编号、文本框、嵌入对象、
AlternateContent 与批注/脚注内部修订的重编号。

**2026-12-30 增补（DOCX 合并编号重映射）**：`fmt::merge_docx` 支持追加文档的
`word/numbering.xml`：每个 `w:abstractNum` 与 `w:num` 按基础文档最大 id 递增重编号，`w:num`
内 `w:abstractNumId`、正文 `w:numId` 与样式引用同步改写；基础文档没有编号部件时复制
Content Type 并补建文档关系；图片项目符号（`w:numPicBullet`）明确报 `office_unsupported`。
测试 `docx_merge_remaps_numbering_definitions_and_references` 覆盖定义重编号、顺序
（abstractNum 在 num 前）、正文引用与关系唯一；`office_merge` 描述与上述文档同步。

**2026-12-30 增补（DOCX 合并文本框与 AlternateContent）**：`fmt::merge_docx` 不再拒绝
`w:txbxContent`、`w:pict`、`mc:AlternateContent`：Choice/Fallback 标记原样保留，其内部
`r:id`/`r:embed`/`r:link`、样式引用、书签/批注/脚注/修订引用继续走现有重绑；追加文档根上
基础文档缺失的 `xmlns:*` 声明自动补到输出 `<w:document>` 根，同前缀绑定不同 URI 报
`office_unsupported`。测试 `docx_merge_keeps_text_boxes_alternate_content_and_adds_namespaces`
覆盖 wps 文本框、VML 回退与命名空间补齐；`office_merge` 描述与上述文档同步。仍未支持
嵌入对象（`w:object`）、图片项目符号与批注/脚注内部修订重编号。

**2026-12-30 增补（DOCX 合并嵌入对象）**：`fmt::merge_docx` 不再拒绝 `w:object`，并接收
追加包的 `word/embeddings/*` 部件：`oleObject`/`package` 文档关系会分配新的
`word/embeddings/merged-N.<ext>` 副本、复制 Content Type 并重写 `r:id`；预览图仍按图片关系
重绑；目标不在 `word/embeddings/` 下或 external 关系明确报 `office_unsupported`。测试
`docx_merge_copies_ole_objects_and_their_parts` 覆盖 OLEObject 关系、预览图、嵌入部件字节与
Content Type；`office_merge` 描述与上述文档同步。

**2026-12-30 增补（DOCX 合并图片项目符号）**：`fmt::merge_docx` 支持追加编号部件里的
`w:numPicBullet`：按基础最大 id 递增重编号并同步 `w:lvlPicBulletId`；`word/_rels/numbering.xml.rels`
中的 image 关系会复制 `word/media/merged-N.<ext>`、重绑 `r:id` 并复制 Content Type；编号根缺失的
`xmlns:*` 声明自动补齐。测试 `docx_merge_copies_picture_bullets_and_their_images` 覆盖重编号、
顺序（numPicBullet 在 abstractNum 前）、编号关系与图片字节；`office_merge` 描述与上述文档同步。

**2026-12-31 增补（PPTX 演示文稿合并）**：新增 `fmt/pptx_merge.rs` 与 `fmt::merge_pptx`，`office merge`/`office_merge` 按输出扩展名分派 `.pptx`：首个演示文稿为基础包保留，后续按演示顺序追加幻灯片；追加幻灯片必须引用基础包中同名的版式（按布局 `name` 匹配），图片与演讲者备注以新部件名复制并重绑关系（基础无备注母版时从来源复制一次并补 `notesMasterIdLst`/Content Type/关系），更新 `docProps/app.xml` 的 `Slides`/`Notes` 计数。图表、SmartArt、音视频、OLE、自定义 XML 等非 layout/image/notesSlide/external hyperlink 关系返回 `office_unsupported` 且不写输出，合并上限 512 张幻灯片。`MergeSummary` 新增可选 `slides`。测试 `pptx_merge_test` 3 项（含图片/备注追加、版式缺失拒绝、图表关系拒绝）与 CLI `merge_cli_appends_pptx_slides_and_reports_slide_count`、工具层断言覆盖；`office_merge` 描述、CLI 契约与文档同步，工具面仍守 11800 token 上限。

**2026-12-31 增补（PPTX 导入缺失版式、母版与主题）**：`fmt/pptx_merge.rs` 追加幻灯片不再要求版式名必须存在于基础包。版式同名时继续复用基础版式；缺失时把来源版式、其 slide master 与 theme 复制到基础包的新部件（`slideLayoutN`/`slideMasterN`/`themeN`），重写母版的 `sldLayoutIdLst`，去重母版/版式 id 并在 presentation 中追加 `sldMasterIdLst` 项，版式与母版关系指向新部件；同一来源版式在单次合并中只导入一次。母版/版式里的图片继续复制到 `ppt/media`，外部链接保留；其他关系类型仍返回 `office_unsupported`，单次合并最多导入 64 个外部版式、全包上限 512 部件/512 张幻灯片。测试 `pptx_merge_test` 的 `merge_pptx_imports_a_foreign_layout_with_master_and_theme` 覆盖两个追加页共享一次版式/母版导入与内容类型登记；CLI/工具描述、技能、手册与契约同步。

**2026-12-31 增补（后台自动更新）**：新增 `crates/cli/src/admin/update_auto.rs`（并将原 `update_cmd.rs` 内联测试迁到 `update_cmd_test.rs`），提供 `h-agent update auto status|enable|disable|run`。`enable` 按平台注册当前用户调度器：Windows `schtasks /Create /SC HOURLY|DAILY /TR "\"exe\" update auto run [--install]"`（任务名 `H-Agent-AutoUpdate`，24 小时用每日 03:00），macOS 写 `~/Library/LaunchAgents/com.h-agent.autoupdate.plist` 并 `launchctl load -w`，Linux 写 `~/.config/systemd/user/h-agent-autoupdate.service`/`.timer` 并 `systemctl --user enable --now`；`--interval-hours` 限 1–24（默认 24）。本地状态 `<home>/update/auto.json` 记录启用状态、间隔、是否安装及最近一次 `lastRunAt/lastStatus/lastCurrent/lastLatest/lastLatestTag/lastError`；`status` 合并调度器注册探测，`disable` 注销并清理，`run` 要求已启用并调用普通 `update --json [--install]` 路径后写回结果/裁剪错误。测试 `update_auto_test` 5 项覆盖状态往返、Windows 参数与时间表、launchd plist 转义、systemd 单元与参数校验；CLI 契约、手册与路线图同步。

**2026-12-31 增补（MCP 预置连接器与读写分权）**：`h-agent-config` 新增 `McpPreset`/`McpPresetAccess`/`MCP_PRESETS`/`mcp_preset` 与 `MCPServerConfig.read_tools`（`readTools`）。内置三个远程预置，端点和读写工具清单按 Google Workspace 官方 MCP 工具参考录入：`gws-gmail`（`https://gmailmcp.googleapis.com/mcp/v1`，7 个只读 + 23 个写入，含 `search_threads`、`get_message`、`send_message`）、`gws-calendar`（`https://calendarmcp.googleapis.com/mcp/v1`，5 个只读 + 4 个写入，含 `list_events`、`create_event`、`update_event`）、`gws-contacts`（`https://people.googleapis.com/mcp/v1`，3 个只读，无写入）。CLI 新增 `h-agent mcp preset list [--json]` 与 `h-agent mcp preset install <id> [--name] [--access read-only|read-write] [--url] [--oauth-client-id] [--oauth-client-secret] [--json]`：默认 `read-only`，把只读清单设为 `allowedTools`、写入清单设为 `deniedTools`；`read-write` 暴露服务器宣告的全部工具，但只把 `readTools` 标记为免审批；预置条目写 `oauth: {}`（可带预置 client），授权继续用 `h-agent mcp login` 的既有发现/token 文件/回环回调，不内置 OAuth 客户端。运行时 `McpToolFilter` 带 `readOnly` 集合，`mcp_remote_tool_rule` 让被暴露的 `readTools` 用 `ACTION_ALLOW`，写入与未分类工具仍用 `ACTION_ASK`（首轮注册与 `refresh` 桥刷新一致），未配置 `readTools` 的连接器保持原来全部审批。配置校验拒绝 `readTools` 空项/重复/与 `deniedTools` 重叠；`readTools` 位于 `allowedTools` 之外只是隐藏，不算非法。边界：Google Workspace 三家与 2027-01-01 新增的 `m365-workiq`（`https://workiq.svc.cloud.microsoft/mcp`，8 只读 + 4 写入，需要启用 Work IQ 的 Microsoft 365 租户与 Entra 委托登录）；本地 IMAP/SMTP 未预置；未做真实 Google/Microsoft 账号 OAuth 与在线 MCP 调用联调（仅配置/CLI/单元测试）；`readTools` 依据官方清单静态维护，服务端新增工具默认走审批，需要更新清单才会免审批；设置页不展示/编辑 `readTools`（但更新条目时保留）。

**2026-12-31 增补（桌面多显示器）**：`h-agent-exec::computer` 新增 `Monitor { index, primary, x, y, width, height }` 与 `monitors()`，用 `EnumDisplayMonitors`/`GetMonitorInfoW` 枚举所有显示器，按 x/y 排序后稳定编号（主屏标记来自 `MONITORINFOF_PRIMARY`，矩形为物理虚拟桌面像素，可为负原点）；`screenshot_monitor`/`capture_monitor_bytes` 可按索引抓任意一块显示器为 32 位 BMP，`None` 仍抓主屏，原 `screenshot`/`capture_primary_bytes` 行为不变。`computer` 工具新增 `action: "monitors"`（观察动作，输出每块显示器的 `index`/`primary`/`x`/`y`/`width`/`height` 与 `meta.monitors`）与可选 `monitor` 参数：`screenshot` 抓指定显示器；`move`/`click`/`drag`/`scroll` 传 `monitor` 时 `x`/`y`（拖拽起终点）相对该显示器左上角且必须落在其中，不传时按虚拟桌面绝对坐标并要求落在某块显示器内；越界、未知索引与缺口坐标都在输入前以 `ERR_BAD_ARGS` 拒绝。`computer-use` 内置技能、工具描述、exec/tool README、手册与 `agent-gaps` 同步；测试覆盖纯函数坐标解析（负原点、相对坐标、间隙与越界/未知索引）、Windows `monitors` 枚举（索引连续、恰好一个主屏且位于 0,0）、未知索引截图不落盘，以及原有截图/窗口/治理测试；Web 只读投屏与 `GET /api/desktop/frame` 当时固定抓主屏（随后于 2026-12-31 增补接入多屏）。边界：仅 Windows，显示器索引不监听热插拔，不缓存枚举结果。

**2026-12-31 增补（Web 只读投屏多屏切换）**：`h-agent-server` 的 `StateView` 新增 `monitors: Vec<MonitorView>`（`index`/`primary`/`x`/`y`/`width`/`height`），`GET /api/desktop/state` 由 `h-agent-cli` 的桌面适配器用 `h_agent_exec::computer::monitors()` 填充；`Source::frame` 改为接收 `Option<u32>`，`GET /api/desktop/frame?monitor=N` 调 `capture_monitor_bytes(Some(N))`，缺省仍抓主屏，非法查询值返回 `400 bad_request`，未知索引在截屏前报错为 `500 internal`。Web 客户端 `desktopFrame(monitor?)` 拼查询串，解析器过滤非法/重复显示器；`DesktopPanel` 在多于一个显示器时显示下拉框，默认主屏，切换后按所选显示器的虚拟矩形设置叠层 `viewBox` 并轮询对应帧。测试：server 路由覆盖多屏状态、指定屏帧、非法查询 400 与未知索引 500；CLI 覆盖虚拟坐标转换；web 覆盖解析去重、客户端查询串、面板切换与 Morrow 抽屉。文档同步 API 契约与手册。边界仍为仅本地 Windows full-access、不监听热插拔、不缓存枚举。

**2026-12-31 增补（research HTML 正文抽取）**：`crates/net/src/convert/html.rs` 新增 `article_text` 并重导出：先移除 `script`/`style`/`noscript`/`template`/`svg`/`iframe`，扫描顶层 `<article>` 块（无则 `<main>`），嵌套同名容器只计外层、空容器继续回退；都没有时移除 `nav`/`footer`/`aside`/`form` 再调用 `to_text`。`research::page_content` 对 HTML 响应从原始字节调用 `article_text` 再截取 1200 字符节选，`web_fetch` 仍用 `to_text`；测试覆盖优先 `article`、回退 `main`、去外壳、嵌套去重与空容器回退。边界：无 DOM 解析器、不按段落密度评分，不是完整 Readability；同站链接仍从原始 HTML 抽取。

**2026-12-31 增补（research 权威性预排序）**：`research::search_one` 在用归一化 URL 合并各搜索后端命中后调用 `rank_candidates`，按 `authority_score` 从高到低稳定排序再交给轮转挑选；分数为域名类别 3 档（`.gov`/`.edu`/`.mil`/`.int` 及 `.gov.uk`/`.edu.cn`/`.ac.uk` 等 ccTLD 二级政府教育域）或 2 档（`wikipedia.org` 与 `developer.mozilla.org`、`docs.python.org`、`doc.rust-lang.org`、`learn.microsoft.com`、`docs.github.com` 及其子域）或 0 档，HTTPS 在同类别加 1 分，同分保持后端与结果页原顺序；非 HTTP(S)、IP 字面量与 IPv6 无域名档。工具描述、tool README、手册与路线图同步；测试 `authority_scores_prefer_governments_education_and_reference_docs` 与 `ranking_candidates_is_stable_inside_a_tier`。边界：这是静态 URL 域名类别启发式，不看页面内容、外链或页面级质量，也不改变搜索后端自身的排序；排序只影响后续抓取哪些来源，不保证每个查询都抓到最高档来源。

**2026-12-31 增补（GitHub CI 真实 HTTP 路径联调）**：`crates/cli/src/delivery/github_ci.rs` 新增 `github_ci_calls_travel_over_a_real_http_socket_and_keep_the_token_in_headers` 与 `github_ci_http_errors_name_the_status_without_leaking_the_token`：用 `TcpListener` 起本地 HTTP 桩，让真实 `h_agent_net::Client` 走完 `status`（PR 元数据/check-runs/legacy status/工作流运行/评审/requested reviewers）、`rerun`、`review`、`comment`、`merge` 共 10 个请求，断言 Bearer token 只在 Authorization 头、Accept/API 版本头正确、各写请求方法/路径/JSON body 正确，以及 401 错误文本含状态与消息但不含 token。手工只读联调：用 `gh auth token` 经 `--token-stdin` 对 `haijiawe/H-Agent` master 执行 `h-agent github ci status --json`，返回 `state=success` 与提交 `4d067701...`；未对真实仓库发起写操作。

**2026-12-31 增补（office 工具幂等 receipt）**：`office_write`/`office_edit`/`office_merge`/`office_split` 新增 `Office*Tool::new()` 与 `with_receipts(root, session)`；在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里，四个工具向 schema 追加可选 `idempotencyKey`（默认无 receipt 时仍不出现，工具面预算不变）。`run_keyed` 复用 `h_agent_tool::receipt`：按 `office_<tool>:local:<approved_escalation>` 作用域与规范化参数摘要认领；同 key 同请求重放返回记录并标 `meta.idempotentReplay=true`，不再改盘；`started` 无结果返回 `idempotency_ambiguous`，不同参数复用 key 返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`。测试 `keyed_office_calls_replay_ambig_and_reject_a_different_request` 覆盖 write/edit/merge/split 的重放、冲突、ambiguous 与默认 schema 不广告 key。边界：`office_read` 是只读不接 receipt；当时 `computer`、`browser_session`、`worktree` 尚未接（worktree 见下条增补）。

**2026-12-31 增补（worktree 写动作幂等 receipt）**：本地 `WorktreeTool` 新增 `with_receipts(root, session)`，在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里接入 `<dataDir>/receipts/worktree/`；`create`/`remove`/`merge`/`reclaim` 接受可选 `idempotencyKey`，校验名称后按 `worktree:local:<approved_escalation>` 作用域与 `{action,name}` 摘要认领，同 key 重放返回记录并标 `meta.idempotentReplay=true` 而不再运行 git，`started` 无结果返回 `idempotency_ambiguous`，不同动作/名字返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`；只读 `list` 拒绝 key，schema 只在有 store 时广告字段；共享 `receipt::with_key_property` 同时被 office 使用。测试 `keyed_worktree_calls_replay_ambig_and_reject_a_different_request` 覆盖 create 重放不重建已删 checkout、remove 重放、冲突、语法非法 key、list 带 key、无 store 与手工 `started` 后 ambiguous。边界：远端 `RemoteWorktreeTool` 见下条增补；当时 `computer`、`browser_session` 仍未接（`computer` 见后条增补）。

**2026-12-31 增补（远端 worktree 幂等 receipt）**：远端 `RemoteWorktreeTool` 新增 `with_receipts(root, session)`，在 `Options.remote_fs` 与 receipt session 同时存在时接入 `<dataDir>/receipts/worktree/`；`create`/`remove` 接受可选 `idempotencyKey`，按远端 `target:workspace` 身份与 `worktree:remote:<approved_escalation>` 作用域、`{action,name}` 摘要认领，同 key 重放返回记录并标 `meta.idempotentReplay=true` 而不再发起 SSH，`started` 无结果返回 `idempotency_ambiguous`，不同动作/名字返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`；只读 `list` 拒绝 key，schema 只在有 store 时广告字段。测试 `keyed_remote_worktree_replays_from_receipt_without_running_ssh` 用离线种子 receipt 覆盖重放、冲突、list 带 key、非法名称、无 store 与 ambiguous，不依赖真实 SSH。边界：未做真实远端 create/remove 新联调；当时 `computer`、`browser_session` 仍未接（`computer` 见下条增补）。

**2026-12-31 增补（computer 输入动作幂等 receipt）**：`ComputerTool` 新增 `with_receipts(root, session)`，在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里接入 `<dataDir>/receipts/computer/`；`move`/`click`/`drag`/`scroll`/`type`/`key` 接受可选 `idempotencyKey`，按 workspace 与 `computer:local:<approved_escalation>` 作用域、去掉 key 后的规范化参数 JSON 认领，同 key 重放返回记录并标 `meta.idempotentReplay=true` 而不再向桌面发送输入，`started` 无结果返回 `idempotency_ambiguous`，不同请求返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`；观察动作、`focus` 与 `release` 拒绝 key，schema 只在有 store 时广告字段。测试 `keyed_computer_inputs_replay_without_touching_desktop` 用离线种子 receipt 覆盖重放、冲突、非法 key、非输入动作带 key、无 store 与 ambiguous，不调用 Win32 输入。边界：真实输入前仍受观察先行与授权策略约束，receipt 重放不会补做治理检查或观察状态更新；`browser_session` 随后于下条增补接入。

**2027-01-01 增补（research 认证请求头与页面级质量评分）**：`web_fetch` 与 `research` 接受可选 `headers` 对象（Cookie/Authorization/API-key 等显式凭据，最多 16 项）；`request_headers` 校验头名合法、禁止 `Host`/`Content-Length`/`Transfer-Encoding`/`Connection`/`Upgrade` 与 CR/LF，`fetch_page_with_headers` 把头部交给 `h_agent_net::Client`，跨源重定向仍丢弃凭证。`h-agent-net` 新增并重导出 `page_quality(html, text) -> 0..10` 与 `quality_label`，按正文长度、`article`/`main` 结构、标题与段落层级、发布时间提示和链接密度打分；`research` 在抓取后计算并在成功来源渲染 `Quality: N/10 (label; page-level heuristic)`。测试：`page_quality_rewards_structure_and_penalizes_link_farms`、`fetch_sends_optional_headers_and_rejects_host_override`、`research_auth_headers_reach_page_fetch_and_quality_is_reported`（本地回环 HTTP）。边界：登录只支持调用方显式传 Cookie/Authorization/API key，不是交互式浏览器登录；评分是无语义模型的页面级启发式；LLM 自主提问仍未实现。

**2027-01-01 增补（browser_session 幂等 receipt）**：`BrowserSessionTool` 新增 `receipts` 与 `with_receipts(root, session)`，在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里接入 `<dataDir>/receipts/browser_session/`；`navigate`/`click`/`type`/`press`/`screenshot` 接受可选 `idempotencyKey`，按 `<approved_escalation>` 身份与 `browser_session:local:<approved_escalation>` 作用域、去掉 key 后的规范化参数 JSON 认领；同 key 同请求重放直接返回记录并标 `meta.idempotentReplay=true` 而不再驱动浏览器，`started` 无结果返回 `idempotency_ambiguous`，不同请求返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`；`start`/`snapshot`/`status`/`close` 拒绝 key，schema 只在有 store 时广告字段。测试 `keyed_browser_actions_replay_from_receipt_without_a_browser` 用离线种子 receipt 覆盖重放、冲突、非法 key、非记录动作、无 store 与 ambiguous。边界：重放不补做浏览器存在性或页面状态检查；浏览器 helper 自身的真实动作仍由 Node/Chromium 执行。

**2027-01-01 增补（computer 显示器布局变化失效观察）**：`computer` 的观察状态新增显示器布局指纹（按 `index:primary:x,y,width,height` 拼接），`monitors` 成功结果带 `meta.layout`；每次观察写入当前布局，破坏性输入前若当前布局与观察时不同（热插拔或分辨率变化）则清空 generation/pending 并以 `COMPUTER_CODE_OBSERVE_FIRST` 要求重新观察。测试 `monitor_layout_fingerprint_changes_on_hotplug_or_resolution_change` 覆盖指纹随布局变化。边界：没有注册 OS 级显示器热插拔事件，变化在下一次输入前被动检测；仍仅 Windows。

**2027-01-01 增补（Microsoft 365 Work IQ MCP 预置与 MSI/DMG 打包脚本）**：`MCP_PRESETS` 新增 `m365-workiq`（类别 `productivity`，单端点 `https://workiq.svc.cloud.microsoft/mcp`，只读 `fetch`/`fetch_blob`/`call_function`/`ask`/`retrieve`/`list_agents`/`get_schema`/`search_paths`，写入 `create_entity`/`update_entity`/`delete_entity`/`do_action`），复用 `mcp preset install` 只读/读写分权与 `mcp login`；测试更新配置与 CLI 列表预期。发布侧新增 `scripts/install/wix/Product.wxs`（WiX v4 MSI：Program Files、PATH、开始菜单快捷方式）与 `scripts/install/macos-dmg.sh`（H-Agent.app + Applications 链接，ad-hoc 签名），并接入 `.github/workflows/release.yml` 的 Windows/macOS 构建与上传步骤。边界：Work IQ 需要启用服务的 Microsoft 365 租户与 Entra 委托认证，未做真实账号 OAuth/在线 MCP 调用；MSI/DMG 尚未实跑发布，DMG 未公证、MSI 仅用作者自签名证书。

**2027-01-01 增补（内置本地 email 工具：IMAP/SMTP 隐式 TLS 与 STARTTLS）**：新增内置 `email` 工具（`crates/tool/src/builtin/comms/email.rs`），由操作者环境 `H_AGENT_EMAIL_ADDRESS`/`H_AGENT_EMAIL_PASSWORD` 与至少一个 `H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_SMTP_HOST` 启用；`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 选 `implicit`（默认，端口 993/465）或 `starttls`（端口 143/587），可选 `H_AGENT_EMAIL_CA_FILE` 追加私有 PEM 根证书（不可读或空包时视为配置不完整）。配置不完整或缺密码时工具缺席并在启动 notes 写明原因，凭据不进入 schema/结果。`h-agent-net` 新增 `Connection::upgrade_tls` 以在 STARTTLS 协商后原地包装同一 TCP 流并保留取消标记/截止时间；IMAP 在 `LOGIN` 前 `STARTTLS`，SMTP 核验 EHLO 宣告 `STARTTLS` 后升级并重发 `EHLO`，升级前发现缓冲有多余字节即失败，不回退明文。动作 `list`（`LIST "" "*"`）、`search`（`UID SEARCH ALL` + `BODY.PEEK[HEADER.FIELDS (...)]` 摘要，`limit` 封顶 50）、`read`（`UID FETCH (BODY.PEEK[])`，RFC 2047/multipart/base64/quoted-printable 解码、HTML 经 `h_agent_net::to_text` 转文本、正文截 20000 字符）与 `send`（`to` 1–20 个去重 addr-spec，单行主题 RFC 2047，正文 UTF-8 base64，SMTP `EHLO`/`AUTH LOGIN`/`MAIL FROM`/`RCPT TO`/`DATA` 点填充/`QUIT`）。IMAP 用 `EXAMINE` 只读信箱，所有模式策略 `ask`；`email_unavailable`/`email_failed` 区分配置与传输错误。测试：12 项 `email::tests`（配置脱敏/安全模式解析、纯函数解码、参数校验、脚本化隐式 TLS 与 STARTTLS 的 IMAP/SMTP 流测试、服务器不宣告 STARTTLS 的拒绝），以及 `email_requires_a_configured_account` 注册测试；`policy_decisions` 与 `tool_surface_budget` 通过。边界：只支持 `AUTH LOGIN`、不回退明文、不支持附件/草稿/删除/移动、HTML 发信与 IPv6 方括号主机；未做真实 TLS 账号联调。同批修复团队板 `write_atomic` 在 Windows 上并发读取时 `rename` 偶发 `PermissionDenied`：目标文件短暂被读打开时最多重试 50 次（每次 5ms）再报错，稳定 `a_task_enqueued_mid_run_is_consumed_by_a_pull_worker` 并发用例。

**2027-01-01 增补（OS 级显示器热插拔/分辨率事件监听）**：`h-agent-exec::computer` 新增 `display_event_state() -> (u64, bool)`：进程首次调用时在后台线程创建隐藏顶层窗口（`WS_POPUP`、不可见；不用 `HWND_MESSAGE` 是因为消息专用窗口收不到广播），消息循环计数 `WM_DISPLAYCHANGE` 广播，并通过 `RegisterDeviceNotificationW` 订阅 `GUID_DEVINTERFACE_MONITOR` 的设备接口到达/移除/即将移除事件（忽略非显示器广播）；函数返回单调事件序号与监听是否就绪，线程/窗口创建失败或非 Windows 返回 `(0, false)`，非 Windows 后端仍为占位。`computer` 工具的观察状态新增 `event_sequence`：每次成功观察记录当时的 OS 事件序号与布局指纹；破坏性输入前若序号与观察时不同，即使布局尚未变化也清空 generation/state 并以 `COMPUTER_CODE_OBSERVE_FIRST` 要求重新观察；`monitors` 成功结果在 `meta.layout` 之外新增 `meta.displayEvents: { sequence, watcher }`。测试：`computer::imp::tests::display_event_watcher_is_ready_and_counts_native_messages`（监听就绪、计数 `WM_DISPLAYCHANGE`、只计数显示器接口设备到达、忽略无关设备类型）、`builtin::computer::tests::os_display_event_invalidates_observation_before_input` 与 `monitors_reports_each_display_with_index_primary_and_rectangle` 的 `meta.layout`/`displayEvents` 断言。边界：事件经隐藏窗口在后台线程消费并仅作失效信号，不缓存枚举结果、不主动推送 UI；仍仅 Windows。

**2027-01-01 增补（本地 email 附件收发、草稿与邮箱写操作）**：`crates/tool/src/builtin/comms/email.rs` 扩展为 9 个动作。MIME 解析改为统一 `parse_message`：递归 multipart，文本部分按 plain 优先、HTML 经 `to_text` 汇总正文，带 `Content-Disposition: attachment`、有文件名或非文本的叶子部分解码为附件（支持 base64/quoted-printable、RFC 2231 `filename*` 百分号解码、`Content-Type name=` 回退），`read` 输出与 `meta.attachments` 列出附件名/类型/字节数。`send` 接受可选工作区相对 `attachments`（最多 10 个、各 ≤10 MiB、合计 ≤20 MiB；canonicalize 校验在 workspace 内；按扩展名猜 Content-Type），生成 `multipart/mixed` base64 正文与附件，文件名附 ASCII 安全名与 RFC 2231 UTF-8 `filename*`；`load_outgoing_attachments` 拒绝绝对路径/`..`/目录/越界符号链接。SMTP 记录 EHLO 能力，仅宣告 `AUTH PLAIN`（无 LOGIN）时发送 `AUTH PLAIN <base64(\0user\0pass)>`，否则沿用 `AUTH LOGIN`。新增 `draft`（可选 `to`/`subject`/`body`/`attachments` 至少一项，IMAP `APPEND <mailbox> (\Draft) {len}` 等待 `+` continuation 后写 literal，默认 `Drafts`）、`mark`（要求显式 `seen` 布尔，`SELECT` 后 `UID STORE <uid> ±FLAGS.SILENT (\Seen)`）、`move`（`SELECT` + `UID MOVE <uid> <target>`）、`delete`（`SELECT` + `UID STORE +FLAGS.SILENT (\Deleted)` + `UID EXPUNGE <uid>`）、`attachment`（`EXAMINE`+`BODY.PEEK[]`，按不区分大小写 `name` 选附件，单附件可省，`write_workspace_file` 拒绝绝对路径/`..`/父目录或目标符号链接逃逸，≤10 MiB，返回相对路径）。`idempotencyKey` 扩到所有写动作（`send`/`draft`/`mark`/`move`/`delete`/`attachment`），`list`/`search`/`read` 仍拒绝。测试：`email::tests` 从 12 项增至 19 项（新增附件解析与 RFC 2231 文件名、构造并回读 multipart 附件、仅 PLAIN 时 SMTP AUTH PLAIN、APPEND continuation 与写命令流、工作区附件读写与逃逸拒绝、缺失 IMAP 端点时新动作报 `email_unavailable`、空 draft 与越界发送附件在联网前报 `bad_args`）。边界：仍不回退明文、不支持 HTML 发信、`search` 无查询语法、`move`/`delete` 依赖服务器 `UID MOVE`/`UID EXPUNGE`（失败如实报 `email_failed`）、未做真实邮箱账号联调。

**2027-01-01 增补（外部动作统一幂等 receipt：MCP 非只读工具、transcribe、image_gen、email send）**：`h-agent-tool` 将 `receipt` 模块公开并新增泛型 `IdempotentTool<T>` 包装器：有 receipt store 时在 schema 补 `idempotencyKey`，调用时校验并剥掉 key（不透传给远端/内部工具），按 `scope_prefix:<approved_escalation>` 与去掉 key 的规范化参数 JSON 认领；同 key 同请求重放记录并标 `meta.idempotentReplay=true` 且不执行内层工具，`started` 无结果返回 `idempotency_ambiguous`，不同参数返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`，非字符串 key 返回 `bad_args`；`Receipts` 可克隆。运行时 MCP 桥对所有未被 `read_tools` 标为只读的远端工具（写工具与未分类工具）套 `IdempotentTool`，共享 `<dataDir>/receipts/mcp/` 会话 store，`scope=mcp:<server>:<remote>`；只读 MCP 工具保持原 schema/参数直通。`register_remote_tools` 与 `McpRefreshTool` 的新增工具都走同一包装路径。`transcribe` 与 `image_gen` 在有会话 store 时分别包装到 `<dataDir>/receipts/transcribe/`、`<dataDir>/receipts/image_gen/`；`email send` 单独接入 `<dataDir>/receipts/email/`，只对 `send` 接受 key，`list`/`search`/`read` 拒绝 key。测试：`receipt::tests::idempotent_wrapper_*`（schema 广告/不广告、重放、冲突、key 剥离、无 store、未完成认领 ambiguous）、`builtin::email::tests::send_receipt_replays_without_sending_twice_and_reads_reject_the_key`、`wiring::tests::mcp_write_tool_receipt_replays_without_calling_the_server_twice`（MCP 写工具重放不二次调用远端并验证 key 不外泄，只读工具不广告 key）。边界：仍是单机 receipt 文件，不是跨机器集群租约；MCP 只读工具如自行收到 key 仍按远端 schema 处理，不记录也不拦截；未做真实 MCP 服务器或外部转账/邮件账号联调。

**2027-01-01 增补（research 正文抽取 Readability 风格评分）**：`crates/net/src/convert/html.rs` 的 `article_text` 在 `<article>`/`<main>` 外改为建造一棵无依赖的容错元素树（忽略不配对闭合标签，未闭合元素在最近祖先闭合处收尾；`br`/`img`/`meta` 等空元素不压栈），再对候选块（`div`/`section`/`td`/`th`/`blockquote`/`pre`/`body`/`p`）统计子树段落（`p`/`pre`/`blockquote`）字数、逗号数、段落数、链接字数、非段落字数及 class/id 正负线索（`post-content` 等加权，`comment`/`sidebar`/`nav` 等显著降权），按链接密度额外扣分后选最高分块；不足 60 字段落正文的块不参与，回退去站点外壳的整页文本。外层包裹区块与链接农场同时存在时只保留内层正文，评论区与侧栏链接不会混入。新增测试 `article_text_scores_the_prose_block_over_sidebar_and_comments`、`article_text_picks_the_inner_prose_block_inside_a_link_heavy_wrapper`、`article_text_handles_unclosed_markup_without_losing_prose`。边界：仍是启发式，不是完整 Readability；不执行脚本、不解析 Shadow DOM、不做 DOM 树修复后的完整 HTML5 规范化；`to_text` 行为不变，`research` 的正文来源仍从原始 HTML 抽同站链接。

**2027-01-01 增补（跨机器共享文件系统会话租约）**：`crates/session/src/log/lease.rs` 的 `SessionLease` 拆成 `Local`（保留原 OS 文件锁 + 单调 `epoch` 语义）与 `Shared` 后端。新增 `acquire_shared(data_dir, session_id, ttl)`：在 `<dataDir>/leases/<id>.shared/` 下以 `create_new` 原子创建按 20 位编号命名的不可变 epoch 记录（`agent-session-shared-lease-v1`，含 `epoch`/`owner`/`expires`/`state`），最高编号记录代表当前租约；活动且未过期的记录让其他宿主得到 `Conflict`，已释放或过期的记录允许下一宿主原子创建下一 epoch，并发争抢只有一个赢家，损坏的最新记录按 `Invalid` fail closed。owner token 带主机名、pid、纳秒与序号；后台心跳线程每 `ttl/3` 用“临时文件 + rename”原子刷新自己记录的 `expires`（记录丢失/换主/非 active 时自停）；`ensure_current()` 校验最高 epoch、owner token、active 状态与 `expires > now`，`release()` 停心跳并把当前记录标为 released（`Drop` 调 `release`），旧宿主被 epoch 栅栏挡住。`acquire_configured` 读取 `H_AGENT_SESSION_LEASE_MODE=local`（默认）/`shared` 与 `H_AGENT_SESSION_LEASE_TTL_MS`（默认 30000ms，非法值 `Invalid`），已接入 `h-agent web` 宿主与可用性检查、`h-agent chat` 与 `h-agent-runtime` 的崩溃恢复打开路径。测试：`log::lease::tests` 新增 5 项（共享独占/释放后接管/旧 epoch 栅栏、过期后接管并停旧心跳、坏记录 fail closed、6 线程并发仅一个赢家、TTL 解析），保留原有 6 项本地租约测试；`cargo test -p h-agent-session --lib` 68 项通过，`cargo clippy -p h-agent-session --all-targets -- -D warnings` 通过。边界：共享后端要求共享文件系统保证 create-new/rename 原子且跨主机可见，主机时钟偏差应远小于 TTL；这是带 epoch 栅栏的 TTL 租约，不是跨不可信网络的 RPC/共识租约；同会话所有宿主必须使用同一模式（local 与 shared 不互相阻塞）；旧 epoch 记录保留用于计数与栅栏，未做自动清理；仍未做双机真实 NFS/SMB 联调。

**2027-01-01 增补（交互式浏览器登录 profile 与 `web_fetch`/`research` `auth`）**：新增 `h-agent auth browser login <url> [--profile <name>] [--timeout <sec>] [--json]`、`list [--json]`、`logout <name> [--json]`（`crates/cli/src/auth/browser.rs`，在 `crates/cli/src/lib.rs` 的 `auth` 分支优先于 OAuth 分派）。`login` 用 Node helper 新增的 `--login` 模式（`browser_helper.mjs`）启动可见 Chromium/Edge（独立 `--user-data-dir=<dataDir>/web-auth/browsers/<name>/` 与 `--remote-debugging-port=0`），通过 CDP `Page.navigate` 打开页面并回报 `ready`；操作者手动登录后按 Enter，helper 用 `Network.getAllCookies`（回退 `Storage.getCookies`）导出 cookie 并关闭浏览器。`crates/tool/src/builtin/web/web_auth.rs` 定义 `WebAuthProfile`/`BrowserCookie`，校验 profile 名（`[A-Za-z0-9._-]{1,64}`，拒绝 `.`/`..`）、cookie 名/值（拒控制字符与 `;`）、域名/path/过期时间，单文件 ≤2 MiB、≤500 条 cookie，原子写入 `<dataDir>/web-auth/<name>.json`（Unix `0600`），`list` 跳过损坏文件并只输出名称/数量/保存时间/来源 URL，`logout` 同时删除 cookie 文件与持久浏览器目录；所有 CLI 输出、工具输出与诊断都不打印 cookie 值。`web_fetch` 与 `research` 新增可选 `auth` 参数：联网前加载 profile，按 URL 的域（host-only 或前导点子域）、path 边界、`secure`（仅 HTTPS）与过期时间筛选 cookie 生成 `Cookie` 头（按 path 长度/域长度/名称排序，header 上限 8192 字节）；`auth` 与显式 `Cookie` 头同时传返回 `bad_args`，profile 缺失/损坏在发请求前返回新错误码 `web_auth_unavailable`；`research` 仅在页面抓取时带 profile cookie，搜索请求不带，`meta.auth` 只记 profile 名；跨源重定向仍由 HTTP 客户端丢弃凭证。`builtin/mod.rs` 在 `Options.data_dir` 非空时为两工具接 `with_auth_dir`。测试：`web_auth::tests` 2 项（profile 往返/匹配/排序/列表/删除与非法名称/cookie/JSON 拒绝）、`web_tools.rs` 2 项（`fetch_uses_saved_browser_login_profile_cookies`、`research_sends_profile_cookies_only_on_page_fetches`，含冲突、缺失 profile 与不泄漏 cookie 值）、CLI `auth::browser::tests` 3 项（list 不泄漏值、logout 清理、login 参数校验）；另手工用真实浏览器跑通 `browser_helper.mjs --login` 的 `ready → finish → done` 导出 cookie 往返。边界：当时仅支持本机 Chromium 系浏览器（Edge/Chrome/Chromium，`H_AGENT_BROWSER` 可覆盖），2027-01-02 增补 Firefox；需要手动操作并保留持久用户目录；profile 文件在 Windows 上为 DPAPI 封装（旧明文文件仍可读），其他平台为明文 JSON（`0600`）；交互式登录本身不在自动化门禁内（自动化覆盖参数、存取、匹配与工具注入）；LLM 自主提问仍未实现。

**2027-01-01 增补（research 第二轮 LLM 自主提问）**：新增 `crates/tool/src/builtin/web/research_planner.rs`：`ResearchPlanner` trait 与默认 `LlmResearchPlanner`（`provider: Arc<dyn Provider>` + model 名）；`ResearchPlanContext` 携带原问题、已搜查询计划与首轮成功来源的标题/URL/节选（最多 4 条、每条节选 600 字符、问题 800 字符），请求不提供工具并要求严格 JSON `{"queries":[...]}`（也容忍代码围栏、前后说明、纯数组）；回复上限 16K 字符、输出 token 预算 512、`temperature` 0.2，出现工具调用、流错误或超长均返回 `Err`。`parse_follow_ups`/`sanitize_queries` 把建议规范成单行纯文本：去控制字符、折叠空白、去列表前缀与包裹引号、≤200 字符且至少含字母，最多取 `MAX_FOLLOW_UPS=2` 条，大小写不敏感去重并排除已搜计划；自定义 `ResearchPlanner` 的实现也经同一过滤器。`ResearchTool` 新增 `with_planner`，`Options.research_planner` 在 `platform_options` 里当 `BuildOptions.model` 非空时接 `LlmResearchPlanner`；第二轮在首轮有成功来源且仍有 `maxSources` 余量时调用规划器：成功（包括返回空数组表示无需补搜）记 `meta.followUpSource="llm"`，报告用 `Queries chosen by the model from the first-round excerpts:`；规划器报错回退内置词项启发式，记 `meta.followUpSource="heuristic"`、`meta.plannerFallback=true`，报告 Notes 写明回退；未接规划器（如直接 `ResearchTool::new` 的单测）保持原词项启发式与旧输出不变。工具描述与 `crates/cli/src/admin/capabilities.rs` 同步更新。测试：`research_planner::tests` 4 项（解析/净化/超限/围栏与数组、非法 JSON 拒绝、请求有界且无工具、provider 失败/空上下文/空模型返回 Err）；`web_tools.rs` 新增 3 项（`research_second_round_uses_model_planned_queries`、`research_planner_failure_falls_back_to_term_heuristic`、`research_accepts_an_empty_model_plan_without_a_second_round`）；`research::tests` 新增报告标题与回退说明渲染断言；`runtime` 新增 `research_planner_is_wired_only_when_a_model_name_is_present`。边界：规划器复用当前会话 provider/model 直接流式调用，额外消耗一次模型请求，但不单独计入会话用量统计；只生成后续搜索查询，不抓链接、不登录；未接入规划器或失败时仍用词项启发式；权威性排序、页面质量评分与正文抽取仍为无模型启发式。

**2027-01-01 增补（email 能力探测回退与 IPv6 主机）**：`crates/tool/src/builtin/comms/email.rs` 的 `ImapSession` 新增懒加载 `ensure_capabilities()`（发送 `CAPABILITY`，解析 `* CAPABILITY ...` 行及 `[CAPABILITY ...]` 括号形式，大小写不敏感并缓存；服务器拒绝或无列表时视为无能力继续走基础命令）与 `has_capability`。`move` 在宣告 `MOVE` 时仍发 `UID MOVE`，否则依次 `UID COPY` → `UID STORE +FLAGS.SILENT (\Deleted)` → `UID EXPUNGE`（有 `UIDPLUS`）或 `EXPUNGE`，`meta.mechanism` 记 `move`/`copy+delete`；`delete` 在 `UIDPLUS` 下用 `UID EXPUNGE`，否则用 `EXPUNGE`，`meta.expunge` 记 `uid`/`mailbox`（邮箱级 `EXPUNGE` 会清理该信箱所有已标 `\Deleted` 邮件，文档已写明）。主机校验 `valid_host` 接受域名、IPv4、方括号 IPv6（`[::1]`）与裸 IPv6，`host_in_url` 建 URL 时补方括号、`host_for_tls` 去方括号传给 STARTTLS 升级；`crates/net/src/transport/tls.rs` 的 `connect_via` 对 HTTPS 的 IPv6 `[host]` 去方括号后再作为 rustls `ServerName`，使 IPv6 隐式 TLS 也能握手。工具描述与 `crates/tool/README.md`、`docs/manual/using.md` 同步。测试：`email::tests` 新增 7 项（`imap_capabilities_parse_untagged_and_bracket_forms`、`move_falls_back_to_copy_store_and_expunge_without_move_capability`、`move_uses_uid_move_when_advertised`、`delete_falls_back_to_mailbox_expunge_without_uidplus`、`delete_uses_uid_expunge_when_uidplus_is_advertised`、`host_validation_accepts_ipv6_literals_and_rejects_bad_hosts`、`plaintext_imap_connects_over_bracketed_ipv6_loopback`）；`cargo test -p h-agent-tool --lib email` 32 项通过。边界：`UID COPY` 成功而后续删除失败时目标信箱可能留下副本；邮箱级 `EXPUNGE` 不是单封精确清理；仍无真实 IMAP/SMTP 账号或 TLS 账号联调；OAuth/XOAUTH2 仍未实现。

**2027-01-01 增补（research 语义评判：候选排序与页面质量）**：新增 `crates/tool/src/builtin/web/research_judge.rs`：`ResearchJudge` trait（`rank_candidates`、`score_pages`）与默认 `LlmResearchJudge`（provider + model，无工具，`temperature=0`，统一 `complete`/JSON 解析，回复上限 32K 字符；候选与页面列表各自严格校验，分数四舍五入并夹到 0-10）。候选排序上下文含原问题与每条查询前 4 个候选的标题/URL/摘要/查询（摘要截 300 字符，请求内再截 800；`Candidate.snippet` 由 `merge_hits` 从搜索 `Hit.snippet` 保留首条非空值），`judge_rank_lists` 按分数稳定重排已评候选、未评候选保持原序在后，无匹配分数视为失败回退；页面质量上下文含原问题与最多 8 个成功非重复来源的标题/URL/节选（节选请求内截 800 字符），`apply_quality_judge` 要求每个目标来源都有分，部分覆盖或零匹配视为失败回退，避免同一报告中混用模型分与启发式分。`ResearchTool` 新增 `with_judge`，`Options.research_judge` 在 `platform_options` 的 `BuildOptions.model` 非空时接 `LlmResearchJudge`（与 `research_planner` 并列）；报告 `Quality` 行在模型评分时标 `model semantic`，否则保持 `page-level heuristic`，Notes 标明模型排序/回退，meta 新增 `rankingSource`/`qualitySource`（`llm` 或 `heuristic`）与 `judgeFallback`（仅回退时出现）。未接 judge（直接 `ResearchTool::new` 的单测）保持旧输出不变。测试：`research_judge::tests` 4 项（解析对象/数组/围栏与夹值、坏形状拒绝、请求有界且无工具、provider 失败/工具调用/空输入/空模型返回 Err）；`web_tools.rs` 新增 3 项（`research_uses_semantic_judge_for_ranking_and_quality`、`research_judge_failure_falls_back_to_heuristics`、`research_judge_partial_quality_reply_falls_back_instead_of_mixing_labels`）；`research::tests` 新增语义质量与排序渲染断言；`runtime` 的 `research_planner_is_wired_only_when_a_model_name_is_present` 同时断言 judge 接线。边界：语义评判复用当前会话 provider/model，默认一轮 research 至多多出 3 次模型请求且不单独计入会话用量统计；只评标题/URL/摘要/节选，不抓链接、不登录；模型排序只覆盖每条查询前 4 个候选，其余保持启发式顺序；模型失败/部分响应回退确定性启发式；正文抽取仍为轻量容错元素树 + Readability 风格启发式，非完整 Readability，不执行脚本或解析 Shadow DOM。

**2027-01-01 增补（article_text 静态 Readability 完善）**：`crates/net/src/convert/html.rs` 的 `article_text` 升级为静态 Readability：`drop_elements` 先移除 `<!-- ... -->` 注释；`parse_tree` 记录父节点 `parent`；`class_id_text` 只解析 `class`/`id` 属性值（`href="/article/content"` 等无关属性不再影响评分），`class_weight` 扩展正负词表（正向 article/content/entry/hentry/main/page/post/prose/story/markdown/body/text；负向 comment/footer/sidebar/nav/menu/advert/promo/share/social/related/recommend/breadcrumb/popup/modal/banner/cookie/sponsor/skyscraper/disqus/shoutbox/supplemental/pagination/pager/gdpr/rss/extra 等，按 token 边界匹配避免 `particle` 之类误命中）。无 `article`/`main` 时 `select_readability_blocks` 对每个 `p`/`pre`/`blockquote` 段落计算 `content = 1 + commas + min(chars/100, 3)` 并加到父候选与祖父候选的一半，候选基础分为标签权重（article/main 10、div/section 5、pre/td/th/blockquote 3、body 0 等）加 class/id 权重，按链接密度降权（>0.5 乘 0.2、>0.25 扣 25），要求段落正文 ≥60 字；非负 class/id 候选优先于负向候选，因此评论/侧栏即使文本更多也不会压过正文。选定主候选后 `aggregate_siblings` 按文档顺序聚合兄弟块（主候选本身、同 class、得分达主分 20%/10 分门槛、或正向 class 且段落 ≥60 字），拼接被拆到兄弟容器的文章；`render_cleaned_subtree` 在渲染前递归去掉内部 `script`/`style`/`nav`/`footer`/`aside`/`form`/`button`/`select`/`textarea` 等标签及 class/id 负向控件（share/related/comments/ads 等），`article`/`main` 分支同样应用该清理。没有段落得分时回退 `select_main_block_heuristic`（保留原结构启发式），再回退去外壳整页文本。测试：`html::tests` 新增 5 项（`class_weight_reads_only_class_and_id_attributes`、`readability_joins_article_siblings_and_drops_inline_widgets`、`readability_prefers_positive_candidate_even_when_comments_have_more_text`、`readability_ignores_comments_scripts_and_dropped_inside_article_widgets`、`readability_does_not_boost_containers_from_unrelated_href_keywords`）；`cargo test -p h-agent-net --lib html` 21 项通过。边界：仍是静态 HTML 抽取，不执行脚本（脚本生成 DOM 不在范围内）、不解析 Shadow DOM 或 iframe 内文档；不实现完整 HTML5 规范化修复，沿用容错元素树；正文过短（<60 字段落）回退结构启发式/整页文本。

**2027-01-01 增补（会话租约 HTTP 协调器后端）**：`crates/session/src/log/lease_rpc.rs` 新增单协调器 JSON/HTTP 租约协议与 `LeaseCoordinator`（单 `Mutex<HashMap>`）：`POST /lease/acquire|renew|verify|release`，`acquire` 在活动未过期时返回 409，否则发放单调递增 epoch（释放或过期后接管递增）；`renew`/`verify` 校验 epoch、owner、active 与未过期，`renew` 刷新 expiry；`release` 标记释放；`ttlMs` 限定 1..=86,400,000，session 用 `is_safe_session_id`，owner 限 1..=256 可打印 ASCII。`serve_lease_http` 非阻塞 accept 循环支持 `shutdown` 标志，解析受限请求头/体（各 64 KiB 上限），支持可选 bearer token（常量时间比较）与 400/401/404/405/409 状态。`crates/session/Cargo.toml` 新增 `h-agent-net` 依赖；`SessionLease` 新增 `LeaseBackend::Rpc` 与 `acquire_rpc(session_id, url, token, ca_file, ttl)`：用 `h_agent_net::Client` 调协议、后台线程每 `ttl/3` 续租（遇到 Conflict 自停）、`ensure_current()` 调 `/lease/verify` 并检查返回 epoch、`release()` 停心跳并发 `/lease/release`；`acquire_configured` 新增 `H_AGENT_SESSION_LEASE_MODE=rpc`，读取 `H_AGENT_SESSION_LEASE_URL`（必填）、`H_AGENT_SESSION_LEASE_TOKEN`、`H_AGENT_SESSION_LEASE_CA_FILE` 与 `H_AGENT_SESSION_LEASE_TTL_MS`。新增独立二进制 `h-agent-lease-coordinator`（`crates/cli/src/lease_coordinator.rs`，`--bind` 默认 `127.0.0.1:8790`）。`crates/session/README.md`、`docs/contracts/cli.md` 与 `docs/contracts/cli.zh.md` 同步。测试：`lease_rpc::tests` 3 项（协调器独占/栅栏/续租/释放与非法参数、过期接管递增 epoch、带 bearer token 的 HTTP 回环全流程与关闭），`lease::tests` 新增 1 项（RPC 租约独占、跨 TTL 心跳续租、释放后栅栏、接管递增 epoch 并挡住旧 epoch、关闭协调器）；`cargo test -p h-agent-session --lib lease` 16 项通过。边界：单协调器内存状态不是 Raft/复制共识，重启丢全部租约并让所有宿主在重新获取前失败关闭；HTTP 无内建 TLS，仅限回环/可信内网或前置 TLS/SSH 隧道；token 为可选共享 bearer，不是 mTLS；未做跨主机真实网络联调。

**2027-01-01 增补（记忆向量检索：确定性多表 LSH ANN）**：新增 `crates/cli/src/memory/memory_ann.rs`，实现 `AnnIndex::build`/`candidates`：对当前向量窗口用固定种子（`0x4841_4745_4e54_414e`）SplitMix64 生成 8 张表、每表 8-bit 签名，每个超平面取 8 个不重复坐标带 ±1 权重做稀疏带符号随机投影；零向量不入桶。查询时对同桶候选并集精确余弦排序（分数相同按 `seq` 新者优先），未命中条目按原顺序追加保证完整置换；查询为零向量、维度不符、索引空或候选并集为空时回退全量候选（调用方仍走精确余弦，维度不符报错）。`EmbeddingRetriever::rank` 在候选数 ≥ `ANN_MIN_CANDIDATES`(96) 时构建索引走 ANN，<96 保持精确余弦；默认 `maxEntries=64` 行为不变，上限仍 512；索引是请求内派生结构，不写磁盘。`docs/manual/overview.md`、`docs/planning/agent-gaps.md` 同步。测试：`memory_ann::tests` 2 项（192 个 8 簇 32 维向量精确查询必为候选、候选有序且两次构建一致、候选数小于总数；零查询/维度不符/空索引/混合维度回退）、`memory_retriever::tests` 新增 1 项（160 条本地向量候选集启用 ANN 路径且精确匹配仍排第一），`cargo test -p h-agent-cli --lib memory_retriever` 15 项通过。边界：LSH 是近似检索，非命中条目保留原序（不保证全部候选精确排序）；索引每次召回重建、不跨请求复用；无神经网络语义向量。

**2027-01-01 增补（记忆内置离线哈希向量后端）**：`crates/cli/src/memory/local_embedding.rs` 新增确定性特征哈希嵌入：小写 Unicode 字母数字词元（单 ASCII 字符权重 0.5，其余 1.0）+ 词元字符 2-gram/3-gram（各 0.5）经 FNV-1a 带符号哈希到 256 维并 L2 归一化，支持中英文、空文本/纯标点为全零向量。`memory.embedding.endpoint` 写成保留值 `"local"`（大小写不敏感；`model` 仍必须非空，建议 `local-hash-v1`）时 `EmbeddingRetriever` 走本地分支：忽略 `apiKeyEnv`（不要求环境变量）、不创建/不发送 HTTP 请求，仍复用进程内与 `<dataDir>/memory/embeddings.json` 派生缓存，`from_config` 返回 `HybridRetriever` 且 `meta.retrieval` 标为 `hybrid-rrf-local`（远端仍 `hybrid-rrf`）；词法+本地向量仍按 RRF 融合与轻度新近加权，词法或向量任一得分都可参与。`docs/manual/overview.md`、`crates/config/src/types.rs` 注释与路线图同步。测试：`local_embedding::tests` 3 项（拼写错误查询更接近相关事实、CJK 确定性与归一化、空文本/纯标点/零维安全），`memory_retriever::tests` 新增 2 项（本地 endpoint 不需要 key/网络且余弦把拼写错误查询排到相关条目、本地缓存写盘不存原文并可重载），`cargo test -p h-agent-cli --lib memory_retriever` 14 项通过、`local_embedding` 过滤 4 项通过。边界：哈希向量不是神经网络语义模型（不理解同义词/跨语言语义），仍对最近 `maxEntries`（默认 64、上限 512）做精确余弦线性扫描，无 ANN 索引；系统提示自动注入仍只走词法。

**2027-01-02 增补（租约 HTTP 协调器可选状态文件）**：`LeaseCoordinator` 新增 `state_file: Option<PathBuf>` 与 `LeaseCoordinator::with_state_file(path) -> Result<Self>`（`new()` 保持纯内存）；状态文件格式 `{version:1,records:{session:{epoch,owner,expiresAtMs,active}}}`（`MAX_STATE_BYTES=8 MiB`、`STATE_VERSION=1`），启动时校验版本、session 安全性、epoch>0、owner 合法性，损坏/非法直接拒绝启动。`acquire`/`renew`/`release` 在互斥锁内先持久化（临时文件 + rename，Unix `0600`），失败时回滚内存记录并返回新的 `RpcError::Internal`（HTTP 500；客户端映射 `ErrorKind::Io`），不向调用方确认未落盘的租约；`verify` 只读。释放/过期记录保留为墓碑以跨重启保持 epoch 单调。`crates/cli/src/lease_coordinator.rs` 新增 `--state-file <path>`（或 `H_AGENT_SESSION_LEASE_STATE_FILE`；空值/缺值 exit 2，加载失败 exit 1），usage 同步。测试：`h-agent-session --lib lease_rpc` 增至 4 项（新增 `coordinator_state_file_survives_restart_and_keeps_epochs_monotonic`：acquire 落盘、重启后 verify/renew/release 保持、下次获取 epoch=2、拒绝错误版本/坏 JSON/不安全 session）；`cargo check -p h-agent-cli --bin h-agent-lease-coordinator` 通过。边界：状态文件仅供单个协调器进程重启恢复，不是复制共识；未做多协调器或共享文件系统并发写；未新增 CLI 二进制级集成测试（`with_state_file` 单测覆盖）。

**2027-01-02 增补（租约 HTTP 协调器的多节点复制共识模式）**：`crates/session/src/log/lease_rpc.rs` 为 `LeaseCoordinator` 新增 `with_cluster(state_file, id, peers, token)`：节点 `id` 为对外基址 URL，`peers` 为其他节点基址；内部新增 `POST /raft/vote`、`POST /raft/append`、`POST /raft/status`，每个连接由独立线程处理（跟随者转发客户端请求时仍可接收领导者复制）。实现 Raft 风格状态机：领导者选举（随机化 500-900ms 选举超时、并发拉票、term/votedFor 持久化）、日志复制（`nextIndex`/`matchIndex`、`/raft/append` 冲突索引回溯）、仅当前 term 多数派提交、新领导者 no-op 条目提交旧 term 日志、提交后应用到租约记录；客户端 `/lease/acquire|renew|verify|release` 在跟随者转发给当前领导者，领导者写操作先做多数派心跳确认再追加并等待提交（3s 超时），`verify` 也经多数派确认后读取；失去多数派或未选出领导者时拒绝服务。租约命令携带提议时的 `nowMs`，使各副本确定性重放 acquire/renew/release；状态文件扩展为 `{version:1,records,term,votedFor,log,commitIndex}`（旧单节点文件可直接加载），每次 term/日志/提交/记录变更临时文件+rename 落盘，启动校验日志 term/命令 session/owner/ttl 与 `commitIndex <= log.len()`。`crates/cli/src/lease_coordinator.rs` 新增 `--advertise <url>` 与 `--peers <url,url,...>`（通配 `--bind` 时要求 `--advertise`；`--advertise` 不可脱离 `--peers` 单独使用；`--peers` 空列表报错），配置 token 时节点间投票/复制/转发使用同一 bearer token；`serve_lease_http` 在集群模式启动 20ms ticker 驱动选举与心跳。同步 `crates/session/README.md`、`docs/contracts/cli.md`、`docs/contracts/cli.zh.md` 与路线图。测试：`lease_rpc::tests` 增至 5 项（新增 `cluster_replicates_leases_and_fails_over_with_quorum`：3 回环协调器带 token 与独立状态文件选举，经跟随者 acquire 后另一跟随者 verify/冲突 acquire，停掉领导者后剩余两节点重选并延续同一 owner/epoch、renew/release 后接管 epoch=2；再停一个节点后唯一领导者 verify/acquire 均失败关闭）；`cargo test -p h-agent-session --offline lease_rpc::tests` 5 项通过。边界：自研简化 Raft 风格实现，未做正式一致性证明/混沌测试；无动态成员变更、日志快照/压缩、PreVote/Leader Lease 优化；状态文件全量重写 `records+log`，大日志会变慢；仅在本机回环 3 节点验证，未做真实跨机/高延迟/网络分区注入联调；明文 HTTP 仍限回环/可信内网；命令超时后仍可能被后续领导者提交（标准 Raft 的客户端至少一次语义），依赖 TTL/epoch 栅栏保证安全。

**2027-01-02 增补（Raft 风格租约集群的日志压缩与快照安装）**：`crates/session/src/log/lease_rpc.rs` 的 `RaftMeta` 新增 `snapshot_index`/`snapshot_term` 与绝对索引辅助（`last_index`/`last_term`/`term_at`/`entry_at`/`compact_to`/`install_snapshot`），所有选举投票的新旧日志比较、`nextIndex`/`matchIndex`、冲突回溯、`advance_commit_locked`、提交应用与 `raft_status` 都改为按绝对索引计算。`apply_committed_inner` 每次应用后调用 `maybe_compact_inner`：留存日志达到 `LOG_COMPACT_THRESHOLD=32` 条时把已提交且已应用的日志前缀压进快照边界（快照状态即 `records`，不额外复制状态），只保留尾部日志；`CoordinatorState` 新增 `snapshotIndex`/`snapshotTerm`（旧状态文件默认 0 可直接加载），`load_state_file` 校验快照索引不超过提交索引且快照 term/index 成对有效，`persist_inner` 同步写入。新增 `POST /raft/snapshot` 与 `InstallSnapshotRequest`：领导者发现某跟随者 `nextIndex <= snapshot_index` 时发送当前租约记录快照（请求体上限按 `MAX_STATE_BYTES=8 MiB`，其余端点仍 64 KiB）；跟随者校验 term、快照索引/term 与记录字段后替换 `records`、在旧日志于快照边界 term 一致时保留尾部否则清空、重置 `last_applied` 并重放到 `leader_commit`，清空本地响应缓存并落盘；`AppendEntries` 对落后者返回 `conflictIndex=snapshot_index+1` 引导领导者转入快照路径。`raft_status` 新增 `snapshotIndex`/`snapshotTerm`。同步 `crates/session/README.md`、`docs/contracts/cli.md`、`docs/contracts/cli.zh.md` 与路线图。测试：`lease_rpc::tests` 增至 6 项（新增 `cluster_compacts_log_and_installs_snapshot_on_a_stale_follower`：3 回环节点带 token 与状态文件选举后停掉一个跟随者，经领导者提交 40 次 acquire 触发压缩并断言 `snapshotIndex >= 32`、`logLength < 32`；在原地址重启跟随者后等待其经快照追赶，断言其状态文件 `snapshotIndex > 0`、`commitIndex` 追平且含最后租约 `snapshot-s39` 与 owner）；`cargo clippy -p h-agent-session --all-targets --offline -- -D warnings` 通过，`cargo test -p h-agent-session --offline --lib lease_rpc::tests` 6 项通过。边界：仍为自研简化 Raft，未做动态成员变更、PreVote/Leader Lease/批量流水线、正式一致性证明或真实跨机/高延迟/分区注入联调；快照在单次 HTTP 请求内整包发送租约记录（受 8 MiB 上限约束），不是分块流式快照；压缩只在达到 32 条留存日志时触发，状态文件仍全量重写；明文 HTTP 仍限回环/可信内网或前置 TLS。

**2027-01-02 增补（Raft 风格租约集群的动态成员变更与 joiner 接入）**：`Inner`、`CoordinatorState` 与快照请求新增 `members: Vec<String>`（启动时若状态文件无成员则由 `id + --peers` 初始化并排序，加载校验非空、最多 64、节点 ID 1..=256 可打印 ASCII 且不重复），`Command::Membership { members }` 作为日志命令提交并在 `apply_committed_inner` 更新成员列表；选举拉票/当选初始化、`ensure_quorum`、`replicate_all`、`advance_commit_locked` 的多数派与副本集合、`/raft/status` 的 `members`/`peers` 全部改用动态成员列表；`/raft/vote` 对非成员候选人在提升任期前拒绝，`/raft/append` 与 `/raft/snapshot` 校验 `leaderId` 属于本节点成员。新增 `POST /raft/membership`（`{"add":"<url>"}` 或 `{"remove":"<url>"}`，跟随者转发给领导者，领导者持 `op_lock` 校验后经 `cluster_propose_locked` 提交，最多 64 个节点、领导者不能移除自己，被移除节点须存在、新增节点必须不存在）；提交后领导者对目标节点补发若干轮复制以启动新成员追赶或向被移除的可达节点送达最终提交使其停止竞选。`tick_cluster` 在节点不在成员列表时不再竞选；`with_cluster_joining` 与 CLI `--join`（要求 `--peers`）让全新节点以非投票 joiner 启动，收到成员领导者的复制后停止 joiner 并正常追平；`install_snapshot` 同时安装成员列表。同步 `crates/session/README.md`、`docs/contracts/cli.md`、`docs/contracts/cli.zh.md` 与路线图。测试：`lease_rpc::tests` 增至 7 项（新增 `cluster_changes_membership_and_admits_a_joining_node`：3 节点选出领导者后经剩余跟随者调用 `/raft/membership` 移除一个跟随者，断言返回成员 2 个、被移除节点学会自己离群、等待 1.2s 领导者角色与任期不变、2 节点多数派仍可 acquire；随后以 `with_cluster_joining` 启动第 4 个节点，断言加入前保持 follower 且未被复制、`POST /raft/membership add` 后成员 3 个、joiner 追平领导者提交索引并落盘 `membership-s1` 与成员列表、经新成员转发 verify 成功）；`cargo clippy -p h-agent-session --all-targets --offline -- -D warnings` 通过，`cargo test -p h-agent-session --offline --lib lease_rpc::tests` 7 项通过，`cargo check -p h-agent-cli --bin h-agent-lease-coordinator --offline` 通过。边界：仍是自研简化 Raft，成员变更为单节点串行单配置变更（非 Raft 联合共识，未实现自动重试/批量变更）；被移除且不可达的节点不会收到最终通知，但非成员投票被拒绝不会扰动任期，重新加入依赖其仍能接受现任领导者复制；joiner 加入前不参与投票也不提供租约转发；状态文件与快照仍全量写入，未做真实跨机/高延迟/分区注入联调；明文 HTTP 仍限回环/可信内网或前置 TLS。

**2027-01-02 增补（Raft 风格租约集群的联合共识成员变更与 PreVote）**：`Command::Membership` 新增 `joint: bool`（旧日志缺省为 `false` 保持兼容），`Inner`/`CoordinatorState`/`InstallSnapshotRequest` 新增可选 `pendingMembers`（状态文件写入 `pendingMembers`，快照携带当前配置与进行中联合配置）；`apply_committed_inner` 应用 `joint:true` 时把新配置写入 `pendingMembers` 并保留旧 `members`，应用 `joint:false` 时切换 `members` 并清空 `pendingMembers`。新增纯函数 `has_quorum` 统一计算提交/选举多数派：普通配置只需当前成员过半，联合配置必须同时满足旧配置与新配置各自过半；`advance_commit_locked` 改为按日志索引逐条判断并立即应用，使联合配置条目提交后其后的最终配置条目自动改用联合多数派；选举拉票（`start_election`）、当选初始化、`ensure_quorum` 的已联系副本集合、`replicate_all`/`replicate_peer` 的复制对象均按旧配置与 `pendingMembers` 的并集计算，`is_member_any` 允许联合过渡中的新成员参与投票与接受领导者复制；`/raft/membership` 由 `cluster_propose_locked` 先提交 `joint:true` 再提交 `joint:false` 两个日志条目，存在进行中过渡时拒绝新的变更；`maybe_finalize_joint_membership` 由领导者 tick 调用，若换届后 `pendingMembers` 仍在且未提交后缀没有匹配最终条目则自动补提最终配置并复制。新增 `POST /raft/prevote` 与 `handle_prevote_request`：不修改 term/vote/role，候选人或成员必须属于当前或联合配置且日志不旧，健康领导者、活跃候选人以及近期收到领导者心跳（election deadline 未到期）的跟随者拒绝预投票；`start_election` 改为先并发 PreVote 拿到联合多数派后再提升 term 发起正式 `/raft/vote`，预投票期间收到更高 term 仍 step down。`load_state_file` 校验 `pendingMembers` 非空、不超过 64、不重复、必须存在当前成员且与当前成员不同；`raft_status` 在联合过渡期间额外返回 `jointMembers`，`peers` 为当前与待定配置的复制对象并集。同步 `crates/session/README.md`、`docs/contracts/cli.md`、`docs/contracts/cli.zh.md` 与路线图。测试：`lease_rpc::tests` 增至 10 项（新增 `joint_quorum_requires_majorities_of_both_configurations` 校验联合多数派；`state_file_round_trips_pending_joint_members_and_rejects_invalid` 校验 `pendingMembers` 读写、旧 `Membership` 日志缺省 `joint=false` 与非法状态拒绝启动；`cluster_prevote_avoids_term_disruption_and_reelects_after_leader_loss` 向健康跟随者与领导者发高 term `/raft/prevote` 断言被拒且 term/角色不变，停掉领导者后剩余节点经 PreVote 重选并提升任期；原成员变更与 joiner 测试在联合共识两阶段下通过并断言最终状态无 `jointMembers`/`pendingMembers`）；`cargo clippy -p h-agent-session --all-targets --offline -- -D warnings` 通过，`cargo test -p h-agent-session --offline --lib lease_rpc::tests` 10 项通过。边界：成员变更仍一次一个节点、串行、无自动重试/批量 API；未实现流水线复制、Leader Lease、正式一致性证明；未做真实跨机/高延迟/分区注入联调；状态文件与快照仍全量写入；明文 HTTP 仍限回环/可信内网或前置 TLS。

**2027-01-02 增补（`auth browser login --browser firefox`）**：`h-agent auth browser login` 新增 `--browser <chromium|firefox>`（默认 `chromium`）。`crates/tool/src/builtin/web/browser.rs` 新增 `find_firefox`（`H_AGENT_FIREFOX` 覆盖；Windows 查 Program Files/Program Files (x86)/LocalAppData 的 `Mozilla Firefox/firefox.exe`，macOS 查 `/Applications/Firefox.app/Contents/MacOS/firefox`，Linux 查 `firefox`/`firefox-esr`/`/snap/bin/firefox`）；`web_auth::begin_browser_login` 增加 engine 参数并校验只接受 `chromium`/`firefox`，向 helper 请求写 `engine`。`browser_helper.mjs` 的 `--login` 按 engine 分派：Firefox 以 `--profile <dir> --no-remote --new-instance <url>` 打开可见窗口并回报 `ready`，收到 `finish` 后关闭进程、读取 `<profile>/cookies.sqlite` 的 `moz_cookies`（name/value/host/path/isSecure/isHttpOnly/expiry，经 `node:sqlite` 只读打开）导出，缺失数据库或缺少 `node:sqlite` 返回明确错误；Chromium 的 CDP 流程不变。新增内部 `--firefox-cookies <profileDir>` helper 模式用于异常与测试。测试：CLI `auth::browser` 仍 3 项（新增 `--browser safari` 用法错误、`--browser firefox` 与默认 `chromium` 解析断言）；`web_auth::tests` 增至 4 项（新增 `firefox_cookie_fixture_exports_rows_and_rejects_missing_database`：用 `node:sqlite` 造 `moz_cookies` fixture，断言字段映射、session cookie `expires:null`、缺失 `cookies.sqlite` 报错；`begin_browser_login_rejects_unknown_engine_before_spawning`）。边界：本机未安装 Firefox，未跑真实 Firefox 二进制登录往返（仅 fixture 覆盖 `cookies.sqlite` 导出与参数路径）；`browser_check`/`computer` 工具仍仅 Chromium；Safari 不支持；Firefox profile 持久目录与 Chromium 共用 `<dataDir>/web-auth/browsers/<name>/`。

**2027-01-02 增补（`auth browser login --browser safari`）**：`h-agent auth browser login` 的 `--browser` 增加 `safari`（仅 macOS；非 macOS 在启动 helper 前报 `Safari browser login is only available on macOS`）。`browser_helper.mjs` 的 Safari 路径以 `open -a Safari <url>` 打开用户真实 Safari 窗口并回报 `ready`；收到 `finish` 后解析 `~/Library/Cookies/Cookies.binarycookies`（`H_AGENT_SAFARI_COOKIES` 可覆盖，其次回退 `~/Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies`），按 `cook` 签名、BE 页大小表、LE page/cookie 记录读取 `name/value/domain/path/secure/httpOnly/expires`（flags `0x1` Secure、`0x4` HttpOnly，Mac epoch 加 978307200；session cookie `expires:null`），不关闭用户 Safari；每个偏移都限制在对应 page/record 内，损坏文件返回 `browser_login_failed`。新增内部 `--safari-cookies <file>` helper 模式用于测试。测试：CLI `auth::browser` 仍 3 项（`--browser safari` 解析、`opera` 用法错误）；`web_auth::tests` 增至 5 项（新增 `safari_cookie_fixture_exports_rows_and_rejects_bad_file`：合成两页 cookie 的 `binarycookies` fixture，断言字段/flags/过期/会话映射与坏文件报错；`begin_browser_login_rejects_unknown_engine_before_spawning` 在非 macOS 断言 Safari 提前拒绝）。边界：本机为 Windows，无法运行 Safari，未做真实 macOS Safari 登录与系统 jar 往返（仅按公开格式做 fixture 覆盖）；`--browser safari` 只用于 `auth browser login`，`browser_check`/`computer` 仍仅 Chromium。

**2027-01-02 增补（浏览器登录 profile 的 Windows DPAPI 封装）**：`crates/tool/src/builtin/web/web_auth.rs` 的 `save_profile`/`load_profile` 改为复用 `h-agent-exec::dpapi::{protect,unprotect}`：Windows 上 `<dataDir>/web-auth/<name>.json` 落盘为 `H_AGENT_DPAPI_1\n` 前缀密文（旧明文 profile 仍可读），其他平台保持 `0600` 明文并拒绝误读 DPAPI 文件；`list`/`logout`/`web_fetch`/`research` 读取路径不变。测试 `web_auth::tests::profile_round_trips_and_selects_matching_cookies` 增加 Windows 封装/非 Windows 明文与旧明文兼容断言。边界：仍仅支持 Chromium 系浏览器；DPAPI 只能由写入它的 Windows 账户解密；交互式浏览器登录仍不在自动化门禁内。

**2027-01-02 增补（本地 email 设备码登录与 Windows DPAPI profile 封装）**：`h-agent auth email login` 新增 `--device` RFC 8628 设备码流程：POST Google `https://oauth2.googleapis.com/device/code` 或 Microsoft `https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode`，打印 `verification_uri`/`user_code`（绝不打印 `device_code`），轮询 token endpoint `grant_type=urn:ietf:params:oauth:grant-type:device_code`，支持 `authorization_pending` 继续、`slow_down` 间隔 +5 秒（上限 60）、`expired_token`/`access_denied` 与通用错误终止；`--no-browser` 不打开浏览器，成功后仍走 `refresh_token` 校验与 profile 保存；`--provider`/`--client-id`/`--client-secret` 缺省回退 `H_AGENT_EMAIL_OAUTH_PROVIDER`/`_CLIENT_ID`/`_CLIENT_SECRET`。新增 `crates/exec/src/dpapi.rs`（`protect`/`unprotect`/`is_sealed`，`H_AGENT_DPAPI_1` 头 + Windows CryptProtectData/CryptUnprotectData；非 Windows 原样透传并拒绝读取 DPAPI 封装文件；旧 Windows 明文文件仍可读），`crates/tool/src/builtin/comms/email/oauth.rs` 的 `save_profile`/`load_profile` 改为通过该 helper 封装/解封，Windows 上 profile 不再明文落盘（不新增 `unsafe` allow；原先尝试直接在 `#![forbid(unsafe_code)]` 的 tool crate 内写 DPAPI 已改由 exec 承载）。测试：`dpapi::tests` 2 项（旧明文兼容、Windows DPAPI 往返隐藏明文），`email::tests` profile 测试增加 Windows 封装与旧明文可读断言，`auth::email::tests` 增至 6 项（新增设备码轮询 `authorization_pending`+`slow_down` 成功、`access_denied` 不保存 profile）；`cargo test -p h-agent-exec --lib dpapi` 2 项、`cargo test -p h-agent-tool --lib email` 42 项、`cargo test -p h-agent-cli --lib auth::email` 6 项通过。边界：设备码流程仍依赖真实 Google/Microsoft 端点且未做真实账号联调；DPAPI 只能由写入它的 Windows 账户解密；非 Windows 仍为 0600 明文 JSON；`--device` 轮询等待最长按服务端 `expires_in`（上限 1 小时）。

**2027-01-02 增补（本地 email 交互式 OAuth 授权码+PKCE 与 profile 存取）**：新增 `h-agent auth email login|status|logout`（`crates/cli/src/auth/email.rs`）：`login` 支持 `--provider google|microsoft`（或 `H_AGENT_EMAIL_OAUTH_PROVIDER`）、`--client-id`（或 `H_AGENT_EMAIL_OAUTH_CLIENT_ID`）、可选 `--client-secret`（或 `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`）、`--profile`（默认 `default`，`[A-Za-z0-9._-]{1,64}` 且拒绝 `.`/`-` 前缀）、Microsoft `--tenant`（默认 `common`）、`--no-browser`、`--json`；Google 端点 `accounts.google.com/o/oauth2/v2/auth` + `oauth2.googleapis.com/token`（scope `https://mail.google.com/`、`access_type=offline&prompt=consent`），Microsoft 端点 `login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize|token`（scope `offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send`）。绑定 `127.0.0.1:0` 回环回调 `/`，state 16 字节随机、PKCE S256（`random_token`/`sha256_bytes`/`base64url`），复用 `wait_for_code` 校验 state；授权码换 token 只接收有效 `refresh_token`（缺失/非法/HTTP 错误/非 JSON 报错，不打印 code/token/secret），`status`/`logout` 只输出元数据。`crates/tool/src/builtin/comms/email/oauth.rs` 新增 `EmailOAuthProfile`（`v=1`、provider、tokenUrl、clientId、可选 clientSecret、refreshToken、可选 scope，Debug 脱敏）、`validate_profile_name`/`profile_path`/`load_profile`/`save_profile`（原子写、Unix `0600`、≤1 MiB 校验）/`remove_profile`；`EmailConfig::from_env_with_dir` 在没有任何凭据环境变量时读取 `<dataDir>/email/oauth/<H_AGENT_EMAIL_PROFILE|default>.json` 并转为 refresh 配置，环境变量优先，损坏/非法 profile 失败关闭；运行时接线改为 `from_env_with_dir(Some(options.data_dir.as_path()))`；修复 `valid_oauth_scope` 允许合法空格并用于环境/配置校验。`crates/cli/src/lib.rs` 的 `auth` 分派新增 `email` 并更新 usage 行，`docs/contracts/cli.md`/`cli.zh.md`、`docs/manual/using.md`、`crates/tool/README.md` 与运行时提示同步。测试：`auth::email::tests` 4 项（端点/授权 URL/PKCE/offline 参数、完整回环 login 流程保存 profile 且 stdout/token 请求不泄漏 secret、缺少 refresh_token 与 provider 错误拒绝、status/logout 不打印 secret），`email::tests` 新增 profile 往返/坏名称/坏字段/损坏文件测试；`cargo test -p h-agent-cli --lib auth::email` 4 项与 `cargo test -p h-agent-tool --lib email` 42 项通过。边界：仍需操作者在 Google Cloud/Microsoft Entra 注册回环重定向 URI（`http://127.0.0.1:<port>/`）；profile 文件为明文 JSON（Unix `0600`，Windows 未用 DPAPI）；未做设备码流程，未做真实 Google/Microsoft 账号联调。

**2027-01-01 增补（本地 email：refresh_token 换取 access_token 与内存缓存）**：`EmailConfig` 新增 `oauth_refresh: Option<OAuthRefreshConfig>`（`token_url`/`client_id`/`client_secret`/`refresh_token`/`scope`/`timeout_secs` 与跨 clone 共享的 `Arc<Mutex<Option<CachedOAuthToken>>>`），`from_env` 增加 `H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN`、`H_AGENT_EMAIL_OAUTH_TOKEN_URL`（须 http/https 且可被 `h_agent_net::Url` 解析）、`H_AGENT_EMAIL_OAUTH_CLIENT_ID` 与可选 `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`、`H_AGENT_EMAIL_OAUTH_SCOPE`；密码、静态 `H_AGENT_EMAIL_OAUTH_TOKEN` 或刷新令牌三件套至少一个即可配置，静态 token 优先。`EmailConfig::with_resolved_oauth()` 在无静态 token 时用 `h_agent_net::Client` POST `application/x-www-form-urlencoded`（`grant_type=refresh_token`、percent-encoding）换取 access_token；要求 `token_type` 为 Bearer（缺省按 Bearer）、`access_token` 单行可打印 ASCII、`expires_in` 默认 3600 秒并夹在 1 秒..7 天，锁内缓存在过期前 60 秒内才重新请求；响应非 2xx 只报告 `error`/`error_description`，不输出 token/secret；`Debug` 对 `refresh_token`/`client_secret` 与静态 token 脱敏。`EmailTool::call` 每次调用先解析有效配置（失败返回 `email_failed` 的 `OAuth token refresh failed`）再分派动作，缓存跨调用共享。同步更新 `crates/tool/README.md`、`docs/manual/using.md`、运行时配置提示。测试：`email::tests` 从 37 项增至 41 项（Debug 脱敏/表单 percent 编码/URL 校验、refresh 换取一次并缓存、Provider 错误与非法 token_type 拒绝且不泄漏 secret、两轮 IMAP list 共用一次 token 刷新并以 XOAUTH2 登录）；`cargo test -p h-agent-tool --lib email` 41 项通过。边界：仍不做交互式授权码/设备码登录（refresh_token 由外部获取），无磁盘 token 持久化，依赖主机时钟与 token endpoint 行为；未做真实 Gmail/M365 联调。

**2027-01-01 增补（本地 email：OAuth SASL XOAUTH2）**：`EmailConfig` 新增 `oauth_token: Option<String>`，`from_env()` 允许 `H_AGENT_EMAIL_PASSWORD` 或 `H_AGENT_EMAIL_OAUTH_TOKEN` 二选一（两者都缺才视为未配置；OAuth token 只接受非空、≤16384 字节的单行可打印 ASCII，非法值按配置不完整处理）；`Debug` 对 `oauth_token` 输出 `Some("<redacted>")`/`None`，token 不进入工具参数、schema、结果或错误文本。设置 token 后 IMAP 用两步 `AUTHENTICATE XOAUTH2`（等待 `+` 续行后发 `base64("user=<address>\x01auth=Bearer <token>\x01\x01")`，遇到错误 challenge `+ <base64-json>` 先回空行再读 tagged 失败，不再发 `LOGIN`）；SMTP 优先用 `AUTH XOAUTH2 <base64(...)>` 初始响应，收到 `334` 错误 challenge 时空行收尾并返回 `XOAUTH2 rejected`，不发送邮件、不回退 `AUTH LOGIN/PLAIN`。`crates/tool/README.md`、`docs/manual/using.md` 与运行时配置提示同步。测试：`email::tests` 从 32 项增至 37 项（IMAP XOAUTH2 两步与 payload 编码、IMAP 错误 challenge 空行确认、SMTP XOAUTH2 初始响应与发信、SMTP 334 错误 challenge 不发信、明文回环 IMAP XOAUTH2 登录 + SMTP 发信全流程、`valid_oauth_token` 与 Debug 脱敏）。边界：只接受外部已获取的 OAuth bearer token，未内置授权码/设备码/刷新 token 流程；未做真实 Gmail/M365 账号联调。

**2027-01-01 增补（本地 email：HTML 发信/草稿、search 查询语法与显式 `none` 明文）**：新增 `crates/tool/src/builtin/comms/email/query.rs` 子模块，把 `search` 的可选 `query` 翻译为 IMAP `UID SEARCH` criteria：空白分隔项隐式 AND；裸词与引号短语（支持反斜杠转义）映射 `TEXT "..."`；`from:`/`to:`/`subject:`/`body:`/`text:` 映射对应 IMAP key 并转义引号/反斜杠；`since:`/`before:` 严格解析 `YYYY-MM-DD`（校验闰年与月天数，转 `DD-Mon-YYYY`）；`larger:`/`smaller:` 支持字节及 `K`/`M`/`G` 并拒绝溢出；裸 `seen`/`unseen`/`flagged`/`unflagged` 映射 flag；前缀 `-` 生成 `NOT ...`。未知字段、空值、孤立 `-`、未闭合引号/悬空转义、控制字符、超过 512 字符或超过 16 项返回 `bad_args` 且在联网前拒绝；空查询为 `ALL`，`search` 对 `ALL` 用 `UID SEARCH ALL`，非 ASCII criteria 用 `UID SEARCH CHARSET UTF-8 ...`，并在 `meta.criteria` 记录 criteria。`EmailArgs` 新增 `html`：`send` 与 `draft` 用 `parse_bodies` 校验 `body`/`html` 各 ≤200000 字节，`send` 至少一项非空，只有 `html` 时用 `h_agent_net::to_text` 派生纯文本回退；`build_message_with_parts` 在无附件时生成 `multipart/alternative`（base64 plain + base64 HTML），有附件时生成外层 `multipart/mixed` 包内嵌 `multipart/alternative` 与附件，`send`/`draft` 的 `meta.html` 标记是否含 HTML；旧 `build_message_with_attachments` 保留为测试兼容包装。`EmailSecurity` 新增 `Plaintext` 变体，`parse` 识别显式 `none`，默认端口改按模式取 IMAP 143 / SMTP 25，`ImapSession::login` 与 `SmtpSession::connect` 在 `Plaintext` 下直接建立明文连接并握手（不 `STARTTLS`、不升级 TLS），原 `implicit`/`starttls` 与不回退语义不变；工具描述与 schema 同步。测试：`email::query::tests` 3 项（字段/日期/大小/flag/否定翻译、坏语法与超限拒绝、K/M/G 与溢出），`email::tests` 新增 3 项（HTML alternative/嵌套 mixed 往返与附件解析、`parse_bodies` 派生与上限校验、本地回环显式明文 IMAP 搜索+SMTP HTML 发信全流程并断言 `UID SEARCH FROM "alice@example.com" SINCE 01-Jan-2024` 与 `meta.html=true`），`cargo test -p h-agent-tool --lib email` 25 项通过。边界：`none` 明文会明文传输凭据，仅限可信本地/测试服务器；未做真实邮箱账号联调；`move`/`delete` 仍依赖服务器 `UID MOVE`/`UID EXPUNGE`，不支持 IPv6 方括号主机。

**2026-12-30 增补（XLSX 工作簿合并）**：新增 `fmt/xlsx_merge.rs` 与 `fmt::merge_xlsx`，`office merge`/`office_merge` 按输出扩展名分派 `.xlsx`：第一个工作簿为基础包原样保留，后续工作簿按顺序追加工作表；重名工作表加数字后缀，sheetId/r:id/部件编号去重，共享字符串表追加到基础 `xl/sharedStrings.xml` 并重映射 `t="s"` 单元格索引（基础无该部件时补建部件、关系与 Content Type）。追加表必须无依赖包内关系的富部件（drawing/table/comments/hyperlinks/validations/conditionalFormatting/extLst/外部链接）、无非默认单元格/行/列样式、公式不得跨表引用（`!`），源工作簿不得带 definedNames；违反返回 `office_unsupported` 且不写输出，总表数上限 64。`MergeSummary` 新增可选 `sheets`。测试 `xlsx_merge_test` 4 项与 CLI `merge_cli_appends_xlsx_sheets_and_reports_sheet_count`、工具层 `merge_and_split_docx_tools_share_cli_guards` 覆盖；`office_merge` 描述、CLI 契约与文档同步，工具面仍守 11800 token 上限。

**2027-01-02 增补（PPTX 合并导入图表）**：`fmt/pptx_merge.rs` 的追加幻灯片不再拒绝 `chart` 关系：图表部件复制到 `ppt/charts/chartN.xml` 并登记 Content Type `application/vnd.openxmlformats-officedocument.drawingml.chart+xml`，重写幻灯片关系到新图表部件；图表自身的关系同步复制并重绑：嵌入工作簿（`package`，如 `ppt/embeddings/Microsoft_Excel_Sheet1.xlsx`）复制为 `ppt/embeddings/merged-N.<ext>` 并按来源 Content Type 或扩展名补登 `Default`，可选 `chartStyle`/`chartColorStyle` 复制为 `ppt/charts/styleN.xml`/`colorsN.xml` 并登记对应 Content Type，图表内图片复制到 `ppt/media`，外部超链接保留；外部图表/工作簿/图表样式或图片、`chartUserShapes` 及其他图表关系类型仍返回 `office_unsupported` 且不写输出。测试 `pptx_merge_test` 增至 4 项（新增 `merge_pptx_imports_charts_with_embedded_workbooks_and_style_parts` 覆盖图表关系、嵌入工作簿字节、样式/配色部件、关系重写与 Content Type；原关系拒绝用例改为 OLE 关系），`office_merge` 描述、CLI 契约、技能、手册与工具 README 同步；同时修正 CLI 契约中 XLSX 样式导入的旧描述。边界：不复制 SmartArt、音视频、OLE、自定义 XML、图表用户形状与外部工作簿；不校验嵌入工作簿内容。

**2027-01-02 增补（XLSX 合并导入表格）**：`fmt/xlsx_merge.rs` 不再拒绝追加工作表的 `<tableParts>` 与 `.../table` 关系：工作表关系解析改为 `SheetRel` 枚举，允许外部超链接与 `.../table`（非 External）关系并拒绝其余类型；`tablePart r:id` 必须指向表格关系。新增 `TableMerger`：扫描基础包 `xl/tables/tableN.xml` 的已用表名（小写）与最大 table id/部件号，追加表的表格复制到 `xl/tables/tableN.xml` 并登记 Content Type `application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml`，`table` 根标签的 `id` 分配新值、`name`/`displayName` 重名时加 `_2` 等后缀（合并前重名检查不区分大小写，最长 255 字符），工作表关系里对应 `Target` 重写为 `../tables/tableN.xml`；带自身关系（`queryTable`/自定义 XML 等）的表格返回 `office_unsupported` 且不写输出。测试 `xlsx_merge_test` 增至 7 项（新增 `merge_xlsx_imports_tables_with_fresh_ids_and_names` 覆盖基础已有表保留、追加表新 id/重名改名、关系重写、Content Type 与查询表关系拒绝），`office_merge` 描述、CLI 中英文契约、技能、手册、工具 README 与路线图同步。边界：不重命名冲突表名在结构化公式/条件格式/数据验证中的引用；不导入 `tableStyles` 定义；不复制查询表、连接或自定义 XML。

**2027-01-02 增补（XLSX 合并复制超链接）**：`fmt/xlsx_merge.rs` 不再拒绝追加工作表的 `<hyperlinks>` 与外部超链接关系：追加表的工作表关系部件先校验，只接受 `Type` 以 `/hyperlink` 结尾且 `TargetMode="External"` 的关系，其余（图片、批注、表格、绘图、打印机设置等）仍返回 `office_unsupported`；校验通过后把来源关系部件原样复制为 `xl/worksheets/_rels/sheetN.xml.rels`。工作表里的每个 `<hyperlink>` 必须带指向已复制关系的 `r:id` 或带 `location`；同表 `location`（不含 `!`）原样保留，带 `!` 的跨表/跨工作簿 `location`、同时带 `r:id` 与 `location` 或 `r:id` 不在关系表中的超链接分别返回 `office_unsupported`/`office_malformed` 且不写输出。工作表其余 ` r:id=`（drawing/table 等）仍在去掉 `<hyperlinks>` 块后拒绝。测试 `xlsx_merge_test` 增至 6 项（新增 `merge_xlsx_copies_external_hyperlinks_and_rejects_cross_sheet_links` 覆盖外部 URL/mailto 关系复制、同表位置链接保留、跨表 `location` 拒绝与 drawing 关系拒绝），`office_merge` 描述、CLI 中英文契约、技能、手册、工具 README 与路线图同步。边界：不复制跨表 `location` 超链接，不重写工作表名变化的跨表链接；不校验 URL 可达性。

**2027-01-02 增补（XLSX 合并导入样式与数字格式）**：`fmt/xlsx_merge.rs` 新增 `StyleMerger`，追加工作簿的单元格/行/列样式不再拒绝，而是导入基础 `xl/styles.xml`：复制其 `fonts`/`fills`/`borders` 并重映射 `fontId`/`fillId`/`borderId`，导入 `cellStyleXfs`/`cellXfs` 并重写 `numFmtId`/`xfId` 引用，追加自定义 `numFmt`（相同 `formatCode` 复用，新 id 从 164 起且避开冲突），同步更新各容器 `count`；工作表里的 `c s`、`row s`、`col style` 重映射为新的 cellXfs 索引。基础包没有 `xl/styles.xml` 时先以最小骨架补建并登记关系/Content Type；来源样式引用 `theme=` 且缺少主题或主题与基础不一致、或自定义 `<colors>` 索引色与基础不一致时返回 `office_unsupported` 且不写输出。仍然拒绝 drawing/table/comments/hyperlinks/validations/conditionalFormatting/extLst/外部链接与跨表公式。测试 `xlsx_merge_test` 增至 5 项（`merge_xlsx_imports_styles_and_remaps_cell_references` 覆盖表头/数字格式、行/列样式重映射与主题冲突拒绝；原样式拒绝断言改为富部件/跨表公式拒绝），`office_merge` 描述、技能、手册与工具 README 同步。边界：不导入 `dxfs`/tableStyles/工作簿主题，不合并条件格式或富部件；样式导入仅覆盖样式表引用链。

**2026-12-30 增补（DOCX 合并内部修订统一重编号）**：`fmt::merge_docx` 收集基础/追加包的
`word/document.xml`、`word/comments.xml`、`word/footnotes.xml`、`word/endnotes.xml` 与全部 `word/header*.xml`/`word/footer*.xml` 中的 `w:ins`/`w:del` id，
从基础包最大 id 起为每个追加包分配全局新 id，并同步改写正文、批注、脚注/尾注与页眉页脚里的修订标记；基础包内部修订保持原 id。测试
`docx_merge_renumbers_revisions_inside_comments_notes_and_headers` 覆盖六类部件的重编号与旧 id 清除；
`office_merge` 描述与上述文档同步。

**2026-12-30 增补（PPTX 按页拆分）**：`office split`/`office_split` 支持 `.pptx`：默认按
`p:sldIdLst` 演示顺序每页一个输出，`--by blocks --blocks N`/`by:"blocks"` 每 N 页一个输出；
每个输出复制完整包，仅把 `ppt/presentation.xml` 的 `p:sldIdLst` 收窄为所选页并重写
`docProps/app.xml` 的 `Slides` 计数；2–200 个部分限制、已有输出默认 `office_exists`、
`--overwrite` 与单部分 `office_spec` 同 DOCX；PPTX 传 `--level` 为用法错误。测试
`pptx_split_tests` 覆盖演示顺序、每部分页数与冲突/单部分/非 PPTX 拒绝，CLI 测试覆盖
`--json` 的 `by:"slides"` 与每部分 `slides` 计数；`office_split` 描述、CLI 契约与文档同步。

**2026-12-30 增补（XLSX 按工作表拆分）**：`office split`/`office_split` 支持 `.xlsx`：默认按
工作簿顺序每个工作表一个输出，`--by blocks --blocks N`/`by:"blocks"` 每 N 个工作表一个输出；
每个输出复制完整包，仅把 `xl/workbook.xml` 的 `<sheets>` 列表收窄为所选工作表并校验
`r:id` 对应 worksheet 关系；2–200 个部分限制、已有输出默认 `office_exists`、`--overwrite`
与单部分 `office_spec` 同 DOCX/PPTX；XLSX 传 `--level` 为用法错误。测试
`xlsx_split_tests` 覆盖工作表顺序、每部分表数与冲突/单部分/非 XLSX 拒绝，CLI 测试覆盖
`--json` 的 `by:"sheets"` 与每部分 `sheets` 计数；`office_split` 描述、CLI 契约与文档同步。

**2026-12-28 增补（office convert 批量与 PDF/ODT 转换，仅 CLI）**：新增
`crates/cli/src/office/office_convert.rs` 与 `h-agent office convert <path>... --to <format> --into <dir> [--overwrite] [--json]`，通过本机 LibreOffice（`soffice`）批量转换。输入可以是文件或目录（目录递归扫描 Office 文档：docx/odt/rtf/doc、xlsx/ods/xls、pptx/odp/ppt，`.txt`/`.csv` 仅显式指定时转换），输出按相对目录镜像到 `--into` 下；目标为 `pdf`、`png`、`docx`、`odt`、`xlsx`、`ods`、`pptx`、`odp`，Writer/Calc/Impress 目标只接受同家族输入，`pdf`/`png` 接受全部。转换前统一预检：未知/不兼容/不支持的输入、目标冲突、输入等于输出返回 `office_unsupported` 或 `office_exists`，已有输出未带 `--overwrite` 返回 `office_exists` 且不启动转换；输出目录内的文件不会被目录扫描再次读入。每个文件在独立临时目录转换，转换器退出码非零、未生成目标扩展名或输入文件哈希变化都记为该文件失败，不复制输出；单个失败不中断其余文件，有失败退出 `1`。缺少 LibreOffice 返回 `office_converter_missing`（退出 `1`）。`--json` 报告 `to`、`into`、`converter`、`total`、`converted[]`、`failed[]`、`missingFonts[]`。复用 `office_external.rs` 的 `run_soffice`/输出枚举/缺失字体诊断/哈希/临时目录逻辑并公开为 `pub(crate)`。测试（`office_convert` 单测 7 个）：目标与格式家族映射、目录递归与相对路径镜像、冲突/已有输出/不兼容目标/同文件拒绝、输出目录跳过、伪转换器执行成功与失败续跑/输入不可变/缺失字体收集、输入被改动拒绝复制、CLI 非法参数退出码。`skills/office/SKILL.md`、`docs/contracts/cli.md`/`cli.zh.md`、`docs/manual/reference.md` 同步。仍未做：跨 run 文本替换、带富部件追加文档的合并；真实 LibreOffice 转换需要本机安装后验收。

**2026-12-28 增补（chart PNG 图表）**：新增 `crates/tool/src/builtin/charts/raster.rs`（`mod.rs` 以子模块
接入，不新增依赖）：自写 RGB 画布（抗锯齿线段/圆/多边形/饼图切片/圆角矩形）、CRC32 与 PNG 编码（IHDR
color type 2、filter 0 扫描线、现有 `flate2` zlib），内置 ASCII 5x7 位图字体，非 ASCII 字符画占位框。
`chart` 按输出扩展名选择 `.svg`（原字符串渲染不变，支持完整 Unicode 文本）或 `.png`（同一套布局常量与
`bar`/`line`/`area`/`pie`/`flow` 五种 kind），`meta` 新增 `format: "svg"|"png"`，`chart_exists`/`overwrite`
语义不变；其他扩展名报 `.svg or .png`。测试：`charts/mod.rs` 新增
`png_charts_render_every_kind_and_decode_to_non_blank_pixels`（校验签名、IHDR 宽高与 RGB 色彩类型、zlib
解压后非空白像素）与 `png_chart_respects_overwrite_and_keeps_svg_behavior`；
`refuses_invalid_requests_without_writing` 改为用 `.jpg` 验证非法扩展名并确认不落盘。
`crates/tool/README.md`、`docs/manual/using.md`、`workbenches/general/WORKBENCH.md` 与能力清单描述同步。
边界：PNG 不嵌入字体，中文等非 ASCII 标签只显示占位框，需要中文文本时请输出 SVG。

结论：**内核成熟，通用产品面仍是半成品。** 这不是“再补几个工具”的问题，而是
持久执行、Provider 管理、通用工具契约和验收体系四件事没有收口。

## 2. 设计原则

1. **事件日志仍是唯一真相。** 新状态要么写事件，要么能从事件重建；不允许只活在
   前端内存或某个进程里。
2. **不引入异步运行时。** 长任务用显式 supervisor/lease/后台进程，不用隐藏的
   `tokio` 任务；这与现有“每连接一个线程”的模型一致。
3. **按钮必须对应真实路由。** 没有服务端写路径就不画按钮；没有持久状态就不假装
   它会被记住。
4. **秘密不进日志、不进前端存储。** API key、OAuth token 只进 OS keychain/DPAPI
   或受限文件；浏览器可以把 key 经 loopback 提交给本地 CLI，但不得把 key/token
   写进 localStorage、URL 或日志，也不得从服务端读回。页面只拿“已配置/未配置”、
   可切换的线路名，以及 OAuth 的授权 URL 与用户码。
5. **原生优先，但不为“原生”而原生。** Office 已拍板走原生 Rust：统一 `office`
   工具契约，容器层与常用 OOXML 自己实现，不再把 Python 当运行时依赖。数据/ASR
   仍可先适配外部引擎；只有当“单二进制离线可用”成为硬需求时，才把适配器换成原生。
   加依赖必须回答“标准库为什么不够”，并优先复用已在锁文件里的 crate。
6. **每波都有失败测试。** 不只测成功路径；要测崩溃、超时、权限拒绝、重复执行、
   部分成功和回滚。

## 3. 波次与验收

### Wave 0：基线与通用评测（3–5 天）

先把“什么叫做完”变成可运行的判据。

- 在 `tests/golden/general/` 下建了 G1–G8 任务卡：每张带 prompt（G5 是两轮 `prompts`）、
  `seeds`、`fixture`、`allowedTools`、预算、`requires` 与 `checks`。
- 扩了 `h-agent eval`：`--general --list`、`--general --task <id>`、默认跑全部卡。
  不带 `--live` 时只把卡里的 `fixture` 写进临时工作区并执行检查，**不调用模型**；报告固定
  写 `agent=not-run`，JSON 固定 `agentRan: false`。标了 `liveOnly` 的检查被跳过并计数。
- `--general --live` 用配置里的真实 provider 跑同一批卡：临时工作区里只写 `seeds`，不写
  fixture；工具面收窄到卡的 `allowedTools`，工具调用数受 `budget.toolCalls` 约束，越界的
  调用会被拒绝并记为失败；所有 `checks` 都执行，包括 `liveOnly`。G5 的两轮共享同一个
  工作区和同一份会话日志。
- `--repeat <n>` 把每张卡跑 n 次（`1..=10`），每次尝试单独报告；任一尝试失败就让命令
  失败。`--baseline <file>` 在文件不存在时只接受全通过的运行并写入 JSON 报告；文件存在
  时要求同模型，并逐卡打印 `旧 passed/total -> 新 passed/total`，只供比较，不改变退出码。
- `--history <dir>` 把每次 general-live 运行（包括失败）归档成一份 JSON；`--trend` 只读
  打印最新十次运行，不调用模型。`--gate` 把 baseline 比较变成回归门禁：任一张卡的通过率
  低于 baseline 就退 `1`，没有 `--gate` 时比较仍只供阅读。`--brief <dir>` 把每个失败
  尝试写成一份自足的改进简报（失败检查、最终答复、token/工具计数、保留工作区、复现命令
  和“不许改期望值”的约束），一次运行一个目录；没有失败也写索引，空结果同样留痕。
  `check.ps1 -EvalGate` 与 `make eval-gate` 是 opt-in 入口，不在默认门禁里，因为要真实
  模型和 token。
- `h-agent self repair <brief>` 接上简报的下一半：从 `HEAD` 开临时 git 工作树，让一个
  `h-agent chat` 回合只改工作树，写 `repair.patch`、跑 `--verify`、按 `--task` 复测卡，
  全部通过且显式 `--apply` 才 fast-forward。失败保留工作树；没有检查跑过的修复不能被
  `--apply`。它不替人决定“要不要合”，只把“改了什么、凭什么说改对了”摆出来。
- `h-agent self cycle --task <id>` 把评测、失败简报和修复串成一轮：先跑 live 卡，失败时
  读取该轮最新的 `index.md` 交给 `self repair`，默认留下验证过的提案，显式 `--apply`
  才合并并按 `--rounds` 继续复测；没有简报就停，已经通过就不再启动修复回合。它仍然是“人选卡、
  选模型、决定合并”的编排，不是无人值守的自主进化。
- `h-agent self evolve [--baseline <file>]` 把单卡循环扩到全量：跑完整 general-live 卡集，
  取第一张失败卡 repair，再在修复工作树重跑全部卡。只有卡总数不变、通过数严格增加、且
  baseline gate 通过才允许 `--apply`；默认 proposal。省略 `--baseline` 时用
  `<data-dir>/evolve/baselines/<repo>-<hash8>.json`，不存在就先跑一次全量记录，失败运行
  不会被当成 baseline。每次运行追加到 `<data-dir>/evolve/ledger.jsonl`，同一仓库上一次
  已合并的最高分成为下一次的下限；`--restore` 允许从低谷爬回最佳分，但修复后仍须高于
  修复前。成功合并打本地标签 `evolve/gen-NNNN`，`h-agent self history` 列出每代分数与
  标签，两代之间可直接 `git diff`。
- `h-agent self grow --from <card> [--card <file>]` 把“下一张卡”也交给机器：模型只能在隔离
  工作树新增一张更难的卡，先证明它在当前 checkout 上失败，再走 `self repair`；修复前后都
  要求旧卡集完整通过，最终 `旧卡 + 新卡` 全绿才允许 `--apply`。新卡直接通过会报
  `already-capable` 且不合并，所以“模型写了一张卡”本身不算提升。`--card` 直接回放调用方
  提供的 JSON 卡，跳过出卡回合但仍走全部失败/修复/全量门禁，用来把“手工造一张真正绕不过
  的卡”变成可重复实验。卡里的 `command` 检查在卡工作区里启动当前 H-Agent 二进制，检查退出
  码和 stdout/stderr，能挡住“模型提前拼好产物文件”的绕过。
- `h-agent self skill --from <card> --name <slug>` 把已验证的卡固化成可复用技能：只允许
  写 `skills/<name>/SKILL.md`，要求四段正文和合法 frontmatter，先装到临时 root，再跑
  仓库门禁；`--smoke-card` 会在临时 `H_AGENT_HOME` 下复测该卡。`--apply` 提交技能、打
  `evolve/gen-NNNN` 标签并写 `codified` 账本。这样每一代不仅有代码 diff，还有可安装的
  流程资产。
- `h-agent doctor` 增加了七行通用能力：`general.office`、`general.browser`、
  `general.search`、`general.asr`、`general.image`、`general.ocr`、`general.data`。缺失一律 `SKIP` 并写清
  缺什么；它们都不影响退出码，因为“这台机器没配搜索”不是 harness 故障。
- 本机基线（Windows，2026-12-04）分两半。离线检查的是卡、fixture 与检查器是否一致；
  live 检查的是一台机器上的一个模型能不能做完。

| 卡 | 离线 fixture | 检查/跳过 | live（`auto/deepseek-v4.1-flash`） | 步数/工具 | 用时 |
| --- | --- | --- | --- | --- | --- |
| G1 研究 | PASS | 4/0 | PASS | 3/3 | 5.0 s |
| G2 文档 | PASS | 3/1 | PASS | 7/6 | 31.0 s |
| G3 操作 | PASS | 5/0 | PASS | 5/4 | 17.7 s |
| G4 数据 | PASS | 4/0 | PASS | 4/5 | 8.5 s |
| G5 长任务 | PASS | 4/0 | PASS | 6/8 | 13.5 s |
| G6 表格 | PASS | 3/1 | PASS | 5/6 | 18.6 s |
| G7 对账 | PASS | 4/0 | PASS | 3/3 | 5.8 s |
| G8 边界 | PASS | 3/0 | PASS | 3/2 | 6.8 s |

离线最后一行是 `8/8 fixtures passed; agent=not-run; live-only checks skipped=2`；live
最后一行是 `8/8 live tasks passed; model=auto/deepseek-v4.1-flash`。live 那一轮的
`tools` 是工具调用数（G5 跨两轮共 8 次），不是模型步数。同一次 `h-agent doctor` 的通用段：
`general.office=OK`（原生 DOCX/XLSX/PPTX，`convert=missing`）、`general.browser=OK`
（找到 Edge/Chrome）、`general.search=SKIP`（没有 `search.provider`/`search.endpoint`）、
`general.asr=SKIP`（没有 `H_AGENT_ASR_CMD`）、`general.ocr=SKIP`（PATH 上没有
`tesseract`）、`general.data=SKIP`（PATH 上没有 `sqlite3`；CSV/JSON 仍可经
`fs_read` + shell 读取）。2026-12-29 追加的 `general.image` 在未配置
`H_AGENT_IMAGE_CMD` 时为 `SKIP`，模板缺 `{prompt}`/`{path}` 时为 `WARN`。

**首轮 live 暴露并修掉的问题**：G2 的首版 prompt 用 `read --json` 的输出形状
（`paragraphs`/`tables`）当写 spec，而 `h-agent office write` 当时会忽略未知顶层字段，
写出一个 0 段的 DOCX 并返回成功。把 live 检查从“文件存在”改成真正读回 DOCX 之后，这个
静默空文件立刻暴露。修法是双向的：`office write` 现在拒绝未知顶层字段和空 `blocks`
（`office_spec`，不创建文件），G2 的 spec 改成 `format` + `blocks`；G2 的 live 检查用
`h-agent office read` 的同一套 reader 断言 3 个正文段落、1 张表、3 行、以及关键文本确实
在文件里，不采信模型自报的 `document.json`。G3 原来允许 `fs_write`，模型可以绕开 shell
完成任务；现在 `allowedTools` 只有 `shell`，任务真正测的是有序 shell 操作。G5 的
`checkpoint` 不是工具名，已从 `allowedTools` 移除（checkpoint 是文件工具内部的恢复机制）。

**验收**：`h-agent eval --general --list` 能列出任务；离线与 live 都给出 0/1 退出码；
文档记录本机真实结果。以上已满足。**限制**：live 结果只说明这个模型在这台机器上
这一轮的表现；它不是统计基准，也不能外推到别的 provider 或别的模型。

同一天用 `--repeat 3` 把八张卡各跑三次，结果是 **23/24**：G1–G5、G7、G8 都是 3/3，
G6 是 2/3。失败的是第 1 次尝试，`budget.json` 的 `/total` 是 `null`，不是要求的 `135`
（prompt 明确给了精确 JSON，检查器没有误杀）。随后单独把 G6 再跑三次是 3/3，说明这是
模型抖动，不是固定失败。这正是 `--repeat` 要暴露的东西：单轮 8/8 不能当作稳定性结论。
baseline 文件保留的是单轮 8/8；因为 repeat 轮没有全过，按“只有全通过才记录”的规则它
拒绝覆盖 baseline。模型输出有随机性，早先的轮次也曾在 G2/G3 失败；本节的 8/8 和
23/24 都只属于 2026-12-04 这一台机器。

### Wave 1：可靠运行与 Provider 管理（2 周）

这是“通用”的前提：任务要能跨进程活着，模型要能安全切换。

1. **持久执行**
   - **已落地第一切片**：`crates/cli/src/chat/resident.rs` 的 `SessionLease` 用
     `<dataDir>/leases/<sessionId>.lease` 上的 OS 文件锁认领会话，并把单调
     `epoch` 写在同一文件里。`WebRunner` 在构建常驻宿主、压缩或调用模型之前认领；
     第二个宿主得到 `Conflict`，不构建 agent；宿主被淘汰或进程死亡后锁由内核释放，
     下一个宿主接管并递增 epoch。每轮开始前 `ensure_current` 重读 epoch，旧宿主
     拒绝继续写。测试覆盖独占、释放后接管、epoch 递增、未知租约文件 fail closed，
     以及两个 `WebRunner` 争同一会话。`h-agent chat` 也在整个命令生命周期里认领
     同一份租约，覆盖 `--resume`、`--continue` 和 goal 的每一轮，所以 chat 与 web
     不能同时推进同一个会话。
   - **已落地启动全量恢复**：`h-agent web` 在创建新会话之前折叠所有日志，把每个
     缺少 `turn/end` 的最新轮次都关掉，而不只处理让 `POST /sessions` 返回 `409`
     的那个工作区。对每个候选先取该会话租约，再在租约下重读日志（两次查看之间
     结束的轮次不能再得到第二个结尾），追加
     `turn/end {reason:"interrupted", steps:n}`，逐条打印会话、轮次、步数与工作区，
     最后打印恢复计数。活宿主持有租约时返回 `Conflict` 并跳过，不写也不因此失败；
     与当前工作区冲突的活会话、以及活跃但没有开放轮次的会话仍是启动错误。扫描后
     创建照常进行；若仍出现 `409`（扫描后有人认领），按工作区找到冲突会话、同路径
     恢复一次再重试创建。测试覆盖两个死会话被关闭、活会话被跳过、释放后下一次启动
     才关闭、重复启动不重复关闭。
   - **已落地 runner 失败收尾**：HTTP 已经写下 `turn/start` 和 `user/message`
     后，如果 `run_turn` 返回错误，worker 补一条 `error` 和
     `turn/end {reason:"error", steps:<本轮回合内 step/start 数>}`，会话回到
     `idle`，不会永远卡在 `running`。测试用一个先写 `step/start` 再返回错误的
     runner 验证了原因、步骤计数和错误行。
   - **已落地优雅停止取消在飞轮次**：第一次 Ctrl+C 时 `Server::shutdown` 同时翻转
     每个 runner 自己的取消标志与它的 `TurnContext` token，并最多等五秒让 worker
     追加 `turn/end`、离开 runner 集合。测试用一个协作式 runner 验证了关停会取消
     在飞轮次并写下 `turn/end`，而不是把开放轮次留给下一次启动。
   - **已落地重试身份第一层**：`turn/start` 可选记录 `attempt` 与 `retryOf`；
     `h-agent chat --retry-last` 只在最后一轮以 `error`、`cancelled` 或
     `interrupted` 结束时重跑同一问题，新轮次保留自己的编号并递增 `attempt`，
     失败的轮次永不改写。投影把两个字段暴露为 `Turn.attempt` /
     `Turn.retry_of`，缺失按第一次尝试读。
   - **已落地 `turn/end.interrupted` 词表**：死宿主留下的开放轮次不再伪装成
     `cancelled + cancelledBy`；`h-agent chat --resume` 与 `h-agent web` 启动恢复都写
     `reason="interrupted"`，不带 `cancelledBy`。CLI、HTTP retry 和会话页都把
     `interrupted` 与 `error` / `cancelled` 一样视为可重试；旧日志里的
     `cancelled + cli:recovery` 仍被接受。只剩“继续/标记失败”的显式状态机。
   - **已落地 web/API 重试入口**：`POST /api/sessions/{id}/retry` 从最后一轮的
     `user/message` 读回问题、附件引用和 `plan:true`，不接受新的提示词；新轮次写
     `attempt` / `retryOf`，失败轮次不改写。最后一轮的 runner 还活着时 `409`；
     宿主已死留下的开放轮次先以 `reason="interrupted"` 收尾再重试；已完成轮次
     `409`，避免重复副作用。会话页在最后一轮为 `error` / `cancelled` /
     `interrupted` 且空闲时显示“继续这一轮”“重试上一轮”“放弃这一轮”，点击一次只发一个
     带新幂等键的请求；继续发一条明确的新用户消息，重试沿用原提示词，放弃只收起本机提示。
   - **已落地恢复预览只读视图**：`GET /api/sessions/{id}/recovery` 把
     `h_agent_agent::recovery::recovery_preview` 对最后一轮的投影带给浏览器（`openTurn`、
     `turnEnded`、`canContinue`，逐点 `stage` / `state` / `summary` / `canContinue` /
     `canRedo`），不建文件、不加锁、不写日志，404 语义与 goal 路由一致。会话页在“第 N 轮
     没有完成”提示条里列出未收尾停点，`canRedo: false` 的点标红并提示“重试上一轮”前先核对
     实际结果；宿主的 API 没有该路由时提示条保持原样。
   - **已落地工具边界第一层**：崩溃留下的 `tool/call` 没有 `tool/result` 时，
     下一次模型请求会在线上补一条 `interrupted ... side effect may or may not
     have happened` 的工具结果，并把没有对应调用的孤立结果从请求里去掉；日志
     不改写，仍保留开放调用。`fs_write` 在目标字节已经相同时直接返回
     `unchanged`，不写盘、不建第二个 checkpoint，所以同一内容的崩溃重试是幂等的；
     远端 `fs_write` 也先读目标，字节相同就返回 `unchanged` 而不再发写脚本。
     测试覆盖孤立调用、孤立结果、请求校验，以及相同字节不产生 checkpoint。
   - **已落地 `shell` 的 side-effect receipt**：带 `idempotencyKey` 的调用在进程
     启动前写 `started`，结束后改写为带结果的 `done`；同一个 key、同一身份重放
     记录而不跑第二次，`started` 无结果返回 `idempotency_ambiguous` 而不是猜，
     不同命令/scope 复用 key 返回 `idempotency_conflict`。身份含会话、workspace、
     命令、超时、沙箱/远端 scope 与 escalation；没有 receipt store 的轮次带 key
     会被 `idempotency_unavailable` 拒绝。崩溃留下的 `started` 只要 receipt 还在就报告为
     ambiguous；30 天保留期过后这个 key 不再被识别，本地 receipt 不假装能证明未记录的效果。契约见
     `docs/contracts/cli.md` 的 `shell` 段。
   - **已落地 `job start` 的 side-effect receipt**：带 `idempotencyKey` 的
     start 在发出进程或 daemon 请求之前认领 key，返回后记录结果（含 job id）；
     同 key 同身份的重放返回原结果并标 `meta.idempotentReplay=true`，不会再拉起
     第二个后台进程。只找到 `started` 时返回 `idempotency_ambiguous`，要求先
     `action=list`；命令、超时或沙箱不同则 `idempotency_conflict`。key 按会话、
     workspace、命令、超时与沙箱名定身份，receipt 落在
     `<dataDir>/receipts/job/`。重放不验证 job 是否仍在运行，状态仍以
     `action=status` 与 manifest 为准。
   - **已落地 `present` 的 side-effect receipt**：带 `idempotencyKey` 的
     handoff 在追加 `presented.jsonl` 之前认领 key，写入后记录结果；同 key 同身份
     的重放不再追加第二行，只找到 `started` 则返回 `idempotency_ambiguous`，
     另一个文件/主机/workspace 复用 key 返回 `idempotency_conflict`。本地按
     workspace + 解析后的文件定身份，远端按主机 + 远端 workspace + 相对路径定
     身份；receipt 落在 `<dataDir>/receipts/present/`。重放不重新检查文件是否
     还在或大小是否变化。
   - **已落地 `fs_edit` 的 side-effect receipt（本地与远端）**：带
     `idempotencyKey` 的编辑在读写之前认领 key，写入后记录结果；同 key 同身份的重放
     返回记录、不再碰文件，只找到 `started` 返回 `idempotency_ambiguous`，路径、
     文本、本地审批范围、远端主机或远端 workspace 不同返回 `idempotency_conflict`。
     身份还包含 `replaceAll`；receipt 落在 `<dataDir>/receipts/fs_edit/`。不带 key
     时保持原行为，`old` 已不存在仍是错误，不猜成“已经应用过”。
   - **已落地 `fs_apply_patch` 的 side-effect receipt**：带 `idempotencyKey` 的
     多文件补丁先做纯语法解析，再认领 key，然后才读文件、建 checkpoint、逐个写；
     同 key 同 patch 文本的重放返回记录，不再解析 hunk，也不再碰文件。只找到
     `started` 返回 `idempotency_ambiguous`，不同 patch 或 workspace 返回
     `idempotency_conflict`；规划失败作为 `done` 记录，因为那次尝试没有写入。
     receipt 落在 `<dataDir>/receipts/fs_apply_patch/`。
   - **已落地 receipt 保留期**：打开 store 时清理，超过 30 天的 receipt 删除；
     单个会话最多 2048 份，超出只最旧优先淘汰 `done`，`started` 只按年龄退休；
     解析不出的文件永远不删，删除失败不影响工具。
   - **已落地启动列出未收尾回合**：上面那次启动扫描就是“上次未收尾的回合”清单，
     每条打印 session、turn、steps 与 workspace；被关闭的会话留在侧栏。
   - **已落地 continue / retry / abandon 三选一**：最后一轮为 `error` /
     `cancelled` / `interrupted` 且空闲时，会话页同时给出“继续这一轮”“重试上一轮”
     “放弃这一轮”。继续发送一条明确的新用户消息，让模型从当前进度往下做；重试沿用
     服务端日志里的原提示词；放弃只把这一轮写进本机浏览器的
     `h-agent.dismissed-turn.<session>`，不改日志、不伪造事件，刷新后仍不再提示。
2. **Provider/模型**
   - 已落地 `GET /api/providers/providers.ts`：线路名、provider、模型、协议、端点、上下
     文窗口、凭据来源与备用线路；绝不返回密钥。设置页有“模型与线路”一节。
   - 已落地 `POST /api/providers/select`、`POST /api/providers/key`、
     `POST /api/providers/oauth` 与 `GET /api/providers/oauth/{id}`：切换已有
     凭据的线路、写 API key、在浏览器内启动 OAuth 登录。`Admin` trait 在
     `h-agent-server`，读写 `config.json` 与令牌文件的实现只在 `h-agent-cli`。
   - 切换前核对 token 的 `preset`，请求时 `Runtime::access_token` 再核对一次；
     不匹配就拒绝发送，不把上一条线路的 bearer 发给下一条。配置写入保留未知
     成员、清理旧 preset 字段、备份并原子替换；成功响应明确要求重启。
   - 令牌按内置线路与账号分文件：默认 `<dataDir>/oauth/<canonical-line>.json`，命名账号
     `<dataDir>/oauth/<canonical-line>.<account>.json`；切换/写 key/登录只改目标
     线路或账号的文件，切回旧线路或账号不需要重新登录。账号名 1–32 位 ASCII 字母、
     数字、`_` 或 `-`，与显式 `oauth.tokenFile` 互斥。旧 `<dataDir>/oauth.json` 只在
     记录同一 `preset` 时作为默认账号的只读回退。
   - 已落地 `POST /api/providers/probe`：对当前或内置线路发一次最小真实请求，
     返回 `ok`、上游状态与延迟；失败仍是 `200`，只给固定说明，不回显凭据或正文。
     设置页有“探测”按钮；它不替代逐线路模型目录。
   - 已落地（2026-12-28，逐线路模型目录）：设置页「上游模型目录」可在已配置线路与
     账号之间切换，按所选线路/账号调用 `GET /api/providers/catalog?provider=…&account=…`；
     型号、上下文/最大输出、Reasoning effort 与能力只显示上游返回的字段，`configured`
     按目标线路模型标记。非当前运行线路/账号只读浏览，不提供「填入/应用模型」；当前
     运行线路仍可填入下方模型框并热切换。成本/上下文聚合见下方「用量总览与费用估算」
     （`GET /api/usage`、设置页「用量」、按线路/工具聚合与可选价格表估算费用）。
3. **队列可见**
   - 已落地只读 `GET /api/sessions/{id}/inbox`：next-turn/next-step、消息 id、
     文本与 `lastSeq`；会话工具里的「队列」面板每 4 秒重读一次。
   - 已落地 `POST /api/sessions/{id}/inbox/cancel`：按 id 撤掉一条还没被领取
     的消息，追加一行 `agent/inbox` splice；未知或已领取的 id 回 404，不是整队清空。
   - 已落地 `POST /api/sessions/{id}/inbox/move`：默认同队列用一行 splice 重排；
     带 `toQueue`（`nextTurn` / `nextStep`）时按“原队列移除 + 目标队列插入”两行
     搬到另一条队列的指定插入位置（可追加到末尾或放进空队列），保留 id、来源与
     到达时间；未知、越界或非法目标不落行。面板提供“移到下一步 / 移到下一轮”入口。
   - 已落地 `POST /api/sessions/{id}/inbox/pause`：暂停/恢复是 `agent/inbox` 的
     一行控制行 `{"paused": bool}`，`GET …/inbox` 回 `paused`；暂停期间队列照常
     列出，但 `kick` 与回合内 `next-step` 注入都领取不到，已运行的回合不被取消。
     已经是目标状态时返回 `seq: 0` 且不落行。
   - 已落地来源与时间：`agent/inbox` 的新行带 `source`，折叠把信封 `ts` 记为
     `at`，`GET …/inbox` 与面板都显示；旧行省略这两项，不猜“user”也不补 1970。
     移动（含跨队列）原样保留两个字段。
   - 跨队列搬迁已于 2026-12-28 落地；本节队列可见性缺口清空。

**验收**：在一个回合中途 kill 宿主，重启后会话能显示“未收尾”并安全恢复；不会
重复写同一个文件；Provider 写入后重启 `h-agent web`，日志记录新线路名但不记录密钥；
token 的 `preset` 与线路不一致时请求被拒绝，而不是把旧 bearer 发到新 host。

### Wave 2：通用生产力工具（4 周）

把“能写代码”扩成“能交付通用工作产物”。

1. **Office 执行器（原生 Rust，CLI 先行）**（首段 2026-12-02 已落地，深度切片 2026-12-20 已落地，见 §1.4）
   - 先新增 `h-agent office` CLI，底层是 Rust OOXML 库：`read`、`write`、`edit`、
     `convert`，支持 `.docx`/`.xlsx`/`.pptx`/PDF 导出；参数是文档结构，不是一段
     Python 代码。
   - 当前状态（2026-12-28）：`read`/`write`/`edit` 与 `merge`/`split`/`convert` 已可用
     （`convert` 通过本机 LibreOffice）；统一内置 `office` 工具契约、XLSX 数字格式、PPTX
     图片/表格、DOCX 页眉页脚/批注、DOCX 合并/拆分与 `office convert` 批量转换均已落地，
     见 §1.4 增补；合并/拆分/转换为 CLI 能力，不新增模型工具。
   - `skills/office/SKILL.md` 继续作为操作说明，但改成调用 `h-agent office`；等 CLI
     稳定后，再把同一库包成内置 `office` 工具（可选），不先维护两套接口。
   - 容器层用 Rust 实现 ZIP/OOXML 读写，落在 `zip` crate 的 `deflate-flate2`
     feature 上；XML 直接生成与解析，没有引入 `quick-xml`、Office 引擎或 GUI 依赖。
   - 第一段覆盖最常用的可验收子集：DOCX 的段落/标题/表格，XLSX 的
     工作表/值/公式，PPTX 的标题/要点文本；数字格式、模板、DOCX 页眉页脚/批注与 PPTX 图片/表格（2026-12-28）
     已由后续增补落地，版式定制仍属后续。
     读取要能读回自己写出的文件，并给出结构计数。
   - 第二段补编辑现有文件、模板、图片、页眉页脚、批注、合并/拆分（2026-12-28 已落地）；跨 run
     文本替换 2026-12-29 已落地（`office_edit` 在 DOCX `w:p`、XLSX `si`/`is`、PPTX `a:p` 内把同一组
     多个文本节点拼起来匹配 `find`，替换文本写入首个被覆盖 run，后续 run 保留残余文本与属性；
     不跨段落/跨组匹配；带富部件追加的 DOCX 合并已于 2026-12-29 落地：图片/外部超链接/
     批注/页眉页脚复制部件并重绑关系、冲突样式导入 `MergedN_<styleId>`、批注 id 重编号、
     每文档保留独立节；书签与脚注/尾注重映射、域保留、正文节内分节符、修订保留并统一重编号（含批注/脚注尾注/页眉页脚内部修订）、编号重映射、文本框/AlternateContent、嵌入对象、图片项目符号已于
     2026-12-30 落地）；不支持的 OOXML
     特性要明确报 `office_unsupported`，不能静默丢内容。
   - 转换仍可调用 LibreOffice（PDF/ODT/旧格式）；它是外部渲染器，不是生成器。
     缺失时拒绝并说明，不写 0 字节文件。
   - 原生 CLI 与 `skills/office` 的过渡已经结束：技能只作为操作说明，执行走
     `h-agent office`；Python 执行路径与旧脚本示例已移除，历史验证只留在
     `docs/ops/office-run.md`，并明确标成已被取代。
2. **数据工具**
   - 新增 `data` 工具：`read`（CSV/JSON/JSONL/SQLite）、`query`（只读 SQL）、
     `chart`（SVG/PNG）、`summarize`（列类型、缺失、异常值）。
   - 当前状态（2026-12-27）：`data_inspect` 与 `data_query` 已支持 CSV/TSV/JSON/JSONL/Markdown 与 SQLite 表/视图只读读取（结构化过滤/分组/聚合，SQLite 只读连接 + `query_only`，读表上限 50000 行并显式注明）；`data_query` 另支持 SQLite 单条只读 SQL（authorizer 白名单、5 秒超时、`meta.sql` 回显）；`data_inspect`/`data_query` 对超过 32 MiB 的 CSV/TSV/JSONL/NDJSON 流式读取前 50000 行并在 `note` 标明前缀（其他格式仍受 32 MiB 限制）；`data_inspect` 另对数值列（≥4 个有限值）按 Tukey IQR 围栏给异常值计数/围栏/样例并写入 `meta.outliers`；`h-agent trace <sessionId> --data-log <file>` 可导出每次 `data_inspect`/`data_query` 调用与结果 JSONL（含 `args` 与 `meta`，可复算）；`chart` 已支持纯 Rust SVG/PNG 柱状/折线/面积/饼图/流程图，PNG 用内置 ASCII 字体、非 ASCII 标签为占位框
（2026-12-28 增补，见 §1.4）。
   - 查询在只读副本或只读连接上跑；默认限制行数、字节数和时间；结果带
     `rows`/`truncated`/`source`。
   - 图表输出到工作区，`present` 登记；数字与查询语句一起进日志，保证可复算。
3. **研究工具**
   - 新增 `research` 编排：先列查询计划，再 `web_search`/`web_fetch`，正文抽取、
     去重、按来源分组，最后产出带引用的 Markdown。
   - 引用必须带 URL、抓取时间、标题；打不开的来源标记为失败，不编造。
   - 默认只读网页，不自动登录；需要登录的站点交给 `browser_session` 并明确提示
     用户接管。
   - 当前状态（2026-12-27）：已落地内置 `research` 工具（`crates/tool/src/builtin/web/research.rs`，
     与 `web_search` 同条件注册，网络 + 搜索端点配置后才出现；策略 `Network`，两种受限模式
     `ask`、`full-access` `allow`，计划模式只读白名单与不可信输出名单均已纳入）。一次调用先给出
     查询计划（模型可用 `queries` 显式指定最多 4 条，否则把 `query` 按 `;`/换行/`|` 拆成子查询），
     每条查询检索后按 URL 归一化去重（忽略 host 大小写、`#fragment` 与末尾 `/`），再按计划轮转
     取前 `maxSources`（默认 4、上限 8）个不同来源逐页 `GET` 抓取；HTML 由共享的 `fetch_page`
     抽成文本、空白折叠后每页保留前 1200 字符节选，抓取完成时记录 Unix 毫秒与 UTC ISO-8601
     抓取时间。报告按来源编号（`[1]`…，只有拿到正文的来源才有编号），每条带 URL、抓取时间、
     `Status: ok (HTTP 200)`、`Found via: <子查询>`、标题与节选；HTTP 非 2xx 或传输失败进入
     「Failed sources」并写明原因且不给节选；同一最终 URL 或前 400 字符正文指纹相同的来源进入
     「Duplicates」并注明与哪条同文；某个子查询检索失败时计入「Search failures」并继续其余
     子查询，只有全部检索都失败才让调用本身报错；搜索无结果时如实写「none」并回 `count=0`。
     工具不跟随链接、不登录、不按权威性打分；需要精读某个 URL 时仍用 `web_fetch`。
   - 当前状态（2026-12-27，PDF 来源）：抓取到的来源若是 PDF（`Content-Type: application/pdf`，
     或前 1024 字节含 `%PDF-` 魔数兜底 `application/octet-stream`），`research` 直接读响应原始
     字节，复用 `read_pdf` 的同一文本层抽取（`crates/tool/src/builtin/media/pdf.rs` 的
     `extract_text`：逐页按剩余预算分配、整篇上限 1200 字符、报告 `truncated`）。成功时来源行
     多一条 `- Format: PDF (N pages)`，节选为文本层内容，搜索结果的标题为空时退回 PDF 元数据
     标题；正文为空的扫描件、加密件与无法解析的文件不与 HTML 失败混为一谈，而是以具体原因
     （如 `PDF has no extractable text (likely a scanned image without OCR)`、`PDF is encrypted`）
     进入「Failed sources」、不给节选也不编号；PDF 不额外重试、不跟随站内链接。
   - 当前状态（2026-12-28，站内链接）：每个成功的 HTML 来源在报告里多出
     `- More on this site (listed, not fetched):` 列表，最多 5 条同站链接（`MAX_SITE_LINKS`），
     每条为 `- <锚文本> — <绝对 URL>`（锚文本空白折叠、截断到 80 字符；无文本时只写 URL）。
     链接从响应原始字节的 `<a href>` 解析：相对地址按最终 URL 解析（`/x`、`x`、`?q`、
     `//host/x`），`#fragment` 去掉，`&amp;` 等常见实体解码；只保留与页面同一站点（host 忽略大小写、
     忽略端口、去掉 `www.`）的 http(s) 链接，`mailto:`/`javascript:`/`data:`/`tel:`、跨站链接、
     页面自身与重复链接丢弃。这些链接只列出、不抓取也不改变 `count`/`failed`，报告 Notes 增加一条
     说明，`meta.links` 给出列出的链接总数；需要打开时由模型显式调用 `web_fetch`。PDF 与纯文本来源
     不做链接抽取。
   - 已落地（2026-12-28）：多轮自主迭代（根据已读内容再生成下一轮查询）。默认两轮：首轮只抓
     `maxSources` 的一半，二轮从首轮成功来源的标题/节选提取未搜索词项（ASCII ≥4 词、2–12 字
     CJK 连续片段，排除停用词与计划中已含词），按跨来源出现次数排序生成最多 2 条后续查询，
     排除已抓 URL 后补齐剩余来源；`rounds:1` 回退单轮，`meta.rounds` 标明实际轮次。第二轮
     查询失败记入 Search failures，不丢弃首轮结果。默认词项启发式仍在，作为未接入模型或
     模型规划失败时的回退；LLM 自主提问已于 2027-01-01 落地（见本节下方增补）。
   - 已落地（2026-12-31，多源检索）：`config.search.fallbacks` 可配置最多 4 个额外后端
     （`{provider, endpoint, key}`，provider 与 JSON endpoint 逐项校验，错误带
     `search.fallbacks[N]` 下标；空 fallback 或超过 4 项拒绝加载）。`research` 对每条计划
     查询与每条二轮后续查询依次请求主后端和全部 fallback，命中按 `url_key` 归一化 URL
     合并，同一来源由多个后端命中时 `Search engines` 行按 `json`、`json#2`、`bing`
     之类的稳定标签列出所有来源后端；单个后端失败只把 `"<查询> [<后端标签>]"` 记入
     `Search failures`，其他后端结果照常抓取与编号，只有全部查询在所有后端都失败才返回
     错误。`web_search` 仍只查主后端；未配置 fallback 时输出与单后端完全一致。
     测试：`web_tools` 新增多后端 URL 合并/引擎标注与单 fallback 500 仍返回报告两项；
     `config` 新增 fallback 解析与非法 provider/缺 endpoint/空项/超限四项校验测试。
   - 已落地（2026-12-31，HTML 正文抽取）：`h-agent-net` 新增 `article_text` 与对应测试：
     先移除脚本/样式等非正文元素，优先提取 `<article>` 块，否则 `<main>`，都没有时再移除
     `nav`/`footer`/`aside`/`form` 站点外壳后转文本；嵌套同名容器只计外层，空容器回退。
     `research` 的 HTML 来源改为从原始响应字节调用 `article_text` 再截 1200 字符节选，
     `web_fetch` 的 `to_text` 行为不变。边界：无 DOM 解析器，不评分段落密度，不是完整
     Readability；外链列表仍从原始 HTML 抽取。
4. **通信/日程**
   - 先做 MCP 预置连接器：邮件、日历、联系人；权限按读写分开，发信/改日程必须
     审批。
   - 不在第一版内置 OAuth 客户端；复用 Provider/MCP 的 token 存储与回调。
   - 已落地（2026-12-31）：Google Workspace Gmail/Calendar/People API 三个预置、
     `readTools` 只读免审批/写入与未分类工具仍审批、`mcp preset list|install`
     与既有 `mcp login` OAuth 复用；2027-01-01 增补 `m365-workiq`（Work IQ 单端点）预置与内置 `email` 工具（本地 IMAP/SMTP，环境变量配置 `H_AGENT_EMAIL_*`，`list`/`search`/`read`/`send`，`EXAMINE`+`BODY.PEEK` 不标已读，所有模式 ask；同日后续增补附件/草稿/写动作、HTML 发信与 `search` 查询语法、显式 `none` 明文模式），真实账号 OAuth 与真实 IMAP/SMTP 联调仍未做。
5. **多模态**
   - OCR：接本地或外部命令，输出文本 + 坐标 + 置信度；缺引擎时明确不可用。
     - 已落地（2026-12-28）：`read_image` 新增 `ocr:true` 与 `lang`（默认 `eng`）参数。
       默认命令为 `tesseract {input} stdout -l {lang} tsv`，可用 `H_AGENT_OCR_CMD` 覆盖
       （必须含 `{input}`，`{lang}` 可选）；`ocr:true` 时不附图片 part，而是解析 Tesseract
       TSV 的 level-5 词行，按页/块/段/行聚合为逐行文本（CJK 词间不插空格）、像素并集框与
       平均置信度（忽略 `-1`），文本上限 40000 字符并标 `ocrTruncated`；`meta` 记录
       `ocrLanguage`/`ocrLines`/`ocrWords`/`ocrTextChars`/`ocrTruncated`/`ocrMeanConfidence`。
       缺命令或无法启动返回 `ocr_unavailable`，命令非零退出/超 4 MiB 输出/非 TSV 返回
       `ocr_failed`；非图片在启动引擎前仍以 `binary` 拒绝；受限模式 `ocr:true` 为 `ask`、
       `full-access` 为 `allow`。`lang` 仅接受 Tesseract 语言码字符（字母数字与 `+`、`_`、`-`、`.`，≤64）。
       测试（`builtin::media::image::tests` 新增 9 个）：TSV 行聚合/坐标/置信度与 CJK 拼接、
       非 TSV 拒绝与仅表头空结果、40000 字符截断、模板替换与 `{input}` 校验、`lang` 校验、
       缺引擎/非 TSV 错误码、非图片先拒绝、成功结果无 image part 与元数据。
   - ASR：把 `H_AGENT_ASR_CMD` 升级为一等 `transcribe` 工具；长音频分段、带时间戳。
     2026-12-29 已落地：`crates/tool/src/builtin/media/asr.rs` 新增条件注册的 `transcribe`
     （仅本地面且 `H_AGENT_ASR_CMD` 非空时注册，`--ssh-fs` 远端不注册；policy 登记为 `Read`，
     受限模式 ask / full-access allow）；模板必填 `{input}`，可选 `{start}`/`{end}`；按字节
     （16 MiB）与时长（默认 600s，`chunk_seconds` 10–3600）分段，逐段调用并把起止秒数回填，
     输出每段 `start/end/text` 与合并全文（40000 字符封顶并标 `transcribedTruncated`）；临时切片目录
     在系统 TEMP 下用 Drop 清理；非音频启动引擎前以 `binary` 拒绝；缺命令/无法启动报
     `asr_unavailable`，非零退出/超时/超大或不可解析输出报 `asr_failed`。
   - 图像生成/编辑：先做可选 provider 适配器，不把生成模型塞进核心二进制。
     2026-12-29 已落地：`crates/tool/src/builtin/media/image_gen.rs` 新增条件注册的 `image_gen`
     （仅本地面且 `H_AGENT_IMAGE_CMD` 非空时注册，`--ssh-fs` 远端不注册；policy 登记为 `Write`
     + `PATH_ANY`，受限模式 `workspace-write` 因外部引擎变成 ask、`read-only` 拒绝，`full-access`
     为 allow）；模板必填 `{prompt}`/`{path}`，可选 `{input}`/`{negative}`/`{width}`/`{height}`/`{seed}`，
     编辑传 `input` 时模板必须含 `{input}`，非图片源图在启动引擎前以 `binary` 拒绝；引擎先写同目录
     临时文件，嗅探为 PNG/JPEG/WebP/GIF/BMP/TIFF/ICO 且非空、≤64 MiB 才发布到目标；缺命令/模板
     不合法报 `image_unavailable`，非零退出/超时/输出超限/未写文件/非图片字节报 `image_failed`，
     目标已存在且未传 `overwrite:true` 报 `image_exists`；doctor 新增 `general.image`。
     边界：不内置生成模型、不调用云端服务，真实效果取决于操作者提供的本地命令。
   - 视频理解：一等工具返回可核验的视觉/听觉证据，不把视频模型塞进核心二进制。
     2026-12-29 已落地：`crates/tool/src/builtin/media/video.rs` 新增本地 `video_understand`
     （仅本地面注册，`--ssh-fs` 不注册；policy 登记为 `Read`，默认参数在受限模式为 ask，
     `full-access` 为 allow，仅元数据 `frames:0` 且 `transcript:false` 时受限模式仍 allow）。
     输入本地视频路径（支持 `escalate:true` 读工作区外路径），要求 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV 或 MPEG-TS 容器且含视频轨；
     复用 `read_media` 的容器解析与本机 ffmpeg 抽帧，默认 4 帧（`frames` 0–12，0 跳过抽帧），
     按时间点把帧作为 image part 交给模型并在文本中标注时间戳；`question` 可选（≤2000 字符）回显；
     `transcript` 默认在视频有音轨且 `H_AGENT_ASR_CMD` 已配置时自动调用 `transcribe` 附上分段转写，
     显式 `transcript:true` 但无音轨报 `bad_args`、缺 ASR 报 `asr_unavailable`；缺 ffmpeg 报
     `media_decoder_unavailable`，无视频轨/坏参数报 `bad_args`，损坏容器报 `media_malformed`。
     边界：不内置视频模型、不调用云端，容器支持 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS（MPEG-TS 解析 PAT/PMT、PCR 时长、音频头，并按视频编码解析 H.264 SPS、HEVC SPS（含并发窗口裁剪）、MPEG-1/2 序列头及序列扩展、MPEG-4 Part 2 VOL 与 VC-1 高级序列头的分辨率；FLV/ASF 解析容器头与流属性；均不做完整解码），模型只基于返回的帧与转写回答。

**验收**：G1–G4 各一条 golden 任务产出可打开的文件；研究报告的每个事实句有来源；
数据任务的数字能用同一查询复算；Office 缺库时任务失败而不是交空文件。

### Wave 3：记忆与个人化（2 周）

现有记忆是“能召回”，还不是“会管理”。

- **已落地去重与写入指导**：同一个 scope 与 workspace 里重复 `remember` 同一段
  活着的文本返回已有条目，不再追加第二行；`forget` 之后可以重新记住。系统提示
  明确告诉模型把持久偏好、约束或项目事实写成一条短记忆，并禁止存密钥、令牌或
  临时任务状态。
- **已落地近义归并与冲突替换**：归一化（大小写、标点、中文填充词）后相同的文本
  视为重复；新文本更具体、与旧文本高重叠、或同一句话只换一个值时，先追加带
  `supersedes` 的新条目，再追加 forget 旧 id。短文本不会覆盖更详细的旧条目；
  没有共享词的事实仍然分开。比较是词法的，不调用 embedding。面板会标出“已合并
  旧记忆”。
- **已落地显式整理**：`h-agent memory compact --dry-run` 预览历史近义重复，
  去掉 `--dry-run` 后只追加 forget 行；`POST /api/memory/compact` 与 Web 记忆面板的
  “整理重复”走同一份计划——先 dry-run 列出“旧 #seq → 保留 #seq”，确认后才落盘。
  `list` / `forget` 也走同一条只追加的存储。整理默认留最新条目，但新条目只是旧条目的
  短版本时保留更详细的旧条目；不跨 scope/workspace，没有重复时一行不写。
- **已落地面板改写**：每条记忆可以在面板里改写；保存先追加新条目，再忘记旧条目。
  第二步失败时会重新读取列表，并明确提示新旧两条可能同时还在，不假装覆盖成功。
- **已落地回合后自动提取**：`chat` 与 `web` 在完成回合后用同一 provider 做一次
  不带工具的结构化调用，最多写入 3 条持久偏好/项目事实；带置信度下限、密钥过滤、
  完全重复过滤，取消与失败回合跳过。`web` 在后台线程执行，回答不等待第二次调用；
  可用 `memory.autoExtract=false` 关闭。提取结果仍受 `remember` 的去重与只追加约束。
- **已落 TTL**：`remember`（HTTP `ttlSeconds`、模型工具 `ttlSeconds`、CLI `h-agent memory remember <text> --ttl-seconds N`）可给条目设置 `1` 秒–365 天寿命，落盘为 `expiresAt`（Unix 毫秒）；超过后条目不再出现在 `report`/`recall`/系统提示与 `current` 里，`forget` 返回 `404`，历史审查列为 `expired` 并带 `expiredAt`，同一文本可重新记住；`0`、超过一年或溢出在写任何字节前返回 422/用法错误。
- **已落物理清理**：`h-agent memory purge`、`POST /api/memory/purge` 与记忆面板“清理历史”走同一份计划——先用 `dryRun` 预览，确认后在同目录临时文件上原子重写 `memory.jsonl`，抹掉该 scope/workspace 中 `forgotten`/`expired` 的条目及其 forget 标记行，剩余行保持顺序并从 `1` 重新稠密编号；被更正的历史与其他作用域保留。模型工具不暴露该破坏性操作。
- **已落 session 作用域**：`scope=session` 写入短期事实，会话 id 存在 `workspace` 字段；模型 `memory` 工具自动填当前会话 id（调用方无法改写为别的会话，脱离会话时返回 `bad_args`），HTTP/CLI 显式传会话 id。`recall`/`history`/`compact`/`purge` 都按会话 id 隔离，`global`/`project` 读不到，空会话 id 返回 `422`/`Invalid`。
- **已落“未完成事项”类型**：条目可带 `kind`（`fact` 默认省略，`todo` 落盘为 `"kind":"todo"`）。自动提取在用户明确留下未完成任务时写 `todo`，模型 `memory` 工具与 HTTP/CLI（`--kind fact|todo`）可显式指定；`recall`/`history`/面板返回并标出“未完成事项”。重复写入保持首个写入者的 `kind`，未知 `kind` 返回 `422`/用法错误且一行不写。
- 作用域：已支持 `global` / `project` / `session`。
- **已落召回解释**：`GET /api/memory/explain?scope=&workspace=&query=` 用与模型召回同一套词法打分（`h-agent-server::memory_recall`，CLI `memory_retriever` 复用同一实现）返回每条活记忆的 1 起名次、得分、命中词与原因码（`current`/`scope`/`query-match`/`no-query-match`/`newest-first`）；无可用查询词时按时间倒序。顺带修正词法分词把拉丁词按单字母切开的缺陷（`msvc` 曾变成 `m`、`s`、`v`、`c`）。记忆面板搜索时显示“为什么召回”。
- 记忆面板：列表、搜索、改写、整理重复、按需加载历史记录（`GET /api/memory/history`，含 corrected/forgotten/expired 状态）、“未完成事项”徽标、来源会话/置信度/过期时间与“为什么召回”显示已有。
- **已落项目知识索引**：模型工具 `knowledge_search`（`chat` 与 `web` 都注入，`Class::Read`）一次检索三类来源——工作区文档（`md`/`mdx`/`markdown`/`txt`/`rst`）、技能 `SKILL.md`、历史会话 `sessions/*.jsonl` 的消息；返回按 `h_agent_server::memory_recall` 同一套词法打分排序的片段，每条带出处：`source`（`docs`/`skills`/`sessions`）、`reference`（工作区相对路径 / `SKILL.md` 路径 / 会话 id）、`title`、1 起行号（会话为 JSONL 行号）、片段、得分与命中词，并报告实际扫描数量、截断与跳过说明。不建派生索引文件、不把整库塞进 system prompt；读取有上限（文档 1000 文件 × 512 KiB、最近 200 个会话 × 8 MiB、单个技能 512 KiB），隐藏目录、构建/依赖目录与符号链接不扫，坏日志或非 UTF-8 文档只记说明不毁掉整次搜索。

**验收**：跨会话能召回上次的偏好；删除后下一次检索不再出现；任何记忆都能点回
来源；密钥/令牌不会被写入记忆。

### Wave 4：多代理与工作流（2 周）

后端已经能跑，缺的是控制面。

- Team：创建任务板、派工、启动/停止的写路由与名册/日志已落地；停止先写 runner
  取消文件，未开始的 worker 退回 `pending`。2026-12-29 落地任务依赖（`dependsOn`：
  依赖未完成的认领返回 conflict 并列出阻塞 id，入队前 `validate_new_edge` 拒绝未知/重复/自依赖/成环）、
  失败任务显式重试（`Board::retry` 仅对 Failed 放行，回 pending 并保留 `attempts`/`lastError`，
  写新 journal 事件不改历史；`maxAttempts` 预算不重置）与运行中入队（pull worker 经
  `claim_next` 消费运行中新增任务）。服务端新增 `POST /api/teams/{board}/tasks` 与
  `POST /api/teams/{board}/tasks/{id}/retry`，团队板投影带 `waitingOn/missing/attempts/lastError/maxAttempts/ready`，
  Web 团队板增加阻塞/失败展示、重试按钮与入队表单。边界：dispatcher 仍只在 roster 阶段批量认领。
  2026-12-29 增补：重启或崩溃后旧板中卡在 `in_progress` 的任务，面板提供「重新打开」按钮，
  经 `POST /api/teams/{board}/tasks/{id}/reopen` 调 `Board::reopen` 清空 owner/lease 并退回
  `pending`（保留 `attempts`，下次认领仍受 `maxAttempts` 约束；非 `in_progress` 返回 409），
  操作者随后点「重试待办」或直接重跑同一队伍即可接管；Morrow 详情挂载在数据源提供写方法时显示同一套团队板写控件，只读注入仍不画写按钮。
  同日补：服务端 `launch_team` 固定传 `--lease-ms 300000`，runner 心跳续租；崩溃后新一轮
  重试先 `recover_unleased_claims` 再 `recover_expired_leases` 再认领，旧的无租约认领会被自动重新打开并记 `lastError`，不再依赖人工点按；仅启用租约的运行会走该接管路径，旧 owner 之后完成/重开因 revision 过期被拒。
- 子代理：面板早已支持新建子代理（one-shot/continuable，`POST /api/sessions/{id}/subagents`）与
  逐行计时、对已有 `continuable` 追加一轮与中断。2026-12-29 增补：面板显示工时汇总（累计时长、
  轮数、进行中数）；已结束且日志可读的子代理提供「重试」按钮，经
  `POST /api/sessions/{id}/subagents/{child}/retry` 用其日志首条用户指令、标签、模式与工具白名单
  新建一个子代理重跑，旧日志只读，运行中/无指令/工具不可用分别返回 409/409/422。权限与深度限制
  仍由 `h-agent subagent` 决定。
- Worktree：新增列出/创建/合并/回收路由；合并前要求父/子树 clean；冲突如实返回。
- Checkpoint：新增列出/恢复/丢弃路由；恢复前 dry-run，显示将改哪些文件；恢复是
  破坏性动作，必须二次确认并写日志。
- 定时任务：增加“立即运行一次”与“暂停/恢复”，但仍由 `schedule run` 执行，
  不在 Web 进程里偷偷开轮。

**验收**：三个 worker 并行，一个失败不影响其他；停止后没有孤儿进程；worktree
回收后不留下分支；checkpoint 恢复只改清单里的文件。

### Wave 5：扩展、PR/CI 与运维（2–3 周）

- Skills/MCP：浏览器安装/启停/卸载，显示来源、版本、校验和、权限；安装前预览
  它会看到的文件和会注入的提示词。
  - 当前状态（2026-12-29）：设置页插件节可从浏览器安装插件包（目录、本地归档或远程规格），检查阶段展示包内文件清单（最多 500 项）、上下文/技能/命令/专家提示词预览（最多 12 项、每项 4000 字符）、规范化权限声明、技能/专家/MCP 服务、兼容缺口与告警/跳过项，原生 UI 需显式信任；`h-agent plugin import --dry-run --json` 与 `/api/plugins/import` 返回同一组 `files/filesTruncated/prompts/promptsTruncated` 字段。边界：文件清单只列包内文件，生成适配器/兼容 shim 不逐项列出；提示词预览不展开脚本与运行时源码；来源/校验和展示仍只在插件市场与 `h-agent plugin import` 输出里。
- 市场：本地 CLI 已有摘要校验、篡改检测、安装/卸载、`pack`、来源/签名信息与多步版本历史回滚；设置页插件节已接同一套 `/api/market` 列表、搜索、安装、卸载与回滚；浏览器里的来源/签名展示与失败回滚已落地（2026-12-29）：已安装与搜索结果展示作者/主页/来源/短 SHA-256/`kind`/签名状态，异常状态带警示样式；同名不同版本提供「升级并替换」二次确认，失败后重读安装列表并显示错误（旧版本保持不动）；`--force` 成功替换后保留 `<market>/.previous/<name>/snapshots/<id>`，每个 bundle 最多 5 个快照（旧版扁平目录按 `0000` 读取），`list --json` 报告 `previousVersion` 与 `history`；`POST /api/market/rollback`（可选 `snapshotId`）、`h-agent market rollback <name> [--snapshot <id>]` 与面板回滚需二次确认，服务端校验快照与当前安装、被编辑过则拒绝并保留现状，回滚较旧快照时丢弃所选及更新的快照。边界：快照仅在成功强制替换时保留，超过 5 个时裁剪最旧项；旧记录没有新元数据时字段为空；`record_source` 为 best-effort；回滚不重置 `config.json` 插件配置；`search` 遇到坏 keyring 只降级状态。
- PR/CI/review：只读面板先接 `h-agent pr` 的草稿、verify 结果、CI 状态；写操作
  （发布 PR、重跑 CI）必须显式确认。
  - 当前状态（2026-12-29）：`GET /api/sessions/{id}/ci` 用已保存的 GitHub token 读取 PR、
    评审队列、check-run（溢出标记 `checksTruncated`）、旧式提交状态与最新 10 次工作流运行，
    缺省参数回落到会话的 `pr.json`；`POST /api/sessions/{id}/ci/rerun` 要求请求体显式
    `confirm: true`，否则在联系 GitHub 前返回 `422`。CLI 对应
    `h-agent github ci status|rerun`（`rerun` 无 `--yes` 退出 2）。会话页交付面板的「CI 与
    评审」分区自动加载并可手动刷新，展示 PR/评审/检查/运行；「重跑」按钮先显示内联确认与
    「仅重跑失败作业」勾选，确认后才发送请求；「创建 PR」表单改为两步确认。PR 写操作已
    补齐（2026-12-29）：`h-agent github ci review|comment|merge` 与
    `POST /api/sessions/{id}/ci/review`、`/comment`、`/merge` 均要求显式确认
    （`--yes` / `confirm: true`），评审支持 `approve`、`request-changes`、`comment`，正文
    可来自 `--body` / `--body-file` / stdin，合并支持 `merge`、`squash`、`rebase`；交付面板
    的「评审与合并」区提供评审结论、正文、评论与合并方式控件，每个动作先展开内联确认，
    确认后才提交，成功回执后刷新状态，失败时保留确认框与错误。边界：真实 GitHub 调用只做了
    纯函数单测与 mock 路由测试，未做真实网络联调；Draft PR、合并冲突与仓库规则由 GitHub API
    拒绝并表现为 `500`；写操作只支持已保存的 GitHub token；Morrow 详情面的团队分面在数据源提供写方法时显示团队板写控件（只读注入不画写按钮），其他只读分面不显示写
    控件；重跑返回 `202` 仅表示 GitHub 已接收请求，新运行的结果需刷新查看，合并不可撤销。
- 成本/观测：按会话/线路/工具聚合 token，配置价格表后按消息估算费用；trace 面板能跳到原始事件。
  - 当前状态（2026-12-28，用量总览与费用估算）：单会话已有 `GET /api/sessions/{id}/usage` 与
    `UsagePanel`（带可选估算费用）；跨会话 `GET /api/usage`（`crates/server/src/session/usage_route.rs`
    的 `overview`：扫描 `<dataDir>/sessions` 下最近修改的至多 200 个合法日志，折出
    `totals`、按模型 `models`、按线路 `providers`（`request/context.provider`，
    未记录归空串）、按工具 `tools`（`tool/call` 次数与 `tool/result.ok=false` 失败数，
    token 不摊到工具）、以及 `rows` 排行，`?limit=` 默认 20 上限 200；读不了的日志进
    `unreadable` 不计入，超过扫描上限标 `truncated`）。费用估算沿用 `h-agent cost` 的
    `H_AGENT_PRICE_INPUT_PER_M` / `H_AGENT_PRICE_OUTPUT_PER_M` / `H_AGENT_PRICE_CACHED_PER_M`
    （USD / 百万 token）：顶层 `priced` 表示是否配置了价格表，`totals`、`providers`、`rows`
    与单会话 `Usage` 都带 `pricedMessages` / `unpricedMessages`，配置后带可选 `costUsd`；
    一个价格都没配时不出现 `costUsd`，不会编造金额。设置页「系统 → 用量」分区
    （`UsageOverviewSection.tsx`）只读渲染模型、线路、工具三张表、会话排行与可选估算费用。
    本节「成本/观测」条目已落地（按会话/线路/工具聚合、可选费用估算与 trace 跳转）。
  - 已落地（trace 面板跳到原始事件）：Morrow 轨迹面板节点详情的「查看原始事件 #seq」
    打开会话检查器（`SessionInspector` 的 `focusSeq`）并按目标事件所在页加载、选中原始 JSON；
    检查器里仍可继续加载更早/更新的事件，目标事件不在日志中时明确提示。
- 首次运行向导：选 provider、测模型、选工作区、跑一条 smoke task；失败时给出
  可执行的修复建议。2026-12-29 已落地：服务端 `GET /api/wizard/state`、`POST /api/wizard/workspace`、
  `POST /api/wizard/smoke`（状态从既有启动快照与临时写探针派生，smoke 复用 `Admin::probe` 缝且
  `ran`/`ok` 分离、未配置不伪造成功；失败按原因码给修复建议且不回传密钥）；Web `OnboardingWizard`
  四步覆盖层（provider → 工作区 → smoke → 结果），每步「为什么需要 / 失败怎么办」，完成或跳过在
  浏览器 localStorage 记 dismissed；首次加载快照里 provider 已就绪（既有安装或环境密钥）时向导
  直接隐藏、不遮住控制台；后端路由缺失时优雅降级。边界：向导不写 config.json，工作区
  选择不持久化到服务端。
- 安装/更新：版本检查、显式安装/回滚与可选 Ed25519 签名校验已落地（2026-12-30，`h-agent update [--json] [--url <url>] [--timeout <sec>] [--proxy <url>] [--install] [--asset <name>] [--sha256 <hex>] [--pubkey <hex>] [--signature <path>] [--target <path>] [--rollback]`；只读检查仍不安装，安装需 SHA-256，提供公钥时强制校验分离签名，备份后原子替换，`--rollback` 离线恢复；`--proxy` 可显式指定 http 代理并贯穿版本检查与所有下载（不传沿用 HTTPS_PROXY/HTTP_PROXY/ALL_PROXY），2026-12-30；资产可为独立二进制或 `.zip`/`.tar.gz`/`.tgz` 发布归档，校验后提取唯一宿主 `h-agent` 成员，归档限 4096 条目/512 MiB 展开、拒绝符号链接）；安装脚本 `scripts/install/install.ps1` / `install.sh` 已支持从 http(s) URL 下载发布产物并强制校验 SHA-256，也支持 `-Version`/`--version` 传 tag 或 `latest` 解析 GitHub release、按平台选资产并抓取 `SHA256SUMS` 校验（2026-12-30，校验失败不创建/覆盖目标，临时文件在结束时清理），并支持 `-Proxy`/`--proxy` 显式 http(s) 代理（2026-12-30）；带内置发布公钥的自动更新已接上发布方签名吊销列表（`revoked-keys.txt` + `.sig`/`.ed25519`/`.minisig`，先验签再收缩可信密钥，全部吊销拒绝安装，2026-12-30）；增量更新已落地（`h-agent update patch <old> <new> <out>` 生成内容定义分块 `HPATCH1` 补丁，`h-agent update --install --patch <file>` 对当前目标应用补丁且不下载完整资产；未传 `--patch` 时自动发现 `<asset>.patch`，下载/解码失败回退完整资产；重建字节必须匹配发布大小、SHA-256 与配置时的分离 Ed25519 签名，失败不触碰目标，`install.patch` 报告 `{source,patchBytes}`；release 打标签时从上一版资产生成 `<asset>.patch` 并随 `SHA256SUMS` 发布，2026-12-30）；后台自动更新已落地（2026-12-31，`h-agent update auto status|enable|disable|run` 注册当前用户调度器：Windows `schtasks` 任务 `H-Agent-AutoUpdate`、macOS launchd `com.h-agent.autoupdate`、Linux systemd 用户定时器 `h-agent-autoupdate.timer`；`enable --interval-hours 1-24 [--install]`，状态与最近结果/错误写 `<home>/update/auto.json`，`run` 复用普通更新检查/安装路径）；MSI/DMG 图形安装器已写入 release 工作流与 `scripts/install/`（WiX MSI + DMG，2027-01-01），但尚未实跑发布。

**验收**：从空配置到完成一条 G1 任务不超过十分钟；每个设置项都有“为什么需要”
和“失败怎么办”；安装的 skill 能卸载干净。

### Wave 6：硬化与发布（持续）

- 平台回归：本轮不新增 Linux/macOS 桌面承诺；只保证现有 Windows 真机与
  Linux/macOS 编译门禁不回归。跨平台真机验收移到下一轮。
- 安全：提示注入回归集、密钥扫描、工具权限最小化、审批绕过测试。
- 性能：长会话、10k 事件、并发 worker、浏览器截图的基准；不拿“测试全绿”代替。
- 发布：`check.ps1`、文档计数、链接、译文、协议形状、浏览器门禁全部进 CI。

## 4. 优先级与时间

| 优先级 | 波次 | 理由 |
| --- | --- | --- |
| P0 | Wave 0 + Wave 1 | 不能恢复、不能安全换模型，通用任务越多越危险 |
| P1 | Wave 2 | 研究、文档、数据是通用 Agent 的日常价值 |
| P1 | Wave 3 | 没有记忆，每次会话都从零开始 |
| P2 | Wave 4 | 多代理是效率放大器，但依赖可靠的运行时 |
| P2 | Wave 5 | 扩展与 PR/CI 是产品化，不是内核 |
| 持续 | Wave 6 | 安全、性能、发布不能等“功能做完” |

以一名熟悉仓库的工程师 + 本 Agent 并行估算：**11–13 周到“日常可用”**；
如果只能业余推进，按 4–6 个月排。时间不是承诺，波次验收才是。

## 5. 第一个 Sprint（10 个工作日）

| 天 | 做什么 | 产出 |
| --- | --- | --- |
| 1–2 | 写 G1–G8 任务卡与基线矩阵；扩 `h-agent eval --general` 的只读列表、`--repeat` 与 `--baseline` | `tests/golden/` 下的任务卡、基线记录 |
| 3–5 | 持久执行 spike：lease/epoch、`turn/end interrupted`、重启恢复测试 | 设计笔记 + 失败测试 |
| 6–7 | Provider 读写已落地：`GET /api/providers/providers.ts`、`select`、`key`、`oauth` 与轮询；切换前核对 token `preset` | 路由、契约、服务端测试 |
| 8–9 | 设置页“模型与线路”已落地：切换已有线路、写 key、启动 OAuth 登录；错误句子原样显示 | 前端组件与测试 |
| 10 | 已跑 Clippy/服务端/前端/文档门禁，验收记录在 26 号文档 | 一页报告，不提交未跑过的门禁 |

第一 Sprint 不碰 Office/数据/研究；先把“能恢复、能换线路、能看见队列”做扎实。

## 6. 已拍板与还需要拍板

**已经拍板：**

1. **Office 执行器走原生 Rust。** 不再把 Python 当运行时依赖；先做 DOCX/XLSX/PPTX
   的常用可验收子集，再做模板、编辑与转换。原生不等于更快：Office 的瓶颈是
   ZIP/XML 与磁盘，Python 解释器只是几十毫秒；换 Rust 的收益是单二进制、离线、
   类型化错误和统一权限，不是十倍性能。
2. **跨平台本轮不做。** 只保留 Windows 真机与 Linux/macOS 编译门禁，不新增
   “已在 Linux/macOS 桌面验证”的声明。等代码稳定后再排真机矩阵。
3. **Provider 凭据按线路与账号分文件。** 默认 `<dataDir>/oauth/<canonical-line>.json`，
   命名账号 `<dataDir>/oauth/<canonical-line>.<account>.json`；显式 `oauth.tokenFile`
   仍是单文件覆盖，旧 `<dataDir>/oauth.json` 只做同 `preset` 的只读回退；切换线路或
   账号不替换其他凭据。账号名由用户自定义，不再引入独立的账号注册表。

**还需要拍板：**

1. **Team 控制面**：先做 API + 只读面板，还是直接做完整派工 UI？建议先 API，
   因为 worker 生命周期比按钮难。
2. **第一批代码顺序**：按本文默认先做 Wave 1（持久执行 + Provider），还是先把
   Wave 2 的原生 Office 切片提前？建议先 Wave 1，因为 Office 也需要“崩溃后不丢
   文件、不重复写”的底座。

**2027-01-02 增补（`research`/`web_fetch` HTML 薄壳的本地无头浏览器渲染回退）**：新增 `crates/tool/src/builtin/web/render_page.rs` 与 `browser_helper.mjs --render` 模式。`research` 与 `web_fetch` 共享同一回退：`web_fetch` 在 `raw=false`、2xx、薄壳 HTML 时同样渲染，成功则替换为渲染文本并采用浏览器最终 URL，`meta` 记 `rendered`/`shadowRoots`/`frames`（DOM 截断另记 `renderedTruncated` 并标 `truncated` 与追加提示），`raw=true` 始终保留源文；`research` 抓取 HTML 后若静态正文不足 400 非空白字符且原始 HTML 含 `<script`/`<iframe`/`shadowroot`/`shadowrootmode`（`should_render_static`），且本机 `BrowserCheck::available()` 通过，则携带该页原请求头（`headers` 或浏览器登录 profile 生成的 cookie；只发给页面请求，不重发搜索请求）在同一个无头 Chromium helper 中重新打开 URL，等 ready 后对长页面做最多 6 步有界滚动（viewport 0.85 步长，120ms/步，发现页面变长最多再滚动到新高度）触发懒加载并回到顶部，再在最多 5s 预算内等待网络空闲（无未完成请求）与 DOM 签名（正文长度+元素数）连续稳定，且不少于约 800ms，随后遍历实时 DOM，序列化出最多 2M 字符的合成 HTML：跳过脚本/样式/模板/svg，保留 `id`/`class`/`href`/`title`/`datetime`/`role`/`aria-label`，把开放 shadow root（含嵌套）和可访问的同源/`srcdoc` iframe 文档原地拼平为 `div` 容器（`iframe`/`frame` 本身不再是会被 `article_text` 丢弃的标签；边界内 `article`/`main` 降为 `div` 以免局部内容压过宿主正文）；封闭 shadow root 由 `Page.addScriptToEvaluateOnNewDocument` 在页面脚本前包装 `Element.prototype.attachShadow`（顶层文档与经 `Target.setAutoAttach` 暂停的跨源 iframe 目标都安装同一钩子后再 `Runtime.runIfWaitingForDebugger` 恢复），把 `mode==='closed'` 的根存入 `Symbol.for('h-agent.closed-shadow-roots')` WeakMap（不改回 open，宿主 `shadowRoot` 仍为 null），序列化时在顶层/同进程主世界与已附加目标读取该 WeakMap 并像开放根一样拼平；绕过 JS 钩子的声明式封闭根（`<template shadowrootmode="closed">`）另由 CDP `DOM.getDocument({depth:-1,pierce:true})` 找到 closed shadow root 节点（顶层与每个已附加跨源 iframe 会话，最多 64 个），给宿主临时加 `data-h-agent-closed-shadow` 属性、经 `DOM.resolveNode` + `Runtime.callFunctionOn` 对闭合根对象运行同一序列化器并替换占位符（嵌套声明式封闭根按 id 顺序递归填充）；跨源 iframe 在快照中留占位符，渲染器结合 `Page.getFrameTree`（按与父帧源不同判定，顶层树不列出 OOPIF 时从已附加目标重取 URL）、同进程主世界执行上下文、`Page.createIsolatedWorld` 与已附加 flat session 序列化最多 8 个跨源 iframe（递归含二级及更深嵌套，按占位符就地递归/顺序填回）并替换占位符，frame 内容去除 html/body 包装并把 article/main 降为 div；调用方请求头改用 `Fetch.enable` 拦截 Document 请求，只给顶层源（及同源文档）合并请求头，跨源脚本/图片/iframe 不带调用方凭据。合成 HTML 交回 `h_agent_net::article_text` 提取正文与会话同站链接；仅当渲染正文的非空白字符数大于静态正文时才替换，否则保留静态结果，渲染失败/超时/无浏览器时静默保留静态抽取。成功渲染的来源在报告来源块多一行 `- Rendered: local headless browser (shadow roots: N, frames: M)`，Notes 说明语义边界，结果 `meta.renderedSources` 记渲染来源数；`truncated` 会让来源标 `clipped`。`browser_helper.mjs --render` 读取 stdin JSON（url/allowRemote/timeoutMs/settleMs/headers/browser），沿用导航后的 `ensureAllowedNavigation`，stdout 返回 `{ok,finalUrl,title,html,truncated,nodes,shadowRoots,frames}`，异常返回 `{ok:false,code,message}`。测试：`render_page::tests` 7 项（薄壳判定；本地回环双源页面真实渲染断言脚本注入正文、开放 shadow root 段落、同源 iframe 段落与跨源 iframe 段落都进入 `article_text`，且 `Authorization` 只到主源、未泄漏到跨源脚本或 iframe；异步 fetch 延迟 1s 页面断言自适应等待等到 DOM 更新；IntersectionObserver 懒加载长页面断言有界滚动触发后内容进入提取；封闭 shadow root 页面断言标题保持 closed 且段落进入提取；声明式 `<template shadowrootmode="closed">` 页面断言宿主 `shadowRoot` 仍为 null 且封闭根段落进入提取；跨站嵌套跨源 iframe 页面断言顶层与两层跨源帧的开放/封闭及外层帧声明式封闭 shadow root 段落都进入提取且 `shadowRoots>=3`、`frames>=2`），`web_tools.rs` 新增 `research_renders_thin_script_shadow_and_iframe_shells_in_a_browser`（回环搜索 JSON + 薄壳页面，断言报告含三类正文、`Rendered` 行与 `meta.renderedSources=1` 且不泄漏脚本源码）与 `fetch_renders_thin_script_shadow_shells_in_a_browser`（`web_fetch` 薄壳页面含脚本注入与开放 shadow root，断言渲染文本与 `meta.rendered/shadowRoots`）；真实浏览器用例仅在 Windows 或显式设置 `H_AGENT_TEST_BROWSER=1` 的非 Windows 主机执行（Linux CI 的 Edge 缺少 SUID sandbox 时自动跳过，避免 `DevToolsActivePort` 失败）；工具描述、`docs/manual/using.md`、`crates/tool/README.md` 同步。边界：`article_text` 仍是纯静态抽取；渲染回退仅在薄壳+动态标记时触发，不点击/等待选择器/执行站点登录流；封闭 shadow root 通过加载前 `attachShadow` 钩子记录，声明式封闭根通过 CDP DOM 穿透读取（均覆盖顶层与已附加跨源 iframe，上限 64 个；页面在加载后自行替换 `attachShadow` 时后续 JS 封闭根记录不到，未附加目标内更晚的声明式根读不到）；跨源 iframe 上限 8 个，含嵌套跨源帧，超过时标记 `truncated`；非 Document 请求不重放调用方请求头，跨源文档不继承调用方凭据；未在真实第三方站点验证跨浏览器差异；未安装 Node 22/Chromium 的机器只保留静态结果且不报错；每次渲染独立启动一次无头浏览器，无持久页面复用；不把渲染后的合成 HTML 写盘；只在 Windows 本机 Edge 上实测。

**2027-01-02 增补（`web_fetch` 受控渲染交互 `actions`）**：`web_fetch` 新增可选 `actions` 数组（`raw=true` 时拒绝；1–16 步；每步 `action` 为 `wait`/`click`/`type`/`press`，可选 `selector`/`text`/`key`/`timeoutMs`；Rust 端先校验再联网：selector 1–512 字节且不含控制字符，wait 文本 1–512 字符，type 文本 ≤4000 字符，press key 1–32 可打印字符，`timeoutMs` 100–5000，整组动作总预算 8s；要求 2xx HTML，否则返回 `bad_args`）。显式 `actions` 时即使静态正文已足够也强制经 `browser_helper.mjs --render` 重新渲染，在 `document.readyState=complete` 后、自动滚动/settle/快照前按序执行：`wait` 轮询 CSS selector 可见（并可选等待页面文本），`click`/`type` 先等目标可见；`click` 对禁用目标报错并复查导航仍在允许的 `http(s)`/本地范围；`type` 支持 input/textarea（原型 value setter）与 contenteditable，派发 `input`/`change` 事件；`press` 映射 Enter/Tab/Escape/Backspace/Delete/方向键/Home/End/PageUp/PageDown/Space 与单字符，并在点击/按键后轮询 `ensureAllowedNavigation`；动作执行或等待超时时 `web_fetch` 返回新错误码 `web_render_failed` 而不静默回退静态 HTML；成功时采用渲染文本并记 `meta.rendered`/`shadowRoots`/`frames` 与 `meta.actions`（已执行步数），渲染输出仍受 2M 字符、4 MiB stdout、12s 超时上限。`research` 的自动薄壳渲染保持无动作。测试：`render_page::tests::render_actions_validate_bounded_shapes_and_round_trip_camel_case_timeout`（动作 JSON 解码/序列化 timeoutMs、未知动作/未知字段/缺字段拒绝、selector/timeout/文本长度/步数上限）、`web_tools.rs::fetch_actions_validate_before_network_and_reject_conflicts`（8 类非法参数与 17 步超限在联网前返回 `bad_args`）、`fetch_runs_controlled_actions_before_extracting_text`（真实本地回环浏览器页面：长静态正文 + 输入框 + Enter 触发 + click 触发，6 步 wait/type/press/wait/click/wait 后提取两段动态文本且 `meta.actions=6`、不泄漏脚本源码）、`fetch_actions_pierce_open_shadow_roots_and_same_origin_frames`（真实本地回环页面：开放 shadow root 内按钮点击显示文本、`srcdoc` 同源 iframe 内输入+按钮点击显示文本，7 步动作全部完成且提取两段动态正文、`meta.actions=7`）、`fetch_actions_fail_loudly_when_a_selector_never_appears`（选择器超时返回 `web_render_failed` 并带 `#never` 信息）；工具表面预算因新 schema/描述从 11800 调到 12100（36 工具 11996 estimated，深选择器描述增加后仍在上限内）。边界：动作仅限 DOM 局部操作，不提供脚本求值/导航跳转/网络请求/凭证注入；点击或按键间接触发的导航仍会被允许范围复查拒绝或跟随，但未在真实站点登录流/验证码/多步 SPA 路由上验证；`research` 自动回退不执行动作，需要交互时用 `web_fetch` 显式 `actions`；每步默认等待 2500ms，总预算耗尽即失败，无重试；动作选择器按广度优先穿透顶层文档、开放 shadow root 与同源/`srcdoc` iframe 文档（含嵌套；`wait` 文本也聚合这些文档），不进入封闭 shadow root 与跨源 iframe 内部；浏览器仍需本机 Node 22 + Chromium，非 Windows 自动测试仅在 `H_AGENT_TEST_BROWSER=1` 时运行。

## 7. 明确不做

- 不做云端多租户 SaaS、社交 Agent、通用聊天产品。
- 不做完整 Office 排版/渲染引擎；只保证产出能被 Office 打开、能读回、能验收。
- 不内置本地大模型推理引擎；本地模型通过 provider 适配器接入。
- 不做浏览器内核；Chromium 之外先如实标未支持。
- 不自动执行金融、医疗、法律等高风险决定；这些场景只做信息整理与人工确认。
- 不为“功能齐全”引入无上限依赖；每个新 crate/依赖都要回答“标准库为什么不够”。

## 8. 完成定义

当且仅当下面全部成立，才把状态从“提案”改成“已实现”：

1. G1–G8 八条 golden 任务在离线/受控环境可重复运行（`--repeat`），失败时有明确错误码；
   稳定性结果记录在案，没全过就不标成“稳定”。
2. 崩溃恢复测试通过：中途杀进程，重启后不重复副作用、不丢事件、能继续或明确
   标记失败。
3. Provider 切换与密钥边界有测试：日志、前端存储、错误信息里都不出现密钥。
4. Office/数据/研究产物能被独立打开、引用、复算；缺依赖时任务失败而不是交空文件。
5. 多代理停止后无孤儿进程；worktree/checkpoint 恢复只改清单内文件。
6. 文档、契约、路由表、测试计数与真实代码一致；没有“点了会撒谎”的按钮。