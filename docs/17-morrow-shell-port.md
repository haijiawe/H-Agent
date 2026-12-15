# 17 —— Morrow 工作台壳移植执行文档

**状态：** 预览壳已接入（2026-12-07）：`web/src/morrow` 当前 85 个文件，`#/morrow` 可打开，真实会话已接、画布仍为空态；生产 `AppFrame` 未替换。下面的分波计划保留为执行记录。
**执行单：** [18 Morrow 壳移植执行单](18-morrow-shell-execution.md)
**目标：** 把 Morrow 的深色工作台外壳移植进 HAIJIWE，保留 HAIJIWE 的 React/Vite + Rust 服务 + Tauri 2 技术栈，不引入 Morrow 的 Electron、Zustand 和 `window.morrow` 运行时。
**依据：** 已从 GitHub 拉取 `youyuwangzi0001/Morrow` 的 `src/renderer` 全量源码与许可证（68 个文件，约 5.28 MB）到 `E:\GitHub\Morrow-src`，并逐个核对行数与导入；下表的行数是当前磁盘实测值，替换了上一轮记忆中的旧值。参考截图仍未回迁。

## 任务卡

```text
goal:       HAIJIWE web 里出现一个可运行的 Morrow 风格预览壳，视觉接近参考图，
            且不引入 Electron/Zustand/pdfjs 等 Morrow 运行时。
scope:      web/src/morrow/**、web/src/App.tsx（只加预览路由）、必要的
            web/src/styles/ 与 web/package.json；不改 Rust 业务 crate。
accept:     npm run typecheck、npx vitest run、npm run build 通过；
            cargo build -p haijiawe-cli 通过；
            http://127.0.0.1:9400/#/morrow 能打开预览；
            2560×1440 与 1280×800 两档截图无溢出、关键尺寸符合第 4 节。
unknowns:   Morrow 源码/截图的当前可用路径；Morrow 许可证；
            右画布第一版是否只做文档页；预览壳最终是否替换生产壳。
```

## 0. 先读结论

这次不是“把 Morrow 项目搬过来”，而是“把 Morrow 的视觉层拆出来，装进 HAIJIWE”。

- **搬**：设计 token、布局几何、字体、CSS、纯展示 React 组件、demo fixture。
- **不搬**：Electron 主进程、`window.morrow` IPC、Zustand store、Morrow 的文件系统/权限模型、`pdfjs-dist`、Office 预览、Morrow 的构建脚本。
- **不改**：HAIJIWE 的事件日志、HTTP/WS 协议、Rust 服务、Tauri 2 壳。前端只通过 adapter 读取 HAIJIWE 已有的 session store 和 API。
- **先预览，后替换**：先做 `#/morrow` 预览路由，视觉验收通过后再决定是否替换现有 DSH 风格工作台。不要一上来改生产壳。

## 1. 现状与差距

### 1.1 当前 HAIJIWE 前端

当前项目是 `E:\GitHub\我的项目\haijiawe-master`。它已经有：

- React 19.3.1、Vite 8、TypeScript 7，无 UI 框架、无 CSS 框架。
- `web/src/App.tsx` 的三栏 `AppFrame`，左栏 `Sidebar`，中列 `SessionView`，右栏 `DockPanel`。
- `web/src/state/session/sessionStore.ts`：会话状态、WebSocket、事件投影。
- `web/src/components/session/SessionView.tsx`：Transcript、Composer、ApprovalDialog、状态栏。
- `web/src/components/settings/SettingsPage.tsx`：上一版 Morrow 式 1080×820 设置 dialog。
- 可选 Tauri 2 桌面壳 `apps/desktop`。

### 1.2 Morrow 的偶合面

Morrow 是 Electron + React + TypeScript + Vite。它的 UI 文件已经是 React 组件，但不能整文件 import：

| 文件 | 规模/偶合 | 结论 |
| --- | --- | --- |
| `features/shell.tsx` | 972 行，57 处 `useAppStore`，6 处 `window.morrow` | 只取 JSX 结构和样式，状态改 props |
| `features/chat.tsx` | 1549 行，20 处 store | 只取消息/工具/计划展示 |
| `features/composer.tsx` | 1932 行，53 处 store，4 处 IPC | 只取外壳，发送逻辑接 HAIJIWE |
| `features/artifacts.tsx` | 4017 行，32 处 store，7 处 IPC，依赖 `pdfjs-dist` | 第一版只取画布头/文档页，不搬 PDF/Office |
| `components.tsx` | 2237 行，78.5 KB | 取 Button、IconButton、Markdown、CodeBlock 等基元 |
| `store.ts` | 2726 行，104.9 KB | 完全不搬 |

Morrow 的默认侧栏是 264px、右画布是 420px；参考截图是用户拖过后的持久化状态：左栏 240px、右画布 360px。实现时两套值都要承认：**默认值按源码，截图验收按 240/360**。

## 2. 技术栈映射

| Morrow 层 | HAIJIWE 对应 | 处理 |
| --- | --- | --- |
| Electron main / preload | Rust `haijiawe-server`、Tauri 2 | 不搬 |
| `window.morrow` IPC | HTTP `/api` + 每个会话的 WebSocket | 写 adapter |
| Zustand `useAppStore` | `SessionStore` + `WorkbenchesStore` + `DockStore` | 写 selector/adapter |
| `features/*.tsx` 里的状态 | `useSyncExternalStore` | 展示组件只收 props |
| `styles.css` 等 CSS | `web/src/morrow/*.css` | 原样搬，scope 到 `.morrow-root` |
| `@fontsource` 字体 | `web/package.json` 增加字体依赖 | 纯前端依赖，不影响栈 |
| `pdfjs-dist` / Office 预览 | 第一版不做 | 后续单独评估 |
| Electron 文件树 | HAIJIWE `files` API / `DockPanel` | 第一版可只读文件列表 |

**硬约束：**

1. 不新增 Zustand、Electron、`pdfjs-dist`。
2. 不把 Morrow 的 `store.ts` 或 `features/*.tsx` 整文件复制进来。
3. 不全局覆盖 HAIJIWE 现有 `:root` 变量；Morrow token 只在 `.morrow-root` 下生效。
4. 不修改 `tests/conformance/**` 让任何东西通过。
5. 前端行为以 HAIJIWE 的 API/事件为准，不以 Morrow demo 的假数据为准。

## 3. 目标架构

### 3.1 文件树

```text
web/src/morrow/
  MorrowPreviewPage.tsx      # #/morrow 入口，装 demo 或真实 adapter
  MorrowShell.tsx            # 三栏 grid + 标题栏 + 右画布轨道
  MorrowTitlebar.tsx
  MorrowSidebar.tsx
  MorrowConversation.tsx
  MorrowMessage.tsx          # User / Assistant / Thinking / ExecGroup
  MorrowComposer.tsx         # 外壳；发送回调由 adapter 注入
  MorrowCanvas.tsx           # 画布头 + 文档页壳
  MorrowPrimitives.tsx       # Button、IconButton、PlanBar、DiffBar、CodeBlock
  morrow-tokens.css          # 设计 token、字体、glow/vignette/grain
  morrow-shell.css           # 三栏、标题栏、左栏
  morrow-chat.css            # 对话流、消息、工具组
  morrow-composer.css        # 输入区
  morrow-canvas.css          # 右画布、文档页
  types.ts                   # ShellViewModel / Message / Canvas
  demo.ts                    # demo fixture
  haijiaweAdapter.ts           # HAIJIWE store/API -> ShellViewModel
```

### 3.2 组件层级

```text
MorrowPreviewPage
└─ MorrowShell
   ├─ MorrowTitlebar
   ├─ MorrowSidebar
   ├─ MorrowConversation
   │  ├─ MorrowMessage (user bubble)
   │  ├─ MorrowMessage (assistant text)
   │  ├─ MorrowThinkingRow
   │  ├─ MorrowExecGroup
   │  └─ MorrowPlanBar
   ├─ MorrowComposer
   └─ MorrowCanvas
      ├─ MorrowCanvasHeader
      └─ MorrowDocPage
```

### 3.3 最小纵向切片（第一波）

第一波只做：

`MorrowTitlebar + MorrowSidebar + MorrowConversation + MorrowComposer 壳 + MorrowCanvas 壳`

第一波不做：

- PDF/Office 预览、版本历史、编辑器；
- Morrow 的完整文件树、权限切换的真实后端（模型切换已由 `POST /api/providers/model` 接通）；
- 真实 agent 对话接入；
- 生产壳替换。

目标是先用 `demo.ts` 跑出与参考图相同的静态状态：左栏 240、标题栏 44、中列 800、右画布 360、底部 composer、右画布文档页。

## 4. 视觉规格

### 4.1 设计 token

```css
.morrow-root {
  --bg: #0b0d10;
  --bg-elev: #10141a;
  --surface: #141922;
  --surface-hover: #1a2029;
  --surface-active: #202733;
  --surface-inset: #0e1217;
  --user-bubble: #1a212c;

  --line: rgba(237, 231, 218, .075);
  --line-strong: rgba(237, 231, 218, .145);
  --line-gold: rgba(200, 174, 125, .32);

  --text: #ede7da;
  --text-2: #a39d91;
  --text-3: #6b675f;
  --text-invert: #12141a;

  --gold: #c8ae7d;
  --gold-deep: #9a7c4a;
  --gold-bright: #e4ce9e;
  --gold-dim: rgba(200, 174, 125, .14);
  --gold-ghost: rgba(200, 174, 125, .06);

  --patina: #7fa292;
  --rust: #c2795f;
  --amber: #c9a227;
  --mauve: #9a8fa8;

  --code-bg: #0d1117;
  --glass: rgba(16, 20, 26, .78);

  --glow: radial-gradient(1200px 620px at 74% -12%, rgba(200, 174, 125, .055), transparent 62%);
  --vignette: radial-gradient(1400px 900px at 50% 120%, rgba(0, 0, 0, .5), transparent 70%);
  --grain-opacity: .026;

  --shadow-soft: 0 12px 32px -18px rgba(0, 0, 0, .6);
  --shadow-float: 0 24px 80px -24px rgba(0, 0, 0, .72), 0 2px 10px rgba(0, 0, 0, .38);
}
```

使用规则：

- 背景必须是 `--bg` + 右上暖金 glow + 底部 vignette + 极淡 grain；不要纯黑/纯白。
- 金色只用于关键动作、焦点、画布编号、主按钮；不要大面积铺金，不要蓝紫霓虹。
- 圆角阶梯：4 / 5 / 7 / 9 / 12 / 999px。
- 间距阶梯：4 / 8 / 12 / 16 / 20 / 24 / 32 / 40 / 56 / 72。

### 4.2 字体

- UI：`Manrope Variable`
- display：`Newsreader Variable` + `Noto Serif SC`
- code：`JetBrains Mono` / `IBM Plex Mono`
- `font-ui-size: 14px`
- 字号：body 14 / ui 13 / base 12 / base-plus 12.5 / sm 11.5 / xs 11 / title 20 / h1 24 / display 34

接入方式：在 `web/package.json` 增加 fontsource 依赖，在 `web/src/main.tsx` 或 `MorrowPreviewPage` 引入对应 CSS。不要从 CDN 拉字体；HAIJIWE 的 Tauri 场景可能没有外网。

### 4.3 几何

| 部位 | 尺寸/规则 |
| --- | --- |
| 标题栏 | 44px |
| 左栏 | 默认 264px；截图验收 240px；预览约束 240–320px（源码的最小/最大值需核对） |
| 左栏背景 | `--bg-elev`，右边 1px `--line` |
| 左栏新建按钮 | 34px |
| 左栏临时/项目/定时行 | 30px |
| 左栏搜索 | 32px |
| 左栏页脚设置行 | 30px |
| 中列对话最大宽 | 800px，居中 |
| 中列左右 gutter | 32px |
| 中列上下 padding | 30px / 24px |
| 消息 gap | 22px |
| Composer 外壳最大宽 | 约 920px，外加左右 24px dock padding |
| Composer 边框 | 1px `--line`，radius 5，背景 `--surface` |
| Composer 聚焦 | `--line-gold` + `0 0 0 3px var(--gold-ghost)` |
| 右画布 | 默认 420px；截图验收 360px；最小 320px；最大 `min(960px, 68vw)` |
| 右画布头 | 54px，padding `9px 8px 9px 14px` |
| 右画布 body | padding 12px |
| 文档页（360 宽） | padding 22px，font-size 14.5px，line-height 1.78 |
| 计划条 | 34px，背景 `--surface-inset`，文案如“计划完成 5/5” |
| 发送按钮 | 28×28，radius 5；空输入 disabled 深色；有内容金色渐变；运行中 rust 停止态 |

右画布交互：

- 可拖拽改宽；双击恢复 420px。
- 收起时轨道为 0，不画右边线。
- 第一版不做全屏、不做 PDF 翻页、不做版本历史。

### 4.4 消息规则

- 只有用户消息可以做气泡：`max-width: 78%`，背景 `#1a212c`，radius 7，padding `10px 16px 11px`。
- Assistant 不能做气泡、不能做头像卡；正文直接落在对话流上。
- 工具组收起高 32px，1px `--line`，radius 4；展开后左侧 1px 竖线。
- 工具状态：running 金色脉冲，done `--patina`，error `--rust`。
- 思考行是时间线的一部分，不要做成独立卡片。
- 计划条与输入区同宽，不悬浮在消息气泡里。

## 5. 组件与 Props

### 5.1 `MorrowShell`

```ts
interface MorrowShellProps {
  model: MorrowShellModel;
  onNewSession(): void;
  onOpenSession(id: string): void;
  onOpenSettings(): void;
  onSend(text: string): Promise<boolean>;
  onStop(): Promise<boolean>;
  onCanvasResize(width: number): void;
}
```

`MorrowShell` 只决定布局，不直接读 HAIJIWE store。

### 5.2 `MorrowTitlebar`

- 44px；左边当前工作区名/会话标题，右边模型、状态点、右画布开关。
- 不使用 Morrow 的窗口控制按钮；HAIJIWE 是浏览器/Tauri，窗口控制在宿主层。
- 保留 HAIJIWE 的“连接中 / 已断开 / resync”状态语义，但视觉换成 Morrow 的状态点。

### 5.3 `MorrowSidebar`

- 输入 `sessions: NavSession[]`、`activeId`、`workspace`、`version`。
- 分组：临时 / 项目 / 定时；第一版可以先只有“项目”和“临时”两组。
- 行高 30px；新建按钮 34px；页脚设置行 30px。
- 不做 Morrow 的 pin/unpin；HAIJIWE 没有这个数据。

### 5.4 `MorrowConversation`

- 输入 `messages: MorrowMessage[]`、`plan`、`running`。
- 自动滚动到底部；用户向上滚动后不要强行拽回。
- 空态显示 HAIJIWE 的真实提示，不要用 Morrow 的营销文案。
- 消息类型：

```ts
type MorrowMessage =
  | { kind: 'user'; id: string; text: string }
  | { kind: 'assistant'; id: string; text: string; streaming?: boolean }
  | { kind: 'thinking'; id: string; text: string; done: boolean }
  | { kind: 'exec'; id: string; title: string; status: 'running' | 'done' | 'error'; items: ExecItem[] }
  | { kind: 'plan'; id: string; done: number; total: number };
```

### 5.5 `MorrowComposer`

- 第一版只做受控外壳：`value`、`onChange`、`onSend`、`disabled`、`running`、`onStop`。
- 不复制 Morrow 的 53 处 store；附件、slash 命令、计划模式由 adapter 调 HAIJIWE 现有 `Composer` 能力。
- 如果现有 `Composer` 的状态逻辑难以拆开，先做一个 `useComposerDraft` 头less hook，再把 Morrow 壳套在外面；不要把发送逻辑写两遍。
- 发送按钮三态必须与真实状态一致：空输入 disabled、有内容 gold gradient、运行中 rust stop。不要做“看起来能点但永远失败”的按钮。

### 5.6 `MorrowCanvas`

- 第一版：画布头 + 文件标签 + 文档页壳。
- 输入：

```ts
interface MorrowCanvasModel {
  open: boolean;
  width: number;
  title: string;
  tabs: Array<{ id: string; label: string; active?: boolean }>;
  document: { kind: 'html' | 'markdown' | 'text'; title: string; html?: string; text?: string };
}
```

- 文档页只做渲染；不执行第三方 HTML 里的脚本。若渲染真实 HTML，必须走现有安全策略或 sandbox iframe。
- 第一版不接 `pdfjs-dist`；PDF 先显示“尚未接入”的明确空态，不能假装能打开。

## 6. 数据适配

### 6.1 ViewModel

```ts
export interface MorrowShellModel {
  workspace: string;
  version: string;
  sessions: NavSession[];
  activeSessionId: string | null;
  title: string;
  status: 'connecting' | 'live' | 'resync' | 'ended';
  messages: MorrowMessage[];
  plan: { done: number; total: number } | null;
  composer: { disabled: boolean; running: boolean; model: string; mode: string; permission: string };
  canvas: MorrowCanvasModel | null;
}
```

### 6.2 HAIJIWE 来源

| ViewModel 字段 | HAIJIWE 来源 | 备注 |
| --- | --- | --- |
| `sessions` | `api.listSessions()` / `App.tsx` 的 `sessions` | 不要另建第三份会话列表 |
| `activeSessionId` | hash 路由 `#/s/<id>` | 预览页可固定 demo id |
| `messages` | `SessionStore` 的投影行 | 复用 `Transcript` 的行语义，不重造事件解析 |
| `plan` | `latestPlan` / `PlanStrip` | 真实计划来自 `todo_write` |
| `composer` | `ComposerProps` 的 disabled/running/onSend/onStop | adapter 注入 |
| `canvas` | `DockStore` / `DockPanel` / `files` API | 第一版可只给 demo document |
| `status` | `SessionView` 的 headerStatus 语义 | 连接中/resync/ended |
| `version` | `/healthz` 的 version | 沿用 `App.tsx` 的读取方式 |

### 6.3 Adapter 规则

- `demo.ts` 和 `haijiaweAdapter.ts` 必须输出同一个 `MorrowShellModel`；这样静态预览和真实会话只有数据源不同。
- 真实 adapter 不直接依赖 `window.morrow`；所有 HAIJIWE 访问走 `HaijiaweClient` / `SessionStore`。
- 预览页默认 `demo`；只有显式 `?source=haijiawe` 或路由开关才接真实 session。
- 不要为了 demo 在 `sessionStore` 里加假事件；demo 数据只存在于 `web/src/morrow/shared/demo.ts`。

## 7. 实施步骤

### 第 0 步：恢复素材（阻塞 1:1）

1. 把 Morrow 源码重新放到本机，记录绝对路径。
2. 把 1866×993 参考截图放到本机，记录绝对路径。
3. 用 `rg`/`Select-String` 重新核对本文里的 Morrow 文件名、store 偶合数、token 值。
4. 确认 Morrow 许可证；复制实质代码时保留版权声明。

**没有源码也可以做近似版，但不能声称 1:1。**

### 第 1 步：CSS/token 静态壳

- 新建 `web/src/morrow/`。
- 先只写 `morrow-tokens.css`、`morrow-shell.css`、`MorrowShell.tsx`、`demo.ts`。
- 在 `App.tsx` 加 `#/morrow` 预览路由，不替换现有路由。
- 运行 `npm run typecheck` 和 `npm run dev`，用 2560×1440 看三栏几何。

验收：标题栏 44、左栏 240/264、中列 800、右画布 360/420、无横向滚动。

### 第 2 步：左栏 + 标题栏

- 复刻左栏的分组、行高、hover、active、页脚设置行。
- 标题栏接 HAIJIWE 的 workspace、version、status。
- 预览数据全部来自 `demo.ts`。

验收：左栏在 240px 和 280px 都不截断；设置按钮能打开现有 `SettingsPage` overlay（或预览页占位）。

### 第 3 步：对话流

- `MorrowMessage` 先做 user/assistant/thinking/exec/plan 五种。
- Assistant 不做气泡；用户气泡 max-width 78%。
- 工具组折叠/展开；状态色按 running/done/error。
- 接 `demo.ts` 的 9 步演示内容。

验收：截图中的用户气泡、工具组、计划条 5/5 都能复现；长文本不撑破 800px 列。

### 第 4 步：Composer 壳

- 先做受控外壳，不复制发送逻辑。
- 接 `onSend`/`onStop`/`onSteer` 的 adapter；空输入/有内容/运行中三态与真实状态一致。
- 附件入口第一版可以隐藏；不要做一个点了没反应的按钮。

验收：回车发送、Shift+Enter 换行、运行中停止/steer 的视觉状态正确；按钮禁用态不是只靠颜色。

### 第 5 步：右画布

- 画布头 54px、标签、文档页壳。
- 拖拽改宽；双击恢复 420；最小 320、最大 min(960, 68vw)。
- 文档页只渲染 demo HTML/文本；不加载外部脚本。
- PDF/Office 显示明确空态。

验收：360 宽时文档页 padding 22、字号 14.5、行高 1.78；画布收起时中列扩展且不出现 0px 边线。

### 第 6 步：接真实 HAIJIWE

- 新增 `haijiaweAdapter.ts`，把 `SessionStore` 的 rows 映射成 `MorrowMessage`。
- 复用现有 `SessionView` 的发送、停止、审批、错误横幅逻辑；Morrow 壳只换外观。
- 真实 session 通过 `?source=haijiawe` 或独立路由开关进入；默认仍是 demo。

验收：新建一个会话，发一条消息，能看到用户气泡、assistant 文本、工具组和计划条都来自真实事件，而不是 demo 常量。

### 第 7 步：决定是否替换生产壳

只有在以下条件全部满足后才替换 `AppFrame`：

- 预览页在 1280×800、1440×900、2560×1440 三档通过视觉检查；
- 真实会话、空态、错误态、审批态、设置页都不回退；
- `npm run typecheck`、`npx vitest run`、`npm run build` 通过；
- 至少一条真实会话完成发送、流式、停止、重连。

替换时保留旧 `AppFrame` 一个提交周期，必要时可通过路由/开关退回。

## 8. 验收清单

### 8.1 命令

```powershell
cd E:\GitHub\我的项目\haijiawe-master\web
npm run typecheck
npx vitest run
npm run build

cd E:\GitHub\我的项目\haijiawe-master
$env:CARGO_TARGET_DIR = 'E:\haijiawe-target'
cargo build -p haijiawe-cli
```

当前项目路径含中文，Rust 的 C 依赖（rusqlite、ring）必须把 target 指到 ASCII 目录；不要用默认 `target/`。

### 8.2 视觉

- [ ] 标题栏 44px，左栏 240px（截图）/ 264px（默认），中列最大 800px，右画布 360px（截图）/ 420px（默认）。
- [ ] 背景是 `--bg` + 暖金 glow + vignette + grain，不是纯黑。
- [ ] 用户消息是唯一气泡；assistant 没有气泡/头像。
- [ ] 工具组收起 32px；running 金色脉冲、done patina、error rust。
- [ ] 计划条 34px，文案真实（demo 为“计划完成 5/5”）。
- [ ] Composer 空输入 disabled、有内容金色、运行中 rust。
- [ ] 右画布头 54px；360 宽文档页 padding 22、14.5px/1.78。
- [ ] 1280×800 无横向滚动；左栏/右画布不挤压中列到不可读。
- [ ] 键盘：Tab 能到发送/停止/画布开关；焦点环用 `--line-gold`，不靠纯颜色提示。

### 8.3 行为

- [ ] demo 路由不依赖后端也能显示。
- [ ] 真实路由的发送/停止/审批/错误状态与 HAIJIWE 现有行为一致。
- [ ] 刷新后真实路由能恢复 token 和会话；demo 路由不写真实日志。
- [ ] 没有假的“已打开 PDF/已保存”状态；未接入的能力明确显示未接入。

## 9. 风险与未决

1. **参考截图缺失**：源码已到位，但 1866×993 参考图还没回迁；没有它，像素值只能做源码近似版，不能声称 1:1。
2. **许可证已确认**：Morrow 为 MIT（`Copyright (c) 2026 Morrow Studio`）；复制实质代码时保留 `LICENSE` 与来源注释。
3. **CSS 冲突**：Morrow 的 `styles.css` 可能与 HAIJIWE 的 `styles.css`/`tokens.css` 撞名；所有 Morrow 选择器必须 scope 在 `.morrow-root` 下。
4. **Composer 逻辑重复**：Morrow composer 的状态/附件/命令逻辑很重；优先抽 headless hook 或复用 HAIJIWE `Composer`，不要写第二套发送逻辑。
5. **右画布范围膨胀**：`artifacts.tsx` 4236 行，PDF/Office/版本历史会把第一版拖死；第一版只做文档页壳。
6. **生产壳回归**：Morrow 壳替换 `AppFrame` 会影响会话、设置、右栏、窄屏抽屉；必须保留回退开关，先预览后替换。
7. **构建路径**：项目路径含中文，Rust target 必须在 ASCII 目录；否则 C 依赖会报 D8050。
8. **模型占位**：当前 `haijiawe web` 用 `local-dev` 只是占位；真实对话需要 provider，不要把 UI 启动成功当成 agent 可用。

## 10. 给下一个实现者的开场提示词

```text
你在 E:\GitHub\我的项目\haijiawe-master 工作。先读
docs/17-morrow-shell-port.md、docs/16-chat-ui-port.md、
web/src/App.tsx、web/src/components/session/SessionView.tsx、
web/src/components/session/Composer.tsx。

任务：在 web/src/morrow/ 做 Morrow 风格预览壳，先挂 #/morrow，
不要替换现有 AppFrame。保留 HAIJIWE 的 React 19 + Vite + Rust 服务，
不要引入 Electron、Zustand、window.morrow、pdfjs-dist。
先做 Titlebar + Sidebar + Conversation + Composer 壳 + Canvas 壳，
用 demo.ts 跑出静态状态；通过 typecheck/test/build 后再接 haijiaweAdapter。

先报告：你读到的 Morrow 源码路径、参考截图路径、许可证，
以及本文哪些数值需要按源码修正。源码在 `E:\GitHub\Morrow-src`；
没有参考截图就明确说只能做源码近似版。
```

## 11. 不要做

- 不要把 Morrow 的 `features/*.tsx` 整文件复制进来。
- 不要为了视觉效果引入 Zustand、Electron、`pdfjs-dist`。
- 不要全局改 HAIJIWE 的 `:root` 变量。
- 不要用 demo 数据冒充真实会话。
- 不要让 `help`/界面列出未接通的按钮。
- 不要为了通过测试改 `tests/conformance/**`。
- 不要在预览验收前替换生产 `AppFrame`。
- 不要声称“1:1 完成”而没有参考图和源码核对记录。
