# 18 —— Morrow 壳移植执行单

**状态：** 部分执行（2026-12-07）：`#/morrow` 预览壳已接（85 个文件；真实会话已接、画布仍为空态）；生产 `AppFrame` 未替换。
**早期状态（保留作记录）：** 可开工，尚未改业务代码。
**执行对象：** HAIJIWE 的 `web/` 前端，不碰 Rust crate、Tauri 宿主和事件协议
**源码基线：** `youyuwangzi0001/Morrow@1cc508d`（`release: Morrow v0.2.0`，MIT）
**本地参考树：** `E:\GitHub\Morrow-src`，68 个文件，约 5.28 MB（含 renderer 源码、品牌图与 LICENSE）
**视觉规格：** 见 `docs/17-morrow-shell-port.md`；本单只定义顺序、文件、命令和验收

## 任务卡

```text
goal:       web 里出现一个可运行的 #/morrow 预览壳：
            标题栏 44、左栏 240/264、中列 800、右画布 360/420，
            视觉接近 Morrow，数据仍来自 HAIJIWE。
scope:      web/src/morrow/**、web/src/App.tsx、web/src/main.tsx、
            web/package.json（只加字体）；不改 crates/**、apps/desktop/**。
accept:     npm run typecheck、npm test、npm run build 通过；
            cargo build -p haijiawe-cli 通过；
            http://127.0.0.1:9400/#/morrow 可打开；
            1280×800 与 2560×1440 无横向滚动，关键尺寸符合 §8。
unknowns:   1866×993 参考截图仍未回迁；字体依赖需要批准；
            Composer 是否值得抽 hook；最终是否替换生产 AppFrame。
```

## 0. 一句话方案

只搬“看得见的壳”：设计 token、几何、CSS、纯展示 React 组件。**不搬** Morrow 的 Electron 主进程、`window.morrow` IPC、Zustand store、`pdfjs-dist` 和 Office 预览。

先做 `#/morrow` 静态预览，用 `demo.ts` 跑出参考图的状态；预览验收通过后，再写 `haijiaweAdapter.ts` 接真实会话。生产壳替换是另一个决定，不在本单默认范围。

## 1. 输入基线

### 1.1 源码事实

| 文件 | 实测行数 | 用途 | 本次怎么用 |
| --- | ---: | --- | --- |
| `src/renderer/styles.css` | 1045 | 全局 token、字体、app 布局、滚动条 | 只取 token 与基础规则，改到 `.morrow-root` 下 |
| `src/renderer/components.tsx` | 2380 | Button、IconButton、Modal、Markdown、CodeBlock、ResizeHandle | 只取本波用到的基元，改 props |
| `src/renderer/components.css` | 1725 | 上者的样式，含 `.resize-handle` 一节 | 用到的选择器加 `.morrow-root` 前缀 |
| `src/renderer/features/shell.tsx` | 1044 | TitleBar、Sidebar、Toasts、Welcome | 取 TitleBar/Sidebar 的 JSX 与 class，去 store/IPC |
| `src/renderer/features/chat.tsx` | 1642 | 对话流、消息、工具组、计划条 | 取展示结构与状态色，去 store |
| `src/renderer/features/composer.tsx` | 2024 | 输入区、附件、slash、发送/停止 | 只取外壳；状态逻辑复用 HAIJIWE |
| `src/renderer/features/artifacts.tsx` | 4236 | 右画布、文档页、PDF、版本历史 | 第一版只取画布头与文档页壳 |
| `src/renderer/store.ts` | 2887 | Zustand store、IPC 调用 | **完全不搬** |

样式分片（同在 `src/renderer/`，与上面那批 .tsx 并列，不是子目录）：
`shell.css 1469 / chat.css 1441 / composer.css 1030 / artifacts.css 2648`。

**勘误（2026-11-26 逐文件重新统计）：** 本表早先填的是 `934 / 2237 / 972 / 1549 / 1932 / 4017 / 2726`，
那是更早一版的数字；下面那段"上一版文档记的是…旧值作废"当时也写反了顺序。以本表为准，
判据是上面这组行数，逐文件用 `Get-Content <file>).Count` 数出来的。

### 1.2 当前 HAIJIWE 基线

- React 19.3.1、Vite 8.3.8、TypeScript 7.0.2；无 UI 框架、无 CSS 框架。
- `web/src/App.tsx` 已有 `#/new`、`#/s/<id>`、`#/settings` 三条路由和 `AppFrame` 三栏。
- `web/src/components/session/SessionView.tsx` 已持有 `SessionStore`、`Transcript`、`Composer`、审批和右栏。
- `web/src/components/session/Composer.tsx` 已有发送、steer、停止、附件、slash、计划模式；`Composer.test.tsx` 28 KB。
- 2026-11-25 实测 `npm run typecheck` 通过（无输出，退出码 0）。

### 1.3 已知缺口

- 参考截图 `1866×993` 不在本机；没有它，只能做“源码近似版”，不能声称 1:1。
- 当前 `haijiawe web` 使用 `--model local-dev` 占位；界面能开不等于真实 agent 可对话。

  **2026-11-26 端到端实测（不是推断）：** 用真实 token 建了一个会话
  `s_w6e8c99vze8x2vxjp5vp7vxrjr`（workspace `E:\haijiawe-target\e2e-workspace`），发出一条消息，
  事件日志完整落了 13 条：

  ```
  1 session/start   2 turn/start   3 user/message   4 session/system
  5 step/start      6 request/header  7 request/context  8 llm/call
  9 assistant/attempt  10 error   11 assistant/message  12 step/end  13 turn/end
  ```

  seq 9 的原文是 `llm openai: transport: 由于连接方在一段时间后没有正确答复或连接的主机没有反应，
  连接尝试失败。 (os error 10060)`，seq 10 的 `error`、seq 11 的 `assistant/message
  {stopReason: "error", text: ""}`、seq 13 的 `turn/end {reason: "error"}` 依次跟着。

  所以：**发送链路、幂等键、事件投影、错误进日志都是真的通的**；挡住的只是
  `api.openai.com` 不可达（这台机器没有 `OPENAI_API_KEY`，也没有 `config.json`）。
  浏览器侧对着这个真实会话开 `#/morrow?source=haijiawe&session=...` 的实测：
  用户气泡渲染出来了（"你好，这是一条端到端验证消息。"）、标题栏取到了 workspace 与标题、
  状态显示"已连接"、assistant 与工具组为空（因为模型没有回答）、画布是
  "HTML 预览尚未接入"空态、画布 360px、无横向滚动。

  **这一步当场抓到一个真缺陷并修掉：** 左栏当时写着"还没有会话"，而服务端明明有 5 个——
  `useHaijiaweModel` 把 `sessions` 硬编码成了 `[]`，把"没接"渲染成了"没有"。现在它调
  `api.listSessions()` 并按 workspace 分组；分组标签取 workspace 的最后一段目录名
  （`workspaceLabel`，Windows 的 `\\?\` 扩展长度前缀要剥掉，否则左栏一行变三行）。
  修后实测：`haijiawe-master` 组 4 条、`e2e-workspace` 组 1 条且高亮为当前会话。
- 当前项目没有 `.git`，`node scripts/check-links.cjs` 无法运行；这不是文档链接错误。

## 2. 不能越过的线

1. 不新增 Zustand、Electron、`pdfjs-dist`、Office 预览依赖。
2. 不把 `features/*.tsx` 整文件复制进 HAIJIWE；只抽展示结构与 class。
3. 不全局改 HAIJIWE 的 `:root`；Morrow token 只作用于 `.morrow-root`。
4. 不复制 Morrow 的 `store.ts`；HAIJIWE 的 `SessionStore` 仍然是唯一会话状态来源。
5. 不用 demo 数据冒充真实会话；demo 只存在于 `web/src/morrow/shared/demo.ts`。
6. 不在预览验收前替换生产 `AppFrame`。
7. 不为了让检查通过去改 `tests/conformance/**`。
8. 未接通的 PDF、Office、附件按钮显示明确空态或直接不显示，不做“点了没反应”的按钮。

## 3. 目标文件树

下面这棵树是**写单时定的计划**，保持原样作记录——它列的是当时打算做的，不是磁盘。磁盘现状在本节末的「磁盘现状」一段。

```text
web/src/morrow/
  MorrowPreviewPage.tsx      # #/morrow 入口；demo / haijiawe 两路数据
  MorrowShell.tsx            # 三栏 grid + 标题栏 + 画布轨道
  MorrowTitlebar.tsx         # 44px；工作区、标题、状态、画布开关
  MorrowSidebar.tsx          # 240/264；新建、搜索、分组、会话行、设置
  MorrowConversation.tsx     # 滚动容器 + 消息列表 + 空态
  MorrowMessage.tsx          # User / Assistant / Thinking / ExecGroup / PlanBar
  MorrowComposer.tsx         # 受控外壳；发送/停止由 adapter 注入
  MorrowCanvas.tsx           # 54px 画布头 + 文档页壳
  MorrowPrimitives.tsx       # Button、IconButton、StatusDot、KeyCap
  types.ts                   # MorrowShellModel / MorrowMessage / Canvas
  demo.ts                    # 与参考图同构的静态 fixture
  haijiaweAdapter.ts           # SessionStore rows -> MorrowShellModel
  morrow-tokens.css          # token、字体、glow/vignette/grain
  morrow-shell.css           # 三栏、标题栏、左栏
  morrow-chat.css            # 对话流、消息、工具组、计划条
  morrow-composer.css        # 输入区
  morrow-canvas.css          # 右画布、文档页
  morrow-primitives.css      # Button/IconButton/焦点环
  morrow.css                 # 只做 @import 汇总
```

### 磁盘现状（据 `web/src/morrow/` 实际列目录）

```text
web/src/morrow/            # 原 85 个文件中 84 个移入 7 个功能目录；LICENSE 留根；另有 README/AGENTS
  shell/                   # 入口与三栏壳：PreviewPage、Shell、Sidebar、Titlebar、
                           # ShellRightRail、ResizeHandle、canvasWidth、Find、Palette
                           # morrow.css / shell / tokens / primitives / find
  shared/                  # types、icons、inline、fonts、demo、haijiaweAdapter
  conversation/            # MorrowConversation、MorrowComposer + chat/composer CSS
  workspace/               # Projects、FileTree、Git、Terminal、Search、Checkpoints、
                           # Canvas、DocPage + 各自 CSS
  work/                    # Goal、Todos、Progress、Boards、SuperAgent、Skills、
                           # Connectors + 各自 CSS
  memory/                  # MorrowMemory、MorrowSchedules + memory CSS
  delivery/                # MorrowPresents
  LICENSE                  # Morrow 的 MIT 文本
  # 测试随源文件分布在上面的 7 个目录，不再堆在根下
```

修改的现有文件只有四个：

- `web/src/App.tsx`：增加 `#/morrow` 路由分支；不改 `#/s/<id>` 与 `#/settings` 行为。
- `web/src/main.tsx`：在 `styles.css`、`studio.css` 之后引入 `morrow.css`，避免被全局样式覆盖。
- `web/package.json`：只加字体依赖（见 §10 的决定 B）。
- `docs/README.md`：登记第 18 篇。

**现状：** `web/src/App.tsx` 的 `#/morrow` 是懒加载分支，`web/package.json` 的 dependencies 只多了四个字体包，`docs/README.md` 第 35 行登记了本篇。样式入口后来改由 `web/src/morrow/shell/MorrowPreviewPage.tsx` 和生产壳的 `SessionUtilities.tsx` 引入，`web/src/main.tsx` 不再引 `morrow.css`。但「只有四个」这个说法已经不成立：后来还整文件新增了 `web/src/state/composer/composerDraft.ts`（§5 Wave 4 的 hook）、`web/src/state/session/sessionStatus.ts`（Wave 6 的四个状态词）、`web/src/api/delivery/schedules.ts`（§5 Wave 5 补的只读路由）与 `web/src/i18n.en.ts`（§7 拆出来的英文 chunk），并把 `web/src/components/session/Composer.tsx` 改成调用那个 hook。`web/src/morrow/` 已在 2026-12-07 按 7 个功能目录重排。

`web/src/vendor/` 不动；`web/src/morrow/` 才是这次移植的产物。

## 4. 源码到目标的对应

| Morrow 源码 | 目标文件 | 保留 | 丢掉/改写 |
| --- | --- | --- | --- |
| `styles.css` 的 `:root` token 块 | `morrow-tokens.css` | 颜色、字号、字重、圆角、阴影、glow/vignette/grain | `html/body/#root` 全局规则；改为 `.morrow-root` |
| `features/shell.tsx` 的 `Sidebar` | `MorrowSidebar.tsx` | 新建/临时/搜索/项目/定时行、分组、会话行、页脚、class 名 | `useAppStore`、删除确认、文件树、`window.morrow` |
| `features/shell.tsx` 的 `TitleBar` | `MorrowTitlebar.tsx` | 左/中/右三段、44px、状态点、画布开关 | `WindowControls`、`Studio`、`useShortcutLabel` 的 store |
| `features/chat.tsx` | `MorrowConversation.tsx`、`MorrowMessage.tsx` | 用户气泡、assistant 文本、思考行、工具组、计划条、滚动贴底 | `useAppStore`、消息发送（模型选择移到 composer） |
| `features/composer.tsx` | `MorrowComposer.tsx` | 输入卡、工具条、发送三态、焦点环、真实模型选择 | 53 处 store、4 处 IPC、附件实现 |
| `features/artifacts.tsx` | `MorrowCanvas.tsx` | 54px 画布头、标签、文档页、空态 | `pdfjs-dist`、Office、版本历史、7 处 IPC |
| `components.tsx` | `morrow-primitives.css` | Button、IconButton、StatusDot、KeyCap 的样式 | Modal/Markdown/CodeBlock 等本波用不到的；原计划建的 `MorrowPrimitives.tsx` 没有建，图标改放 `icons.tsx` |

### 后来新增、原始对应表里没有的文件

`MorrowResizeHandle.tsx` 与 `canvasWidth.ts` 还有 Morrow 对应：前者据 §5 Wave 5 记的出处搬自 `components.tsx` 的 ResizeHandle（本次没有回查 Morrow 源码），后者搬自 `store.ts:345-362` 的四个宽度常量与两个钳位函数（写在 `web/src/morrow/shell/canvasWidth.ts` 的文件头）。

剩下五个没有对应源码，是接 HAIJIWE 真实路由长出来的：`MorrowBoards.tsx`（`GET /api/collaboration/teams.ts`）、`MorrowPresents.tsx`（`GET /api/delivery/presents.ts`）、`MorrowSchedules.tsx`（`GET /api/delivery/schedules.ts`）、`MorrowPalette.tsx`（命令面板，数据来源本文未核实）、`icons.tsx`（图标，来源本文未核实）。

还有两类是原表里没有的：`MorrowConversation.tsx` 一个文件承担了原计划的 `MorrowConversation.tsx` 与 `MorrowMessage.tsx` 两份活；原计划的 `MorrowPrimitives.tsx` 没有建，基元只剩 `morrow-primitives.css` 里那批样式规则。
| `demo.ts`（新写） | `demo.ts` | 参考图同构：左栏 240、右画布 360、计划 5/5 | 任何假后端调用 |

### CSS 的拷贝规则

不直接 `import` Morrow 的整份 CSS。它包含 `html`、`body`、`#root`、`*`、`::selection` 等全局选择器，直接进 HAIJIWE 会污染登录页、设置页和亮色主题。

第一批只搬被组件用到的选择器，统一加 `.morrow-root` 前缀：

```css
/* 原：.sidebar { ... } */
.morrow-root .sidebar { ... }

/* 原：.app { ... } */
.morrow-root .app { ... }
```

`.app` 与 HAIJIWE 现有 class 重名，必须前缀；`.titlebar`、`.sidebar`、`.composer-shell` 等同理。选择器清单以 `shell.css`、`chat.css`、`composer.css`、`artifacts.css` 中实际被 JSX 引用的 class 为准，不整文件照搬。

## 5. 实施波次

写单时的七个波次，现在的状态按磁盘记（判据是文件在不在、谁 import 谁，不是记忆）：

| 波次 | 现状 | 判据 |
| --- | --- | --- |
| 0 固源与基线 | 部分 | `web/src/morrow/LICENSE` 在；派生文件头确有 `Derived from youyuwangzi0001/Morrow@1cc508d (MIT)`；基线输出与 `E:\GitHub\Morrow-src` 的可读性本次未核实 |
| 1 Token、壳、路由 | 已做 | `MorrowShell.tsx`、`demo.ts`、`types.ts`、`morrow-tokens.css` 在；`web/src/App.tsx` 有 `#/morrow` 分支；`web/src/main.tsx` 引入 `morrow.css` |
| 2 标题栏 + 左栏 | 已做 | `MorrowTitlebar.tsx`、`MorrowSidebar.tsx` 与各自测试在；「分组只有项目/临时」被按 workspace 分组取代，见 §1.3 |
| 3 对话流 | 已做 | 五种消息都在 `MorrowConversation.tsx` 里；`MorrowMessage` 已长到七支（多 `error`、`turn`） |
| 4 Composer | 已做 | `web/src/state/composer/composerDraft.ts` 的 `useComposerDraft` 由 `web/src/components/session/Composer.tsx` 与 `web/src/morrow/conversation/MorrowComposer.tsx` 共用 |
| 5 右画布 | 已做 | `MorrowCanvas.tsx` + `MorrowResizeHandle.tsx` + `canvasWidth.ts`；真机读数见本节 Wave 5 |
| 6 接真实 HAIJIWE | 已做（画布那一路仍是空态） | `haijiaweAdapter.ts` 与 `useHaijiaweModel` 在；状态词抽到 `web/src/state/session/sessionStatus.ts` 共用 |
| 7 替换生产壳 | 不做 | 见 §10 D |

### Wave 0 —— 固源与基线（0.5 天）

做什么：

1. 把源码基线写死为 `1cc508d`；在 `web/src/morrow/LICENSE` 放 Morrow 的 MIT 文本（`Copyright (c) 2026 Morrow Studio`）。
2. 在每个派生 CSS/TSX 文件头写一行来源：`Derived from youyuwangzi0001/Morrow@1cc508d (MIT)`。
3. 记录当前 `npm run typecheck` 与 `npm run build` 的基线输出。
4. 不写任何界面代码。

完成条件：

- `E:\GitHub\Morrow-src` 可读，关键文件行数与 §1.1 一致。
- `web/` 基线 `npm run typecheck` 退出码 0。
- `docs/18` 与 `docs/17` 的源码路径、行数、许可证没有互相矛盾。

### Wave 1 —— Token、壳、路由（1 天）

做什么：

1. 新建 `morrow-tokens.css`：从 `styles.css` 的 `:root` 块取 token，作用域改为 `.morrow-root`。
2. 新建 `MorrowShell.tsx`：三栏 grid、标题栏占位、左栏占位、中列、右画布轨道。
3. 新建 `demo.ts`、`types.ts`；demo 先给一条用户消息、一条 assistant 文本、一个工具组、一个 5/5 计划条、一篇文档页。
4. `App.tsx` 的 `parseRoute` 增加 `#/morrow`；`AppRoute` 增加 `morrow` 分支；预览页不依赖 token 和后端。
5. `main.tsx` 最后引入 `morrow.css`。

完成条件：

- `npm run typecheck` 通过。
- `npm run dev` 后打开 `#/morrow`，三栏可见，无横向滚动。
- 1280×800 下中列不被压到 600px 以下；2560×1440 下中列不超过 800px。

### Wave 2 —— 标题栏 + 左栏（1 天）

做什么：

1. `MorrowTitlebar`：44px；左侧工作区名/会话标题，中间标题，右侧模型、状态点、右画布开关。
2. `MorrowSidebar`：新建按钮 34px、搜索 32px、项目/定时行 30px、会话行 30px、页脚设置行 30px。
3. 分组先做“项目 / 临时”两组；置顶、归档、文件树留到接真实数据时再加。
4. 设置按钮调用 `App.tsx` 传下来的 `onOpenSettings`，复用现有 `SettingsPage` overlay，不新写设置页。
5. 所有文案从 `demo.ts` 来；不在组件里写死“Morrow”。

完成条件：

- 左栏 240px 和 280px 两档都不截断。
- 点击设置能打开现有 `SettingsPage`；关闭后回到 `#/morrow`。
- 标题栏右侧不出现 Morrow 的最小化/关闭按钮。

### Wave 3 —— 对话流（1.5 天）

做什么：

1. `MorrowMessage` 五型：`user`、`assistant`、`thinking`、`exec`、`plan`。
2. 只有用户消息是气泡：`max-width: 78%`、`--user-bubble`、radius 7、padding `10px 16px 11px`。
3. assistant 不做气泡、不做头像；正文直接落在对话流上。
4. 工具组收起 32px，展开后左侧 1px 竖线；running 金色脉冲、done `--patina`、error `--rust`。
5. 计划条 34px、与输入区同宽；demo 文案“计划完成 5/5”。
6. 自动贴底；用户向上滚动后不强行拽回。

完成条件：

- demo 的 9 步内容能完整复现：用户气泡、assistant 文本、思考行、工具组、计划条。
- 长文本不撑破 800px 列；工具组展开/收起不改变中列宽度。
- `npm test -- Transcript` 与 `npm test -- SessionView` 仍通过（现有行为不受影响）。

### Wave 4 —— Composer（2 天，含一次小重构）

做什么：

1. 先从 `Composer.tsx` 抽出 `useComposerDraft`：草稿、附件、slash、计划模式、发送/停止的纯状态与回调，不包含 DOM。
2. `Composer.tsx` 改为调用这个 hook，再渲染现有 HAIJIWE 外观；行为保持不变。
3. `MorrowComposer.tsx` 只做受控外壳：`value`、`onChange`、`onSend`、`onStop`、`disabled`、`running`。
4. 发送按钮三态：空输入 disabled、有内容金色渐变、运行中 rust 停止。
5. 附件入口第一版隐藏；不做一个点了没反应的按钮。

为什么不在 Morrow 壳里重写一套：Morrow 的 composer 有 53 处 store、4 处 IPC；照搬会把发送、附件、slash 的语义写两遍，之后必然分叉。

完成条件：

- `Composer.test.tsx` 与 `Composer.ask.test.tsx` **不改测试**仍通过。
- `#/morrow` 里回车发送、Shift+Enter 换行、运行中停止的视觉状态正确。
- 空输入按钮确实 disabled，不是只把颜色变暗。

### Wave 5 —— 右画布（1 天）

做什么：

1. `MorrowCanvas`：54px 画布头、标签、文档页壳。
2. 文档页只渲染 demo HTML/文本；不执行第三方 HTML 里的脚本；需要 HTML 时走现有安全策略或 sandbox iframe。
3. 拖拽改宽；双击恢复 420；最小 320、最大 `min(960px, 68vw)`（宽视口实际走 `viewport - sidebar - 560`，见 §8 注）。**已做**：`MorrowResizeHandle`（受控组件，搬自 Morrow `components.tsx::ResizeHandle`）+ `canvasWidth.ts`（`CANVAS_MIN 320 / CANVAS_MAX 960 / CANVAS_CHAT_MIN 560 / CANVAS_DEFAULT 420` 与两个钳位函数，纯函数，好测）；CSS 搬自 `components.css:808-887` 并加 `.morrow-root` 前缀，唯一的例外是 `body.is-resizing-panel` 那条用 `:has(.morrow-root)` 收窄。真机读数：1280×800 与 2560×1440 两档拖 −120px 都是 360→480、双击回 420、读数牌显示 `480px`。
4. 收起时轨道 0px，不画右边线；第一版不做全屏、PDF 翻页、版本历史。
5. PDF/Office 显示明确空态：“尚未接入”，不假装能打开。

完成条件：

- 360px 宽时文档页 padding 22、font-size 14.5、line-height 1.78。
- 画布收起后中列扩展，不出现 0px 宽的边线或 1px 残影。
- ~~1280×800 下画布不把中列压到 600px 以下。~~ **这一条按源码实际行为改正，见下。**

> **2026-11-26 流式那条验收补上了（用一个本机 SSE 端点，不是真模型）。**

§11 原来的要求是「至少一条真实会话完成发送、流式、停止、重连」，而本机
`api.openai.com` 不通（`os error 10060`），所以「流式」一直没有证据。补法：

1. 写一个最小的 OpenAI 兼容 SSE 端点（`stream-stub.mjs`，本机 9411），把一句话切成
   6 个 delta、每 120ms 发一个，最后发 `[DONE]`。
2. HAIJIWE 认 `HAIJIWE_BASE_URL` / `HAIJIWE_API_KEY`（`crates/llm/src/providers/openai.rs:33-34`），
   所以把它指向这个端点，模型名 `local-stream`。
3. 建真实会话、发真实消息，从三个角度看证据：

**服务端日志**（权威）：11 条事件，`assistant/message` 的 `text` 是完整的
`流式链路验证：这一句是分块到达的。`，`durationMs: 866`，`stopReason: end_turn`。

**WebSocket 帧**（advisory）：抓到了 **6 个 `delta` 帧**，与 stub 发的块数一致。

**浏览器 DOM**：文字长度的时间序列是 `0 → 0 → … → 17`，`distinctLens: [0, 17]`，
中途没有中间值。**这一条要诚实说**：delta 确实到了浏览器（帧数对得上），但
React 在那 6 个 delta 之间没有重绘——`setDeltas` 只在 `sessionStore` 的 flush
时把 `machineState.deltas` 一次性写进 accumulator（`sessionStore.ts:494`），
而 flush 的节奏是 `delta_interval`（默认 50ms）与服务端 120ms 一帧叠在一起，
6 帧全在同一个批次里落地，所以看到的是「0 然后 17」。

**结论：流式链路的每一段都通了（SSE → server delta sink → WS delta 帧 → 浏览器
sessionStore），但「逐字增长」这个观感在本机这条 120ms/帧的链路上没有被观察到。**
用真 provider（更慢、更不规则）时是否逐字增长，本机无法验证。

**2026-11-26 新增：`GET /api/delivery/schedules.ts`（本轮改了 `crates/**`，已获批准）。**

`haijiawe-schedule` 这个 crate 一直是完整的（rrule 解析 985 行、registry 313 行、due 计算、
表驱动测试），但 `crates/server` 从来没有暴露过它——所以界面上「定时任务」这一块一直是空的。
本轮补上：

- `crates/server/src/session/schedule_route.rs`（新）：读 `<dataDir>/schedule/tasks.json`，
  每条任务带上 `next_after_ms()` 算出的下一次触发时刻。**目录名是单数 `schedule`**，
  与 `crates/cli/src/goal/schedulecmd.rs:208` 一致——第一版写成复数 `schedules`，
  路由读的是一个永远没人写的目录，空列表看着完全合理。
- `crates/server/src/http/server.rs`：`GET /api/delivery/schedules.ts`，与 `teams`、`presents` 并排。
  **只读，不触发**：一个会开启回合的 GET 是没人要求的调度器。
- `crates/server/src/http/routes.rs`：路由表加一行（`crates/server/tests/routes_table.rs` 会真的去请求它）。
- `crates/server/README.md`：`may_import` 加 `haijiawe-schedule`，否则 `archcheck` 会红。
- 前端：`web/src/api/delivery/schedules.ts`（防御式解析）、`MorrowSchedules.tsx` 面板、
  左栏「定时任务」入口。

真机验证：`haijiawe schedule add` 写一条真实任务 → `GET /api/delivery/schedules.ts` 返回
`nextMs: 1795683600000` → 浏览器面板显示「下一次 2026-11-26 17:00 / 已跑 0 次」。

**2026-11-26 补齐记录（字体 + 标题栏 + CSS 细节状态，两个子代理 + 主线）：**

- **字体已装**：`@fontsource-variable/{manrope,newsreader,noto-serif-sc}` 与 `@fontsource/jetbrains-mono`，
  版本与 Morrow `package.json` 一致。浏览器实测 `document.fonts` 里四族全部 loaded，
  computed font-family 指向新字体。代价：`dist` 5.6 MB → 11.58 MB、exe 26.7 MB → 31.73 MB，
  绝大部分是 Noto Serif SC 的 100 个中文子集（按 unicode-range 切，浏览器只下用到的）。
- **⚠ 局部例外**：`document.fonts.check('20px "Noto Serif SC Variable"')` 返回 **false**，
  因为 check 只匹配已按当前文本加载的子集，而测试串是 ASCII。中文子集由截图与
  computed style 证明生效，不是由这个 API 证明。
- **CSS 细节状态**：hover / focus-visible / transition / disabled / active 一批补齐，
  六片合计 162 规则 / 818 声明 → **186 / 890**。顺手修了一个真 bug：`.resize-handle::after`
  与 `.resize-line` 引用的 `--divider-*`、`--z-overlay` 六个变量在 `.morrow-root` 里根本
  没有定义，**拖拽时的金线一直画不出来**；补上后真机实测 `::after` 宽度 `1px`、
  背景 `rgb(228, 206, 158)`。
- **标题栏**补三处有数据支撑的结构：工作区文件夹图标、无活动会话时的品牌字、
  状态点的 `role="status"` 可读名。窗口控制 / 目标徽记 / 浏览器与终端开关 / 临时对话徽记 /
  创作台入口一律没加，测试钉住它们为 `null`。
- **CSS 当时只有 Morrow 的 15%（186 / 1243 规则），这是刻意的**：剩下那 85% 属于当时未接通的子模块
  （PDF/Office 预览、版本历史、文件树、命令面板、Studio 侧栏、终端），搬进来是死代码。
  想再涨必须先有对应 JSX；后续补面板时 CSS 已继续增加，当前分片数见顶部磁盘清单。

**这条要求写错了，以磁盘源码为准（2026-11-24 实测）。** Morrow 在宽视口下用的是
> `maxCanvasWidthForViewport`（`store.ts:349-353`）：`viewport - sidebar - CANVAS_CHAT_MIN`，
> `CANVAS_CHAT_MIN = 560`，**不是 600**；窄视口（≤1200）走 `min(960, 68vw)`。所以 1280 档的
> 画布上限是 `1280 - 240 - 560 = 480`，中列名义值 560、扣掉边框实测 547。
> **Morrow 自己就不保证 600**，本行原来的 600 是写单时抄错的数字。实现跟源码走，
> 判据是 `web/src/morrow/shell/canvasWidth.test.ts` 里 `maxCanvasWidth(1280, 240) === 480`。
> 如果确实要 600，那是**否决源码行为**的产品决定，要改的是 `CANVAS_CHAT_MIN`，不是这条注释。

### Wave 6 —— 接真实 HAIJIWE（2 天）

做什么：

1. 新建 `haijiaweAdapter.ts`，把 `SessionStore` 的 `rows` 映射为 `MorrowMessage`。
2. 状态语义复用 `SessionView.tsx` 的 `headerStatus`：**已提到 `web/src/state/session/sessionStatus.ts`**，`SessionView` 与 `haijiaweAdapter` 共用同一个 `sessionStatus()`，不复制第二份；判据是 `web/src/state/session/sessionStatus.test.ts` 钉住四个状态词的优先级。
3. 审批仍用现有 `ApprovalDialog`，不塞进 Morrow 消息流。
4. 真实入口用 `#/morrow?source=haijiawe&session=<id>` 或独立预览开关；默认 `#/morrow` 仍是 demo。
5. `demo.ts` 与 `haijiaweAdapter.ts` 必须输出同一个 `MorrowShellModel`，组件不区分数据源。

**画布那一路（`DockStore` → `canvas.open/width/tabs`）只做到「明确的空态」，没有接真实文档。**
原因不是缺代码，是这个状态没有可用的入口：文档页要显示「当前打开的那份文件」，而那个状态属于
`WorkbenchStore`，它由 `components/ide/Workbench.tsx:174` 在组件内部构造，**没有单例也没有全局
入口**（`new WorkbenchStore` 除测试外只有那一处）。预览壳要拿到它，只有两条路：改造
`Workbench` 把这个 store 提出来共用，或者让预览自己再建一个——后者会和右栏各读各的，
出现两份互不一致的「当前文件」。两条都越过「只搬视觉层」的边界，所以本单不做，留作独立单。
判据是 `haijiaweAdapter.ts` 的 `canvasFor()`：它给的是 `{ kind: 'html', title: '画布' }` 空态，
不拿 demo 文档冒充真实内容。

第一版 adapter 只需覆盖：

| HAIJIWE 来源 | Morrow 形状 | 备注 |
| --- | --- | --- |
| `rows` 里的 user 行 | `{ kind: 'user', text }` | 附件先显示文件名 |
| `rows` 里的 assistant 行 | `{ kind: 'assistant', text, streaming }` | 流式按现有 store 版本驱动 |
| `rows` 里的 tool 行 | `{ kind: 'exec', title, status, items }` | 复用现有工具状态语义 |
| `latestPlan` | `{ kind: 'plan', done, total }` | 来自 `todo_write` |
| `pendingApproval` | 不进消息流 | 继续用 `ApprovalDialog` overlay |
| `headerStatus` | `status: connecting/live/resync/ended` | 四个词与现有头一致 |
| `DockStore` | `canvas.open/width/tabs` | 第一版只给 demo document |

完成条件：

- 新建一个真实会话，发一条消息：用户气泡、assistant 文本、工具组、计划条都来自真实事件。
- 发送/停止/审批/错误横幅与现有 `SessionView` 行为一致。
- 刷新后真实路由能恢复 token 和会话；demo 路由不写真实日志。
- `npm run typecheck`、`npm test`、`npm run build` 通过。

### Wave 7 —— 是否替换生产壳（不在本单默认范围）

只有以下条件全满足才讨论替换 `AppFrame`：

- 预览在 1280×800、1440×900、2560×1440 三档通过视觉检查；
- 真实会话、空态、错误态、审批态、设置页都不回退；
- 至少一条真实会话完成发送、流式、停止、重连；
- 保留一个提交周期的回退开关。

## 6. 适配契约

```ts
export interface MorrowShellModel {
  source: 'demo' | 'haijiawe';
  workspace: string;
  version: string;
  sessions: NavSession[];
  activeSessionId: string | null;
  title: string;
  status: 'connecting' | 'live' | 'resync' | 'ended';
  messages: MorrowMessage[];
  plan: { done: number; total: number } | null;
  composer: {
    disabled: boolean;
    running: boolean;
    model: string;
    mode: string;
    permission: string;
  };
  canvas: MorrowCanvasModel | null;
  goal: MorrowGoal | null;
  boards: readonly MorrowBoard[];
  presents: readonly MorrowPresent[];
  schedules: readonly MorrowSchedule[];
}

export type MorrowMessage =
  | { kind: 'user'; id: string; text: string }
  | { kind: 'assistant'; id: string; text: string; streaming?: boolean }
  | { kind: 'thinking'; id: string; text: string; done: boolean }
  | { kind: 'exec'; id: string; title: string; status: 'running' | 'done' | 'error'; items: ExecItem[] }
  | { kind: 'plan'; id: string; done: number; total: number }
  | { kind: 'error'; id: string; message: string; retryable?: boolean }
  | { kind: 'turn'; id: string; turn: number };
```

**这段契约在实现过程中长过几轮，上面是磁盘上的现状（`web/src/morrow/shared/types.ts`）：**

- `source` 是后来加的：demo 与真实路由要能区分，但组件里仍然不许出现 `if (demo)`。
- `plan` 之外又加了 `goal`（`GET /goal`）、`boards`（`GET /api/collaboration/teams.ts`）、
  `presents`（`GET /api/delivery/presents.ts`）、`schedules`（`GET /api/delivery/schedules.ts`）四块，都是**真实路由**，不是 demo 内容。
- `MorrowMessage` 加了两支：`error`（日志里有 error 行，界面少一条就是比日志乐观）
  与 `turn`（轮次分隔，只画 `turn/start`，不画 `turn/end`）。

三条规则：

1. `MorrowShell` 只决定布局，不直接读 HAIJIWE store。
2. `demo.ts` 与 `haijiaweAdapter.ts` 输出同一个模型；组件内不出现 `if (demo)`。
3. 真实 adapter 不依赖 `window.morrow`；所有访问走 `HaijiaweClient` / `SessionStore`。

## 7. 命令与证据

```powershell
cd E:\GitHub\我的项目\haijiawe-master\web
npm run typecheck
npm test
npm run build
npm run budget

cd E:\GitHub\我的项目\haijiawe-master
$env:CARGO_TARGET_DIR = 'E:\haijiawe-target'
cargo build -p haijiawe-cli
```

每波至少记录：

| 波次 | 命令 | 期望 |
| --- | --- | --- |
| 0 | `npm run typecheck` | 退出码 0，无输出 |
| 1 | `npm run typecheck` + `#/morrow` 手开 | 路由可开，无横向滚动 |
| 2 | `npm test -- Composer` | 现有 composer 测试全绿 |
| 3 | `npm test -- Transcript`、`npm test -- SessionView` | 现有对话测试全绿 |
| 4 | `npm test -- Composer`、`npm run typecheck` | 重构未改变行为 |
| 5 | `npm run build` | 构建通过，CSS 体积在预算内 |
| 6 | 真实会话手测 + `npm test` | 发送/流式/停止/重连可用 |

`npm run budget` 是前端包体预算；Morrow 的整份 CSS 和字体不能把预算打穿。若超预算，先砍 `studio`、`settings` 的样式，不砍 shell。

**这条命令在开工前就已经是红的，而且不是 Morrow 造成的。** 2026-11-24 实测：首屏
752225 raw / 234359 gzip，gzip 那条（600 KiB，唯一一条承诺）用掉 38% 通过，raw 那条
（700000）超 52225。做过两次隔离构建：摘掉 `src/morrow` 后首屏是 734572 raw，仍然超
34572，所以既有基线本身就超限；Morrow 自己约占 15–17 KB（约 2%）。CSS 不进 JS 预算，
所以拿 CSS 做对照看不出差别——我一开始就是这么误判的。

**这条红后来是靠搬字节消掉的，不是靠改上限。** 把英文表从 `i18n.ts` 拆成独立 chunk
`i18n.en.ts`（中文用户完全不请求它）之后，首屏是 **698275 raw / 213633 gzip**，
`BUDGET_EXIT=0`，`LIMITS` 三个值一个没动。代价是 `setLocale` 从同步变成 async，
`i18n.test.ts` 与 `SettingsPage.test.tsx` 各补了几处 `await`（断言内容没改）。

三条上限的来历、为什么只有 gzip 那条算数（`crates/server` 不发压缩，raw 不代理任何东西）、
以及按 sourcemap 归属得到的字节分布，写在 [web/README.md](../web/README.md) 的预算一节和
`web/scripts/bundle-budget.cjs` 的头部注释里。**不要为了让这条命令变绿去改 `LIMITS`。**
余量只剩 1725 字节，下一次加文案就会重新越线——根子上的事（服务器 gzip，或者重新反推
raw 这条线）仍然没做。

## 8. 视觉验收

完整清单在 `docs/17-morrow-shell-port.md` §8；本单只列阻断项：

**2026-11-26 全部九条在 1280×800 的生产构建上实测过**（headless Edge + CDP），
读数写回每一条后面。判据是测量值，不是"看起来对"。

- [x] 标题栏 44px；左栏 240px（截图）/264px（默认）；中列最大 800px；右画布 360px（截图）/420px（默认）。
      **实测：** 标题栏 44、左栏 240、画布 360；2560 档中列 800 封顶。中列 1280 档是 667（不是 800，
      因为画布占了 360 + 左栏 240）。
- [x] 背景是 `--bg` + 暖金 glow + vignette + grain，不是纯黑。
      **实测：** `.app` 背景 `rgb(11, 13, 16)`、`backgroundImage` 含 `gradient`、grain `0.026`。
- [x] 用户消息是唯一气泡；assistant 没有气泡/头像。
      **实测：** 用户气泡 2 个、assistant 块 3 个、assistant 内部气泡 **0**、assistant 内部 `img` **0**。
- [x] 工具组收起 32px；running 金色脉冲、done patina、error rust。
      **实测：** `.mo-exec-head` 高 **32**；状态点 `is-done` / `is-running` 各自成类；
      `sb-running-pulse` 这条 `@keyframes` 在样式表里能查到。
- [x] 计划条 34px；demo 为"计划完成 5/5"。
      **实测：** 高 **34**，宽 629（与输入区同宽），文本 `计划完成 5/5`。
- [x] Composer 空输入 disabled、有内容金色、运行中 rust。
      **实测：** 空输入时 `disabled=true`、`backgroundImage: none`；填入文本后 `disabled=false`、
      `backgroundImage: linear-gradient(120deg, rgb(228,206,158), rgb(200,174,125))`（金色渐变）。
- [x] 右画布头 54px；360px 文档页 padding 22、14.5px/1.78。
      **实测：** 画布头高 **54**；文档页 `padding 22px`、段落 `14.5px` / `25.81px`（= 1.78）。
- [x] 1280×800 无横向滚动；左栏/右画布不挤压中列到不可读。
      **实测：** `scrollWidth 1280 === clientWidth 1280`，无横向滚动。
- [x] Tab 能到发送/停止/画布开关；焦点环 `--line-gold`，不靠纯颜色提示。
      **Tab 顺序实测（真实 Tab 键）：** `mo-link → tb-workspace → tb-canvas-toggle → sb-new →
      sb-projects ×2 → sb-session-main ×5 → sb-foot-row → 思考/工具头 → composer-input →
      mo-btn-send → mo-canvas-close`，19 个可聚焦元素，发送与右栏开关都在里面。
      **焦点环颜色这条写错了：** 源码 `styles.css:69-71` 定义的是
      `--focus-ring-color: var(--text)`，`--focus-ring-width: 2px`，**不是 `--line-gold`**。
      实测真实 Tab 后 `outline: solid 2px rgb(237, 231, 218)`，就是 `--text`。
      以源码为准；要金色那是否决源码的产品决定，改的是 token 不是这条。

## 9. 停止条件与风险

出现以下任一情况，停下来报告，不继续往下堆：

1. `npm run typecheck` 或 `npm test` 在 Wave 0/1 就红，先修基线，不带着红走。
2. Morrow CSS 前缀化后仍与 HAIJIWE 的 `.app`、`.sidebar`、`.composer` 冲突，且 30 分钟内无法收敛。
3. `Composer` 抽 hook 后现有测试需要改测试才能过——这说明抽象改变了行为，回退到“先只做受控外壳”。
4. 字体依赖被拒绝，视觉验收只能按系统字体近似；在报告里写明“不是 1:1”。
5. 右画布拖拽导致中列宽度抖动或横向滚动，先关掉拖拽，保留固定 360/420。
6. 真实 adapter 需要伪造事件才能显示——停止，改为明确报告缺哪个投影。

风险排序：

- **CSS 冲突**：Morrow 的全局选择器和 HAIJIWE 重名，前缀化是硬要求。
- **Composer 分叉**：最容易被“先复制一份”诱惑，必须走 hook 复用。
- **范围膨胀**：`artifacts.tsx` 4017 行，PDF/Office/版本历史会把第一波拖死。
- **视觉基准缺失**：没有 1866×993 截图，只能源码近似，不能声称 1:1。
- **模型占位**：`local-dev` 不是可用 agent，真实会话验收需要 provider。

**现状（据磁盘）：** 六条停止条件里，4 号已经不成立（字体已装，见 §10 B）；Composer 分叉这条已规避（两处共用 `web/src/state/composer/composerDraft.ts` 的同一个 hook，见 §10 C）；模型占位这条降了级——§1.3 已用真实 token 把发送链路、幂等键、事件投影、错误进日志都跑通，挡路的是 provider 不可达，不是 `local-dev` 这个占位值；画布拖拽抖动已被 `MorrowResizeHandle.tsx` 与 `canvasWidth.ts` 的纯函数钳位接住（§5 Wave 5 有真机读数），但窄视口未复核。仍然有效的两条：CSS 冲突（每加一个 JSX 就带进一批新选择器，前缀化是持续义务）和视觉基准缺失（截图没回迁，1:1 从来没做过）。

## 10. 需要拍板的四件事

写单时这四件都是开口的。据磁盘核对，四件现在都有结论——结论写每件的第一句，原来的理由留在后面。

**A. 视觉目标：1:1 还是源码近似？ —— 已定：源码近似。**
`1866×993` 参考截图没有回迁（是否仍在本机本次未核实），而 §5 Wave 5 与 §8 里两条写错的判据都按 `youyuwangzi0001/Morrow@1cc508d` 的源码改正了。所以现在的验收基准是源码的 token 与几何，不是那张截图；报告里仍然不许写「1:1」。

**B. 字体依赖：加还是不加？ —— 已加。**
`web/package.json` 的 dependencies 里现有 `@fontsource-variable/manrope@^5.2.8`、`@fontsource-variable/newsreader@^5.2.8`、`@fontsource-variable/noto-serif-sc@^5.3.1`、`@fontsource/jetbrains-mono@^5.3.0` 四项，技术栈没变。代价与一处例外（`document.fonts.check` 对中文字集返回 false）记在 §5 的「2026-11-26 补齐记录」里。

**C. Composer：抽 hook 还是先只做静态壳？ —— 已抽 hook。**
`useComposerDraft` 在 `web/src/state/composer/composerDraft.ts`，`web/src/components/session/Composer.tsx` 与 `web/src/morrow/conversation/MorrowComposer.tsx` 都 import 同一个，没有第二份发送逻辑。当时建议的这条路已经兑现，Wave 6 不必再回来补。

**D. 最终是否替换生产 `AppFrame`？ —— 不做。**
`web/src/App.tsx` 里 `#/morrow` 走自己的懒加载页并自绘整页，不进 `AppFrame` 的三栏；其余路由仍由 `AppFrame` 承担。两条路并存，预览不是通往生产的路由——真要换，是另开一单的产品决定。

**2026-11-27 复审补充：** 生产壳在批次 3–5 后补了会话重命名（`SessionHeader` 直接走 `HaijiaweClient.renameSession`，`web/src/api/rename.ts` 已删除）。**2026-11-28：跨会话搜索、记忆、定时任务三个面板已在生产会话壳里有入口**——`SessionHeader` 的三个文字按钮打开 `SessionUtilities` 抽屉，抽屉用一次懒加载把 `MorrowSearch` / `MorrowMemory` / `MorrowSchedules` 接上真实 `HaijiaweApi`：搜索按当前 `sessionId` 搜工作区，记忆默认 `project` 作用域并用当前会话 `workspace`，定时任务读 `GET /api/delivery/schedules.ts` 并把 registry 级 `diagnostics` 放在列表上方而不是抄进每一行。整页 Morrow 仍只在 `#/morrow` 预览里，**没有把 Morrow 整页提升成默认路由**；这一条与「替换生产壳」是两件事。

**2026-11-28 真实浏览器复验补充：** 在 629px 窄视口下，`morrow-canvas.css` 的 `@media (max-width:1279px)` 会隐藏 `.mo-canvas-track`，导致生产抽屉只剩暗色底板。`session-utilities.css` 已用 `.morrow-root.hs-utility .mo-canvas-track { display:flex; }` 覆盖，三个抽屉在窄屏真实浏览器里均可见；详见当时的修复日志 §20（归档已移除）。抽屉仍是 Morrow 暗色 token，浅色主题下的强对比是已知视觉边界，不是遮挡缺陷。

## 11. 完成定义

这一单做完时，应当同时满足：

- `#/morrow` 不依赖后端也能显示与参考图同构的静态壳。
- `#/morrow?source=haijiawe` 能显示真实会话的用户气泡、assistant 文本、工具组、计划条。
- 现有 `#/s/<id>`、`#/settings`、`#/new` 三条路由行为不变。
- `npm run typecheck`、`npm test`、`npm run build`、`cargo build -p haijiawe-cli` 全绿。
- 每波都有命令输出和截图/尺寸记录；没有跑过的门禁不写“通过”。
- 报告按 `done / evidence / open / risk` 四段写，未接入的 PDF/Office 明确写“未接入”。

**不在完成定义里：** 替换生产壳、PDF/Office 预览、版本历史、Morrow 的创作台、设置页全量复刻。

后来补的能力（定时任务、会话重命名、画布挑文件、归档、删除）记在 §12；那里也记了
一次冻结契约被截断后重建的事故，以及三个会让改动「看起来没生效」的环境陷阱。

## 12. 执行单之外的能力与踩过的坑（2026-11-26 加）

下面三件事**不在本单原有的波次里**。它们是在原单做完之后，按「界面上还缺什么」
逐个补的，每一个都改了执行单没有点名的目录，所以单独记在这里。

### 12.1 定时任务：`GET /api/delivery/schedules.ts`（动了 `crates/**`）

`haijiawe-schedule` 这个 crate 一直是完整的（rrule 解析 985 行、registry 313 行、due
计算、表驱动测试），但 `crates/server` 从来没有暴露过它，所以界面上「定时任务」
这一块一直是空的——不是没做，是**读不到**。

| 改动 | 位置 |
| --- | --- |
| 只读路由模块 | `crates/server/src/session/schedule_route.rs` |
| `GET /api/delivery/schedules.ts` | `crates/server/src/http/server.rs`，与 `teams`、`presents` 并排 |
| 路由表一行 | `crates/server/src/http/routes.rs`（`crates/server/tests/routes_table.rs` 会真的请求它） |
| 架构面声明 | `crates/server/README.md` 的 `may_import` 加 `haijiawe-schedule` |
| 集成测试 | `crates/server/tests/schedule_route.rs`，3 条 |
| 前端 | `web/src/api/delivery/schedules.ts`（防御式解析）、`MorrowSchedules.tsx` |

**两个坑值得记。** 第一，registry 的目录名是**单数** `schedule`
（`crates/cli/src/goal/schedulecmd.rs:208`）；我第一版写成复数 `schedules`，路由读的是
一个永远没人写的目录，返回空列表看着完全合理。第二，新依赖不写进 README 的
`may_import` 时 `archcheck` 会红，报的是「a boundary narrower than the manifest
teaches the next reader the wrong thing」。

它**只读，不触发**：一个会开启回合的 GET 是没人要求的调度器。所以面板上也没有
「立即运行」按钮——需要一条会开对话的 POST，不在本单范围。

### 12.2 会话重命名：`session/renamed` + `POST /api/sessions/{id}/rename`

标题按 `docs/contracts/api.md` §3.4 是**派生量**（第一条非空 `user/message` 折叠而成，
从不单独存储）。所以改名不能编辑那一行，只能追加一条新事实。

这条改动是**唯一动过冻结契约的一次**，而且动坏了（见 §12.4）。改了这些：

| 层 | 改动 |
| --- | --- |
| 事件 | `crates/core/src/contract/event.rs`：`SESSION_RENAMED` + 进 `ALL` |
| 契约 | `events-v1.md` 目录表加一行、「三十八」改「三十九」、新增 §4.0.18；`.zh.md` 同步 |
| 投影 | `crates/session/src/history/projection.rs`：`renamed_to`，最后一条赢 |
| 索引 | `crates/store/src/index/rebuild.rs`：改名压过第一条用户消息，重启后不变 |
| 路由 | `crates/server/src/http/server.rs` 的 `handle_rename`：幂等键、422 拒空标题、重放答 200 |
| 协议 | `RenameSessionRequest/Response`，`protocol.rs` 与 `web/src/api/core/protocol.ts` 同一次改 |
| 前端 | 左栏双击就地编辑 → `client.renameSession()` |

**一个设计判断：** 改名后左栏用的是**服务端返回的折叠标题**，不是用户输入。
因为服务端会裁剪到 60 字符，客户端贴自己那份就会和日志不一致。

真机端到端：改名为「改过名的会话：验证 end-to-end」→ 201、seq 2 → 详情与列表
都是新名字 → **杀进程重启后仍是新名字**。

### 12.3 画布挑哪份文件

画布从 `GET /files` 与 `GET /file` 读工作区文件（不碰 `WorkbenchStore`——它由
`components/ide/Workbench.tsx:174` 在组件内部构造，没有单例，接它就越过了「只搬
视觉层」这条线）。挑文件的规则是纯函数 `pickCanvasDocument`，按档：

| 档 | 文件 |
| ---: | --- |
| 0 | `README.md` |
| 1 | `index.md` |
| 2 | `AGENTS.md` |
| 3 | 其他 `.md` |
| 4 | `.ts` / `.tsx` |
| 5 | 其余 |

**原来的规则只有后缀分档、同档按名字码位序，于是根目录永远挑到 `AGENTS.md`**
（`A` 在 `R` 前），而点开右栏的人通常想看 README。README 与 index 分成两档而不是
同档按名字，是因为同档时 `index` 会因 `i < r` 压过 README——这不是想要的顺序，
测试当场抓到了。

### 12.4 一次真实事故：冻结契约被截断后重建

**这是本单里最该被记住的一段。** 往 `events-v1.md` 插入 §4.0.18 时，我用的是
「`read` 全文 → 改 → `write` 回去」。而 `tools.read` 对大文件会**截断**（只返回前
约 750 行）。于是每写一次，文件就被砍一次：第一次砍掉 §5–§11，第二次砍掉
4.0.13–4.0.17。

恢复路径全部走过一遍：全盘无副本、无 `.bak`、回收站无、`D:\h` 不存在、
GitHub `haijiawe/h` 返回 404（同接口 `yoyuwangzi0001/Morrow` 是 200，说明网络
通、仓库不在）、无 `GITHUB_PAT`、这棵树**没有 `.git`**。

最后按 `events-v1.zh.md`（未受损）重建：代码围栏、标题层级、表格行数都能精确复原，
**散文是我按中文意思重写的**。文件里有一条 `Provenance note` 标明这一点。
`check-translations.cjs` 与 `cargo test -p haijiawe-core --test contract` 都通过，
但 §5 之后的英文不再是原文。

**教训：** 改已有文件用 `edit` 定点替换，绝不用 `read`+`write`；而且在没有 `.git`
的树上，任何整文件覆盖都不可恢复。

### 12.5 会话归档与删除（2026-11-26 加）

归档与删除是两个不同的东西，界面上也分开：**归档**是声明「这里不再开始新工作」，
会话仍然可读、仍在列表里，只是带一个 `archived` 标记并压暗；**删除**是移除日志本身，
没有撤销。

| 能力 | 路由 | 语义 |
| --- | --- | --- |
| 归档 | `POST /api/sessions/{id}/archive` | 追加一条 `session/archived`；幂等（已归档答 200，不追加第二行） |
| 删除 | `POST /api/sessions/{id}/delete` | 删掉 `sessions/<id>.jsonl`；不存在的 id 是 404，不是静默成功 |

**删除刻意做得窄**，三条都是读源码之后才定下来的：

- **不动 blobs。** `crates/session/src/log/blobs.rs` 的模块注释写明它按随机名存、
  不是内容哈希、故意不做去重，所以两个会话可能各有一份内容相同的正文。
  「删会话就删它的 blob」会误删别的会话还引用着的那份，而强制去重会毁掉
  「删一个不会带走另一个」这条独立性。
- **不级联子会话。** 唯一的父子链接是子会话 `session/start` 里的 `parent` 成员，
  子会话有自己的日志。删父会毁掉没人要求删的工作。
- **没有索引要清。** `crates/server` 根本不依赖 `haijiawe-store`，
  `GET /api/sessions` 直接折叠磁盘上的日志。但跑 `haijiawe index` 的用户得自己重建，
  这一点写在 `handle_delete` 的注释里。

### 12.6 三个环境陷阱（都实测踩过）

这三个都不在代码里，但每一个都让改动看起来「没生效」，值得写下来。

**一、`Add-Content` 会用系统 ANSI 追加，把 UTF-8 文件写坏。**
本机代码页是 936，所以 `Add-Content -Path x.css -Value '中文注释'` 追加进去的是
GBK 字节，而文件前面是 UTF-8。结果：`morrow-shell.css` 在 75 字节之后整段是 GBK，
`edit` 直接拒绝该文件（`invalid UTF-8 text`）。修法是把文件按「UTF-8 能严格解码的
最长前缀」切开，后半段用 GBK 解码再以 UTF-8 重写。**结论：往已有文件追加内容不要用
`Add-Content`，用 `edit` 在锚点插入。**

**二、`web/dist` 被编进二进制里。**
`crates/server/build.rs` 把 `web/dist` 拷进 `OUT_DIR` 再 `include!` 进去。
所以改完前端只重启进程是没用的——页面还是旧的那份。必须 `cargo build` 重新嵌入。
这一点在排查「CSS 改了但页面没变」时最容易误判成缓存问题。

**三、服务进程锁着 `haijiawe.exe`，`cargo test --workspace` 会以 `os error 5` 失败。**
这不是代码问题。先 `Stop-Process` 再跑测试。

### 12.7 连接器 / 记忆 / 项目三个面板，以及契约的补记

这三样来自参考实现 `E:/GitHub/Morrow-src`（MIT）：`features/connectors.tsx`、
`features/memory.tsx`（1688 行）、`features/projects.tsx`（1163 行）。挂载点在
`features/workbench.tsx:157-165`，入口是 `shell.tsx:411` 的
`openWorkbench('projects')`。

**我犯过一个错值得记下来**：第一次被要求做这三样时，我只查了 `crates/**` 里有没有
`connector` / `memory` 这两个词，发现 0 命中就回答「记忆真不存在，不做」。那只回答了
「后端有没有」，没有回答「该不该做」——参考实现的源码一直躺在隔壁目录，我一次都没打开。

| 面板 | 数据来源 | 后端 |
| --- | --- | --- |
| 连接器 | `GET /api/control/capabilities.ts` 的九组 | 已有，只读展示 |
| 记忆 | `GET/POST /api/memory`、`/api/memory/forget` | **新建**：`<dataDir>/memory/memory.jsonl` 只追加存储 |
| 项目 | `GET /api/sessions` 按 workspace 派生 | 无——刻意不建，项目不是一个存起来的实体 |

记忆为什么需要自己的文件：法则 1 说事件日志是唯一真相，而记忆是**跨会话**的。写进某份
`<id>.jsonl` 会让「换个会话就忘光」，删掉那条会话还会顺手删掉别人的经验。所以它有自己的
文件和自己的 `seq`，规则照抄 `events-v1` 的 §3 与 §5，「忘记」是**追加一行**而不是抹掉旧行。

**契约补记。** 这三样做完之后，`docs/contracts/api.md` 落后于实现——而且不是从我开始的：
`/command`、`/approvals`、`/attachments` 早就有了却从未写进契约。这次补齐了八条：

| 补齐的路由 | 谁加的 |
| --- | --- |
| `POST /api/sessions/{id}/command` | 早于本单 |
| `POST .../rename`、`.../archive`、`.../delete` | 本单 §12.5 |
| `GET /api/delivery/schedules.ts` | 本单 §12.1 |
| `GET /api/memory`、`POST /api/memory`、`POST /api/memory/forget` | 本单 §12.7 |

同时给 `tests/conformance/cases/http/` 加了**十一条**用例：记忆四条（空列表、空白正文
422、project 无 workspace 422、忘记不存在的 id 404），改名两条（201、空白标题 422）、
归档一条（201）、删除一条（不存在的日志 404）、斜杠命令两条（`/plan` 201、未知命令
422）、定时任务一条（空目录 200）。`docs/README.md` 的 HTTP 用例计数因此从 34 一路改
到 50——`crates/core/tests/contract.rs` 会核对这个数字，改漏了它会红，这一轮它就红了
四次。最后一批是四条只读路由：`/api/collaboration/teams.ts`（空列表、未知看板 404）、`/api/delivery/presents.ts`、
`/api/workspace/workbenches.ts`、`/api/control/capabilities.ts`（钉住 `events` 与 `routes` 两组永远非空）。

### 12.8 参考实现对比：2026-11-26 的缺口（历史）

> **2026-12-07 注：** 这张表是 2026-11-26 的缺口快照；`checkpoints`、`memory`、`skills`、`superagent`、`terminal` 等后来已经补上面板，当前文件清单以 `web/src/morrow/` 与顶部状态为准，不要拿这张表当待办。

不是凭印象，是按「Morrow 的每个功能模块 → HAIJIWE 有没有对应」逐个数行数。参考实现在
`E:/GitHub/Morrow-src`（MIT），29 个 `features/*.tsx` 合计 44,421 行。

| | 模块 | 行数 |
| --- | ---: | ---: |
| 已完成 | 19 | 27,846 |
| 部分 | 1（`terminal`，右栏有页但没进消息流） | 713 |
| 未做 | 9 | 16,821 |

**未做的九个里，`studio` 一个就占 11,497 行**——Morrow 作为 AI 创作产品的工作台。
HAIJIWE 没有这个概念，照着画就是编。其余：`superagent` 1433、`progress` 794、
`browser` 785、`onboarding` 519、`island` 456、`pairing` 353、`sidechat` 348、
`checkpoints` 324、`research` 312。

**其中真正「该做但没做」的只有 `checkpoints`**：参考实现是「回滚到某个检查点」，
HAIJIWE 有 `fork`（复制到新会话）但没有回滚，这是能力缺口不是界面缺口。其余八个要么是
别的产品能力（`studio`/`superagent`/`browser`/`research`），要么是桌面壳特有
（`onboarding`/`pairing`/`island`），Web 版没有安装流程和配对。

### 12.9 这一轮补的六个面板

| 面板 | 数据源 | 真机验证 |
| --- | --- | --- |
| 改动 | `GET /diff`、`GET /diff?path=`、`POST /revert` | ✅ 建了临时 git 仓库，`revert` 真把文件还原了 |
| 搜索 | `GET /search?q=` | ✅ 278 个文件扫出 200 条命中 |
| 技能 | `GET /capabilities` 的 `skills` 组 | ✅ 空态（这台机器没配技能根目录） |
| 目标 | `GET /sessions/{id}/goal` | ⚠️ 只有空态；「有目标」那一态只有单测 |
| 文件树 | `GET /files?path=`（**按需加载，不预取整棵**） | ✅ 根目录 23 行、展开后缩进变深 |
| 连接器 | `GET /capabilities` 九组 | ✅ |

三个子代理交付，每一个我都独立跑了门禁、读了 diff。**两个子代理在 risk 段写过没验证过
的风险**（一个说某参数会让 `tsc` 报 TS6133，实测 `TC=0`），这是我要盯的：风险段写
没测过的猜测，比不写更糟——下一个接手的人会去修一个不存在的问题。

### 12.10 修掉一个测试抓不到的布局缺陷

搜索面板一打开，`package-lock.json` 的长行把右栏撑到 **1089px**，压过中间对话列。
**六条单测、`tsc`、全量 984 个测试全是绿的**——因为 jsdom 没有布局。

根因在共享的 `morrow-canvas.css`：

```css
.morrow-root .mo-canvas-track {
  flex: 0 0 auto;   /* 不伸缩 */
  min-width: 0;
  /* 没有 width —— 只有画布自己用内联 style 给宽度 */
}
```

六个非画布面板走同一条轨道但没有内联宽度，于是宽度由内容决定。`overflow-wrap: anywhere`
救不了——它只在宽度已被约束时才生效。补上 `width: 360px` 后六个面板统一成 360px。

**这是「UI 视觉证据门禁」存在的理由**：没有 Before/After 截图，这个缺陷会一直留在树上。

### 12.11 压缩静态资源，与重新推导的那条上限

`web/scripts/bundle-budget.cjs` 的旧注释说 raw 上限「是个观察值」，并说真正的修法是
「压缩 `crates/server` 的静态资源，这样 raw 就不再是个无意义的替代量」。我去验证了这句话，
**它把关系说反了**：

```
Accept-Encoding: gzip 请求那个 505 KB 的 JS
  content-encoding  null
  实际传输           505142 字节
  （如果压了会是 199058）
```

服务器当时确实不压。所以 **raw 才是当时浏览器真实下载的字节，它是最诚实的那个数**；gzip 反而是
没人收到的编码。旧注释由此推出「raw 是替代量」，方向错了。下面的第 1 条把 gzip 协商补上后，
情况反过来：现在 gzip 是浏览器实际收到的传输量，raw 是磁盘/内嵌体积。

**两件事都做了**：

1. **加 `flate2`（纯 Rust 后端）压静态资源**。只压 `/assets/*` 与 `index.html`，不压 API——
   JSON 小、调试要可读。三条约束：只在 `Accept-Encoding` 明确含 `gzip` 时压（`gzip;q=0` 算拒绝）、
   压不小于原文就发原文、两条路径都带 `Vary: Accept-Encoding`。真机量到 **61% 的字节省下来**。
2. **raw 上限从 700000 改成 2019227（当时值；当前上限 2006851，见 `web/README.md`）**。这不是调大：新值 = gzip 承诺 614400 ÷ 实测压缩比 0.3043。
   改它等于改承诺，而且 `--print-ratio` 可以随时重算。

**顺带修掉一个静默缺陷**：`handle_fork` 用的是 `new_id()` 而不是 `new_session_id()`，
fork 出来的会话 id 少了 `s_` 前缀。它不报错——id 语法接受裸十六进制，每个路由都能服务它。
但 CLI 和 create 路由都给 `s_`，只有 fork 不给，两个实现对「会话 id 长什么样」不一致。
加 `crates/server/tests/fork_id.rs` 钉住。

### 12.12 首屏瘦身：拆掉两块被静态 import 的重组件

先量了一遍首屏 685 KB 的构成（用 sourcemap 归属）：

| 源字节 | 模块 |
| ---: | --- |
| 611 KB | `react-dom` 一个文件（框架，拆不了） |
| 390 KB | `src/vendor/chat/*` |
| 340 KB | `src/components/*` |
| 129 KB | `src/state/*` |

**一个曾被我提错的建议**：「把六个 Morrow 面板各自 lazy」——Morrow 整个 91 KB 本来就是
懒加载的（`App.tsx` 里 `lazy(() => import('./morrow/shell/MorrowPreviewPage'))`），再拆对首屏零影响。

真正能吃的是两块被**静态** import 的重组件：

- `SettingsPage`（28 KB JS+CSS）：只在 `#/settings` 用，改成 `lazy` + `Suspense`
- `Workbench`（47 KB）：`App.tsx` 和 `SessionView.tsx` 都从它取 `useWideLayout`，把它整块拖进首屏。
  把 hook 挪进新的 `ide/layout.ts`，`Workbench.tsx` re-export 保持兼容，两处 import 改指新文件

**关键教训**：只改 `SessionView.tsx` 做 lazy 是**负收益**（+1645 gzip），因为 `App.tsx` 还在
静态 import 同一个模块取 hook。一个 `hand_back` 的子代理证明了这一点，我按它的结论把三处一起改才
真正省下 47 KB。

| 指标 | 起点 | 现在 |
| --- | ---: | ---: |
| eager raw | 685170 | **630543** |
| eager gzip | 208480 | **196924** |
| 首屏实际传输（gzip） | 505142 裸传 | **199058** |
