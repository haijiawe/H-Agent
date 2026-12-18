# 前端组件目录

入口是 `web/src/App.tsx`；会话页的总装是 `web/src/components/session/SessionView.tsx`。
读完这张图，应该能回答两个问题：**这个目录负责什么**，以及**新文件该放哪**。

一条硬规矩：`web/src/components/` 根下不再放散落的组件文件。新组件先选功能域，再放进对应目录；根目录只保留 `README.md`、`AGENTS.md` 和功能目录。否则三个月后又会回到 81 个文件平铺。

## 目录与文件

```text
components/
├─ session/                      会话页外壳：打开一个会话时看到的东西
│  ├─ SessionView.tsx            总装：把下面这些面板接起来
│  ├─ SessionHeader.tsx          标题、状态、工作台切换、工具入口
│  ├─ TaskBar.tsx                目标/计划/改动/工作区的摘要条
│  ├─ Composer.tsx               输入、附件、slash、发送/停止
│  ├─ StatusBar.tsx              底部状态
│  ├─ SessionDetails.tsx         会话详情
│  ├─ SessionUtilities.tsx       搜索/记忆/定时/目标/队列/维护的抽屉
│  ├─ WorkSurfaceDetails.tsx     工作台上方的证据条
│  ├─ WorkbenchPicker.tsx        工作台选择器
│  ├─ UsagePanel.tsx             成本/用量面板
│  ├─ approvals/                 ApprovalDialog、approvalRisk
│  └─ panels/                    CapabilityPanel、InboxPanel、MaintenancePanel
│
├─ transcript/                   消息流怎么显示
│  ├─ Transcript.tsx             虚拟化转录（旧容器）
│  ├─ TranscriptRow.tsx          一行记录 -> 一个消息/工具/审批 seat
│  ├─ ChatViewHost.tsx           DSH 聊天容器适配
│  ├─ ChatFlow.tsx               按条目渲染
│  ├─ ChatProcessGroup.tsx       一轮里的工具/事件折叠组
│  ├─ ChatAssistantMessage.tsx
│  ├─ ChatUserMessage.tsx
│  ├─ ChatTurnChange.tsx
│  ├─ ChatTurnTail.tsx
│  ├─ ChatStatsBar.tsx           统计条
│  ├─ ContextLedger.tsx          上下文账
│  ├─ chatSeats.tsx              插槽/文案/共享渲染
│  ├─ ToolCard.tsx               工具调用卡
│  └─ virtual/                   转录专用虚拟滚动：偏移索引、行高测量、锚点恢复
│
├─ goals/                        GoalPanel、GoalPill、PlanPanel、PlanStrip
├─ collaboration/                TeamBoards、SubagentPanel、SubagentWindow
├─ delivery/                     DeliveryPanel、ArtifactPreview、Presents
├─ ui/                           ErrorBanner、Markdown、PackGlyph
├─ command/                      CommandPalette
├─ settings/                     SettingsPage 与各设置分节
├─ frame/                        AppFrame、列宽与外壳
├─ nav/                          Sidebar、NewSessionPage、导航格式
├─ dock/                         右栏停靠：DockPanel、BrowserPanel、DesktopPanel
├─ ide/                          工作台：Workbench、EditorPane、DiffList、终端；monaco-editor-internal.d.ts 是 Monaco 内部入口的类型补丁
├─ manuscript/                   手稿页
└─ vendor/                       上游代码，保留原命名；不要按本地规则改名
```

## 边界

| 目录 | 拥有 | 不放在这里 |
| --- | --- | --- |
| `session/` | 会话页的壳、输入、状态、详情、工具入口 | 消息行怎么画、团队业务逻辑 |
| `session/approvals/` | 审批弹窗与风险摘要 | 审批的后端策略 |
| `session/panels/` | 从 `SessionUtilities` 打开的维护类面板 | 会话页常驻布局 |
| `transcript/` | 事件行到消息/工具/审批 seat 的渲染 | 会话页外壳、API 客户端 |
| `goals/` | 目标与计划的可视化 | 计划执行器 |
| `collaboration/` | 团队板、子代理面板/窗口 | `crates/team`、`crates/subagent` 的运行时 |
| `delivery/` | 交付清单、预览、PR/verify 面板 | 文件系统写入 |
| `ui/` | 无业务语义的通用小件 | 只被一个 feature 使用的面板 |
| `command/` | 命令面板与快捷键表 | 路由 |
| `settings/` | 设置页与设置分节 | 运行时会话状态 |
| `frame/`、`nav/`、`dock/`、`ide/`、`manuscript/` | 各自的外壳/工作台/手稿职责 | 会话页的临时面板 |

## 新文件怎么放

1. 只被一个功能域使用：放进那个功能域，测试和 CSS 跟着源文件走。
2. 被两个以上功能域使用，且没有业务语义：放 `ui/`。
3. 有业务语义、又被多个功能域使用：留在拥有它的功能域，用显式文件路径导出；目前没有 barrel `index.ts`，不要为了“看起来像库”加一层。
4. 想在 `components/` 根下新建文件：先停；按上面三条选目录。根目录只保留 `README.md`、`AGENTS.md` 和功能目录。

## 测试、样式、导入

- 测试与源文件同目录：`<Component>.test.tsx`。搬组件时把测试一起搬，`./Component` 这类同目录导入就不用改。
- 自有 CSS 放组件旁，kebab-case；跨组件的全局样式仍在 `web/src/styles/`。
- 导入用相对路径；`web/tsconfig.json` 目前没有 path alias，不要为了少写 `../` 单独加一套别名。
- `web/src/vendor/**` 是上游代码，保留上游命名和结构；本地适配层放在 `transcript/` 等自有目录。
- `web/vite.config.ts` 的 `MODULE_MOCK_TESTS` 写死了 `src/components/ide/EditorPane*.test.tsx`；如果 `ide/` 再搬，记得同步这个路径。
