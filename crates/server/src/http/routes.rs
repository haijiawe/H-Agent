//! The HTTP surface, as a table.
//!
//! Layer L3. `handle_api` dispatches with a `match` on segment count and names,
//! which is the right shape for a router this small — it keeps the auth check,
//! the method check and the handler in one place instead of spreading them over
//! a DSL. What that shape cannot do is answer "what endpoints exist": there is
//! nothing to print, nothing to count, and nothing a test can walk.
//!
//! This module is that answer. It is a declaration, not a second router: the
//! dispatch in `server.rs` stays authoritative for behaviour, and a test
//! (`tests/routes_table.rs`) requests every row here and fails if any of them
//! answers `no such endpoint`. Adding a route without adding a row therefore
//! costs nothing, while adding a row that no longer exists costs a red test.
//!
//! Paths are written with `{placeholders}` because that is what a reader needs;
//! the dispatcher never sees this string.

use crate::capabilities::Entry;

/// One endpoint: the method, the path shape, and one line on when to use it.
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub purpose: &'static str,
}

/// Everything under `/api`, plus the WebSocket upgrade.
///
/// Kept in the order a client discovers them: process-wide reads first, then
/// sessions, then one session's parts.
pub const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/api/capabilities",
        purpose: "本进程被配置成了什么，以及这个构建认识哪些工具、事件与路由",
    },
    Route {
        method: "GET",
        path: "/api/market",
        purpose: "本地插件市场：已安装 bundle 的名称、版本、安装时间与路径",
    },
    Route {
        method: "POST",
        path: "/api/market/search",
        purpose: "按操作者给的索引 URL 搜索 bundle；不内置商店，也不使用 DSH 账号",
    },
    Route {
        method: "POST",
        path: "/api/market/install",
        purpose: "校验 SHA-256 与大小后安装 bundle；只写文件，不执行 bundle 代码",
    },
    Route {
        method: "POST",
        path: "/api/market/remove",
        purpose: "卸载 bundle；安装后被编辑过的文件会让卸载失败，不静默删除",
    },
    Route {
        method: "POST",
        path: "/api/market/rollback",
        purpose: "回滚到上次替换保留的上一版本；当前安装或快照被编辑过时拒绝并保持现状",
    },
    Route {
        method: "GET",
        path: "/api/doctor",
        purpose: "与 `h-agent doctor` 相同的只读环境检查；无法运行的检查报 SKIP，不报 OK",
    },
    Route {
        method: "GET",
        path: "/api/wizard/state",
        purpose: "首次运行向导：provider/凭据/模型与候选工作区是否就绪，按步给出类型化修复建议",
    },
    Route {
        method: "POST",
        path: "/api/wizard/workspace",
        purpose: "校验候选工作区目录存在且可写；不写 config.json，不持久化选择",
    },
    Route {
        method: "POST",
        path: "/api/wizard/smoke",
        purpose: "用已配置线路发一次最小真实探测；ran/ok/原因码分开，未配置或失败不伪造成功",
    },
    Route {
        method: "GET",
        path: "/api/desktop/state",
        purpose: "主屏尺寸与 computer 工具最近一次指针/拖拽活动；不截屏，用于只读投屏叠层",
    },
    Route {
        method: "GET",
        path: "/api/desktop/frame",
        purpose: "主屏当前画面的 BMP 截图（Cache-Control: no-store）；只读观察，不接收输入",
    },
    Route {
        method: "GET",
        path: "/api/index",
        purpose: "与 `h-agent index` 相同的索引总数；索引不存在时 available=false，不编造 0 行",
    },
    Route {
        method: "POST",
        path: "/api/index/rebuild",
        purpose: "丢弃并从会话日志重建派生索引，返回重建后的总数",
    },
    Route {
        method: "GET",
        path: "/api/providers",
        purpose: "本进程启动时使用的线路、模型、协议、端点与凭据来源（只读快照）",
    },
    Route {
        method: "POST",
        path: "/api/providers/select",
        purpose: "切换 config.json 里的线路与模型；只对已有凭据的线路成功，重启后生效",
    },
    Route {
        method: "GET",
        path: "/api/providers/custom",
        purpose: "自定义平台列表；只含 id、端点、协议、模型和凭据来源，不含 key",
    },
    Route {
        method: "POST",
        path: "/api/providers/custom",
        purpose: "新建或更新一个自定义平台；Provider ID 创建后不可改",
    },
    Route {
        method: "DELETE",
        path: "/api/providers/custom/{id}",
        purpose: "删除一个自定义平台及其凭据；当前线路不能直接删除",
    },
    Route {
        method: "POST",
        path: "/api/providers/key",
        purpose: "为一条 API-key 线路写入凭据并切换过去；key 不进入响应或日志",
    },
    Route {
        method: "POST",
        path: "/api/providers/oauth",
        purpose: "为一条 OAuth 线路启动浏览器登录，返回可轮询的登录句柄",
    },
    Route {
        method: "GET",
        path: "/api/providers/oauth/{id}",
        purpose: "读取浏览器登录的授权地址、用户码与状态（不含令牌）",
    },
    Route {
        method: "POST",
        path: "/api/providers/probe",
        purpose: "向一条线路发一次最小的真实请求，报告状态与延迟；失败也是 200",
    },
    Route {
        method: "GET",
        path: "/api/providers/catalog",
        purpose: "实时向上游 /models 查询模型目录；只返回上游实际给出的型号、上下文与能力",
    },
    Route {
        method: "POST",
        path: "/api/providers/catalog/draft",
        purpose: "用未保存表单里的地址、协议与密钥查询模型目录；不写配置、不回显密钥",
    },
    Route {
        method: "POST",
        path: "/api/providers/defaults",
        purpose: "按模型保存 temperature、top_p、最大输出与思考强度；只写 config.json，重启后生效",
    },
    Route {
        method: "GET",
        path: "/api/providers/models",
        purpose: "本工作区真正用过的模型与各自会话数（扫日志头部，不联网）",
    },
    Route {
        method: "GET",
        path: "/api/github/credential",
        purpose: "报告系统凭据存储里是否已有 GitHub 令牌；永远不回传令牌本身",
    },
    Route {
        method: "POST",
        path: "/api/github/credential",
        purpose: "把一个 GitHub 令牌写进系统凭据存储；令牌只在请求体里出现一次",
    },
    Route {
        method: "DELETE",
        path: "/api/github/credential",
        purpose: "删除系统凭据存储里的 GitHub 令牌；返回删除后的状态",
    },
    Route {
        method: "GET",
        path: "/api/skills",
        purpose: "已配置根下启用与停用的技能，含被改名为 SKILL.md.disabled 的",
    },
    Route {
        method: "PUT",
        path: "/api/skills",
        purpose: "替换技能扫描根；绝对路径或 ~ 路径，空数组回到 <dataDir>/skills",
    },
    Route {
        method: "POST",
        path: "/api/skills/install",
        purpose: "把一个本地技能目录复制进第一个根，复制后必须被扫描器接受",
    },
    Route {
        method: "GET",
        path: "/api/skills/{name}",
        purpose: "读取一个技能的正文，供设置页内联编辑器使用；不读取列表里其余技能",
    },
    Route {
        method: "PUT",
        path: "/api/skills/{name}",
        purpose: "保存一个技能的名称、说明和正文；改名会同时移动目录并同步 frontmatter",
    },
    Route {
        method: "POST",
        path: "/api/skills/{name}/enable",
        purpose: "把 SKILL.md.disabled 改回 SKILL.md；不覆盖已有文件",
    },
    Route {
        method: "POST",
        path: "/api/skills/{name}/disable",
        purpose: "把 SKILL.md 改名为 SKILL.md.disabled；不删除技能",
    },
    Route {
        method: "GET",
        path: "/api/mcp",
        purpose: "config.json 里的 MCP 服务器，含停用条目与校验诊断",
    },
    Route {
        method: "POST",
        path: "/api/mcp/install",
        purpose: "往 config.json 加一条 MCP 服务器；加锁、校验、保留备份",
    },
    Route {
        method: "GET",
        path: "/api/mcp/import",
        purpose: "扫描 Codex、Claude Code、Kimi Code、ZCode、Antigravity 用户配置中的 MCP 服务器；不含环境变量、请求头与凭据",
    },
    Route {
        method: "GET",
        path: "/api/mcp/log",
        purpose: "最近的 MCP 连接尝试（最新在前，最多 200 条）；不含 OAuth 令牌与请求头值",
    },
    Route {
        method: "POST",
        path: "/api/mcp/import",
        purpose: "把某个来源里选中的 MCP 服务器写入 config.json；重名或阻塞项逐条报告",
    },
    Route {
        method: "PUT",
        path: "/api/mcp/{name}",
        purpose: "替换一条 MCP 的可编辑字段；newName 会迁移条目键，disabled 与 oauth 原样保留",
    },
    Route {
        method: "POST",
        path: "/api/mcp/{name}/enable",
        purpose: "清除一条 MCP 服务器的 disabled 标志",
    },
    Route {
        method: "POST",
        path: "/api/mcp/{name}/disable",
        purpose: "给一条 MCP 服务器写 disabled，保留命令与凭据配置",
    },
    Route {
        method: "POST",
        path: "/api/mcp/{name}/remove",
        purpose: "从 config.json 删除一条 MCP 服务器；不卸载软件包",
    },
    Route {
        method: "GET",
        path: "/api/permissions",
        purpose: "这台进程能提供的权限预设（沙箱+审批的具名组合）；当前值在会话详情里",
    },
    Route {
        method: "GET",
        path: "/api/workbenches",
        purpose: "本进程能提供哪些智能体定义（工作台能力包）；提示词正文不在这里",
    },
    Route {
        method: "POST",
        path: "/api/workbenches",
        purpose: "新建一个智能体定义，写到第一个工作台根下的 WORKBENCH.md",
    },
    Route {
        method: "GET",
        path: "/api/workbenches/{slug}",
        purpose: "读取一个智能体定义的完整字段与提示词正文，供设置页编辑器使用",
    },
    Route {
        method: "PUT",
        path: "/api/workbenches/{slug}",
        purpose: "保存一个智能体定义的字段与提示词；不能改 slug，改名请新建",
    },
    Route {
        method: "DELETE",
        path: "/api/workbenches/{slug}",
        purpose: "删除一个用户编写的智能体定义；内置包拒绝删除",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/pick",
        purpose: "让本机弹出系统文件夹对话框并立即返回可轮询的句柄；网页自己拿不到绝对路径",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/pick/{id}",
        purpose: "读取文件夹对话框的结果：waiting / done / cancelled / failed，done 时给出绝对路径",
    },
    Route {
        method: "GET",
        path: "/api/teams",
        purpose: "列出 agent 团队留下的工作板",
    },
    Route {
        method: "POST",
        path: "/api/teams",
        purpose: "用名册里的一支队伍开一块新板并异步派工（`{team, maxParallel?}`）",
    },
    Route {
        method: "GET",
        path: "/api/teams/roster",
        purpose: "CLI 名册里的团队，供派工下拉选择；只读 Markdown 扫描",
    },
    Route {
        method: "GET",
        path: "/api/teams/{board}",
        purpose: "读一块工作板：任务、拥有者、诊断行",
    },
    Route {
        method: "GET",
        path: "/api/teams/{board}/log",
        purpose: "读这次团队派工的后台日志（有上限，超长标记 truncated）",
    },
    Route {
        method: "POST",
        path: "/api/teams/{board}/retry",
        purpose: "在已有板上重跑同一支队伍，跳过已完成任务，重新认领待办任务",
    },
    Route {
        method: "POST",
        path: "/api/teams/{board}/stop",
        purpose: "请求停止这次团队派工；本进程的子进程会等宽限后杀掉，别处启动的只写取消文件",
    },
    Route {
        method: "POST",
        path: "/api/teams/{board}/tasks",
        purpose: "运行中向工作板入队新任务；预检依赖未知或成环，依赖未满足的任务保持阻塞",
    },
    Route {
        method: "POST",
        path: "/api/teams/{board}/tasks/{id}/retry",
        purpose: "把一个失败任务退回待办，保留尝试次数与上次失败原因；预算上限仍由认领闸门拦截",
    },
    Route {
        method: "POST",
        path: "/api/teams/{board}/tasks/{id}/reopen",
        purpose: "把重启或崩溃后卡在 in_progress 的任务清空认领并退回待办，供操作者接管旧板",
    },
    Route {
        method: "GET",
        path: "/api/presents",
        purpose: "列出被交给操作者的文件（present 工具的清单）",
    },
    Route {
        method: "GET",
        path: "/api/search",
        purpose: "在所有会话日志里找含查询文本的消息（`?q=`，可选 `limit`）",
    },
    Route {
        method: "GET",
        path: "/api/sessions",
        purpose: "列出会话日志，可带查询条件",
    },
    Route {
        method: "POST",
        path: "/api/sessions",
        purpose: "新建一个会话",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}",
        purpose: "一个会话的摘要与最新序号",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/events",
        purpose: "从某个序号开始读事件",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/fork",
        purpose: "从一条已完成回合的消息分叉出一个新会话",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/stream",
        purpose: "WebSocket 升级：订阅新事件（需要子协议或协议头）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/terminal",
        purpose: "WebSocket 升级：一个人敲一行命令，输出实时回传（read-only 会话没有）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/messages",
        purpose: "把一条用户消息排进会话（需要 Idempotency-Key）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/retry",
        purpose: "把最后一条失败或取消的回合作为新尝试重跑（需要 Idempotency-Key）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/cancel",
        purpose: "取消正在跑的那一轮",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/steer",
        purpose: "给下一步排队一条消息，不打断当前步骤",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/workbench",
        purpose: "换这个会话的工作台（需要 Idempotency-Key；有一轮在跑时拒绝）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/approve",
        purpose:
            "换这个会话的审批方式（需要 Idempotency-Key；只能选启动参数允许的模式，下一轮生效）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/permission",
        purpose:
            "按 DSH 的权限预设同时改沙箱与审批（需要 Idempotency-Key；放宽到完全权限必须 confirm）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/command",
        purpose: "记录一条界面斜杠命令（`/plan`、`/help`；需要 Idempotency-Key）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/feedback",
        purpose: "记录对一条 assistant 消息的赞/踩（`targetSeq`、`rating`；需要 Idempotency-Key）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/log",
        purpose: "下载会话自己的 JSONL 日志原文，作为附件保存",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/compact",
        purpose: "把较早的历史折成一条摘要；只读会话与进行中的回合拒绝",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/approvals/{approvalId}",
        purpose: "对一个待批的工具调用做出裁决",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/goal",
        purpose: "折出这个会话的目标（没有目标时是 null，不是 404）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/goal",
        purpose: "给这个会话记录一个新目标（已有进行中的目标时拒绝）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/goal/end",
        purpose: "结束当前目标，只接受 complete / blocked / cancelled",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/inbox",
        purpose: "折出这个会话的两条输入队列（没有排队消息时是空列表，不是 404）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/inbox/cancel",
        purpose: "撤掉一条还没被领取的排队消息（按 id，不整队清空）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/inbox/move",
        purpose: "移动一条待处理消息：同队列重排，或带 toQueue 搬到另一条队列",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/inbox/pause",
        purpose: "暂停或恢复队列投递；状态写在日志里，不取消已运行的回合",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/todos",
        purpose: "折出这个会话当前的计划（从没写过时是空列表，不是 404）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/activity",
        purpose: "每个工具调用的状态：ok / error / running（`?limit=`，最新在前）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/subagents",
        purpose: "这个会话派出的子代理树，带计时与诊断",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/subagents",
        purpose: "新建一个纯对话子代理；服务端先写目录行，再启动子进程",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/subagents/{child}/prompt",
        purpose: "向一个可续的子代理追加一轮（`{text}`）；只启动进程，不等回答",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/subagents/{child}/interrupt",
        purpose: "给一个子代理写取消标记；运行器在下一次轮询时停止",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/subagents/{child}/retry",
        purpose: "用已结束子代理的原指令、标签、模式与工具新建一个子代理重跑",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/delivery",
        purpose: "这个会话最近一次 verify 与 PR 草稿报告（只读缓存，没有运行就不存在）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/usage",
        purpose: "从上游真正回报的用量里折出 token 总量、最后一次上下文与可选费用估算",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/recovery",
        purpose: "上一轮停在哪：未收尾的步骤与已派发未见结果的工具调用，标出哪些不能安全重做（只读）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/pr/publish",
        purpose: "启动 PR 写入进程；token 走 stdin，不落盘、不回显",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/ci",
        purpose: "读取 PR 状态、评审队列、CI check-runs 与工作流运行（使用已保存的 GitHub 凭据）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/ci/rerun",
        purpose: "重跑一次工作流运行；请求体必须带 confirm=true 才会调用 GitHub",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/ci/review",
        purpose: "提交一次 PR 评审（approve/request-changes/comment）；请求体必须带 confirm=true",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/ci/comment",
        purpose: "在 PR 下发一条评论；请求体必须带 confirm=true",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/ci/merge",
        purpose: "合并一个 PR（merge/squash/rebase）；请求体必须带 confirm=true",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/worktrees",
        purpose: "列出这个会话工作区里的隔离检出与子代理 worktree（只读）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/worktrees",
        purpose: "创建、删除、合并或回收一个 worktree（create/remove/merge/reclaim）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/checkpoints",
        purpose: "列出写文件前的恢复点（只读；缺失目录是空列表）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/checkpoints/{checkpointId}/restore",
        purpose: "把一个恢复点里的文件字节写回工作区，可能返回 partial",
    },
    Route {
        method: "DELETE",
        path: "/api/sessions/{id}/checkpoints/{checkpointId}",
        purpose: "丢弃一个恢复点；不碰工作区里的文件",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/files",
        purpose: "列工作区某个目录（`?path=`）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/file",
        purpose: "读工作区里一个文件（`?path=`），带摘要",
    },
    Route {
        method: "PUT",
        path: "/api/sessions/{id}/file",
        purpose: "把编辑后的缓冲区存回工作区，可选 `expectedSha256`",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/revert",
        purpose: "把文件还原到 git 已提交的版本",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/diff",
        purpose: "改动列表；带 `?path=` 时给出那个文件的逐行 diff",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/search",
        purpose: "在整个工作区里按子串搜文本（`?q=`，可选 `limit`）",
    },
    Route {
        method: "GET",
        path: "/api/sessions/{id}/attachments/{attachmentId}",
        purpose: "取回一个附件正文（事件里只有引用）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/delete",
        purpose: "删掉会话日志本身（不级联子会话，不动 blobs，不动索引）",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/archive",
        purpose: "声明这个会话不再开始新工作：追加一条 session/archived，幂等",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/rename",
        purpose: "给会话改名：追加一条 session/renamed，标题的折叠随之改变",
    },
    Route {
        method: "GET",
        path: "/api/schedules",
        purpose: "本进程看到的定时任务，以及每条规则的下一次触发时刻（只读，不触发）",
    },
    Route {
        method: "POST",
        path: "/api/schedules",
        purpose: "新增一条定时任务；先解析规则，失败时不写注册表",
    },
    Route {
        method: "DELETE",
        path: "/api/schedules/{id}",
        purpose: "删除一条定时任务；返回删除后的完整注册表报告",
    },
    Route {
        method: "POST",
        path: "/api/sessions/{id}/title",
        purpose: "请模型根据全部人类提示重新生成会话标题（人工改名优先，不改写）",
    },
    Route {
        method: "PATCH",
        path: "/api/schedules/{id}",
        purpose: "修改一条定时任务的规则、提示词、起始时刻或暂停状态；返回完整报告",
    },
    Route {
        method: "POST",
        path: "/api/schedules/{id}/run",
        purpose: "为下一条 tick 排队一次手工运行；不清除规则、历史或暂停状态",
    },
    Route {
        method: "GET",
        path: "/api/memory",
        purpose: "折出活着的记忆（`?scope=global|project|session`，project 还需要 `workspace`，session 在 `workspace` 里填会话 id）",
    },
    Route {
        method: "GET",
        path: "/api/memory/history",
        purpose: "只读审查一个作用域的记忆：区分 current、corrected、forgotten 与 expired",
    },
    Route {
        method: "GET",
        path: "/api/memory/explain",
        purpose: "解释为什么召回：`?query=` 下每条活记忆的名次、命中的词与原因码（与模型召回同一套词法打分）",
    },
    Route {
        method: "POST",
        path: "/api/memory",
        purpose: "记住一件事：向记忆日志追加一行",
    },
    Route {
        method: "POST",
        path: "/api/memory/forget",
        purpose: "忘记一条记忆：追加一行 forget，不重写任何既有行",
    },
    Route {
        method: "POST",
        path: "/api/memory/compact",
        purpose: "整理历史近义重复：dryRun 只预览，实际运行只追加 forget 行",
    },
    Route {
        method: "POST",
        path: "/api/memory/purge",
        purpose: "物理清理 forgotten/expired 记忆：dryRun 只预览，实际运行重写 JSONL",
    },
    Route {
        method: "GET",
        path: "/api/periphery/connectors",
        purpose: "已安装的连接器清单与内置模板（清单 + 本机命令解析结果，不执行命令）",
    },
    Route {
        method: "POST",
        path: "/api/periphery/connectors",
        purpose: "安装一个连接器：{name, command?, description?, force?}",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/connectors/{name}",
        purpose: "卸载一个连接器（仅删除清单，不执行命令）",
    },
    Route {
        method: "GET",
        path: "/api/periphery/webhooks",
        purpose: "webhook 来源与最近投递日志（不回显密钥与请求体）",
    },
    Route {
        method: "PUT",
        path: "/api/periphery/webhooks/sources/{name}",
        purpose: "新建或更新 webhook 来源；省略 secret 时保留原密钥",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/webhooks/sources/{name}",
        purpose: "删除一个 webhook 来源",
    },
    Route {
        method: "GET",
        path: "/api/periphery/im",
        purpose: "IM 桥接器与聊天映射清单（不回显密钥与回发 token）",
    },
    Route {
        method: "POST",
        path: "/api/periphery/im/send",
        purpose: "通过 IM 连接器的 replyUrl 发送一条出站消息：{connector, chatId, text}",
    },
    Route {
        method: "POST",
        path: "/api/periphery/im/poll",
        purpose: "立即执行一轮 IM 自动回发轮询，返回已回发数与错误",
    },
    Route {
        method: "PUT",
        path: "/api/periphery/im/connectors/{name}",
        purpose: "新建或更新 IM 连接器（认证模式、字段路径、模板、自动回发）",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/im/connectors/{name}",
        purpose: "删除 IM 连接器及其聊天映射",
    },
    Route {
        method: "GET",
        path: "/api/periphery/shares",
        purpose: "分享链接列表（view/chat 分层、过期时间与撤销状态）",
    },
    Route {
        method: "POST",
        path: "/api/periphery/shares",
        purpose: "创建分享链接：{sessionId, ttlSecs?, label?, tier?}，tier 为 view 或 chat",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/shares/{shareId}",
        purpose: "撤销一个分享链接，之后的读取与发言一律拒绝",
    },
    Route {
        method: "GET",
        path: "/api/periphery/voice",
        purpose: "语音转写能力状态：是否配置 H_AGENT_ASR_CMD、上限与支持格式",
    },
    Route {
        method: "POST",
        path: "/api/periphery/voice/transcribe",
        purpose: "上传 base64 音频并用 H_AGENT_ASR_CMD 转写为文本，不写会话事件",
    },
    Route {
        method: "GET",
        path: "/api/periphery/forge/bindings",
        purpose: "已绑定的 PR/MR 列表（provider、仓库、编号、状态、会话与最近错误）",
    },
    Route {
        method: "POST",
        path: "/api/periphery/forge/bindings",
        purpose: "绑定一个 PR/MR URL 到会话并尝试立即刷新：{url, sessionId?, provider?, api?}",
    },
    Route {
        method: "POST",
        path: "/api/periphery/forge/refresh",
        purpose: "刷新全部 Forge 绑定状态",
    },
    Route {
        method: "POST",
        path: "/api/periphery/forge/bindings/{id}/refresh",
        purpose: "刷新一个 Forge 绑定状态",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/forge/bindings/{id}",
        purpose: "删除一个 Forge 绑定",
    },
    Route {
        method: "GET",
        path: "/api/periphery/computer",
        purpose: "桌面 computer 工具授权策略与最近活动审计",
    },
    Route {
        method: "PUT",
        path: "/api/periphery/computer/policy",
        purpose: "更新桌面 computer 工具策略：{mode, allowedApps, allowedWindows}",
    },
    Route {
        method: "DELETE",
        path: "/api/periphery/computer/activity",
        purpose: "清空桌面工具活动审计日志",
    },
    Route {
        method: "GET",
        path: "/api/periphery/ui",
        purpose: "动态 UI 插件清单（<dataDir>/plugins 的 contributes.ui 与旧 <dataDir>/ui-plugins，静态资源，不执行宿主代码）",
    },
    Route {
        method: "GET",
        path: "/api/plugins",
        purpose: "本进程可见的插件目录：内置预设模块、已安装进程插件、市集包与界面插件；不启动插件进程",
    },
    Route {
        method: "POST",
        path: "/api/plugins/reload",
        purpose: "重新扫描模式与插件并推进能力纪元；下一轮对话重建工具面，无需重启进程",
    },
    Route {
        method: "POST",
        path: "/api/plugins/{name}/enable",
        purpose: "把进程/市集插件写入 config.json 的 plugins.enabled（全局启用），推进能力纪元；带原生 UI 模块的插件需要请求体 trustNativeUi: true 显式确认",
    },
    Route {
        method: "POST",
        path: "/api/plugins/{name}/disable",
        purpose: "把进程/市集插件从 config.json 的 plugins.enabled 移除（全局停用），保留安装文件",
    },
    Route {
        method: "POST",
        path: "/api/plugins/import",
        purpose: "用与 h-agent plugin import 相同的导入器检查（dryRun）或安装本地插件包；真实导入会重扫包并推进能力纪元，带原生 UI 的包需要 trustNativeUi: true 显式确认",
    },
    Route {
        method: "POST",
        path: "/api/plugins/{name}/remove",
        purpose: "卸载一个进程/市集插件包：删除安装目录并从 plugins.enabled 移除，推进能力纪元",
    },
    Route {
        method: "POST",
        path: "/api/plugins/{name}/update",
        purpose: "从 .h-agent-import.json 记录的本地源码目录重新导入插件包（force），推进能力纪元；带原生 UI 的包需要请求体 trustNativeUi: true 显式确认",
    },
    Route {
        method: "POST",
        path: "/api/plugins/{name}/call",
        purpose: "替插件自己的界面面板调用该进程插件的一个工具（仅 process/market 插件）",
    },
    Route {
        method: "GET",
        path: "/api/plugins/{name}/route/*",
        purpose: "把已启用进程插件的自定义 HTTP 路由（httpRoutes + http/handle）转发到插件命名空间，宿主不透传凭据请求头",
    },
    Route {
        method: "GET",
        path: "/api/periphery/ui/{plugin}/{asset}",
        purpose: "读取动态 UI 插件的静态文件，禁止路径逃逸",
    },
    Route {
        method: "GET",
        path: "/api/periphery/client",
        purpose: "列出带原生客户端模块（contributes.client）的插件，供前端同源动态加载",
    },
    Route {
        method: "GET",
        path: "/api/periphery/client/{plugin}/{asset}",
        purpose: "同源读取插件 client/ 目录下的原生客户端模块与样式，不套沙箱 CSP",
    },
    Route {
        method: "POST",
        path: "/api/webhooks/{source}",
        purpose: "外部投递入口：按 webhooks.json 校验 HMAC 签名后创建或续写会话",
    },
    Route {
        method: "POST",
        path: "/api/im/{connector}/inbound",
        purpose: "IM 入站桥：按连接器配置的 secret 或 HMAC 校验后投递到对应聊天会话",
    },
    Route {
        method: "GET",
        path: "/api/shares/{token}",
        purpose: "分享查看入口：凭分享 token 读取会话标题、事件快照与可发言标记",
    },
    Route {
        method: "POST",
        path: "/api/shares/{token}/messages",
        purpose: "chat 层分享发言入口：向绑定的会话投递一条有长度上限的消息",
    },
    Route {
        method: "GET",
        path: "/api/usage",
        purpose: "跨会话用量总览：扫描最近的会话日志，折出 token 合计、按模型/线路/工具分组、会话排行与可选费用估算（`?limit=` 限定行数）",
    },
];

impl Route {
    /// `GET /api/sessions/{id}/files`, the way a client writes it in a log line.
    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// The table as capability rows, for `GET /api/capabilities`.
pub fn entries() -> Vec<Entry> {
    ROUTES
        .iter()
        .map(|route| Entry::new(route.line(), route.purpose, true))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_a_method_path_pair() {
        for route in ROUTES {
            assert!(
                ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&route.method),
                "{} is not an HTTP method",
                route.method
            );
            assert!(
                route.path.starts_with("/api/"),
                "{} is not under /api",
                route.path
            );
            assert!(
                !route.purpose.trim().is_empty(),
                "{} has no purpose, and a row without one is a row nobody can use",
                route.line()
            );
        }
    }

    #[test]
    fn no_row_is_declared_twice() {
        let mut seen = std::collections::BTreeSet::new();
        for route in ROUTES {
            assert!(
                seen.insert(route.line()),
                "{} is declared twice",
                route.line()
            );
        }
    }

    #[test]
    fn the_table_covers_the_whole_surface() {
        // A floor, not a target: it fails if the table is gutted, and it says
        // nothing about routes that exist but are not declared (that is what
        // `tests/routes_table.rs` checks by asking the server).
        assert!(ROUTES.len() >= 20, "declared {} routes", ROUTES.len());
    }
}
