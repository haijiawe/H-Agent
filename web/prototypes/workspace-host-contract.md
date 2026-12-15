# Workspace Host · v0.1 契约

这个原型的重点不是“再画一套页面”，而是把 `haijiawe` 的前端收敛成一个可停靠的宿主。页面只是宿主的第一份工作区快照。

## 1. 分层

```text
WorkspaceHost
├── PanelRegistry        panel manifest / 组件映射
├── LayoutStore          dock → panel[] + sizes + active
├── DockController       拖 tab、分屏、resize、开/关
├── PresetStore          Mission / Focus / Inspect / Debug
├── CommandBus           打开面板、切换预设、复制布局、审批
└── RuntimeBridge        session / step / approval / artifact 事件
```

左栏会话与中列对话是固定轨道；右栏/底栏的面板都是注册项，不是宿主 DOM 的一部分。当前注册 18 个：

| Panel | 默认 dock | 用途 |
| --- | --- | --- |
| `files` | right | 文件工作台：文件树、编辑器、本轮改动 |
| `plan` | right | 任务计划：步骤、状态、进度 |
| `details` | right | 会话详情：工具 / 子代理 / 交付 / 成本 / 团队 |
| `git` | right | 改动文件、diff |
| `projects` | right | 项目文件树 |
| `search` | right | 全仓搜索 |
| `presents` | right | 交付清单 |
| `todos` | right | 待办 |
| `progress` | right | 进度与指标 |
| `checkpoints` | right | 检查点 |
| `memory` | right | 记忆 |
| `schedules` | right | 定时任务 |
| `boards` | right | 团队工作板 |
| `skills` | right | 技能 |
| `goal` | right | 目标 |
| `find` | right | 查找 |
| `superagent` | right | 孙代理 |
| `terminal` | bottom | 命令、测试、构建 |

`terminal` 默认在底栏，其余默认在右栏。固定轨道不参与布局 JSON；这是 v1 的边界，也是中央视口不被拖走的前提。

## 2. Panel manifest

下一版 React 里，面板只声明契约，不直接操作宿主 DOM：

```json
{
  "id": "files",
  "title": "文件",
  "icon": "file",
  "defaultDock": "right",
  "singleton": true,
  "minSize": { "width": 320, "height": 240 },
  "requiredCapabilities": ["fs.read"],
  "component": "FilesPanel"
}
```

宿主只负责：放在哪个 dock、当前是否 active、宽度/高度、是否允许关闭、能力不足时显示什么空态。

## 3. 布局 JSON

`Mission` 只是下面这份 JSON 的一个 preset：

```json
{
  "version": 1,
  "preset": "mission",
  "sizes": { "left": 248, "right": 420, "bottom": 190 },
  "right": ["git", "projects", "presents"],
  "bottom": ["terminal"],
  "activeRight": "git",
  "activeBottom": "terminal",
  "rightOpen": true,
  "bottomOpen": true
}
```

当前实现把这个状态存在 `localStorage["haijiawe.morrow.host.v1"]`，拖 tab、关闭、resize、切 preset 都会写入。顶栏「面板 → 复制布局 JSON」可以导出，格式与上面的对象一致。

## 4. 原型里的 Host API

在浏览器控制台可以直接驱动宿主，方便 agent 自己调整工作区：

```js
workspaceHost.getState()
workspaceHost.panels()
workspaceHost.applyPreset('inspect')
workspaceHost.openPanel('terminal', 'bottom')
workspaceHost.closePanel('terminal')
workspaceHost.movePanel('git', 'bottom')
workspaceHost.setSizes({ right: 460, bottom: 210 })
workspaceHost.reset()
```

这组 API 是未来 CommandBus 的最小形态。agent 应该调用命令，而不是直接改 `document.querySelector('.dock-right')`。

React 宿主已经把同一组命令挂到 `window.workspaceHost`：`getState()`、`panels()`、`applyPreset()`、`openPanel(id, dock?)`、`closePanel()`、`movePanel()`、`setSizes()`、`reset()`。命令只调用 `morrowHostLayout.ts` 的纯函数，不修改宿主 DOM；以后换 command bus 时方法名可以原样保留。

## 5. Agent 自我扩展的边界

```text
propose manifest / preset
  → 沙箱预览
  → 契约测试（dock 合法、singleton、minSize、能力存在）
  → 用户确认
  → apply
  → 保留上一版，可回滚
```

v0.1 只允许：
- 新增/修改 panel manifest；
- 新增/修改 workspace preset；
- 通过 `movePanel` / `openPanel` / `applyPreset` 改布局；
- 通过 `localStorage` 持久化。

不允许 agent 直接改宿主 shell 的 DOM、dock 控制器或事件总线。这样换架构时，业务面板不需要重写。

## 6. React / Rust 落点

- React：`WorkspaceHost`、`Dock`、`DockTabs`、`Splitter`、`PanelOutlet`、`PresetMenu`。
- Zustand/Reducer：`layout`、`active`、`sizes`、`preset`；拖拽和 resize 只发 action。
- Rust：保持 headless，发 `session` / `step` / `approval` / `artifact` 事件；前端只订阅，不把布局逻辑写进 runtime。
- 真实接入时，把 `panelEls` 换成 `PanelRegistry` 的 React 组件；`window.workspaceHost` 保留为调试和 agent 命令入口。

## 7. React 落点（当前实现）

单文件原型已经落到真实前端，入口是 `#/host`，不再只是 `web/prototypes` 下的对照页：

| 文件 | 职责 |
| --- | --- |
| `web/src/morrow/shell/morrowHostLayout.ts` | 纯状态机：dock → panel[]、active、sizes、preset、localStorage 归一化；不 import React/DOM |
| `web/src/morrow/shell/MorrowHostShell.tsx` | 宿主 chrome：固定左栏/中列，右栏/底栏 tab、拖拽、resize、预设、面板菜单、窄屏 sheet |
| `web/src/morrow/shell/MorrowHostPage.tsx` | `#/host` 数据入口：真实会话走 `useHModel`；`#/host` 无参数时自动找最近一条有回合的会话 |
| `web/src/morrow/shell/morrow-host.css` | 宿主布局与停靠外观；面板内容仍由原组件负责 |
| `web/src/App.tsx` | 新的 `HostRoute`；懒加载，首屏不付宿主字节 |

当前 React 版的边界：

- 左栏 `MorrowSidebar` 与中列 `MorrowConversation` 是固定轨道；右栏/底栏是可停靠区。
- 面板注册表目前是 `HOST_PANELS` 常量，18 个面板；`terminal` 默认底栏，其余默认右栏。
- 布局 key 是 `haijiawe.morrow.host.v1`；`v` 不匹配或面板 id 不认识时回退 Mission，不渲染空标签。
- 拖拽时会出现右/底两个边缘投放区，所以空 dock 也能接收 tab；这补上了单文件原型的一个缺口。
- `#/host` 默认找真实会话；`#/host?s=<demo-id>` 才是 demo。`#/s/<id>` 现在也由路由层直接交给宿主，带当前会话；`#/classic/<id>` 保留旧壳作为回退。
- 命令面板（Ctrl+K）新增「打开工作台宿主」，不用记 URL；`#/host` 无参数会自动跳到最近一条有回合的真实会话。
- 会话头新增「▦ 工作台」入口：从 `#/classic/<id>` 旧壳进入时保留当前会话，生成 `#/host?source=haijiawe&session=<id>`，不再跳到“最近一条”；默认会话链接已经是 `#/s/<id>` → 宿主。
- 宿主命令面挂在 `window.workspaceHost`，包含 `getState`、`panels`、`applyPreset`、`openPanel`、`closePanel`、`movePanel`、`setSizes`、`reset`。命令只走 `morrowHostLayout.ts` 的纯函数，不直接改 DOM。
- 面板菜单底部固定显示「控制台命令：workspaceHost」和「复制布局 JSON」；复制失败不会假装成功。
- 审批已接进宿主：`LiveModel` 暴露 `pendingApproval` / `decide`，宿主直接渲染原有 `ApprovalDialog`；`MorrowHostShell` 的审批 props 是可选的，demo 不传也能独立渲染。
- 失败回合已接进宿主：`LiveModel` 暴露 `failedTurn` / `retryLastTurn`，`MorrowHostPage` 持有 `dismissed` 与执行中的 busy 状态，宿主复用 `RetryTurnBanner`。继续、重试、放弃三个动作与 `SessionView` 是同一份标记、同一套语义；发送/重试失败另走 `actionError` 横幅。
- 文件 / 计划 / 详情已搬进宿主：`files` 复用 `Workbench`（懒加载 Monaco 与文件树），`plan` 复用 `PlanPanel`，`details` 用 `SessionDetails` 的五个分面 + 只读 GET；宿主没有 `SessionView` 的 portal 依赖，也不复制它的 store。
- 输入区已接附件与计划位：`MorrowComposer` 在拿到 `onSendRich` 时显示附件与「计划」开关，发送走同一条 `SessionStore.sendMessage(text, attachments, plan)`；预览仍只送文本。
- 默认会话路由已切到宿主：侧栏、命令面板、新建会话后的 `#/s/<id>` 都由 `parseRoute` 映射到 `MorrowHostPage`；`#/classic/<id>` 保留旧 `AppFrame`/`SessionView` 作为回退和逐项迁移对照。从宿主打开设置是宿主内部弹层（不切 `#/settings`），底下的会话保持挂载，关掉后回原对话。设置弹层外层带 `.morrow-root.mo-settings-theme`，这层用 `display:contents` 只传递 Morrow token，不生成 fixed 全屏盒；`settings-morrow.css` 把 `settings.css` 的旧语义变量映射到 Morrow token，并覆盖旧 console 皮肤的奶油色导航选中态；`#/settings` 与宿主内弹层共用这份皮肤。
- 主题偏好从 `light | dark | system` 扩为再加一个固定 `anime`（二次元）：`ThemePreference`/`ResolvedTheme`/`THEME_PREFERENCES`/`isThemePreference`/`resolve` 同步扩展，`anime` 不跟系统亮暗走。全局 token 在 `styles/base/tokens.css` 的 `html[data-theme='anime']`，Morrow 宿主在 `morrow/shell/morrow-tokens.css` 的 `html[data-theme='anime'] .morrow-root`；设置页的外观主题行直接多一个「二次元」选项，选中后宿主、设置和旧壳一起换色。视觉上以 `assets/star-sea-night.jpg` 这张星海插画为底，旧壳 `.frame` / 宿主中列 / 设置遮罩各自叠深色罩保证正文对比；宿主右栏只有「计划为空」时才用 `.is-plan-empty` 显示网点与 `star-sea-girl.png` 少女剪影，避免盖住真实计划内容。动效只用装饰伪元素：插画慢速漂移、星空呼吸、网点/速度线滚动、剪影轻摆和二次元主题钮的光环脉冲；`prefers-reduced-motion: reduce` 下统一停掉，不碰文字和布局。

## 8. 扩一个面板要改哪里

宿主把“布局”和“面板内容”分开，新增面板不需要改 dock 控制器：

1. `morrowHostLayout.ts` 的 `HostPanelId` 与 `HOST_PANELS` 加 id、标题 key、glyph、默认 dock；
2. `MorrowHostShell.tsx` 的 panel outlet 里加一个分支，渲染真实组件；
3. 数据从 `MorrowHostPage` 的 model 传进来，面板组件不自己发布局命令；
4. 在 `morrowHostLayout.test.ts` 加布局用例，在宿主测试里加“打开/关闭/持久化”断言；
5. 如果是新 preset，改 `HOST_PRESETS` 与 `HOST_PRESET_ORDER`，不要复制一份 dock 状态。

改完后面板自动出现在菜单里，`workspaceHost.panels()` 也会多一项；不需要动 `MorrowHostShell` 的拖拽、resize 或菜单 DOM。

## 9. 本版明确不做

- 浮动窗口、任意分割树、跨窗口拖拽；
- 第三方插件运行时加载；
- 真正的多用户布局同步；
- 390px 下的完整 dock 编辑（窄屏是单栏 + bottom sheet，不是缩小版桌面）。

先把这四条挡住，宿主才稳定；否则“可拖动”会迅速变成不可测试的窗口管理器。
