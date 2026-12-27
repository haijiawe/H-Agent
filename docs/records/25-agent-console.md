# 25 Agent 控制台：任务组合、审批风险、验收台与命令面

**状态：已实现（2026-12-02）**

这篇是动手前写下的任务书，不是产品宣传页。它回答四件事：为什么现在补前端、
这一次到底改哪些面、哪些看起来顺手但刻意不做、以及什么证据才算做完。

## 1. 目标

把浏览器的 `web/` 从「单个会话的监督台」补成「Agent 控制台」。判断标准不是
聊天框里多了几个按钮，而是一个人同时看着几件由 agent 干的活时，能不能完成五个
闭环：

1. **派活**：新建、搜索、固定、按状态筛选、在会话之间跳。
2. **监督**：知道谁在跑、谁在等审批、每一轮在做什么、上下文花了多少。
3. **验收**：不离开界面就能看交付物、看逐文件改动、打开工作台继续改。
4. **控制**：审批前看得懂这条调用会碰什么；批准或拒绝都只对这一条生效。
5. **复用**：从任意位置快速到达会话、设置、改动、计划和常用动作。

调研结论与外部产品对照已经交付，不在这里重复。[agent-gaps](../planning/agent-gaps.md) §J
记录了本树对「界面放宽审批」的拒绝理由，这一次不翻案。

## 2. 范围

### 2.1 这一版要做的

| 面 | 做成什么样 | 主要落点 |
| --- | --- | --- |
| 左栏任务组合 | 搜索标题/项目/模型/id；按全部、待批、固定、归档筛选；固定值持久化；逐行归档、删除；多选后批量归档；分页加载更多；每 20 秒在页面可见时刷新一次 | `web/src/components/nav/Sidebar.tsx`、`web/src/App.tsx`、`web/src/state/app/pins.ts` |
| 命令面 | `Ctrl/Cmd+K` 打开；执行新建、设置、侧栏、当前会话的计划/改动；本地会话跳转；跨会话消息搜索；`?` 打开快捷键表 | `web/src/components/command/CommandPalette.tsx`、`web/src/App.tsx` |
| 审批风险卡 | 先给人话摘要（动作、目标、范围），再给风险级别与理由；原始 JSON 默认折起；越界提示保留 | `web/src/components/session/approvals/ApprovalDialog.tsx`、`web/src/components/session/approvals/approvalRisk.ts` |
| 验收台 | 交付清单 master-detail；文本、Markdown、JSON、CSV/TSV、HTML 可直接预览；远端路径与工作区内本地路径都能进预览；仍保留「在工作台打开」 | `web/src/components/delivery/Presents.tsx`、`web/src/components/delivery/ArtifactPreview.tsx` |
| 上下文账 | 统计条新增可展开的上下文卡：最近请求的模型/消息数/工具数/系统提示字节、窗口、输入占用、缓存与输出；没有记录就写「—」 | `web/src/components/transcript/ContextLedger.tsx`、`web/src/components/transcript/ChatStatsBar.tsx`、`web/src/state/transcript/sessionStats.ts` |
| 等待通知 | 有会话等审批时，标签页标题前面带数量；列表刷新后自动消失 | `web/src/App.tsx` |
| 契约小改 | `request/context` 增加可选 `contextWindow`；只在操作者配置了窗口时写入，不猜默认值 | `crates/agent/src/context/payload.rs`、`crates/agent/src/loop/agent.rs`、`docs/contracts/events-v1*.md`、`web/src/api/core/events.ts` |
| 新建会话的审批选择 | 目录返回本进程允许的 `approvals` 与 `defaultApprove`；页面只展示这些模式，且只能比启动参数更严。选择写进 `session/start.approve`，运行中的会话不改 | `crates/protocol/src/protocol/mod.rs`、`crates/server/src/http/server/writes.rs`、`web/src/components/nav/NewSessionPage.tsx`、`web/src/state/workspace/workbenches.ts` |

### 2.2 这一版明确不做

| 看起来顺手的事 | 为什么不做 |
| --- | --- |
| PR / CI / review queue | 只读交付面板已在 2026-12-03 接上：`h-agent verify --session` / `h-agent pr` 把结果写到 `<dataDir>/reports/sessions/<id>/`，`GET …/delivery` 只读，会话页展示。浏览器仍不能创建 PR、看 CI 或 review 队列；伪造一个「创建 PR」按钮会让界面比能力更会说话。 |
| 每会话 worktree / 环境容量 | 会话级 worktree 路由与面板已在 2026-12-03 补上；容量与排队数据仍没有，环境徽标只能显示已有的 workspace。 |
| durable message queue 的完整控制 | 查看、单条撤回、队列内排序、跨队列搬迁、暂停/恢复、来源与时间已在 2026-12-03 / 2026-12-28 补上（`GET /api/sessions/{id}/inbox`、`POST …/inbox/cancel`、`POST …/inbox/move`、`POST …/inbox/pause`）；暂停是日志控制行，只阻止下一次领取，不取消已运行回合。 |
| 文件级 rewind | checkpoint 的列出、恢复与丢弃已在 2026-12-03 接上会话级路由；完整回合的 fork 点仍在 `/fork`。 |
| skills / MCP 安装、启用、删除 | 会话能力面板的技能与 MCP 启用/停用/移除已接上写路由（`POST /api/skills/…`、`POST /api/mcp/…`）；全局安装仍只读。 |
| 在界面里放宽沙箱 | 全局默认仍由启动参数决定；会话输入区三档预设只改当前会话，完全权限需二次确认，不做全局后门。 |
| 行内 diff 评论持久化 | 没有评论存储与同步协议。本版先把交付物预览与逐文件 diff 放到同一验收台；不写一个只存在本机却看起来像团队评论的功能。 |

## 3. 设计约束

1. **数字必须来自日志。** 上下文卡只画 `request/context` 与 assistant usage 里有的
   字段；缺字段显示「—」，不按模型名猜窗口。
2. **批准只对这一条生效。** 风险卡不提供「以后都允许」，也不把批准包装成会话级
   权限变更。范围行只复述服务端已经证明的边界：`escalate: true` 是「工作区外」，
   网络工具是「网络」，工作区文件工具是「工作区内」；shell 只写「未申请越界」，
   问句与未知工具不写范围——沙箱在哪些平台上不约束文件系统，浏览器无从知道，就
   不替它担保。
3. **归档不是删除。** 归档后的会话仍然可读，仍出现在「全部」与「归档」筛选里；
   删除才移走日志，并且必须在点击时明确确认。
4. **固定是本机偏好。** 固定值存 `localStorage`，因为它没有服务端协议，也不该
   伪装成团队共享状态。
5. **跨会话搜索是只读的。** 命令面调用现有 `GET /api/search`；结果点击只导航，
   不改任何会话。
6. **预览不是执行。** HTML 预览在 `sandbox=""` 的 iframe 里渲染；脚本不运行。
   二进制与超限文件不预览，只给工作台入口。
7. **不加 npm 依赖。** 命令面、风险分类、预览全部用现有 React、Markdown 解析器
   和 CSS 完成。
8. **首屏预算不抬高。** 现有承诺是 600 KiB gzip；raw 上限是从它反推的派生值
   （当前 2,006,851，见 [web/README.md](../../web/README.md)），不是另一条承诺；
   如果新增代码越线，先拆懒加载，不改尺子。

## 4. 交互骨架

```
┌ 左栏：任务组合 ─┬ 中栏：监督流 ─────────────┬ 右栏：验收台 ────────┐
│ 搜索 / 筛选      │ 会话头 + 任务条              │ 文件 / 计划 / 终端    │
│ 固定             │ 转录 + 工具卡 + 子代理        │ 改动 / 交付物预览     │
│ 待批             │ 审批风险卡                   │ 浏览器 / 手稿         │
│ 项目分组         │ 上下文账 + 输入框 + 状态条     │                      │
└──────────────────┴─────────────────────────────┴──────────────────────┘
```

顶部仍只常驻会话本身的状态；全局动作收进命令面。左栏回答「还有哪些活」，中栏
回答「这一件正在怎么干」，右栏回答「干成了什么、我认不认」。

## 5. 任务卡

```
goal:      左栏能管多件事，审批前能看懂风险，右栏能验收交付物，键盘能到达全局动作
scope:     web/src 的前端组件、样式、状态；request/context 的可选 contextWindow；相关文档与测试
accept:    npm run typecheck、npx vitest run、npm run build、bundle budget、相关 cargo 测试全绿
unknowns:  真实浏览器视觉验收是否通过；全量 check.ps1 是否受工作区里其他未提交改动影响
```

## 6. 完成定义

- 左栏的筛选、固定、归档、删除、批量归档、加载更多都有测试；空列表、错误、加载中
  三种状态仍然各自说自己的话。
- 命令面键盘可开、可关、可上下选择、可回车执行；没有匹配时说明没有匹配，不显示
  一个空壳。
- 审批风险卡对 shell、文件读写、网络、MCP 与其他工具都能给出动作与目标；未知形状
  退回原始 JSON，不编摘要。
- 交付预览对文本、Markdown、JSON、CSV、HTML 与二进制分别有确定行为；读取失败
  显示错误，不把空字符串当空文件。
- 上下文卡在缺 `contextWindow` 的旧日志上仍然工作，只是不画百分比。
- `docs/README.md` 收录这篇任务书；`check-links.cjs` 与 `check-doc-counts.cjs` 通过。
- 交接按 `done / evidence / open / risk` 报告，没跑过的门禁不写成通过。

## 7. 验收记录

### 2026-12-02 本机验收

> 下表是那次交付的门禁快照，不是当前读数。当前计数是 26 crates / 33 docs / 440 relative links / 977 backticked paths；当前首屏是 804280 raw / 246248 gzip。看现状用 [manual/verification.md](../manual/verification.md) 与 `check.ps1`。

| 门禁 | 命令 | 结果 |
| --- | --- | --- |
| Rust 编译与契约 | `$env:CARGO_TARGET_DIR='D:\agent-target'; cargo test --offline -p h-agent-agent` | 52 unit + 44 integration + batch/compact/history/parallel/plan/repeat/summarizer/tool-hooks/untrusted 集成全绿；`the_request_context_row_names_what_went_out` 断言 `contextWindow` 只在配置时出现 |
| Rust 格式 | `cargo fmt --all -- --check` | 通过 |
| 前端类型 | `cd web; npm run typecheck` | 通过 |
| 前端单测 | `cd web; npx vitest run` | 117 个文件、1137 条测试全绿；新增 48 条覆盖左栏任务控件、命令面、审批风险与范围、交付预览、上下文账与 pins |
| 前端构建 | `cd web; npm run build` | 通过（仅有 Monaco 大 chunk 的既有警告） |
| 首屏预算 | `cd web; node scripts/bundle-budget.cjs` | eager 682005 raw / 212946 gzip；cap 2019227 raw / 614400 gzip |
| 文案审计 | `cd web; npm run audit:i18n` | 退出 0；`zhKeys=1065`、`enValues=999`、`missingEn=0`、`unknown=0` |
| 文档 | `node scripts/checks/check-doc-counts.cjs`、`node scripts/checks/check-links.cjs`、`node scripts/checks/check-translations.cjs`、`node scripts/checks/check-protocol.cjs` | 32 篇文档、425 条相对链接、1160 条反引号路径、3 对译文、57 个协议形状全部通过 |
| 真实浏览器 | `node tests/browser/check.mjs --binary D:\agent-target\debug\h-agent.exe` | 16 项全 PASS：cookie、WebSocket 101 子协议、三列外壳、左栏搜索与四个筛选、`Ctrl+K` 命令面开关、真实回合、上下文账、`fs_write` 审批（含范围行）、`present` 交付预览、PR/verify 只读空面板、团队名册 datalist 与派工表单、Provider 真实探测、1440×900 截图、700px 抽屉、窄屏截图 |

浏览器证据：

- 两张浏览器截图（1440 与 700 宽）已随旧审计归档移除。

宽屏截图确认左栏出现搜索框、全部/待批/固定/归档筛选与选择按钮，中栏底部出现
「上下文 —」的账本芯片；这是新代码进入真实 `h-agent web` 二进制的证据，不是只跑了
jsdom。浏览器门禁现在也真实按下 `Ctrl+K` 打开命令面、用 `Escape` 关闭，点击「待批」
筛选并确认选中，以及读取上下文账。本轮又让脚本化 provider 真实调用一次 `present`，
把工作区里的 `gate-note.md` 交给界面；门禁切到「交付」页、点击「预览」，并等
Markdown 正文读到 `Browser Gate Preview` 后才算通过。交付预览的其他格式分支
（文本、JSON、CSV/TSV、HTML、二进制）仍由组件测试覆盖，未在门禁里逐种文件打开。

### 仍未纳入本版

PR/CI、durable queue 的 worker 生命周期、文件级 rewind、skills/MCP 写管理、
行内 diff 评论持久化。理由见 §2.2；它们需要后端协议，不能由前端单独做完。

### 风险

- 首屏预算的可读现状见 [web/README.md](../../web/README.md) 的 2026-12-06 表；本文 §7
  的 682005 / 212946 与旧 700000 观测线都是 2026-12-02 快照，不再用于当前余量判断。
- `request/context.contextWindow` 是操作者声明的窗口，不是供应商能力；上下文卡不按
  模型名推断，缺省时只写「—」。
- 当 `inputTokens` 与缓存桶同时出现时，前端保留原值但不计算 `promptTokens`；这是
  为了避免在 OpenAI 与 Messages 两种语义之间重复计数，宁可少画一个百分比。
- 全量门禁在刚跑完真实浏览器/CDP 探针后立刻重跑时，曾出现 e2e 与 `h-agent-cli` 的
  本地 mock 连接 `os error 10054`，以及一次 daemon job 超时；三次都在单独重跑时通过，
  等套接字回落后全量 `check: ok`。`docs/decisions/16-chat-ui-port.md` §6.9 记过同一类并行抖动；
  再次出现时先空载重跑，不要把它当成 UI 或协议回归。
- 本轮第一次全量门禁的 `eval` 步骤曾在 `h-agent-core` 写 `.d` 依赖文件时报
  `os error 3`（系统找不到指定的路径），单独重跑 `cargo run -q -p h-agent-cli --offline -- eval`
  为 4/4 通过；随后空载重跑全量 `check: ok`。原因未定，暂时按目标目录/磁盘压力处理，
  不作为代码回归。
