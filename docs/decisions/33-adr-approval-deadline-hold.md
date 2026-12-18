# 33 审批与提问的 Host 截止时间、倒计时与 hold（ADR）

**状态：已接受（2026-12-19）。**

借鉴对象是 DeepSeek Harness 0.3.0-rc.4 的审批/提问 Host 倒计时：**截止时间归宿主所有**，
界面只显示剩余时间并在人开始操作卡片时取消超时。此前 H-Agent 只有子代理审批写了
`timeoutMs`，主审批与 `ask_user` 的请求不带截止时间；CLI 侧各自用 600 秒本地 poll 截止，
前端 `ApprovalDialog` 不显示倒计时、也没有取消超时的接口。服务端的
`arm_approval_timeout` 只是 `sleep` 后写 deny，无法取消。

## 1. 决定

- **一个截止时间，一个所有者。** Web 审批（`RecordingApprover` 的 Web 分支）、子代理审批
  （`WebChildApprover`）与提问（`WebAsker`）都在 `approval/request` 写入
  `timeoutMs`，默认 30 秒。CLI 不再用本地 `Instant + APPROVAL_TIMEOUT` 抢先超时：它只轮询
  日志等决定，超时由 HTTP 宿主追加 `approval/decision`（`decision: "deny"`、
  `decidedBy: "timeout"`）。这样 hold 只要阻止宿主写决定，CLI 就会继续等，不会在 30 秒时
  被自己的 poll 循环打断。CLI 的 stdin/flag 审批不写 `timeoutMs`，行为不变。
- **hold 复用审批路由，不新增路由、不新增事件。** `POST /api/sessions/{id}/approvals/{approvalId}`
  在原有 `allow`/`deny` 之外接受 `{"decision":"hold"}`：不追加事件、不改变待决状态，只把该
  `(session, approvalId)` 的定时器标志置位；返回 `{"approvalId":…,"held":true}`。已回答
  返回 `409`，不存在返回 `404`，与 allow/deny 相同。
- **hold 与超时在同一把会话锁下竞争。** 定时器线程到期后先拿 session 锁再检查 hold 标志，
  再调用与普通决定共用的 `decide_approval_locked`；hold 也先拿 session 锁再置标志。先到者
  生效：先 hold 则不写决定，先超时则 hold 得到 `409`。hold 早于定时器武装到达时也会在
  `approval_timers` 留下已置位的标志，后续 `arm_approval_timeout` 看到它就不启动线程。
- **前端倒计时与一次 hold。** `ApprovalDialog` 用 `pending.requestedAt + timeoutMs - Date.now()`
  计算剩余秒数（每 250ms 刷新），在拒绝/不回答按钮上显示 `拒绝（Ns）` / `不回答（Ns）`；
  指针移动、键盘或焦点首次进入卡片时调用一次 `onHold(approvalId)`（经 `AgentApi.holdApproval?`
  → `sessionStore.holdApproval` → `SessionView` / Morrow 壳）。调用失败不弹错，卡片继续
  走原超时；`holdApproval` 在 `AgentApi` 上是可选方法，既有测试 fake 不需要补方法。
- **不加新配置开关。** 30 秒是 Web 审批/提问的产品默认值，沿用现有 `APPROVAL_TIMEOUT`
  常量名；需要更长等待的用户在卡片上移动/点击即可 hold，不需要启动参数。

## 2. 影响面与兼容性

- 契约：`docs/contracts/api.md` 与 `api.zh.md` §4.7 记录 `hold` 的请求/响应与 `409`/`404`；
  `docs/contracts/events-v1.md` 与 `.zh.md` 记录 `timeoutMs` 的 Host 定时语义与 hold 不发事件。
  `ApprovalDecisionRequest`/`ApprovalDecisionResponse` 的结构不变，`protocol.d.ts` 无需重生成；
  `events-v1` 的事件类型计数不变。
- 代码：`crates/server/src/http/server.rs`（`Shared.approval_timers`）、
  `crates/server/src/http/server/writes.rs`（`handle_approval` 的 hold 分支、`hold_approval`、
  可取消的 `arm_approval_timeout`、`decide_approval_locked`）、`crates/cli/src/web/mod.rs`
  与 `approvals.rs`、`crates/cli/src/chat/chat/approvals.rs`、`crates/cli/src/web/runner.rs`、
  `web/src/components/session/approvals/ApprovalDialog.tsx`、`SessionView.tsx`、
  `web/src/state/session/sessionStore.ts`、`web/src/api/core/client.ts`、Morrow 壳两处对话框、
  中英文 i18n（`approval.denyCountdown`、`approval.noAnswerCountdown`）。
- 测试：`writes.rs` 单测覆盖无人回答超时 deny、hold 后过原截止时间仍待决、hold 后仍可回答、
  对未知/已回答请求 hold 报错；CLI 单测覆盖 Web 请求带 `timeoutMs`、普通请求不带该键；
  `ApprovalDialog.test.tsx` 覆盖倒计时、首次交互 hold 且只发一次、提问文案；
  `client.test.ts` 覆盖 hold 的 POST 形状。
- 行为变化：Web 审批/提问超时从 600 秒缩短为 30 秒；超过 30 秒未交互的卡片会被服务器拒绝。
  这是有意对齐 DSH 的默认体验，卡片交互会取消超时。回滚点：`git checkout <改动前的提交> --`
  上述文件与契约/ADR 文档；若只回滚超时值，改 `crates/cli/src/web/mod.rs` 的
  `APPROVAL_TIMEOUT` 即可（服务端不硬编码秒数）。