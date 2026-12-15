# 16 —— 参考实现的界面移植记录

> **边界：** 本文只记录来源、搬了什么、没搬什么和许可，**不是产品验收口径**。
> DSH 在这里是参考实现；本树的产品需求与完成标准以 `README.md`、`docs/manual/` 和
> `docs/agent-gaps.md` 的现状列为准，不以“和参考实现一样”为目标。

**状态：** 已交付（三列外壳、设计令牌与亮暗主题、左栏导航、新建会话页、会话头部与工作台切换器、外观设置页、右栏停靠 chrome、文件/终端/手稿三条包声明页、跨包计划页与计划摘要条、改动页的 diff + 终端双区、回合尾的本轮改动摘要与精准定位、旧 Transcript 回退路径的改动行、停靠状态与右栏宽度的本地记忆、左栏版本号、自建右栏浏览器页签、工具卡档位收敛、结构化附件与图片通路、长会话有界首屏与向前分页、回合尾真实分叉、助手消息级分叉、压缩摘要卡与渲染路径词条补齐）。
**读法：** 本文按时间顺序追加，同一件东西可能先写「没接」、后写「接上了」。判现状时以更晚的小节与代码为准，不要只读 §4 的某一行；缓存策略与统计条徽标见 [24-adr-prompt-cache.md](24-adr-prompt-cache.md) §5.3。
**决策人：** 用户（「通用的话就做成 dsh 的 UI 吧，他那边你可以拿去用了」）
**不取代：** [15-workbenches.md](15-workbenches.md) 定义能力包与后端；本文只讲界面从哪来、搬了什么、刻意没搬什么、以及归属。

## 1. 来源与许可

来源不是 GitHub 克隆，是本机安装包：`D:\Programs\DeepSeekHarness\resources\app.asar\dsh\node_modules\@deepseek-ai\`，版本 **0.2.2-rc.5**（根 package.json 的 name 是 @deepseek-ai/dsh-desktop-runtime）。约 60 个 dsh-client-ui-* 包，每个 `license: MIT`，exports 含 `"./src/*"`，所以**发布物里带 TypeScript 源码**，不需要反编译 bundle。

一个实测坑：PowerShell 的 `Test-Path` 对 asar 内路径返回 False（asar 是归档），但 Electron 的 fs 把它当目录，用 node 的 `fs.readdirSync` 能直接读；手工解析 asar 头反而会踩 Electron 的 fs 拦截报 ENOENT。

许可是 MIT，Copyright (c) 2026 DeepSeek，全文附在 §8——搬用实质部分必须带版权与许可声明。搬过来的文件各自在头部注明源包与版本（例如 `web/src/components/frame/columns.ts` 第 4 行、`web/src/styles/base/tokens.css` 第 1 行）。

## 2. 搬了什么（逐件，含差异）

| haijiawe 文件 | DSH 源包 | 搬的是 | 刻意改的 |
| --- | --- | --- | --- |
| `web/src/components/frame/columns.ts` | dsh-client-ui-layout 的 columns.ts | 11 个常量与 `computeColumns`/`clampWidth` 两个签名逐字保留 | 无。让位顺序照搬：右栏先缩到 RIGHTBAR_MIN，再让占用者自己关（rightbar 变 0），最后才允许中列低于 CENTER_MIN；左栏不在这里让位 |
| `web/src/components/frame/AppFrame.tsx`、`web/src/components/frame/frame.css` | dsh-client-ui-layout 的 AppFrame.tsx（344 行）与 AppFrame.module.css（373 行） | 三列 grid、56px rail、<768 模态抽屉（点 a/button 自动关）、<1024 自动收起、拖拽时 `transition: none`、prefers-reduced-motion 关过渡 | haijiawe 版是**受控组件**：collapsed 与两个宽度由 App 持有，因为切会话/切路由要复位；DSH 版自己管 store。没有 shell.bottom / shell.overlay / shell.leading 三个插槽（还没有占用者，不留空接口）。右列加 `data-right-open`，0px 轨道不画那条 1px 边线 |
| `web/src/styles/base/tokens.css` | dsh-client-ui-theme 的 design-platform.css（512 行）与 base.css（40 行） | 只搬用得到的子集：静态色板 → 语义别名 → 亮/暗两块，外加 `@media (prefers-color-scheme)` 兜底；圆角阶梯 4/8/12/16/20/28px、动效 0.2s/0.1s/0.3s、ease `cubic-bezier(0.4,0,0.2,1)`、字体三族 | 不照抄 512 行；没有属性时跟随系统并同步 `color-scheme`，原生控件才不会串色 |
| `web/src/styles.css` | 同上 | `:root` 的 12 个应用变量改指别名（--bg→bg-base、--bg-raised→bg-layer-2、--bg-sunken→bg-layer-1、--border/--border-strong→border-l2/l3、--text/--text-muted→label-primary/secondary、--mono→代码字体族） | **旧类名与布局一行未动**；原来散在 `:root` 之外的 14 处硬编码颜色收编成 --on-accent/--scrim/--shadow-*/--overlay-*/--hl-*/--diff-* |
| `web/src/state/preferences/theme.ts` | dsh-client-ui-theme 的 theme-settings.ts（179 行） | light/dark/system 默认 system、字号 10..22 默认 14、三角色 text/code/terminal | DSH 走带 schema 校验的偏好传输（namespace ui-theme），haijiawe 没有插件偏好层，存 localStorage 键 `haijiawe.ui-theme`；单例 `themeStore()` 让启动与设置页共用一个实例——两个实例会在系统亮暗变化时按各自旧状态覆盖 DOM |
| `web/src/components/nav/Sidebar.tsx`、`web/src/components/nav/NewSessionPage.tsx`、`web/src/styles/shell/nav.css` | dsh-client-ui-sidebar 的 README 与 locales.ts 键集 | 品牌 + 新建会话 + 工作区/会话分组 + 底部固定设置与版本号；zh 键集是真相 | 没有 seats（功能插件位）、没有 pin/unpin、没有会话搜索框（haijiawe 的搜索在工作区文件层） |
| `web/src/components/session/SessionHeader.tsx`、`web/src/components/session/WorkbenchPicker.tsx`、`web/src/styles/shell/header.css` | dsh-client-ui-agent-preset 的选择语义 + dsh-client-ui-sidebar-right 的「展开按钮放在会话头部」 | 头部 44px：状态点与词、标题、包切换器、模型、右栏开关；listbox 键盘导航（上下环形、Home/End、Enter/Space、Escape 还焦点） | haijiawe 的包是 Markdown 能力包，不是 Cordis YAML 子插件；没有「查看配置」的插件清单页；**日志没记录工作台时显示「未记录」，即使清单里有 general 也不选**——缺失不是默认值 |
| `web/src/components/settings/SettingsPage.tsx`、`web/src/components/settings/SectionShell.tsx`、`web/src/styles/panels/settings.css` | dsh-client-ui-settings 的分节形状；Morrow `SettingsModal` 的窗口级 dialog 组件壳（只借 DOM 结构与交互，不借命名与视觉） | 设置是覆盖在当前路由上的 dialog：1080×860 窗口壳、标题栏 + 关闭、184px 图标分类栏、单滚动面板、面板页头、设置卡、底栏说明 + 完成。按 DSH 的通用/模型/插件/智能体预设分组收成六节：通用设置（外观、语言、字号、对话显示、权限与沙箱、关于）、模型与线路、智能体预设（本地「工作台 + 模型」组合）、工作台、插件（技能与 MCP）、诊断与维护；`App` 保留最后一个非设置路由，所以底下会话继续挂着，关闭回到打开前的 hash | DSH 的 settings 包只管偏好传输与扩展点、自己不渲染界面；haijiawe 没有插件偏好层，所以这一页自己渲染。DSH 的实际导航是账号/通用/模型/插件/智能体预设，其中账号、更新渠道、会话日志上传、快捷键编辑、链接打开方式这些能力 haijiawe 没有对应后端，不画假开关。智能体预设没有做成 DSH 那种子插件列表：这里存的是 `workbench + model`，提示词与工具仍由工作台拥有；列表与默认项只写本机 `localStorage`，不新增 session 事件。未选中的节不挂载子组件（DSH `SettingsRoot` 的渲染方式），打开设置不再同时发能力/诊断/索引三条读。不引入 Morrow 的 21 个 tab、`st-*` 类名、黑金配色、serif 标题、lucide 图标、Zustand/Electron 依赖；左栏字形用 HAIJIWE 自己的单字符线标 |

常量表（`web/src/components/frame/columns.ts`，与 DSH 同值）：CENTER_MIN 400、SIDEBAR_MIN 264、SIDEBAR_MAX 420、SIDEBAR_DEFAULT 280、SIDEBAR_COLLAPSED 56、SIDEBAR_DRAWER_BREAKPOINT 768、SIDEBAR_AUTO_COLLAPSE 1024、RIGHTBAR_MIN 300、RIGHTBAR_MAX_RATIO 0.7、RIGHTBAR_DEFAULT_RATIO 0.45。

**中列对话这一阶段没有重写。** DSH 的 dsh-client-ui-chat 有约 30 个组件（MessageItem、ReasoningRow、TurnProcessNodeView、StatsPills、TurnNavigator、flow-motion 等）与 work-details 三档过程可见性；haijiawe 现有的 Transcript / ToolCard / Composer / StatusBar 保持原样，只换了头部。过程可见性三档、轮页脚、token 用量、滚动归属都在阶段四。

## 3. 刻意没搬

- **品牌资产**：running-whale@2x.png、Montserrat woff2 三个、DSH 名称与徽标。搬布局规则不等于搬品牌。
- **Cordis 插件运行时与 Loader**：haijiawe 的界面依赖为零（`web/package.json` 未动），搬运行时等于把整个插件系统一起搬进来。
- sidebar-browser、settings 的 schema 传输层、七语词条（haijiawe 先 zh，en 在阶段四）。
- **DSH 的每会话停靠面 + Tab 域**：haijiawe 右栏现在是一个常驻 portal 目标，关闭只把 grid 轨道收成 0，所以标签与草稿不丢；tab 条与多占用者在阶段二。

## 4. 一处照搬会错的地方（已修）

任务书原本让 `--accent` 指 `--alias-brand-primary`。实测 DSH 的 design-platform.css：brand-primary 亮色是 bluish-1000（近黑）、暗色是 bluish-50（近白）——它是**中性主色**，不是品牌蓝。DSH 自己的链接色是 `--alias-link`：亮色第 264 行 = deepseek-500 `rgb(65,118,230)`，暗色第 416 行 = deepseek-400 `rgb(122,170,255)`。照搬的结果是饱和蓝底上写近黑字，读不了。

修法：`web/src/styles/base/tokens.css` 静态层补 deepseek-400/500，三个主题块各加 `--alias-link`，`web/src/styles.css` 的 `--accent` 指它，`--on-accent` 固定 bluish-00（不跟 label-primary-foreground 一起翻色）。

### 4.1 真机探针抓到的另外四个（已修）

单测在 jsdom 里跑，量不出布局，也量不出「这个控件根本不存在」。把外壳放进 Edge headless（1400×900 与 700×900 两种视口）逐条断言之后，第一轮 **39 PASS / 7 FAIL**，其中四个是产品缺陷：

| 缺陷 | 实测证据（修前） | 修法 |
| --- | --- | --- |
| 侧栏没有可见的收起/展开开关 | 56px rail 里找不到任何 toggle，只有 Ctrl+B；窄屏自动收起后鼠标用户回不去 | `web/src/components/nav/Sidebar.tsx` 品牌行加 `onToggleCollapsed` 与 «/» 按钮，title 写明 Ctrl+B；`web/src/App.tsx` 接上 |
| 抽屉关闭时仍压住中列 | 700px 视口下 `elementFromPoint(12,450)` 命中 `nav-scroll`：抽屉 `absolute left:0 z-index:71` 且 visibility 仍是 visible，没有遮罩也没有入口 | `web/src/components/frame/frame.css`：关闭态 `translateX(-100%)` + `visibility:hidden`（visibility 延迟 180ms 等滑出走完），**保持挂载**所以草稿与滚动不丢；`web/src/components/frame/AppFrame.tsx` 在关闭态渲染可见的 ☰ 入口 |
| 抽屉模式中列被挤歪 | 中列 x=12 w=688，而不是 0/700：`.frame-centre` 沿用 `grid-column:2`，单列网格里生成隐式轨道，空的 1fr 第 1 列抢走自由空间 | 抽屉模式下中列改占第 1 列并留 44px 给入口按钮；右栏移出网格流（absolute、宽 0、hidden）但**不卸载**，portal 目标常驻 |
| 导航列露底 + 双边框 | 导航写死 232px，外壳轨道 280px，右侧露出 48px 底色，且导航与列各画一条边线 | `web/src/styles/shell/nav.css` 宽度改 100%、去掉自己的 border-right（边线归 `.frame-sidebar`）；修后实测 nav 279px + 1px 列边线 = 280px，导航自身 border 0 |

第一轮另外三条 FAIL 是**探针自己写错了期望**，产品是对的，记下来免得下一个人重犯：开右栏后立刻量宽度会量到 180ms 过渡的中途（要等两次相等且 ≥300 的读数）；右栏手柄是右栏的**左**边缘，所以 ArrowRight 是把分隔线往右推＝右栏变窄 24px，ArrowLeft 才是加宽；拖拽加宽有封顶 `viewport - sidebar - CENTER_MIN`（1400-280-400=720），这正是搬过来的让位规则，不是拖拽失灵。

修后同一份探针 **53 PASS / 0 FAIL**。三个功能缺陷各补了会在旧代码上失败的单测（Sidebar 2 条、AppFrame 3 条）；抽屉几何与 48px 露底只有真机能验，单测覆盖的是「那个按钮/类名在不在」。

### 4.2 亮色审计抓到的两个（已修）

新搬进来的 CSS 里只剩两处硬编码颜色，都在抽屉上，而且**只在亮色主题下才错**：

| 位置 | 修前 | 修法 |
| --- | --- | --- |
| 抽屉边影 | 写死 35% 黑，亮色页面上像打了个洞 | 新增 `--shadow-drawer` 令牌（亮 18%、暗 50%），三个主题块各一份 |
| 抽屉遮罩 | 用 `--bg-sunken` 加 opacity .6；亮色下 sunken 是近白，于是遮罩是一层**白纱**而不是压暗 | 改用 `--scrim`（自带 alpha：亮 35% 黑、暗 55% 黑），去掉 opacity |

其余新 CSS（nav、header、settings）零硬编码颜色。探针补了两条只有真机能验的断言：亮色下遮罩的计算色必须是暗的且 opacity 为 1，边影的 alpha 不超过 0.2。

### 4.3 复跑冒出来的两个：判明为瞬时，但顺带修了一个真缺口

after4 复跑 **54 PASS、2 FAIL**：头部切换器读到「未记录」，而同一会话服务端 `detail.workbench=writing`；停靠的文件树里出现 `Failed to fetch`。两个带 Network 抓包的诊断探针（对已有会话开关右栏 5 轮、完整新建流程再开关 3 轮）都是 **0 失败请求、0 console 错误**，切换器在 **294ms** 后落定——那两条是瞬时的，不是确定性缺陷。限流也排除了：`crates/server/src/http/ratelimit.rs` 只对写事件的轮次 POST 计费，且返回正规 429 带 retry_after，不会掐连接。

但顺着查出一个真缺口，两处都修了：

| 位置 | 问题 | 修法 |
| --- | --- | --- |
| `web/src/state/workspace/workbench.ts` 的六条读路径 | `isTransientFailure`（`web/src/api/core/client.ts:69`）只被会话 store 用，工作台 store 一次都不重试。服务器每个响应都 `Connection: close`（`crates/server/src/http/server.rs:541`），浏览器从池里挑到已被关掉的 socket 就抛 TypeError，面板从此死在 `Failed to fetch` | 六条读（listDir、readFile、listDiff、readDiff 两处、searchFiles）全部包进 `attempt()`，阶梯 400、1200、3000ms，可经 `WorkbenchOptions.retry` 注入假时钟；只有可自愈的失败才重试，404 立刻报 |
| 会话头部与切换器 | 详情还没读回来就写「未记录」，是一句过早的断言（`connecting` 说的是 socket，不是详情） | `SessionView` 用 `session === null && loadError === null` 当 loading，两处写「读取中…」；**切换的 201 已经给了事实时不许被盖回去**（`pending = loading && !recorded`） |

判据：`state/workspace/workbench.ts` 新增 4 条（树重置一次后自愈、404 不等延迟、文件读重置一次仍打开、改动列表也重试）；两条旧用例改成注入零延迟阶梯，断言没放松，还多钉了「读 4 次」。`WorkbenchPicker` +2、`SessionHeader` +2。组件用例「失败的 diff 读要留下消息＋重试按钮」的等待从 2000ms 放宽到 6000ms：500 现在先走约 4.6s 的阶梯，消息才落到面板；那条现在真跑 4685ms，断言一条没减。

探针也改了两处自己的毛病：创建后等切换器落定再断言（头部标题来自路由 id，「header 存在」不等于「详情已落地」），开右栏后等树真的列出文件再断言，并加一条「树里不许留下 Failed to fetch」。

### 4.4 阶段二三四（停靠 chrome、手稿页、完整设置页、过程三档）集成时抓到的三个（已修）

这一轮是并行做出来的：停靠 chrome、手稿页、完整设置页、转录过程三档各由一条独立任务实现，再合成。合成之后门禁与真机各抓出东西，三个都是真缺陷，都带一条会在旧代码上失败的判据：

| 位置 | 问题 | 修法 |
| --- | --- | --- |
| `web/src/components/settings/SettingsPage.tsx` | 从 `../api/core/types.ts` 取 `HeaderVersion`，而它导出自 `../api/core/protocol.ts`；另有一个只当依赖用、从不被 set 的 `healthSeq` 状态。`tsc` 报 TS2305 与 TS6133，`vite build` 报 MISSING_EXPORT——构造期就断，页面根本跑不起来 | 拆成两行 import（值从 protocol、类型从 types）；删掉那个状态，`health` 初值直接 loading，effect 依赖写 `[]` 并注明「版本没有重试按钮，加一个永远不会被调的 setState 只是噪音」 |
| `web/src/state/manuscript/manuscript.ts` | 新建手稿到不存在的目录时，页面原样显示服务器的 `not_found: no such file or directory`。准确，但对着写小说的人没法照着做——服务端是有意不替新文件造目录的（`crates/server/src/workspace/workspace_route.rs:409` 注明往不存在的目录存盘多是路径打错） | 新增 `createErrorMessage(path, error)`：404 时先说「目标目录不存在（<dir/>）」，再说服务器不会替新文件建目录、可以先在「文件」页建好目录或换一个已有目录，最后**把原始错误原样留在括号里**（判据钉住三件事，包括原文不许丢） |
| `web/src/state/workspace/workbenches.ts` + `SettingsPage` + `App` | 工作台目录的读**一次都不重试**，而设置页把空清单直接画成「这个服务器没有内置工作台」。服务器每个响应都 `Connection: close`，一次 socket 重置就把网络失败说成服务器的事实——与 store 里 `loaded: false` 存在的理由正好相反 | 目录读接上与会话 store 同形的重试阶梯（400、1200、3000ms，可经 `WorkbenchesOptions.retry` 注入假时钟，401/404 这类不会自愈的立刻报）；`SettingsPage` 加 `packsError` 与 `onRetryPacks`，空清单**且有原因**时画错误 + 重试，空清单**无原因**时才说还没读到 |

真机上这两条探针现在全过：停靠与手稿 **31 PASS / 0 FAIL**，设置页与过程三档 **22 PASS / 0 FAIL**。第一轮各有一次失败，都是探针自己的问题：退出全屏后立刻量中列，读到 180ms 过渡中的 0 宽（改成等中列有宽度）；`data-fullscreen` 为假时属性是被**移除**而不是写成 `'false'`（改成判断不等于 `'true'`）。

探针读数（都是实测，不是描述）：编程包自动开右栏且 tab 条是 `files,terminal`；全屏后网格从 `280px 490px 630px` 变成 `280px 0px 1120px`，中列 0 宽但内容仍然挂着（关掉全屏不丢滚动与草稿）；关右栏后 `dock-panel` 还是同一个 DOM 节点；写作包自动开到 `manuscript`；手稿字数显示「16 字 · 3 行」，保存后磁盘字节与编辑器逐字相同；切回编程包 tab 条换成 `files,terminal` 而手动开着的右栏不被撤销。设置页：六节 `appearance,process,workbenches,capabilities,sandbox,about` 都在；字号填 18 之后 `html` 上是 `--haijiawe-font-size-text=18px`、localStorage `haijiawe.ui-theme` 记 `{text:18,code:11,terminal:13}`、会话页 `body` 与 `.composer-input` 的计算字号都是 18px，恢复默认回 14px；过程三档默认 `standard`，点 `brief` 翻转；**沙箱节可用控件计数 0**（`input,select,textarea,[contenteditable],button` 全无）；版本从 `/healthz` 读到 `0.0.0-dev`。

### 4.5 用户指着截图说「UI 做的不对」——判明的是六处，不是观感（已修）

前面几轮搬的是 DSH 的**骨架**：列宽常量与 `computeColumns`、三层令牌、三列外壳与右栏轨道。但中列、左栏、composer 的**内容与排版**沿用了 haijiawe 原来那份「事件日志调试视图」，DSH 的 chat 呈现层没有搬。所以框架像 DSH、里面不像——这就是「做的不对」的准确说法。对着 1400×900、右栏开着的真机截图逐处对到源码，六处都有根因：

| 看到的 | 根因 | 修法 |
| --- | --- | --- |
| 左栏十几条会话全是截断的 `s_…` | `crates/protocol/src/protocol.rs` 的 `SessionSummary` **没有 title 字段**，`Sidebar.tsx` 直接把 id 当标题画 | 服务端从日志折标题：第一条**压完空白后非空**的 `user/message`，空白压成一个空格、按 **60 个 Unicode 字符**截断补 `…`；`title` 带 `skip_serializing_if`，**只进 HTTP 面**——WS 快照的 session 冻成八键 `StreamSession`（见下），所以 `tests/conformance/cases/ws/` 一个字节没改；左栏与头部画标题，无标题才退回 id。契约 §4.2/§4.4/§4.8 双语同步 |
| 没发过消息的会话，中列只有一句「这个过程档位下没有可显示的内容——共 1 行事件都收在更细的档位里」 | `Transcript.tsx` 的空态判据是「有没有事件」而不是「有没有消息」，`session/start` 也算一行，于是「会话还没消息」被说成「档位藏了内容」 | 拆成纯函数 `emptyStateOf(rows, shownCount)` → `no-events / no-messages / detail-hidden`，第二种说「这个会话还没有消息。在下面发一条开始。」 |
| 输入框只剩约 190px、占位文字折两行 | `styles.css` 的 `.composer{display:flex}` 把 textarea 与两个按钮塞在同一行，右栏一开中列只剩 480px | `styles/chat/composer.css` 覆盖成上下两段：textarea 整宽独占一行，工具条左附件右发送；占位改短，快捷键全文进 title 与小字 |
| 「工具」面板常驻底部一大段「本次会话还没有 llm/call 事件…这里不做任何猜测」 | 写给调试者的解释被当成了界面主体 | 默认收起成一行摘要（「工具 · N 个」/「工具 · 还没有发起请求」），长解释与清单**一句未删**，折进 details |
| 右栏空态也是一整段说明书 | 同上 | 一句话 + 折起的「保存与改动是怎么回事」 |
| 每行都有分隔线、行首是等宽小字，整体像日志表格 | `.row{border-bottom:1px solid …;max-width:1100px}` | `styles/chat/chat.css`：内容列 **748px 居中**、去分隔线、行距分级 **4/12/16px**（同组/响应段/用户新请求与轮边界）、用户气泡右对齐上限 `min(列宽×0.702, 82%)`；序号与事件类型只在详细档出现 |

顺带修掉一个既有 bug：`StatusBar.tsx` 原来拼 `conn-在线` 这种中文类名，`styles.css` 的 `.conn-live/.conn-connecting/.conn-resyncing` 一条都匹配不上——连接颜色从未生效。改用英文键后那三条规则第一次真正起作用。

两个刻意的取舍要说清：行距落在 `.row-wrap` 的 inline `paddingTop` 而不是 `.transcript` 容器的 padding，因为 `maxScrollTop()=totalHeight−viewportHeight`，容器 padding 在 totalHeight 之外会把贴底与锚定算错；DSH 的 steering 批次 44px 间距**没有挂点**——haijiawe 的 row kind 里没有这个概念，要做得先在投影层引入，属后续。

还有一处是修标题时撞出来的契约问题：WS 快照与 HTTP 列表原本共用 `SessionSummary`，加 `title` 会让 `tests/conformance/cases/ws/` 八份冻结语料的逐字节比对全红。语料按法则是只读的，所以**不重录语料**，而是把快照的会话对象单独冻成 `StreamSession`（id/createdAt/updatedAt/status/lastSeq/turns/workspace/model 八键，`crates/protocol/src/protocol.rs`），HTTP 面继续用带 title 的 `SessionSummary`/`SessionDetail`。代价是两个面两种形状，收益是冻结判据继续冻着它该冻的东西；新判据 `tests/ws/src/lib.rs` 的 `snapshot_session_stays_frozen_while_http_gains_title` 同时断言快照无 title 而 HTTP 列表有。客户端因此必须**合并**快照而不是整体替换（`web/src/api/core/stream.ts` 的 `applySnapshot`），否则会把 HTTP 读到的 title/workbench 冲掉；标题的新鲜度靠 `sessionStore` 见到首条 `user/message` 且当前无标题时补读一次 detail。


### 4.6 把 DSH 的聊天呈现组件真搬进来（切片，已修）

用户问「dsh 那边能不能做成组件搬过来，编程语言不合适就重构」。答案是语言从来不是障碍：两边都是 TypeScript + React 19。真正的障碍是**框架缝**——DSH 的呈现组件挂在 cordis 依赖注入、slots 插槽协议和它自己的 conversation store 上。所以这一轮搬的是一个**真切片**：呈现层逐字搬，框架缝重写成本地 shim，容器层不搬。

逐字搬进 `web/src/vendor/chat/`（MIT，LICENSE 随目录）：`chat/AssistantMarkdown.tsx`、`chat/ReasoningRow.tsx`、`chat/UserContent.tsx` 与它们的 `*.module.css`、`chat/MessageItem.module.css`、`chat/accessibility.module.css`、`markdown-labels.ts`、`reasoning-text.ts`。只重写 import specifier，组件逻辑一行没改。

重写的缝（都在 `web/src/vendor/chat/` 下，文件头写明是 shim 不是原版）：`shims/primitives.tsx`（MarkdownText 复用 haijiawe 自己的零依赖 markdown 解析器、JsonBlock、TextShimmer、DisclosureRow、FileTypeIcon、fileSizeText、UserMessageBubble——最后一个是 `display:contents` 的空壳，因为气泡的 chrome 归 haijiawe 的 `.user-bubble`）、`shims/slots-types.ts`、`shims/workspace-path.ts`（`fileMediaUrl` 只认 http(s)/data/blob，本地路径返回 undefined，不假装能取）、`contract/nodes.ts`/`contract/slots.ts`/`contract/snapshot.ts`（裁到切片用得到的子集；DSH 原版 snapshot 是 observable store 中心，搬不动也没必要）。haijiawe 侧的接线在 `web/src/components/transcript/chatSeats.tsx`（稳定的 `t` 中文字典、`useDisclosure`、`usePresentation`、`renderSlot`、`renderFactorySlot`、`loadImage`）与 `web/src/state/transcript/chatNodes.ts`（row → DSH 节点形状的适配器）。

刻意没搬：`ChatView`、`use-chat-viewport.ts`（51KB）、`@tanstack/react-virtual`。haijiawe 已有手写虚拟化与滚动锚定且被测试钉住，换容器层风险大收益小；切片的组件是纯 props 驱动，正好能坐在 haijiawe 现有的 `.row` 外壳里。集成点只有 `TranscriptRow.tsx` 的 user/assistant 两个分支。

顺带给 haijiawe 的 `Markdown.tsx` 加了**可选** `fenceLabels` prop：代码块工具条（语言标签 / 换行 / 复制），不给时行为逐字不变——DSH 的 MarkdownText 要靠它画工具条，而 haijiawe 原来的 fence 没有。零新增 npm 依赖。

适配器的诚实限制：haijiawe 的日志投影里**没有 reasoning 行**，所以 `ReasoningRow` 这一轮只有单测直渲、真机暂无挂点；附件在 `rows.ts` 里只折成 label 字符串，所以 `UserContent` 的文件卡/图片卡路径同样只有单测覆盖，真机附件事实仍画在 row-meta。两条都写进 §5 与 §7，不假装接上了。

### 4.7 第二批切片：消息动作、压缩标记、运行时钟（已修）

用户接着问「dsh 的都搬过来了吗？按理前端 UI 可以用 ts」。答案是**没有**——切片一只覆盖了消息正文的三种呈现（assistant markdown、reasoning、user 气泡）。DSH 聊天里还能看见的三件东西按同样办法搬了第二批，全部落在 `web/src/vendor/chat/`（同一份 MIT，LICENSE 随目录）：

| 文件 | 是什么 | 搬的时候改了什么 |
| --- | --- | --- |
| `chat/MessageIconActions.tsx`、`MessageIconActions.module.css` | 用户/助手消息下方那条图标动作（复制、可选分支、可选时间） | 只重写 import；分支按钮在 `onBranch` 未传时整颗不渲染（原文如此，不是我们加的判断） |
| `chat/CompactionItem.tsx` | 上下文压缩标记（可展开的摘要卡） | 只重写 import；节点形状裁成 `CompactionSummaryNode` |
| `chat/RunningStatus.tsx`、`RunningWhaleTail.tsx` | 回合进行中的「正在思考 1分03秒」与蓝鲸尾巴动画 | 只重写 import；同时搬入它依赖的 `assets/running-whale@2x.png`（21.6KB，mask 图） |
| `chat/message-chrome.ts`、`chat/use-calendar-day.ts` | 时长/时刻格式化与「今天/昨天」判定 | 逐字 |
| `chat/ChatView.module.css` | 只取 `.running*` 这一组规则（整份 14.8KB 原样入库，用得到的是一小段） | 不搬 `.column`/`.flowItem` 等容器规则 |

框架缝的增量都在 shim 里，不在搬进来的文件里：`shims/primitives.tsx` 补了 7 个 16×16 自绘图标（复制/对勾/分支/API/上下箭头）、`Tooltip`（用原生 `title` 承载，`openOnClick` 只记成 data 属性——没有浮层定位层）、`useClipboardCopy`（`navigator.clipboard.writeText`，1.5s 复位，失败不假装成功）；`shims/slots-types.ts` 把 DSH 的 `ClockTranslate` 换成本地的 `Translate<K>`（原版参数是 `Record<string,string|number>`，用 `Readonly<Record<string,unknown>>` 会在 `t('chat.deepDivingFor', { duration })` 上 TS2345）；`contract/nodes.ts` 加 `CompactionSummaryNode`。

接线三处：`web/src/components/transcript/TranscriptRow.tsx` 在用户气泡后与助手正文后各挂一条 `MessageIconActions`（`data-clock="start"/"end"`，`text` 是这一行的原文，**不传 time**——时刻仍由 `row-meta` 画，避免同一行出现两个时钟）；压缩行原来的 `<details class="compressed-summary">` 换成 `CompactionItem`，外层「摘要已替换 序号 …（N 条记录）」那条 note 保留（被既有测试钉住）；`web/src/components/session/SessionView.tsx` 从 `state.rows` 倒序找最后一个 `kind==='turn' && phase==='start'` 的 ts 作为 `startTime`，在 `Transcript` **之后**渲染 `RunningStatus`——刻意放在虚拟化列表外，因为它不是日志里的一行，塞进去会打乱「第 n 行 = 第 n 条记录」的对应。断开连接时 `paused`，时钟停住而不是继续走。

这一轮真机探针抓到一个真缺陷（我自己的 CSS，不是搬来的组件）：`[data-chat-running]` 原本只写了 `max-width` 加 `margin: 0 auto`。`.screen` 是 flex 容器，**交叉轴上的 auto 外边距会让这一项按内容收缩**——实测盒子只有 90×40 并居中（x=480），而 DSH 里它占满整列、内容贴列左、顶部那条分隔线横贯整列。修法是显式 `width: 100%` 再加列宽上限（`web/src/styles/chat/chat.css`，注释写清为什么不能只靠 auto 外边距）。修后同一份探针读数：盒子 490×40 与列同宽同左（x=280）、内容 x=280、分隔线宽 490、a11y 标签 1×1、可见标签只有一条「正在思考 1秒」。

### 4.8 第三切片：回合结构、过程折叠与回合尾（已修）

用户问「dsh 的都搬过来了吗」之后又补一句「把 dsh 先搬过来吧」——前面两批搬的是消息级别的三种呈现与动作条，聊天列本身的**结构**还是 haijiawe 自己的事件日志排版：一行一条记录、工具调用与 `llm/call` 平铺。DSH 的形状是「一轮 = 一条可折叠的过程 + 回答 + 一行回合尾」，这一轮把结构搬过来，仍不搬平台（`ChatView` 的滚动与折叠动画依赖 `use-chat-viewport` 51KB 与 `flow-motion` 22.9KB，见 §7）。

| 文件 | 是什么 | 做的决定 |
| --- | --- | --- |
| `web/src/state/transcript/chatEntries.ts`（新） | 把行投影成条目：`row` 或 `process`，附带该轮的回合尾 | 纯函数，无 DOM；`turn/start`、`turn/end` 只作结构，非详细档不画；同一轮的 `tool`、`event` 行折成一个 `process`，key 取该组第一行的 key（追加工具不换 key，虚拟化不会重挂）；回合尾只挂在该轮最后一条上 |
| `web/src/components/transcript/ChatFlow.tsx`（新） | 按条目渲染 | 过程头按工具动词去重（`读取文件、编辑文件 · 3 次`），动词表收 haijiawe 真实工具名（`fs_*`）与 DSH 风格别名；未收录的工具露原名，不猜；展开体 `max-height: min(400px, 50vh)` 可滚 |
| `web/src/state/transcript/rows.ts` | `AssistantRow` 加 `usage`、`durationMs` | 从 `assistant/message` 的 payload 解析，缺失就不写字段——不编 0 |
| `web/src/components/transcript/Transcript.tsx` | 虚拟化单位从「行」改成「条目」 | `chatFlow(rows, detail)` 的结果进虚拟化器；行距仍由条目的首/末行算，所以 4/12/16 分级不变 |
| `web/src/components/transcript/TranscriptRow.tsx` | 非详细档不再画「你/助手 + 时间」那行 | DSH 的用户气泡没有标签也没有时间戳；附件名改挂在气泡下方（详细档仍在 meta 里）；助手非详细档只在 `stopReason` 不是 `end_turn` 或流式未完成时画备注 |
| `web/src/styles/chat/chat.css` | 追加 `.chat-process*` 与 `.chat-turn-tail` | 过程头 24px 行高、`--alias-label-tertiary` 色、hover 变 secondary、呼吸点在跑动时替代箭头、展开体 4px 子间距；回合尾 12px muted |

真机探针（`verify-slice3.mjs`，Edge headless + CDP，端口 9487）按「先跑起来再断言」的顺序抓到三处真缺陷，每一处都是先读到数字才判明的：

1. **直播中的会话一行都不画**。日志已经 17 行、界面 `rows:0`，而空态那句还能报出「共 17 行事件」——两条线索对不上。根因是 `sessionStore` 发布的 `rows` 是累加器内部那个数组（`push` 进去，身份不变），`useMemo([rows, detail])` 于是永远命中第一次渲染的空结果。修法是把 `rowKeys` 也放进依赖并在注释里写明它是新鲜度信号、不是数据。补了一条回归测试：`accumulator.rows` 身份不变、`rerender` 之后用户行必须出现。
2. **过程头露出 `fs_write`**。动词表只收了 DSH 风格的 `read/write/edit`，而 haijiawe 的内置工具是 `fs_` 前缀。补齐之后同一个会话读作「写入文件 · 1 次」。
3. **「2 条回复」配一句回答**。模型「决定调用工具」的那一步是一条正文为空的 `assistant/message`（`stopReason: tool_use`），它被画成一个空气泡、还被算进回复数。现在在投影阶段跳过：同一件事工具卡已经说清楚，DSH 也不把它画成消息。

另有两条是噪声而不是功能，同样只凭读数判明：

- `session/start` 这类**单独一条事件行**被折成了「1 条过程记录」的折叠头：既没说做了什么，又要读者点一下才看到一行本来就只为详细档存在的记录。改成「没有工具行的过程组不折、行直接铺开」。
- `.row` 的**分隔线没消失**：探针读 `border-bottom-style` 一直是 `solid`。根因不是选择器优先级，而是 `chat.css` 在 `ChatFlow.tsx` 里也 `import` 了一次，模块求值顺序把它排在 `styles.css` 之前（`main.tsx` 第 11 行的注释警告的正是这件事）。A/B 实测：带组件内 import 时打包产物里 chat.css 在字符 **31391**、styles.css 在 **57457**（覆盖失效）；删掉后 chat.css 在 **85772**、styles.css 在 **55297**（覆盖生效，探针 `borderStyle` 变 `none`）。修法是只让 `main.tsx` 按顺序引一次。

探针最终 **23 PASS / 0 FAIL**，读数：标准档过程头「写入文件 · 1 次」、`aria-expanded=false`、展开体不在布局里；回合尾「1 条回复 · 1 次工具调用 · 100 毫秒 · 1.2k tokens」四段齐全；标准档「你/助手」chrome 计数 0；中列宽 490px 与 `.transcript-shell` 相同（748 是上限，右栏开着时可用宽度就这么多）；`.row` 的 `border-bottom-style` 是 `none`；点开过程头 → 展开体 1 行工具卡、再点收起；切详细档 → 过程组默认展开、事件行 11 条直接铺开、没有任何「N 条过程记录」的折叠头。截图 `slice3-01-collapsed.png`、`slice3-02-expanded.png`、`slice3-03-verbose.png` 落在树外临时目录。

### 4.9 第四切片：过程组换成 DSH 原件（真搬，不是照形状重写）

§4.8 写完的第二天用户问：「你是直接把组件搬过来的还是自己重构写的？搬过来呀」。答案是后者——那一轮的过程头与展开体是我照 `ChatGroupSeat` 的形状自己写的（`ChatFlow.tsx` 里的 `ProcessDisclosure` 加 `chat.css` 里一份复刻的 24px 头样式）。这一轮把它换成真件。

从 `app.asar` 里解出的是 TypeScript 源码（`dsh-client-ui-chat` 154 条，含 `src/client/**`），所以「搬」是逐字复制加只改 import，没有反编译。读 asar 要用 `@electron/asar` 的 `listPackage`/`extractFile`：`7z` 打不开它，普通 `fs` 报 ENOENT，而且路径必须用反斜杠形式（正斜杠会报 was not found in this archive）。

| 文件 | 来源与处理 |
| --- | --- |
| `web/src/vendor/chat/chat/ChatGroupSeat.tsx` + `.module.css` | 逐字复制；`@deepseek-ai/dsh-client-ui-*` 全部改到本地 shim/contract |
| `web/src/vendor/chat/chat/ChatNodeSeat.tsx` | 逐字复制；叶子仍回落到本树的 `TranscriptRow`（见下） |
| `chat/{use-disclosure,use-process-scroll,use-scroll-follow,flow-motion,step-process,render-entry,searchable-hidden}.ts` | 逐字复制；`flow-motion` 只用到 `hiddenOrCollapsing` |
| `contract/{chat-nodes,group-tree,turn-process,store,snapshot,assistant-content,process-groups,conversation,chat-business}.ts` | 前四个逐字复制；`conversation.ts` 与 `chat-business.ts` 是手写子集（DSH 那两份来自完整会话包，含我们没有的投影引擎） |
| `shims/{store,values}.ts` | 手写：`defineStore`/`createSnapshotStore`/`useSnapshots` 与 `assertNever`。DSH 的 `dsh-client-store` 与 `dsh-util-values` 不在 asar 里 |
| `shims/primitives.tsx` | 追加 11 个图标（`IconChevronUp`/`Browse`/`Search`/`Edit`/`Code`/`Globe`/`AgentPreset`/`Plan`/`Question`/`Sparkle`/`ContextInjection`，均 Outline 后缀）。`dsh-client-ui-primitives` 整个包不在 asar 里，设计系统只能是我们的 |
| `web/src/components/transcript/ChatProcessGroup.tsx`（新） | 适配层：把一轮的工具/事件行包成 `ProcessGroupData` 加 `members`，给 `ChatGroupSeat` 喂四个钩子替身（`useChatNodeProcess` 恒 `undefined`、`useChatNodeBottom` 恒 `false`、`useStore` 读常量 `{turnProcesses: []}`、`actions.setTurnProcessOpen` 空实现），`renderSlot(conversation.chat.node)` 用 `node.key` 取回本树的行 |
| `web/src/components/transcript/ChatFlow.tsx` | 删掉自己写的 `ProcessDisclosure`/`processLabel`/`TOOL_VERB`（约 1550 字符）；过程分支改为渲染 `ChatProcessGroup` |
| `web/src/styles/chat/chat.css` | 删掉复刻的 `.chat-process*` 一整块（过程头/体/呼吸点/展开间距），只留三件原件做不到的事 |

三处只能是我们写的适配，写清理由：

1. **收起状态的替身**。DSH 用 `flow-motion` 的高度动画把 body 折掉；我们没搬那个引擎，所以用一条 CSS：`[data-step-process]:has(> div > button[aria-expanded=true]) > [data-step-process-body] { display: block }`，其余情况 `display: none`。**代价**：收起的组 body 仍在 DOM 里（真机读数 `bodyRows:1` 而 `bodyVisible:false` 就是这个组合）。这与 DSH 一致（它也不卸载 body），但意味着「DOM 里有」不再等于「读者看得见」——`Transcript.test.tsx` 因此改成顺 `aria-expanded` 判可见性，不能再拿 `querySelector(.row-tool) === null` 当收起判据。
2. **详细档改成 DSH 的 flat**。DSH 的 `stepGrouping` 有 `collapsed`/`history`/`flat` 三态，flat 就是「不折、成员直接铺开」。haijiawe 的详细档承诺「画出日志里每一行」，再折一层与承诺相反，所以 `ChatFlow` 在 verbose 下不走 `ChatProcessGroup`。标准档仍是 `collapsed`。
3. **整回合折叠不接**。DSH 的 `foldCompletedTurns` 与过程折叠是两套机制，haijiawe 的档位在 `state/transcript/rows.ts` 里已经做完，两层同时生效会互相打架。适配层把 `useChatNodeProcess` 恒返回 `undefined`，让 `ChatNodeSeat` 的 `processWindowReady` 为 false、成员永远渲染——这正是「只借它的过程组，不借它的回合折叠」。

标题措辞也随之换成 DSH 的 `processTitle`：它只报**活动**（读/写/编辑/命令/搜索等），不报次数。§4.8 里「写入文件 · 1 次」那个「· 1 次」是我们自己加的，DSH 没有，这一轮去掉了。

tsc 从 13 条收到 0 条，其中只有一类是真问题：React 19 把 `useRef<HTMLDivElement>(null)` 的类型定成 `RefObject<HTMLDivElement | null>`，而从 DSH 抄来的签名是 `RefObject<HTMLDivElement>`。改的是签名（`contract/slots.ts` 的 `UseGroupAction`/`UseGroupHeaderAction`、`use-process-scroll`、`searchable-hidden`、`flow-motion`），不是往调用处塞非空断言。另有一条 `TS6192`：`declare module` 块是独立作用域，看不见文件顶层的 `import`，改用内联 `import(./chat-nodes).AssistantChatData` 才对。

真机探针（同一脚本 `verify-slice3.mjs`，端口换 9492）**23 PASS / 0 FAIL**。读数：标准档过程头文本「写入文件」（不含「· 1 次」、不含 `fs_`）、`aria-expanded=false`、`bodyVisible=false` 而 `bodyRows=1`；点开得到 `aria-expanded=true`、`bodyVisible=true`、展开体 1 行工具卡；再点收起；切详细档得到 `[data-step-process]` 计数 **0**、`.row-tool` 直接 1 行、事件行 11 条、你/助手 chrome 回来。截图 `slice3-01-collapsed.png`/`slice3-02-expanded.png`/`slice3-03-verbose.png`。
### 4.10 第五切片：回合尾换成原件，批 1 的其余七件先落盘

用户 m10537 决定「先把可见 UI 22 件搬完再测」，于是照 DSH 的形状继续搬，不做自己的近似件。

**这一批落了什么**（都在 `web/src/vendor/chat/chat/`，逐字复制、只重写 import）：

| 文件 | 是什么 | 接进来了吗 |
| --- | --- | --- |
| `TurnTailNodeView.tsx` + `.module.css` | 回合尾：动作条 + 特性槽 | 是（见下） |
| `TurnUsagePanel.tsx` + `.module.css` | 详细档的逐轮用量面板 | 是（经由回合尾） |
| `stat-dialog.ts` + `.module.css` | 用量面板里那个统计弹层 | 是（被用量面板用） |
| `token-format.ts` / `turn-assistant.ts` | 数字与助手正文的共享格式化 | 是（被上面几件用） |
| `TurnProcessNodeView.tsx` + `.module.css` | 整回合的过程折叠头 | 否（整回合折叠没接，见 §5） |
| `TurnTriggerNodeView.tsx` + `.module.css` / `turn-trigger.ts` | 回合触发回执 | 否（等 MessageItem 那一批） |
| `ContextBody.tsx` (593 行) + `.module.css` | 上下文正文的六种 form 渲染 | 是（被触发回执与上下文行共用） |

**契约与 shim 补了什么**（不补就编不过，补的都是形状不是行为）：

- `contract/conversation.ts`：`ContextMessageNode` 的 `content` 从字符串改成块数组（原件按块判 `type !== 'text'`），`form` 显式可为 `null`；`AssistantMessageNode` 补 `seq`、`messageId`（回合尾要用它算「后面还有没有内容」）；`ConversationTurn.start` 改成可选（未开始的一轮没有它）。
- `contract/slots.ts`：`ChatNodeViewProps` 把 `openFile` 与 `forkAt` 变成必需（原件直接调用，不给就是崩）；`TurnTailOwnerProps.turn` 改成回合对象而不是轮号；补 `UseChat`/`UseAccess`/`UsePerformanceUsage` 三个注入面。
- `contract/chat-business.ts`：`ChatNodeDataMap` 从 4 个 kind 扩到 7 个（加 `turn-tail`、`turn-trigger`、`turn-max-tokens`）。没有这一步，所有读 `node.data.*` 的原件都被当成 `unknown`。
- `shims/primitives.tsx`：图标工厂接受 `className`（原件给活动图标传类名做交叉淡入），补 10 个图标，补 `useDismissOnOutsidePointer`。
- `shims/locale.ts`：只给 `NS` 与 `ChatKey` 两个类型。DSH 那张 92KB 的键表没有搬——键值由 `components/chatSeats.tsx` 的中文字典提供。
- `web/tsconfig.json`：`target`/`lib` 从 ES2022 提到 ES2023，因为原件用了 `Array.prototype.findLast`。这是唯一一处为了让原件编译而动的构建配置。

**接线（这一批唯一改了产品行为的地方）**：

`web/src/components/transcript/ChatTurnTail.tsx` 新建，把「本轮的条目」投影成原件要的两样东西：一个 `turn-tail` 节点（带 `closing` 与 `tokenUsage`）和一份只覆盖这一轮的最小 `ChatSnapshot`。快照是投影的另一种形状，不是第二份真相——它只回答原件问的两个问题：这一轮有哪些节点、最后一条是什么。

`components/transcript/ChatFlow.tsx` 里原来那行 `<div className="chat-turn-tail">` 改成原件的宿主槽内容：小结文案仍是我们写的（`conversation.chat.turnTail` 槽就是给宿主填的），动作条与用量面板归原件。

**顺手纠正一个说法**：之前把 `dsh-client-ui-conversation` 等包判成「asar 里没有」，是错的——它们在。错的是结论：从 chat 契约做 import 闭包 BFS 会拉到 **299 个文件 / 2.47M 字符**（各包的 `index.ts` 桶文件把整个平台拽进来）。契约层继续用手写子集是选择，不是无奈。

### 4.11 批 5–7：MessageItem、用户/助手行接线、流程容器

**这一批落了什么**（都在 `web/src/vendor/chat/chat/`，逐字复制、只重写 import）：

| 文件 | 是什么 | 接进来了吗 |
| --- | --- | --- |
| `MessageItem.tsx` (411 行) + `.module.css` | 用户气泡、引导气泡、本地提交回声、重试行、回合错误、超限提示、未知节点 | 是（用户行） |
| `AssistantNodeView.tsx` | 助手节点的渲染器：流式/已结算/被中断三态都走它 | 是（助手行） |
| `ChatFlow.tsx` | 流程容器：条目 → 节点座位/过程组座位，待提交输入、运行时钟、空过程头的插入顺序 | 否（已编译，等整屏接线） |

**契约与 shim 补了什么**（都是原件真读到的字段，不是猜的形状）：

- `contract/conversation.ts`：`UserMessageFacts`/`UserMessageBlock`/`UserMessageNode`/`SteeringMessageNode`、`TurnErrorNode` 收成正文形状、`UnknownSurfaceNode`、`ModelRetryNode` 的 `retry`/`failure`。
- `contract/slots.ts`：`conversation.chat.user.content` 工厂槽、`renderSlotChain`（消息来源插槽没有插件宿主时交回 fallback）、`ChatNodeSlotInjected` 收下 `renderFactorySlot`（原件是槽运行时给的，放 owner 上编不过）。
- `shims/session-controller.ts`（新建）：`PendingSubmission` 补 `requestId` 与 `transcript` 放置位——原件用它区分「本地回声」与「服务端回执」。
- `contract/nodes.ts`：`UserContentInput` 从索引签名收成 `{ interactive?: boolean }`；索引签名会让 `Pick` 出来的成员全部变成必需。

**接线**：

- `web/src/components/transcript/ChatUserMessage.tsx`：用户行翻成 `user` 节点交给 `UserMessageNodeView`。气泡、动作条、时间都由原件画；之前手写的那一版多出「你 + 时间」两条元信息，现在只在详细档保留（那是调试信息，不是聊天内容）。
- `web/src/components/transcript/ChatAssistantMessage.tsx`：助手行翻成 `assistant-step` 节点交给 `AssistantNodeView`。`usage`/`durationMs` 只在日志里真有的时候交出去，没有就不编 0。

**两处诚实的缺口**（写在代码注释里，也记在 §7）：

- 正文文件提及需要「路径解析 + 右键菜单」两条宿主通路，本树还没有，`fileMentions` 交回 `undefined`，原件此时按纯文本渲染。
- 助手行的回合归属说成会话级：投影层不保证每行知道自己是第几步。

**一个类型坑值得记下**：`UseSession<T = unknown> = (selector) => T` 这种带默认类型参数的别名，在别处当属性类型直接引用时等于 `UseSession<unknown>`——选择器算出来的布尔值被钉成 `unknown`，`paused={disconnected}` 就报 `Type unknown is not assignable to boolean`。必须写成泛型函数类型 `<T>(selector) => T`。

### 4.12 改名：把 DSH 的名字从我们的代码里清掉

用户 m10537 选「改我们自己的标识符」。改的只有我们的东西；vendor 源文件的版权头、MIT 出处与正文里提到 DeepSeek Harness 的地方一个字没动（许可要求保留）。

| 旧名 | 新名 |
| --- | --- |
| `vendor/dsh-chat/`（旧，现在叫 `vendor/chat/`） | `web/src/vendor/chat/` |
| `--dsh-chat-*` / `--dsh-*` | `--chat-*` |
| `--dsh-content-*` | `--content-*` |
| `--dsw-static-*` / `--dsw-alias-*` / `--dsw-*` | `--static-*` / `--alias-*` / `--ui-*` |
| `styles/dsh-bridge.css` | `styles/chat/chat-bridge.css` |
| `DshChatGroup` / `DshUserMessage` / `DshAssistantMessage` / `DshTurnTail` | `ChatProcessGroup` / `ChatUserMessage` / `ChatAssistantMessage` / `ChatTurnTail` |
| 本文旧名 `16-dsh-ui-port.md` | `docs/16-chat-ui-port.md` |

40 个文件内容改写 + 7 处 `git mv`。两条注意：CSS 令牌要按**最长前缀先换**（否则 `--dsh-chat-*` 会变成 `--chat-chat-*`）；替换大小写敏感，所以 `dSha256`、`dshake` 这类无关词没有被误伤。

### 4.13 用真会话打开新界面：抓到两个真缺陷（已修）

前十二节都是搬移与单测。这一轮换了个判据：让 agent 真的干一轮活（见 `docs/13-handover.md` 的能力验证），然后用那台会话在新界面上截图。**在真数据上，前一批代码立刻露了两处**。

**缺陷 A：一轮 12 次工具调用被画成八组「运行命令」，每组一次。**
根因在 `web/src/state/transcript/chatEntries.ts` 的 `chatFlow`：不可见行的分支先 `flush()` 收掉当前过程组、再 `hidden += 1`。而标准档把 `step/start`、`step/end`、`llm/call` 都收起来了——于是每一步都成了一个切分点，一轮的工具被切成每组一次。修法是把那个 `flush()` 删掉：不可见的行只记数、不打断过程组。读者要看的是「这一轮干了什么」，步骤边界是他的实现细节。回归用例钉在 `web/src/state/transcript/chatEntries.test.ts`：「这个档位看不见的行不会把同一条过程切碎」。修完真机重截，过程头从八组「运行命令」变成一组「运行命令、读取文件、编辑文件」。

**缺陷 B：用户消息的气泡皮没了——右对齐的一行裸字，没有底色、没有圆角。**
两段根因叠在一起：① `web/src/components/transcript/chatSeats.tsx` 的 `renderFactorySlot` 对 `conversation.chat.user.content` 只回一个 `<p class="user-text">`，把 DSH 的气泡链整条跳过了；② `UserMessageBubble` 在我们这层的样式是 `.bubble { display: contents }`——一个占位，等于没有壳（真正的 design primitives 包不在 asar 里，只能自己写）。修法：槽返回逐字搬进来的 `UserContent`，让气泡链路恢复；`.bubble` 换成真的壳（圆角 10px、内边距 8px 11px、accent 14% 底色、accent 30% 描边）。截图复核：两条用户消息都回到了气泡形态。

两处的共同教训：**单测绿与「画对了」是两件事**。A 在单测里每条用例都只塞两三个工具，永远不会暴露切碎；B 在单测里只断言文案出现，从不问那行有没有壳。

### 4.14 回合导航轨：接上了，但点击不滚动（两个根因，已修）

`TurnNavigator` 是右侧那条刻度轨：两轮以上才出现，点一个刻度跳到那一轮，悬停给出该轮提问的预览。搬进来、接进 `web/src/components/transcript/Transcript.tsx` 之后，真机上刻度画出来了（`nav` 28px 宽、垂直居中、两个刻度 y=459/469），**点下去 scrollTop 一直是 0**。

**第一层根因：我测的是一个旧进程。** 页面加载的是 `/assets/index-B0Jra0JC.js`，而磁盘上 `web/dist` 里的哈希是 `index-BYQJZydE.js`——服务器还在跑重建之前那个进程。先怀疑 `crates/server/build.rs` 的 `rerun-if-changed` 失效，读下来没问题（它把 `web/dist` 递归写进 `OUT_DIR/embedded_assets.rs`，重建后那张表确实是新哈希）。真因就是旧进程：停掉、重拷、重启后新包里 `onNavigate` 确实被调用了。教训写在下面「两条操作教训」里。

**第二层根因（真缺陷）：虚拟化器从来没有量过行高。** 新进程上点击能进 `onNavigate`，但读到的算式是 `{index:3, offset:144, max:0}`——`max` 是 `virtualizer.maxScrollTop()`，为 0，于是 `Math.min(offset, max)` 永远是 0。页内几何对得上：`.transcript-inner` 的高度写的是 288px（6 条 × 估计值 48），而真实 `scrollHeight` 是 912、`clientHeight` 727，六条 `.row-wrap` 实测高 `[110, 40, 298, 152, 40, 272]`。

机制值得记下来：rows 一次性到达的那次提交里 `entryKeys` 已经是 6 条，但 `range()` 是在 `setRows` **之前**算的，虚拟化器手里还是上一份（空的）key，所以这一帧一行都没渲染、没有节点可量；`setRows` 在 effect 里把 key 填进去并补一次渲染，第二帧行才出现——而那个 effect 的依赖 `[entryKeys, virtualizer]` 没变，不会重跑。行高就永远停在估计值 48，总高 288 比视口 727 还小，`maxScrollTop()` 自然是 0：轨道点不动，「↓ 最新」也贴不到底，而内容其实溢出了 912px。

修法：量高从「条目集变了」的 effect 里搬出来，单独一个**每次提交后都跑**的无依赖 `useLayoutEffect`，只有量出真变化才 `forceRender`（不会自激）；贴底时跟着重新贴底，读旧内容时按 `scrollShift` 补偿。

**顺带一个测试抓到的护栏。** 这个「每次提交都量」的写法一落到 jsdom 上，两个 5000 行的虚拟化用例立刻崩成 `Maximum update depth exceeded`：jsdom 里所有盒子的 `getBoundingClientRect().height` 都是 0，把 0 当真实高度喂进去，虚拟化器就以为每行都不占地方，窗口每帧装下更多行、再量更多行，自己把自己推下去。护栏是「量到 0 就不采信」——一个 0 高的行给不出可用信息（真浏览器里隐藏行同理），保留估计值比采信 0 安全。

修完读数（`D:\tmp-shots\verify-rail.mjs`，Edge headless + CDP）：`innerHeight` 从 `288px` 变成 `912px`，贴底 `scrollTop 185`（= 912−727）；点第 1 刻度 → `scrollTop 0`，点第 2 刻度 → `scrollTop 185`；悬停第二刻度给出该轮提问的预览（长文截断）。`aria-current` 两次都停在第一轮——这是**对的**：窗口开启 overscan，`scrollTop 185` 时首行偏移仍是 0，第一轮还在视野里。

依赖决定：`TurnNavigator` 与 `ChatView` 都 import `@tanstack/react-virtual`，DSH 是打进 bundle 的，asar 里搜不到源码。已按 `npm install @tanstack/react-virtual@3.14.28 --save` 装进 `web/`（该版本 types 里确有 DSH 用到的 `directDomUpdates`）。不装就只能自己写替身，那就不是「逐字搬」了——这条取舍记在这里，供以后审依赖预算的人看。

### 4.15 剩下的两件：ChatView 判定为「搬不动」，StatsPills 落盘

> 本节保留当时的取证（114 条类型错误、六块数据面），但**结论已被 §4.18 推翻**：不是组件搬不动，而是我们当时不肯自己造那六块；用户拍板之后由客户端补了够用的子集，容器整搬进来了。

**ChatView 试过，退回来了。** 按同样的规矩把 `ChatView.tsx`（351 行）连同它拖的四个 hook（`use-chat-scroll`、`use-chat-navigation`、`use-chat-reading`、`use-chat-viewport`，合计约 82KB）逐字复制进 `web/src/vendor/chat/chat/`，tsc 立刻报 **114 行**。逐条看下去，不是零散的类型缺口，而是整块数据面不存在：

| ChatView 要的 | haijiawe 有的 | 结论 |
| --- | --- | --- |
| `useSession` 的 `openState` / `hasMore` / `loadingOlder` / `historyLoadStatus` / `historyWasPartial` | 没有 | 服务端没有分页接口，日志是一次性全量推的 |
| `loadOlder` / `consumeOlder` / `loadThrough(seq)` | 没有 | 同上；没有「按 seq 回补窗口」的通路 |
| `useConversation` 的分组视图 `views.grouped('chat')` | 没有 | haijiawe 的投影是 `state/transcript/rows.ts` 的行数组，没有 DSH 的 Conversation 分组树 |
| `useProjection('turnOutline')` / `('inbox')` | 没有 | 没有整日志投影服务，也没有 Inbox |
| `useInteractionIds` / `dispatchInteraction`（划词交互） | 没有 | 没有 Conversation 插件注册表 |
| `chatScroll.save/read`（跨重挂载的阅读位置） | 没有 | 没有会话级滚动位置存储 |

强行补齐只有两条路：给这些选择器喂假值（前几轮明确拒绝的 any 糊，而且会在真机上静默错），或者先搬 DSH 的会话/投影层——那不是「搬一个组件」，是把我们的事件流架构换成它的。所以这一件**撤出编译、如实记为阻塞**，把 114 条错误的分布抄在这里，供以后决定是否真的走那一步。撤出时连 `ChatView.module.css` 一起删过，结果 `ChatNodeSeat.tsx` 与 `RunningStatus.tsx` 都 import 它（它们是已接线件），vitest 立刻 5 个文件转换失败——已从 HEAD 恢复（注意不能从解包目录原样拷回，那会把上一轮的改名回退 38 处，这次踩到了，已复原）。

**StatsPills 搬进来了，能编译，还没接线。** 它自带的 `deriveStats` 是「没有 `sessionStats` 投影时」的退化路径，所以它不需要投影服务也能算出数字；但它读的是 `ChatSnapshot.legacy.nodes`——一组带 `turn` 与 `timing` 的已落定节点，而我们的行投影没有回合号与步骤时间轴。要接线得先给出这两个字段（或者实现真正的 `sessionStats`/`tokenUsage` 投影），否则「3 轮 5 步」会是编的。

这一批新落盘的：`StatsPills.tsx`（348 行）+ `StatsPills.module.css`、`contract/turn-metrics.ts`；新写的替身 `contract/agent-types.ts`（InboxState）、`contract/token-meter.ts`（TokenUsageProjection）、`contract/session-stats.ts`（空导出，只为 `import type {}` 那一行）、以及 `shims/session-controller.ts` 里的 `UseProjection`/`ProjectionMap`/`SessionStatsProjection`。契约侧按原件真形状补的：`AssistantMessageNode` 的 `usage`/`timing`、`snapshot.ts` 的 `LegacyAssistantNode`/`LegacyToolResultNode` 联合（不能并进 `ConversationNode`——它的 `kind` 是 `string`，按字面量收窄不会发生）、`PerformanceUsageMode` 从 `'summary'|'detailed'` 改成原件的 `'compact'|'detailed'`（`ChatTurnTail.tsx` 的两处调用同步改）。

### 4.16 统计条接上了：活动条用真时间戳，用量条按契约缺口挂着

`StatsPills` 搬进来时只有数字的形状，没有数字的来源。这一轮把它接到实际上：新增 `web/src/state/transcript/sessionStats.ts` 把行投影折成原件认得的两种节点（已落定的助手消息、已结束的工具调用），新增 `web/src/components/transcript/ChatStatsBar.tsx` 提供三个座位并把它挂在 composer 上方（DSH 的 dock 位置）。

**只折算日志真记下来的东西。**

| 数字 | 来源 | 没记时 |
| --- | --- | --- |
| 轮数 | `turn/start` 行的 `number` | — |
| 步数 | 已落定的 `assistant/message` 条数 | — |
| 模型用时 | `assistant/message` 的 `durationMs`，折算成 `stepStartTime = ts − durationMs`、`completedTime = ts` | 不给 `timing`，这条不计（不是按 0 计） |
| 工具用时 | `tool/result` 的 `meta.durationMs`，折算成 `callTime = ts`、`time = ts + durationMs` | 这条不参与统计 |
| 首字延迟 / 解码速度 | 2026-11-30 起由 `assistant/message.firstTokenMs` 提供（请求开始→第一个输出增量，契约 §4.0.20） | 旧日志没有这个成员时 `firstTokenTime: null`，原件对 null 的处理就是「留空」，不拿整次调用冒充解码窗口 |

**用量条（`UsagePill`）没有接。** 它要 `TokenUsageProjection` 的三个互斥桶——`uncachedInputTokens`、`cacheReadTokens`、`cacheWriteTokens`，而本树契约里的 `usage.inputTokens` 只写了字段名，没写它是否已含缓存读取。两种读法会得出两个不同的命中率（差一个 `cacheReadTokens` 的量级），那是猜不是报。接它之前要么把语义写进契约，要么让日志同时记下未命中部分。

**真机验证（会话 `s_604wm8cyjkf6apqj9125w7yfsg`，两轮）**：统计条读数是「2 轮 · 17 步」，点开是「模型用时 35.2 秒 / 工具用时 25.1 秒」。同一条命令从原始 jsonl 独立重算得 `turns=2, steps=17, llmMs=35193, toolMs=25063`——逐个数字对上，说明它读的是日志而不是猜的。截图 `D:\tmp-shots\shell\stats-01-bar.png`（右上那行小字）与 `stats-02-dialog.png`（点开的明细）。

一处实现细节值得记：`rows` 是累加器内部那个数组，push 进去时**身份不变**，所以 `useMemo` 的依赖里必须带上 `rowKeys`（行集变过的信号），否则统计停在第一次算出来的结果上——这和 Transcript 虚拟化那次是同一个坑（§4.14）。

### 4.17 思考与用量拆分：把两个「搬了没数据」的件接上（已修）

上一轮留下两个件在树里但没有数据：`ReasoningRow`（DSH 把模型的思考过程画成一条可展开的披露）与 `UsagePill` / `TurnUsagePanel`（会话与回合两级的 token 账）。它们缺的不是组件，是日志。这一轮从契约往下补：

**A. 思考文本。** `crates/llm/src/providers/sse.rs` 一直在解 `delta.reasoning`（`reasoning_content` 与旧式 `reasoning` 两种拼写），但 `crates/agent` 从不落盘。现在：

| 层 | 改动 |
| --- | --- |
| 流读取 | `Consumed` 与 `StreamOut` 各加 `reasoning: String`，`consume` 里与正文一起累加 |
| 落盘 | `assistant/message` 的 payload 在正文之外另加可选成员 `reasoning`（契约 §4.0.15）；**永不并进 `text`** |
| 重试 | 「已流出正文就不重试」扩成「正文或思考任一流出就不重试」——否则同一段思考会写两遍 |
| 前端 | `web/src/api/core/events.ts` 与 `state/transcript/rows.ts` 解析 `reasoning`（空白当作没有）；`state/transcript/chatNodes.ts` 的 `assistantBlocksOf` 把它作为 `kind:'reasoning'` 块放在正文前 |
| 渲染 | 无需新代码：`AssistantMarkdown` 自己认 `reasoning` 块并渲染 `ReasoningRow` |

**B. 用量拆分。** 原来是「`inputTokens` 含不含缓存命中」说不清，两种方言在同一个字段名下并存（OpenAI 的 `prompt_tokens` 含命中，Messages 的 `input_tokens` 不含；旧 Go 树的导入语料里还能看到命中数大于输入数的日志）。不猜的办法是把方言翻译在唯一知道方言的地方，再让它显式落盘：

| 层 | 改动 |
| --- | --- |
| 契约 | `Usage` 加 `uncachedInputTokens`：**缺省＝没报，绝不是零**；零的含义是「全部命中」，是一个事实 |
| SSE | `prompt_tokens > 0` 时 `uncached = max(0, prompt_tokens − cacheRead)`，否则 `None`；缓存写入不参与减法（见过的方言都不把它算进 `prompt_tokens`，将来若算，本字段偏大不会偏小） |
| 落盘 | `usage_payload` 对 `Some(0)` 也写出成员（与别的桶「非零才写」不同，理由同上） |
| CLI | `--json` 的 usage 在多步都报了它时才出现；**只要一步没报就整轮不给**（把报了的几步加起来会给出一个看起来精确的下界） |
| 前端会话级 | `state/transcript/sessionStats.ts` 的 `tokenUsageOf`：三个互斥桶相加等于计费输入；老日志「有缓存桶却没有未命中桶」＝拆不开 → 整份返回 `undefined`，用量条不画 |
| 前端回合级 | `state/transcript/chatEntries.ts` 的 `TurnTail` 报三个桶，但本轮任一条拆不开就一个桶都不给；`ChatTurnTail` 因此没有 `tokenUsage`（不画用量对话框），`ChatFlow` 的回合尾文字改按「未命中 + 命中 + 写入 + 输出」算，避免命中被数两遍 |

顺带修掉一个真缺陷：`t` 的兜底是「找不到就回原始键名」，而字典里一条 `message.turnUsage.*` 都没有——用量对话框一打开，标题与每行标签全是 `message.turnUsage.input` 这种东西。已用脚本扫出 vendor 用到而字典没有的 53 条键全部补齐（`web/src/components/transcript/chatSeats.tsx`），其中 `message.turnUsage.input` 的中文是「输入（未命中缓存）」。

**D. 已搬但没有挂点的 17 件，逐件写清缺的是什么。** 这不是「以后做」清单，是一张对照表：左边是组件，右边是它要读的那份数据在本树里为什么还不存在。

| 组件 | 缺的数据 | 本树现状 |
| --- | --- | --- |
| `CommandNodeView` / `GenericCommandCard` / `CompactionCommandCard` | 斜杠命令节点（`kind:'command'`，含 name/args/outcome） | 投影层没有命令解析；`terminal/command` 是 IDE 终端策略事件，不是一回事 |
| `ApprovalCommand` | 与命令节点同一族的 outcome 形状 | 同上；审批在我们这里是 `approval/decision` 平铺行 |
| `ContextInjectionRow` / `ContextBody` / `SystemPromptRow` | 上下文注入与系统提示的正文 | `crates/core/src/contract/event.rs` 的 `request/context` 只记长度与指纹，刻意不记正文 |
| `QuotaNoticeHost` | provider 的配额/限流事件 | 全树没有配额事件；`message.failure.quota` 只是一条错误文案 |
| `TurnUsagePanel` | 见 B：已接，随 `ChatTurnTail` 一起挂在回合尾 | 本轮完成 |
| `ReasoningContent` | 见 A：已接（思考块经 `ReasoningRow` 渲染，`ReasoningContent` 是它的正文子件） | 本轮完成 |
| `ChatView` / `ChatFlow`(DSH 原件) / `ChatNodeSeat` / `TurnProcessNodeView` / `TurnTriggerNodeView` | DSH 的会话/投影/分页/Inbox/划词交互六块数据面 | 容器职责由我们自己的 `Transcript` + `chatEntries` 承担；`ChatNodeSeat` 已在 `ChatProcessGroup` 里当成员座位用，其余判定为搬不动（§4.15） |

其中「搬不动」与「没挂点」要分开读：前者是架构选择（我们保留自己的虚拟化与事件流），后者是数据缺口（命令、上下文注入、配额）。两者都不该在界面上假装存在。

### 4.18 容器整搬：ChatView 接上了（已修）

§4.15 的判定是「搬不动」，理由是六块不存在的数据面。那个判定对**依赖面**是准确的，错的只是下一步的结论：与其等 DSH 的会话/投影层，不如由我们在客户端把其中真正必要的那部分实现出来，剩下的如实回答「没有」。用户的决定是「直接搬 dsh 的，后续再改 UI」（2026-11-23）。

1. **原件进树**：`web/src/vendor/chat/chat/` 新增 7 个逐字文件——`ChatView.tsx`（351 行）、`use-chat-viewport.ts`（1130 行）、`use-chat-scroll.ts`（208）、`use-chat-navigation.ts`（309）、`use-chat-reading.ts`（283）、`text-interaction.ts`（298）、`text-selection.ts`；另加 `shims/chat-settings.ts`，只有 `TranscriptViewMode` 一个枚举（该文件在 asar 里不存在，是构建时内联的）。import 全部改指本树的 `../shims/*` 与 `../contract/*`。
2. **契约与替身补到能编译**：`contract/conversation.ts` 加 `NodeKey` 与五个 `TextInteraction*` 类型；`contract/slots.ts` 把 `ChatViewSlotProps` 从「只有 t」扩成 23 个成员，并补 `ChatFlowHookContext`、`OpenFileOptions`、`ChatScrollPosition`、`ChatScrollActions`、`SessionSnapshot`（8 个字段全必需）、`HistoryLoadStatus`（6 个值，含 `pendingConsumption`）；`shims/primitives.tsx` 加 `Button`/`Modal`/`FenceCodeBlock`/`MarkdownDelegateProvider`/`MarkdownDelegateFenceInfo`/`MarkdownMenuTarget`——这几个 primitive 在 asar 里没有独立包、被内联进各插件的 bundle，没有源码可搬，只能自写；`shims/agent-types.ts` 加 `InboxState`；`shims/workspace-path.ts` 加 `resolveWorkspacePath`/`sessionFileAddress`。
3. **数据面与宿主**（我们自己的两个新文件）：

| 文件 | 作用 |
| --- | --- |
| `web/src/state/transcript/chatSnapshot.ts` | `chatSnapshotOf(entries)` 把一个 `ChatEntry` 折成一个节点（`kind:'entry'`、`data.entryKey` 指回条目、`anchorSeq` 取条目首行）；`navigation.items()` 由既有的 `railItemsOf` 生成；`locations`/`timeline`/`legacy` 给空。同文件的 `ChatSnapshotSource` 是广播源：座位是 memo 的、props 全是稳定引用，没有 `useSyncExternalStore` 新内容进不去；`sameSession`/`sameList` 逐字段比，避免每个事件都广播成整列重渲 |
| `web/src/components/transcript/ChatViewHost.tsx` | 把 23 个 props 喂满，并实现两级插槽：`conversation.chat.flow`（`display:contents` 的锚点包住真 `vendor/chat/chat/ChatFlow`）与 `conversation.chat.node`（按 `entryKey` 回查条目，渲染我们自己的行）。空态按三种事实分开说；档位条沿用 `transcript-detail-{brief,standard,verbose}` 同一批 testid，所以既有用例与探针不用改选择器 |

4. **默认换过来了**：`SessionView` 的 `chatViewEnabled()` 默认真，只有 `localStorage['haijiawe.chatView'] === 'off'` 才回到老的虚拟化 `Transcript`。ChatView 自带运行时钟（`ChatFlow` 在 `running` 时插 `RunningStatus`），所以新路径不再另画一遍。

**如实回答「没有」的地方**：`hasMore=false`、`loadingOlder=false`、`historyLoadStatus='complete'`、`pendingSubmissions=[]`、`useChatNodeProcess=()=>undefined`（关掉 DSH 的整回合折叠，避免与我们的三档双折）、`useConnectionState` 只区分 connecting/connected。

5. **随后补上的两处真空（同一天）**——它们原本是「宿主先不接、如实拒绝」，后来都接成了真通路：

| 通道 | 落点 | 为什么原来不通 |
| --- | --- | --- |
| 正文里的路径 → 右栏文件 | `web/src/state/workspace/openInWorkbench.ts`（会话内广播）+ `ide/Workbench.tsx` 的订阅（有 `line` 走 `store.openHit`，否则 `openFile`）+ `Markdown.tsx` 的 `setFileLinkOpener`/`looksLikeFilePath` | `openFile` 在 ChatView 里只有两个调用方（打开失败重试、回合尾的 `fileMentions`），而我们的助手行没传 `fileMentions`，所以那条通道没有可见入口。于是给 Markdown 加了文件链接：过不了 `SAFE_URL` 但像路径的 `href` 渲染成 `a.md-file-link`。**踩到的坑**：`BlockView` 是 memo 的，opener 是挂载后 effect 才注册，只在渲染时读模块变量会让首屏段落永远停在纯文本——必须 `useSyncExternalStore` 订阅 |
| 阅读位置 → 刷新后还在 | `web/src/state/transcript/chatScroll.ts`（`haijiawe.chatScroll.<sessionId>`）+ 宿主实现 `chatScroll.save/read` | 原先是模块级 Map，刷新即丢；DSH 存会话设置，我们存浏览器本地存储。**踩到的真缺陷**：宿主原来只在 `useLayoutEffect` 里 `source.update(...)`，而子组件的 layout effect 先跑 ⇒ ChatView 首帧读到空快照 ⇒ 列表一行都没有 ⇒ `restore()` 的兜底把 raw `scrollTop` 写回、被 clamp、`nearBottom` 恒真 ⇒ `commit` 执行 `store.save(null)`，把读者存的位置当成「按了回到底部」抹掉。修法三处：`source.update` 移到渲染期、新增 `announce()` 在 `useLayoutEffect` 里只广播、`use-chat-reading.restore()` 里「兜底落点一律不算贴底」 |

两处都另有一个「点了看不见」的坑：右栏收起时是 **0px 宽的轨道**（`App.tsx` 的 `effectiveRight = dockVisible ? rightWidth : 0`），文件面板 portal 在里面、标签也确实开了，只是宽 0。所以 `SessionView` 在 `wide && filesSlot !== null` 时订阅同一个广播，`!rightOpen` 就 `onToggleRight()` 把右栏展开；窄窗口不订阅，于是 ChatViewHost 照旧如实拒绝并说「右栏的文件面板没打开，跳不过去。」

**代价，写在这里而不是留给下一个人发现**：ChatView 不分页也不虚拟化，长会话是整列渲染；老的 `Transcript` 有虚拟化。真要撑不住的会话，`haijiawe.chatView=off` 一键退回去，不用重新构建。

**本轮踩到的真坑**：`bin/haijiawe.exe` 在服务器进程运行时被占用，`Copy-Item` 失败而命令序列继续往下走；我一度以为「内嵌资源没更新」，连着重构三次、还 touch 了 `crates/server/build.rs`。判据不是时间戳：搜二进制里有没有新的 `index-<hash>.js` 名字。以后拷 `bin/` 之前先停进程。

### 4.19 用户说「UI 好像跟 dsh 的界面 UI 不一样」——对的是实测的颜色与左栏形状（已修）

这一轮不是凭印象调的。DSH 的窗口没有开 remote debugging，所以用 `PrintWindow` 抓了它的真窗口（1936×1048，`D:\tmp-shots\dsh-ui-01.png`），再按像素取样，把差异落到具体的颜色值与盒子上；同时用 Edge headless + CDP 抓我们自己的窗口，量同一批盒子。两边读数如下：

| 表面 | DSH 实测 | 我们改前 | 改后 |
| --- | --- | --- | --- |
| 左栏 / 窗口底 | `rgb(27, 27, 28)` | `rgb(35, 35, 36)`（`--bg-sunken` = bluish-875） | `rgb(27, 27, 28)` |
| 对话列卡片 | `rgb(21, 21, 23)`，左上角 (288,48)，圆角约 8px | 与窗口同底，没有卡片边界 | `rgb(21, 21, 23)`，`border-radius: 8px`、`margin: 8px 10px 8px 0` |
| 顶部条 | 与左栏同色（27），只是被分隔线切开 | `rgb(44, 44, 46)`（`--bg-raised`） | 透明，坐进卡片里 |
| composer 盒 | `rgb(44, 44, 46)`，圆角 | `rgb(35, 35, 36)`，无圆角、`border-top` 分隔 | `rgb(44, 44, 46)`，`border-radius: 12px`，748 宽居中 |
| 工具面板 | —（DSH 无此面板） | 1646px 通栏横条 | 748px，与阅读列同宽 |

根因是**我们只有一个底色层级可用**：`web/src/styles.css` 的 `:root` 把应用变量一次性指到 DSH 的别名（`--bg`→bluish-950 即 21；`--bg-raised`→bluish-850 即 44；`--bg-sunken`→bluish-875 即 35），而 `web/src/styles/base/tokens.css` 的静态色板里**没有 27 这一档**。侧栏于是借用了 875，顶部条借用了 850——都不是 DSH 的那两个值。

修法不是改 875 的值（它还被别处用），而是补一档并给一个语义名：`tokens.css` 加 `--static-neutral-bluish-900: rgb(27, 27, 28)`，三层主题各加 `--alias-bg-nav`（亮色 = bluish-100，暗色 = bluish-900），`styles.css` 的 `:root` 暴露成 `--bg-nav`。`frame.css` 让窗口与左右两栏都用 `--bg-nav`，中列卡片浮在上面；`header.css` 的会话头改透明；`composer.css` 把输入区改成卡片。这样「哪一层是什么」在令牌层就说清楚了，组件不需要知道 DSH 的具体色号。

左栏同时补了三处形状差异，都是照 DSH 真界面对出来的：

- **分组标题写项目名，不写路径**：原来 `shortWorkspace` 给的是 `…/D:/haijiawe-ui-link`，一列会话里每行都在重复同一串前缀。新增 `workspaceName`（`web/src/components/nav/format.ts`）只取最后一段，完整路径退到 `title`；只有盘符（`D:`）这种说不出项目名的情况才回退 `shortWorkspace`。中列 `session-meta` 那一行同样处理——它原来画的是 `\\?\D:\haijiawe-ui-link`，那串前缀在 1936 宽的窗口里横着占掉半行。
- **文件夹图标是纯 CSS 线框**：`.nav-folder` 是一个 13×10 的方框加顶上 7×4 的小标签，跟 DSH 的线条图标同一套语言；用 emoji 会在深色底上冒出彩色，和这一列不是一套。
- **分组标题不再挂计数**：DSH 的工作区行只有图标和名字。计数本来也不提供信息——下面就是那几行。

会话行还改了三处：`.nav-session-title` 去掉等宽字体（13px），只有「没有标题退回 id」那一档用新增的 `.nav-session-id`（等宽 12px、次要色）——id 是编号，不该长得像标题；`.nav-session-active` 去描边改实心圆角块；`.nav-dot` 从 7px 实心改成 8px 空心环，颜色只留给「等待审批 / 正在跑」这两种需要喊的状态。

改完的读数（Edge headless + CDP，`D:\tmp-shots\shot-chat-v2.mjs`，端口 9571，1936×1048）：`nav` 的背景 `rgb(27, 27, 28)`、composer 盒 `rgb(44, 44, 46)` 且 `{x:729, y:903, w:748, haijiawe:102}`、`.hs-head` `{x:280, y:8, w:1646, haijiawe:44}`、工具面板宽 748。分组标题文本 `haijiawe-ui-link`、`title` 属性仍是完整路径、`.nav-folder` 在 DOM 里但不是文字。

### 4.20 停靠状态持久化与左栏版本号（已修）

刷新原本会把右栏的开合、页签和宽度一起丢掉，左栏版本号也一直画 `—`；这两件事都属于「每次回来都要重新找位置」，不是功能本身。

- `web/src/state/workspace/dock.ts` 的 `DockStore` 新增可选 `DockStorage`（默认真实 `localStorage`，测试可注入内存实现）。每个会话一个 `haijiawe.dock.<sessionId>`，存 `{v:1, open, active}`；读回后把该会话记成已初始化，能力包不能再把它盖回默认页。全屏**不持久化**：刷新后回到普通网格，避免一次刷新把整窗让给右栏；收起右栏时也会显式退出全屏，否则下一次打开会直接占满窗口。包详情还没回来时，App 会把恢复出来的当前页临时并进可见页签；否则写作包的手稿会在包到达前被 DockPanel 的纠偏改成工作区，刷新一次就丢掉。
- `web/src/state/app/frame.ts` 存右栏宽度 `haijiawe.frame.rightWidth`。App 初始化时读一次，拖拽期间不落盘，停 250ms 再写；读回只按右栏下限和一个硬上限收窄，实际轨道仍由 `AppFrame` 按视口封顶——不能在窄窗口打开一次就把 800 的偏好改写成 717 并保存。这个宽度是窗口偏好，不分会话；开合和页签才分会话。
- `web/src/api/control/health.ts` 把 `/healthz` 的收窄逻辑从设置页抽出来，App 启动时读一次版本，传给左栏；设置页继续共用同一个 `readHealth`。读不到时保持空串，Sidebar 仍画 `—`，不编版本，也不阻塞路由。
- 验证：右栏切到「终端」、宽度从 800 调到 776、刷新后仍是终端且 776；再收起右栏、刷新后仍关着；左栏版本从 `v0.0.0-dev` 显示，和 `/healthz` 一致。

### 4.21 自建浏览器页签、工具卡档位与附件图片（已修）

这一轮没有搬 DSH 的 `@deepseek-ai/dsh-client-ui-sidebar-browser`。那个包的产品行为可以保留，代码不必成为我们的依赖：右栏网页的核心是 iframe、应用自己记的历史、地址归一化与「站点拒绝嵌入时在系统浏览器打开」，这些在本树都能独立实现；搬一个带插件运行时假设的包反而要多解释一层。

- `web/src/state/workspace/browser.ts` 只认 `http(s)`。裸地址按本机/局域网站点补 `http://`（`localhost`、`127.*`、`10.*`、`192.168.*`、`172.16..31.*`、`[::1]`、`.local`），其余补 `https://`；`javascript:`、`data:`、`file:`、`blob:`、`about:`、`mailto:`、`tel:` 以及带用户名/密码的 URL 一律拒绝。历史最多 40 条，每会话一个 `haijiawe.browser.<encoded sessionId>`；地址栏只显示最后一次由本页提交的地址，不假装知道跨源页面内部的重定向。
- `web/src/components/dock/BrowserPanel.tsx` 默认 `sandbox="allow-scripts allow-forms allow-same-origin allow-popups allow-popups-to-escape-sandbox"`、`referrerPolicy="no-referrer"`。关沙箱只对当前页临时生效并显示警告；刷新时用 `key={current + reloadKey}` 重新挂载 iframe，因为跨源后读不到 iframe 的 location。站点返回 `X-Frame-Options` / CSP 拒绝嵌入时，界面说「用『在浏览器打开』」而不是假装加载成功。
- 浏览器是**全局页签**，不来自能力包声明：`withGlobalDockTabs` 把跨包的计划插在工作区之后、把浏览器追加在最后；后端 pack 的 `tabs` 白名单仍只允许 files / terminal / manuscript，界面不因为加了一个页签去放宽它。
- `ToolCard` 不再在标准/精简档露内部工具名与调用 id：`toolLabel` 仍把 `fs_write` 说成「写入文件」，`tool-name` 与 `tool-call-id` 只在 `detail='verbose'` 出现。展开参数与输出不受档位影响。
- `state/transcript/rows.ts` 把 `user/message.attachments` 保留成 `attachmentItems`（`kind/file|image|diff`、`id`、`name`、`path`、`bytes`、`mediaType`），不再只折成标签。`ChatUserMessage` 用这份结构把图片交给 `conversation.chat.user.images`，文件/ diff 仍走文件卡。
- 图片不是拿一个公开 URL 直链：`state/media/imageLoader.ts` 每会话建一个 loader，用带 `Authorization` 的 fetch 读 `/api/sessions/{id}/attachments/{id}`，把响应当 blob 包成 object URL 再交给 `<img>`；token 不进图片 URL，`Content-Disposition: attachment` 与 `nosniff` 仍在服务端生效。loader 按 id 缓存、在换会话/卸载时撤销 object URL；读取失败显示「读取失败」，不画一张永远转圈的图。
- 验证：`npx tsc --noEmit` exit 0；`npx vitest run` **77 files / 817 passed**（上一轮 74 / 796；新增 browser 8、BrowserPanel 5、工具卡档位 1、`attachmentItems` 1、图片 loader 3、用户图片端到端 1，DockPanel 与 dock 各 1）。

### 4.22 长会话分页与回合尾分叉（已修）

这两件原来被写进诚实清单的缺口，现在都接上了；没有另起一套服务，改的是 `haijiawe web` 这个本地进程自己的 HTTP 面。

- **首屏不再读完整日志**。`GET /api/sessions/{id}/events?after=0&limit=N&before=lastSeq+1` 取最后 N 条，`EventsPage.from > 1` 就是「还有更早」。`web/src/state/session/sessionStore.ts` 用 `initialHistory: 'tail'` 走这条；老 `Transcript` 回退路径（`haijiawe.chatView='off'`）仍用 `initialHistory: 'all'`，因为它没有「加载更早」的入口，不能只给它一截。
- **向前翻页是契约的一部分，不是前端假按钮**。`crates/server/src/http/server.rs::handle_events` 增加 `before`（与 `after>0` 互斥），`read_raw_events_before` 取 `seq < before` 的最后 `limit` 条；客户端 `events(id, after, limit, before)` 只在这一个参数存在时拼进查询。新页 `from/to` 保持升序，`before` 用当前第一条的 seq 自然接着往前翻。
- **投影层能 prepend**。`web/src/api/core/stream.ts` 新增 `initial-page` / `older-page`：首屏替换事件并把游标落在尾页，旧页只在 `page.to + 1 === 当前第一条` 时前插；不满足就报 `streamError`，不硬拼一份时间线。`SessionStore.loadOlder()` 成功后重建 `RowAccumulator` / `blockScan` 重放一次，这是为了不让每个行遍历器都学「前插」；代价是加载那一页时整列重投影一次。
- **UI 用的是 DSH 原件自己的翻页口**。`ChatViewHost` 把 `hasOlder/loadingOlder/historyError` 映射成 `SessionSnapshot.hasMore/loadingOlder/historyLoadStatus`，`onLoadOlder` 接到 `ChatView` 的 `loadOlder`；`historyLoadStatus` 只有 `idle|complete|error` 三态，所以「还有更早」是 `idle + hasMore`，不是编一个不存在的 `more` 枚举。
- **回合尾的分叉按钮真的有路由**。`POST /api/sessions/{id}/fork` 接收 `{atSeq}`，调用已有的 `haijiawe_session::fork::fork`，返回 201 和新会话；`atSeq=0` 表示最后一个完整回合。`ChatTurnTail` 原来把 `data.seq` 填成时间戳、把 `branchUnavailable` 恒 true，所以按钮要么不在、要么切在日志里不存在的 seq；现在 `state/transcript/chatEntries.ts` 的 `TurnTail.endSeq` 来自 `turn/end`，`ChatTurnTail` 用它做切点，`useAccess('session/fork')` 只在 `onForkAt` 存在时放行。
- **分叉后由 App 换路由**：`SessionStore.forkAt(seq)` 调 `api.forkSession`，成功后 `SessionView` 的 `onForked` 调 App 的 `open`，地址切到 `#/s/<child>`；失败走既有 `actionError`，不吞。
- 验证：`npx tsc --noEmit` exit 0；`npx vitest run` **77 files / 820 passed**（本刀新增 3 条：`client` 的 `before`/fork 请求 2 条、`sessionStore` 的尾页 + prepend 1 条；`chatEntries` 补了 `endSeq` 断言）；`cargo test -p haijiawe-server --test session_title` 6/6（含新加的向后读页与 fork 路由）；`npm run build` 1385 modules；`cargo build --bin haijiawe` 通过。真机 560 事件会话首屏 500 条、第一条是 `history message 61`，点「加载更早」后变成 559 条用户消息、第一条变成 `history message 2`；真机点回合尾分支后地址从父会话切到子会话，子会话只保留被点的完整回合。

### 4.23 助手消息级分叉、压缩摘要卡与词条补齐（已修）

- **分叉不再只在回合尾**：`ChatFlowEntry` 拿到本轮最后一个完整 `turn/end` 的 `endSeq` 后传给 `TranscriptRow`；`AssistantRowView` 的 `MessageIconActions` 多一颗「从这里分支」，点击走同一个 `onForkAt`。流式中的助手行没有切点，不画这颗按钮；没有 `onForkAt` 的旧回退路径仍只画复制。
- **压缩摘要有自己的卡**：`compaction/summary` 的 `SummaryRowView` 改成 `CompactionItem`，默认收起，点开才读摘要；`context/compressed` 继续用同一张卡，两种压缩事件现在共享同一种披露形态。标题写「上下文压缩」，不把旧式摘要假装成新的 `context/compressed` 块。
- **词条**：渲染路径里 `t('…')` 用到的 117 个键全部能在 `web/src/components/transcript/chatSeats.tsx` 找到；补上原先漏掉的 `chat.loadingHistory`、`chat.loadError`、`chat.loadOlder`、`chat.loadingOlder`、`chat.processingOlder`、`chat.retryOlder`、`chat.historyStart`、`image.open/loading/failed/dialog/close`。审计脚本 `D:\tmp-shots\audit-i18n.mjs` 输出 `missing: []`。
- 验证：`npx tsc --noEmit` exit 0；`npx vitest run` **77 files / 822 passed**（本刀新增 `ChatFlow` 助手分叉 1 条、`TranscriptRow` 压缩卡 1 条）；真机暗色点第一颗助手分叉，父会话 `s_7e6…` 切到子会话 `fb1c…`，子会话 1 个助手、1 个回合尾；亮色同一会话 4 颗分叉按钮（2 助手 + 2 回合尾），截图 `studio-message-fork-light-1600.png`。测试子会话日志已从 `C:\Users\Administrator\.haijiawe\sessions` 删除。

### 4.24 命令与上下文八件接真实事件面（不再只是能编译）

- **终端命令有真实行**：`web/src/api/core/events.ts` 新增 `terminal/run`、`terminal/end` 的 payload 与 `KNOWN_EVENT_TYPES`；`web/src/state/transcript/rows.ts` 生成 `TerminalRow`。`terminal/end` 没有 commandId，按「同一 command + cwd 的最后一条未完成终端行」合并；空 cwd 归一成 `undefined`，不把 `""` 当成一个真实目录。
- **压缩事务有真实行**：`compaction/start`、`compaction/summary-error`、`compaction/end` 按最后一条未结束的 compaction 行合并成 `CompactionTxnRow`；成功态的 `compaction/end` 让位给已有的 `CompactionItem` 摘要行，只有失败或进行中才画事务卡，避免同一件事画两遍。
- **请求上下文只报日志里有的事实，正文另有真实来源**：`request/context` 的 payload 只有 `provider/model/messages/tools/temperature/maxTokens/stop/systemBytes/systemFingerprint`，正文不进每条请求；HTTP 创建的 `session/start` 也不知道下一轮用哪个能力包，所以 resident loop 在首条 `request/context` 前写一次 `session/system`（`system`、完整字节数、指纹、截断标记）。`ContextInjectionRow` 报 provider/model/messages/tools/bytes/fingerprint；`SystemPromptRow` 展开的是 `session/system.system` 或 CLI 日志 `session/start.system` 的真实正文，两者都没有时才写「正文未写入日志」，不伪造正文。
- **命令节点来自命令日志**：`command/run` 的 payload 是 `{command,name,outcome,idempotencyKey}`，只接受 `/plan`、`/help`，`outcome` 为 `handled`，只进日志、不进模型历史。`POST /api/sessions/{id}/command` 要求 `Idempotency-Key`（201 新建、200 重放、422 未知命令、428 缺键），Composer 先等日志写入成功再清草稿；`CommandRunRow` 只渲染真实 `command/run`。
- **审批行用真实工具参数**：审批卡的命令从 `tool args` 的 `commandOf` 提取，不再从摘要或标题猜。
- **QuotaNoticeHost 接到帧级**：`web/src/state/app/notice.ts` 是全局一份通知；`HaijiaweClient` 的 `onError` 只在 429/402 或错误码含 `QUOTA` 时抬提示，其他失败仍归调用点。`App.tsx` 根节点渲染宿主，离开聊天页不会丢掉这条账号级事实。
- 真机：IDE 终端在 `s_2jnxzc5fzym8xc6mb4pesdwasw` 执行 `echo haijiawe-terminal-probe`，日志写入 `terminal/run` seq 45、`terminal/end` seq 46，界面显示回显与退出码 0（`D:\tmp-shots\studio-terminal-run-light-1600.png`）。现有日志没有 compaction 事务与真实 429/402，因此这两条只有组件/投影测试，没有假装有真机截图。

### 4.25 全站文案外置与中英双语（源码级，不是只补渲染词条）

- `web/src/i18n.ts` 成为唯一文案表：ZH **857 键**、其中 **807 个含 CJK 的唯一值**；`EN_BY_ZH` **825 条**；渲染路径实际用到 **720 个键**，`missingEn` 与 `unknown` 都为空。两轮 OXC AST/字符串 codemod 处理了 35 个 TSX 的 379 处 JSX 文案与 57 个文件的 337 处字符串/模板，组件里不再有中文字面量（`web/scripts/audit-strings2.mjs` 输出 0；临时 codemod 脚本已移出仓库）。
- **运行时语法也有测试**：`web/src/i18n.test.ts` 断言中英 key 集合一致、所有含 CJK 的中文值都有英文值、非空 key 都有英文 label；`statsCountText` 的单复数用例钉住 `1 turn · 1 step` / `2 turns · 3 steps`，不再出现 `1 turns · 1 steps`；回合尾的 `row.turn.number` / `row.turn.reason` 也进词条表，英文为 `Turn {turn}` / ` ({reason})`，真机不再把中文全角括号漏进英文界面（实测 `turn 1 ended (error)`，首字母小写来自既有 `text-transform: lowercase` 版式）。
- **模块级 `t()` 冻结语言已清**：设置页主题/字号/过程档位/节导航、计划与状态词、工具标签、能力分组、附件提示、停靠页签、斜杠命令帮助等都改成「存 key，渲染时 `t(key)`」或函数；`web/scripts/audit-module-t.mjs` 结果为空，不存在“切了语言但某些标签还停在旧语言”的假双语。
- **英文不是中文的逐字影子**：`t` 支持插值；计数词按语法数分 singular/plural（`1 file` / `3 files`、`1 reply` / `3 replies`、`32 process rows collapsed`），回合尾写 `Turn 3 · Changes`，不出现 `1 replies` / `Turn 3 changes` 这种拼接病。内置四个包的名字与说明也按 slug 翻译，自定义包仍显示服务端原文，界面不改写用户数据。
- **语言开关**：设置页「界面语言」有中文/English 两档，写 `haijiawe.ui-locale`；`App.tsx` 用 `useLocale()` 并在 `<AppFrame key={locale}>` 上强制换语言重挂载，已存的中文界面在同一页点回中文立即恢复，不需要刷新。`document.title` 也跟随语言（`haijiawe local UI` / `haijiawe 本地界面`）。
- **原生文件控件的语言洞补掉**：原生 `<input type=file>` 的「选择文件 / 未选择文件」跟浏览器语言走，不跟界面语言走；现在可见入口是应用自己的「选择文件 / Attach」按钮，原生 input 只留在 DOM 里接收 `change`，按钮保留 tab 序与键盘可达性。

### 4.26 亮色与暗色的全页对比度审计（修复后复跑为 0）

- 审计脚本遍历六个真实页面（新会话、标准会话、详细会话、终端、浏览器、设置），逐层合成背景色，按 WCAG 大/小字阈值报低于 4.5/3.0 的可见文本；同时报亮色下的大面积深底块。
- 修复前亮色问题数 **87 / 27 / 71 / 64 / 82 / 86**，集中在 `rgb(114,120,111)` 的 muted 与 `rgb(197,77,45)` 的链接/小字。已把亮色 muted 改为 `rgb(100,105,97)`、亮色链接/强调改为 `rgb(177,60,29)`，并把选中包卡的 emoji 从强调红改为 `--action-primary-text`。
- 选中包卡在亮色下原是一整块深林底；现改为纸面浅绿底 + 森林边框/勾选，深底块归零，选中态仍清楚，暗色保持原来的深绿卡。
- 暗色复验抓到绿色状态字/“+N”、陶土色 `工作现场`、错误红在深底上的低对比；在 `html[data-theme='dark']` 与 `prefers-color-scheme: dark` 两处都换成语义更亮的成功/警告/错误/链接色，避免 `@media` 块覆盖显式主题的老问题。
- 最终：**亮色 6 面 0 问题、0 个亮色深底块；暗色 6 面 0 问题**。这一轮又把审计从运行时抽样推到**静态声明级**：`web/scripts/audit-light-css.mjs` 解析 16 个样式文件、**1035 条颜色声明**，检查 token→token、`var()`、`color-mix()` 的真实合成结果与文本对比度，并扫非 token 颜色字面量；修复后 `lowContrast: []`、`hardcoded: []`、`hardcodedCount: 0`。`web/src/styles.css` 当前 **2647 行**，不是 2552 行。这仍不等于逐条阅读每一条布局规则；隐藏态、未截图错误态、极端窄屏与 reduced-motion 仍需按需补，不能拿「0 条颜色问题」代替它们。

### 4.27 `session/system`：HTTP 会话的上下文正文有真实来源

- **问题不是投影，是日志缺字段**：HTTP 层创建 `session/start` 时 resident loop 还没出现，它不知道下一轮会用哪个能力包，所以 seq 1 只有 `workspace/model/startedBy/workbench`，没有 `system`；`Agent::ensure_session` 看到 `last_seq > 0` 又直接返回，Web 路径永远拿不到 CLI 路径才有的 `session/start.system`。原来的上下文节点只能一直显示「系统提示正文未写入日志」——真实，但空。
- **新增一次性事件 `session/system`**：`EventType::SESSION_SYSTEM = "session/system"`，payload `{system, systemBytes, systemFingerprint, systemTruncated, workbench?}`。`ensure_system_logged()` 对已有 `session/start` 的日志先扫是否已有 `session/start.system` 或 `session/system`；没有就用与 `session/start` 相同的 128 KiB 裁剪规则写一条，`systemBytes` 是完整长度，`system` 是裁剪后的正文。CLI 日志已有 `system` 时绝不重复写；`workbench/switch` 后的新 Agent 会重新写，投影遇切换先清旧正文再等新事件，避免旧正文配新指纹。
- **不改 `request/context` 的既有契约**：每条请求仍然只记 `systemBytes/systemFingerprint`，不复制整段提示词进历史；正文由 `session/system` 提供。`web/src/state/transcript/rows.ts` 的 `RowAccumulator` 捕获 `session/start` 与 `session/system` 的 `system`，填给后续 `request/context`；`session/system` 自身返回 `null`，不在转录里重复显示整段提示词。
- **真机顺序（新会话 `s_e0xyej3z0bepcjgknf4w3yhwmg`）**：`1 session/start → 2 turn/start → 3 user/message → 4 session/system → 5 command/run → 6 step/start → 7 request/header → 8 request/context → 9 llm/call → ...`。seq 4 的 `system` 以 `<!-- workbench:general -->` 开头，`systemBytes=1635`，`systemFingerprint=7926158c3820e68b`；seq 8 的 `request/context` 报同一组字节与指纹。浏览器详细档展开 `System prompt` 后显示这段真实中文提示词，不是 UI 拼出来的。
- **验收截图**：`D:\tmp-shots\audit-context-live-en-final.png`（1280×960 英文亮色详细档，同一屏可见 `/plan Done` 命令节点、Context injection 的 1635 bytes / 指纹、System prompt 的真实正文、统计条 `1 turn · 1 step`、`Sequence 14 Online`）；`D:\tmp-shots\audit-turn-tail-en-final.png` 滚到回合尾，证明英文标点为 `turn 1 ended (error)` 而不是中文全角括号。`D:\tmp-shots\audit-command-live-en.png` 是标点修复前的对照图。
- **测试**：`crates/agent/tests/agent.rs` 的 `http_start_without_system_gets_one_session_system_row` 从真实 HTTP 入口断言只写一次；`tests/e2e/tests/acceptance.rs` 的 HTTP 面契约把 `session/system` 放进合法顺序，同时保留 CLI 路径的 `assert_plain_turn` 不含该行，证明两条路径没有互相污染。

### 4.28 细节打磨：窄屏设置导航、卡片网格、占位色与英文标点

- **900px 以下设置导航不再占掉首屏**：`studio.css` 把 `.settings-nav` 改为 static + 横向 wrap chips，选中态只留底色和边框、去掉左侧 inset 强调线。768px 下原来是 660px 宽、约 250px 高的竖列；现在一行六个节名，正文从首屏开始。560px 自动换成两行，链接仍可点。
- **卡片宽度按内容而不是空轨道**：`nav-cards` / `settings-cards` 从 `auto-fill minmax(225/220px, 1fr)` 改为 `auto-fit minmax(200px, 1fr)`。768px 下三张包卡和三档过程卡都是整齐三列；1280px 下 `auto-fit` 把空轨折掉，三张卡铺满内容宽，而不是三张窄卡加一条空列。≤720px 两处都改成单列，避免 560–720px 出现 2+1 的孤儿行。
- **字号行在 560px 不再被挤成 7 个字宽**：`.settings-font-row` 在 ≤720px 变单列，滑块换到说明下方并吃掉剩余宽度。这里修的是一个真实的层叠错误：响应式块原来写在 `.settings-font-row` 基础规则之前，同特异性被后面的基础声明覆盖，浏览器仍算两列；把整块移到 `settings.css` 末尾后才生效。560px 真机复验 `.settings-font-row` 单列 465px，说明和滑块都完整。
- **英文句号回到英文**：`FontSizeRow.tsx` 里写死的 `。` 拆成 `settings.font.currentBefore` / `currentAfter` 两个 i18n 键；英文实测 `Currently 14px, default 14px.`，中文仍是 `。当前 14px，默认 14px。`。新增 `SettingsPage` 用例断言英文不含全角句号，并在 `afterEach` 恢复中文，避免英文测试污染其他用例。
- **占位文字不再用浏览器默认灰**：`.nav-input::placeholder` 明确使用 `--text-muted`；composer 占位也从 78% 混合改为完整 muted。1280 实测两者均为 `rgb(100, 105, 97)`，在 `rgb(244, 244, 239)` 上对比度 5.10:1；11.5px 的输入提示也过 4.5:1。
- **侧栏 tooltip 先给完整标题**：折叠轨道和宽栏都把标题放第一行；折叠态第二行是相对时间与状态，第三行保留 id；宽栏第二行是工作区，第三行 id。1280/768 下被省略号截断的会话名现在 hover 能看全，id 仍可追溯。`Sidebar.test.tsx` 保留「id 仍可达」的断言，并新增折叠态 tooltip 必须含完整标题。
- **验收截图**：`polish-final-settings-1280.png`、`polish-final-new-1280.png`、`polish-final-session-1280.png`、`polish-final-settings-768.png`、`polish-final-new-768.png`、`polish-final-session-768.png`、`polish-final-session-768-collapsed.png`、`polish-final-settings-560-stacked2.png`、`polish-final-settings-560-process2.png`、`polish-final-new-560.png`。560px 的字号行与过程卡另有 DevTools 注入预览图，作为改源码前的对照。

### 4.29 设置页改成 Morrow 式 Modal 组件壳：结构照搬，命名与视觉换回 HAIJIWE

- **为什么重做**：上一版只借了 Morrow 的「左栏 + 单面板 + tablist」信息架构，仍然把设置做成 `#/settings` 全页表单，标题、关闭、图标分类、底栏与覆盖层都没了；用户对着 560px 截图指出「没用到这个组件 UI」。这一版把 `SettingsModal` 的壳真正落成 HAIJIWE 的 `settings-dialog`：窗口级 `settings-layer` + `role="dialog"` 面板，标题栏（设置 + 关闭）、左侧分类栏（图标 + 名称）、右侧唯一滚动面板、面板页头、设置卡、底栏说明 + 「完成」。桌面 1080×820；900px 以下整屏，不把 1080 的固定宽塞进 560。
- **打开与关闭**：设置不再是替换主内容的路由。`App` 记录最后一个非设置路由 `viewRoute`；`#/settings` 只负责挂覆盖层，`AppFrame` 继续按 `viewRoute` 渲染会话或新会话页，因此底下的会话不会被卸载、右栏与终端不会被掐断。关闭（X / 完成 / Escape / 点遮罩）回到打开设置前的 hash；直接以 `#/settings` 冷启动时背景回落到新会话页。`SettingsPage` 的 `role="dialog"`、`aria-modal`、`aria-labelledby` 与打开时焦点落在当前 tab 都已接上；关闭后焦点回到打开它的那个按钮，Tab 被圈在 dialog 内，四个关闭入口走同一个 `onBack`。
- **组件层级**：`SectionShell` 现在把页头（h2 + 说明）放在卡外，内容放进 `.settings-section-card`。这是 Morrow 设置中心与普通表单最明显的差别：读者先看见「这一节是什么」，再看见「这一节能改什么」，不会每节都变成一张从头包到尾的大白纸。每个节仍是 `role="tabpanel"`、`hidden={!active}`、`tabIndex={active ? 0 : -1}`；tab 按钮带 `aria-selected`、`aria-controls`、`tabIndex`，方向键（上下左右）、Home、End 会同步切换面板并把焦点放到新 tab。
- **视觉边界**：只使用 HAIJIWE 的类名与令牌：`settings-dialog`、`settings-nav`、`settings-panel`、`settings-section`、`settings-section-card`、`settings-row`、`settings-choice`；选中项是 2px `--accent` 左线 + `--bg-raised` 底，面板头与卡是 `--bg` / `--bg-raised` 两层纸；图标是 HAIJIWE 的单字符线标（`◐ ≡ ▦ ✦ ⚿ ⓘ`），不是 Morrow 的 lucide。没有 `st-*`、黑金、serif、Zustand 或 Electron 依赖。
- **层叠与窄屏**：设置层 `z-index: 80`，高于 AppFrame 的移动抽屉（sidebar 71、mask 70），否则 560px 打开侧栏时设置会被抽屉切成左右两半。`settings-panel` 在移动端 `flex: 1 1 auto` 填满剩余高度，短节不会把底栏顶到中间。900px 以下左栏变横向分类条；≤620px 让分类条换行，英文的六项不再被横向滚动条藏掉最后两节。`scrollbar-gutter: stable` 仍保留，从高的「外观」切到矮的「关于」时卡片不横跳。
- **一处真实的层叠缺陷（保留）**：`studio.css` 里曾留着一整段旧设置页样式，与 `settings.css` 抢同一批选择器。第一次 768px 截图因此左栏消失、卡片占满整行；已从 `studio.css` 删掉整段设置样式与 1100/900px 下的设置规则，设置页布局只由 `settings.css` 定义。
- **选中 chip 的 hover 层叠（保留）**：主题/语言按钮同时是 `.button`、`.button-ghost` 与 `.settings-choice`；`.button-ghost:hover:not(:disabled)` 的特异性高于 `.settings-choice[aria-checked='true']`，鼠标停在选中项上时会把选中边框改成透明。现在选中规则提到 `.button.settings-choice[aria-checked='true']` 并显式覆盖 `:hover` 的边框、底色与文字色，选中态在 hover 下仍然可见。
- **真机读数**：1280×960 亮色下 dialog 1080×820（x=100、y=70），左栏 184×693，面板 client 879，外观卡 819×486，底栏 1078×59；六节 `scrollWidth ≤ clientWidth + 2`。768×900 整屏，左栏一行 49px，面板 client 753、外观卡 729，面板 `scrollHeight 770 > clientHeight 746` 可滚；560×900 整屏，左栏中文 49px、英文 83px 两行，面板 client 545、外观卡 521，底栏 51px。560px 下恢复按钮仍是内容宽，不铺满整行。
- **验收截图**：`settings-dialog-1280-zh-final.png`（1280×960 亮色中文，dialog + 会话背景）、`settings-dialog-1280-light-v2.png`（1280×960 亮色中文，冷启动新会话背景）、`settings-dialog-560-zh-v2.png`（560×900 亮色中文，整屏、左栏一行）、`settings-dialog-560-en-v4.png`（560×900 亮色英文，左栏两行）、`settings-dialog-768-light-v1.png`（768×900 亮色中文，整屏）、`settings-dialog-1280-dark-final.png`（1280×960 暗色中文）、`settings-dialog-1280-process-v1.png`（过程节）、`settings-dialog-1280-workbenches-v1.png`（工作台节）。这些截图来自 5173 上的新前端源码，不是 9400 里的旧二进制。

## 5. 与 DSH 的行为差异（诚实清单）

- 停靠的开合、页签和右栏宽度会存在本机浏览器里，刷新后恢复；DSH 刷新重置。全屏仍是一次性的，不恢复。
- **左栏的分组标题只写项目名**（路径最后一段），完整路径在 title 属性上；`D:` 这种只有盘符的情况退回 shortWorkspace 的「…/前一段/末段」。DSH 的分组是用户可命名的工作区，haijiawe 的工作区是启动参数里的一个路径，所以这一格只能是推导出来的名字，不是读者自己起的。
- **颜色是照 DSH 实测值对上的，不是照设计规范推的**：侧栏 rgb(27, 27, 28)、卡片 rgb(21, 21, 23)、composer rgb(44, 44, 46) 三个值来自 DSH 真窗口的像素取样。DSH 换主题时这三个值不必跟着变——haijiawe 有自己的三层令牌，--bg-nav 在亮色主题下走 bluish-100。`web/src/styles.css` 当前 2647 行，没有逐行读完；这一轮做的是静态声明级颜色审计（16 个文件 / 1038 条声明，`lowContrast` 与 `hardcoded` 都为空，§4.26），加上运行时六面可见文本对比度审计。静态审计覆盖 token 与真实 tint，但不等于逐条阅读布局规则：隐藏态、未进入截图的错误态与极端窄屏仍需后续按需补。
- 左栏版本号现在和设置页共用 `/healthz` 的 `version`；读不到仍画 `—`，不按协议版本编一个。它显示的是构建版本（本机为 `v0.0.0-dev`），不用于开关特性。
- 字号已接线，但**只覆盖主要文字表面**：`web/src/styles/base/typography.css` 让正文、composer、工具参数与输出、代码块、编辑器文本、终端与错误码跟着 `--haijiawe-font-size-*` 变（真机实测设为 18 后 `body` 与 `.composer-input` 的计算字号都是 18px）。侧栏的 13/12/11px、状态栏、设置页自身、按钮与头部标题仍写死 px——它们是次要标签，不是读书的地方；文件头列明了这张清单，没有假装全站都跟着变。
- 新建会话快捷键是 **Alt+N** 不是 Ctrl+N：Chrome/Edge 保留 Ctrl+N，页面抢不回来；DSH 是桌面壳所以能用 Mod+N。左栏提示与 App 的 keydown 都已按 Alt+N 落实。
- 沙箱与审批在设置页只读：它们由启动参数决定，界面上能放宽沙箱的开关是后门。
- **dock 与 tabs 现在生效；四个包声明页之外另有跨包计划页与全局浏览器页**：`dock` 决定进会话时右栏默认开哪一页（none 不开、files、terminal、manuscript），`tabs` 决定 tab 条上有哪些包声明页。文件、终端、手稿三页已接；包里写这三个以外的东西仍会被过滤掉，tab 条退回「至少文件」而不是画一个点不开的页。「计划」不来自包声明：它读会话日志里最新一次成功的 `todo_write`，任何工作台都能看到；页签由前端插在工作区之后，空计划也如实写「还没有计划」。浏览器页同样不来自包声明，`withGlobalDockTabs` 把它追加在所有包页签之后，任何会话都能用；它不改变后端的 `tabs` 白名单。工作区与终端页上方另有一条计划摘要：完成数 / 总数、当前步和进度，换页签时不消失；点它打开整页计划，计划页自己激活时摘要让位，不重复两块同样的数字。停靠状态的开合与当前页按会话存在本机浏览器里，右栏宽度按窗口存在本机浏览器里；刷新后恢复。全屏仍是瞬态，刷新回到普通网格——把整窗让给右栏不该成为默认。`skills` 与 `experts` 字段已生效：非空时装配层只把列出的技能/专家交给对应工具（见 [15-workbenches.md](15-workbenches.md) §8）。
- **改动模式现在是双区**：工作区的「改动」或「本轮改动」打开时，上方是 diff / 按轮改动，下方是 212px 的同会话终端。终端不再由面板自己持有一条 socket：App 每会话创建一份 `TerminalStore`，整页「终端」页签和双区底部的 `TerminalDock` 读同一份日志、同一条连接；切到编辑器只是收起底部视图，不重开连接。没有打开改动或终端时，不会为一次会话预先连一条终端 socket。双区里的终端输入仍是逐条命令，一次一条，与整页终端一致。
- **回合尾接上本轮改动**：每轮结束时，`ChatTurnTail` 的宿主槽除了回复 / 工具 / 耗时，还多一行「第 N 轮改动 · N 个文件 · +A −B · 文件预览 · 查看改动」。数据只来自 `turnChanges` 里已报告行号的写入；点击由 App 打开右栏并切到文件页，`Workbench` 收到 `changesRequest` 后切到「本轮改动」，不先闪一下编辑器。请求带着被点那一行的轮号，右侧列表会把对应一轮滚进视野并短暂标出，多轮会话里不会只看得到最新一轮；老 `Transcript` 回退路径也接了同一行。窗口太窄或没有右栏时不画这一行，避免放一个点不开的按钮。
- 头部模型可能显示「未记录」：新建会话时模型留空，`session/start` 里就没有模型（进程的 `--model` 默认值不写进日志），实测 `detail.model` 是空串。要显示这一轮真正用的模型，得从 `request/header` 事件折出来，属后续。
- 可自愈的读失败现在先自己重试三次（约 4.6s）才把消息落到面板上：一次连接重置不该留下一块死面板。404 这类不会自愈的失败立刻报，不等阶梯。
- 过程可见性三档（精简/标准/详细）接上了，默认**标准**：精简只留你、助手、审批、错误、压缩提示；标准的边界是「工具调用与一轮结束」；详细画日志里真实存在的每一行（包括未知事件）。切到详细时多出来的行会立刻出现——虚拟化器原本要等下一次事件才重排，一个实测到的真 bug，已修。
- **reasoning 与图片/文件插槽都已接上，边界不同**：`assistant/message.reasoning`（§4.0.15）已从 SSE 一路落到 ReasoningRow，真机上能展开看到（§4.17）；`user/message.attachments` 现在保留 `id/name/path/bytes/mediaType`，文件附件画真文件卡、图片附件经会话级 loader 读 `/api/sessions/{id}/attachments/{id}` 后画图（§4.21）。仍然只有日志里写明的附件：本地工作区路径 `fileMediaUrl` 对没有 blob id 的引用返回 undefined，这种引用不会画成图片，而是退回文件卡。
- **消息动作条现在有「复制」与「从这里分支」**：回合尾的 `MessageIconActions` 接上了真实 `forkAt`，切点来自 `turn/end` 的 `endSeq`，不是时间戳；压缩标记也只在日志里真有压缩事件时出现。压缩事件本身还没有单独的事件卡，`context/compressed` 仍走既有的 `CompactionItem`。
- **运行时钟不是日志里的一行**：它由 `state.rows` 里最后一个 turn/start 折出 `startTime`，渲染在虚拟化列表之外，所以不参与「第 n 行 = 第 n 条记录」的对应，也不进滚动锚定的行索引；会话断开时`paused` 让读数停住。
- **过程折叠的三条取舍**：`turn/start`、`turn/end` 在精简/标准档只算结构（计入「已收起 N 行过程记录」，不画行），详细档照画；没有工具行的过程组不折，事件行直接铺开（否则 `session/start` 会得到一个只有一行的折叠头）；回合尾只在**非精简档**出现，且只报有根据的字段——provider 没给用量就不写 token。
- **过程组的活动词表是本地维护的**：过程头由 DSH 的 `processTitle` 生成，词表在 `web/src/components/transcript/ChatProcessGroup.tsx` 的 `TOOL_ACTIVITY`，收 `fs_*` 与 DSH 风格别名，未收录的工具归到 `tools`（显示「调用工具」）而不是露出 `fs_xxx`。它不会自动跟着新工具走：加内置工具时顺手补一行，否则读者看到的是「调用工具」。
- **过程组的收起是 CSS 替身，body 留在 DOM 里**：DSH 用 `flow-motion.ts`（22.9KB）的高度动画折 body；我们只用 `[data-step-process]:has(> div > button[aria-expanded=true]) > [data-step-process-body]` 控显隐。代价是收起的组里那些行仍然在 DOM 中（真机读数 `bodyRows:1` / `bodyVisible:false`），所以「DOM 里有」不等于「读者看得见」——测试判可见性要顺 `aria-expanded`，不能拿 `querySelector` 是否为空当判据。
- **标准档的过程头不带次数**：DSH 只报活动（「写入文件」），§4.8 里那个「· 1 次」是自己加的，已去掉。
- **整回合折叠没有接**：`foldCompletedTurns` 与 haijiawe 自己的三档是两套机制，同时生效会打架；适配层让 `useChatNodeProcess` 恒返回 `undefined`，`ChatNodeSeat` 因此永远渲染成员。
- **过程组没有 DSH 的展开动画**：`flow-motion.ts`（22.9KB）与 `use-chat-viewport.ts`（51KB）没有搬，展开是瞬时的高度变化；虚拟化仍按条目算，滚动锚定沿用原有实现。
- **容器换成了 DSH 的，长会话的代价也说清楚**：默认路径现在是 `ChatView`（§4.18），它按 DSH 的假设工作——服务端有 older 分页、滚动位置可持久化、划词交互有 `dispatchInteraction`。分页现在接上了（§4.22：首屏只读尾页、`before` 向前翻、旧页 prepend），但老 `Transcript` 仍全量读取；划词面板也不会弹（没有 `dispatchInteraction` 的接收方）。滚动位置已经改成按会话存浏览器本地存储（§4.18 第 5 条），但**它记的是锚点行 + 偏移，不是像素**：锚点行不在（被压缩挡住、换了档位）时会重锚到第一行并如实改写存档，而不是假装回到原处。换来的是 DSH 的贴底跟随、反向滚动、回合轨与「回到最新」。老的虚拟化转录留在 `localStorage['haijiawe.chatView']='off'`，长会话撑不住时一个键退回去。
- **新容器的文件通路依赖「右栏能展开」这一个前提**：助手正文里像路径的片段现在是可点的（`a.md-file-link`），点了会开右栏的文件面板并跳到那一行（给了 `line` 时）。窄窗口（`< 900px`，没有右栏）里这条通路如实失败并说「右栏的文件面板没打开，跳不过去。」——不是静默什么都没发生。老的 `Transcript` 路径里没有这条通路（它不经过 ChatViewHost 的 `openFile`），也不经过 Markdown 的 opener 注册。
- **WS 快照与 HTTP detail 是两种形状（刻意）**：快照 session 是 protocol-1 冻结的八键 `StreamSession`，不带 title/workbench/pendingApproval；客户端把快照合并进 HTTP detail 而不是替换，首条用户消息后补读一次 detail 取标题。判据与理由见 §4.5 与契约 §4.8。

## 6. 判据（本机实测，Windows）

> 这一节是阶段一/二当时的本机读数，不是当前包体与门禁读数；当前首屏、上限与余量见 [web/README.md](../web/README.md) 的 2026-12-06 表。

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0 |
| `npx vite build`（web） | exit 0，708ms |
| `node scripts/bundle-budget.cjs` | exit 0；eager 4 file 685170 raw / 208480 gzip（上限 2019227 raw / 614400 gzip）；total 96 files 1440184 gzip（上限 1638400）；lazy 92 files 是 Monaco 与语法，开文件才取。**raw 上限已于 2026-11-26 重新推导**：它是 gzip 承诺（614400）除以实测压缩比（0.3043），不是当年那个「写下来就没再算过」的 700000；推导过程写在 `web/scripts/bundle-budget.cjs` 的文件头，`--print-ratio` 可以随时重算 |
| `npx vitest run`（web 全量） | **57 files / 626 passed**（阶段一之前是 42 / 413，阶段一是 52 / 531） |
| 真机探针（Edge headless + CDP，1400×900 与 700×900） | 外壳 58 PASS / 0 FAIL；停靠与手稿 31 PASS / 0 FAIL；设置页与过程三档 22 PASS / 0 FAIL。脚本是一次性验收工具，在树外不入库 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0，38.25s；两份 SHA-256 同为 `29CA775BC9B91E8F4F81146B14739C132D26474EA7253B92AA4DF8F39A3ABB63` |
| `pwsh .\check.ps1` | exit 0，69.3s，`check: ok`；Rust 聚合 **1621 passed / 0 failed / 117 套件**（本轮没有改 Rust）；links 287 相对链接 + 521 反引号路径 / 112 文件 |

新增或重写的测试（按文件）：columns 13、AppFrame 25、Sidebar 9、NewSessionPage 9、SessionHeader 12、WorkbenchPicker 17、theme 14、api/workspace/workbenches.ts 12、state/workspace/workbenches.ts 15、state/workspace/dock.ts 12、DockPanel 7、state/manuscript/manuscript.ts 20、ManuscriptPage 13、state/preferences/preferences.ts 8、state/transcript/rows.ts 28、Transcript 13、SettingsPage 20、App 4（重写）、state/workspace/workbench.ts 46。后端判据见 [15-workbenches.md](15-workbenches.md) §9（1621 passed / 117 套件，check.ps1 ok）。

真机探针覆盖的链路（每条都有截图与读数落在临时目录）：新建页四张包卡按 general/chat/coding/writing 排序且 general 预选带「默认」→ 空工作区时创建按钮 disabled → 填路径选「写作」→ 创建后 hash 进会话、头部切换器显示 ✒写作、服务端 detail.workbench=writing → 发一条消息，假 provider 实收 **12 个工具、没有 shell/worktree**，system 头部带 `<!-- workbench:writing -->` → 头部切「编程」→ detail 跟着变，下一轮 system 换成 coding 标记、**14 个工具、shell 与 worktree 回来了**，roles 是 system,user,assistant,user（历史重放而不是重启）→ 右栏开合、手柄键盘与拖拽、关闭后编辑器仍是同一个 DOM 节点 → 设置页换亮色真的重绘背景（rgb(21,21,23) → rgb(249,250,251)）、偏好写进 localStorage 的 h.ui-theme、字号三行禁用并写明原因、恢复默认回到 system → Alt+N 回新建页、Ctrl+B 收 rail、900px 自动收、700px 抽屉开合、回 1400px 恢复展开。

### 6.1 六处修复 + 快照冻结这一轮（本机实测）

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0 |
| `npx vitest run`（web 全量） | **59 files / 669 passed**（上一轮 57 / 626） |
| `pwsh .\check.ps1` | exit 0，80.2s，`check: ok`；Rust 聚合 **1627 passed / 0 failed / 118 套件**；links 287 相对链接 + 529 反引号路径；translations 3 对结构一致 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0；两份 SHA-256 同为 `57669A401CC2A0CC1CF2DA4ED3896977C46DBB86A1467CBE621492D731A8F135` |
| 真机探针 `verify-uifix.mjs`（Edge headless + CDP，1400×900 与 1000×900） | **19 PASS / 0 FAIL** |

一次没复现的瞬时失败要记下来：第一轮探针的 02/03 截图里出现过一条「读取这个会话失败：http_400: Bad Request」横幅（带重试入口），而同一次运行里 WebSocket 仍把对话送齐、头部标题也补读成功；随后三次复跑（包括把每个 fetch 的状态与响应体都记下来的整轮探针）零失败请求、横幅不再出现。`http_400` 是客户端在响应体不是契约信封时的合成码，所以这一次失败的理由没有被服务端说出来；未复现就不编根因，记为待观察。

探针读数（都是实测）：空态说「这个会话还没有消息」且不再提档位；输入框占中列宽 **94%**（右栏开）/ **98%**（右栏关）/ **93%**（1000px 窄屏），发送按钮在输入框下一行；工具面板收起成 30px 一行、长解释不可见但一句未删；右栏空态说明折着；发一条消息后头部标题就是那条消息原文而不是 id；中列行**零分隔线**、宽 **748px**；标准档序号/事件类型行可见 **0**、详细档 **6**；回列表后左栏有一条标题是消息原文，其余 17 条没发过消息的会话仍退回 id。截图六张落在临时目录：`uifix-01-empty.png` 到 `uifix-06-list.png`。


### 6.2 DSH 聊天呈现切片这一轮（本机实测）

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0 |
| `npx vitest run`（web 全量） | **61 files / 678 passed**（上一轮 59 / 669；新增 ChatSlice 7 条 + chatNodes 2 条） |
| `pwsh .\check.ps1` | exit 0，83.4s，`check: ok`；Rust 聚合 **1627 passed / 0 failed / 118 套件**（本轮零 Rust 改动，跑只为记录）；日志落在树外临时目录 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0，37.86s；两份 SHA-256 同为 `9E0A8B0ED94A1D60ACA391F57194E4D1428E00390750BB6A9EE4FE5FA4F3662B` |
| 真机探针 `verify-dshslice.mjs`（Edge headless + CDP，1400×900） | **13 PASS / 0 FAIL** |

探针读数：助手回复里的 fenced code 画出工具条（语言标签 `rs` + 换行 + 复制），复制按钮点完变「已复制」且 `clipboard.readText()` 以 `let needle = 42;` 开头（真剪贴板，不是只改 label）；换行点完 `pre` 带上 `md-pre-wrap` 且按钮变「不换行」；`**加粗**` 画成 strong、行内 code 画成 code、列表两条 li；用户气泡文字与发送原文逐字相同；思考行 **0**（haijiawe 日志没有 reasoning 事件，这条断言是诚实的「暂无挂点」而不是假装有）；标准档序号/事件类型行 0；关右栏后中列行宽 **748px**。截图 `dshslice-01-fence.png`、`dshslice-02-wrap.png` 落在树外临时目录。

探针自己踩的两个坑记下来免得下次再踩：CDP 的剪贴板权限名是 `clipboardReadWrite`/`clipboardSanitizedWrite`（写 `clipboard-read` 会 -32602）；click 之后同步读 DOM 读到的是旧值，要等一帧。另有一次端口 9490 的运行在「new-session page renders」上瞬时失败随后崩在 null 查询，换端口复跑全绿——记为探针启动竞态，未编根因。

### 6.3 DSH 切片二（消息动作 / 压缩标记 / 运行时钟）这一轮（本机实测）

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0 |
| `npx vitest run`（web 全量） | **61 files / 682 passed**（上一轮 61 / 678；新增 ChatSlice 4 条） |
| `npx vite build`（web） | exit 0，655ms |
| `pwsh .\check.ps1` | exit 0，53s，`check: ok`；Rust 聚合 **1627 passed / 0 failed / 118 套件**（本轮零 Rust 改动，跑只为记录）；日志落在树外临时目录 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0，30.23s；两份 SHA-256 同为 `F100B2CE747E92CE5824C06AA6C2764D65412C417C7DCEB3AA7E114FA7434601` |
| 真机探针 `verify-slice2.mjs`（Edge headless + CDP，1400×900） | **17 PASS / 0 FAIL** |

探针先把假 provider 的 `GET /__delay?ms=6000` 打开，再发一条消息，才抓得到运行时钟：时钟出现时盒子与列同宽同左（490×40 @ x=280）、里面只有一个可见标签「正在思考 1秒」、`role=status` 的隐藏标签实测 1×1（读 `textContent` 会看到「正在思考正在思考 1秒」，那是给读屏器的那一份，屏上不重复）、分隔线宽 490；回合落地后时钟立刻消失。每行消息**只有一条**动作条（用户 1、助手 1，不是在每个事件行上都长一颗），点复制后标签变「已复制」且 `clipboard.readText()` 逐字等于发送原文。压缩标记这一轮**没有挂点**：这个会话的日志里没有压缩事件，断言写的是「本会话没有压缩标记」——诚实的空缺，不是假装接上了。截图 `slice2-01-running.png`、`slice2-02-actions.png` 落在树外临时目录。

### 6.4 DSH 第三切片（回合结构 / 过程折叠 / 回合尾）这一轮（本机实测）

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0 |
| `npx vitest run`（web 全量） | **63 files / 698 passed**（上一轮 61 / 682；新增 chatEntries 9、ChatFlow 6、Transcript 1 条直播回归，其余为既有用例改到新语义） |
| `npx vite build`（web） | exit 0，548ms |
| `pwsh .\check.ps1` | exit 0，46.4s，`check: ok`；Rust 聚合 **1627 passed / 0 failed / 118 套件**（本轮零 Rust 改动，跑只为记录）；日志落在树外临时目录 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0，32.36s；两份 SHA-256 同为 `8CC12ADFAA43FD673FF7CCCE342DE04BE377602187A5F175D448B550DC1DC41B` |
| 真机探针 `verify-slice3.mjs`（Edge headless + CDP，1400×900） | **23 PASS / 0 FAIL** |

探针读数的过程本身就是证据链：第一次跑 **16 PASS / 5 FAIL**（其中三条是产品缺陷：直播不画行、`fs_write` 文案、「2 条回复」），修完复跑 **20 PASS / 1 FAIL**（剩下那条是分隔线，A/B 查明是 CSS 引入顺序），删掉组件内 import 后复跑 **23 PASS / 0 FAIL**。三次运行用的是同一个假 provider（`node:http` 8895：先回一次 `fs_write src/main.rs` 的工具调用，再回正文「写好了。」并带 `usage{prompt_tokens:1200,completion_tokens:45}`）与同一个演示工作区 `D:\haijiawe-ui-refresh`。

### 6.5 DSH 第四切片（过程组换成原件）这一轮（本机实测）

| 命令 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（web） | exit 0（本轮从 13 条收到 0 条） |
| `npx vitest run`（web 全量） | **63 files / 697 passed**（上一轮 63 / 698；净 −1：删 `processLabel` 1 条、加详细档 flat 1 条） |
| `npx vite build`（web） | exit 0，678ms |
| `pwsh .\check.ps1` | exit 0，60s，`check: ok`；Rust 聚合 **1627 passed / 0 failed / 118 套件**（本轮零 Rust 改动，跑只为记录）；日志落在树外临时目录 |
| `cargo build --release -p haijiawe-cli --offline` + 拷进 `bin/haijiawe.exe` | exit 0，39.46s；两份 SHA-256 同为 `3723F9D52F2A83D3BF1D6292535208CAF2DF50048C4E66674A9D4E3DF8DA23BF` |
| 真机探针 `verify-slice3.mjs`（同一脚本，端口换 9492） | **23 PASS / 0 FAIL** |

读数：标准档过程头文本「写入文件」（既没有「· 1 次」，也没有 `fs_` 前缀）、`aria-expanded=false`、`bodyVisible=false` 而 `bodyRows=1`（CSS 替身把 body 留在 DOM 里，见 §4.9 与 §5）；回合尾「1 条回复 · 1 次工具调用 · 119 毫秒 · 1.2k tokens」；你/助手 chrome 计数 0；列 x=280 宽 490（`max-width:748px` 是上限，右栏开着只有这么多可用宽）；行分隔线 `border-style:none`。点开过程头得 `aria-expanded=true`、`bodyVisible=true`、展开体 1 行工具卡；再点收起。切详细档得 `[data-step-process]` 计数 **0**、`.row-tool` 直接平铺 1 条、事件行 11 条、你/助手 chrome 回来。截图 `slice3-01-collapsed.png`、`slice3-02-expanded.png`、`slice3-03-verbose.png` 落在树外临时目录。

一处仍是本树的：展开后工具卡内部还是 `ToolCard`（真机截图里能看到 `fs_write`），DSH 的工具卡没搬（见 §7）。
### 6.6 DSH 第五切片（回合尾换成原件）这一轮（本机实测）

| 门禁 | 读数 |
| --- | --- |
| `npx tsc --noEmit`（workdir `D:\h\web`） | exit 0（本轮从 42 条降到 0） |
| `npx vitest run` | **63 files / 698 passed**（上一轮 697，新增回合尾接线 1 条） |
| `pwsh .\check.ps1` | exit 0，`check: ok` |
| `node scripts/check-links.cjs` / `check-translations.cjs` | 288 链接 + 558 反引号路径全解析；3 对译文结构一致 |
| `bin/haijiawe.exe` SHA-256 | `33A059CC38DDE1CDD22CE9DB6ECE05DDE6947403CCCD19093FEA31B7F2B7A0D7`（vite 643ms + cargo 33.74s） |

**测试锁住的东西**：`ChatFlow.test.tsx` 新用例断言回合尾容器带 `data-turn-tail`、里面含我们的中文小结、且至少有一个按钮（原件的动作条）。收起/展开与用量面板的可见性由文件的 `aria-expanded` 与`详细档`决定，真机复验留到批次全部搬完之后统一做。

### 6.7 批 5–7 与改名这一轮（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 类型 | `npx tsc --noEmit`（`web/`） | exit 0 |
| 前端测试 | `npx vitest run`（`web/`） | **63 files / 698 passed** |
| 全量门禁 | `pwsh ./check.ps1` | exit 0，`check: ok`（33.1s；Rust 1627 passed / 118 套件） |
| 文档链接 | `node scripts/check-links.cjs` | 288 相对链接 + 558 反引号路径 / 112 文件，全解析 |
| 译文结构 | `node scripts/check-translations.cjs` | 3 对一致 |

测试数没有变：这一轮改的是「谁在画」而不是「画什么」，用户行与助手行的文案仍由同一批行对象决定。

### 6.8 真缺陷 A/B 修完这一轮（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 类型 | `npx tsc --noEmit`（`web/`） | exit 0 |
| 前端测试 | `npx vitest run`（`web/`） | **63 files / 699 passed**（+1：过程组不被不可见行切碎） |
| 前端构建 | `npx vite build`（`web/`） | exit 0（648ms） |
| 全量门禁 | `pwsh ./check.ps1` | exit 0，`check: ok`（Rust 1627 passed / 118 套件） |
| 二进制 | `cargo build --release -p haijiawe-cli --offline` + 拷贝 | 37.95s；`bin/haijiawe.exe` SHA-256 `3426E186AEBA3AC68C25F68F0B7B01FBEBF9C36446EDA5E78FE8D54DE00EEA1` |

真机读数（`D:\tmp-shots\shot-agent.mjs`，Edge headless + CDP，会话 `s_604wm8cyjkf6apqj9125w7yfsg`）：过程头一组「运行命令、读取文件、编辑文件」；回合尾「1 条回复 · 12 次工具调用 · 46.8 秒 · 7.9k tokens」；21 行；两条用户消息都是气泡形态。截图 `D:\tmp-shots\shell\agent-01-top.png`、`agent-02-bottom.png`、`agent-03-expanded.png`。

必须如实说的一次波动：第一次 `check.ps1` FAILED，`crates/mcp/tests/stdio.rs` 的 `per_call_timeout_is_not_sticky` 报 `initialize: Timeout(... request 1 timed out after 199ms)`。当时并行跑着三个 Edge 截图进程；单独重跑该测试 25 passed，空载重跑全量门禁 exit 0。这是既有的并行抖动（`docs/13-handover.md` 第 3 条），没有改断言。

### 6.9 回合导航轨这一轮（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 类型 | `npx tsc --noEmit`（`web/`） | exit 0 |
| 前端测试 | `npx vitest run`（`web/`） | **63 files / 702 passed**（+3：`railItemsOf` 每轮一刻度、锚 key 真实存在、预览压平并按 160 字符截断） |
| 前端构建 | `npx vite build`（`web/`） | exit 0（625ms） |
| 全量门禁 | `pwsh ./check.ps1` | exit 0，`check: ok`（47s）；Rust 聚合 **1627 passed / 0 failed / 118 套件**；links 290 相对链接 + 586 反引号路径 / 112 文件；translations 3 对结构一致 |
| 二进制 | `cargo build --release -p haijiawe-cli --offline` + 拷贝 | 35.95s；`bin/haijiawe.exe` SHA-256 `E0175EF6DEBEF2693F8FA1F472DADE8972FC6241239855ABFF3E88A4F4B32AE8`（与 `target/release/haijiawe.exe` 逐字相同） |

真机读数（`D:\tmp-shots\verify-rail.mjs`，Edge headless + CDP，1400×1000，会话 `s_604wm8cyjkf6apqj9125w7yfsg` 两轮）：`innerHeight 912px`（修前 288px）、`scrollHeight 912`、`clientHeight 727`、贴底 `scrollTop 185`；两个刻度 `{x:1360, w:28, haijiawe:10}`，`aria-label` 为「跳到第 1 轮」「跳到第 2 轮」；点第 1 → `scrollTop 0`，点第 2 → `scrollTop 185`；悬停出预览浮层。截图 `D:\tmp-shots\shell\rail-03-scrolled.png`。

必须如实说的又一次波动：第一次 `check.ps1` 在 test 阶段 FAILED，`tests/ws/src/lib.rs` 的 `golden_ws_transcripts` 报 `connection 0 close: 远程主机强迫关闭了一个现有的连接。 (os error 10054)`。那一次是我刚跑完 CDP 截图探针就紧接着跑门禁；单独重跑 `cargo test -p haijiawe-ws` → 2 passed，空载重跑全量 → `check: ok`。与 §6.8 记的是同一类并行抖动（`docs/13-handover.md` 第 3 条），没有改断言。

**两条操作教训（都会让下一次排查走错路）：**

1. **Windows 上不能覆盖正在运行的 exe。** `Copy-Item` 会失败，而那一行 stdout 只打出旧文件的哈希——我因此一度以为「编译没生效」，白查了一轮 `build.rs`。停进程、确认 `bin/haijiawe.exe` 与 `target/release/haijiawe.exe` 哈希一致、再启动，这三步不能省；`Copy-Item` 要带 `-ErrorAction Stop`。
2. **前端改了必须重建 exe 才看得到。** 界面是编进二进制的（`crates/server/build.rs` 把 `web/dist` 写进 `OUT_DIR`），所以顺序是 `vite build` → 触碰 `crates/server/build.rs` 强制重跑 build script → `cargo build --release` → 重启服务。只跑 `vite build` 再刷新页面，看到的还是旧包。

### 6.10 剩下两件这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0（ChatView 试搬时 114 条，撤出后归零） |
| `npx vitest run` | **63 files / 702 passed** |
| `pwsh .\check.ps1` | exit 0，`check: ok`（60.8s），日志 `D:\tmp-shots\check-stats.log` |
| 新增源 | `StatsPills.tsx` / `StatsPills.module.css` / `contract/turn-metrics.ts` / 三个替身类型文件 |

### 6.11 统计条接线这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **65 files / 711 passed**（+9：`sessionStats.test.ts` 6 条、`ChatStatsBar.test.tsx` 3 条） |
| `pwsh .\check.ps1` | exit 0，`check: ok`（57.3s），Rust 聚合 **1627 passed / 0 failed**，日志 `D:\tmp-shots\check-stats2.log` |
| `bin/haijiawe.exe` 与 `target/release/haijiawe.exe` | SHA-256 同为 `54CAC07D21D63339374E70362678D4CB44D6E30DC97436B51CA694058BAE8E44` |
| 真机（Edge headless + CDP，端口 9520） | 统计条 `present:true / text:"2 轮 · 17 步" / isButton:true`；点开 `role=dialog` aria-label「会话活动」，两行「模型用时 35.2 秒」「工具用时 25.1 秒」 |
| 独立核算（脚本读 jsonl） | `turns=2, steps=17, llmMs=35193, toolMs=25063` —— 与界面逐项一致 |

### 6.12 思考与用量拆分这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **65 files / 727 passed**（+16：思考 6 条、用量拆分 10 条） |
| `pwsh .\check.ps1` | exit 0，`check: ok`（68.8s），Rust 聚合 **1633 passed / 0 failed / 118 套**，日志 `D:\tmp-shots\check-reasoning2.log` |
| 首轮 `check.ps1` | **红**：`cargo fmt` 有差异 + clippy `clone_on_copy`（`crates/cli/src/chat/chat/turn.rs:1474`）。`cargo fmt --all`、去掉 `reported.clone()` 后重跑才绿 |
| `bin/haijiawe.exe` 与 `target/release/haijiawe.exe` | SHA-256 同为 `41E8B1CD28BDAFD8E591459D07710A8A4478316F71B880190280C56B65A21063` |
| 真机（Edge headless + CDP，端口 9530，**14 PASS / 0 FAIL**） | 思考披露 `[data-variant="think"]` 1 处、默认收起、`data-state=ok`；点开后 `data-expanded=true` 且正文含「再决定要不要重排」 |
| 真机用量条 | `[data-composer-stat="usage"]` 文本 `120 tokens·缓存命中 40%`；点开 `role=dialog`「用量」四行：`输入（未命中缓存） 60 tokens` / `缓存读取 40 tokens` / `输出 20 tokens` / `缓存命中 40%` |
| 真机回合尾 | 一条回复的尾巴写 `1 条回复 · 36 毫秒 · 120 tokens`（60+40+20，不是 inputTokens+output 的 120+20） |
| 日志实证（`D:\haijiawe-ui-reasoning-home\sessions\s_6bcfteyf9g792xy7qrhczwm6hm.jsonl` seq 8） | `{"reasoning":"先看一眼日志里有没有这一行，再决定要不要重排。","usage":{"cacheReadTokens":40,"inputTokens":100,"outputTokens":20,"uncachedInputTokens":60}}` |
| 假 provider | `D:\tmp-shots\fake-reasoning.mjs`（8895）：`prompt_tokens=100` + `cached_tokens=40`，即 OpenAI 口径的**含命中**计数 —— 界面上的 60 是按 §4.17 的减法拆出来的 |

真机踩到的一件事：思考只有一行时，收起态摘要与展开态正文**是同一句话**，所以「展开后能看到更多」这条断言不能只看文本包含，改用 `data-expanded` 属性判断，正文内容另行断言含第二句。这不是缺陷，是 DSH 原件的摘要规则（收起态取第一行）在这一段恰好等于全文。
### 6.13 容器整搬这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **67 files / 736 passed**（上一轮 727，+9：`chatSnapshot` 5 条、`ChatViewHost` 4 条） |
| `npx vite build` | exit 0，633ms |
| `pwsh .\check.ps1` | exit 0，102.2s，`check: ok`；Rust 聚合 **118 套 / 1633 passed / 0 failed**（本轮没改 Rust）；links 293 相对链接 + 604 反引号路径 / 112 文件；archcheck ok；日志 `D:\tmp-shots\check-chatview.log` |
| `bin/haijiawe.exe` | SHA-256 `F2177E7668101198898FF7D40D7978372D4AF085CF480E3293AA62DEDBC5026E`，14,598,656 B（与 `target/release/haijiawe.exe` 同） |
| 真机探针 `verify-chatview.mjs`（Edge headless + CDP，端口 9540–9544，1400×1000） | **15 PASS / 0 FAIL** |

探针读数（都是实测）：默认就是新容器（老的 `.transcript-shell` 不在），`localStorage['haijiawe.chatView']='off'` 后回到老容器、新容器不在；节点 4 个 = 日志 4 条消息（2 用户 2 助手）；`[data-slot="conversation.chat.flow"]` 在；列宽 **748**、x=459（滚动区 1120 宽、padding 16），`--chat-content-width` 读出来就是 `748px`；滚动区 671 高、内容 2462；初始 `[data-chat-following-tail]` 存在、`scrollTop=1791=2462−671`；把 `scrollTop` 设 0 后标记消失并出现「回到最新」；点它之后 `scrollTop` 回到 1791 且标记回来；回合轨 nav 的 aria-label 是「回合导航」，里面有 2 个 `button[data-index]`（两轮各一个）。

运行时钟另测一轮（把假 provider 的块间隔从 5ms 放到 60ms）：发一条消息后 `[role=status]` 1 个、文本「正在思考」，回合结束后 0 个、行数 4→6。截图：`cv-01-old-container.png`、`cv-02-chatview.png`、`cv-03-scrolled-up.png`、`cv-04-back-to-bottom.png`、`cv-05-top.png`、`cv-06-running.png`、`cv-07-finished.png`（`D:\tmp-shots\shell\`）。

### 6.14 文件链接与阅读位置这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **69 files / 751 passed**（上一轮 736；本轮 +15：`openInWorkbench` 5 条、`chatScroll` 3 条、`Workbench` 1 条、`ChatViewHost` 2 条、`SessionView` 2 条，另有 `ChatViewHost` 的 2 条由旧语义改写） |
| `npx vite build` | exit 0，1.58s |
| `pwsh .\check.ps1` | exit 0，81s，`check: ok`；Rust 聚合 **118 套 / 1633 passed / 0 failed**（本轮没改 Rust）；日志 `D:\tmp-shots\check-link2.log`。首轮曾在 test 阶段以 `STATUS_STACK_BUFFER_OVERRUN` + `regex_syntax ... not available in rlib format` 失败，单跑同一条测试 6/6 通过、重跑门禁即绿——是构建环境的偶发，不是代码 |
| `bin/haijiawe.exe` | SHA-256 `267E322A329C3A047B7835C800133A2390EC5A84119DCD0354FEB007E1576F73`，14,598,656 B（与 `target/release/haijiawe.exe` 同） |
| 真机探针 `verify-link6.mjs`（端口 9558） | **8 PASS / 0 FAIL** |
| 真机探针 `verify-link7.mjs`（端口 9560） | **6 PASS / 0 FAIL** |

读数（都是实测）：`.dock-files-slot` 初始宽 **0**、右栏开关 `aria-pressed=false`；正文里 `a.md-file-link` 的文本是 `main.rs`；点它之后 `.wb-tab` 出现 `main.rs×`、右栏文本含 `println`、轨宽 **629**；手动收起回 0、再点又到 629。滚动那条：真滚轮（`Input.dispatchMouseEvent` 的 `mouseWheel`，程序化改 `scrollTop` 不算读者动作）后存储里是 `{"anchorKey":"evt:8","anchorTop":-338,"scrollTop":460}`；刷新后 60/150/300/600/1200/2500ms 六个采样点全部 `top=460`、存档原样、`[data-chat-following-tail]` 不存在；再滚到底则标记回来、存档被清（\(null\) 就是「我在跟尾部」）。

根因与修法见 §4.18 第 5 条的表；这里只记读数。一个必须写下来的判据：**DOM 里有没有标签不等于读者看不看得见**。第一版修完 `openInWorkbench` 返回 `true`、`.wb-tab` 也确实存在，但轨宽 0，人看到的是「点了没反应」；探针不看返回值，只看 `getBoundingClientRect().width`。

截图：`link6-01-file-open.png`、`link6-02-scrolled.png`、`link6-03-restored.png`、`link7-01-dock-opened.png`（`D:\tmp-shots\shell\`）。

### 6.15 对 DSH 真界面的配色与左栏形状这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **69 files / 752 passed**（上一轮 751；本轮 +1：`Sidebar.test.tsx` 的「分组标题写最后一段、完整路径留在 title」） |
| `npx vite build` | exit 0，812ms |
| `pwsh .\check.ps1` | exit 0，97s，`check: ok`（本轮源码上跑的；日志 `D:\tmp-shots\check-ui.log`） |
| `bin/haijiawe.exe` | SHA-256 `456B775A9443CC6EC458A45164C335F51D03432F94AE442F4DDA212B700FE37D`（与 `target/release/haijiawe.exe` 同） |
| 真机截图 | `D:\tmp-shots\haijiawe-chat-v2.png`（1936×1048，新外壳） |
| 对照图 | `D:\tmp-shots\cmp-left2.png`（DSH 左栏与我们的并排） |

读数（Edge headless + CDP，`D:\tmp-shots\shot-chat-v2.mjs` 与 `D:\tmp-shots\measure-meta.mjs`，端口 9581）：`.nav` 背景 `rgb(27, 27, 28)`；composer 盒 `rgb(44, 44, 46)` 且 `{x:729, y:903, w:748, haijiawe:102}`；`.hs-head` `{x:280, y:8, w:1646, haijiawe:44}`；工具面板宽 748。分组标题 `textContent` 是 `haijiawe-ui-link`、`title` 属性是 `\\?\D:\haijiawe-ui-link`；`.nav-folder` 在 DOM 里而标题文字里没有任何图标字符。状态栏五项依次是 `status-dot`、`空闲`、`demo-model`、`序号 10`、`在线`。

两张对照截图：DSH 与我们的窗口都在 1936×1048 下取，左栏 0..300px 裁出来并排放大 1.4 倍（`cmp-left2.png`）。逐像素取样用的是同一台机器上的 PIL（`D:\tmp-shots\cmp2.py`、`zoom.py`）。

一个必须写下来的判据：**「看起来像」要用颜色值和盒子量出来，不能用形容词**。这一轮的四处修法全部来自两边的实测读数差；凭印象调色只会把 35 改成另一个猜的数。

### 6.16 停靠持久化与左栏版本号这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0（`D:\tmp-shots\web-tsc-frame-final.log`） |
| `npx vitest run` | **74 files / 796 passed**（上一轮 73 / 789；新增 `state/app/frame.test.ts` 3 条、`DockStore` 持久化 4 条、App 版本 1 条） |
| `npm run build` | exit 0，**1380 modules**，`D:\tmp-shots\web-build-frame2.log` |
| `cargo build --bin haijiawe` | exit 0，`D:\tmp-shots\haijiawe-build-frame2.log` |
| 编程包持久化 | 初始 `files / 800`；切终端并把宽度调到 `776` 后刷新，仍是 `terminal / 776`；再收起右栏刷新，仍关着（`open:false`） |
| 写作包刷新 | 手稿页在包详情回来前不被纠偏成工作区；刷新后仍是「手稿」激活、`open:true` |
| 左栏版本 | `/healthz` 的 `0.0.0-dev` 显示为 `v0.0.0-dev`，与设置页同源 |

本轮真机脚本：`D:\tmp-shots\verify-frame.mjs`（端口 9659，编程包）与 `D:\tmp-shots\verify-frame-writing.mjs`（端口 9660，写作包）。截图 `studio-frame-persist-1600.png`、`studio-frame-reload-1600.png`、`studio-frame-closed-1600.png`、`studio-frame-writing-reload-1600.png`。两次刷新后的开合/页签/宽度读数一致；未测亮色主题。

### 6.17 浏览器页签、工具卡档位与附件图片这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0（`D:\tmp-shots\web-tsc-all2.log`） |
| `npx vitest run` | **77 files / 817 passed**（`D:\tmp-shots\web-vitest-all2.log`） |
| `npm run build` | exit 0，**1385 modules**（`D:\tmp-shots\web-build-all1.log`） |
| `cargo build --bin haijiawe` | exit 0（`D:\tmp-shots\haijiawe-build-all1.log`） |
| 浏览器页签 | 编程包下 `dock-tab-browser` 可点；地址 `127.0.0.1:9711/browser-a.html` 打开后 iframe `src` 为该地址；再开 `browser-b.html`，后退回 A、前进回 B |
| 刷新恢复 | 刷新后仍是 `dock-tab-browser`，地址与 iframe 仍是 `browser-b.html`；说明页签与地址记忆都按会话生效 |
| 亮色 | `haijiawe.ui-theme` 设为 `light` 后重绘为白底；浏览器工具栏、iframe 边框与警告/状态行没有出现暗底残留 |
| 工具卡档位 | 标准档真机 DOM 中 `.tool-name` 与 `.tool-call-id` 计数都是 `0`；内部工具名只留给详细档 |
| 写作包 | 写作会话的 tab 条是 `手稿 / 计划 / 工作区 / 浏览器`，默认仍激活「手稿」；浏览器作为全局页出现，没有被包声明过滤 |
| 附件图片 | 向 `s_7e6ypp2r4qy744vjb8eyvkawrr` 发一张 26,566B 的 PNG，日志记录 `id=35eb40ce72431621023af5611045739c`；界面里 `.chat-user-image` 的 `src` 是 `blob:http://127.0.0.1:9642/…`，`naturalWidth=420`，同一条消息的文字气泡在图片下方 |
| 附件路由 | `GET /api/sessions/{id}/attachments/{id}` 返回 `Content-Type: image/png`、`X-Content-Type-Options: nosniff`、`Content-Disposition: attachment`、`Cache-Control: private, max-age=31536000, immutable` |

本轮真机脚本 `D:\tmp-shots\verify-browser.mjs`（端口 9661，profile `D:\tmp-shots\edge-browser-check`）与 `check-extra.mjs`（复用 9661 查标准档与写作包），截图 `studio-browser-a-1600.png`、`studio-browser-b-1600.png`、`studio-browser-light-1600.png`、`studio-browser-writing-1600.png`、`studio-attachment-light-1600.png`。工具卡的档位又用真机 DOM 对数（标准档 `.tool-name`/`.tool-call-id` 均为 0），不再只靠单测。

### 6.18 长会话分页与回合尾分叉这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **77 files / 820 passed**（上一轮 77 / 817；新增 `client` 2 条、`sessionStore` 1 条，`chatEntries` 补 `endSeq` 断言） |
| `npm run build` | exit 0，**1385 modules** |
| `cargo build --bin haijiawe` | exit 0 |
| `cargo test -p haijiawe-server --test session_title` | **6 passed**（新增向后读页与 fork 路由两条） |
| 向后读页 | 会话 `s_7e6ypp2r4qy744vjb8eyvkawrr`：`after=0&limit=10&before=36` 返回 `from=26,to=35`、10 条；再 `before=26` 返回 `from=16,to=25`，顺序升序 |
| 560 事件会话首屏 | 真机首屏 500 条，第一条 `history message 61`；`[data-chat-history]` 可用，按钮可点 |
| 加载更早 | 点一次后变成 559 条用户消息，第一条 `history message 2`；`[data-chat-history]` 消失（`from=1`），没有错误横幅 |
| 回合尾分叉 | 真机点第一颗「从这里分支」后地址从 `#/s/s_7e…` 切到 `#/s/3dd…`，子会话只剩被点的那一轮，无错误横幅；服务端 `POST /fork` 真机返回 `201`、`lastSeq=35`、`turns=2` |

真机脚本 `D:\tmp-shots\verify-fork.mjs`（端口 9662）与 `verify-paging.mjs`（端口 9663）；截图 `studio-fork-before-1600.png`、`studio-fork-after-1600.png`、`studio-paging-tail-1400.png`、`studio-paging-loaded-1400.png`。560 事件会话与分叉子会话是临时验证数据，验证完已从 `C:\Users\Administrator\.haijiawe\sessions` 删除。

### 6.19 消息级分叉、压缩卡与词条这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **77 files / 822 passed**（上一轮 77 / 820；新增 `ChatFlow` 助手分叉与 `TranscriptRow` 压缩卡各 1 条） |
| `npm run build` | exit 0，**1385 modules** |
| `cargo build --bin haijiawe` | exit 0（只改前端后重建，确保内嵌资源更新） |
| 暗色助手分叉 | 会话 `s_7e6ypp2r4qy744vjb8eyvkawrr` 的 2 个助手行各有 1 颗可用分支按钮，另 2 颗在回合尾；点第一颗助手按钮后地址切到 `#/s/fb1cba5b01b77d730ed6702f8d315082`，子会话 `assistantRows=1`、`turnTails=1`、无错误横幅 |
| 亮色分叉 | `haijiawe.ui-theme` 设为 `light` 后同一路径 `branchButtons=4`、`assistantRows=2`、`turnTails=2`；按钮与复制图标没有暗底残留 |
| 词条审计 | `node D:\tmp-shots\audit-i18n.mjs` 输出 `known=149, used=117, missing=[]` |

真机脚本 `D:\tmp-shots\verify-message-fork.mjs`（端口 9664）与 `verify-message-fork-light.mjs`（端口 9665）；截图 `studio-message-fork-before-1600.png`、`studio-message-fork-after-1600.png`、`studio-message-fork-light-1600.png`。临时子会话与 560 事件会话均已从 `C:\Users\Administrator\.haijiawe\sessions` 删除。

### 6.20 命令与上下文、全站双语、双主题审计这一轮（本机实测）

| 检查 | 结果 |
| --- | --- |
| `npx tsc --noEmit`（workdir `web`） | exit 0 |
| `npx vitest run` | **77 files / 827 passed**（新增 rows 的 terminal 合并、拒绝二次合并、request/context 不伪造正文、compaction 合并与可见性） |
| `npm run build` | exit 0（约 0.7s，1385 modules） |
| `cargo build --bin haijiawe` | exit 0，服务重启后 `/healthz` 200（当前 PID 51892） |
| 终端真机 | 会话 `s_2jnxzc5fzym8xc6mb4pesdwasw` 跑 `echo haijiawe-terminal-probe`，日志 `terminal/run` seq 45、`terminal/end` seq 46；界面显示命令、耗时 253ms、回显、`Done`，退出码 0 |
| 请求上下文 / 详细档 | 详细档出现 `Context injection` 与 `System prompt` 行；没有正文，只报字节与指纹，没有编正文；`request/header` 等过程行按详细档展开 |
| 英文界面 | `verify-i18n3.mjs`（端口 9676）强制 `haijiawe.ui-locale=en` 后逐页截图；页面标题为 `haijiawe local UI`，设置/新会话/标准会话/详细会话/终端/浏览器六面除会话标题、消息正文等用户数据外，界面文案无 CJK 残留 |
| 中文切回 | 设置页点「中文」后 `locale=zh`、标题回 `haijiawe 本地界面`，同一页立即重挂载，不刷新 |
| 英文语法 | 回合尾为 `1 reply` / `1 file` / `Turn 3 · Changes`，过程行为 `32 process rows collapsed`；不再出现 `1 replies` / `1 files` |
| 附件入口 | 英文 composer 的按钮为 `Attach`，原生 file input 的「选择文件 / 未选择文件」不再显示；中文为「选择文件」 |
| 亮色审计 | 六面 `issueCount` 全 0，`darkBlocks` 全空；选中包卡改为浅绿纸面 + 森林边框 |
| 暗色审计 | 六面 `issueCount` 全 0；状态绿、增行绿、错误红、链接陶土色在深底上均过 4.5 |
| 词条审计 | `node scripts/audit-i18n.cjs`（workdir `web`）输出 `zhKeys=852, enValues=824, missingEn=[], unknown=[]`；`audit-strings2.mjs` 源码中文字面量 0 |

截图：`D:\tmp-shots\i18n-settings-en.png`、`i18n-settings-zh.png`、`i18n-new-en.png`、`i18n-session-en.png`、`i18n-session-verbose-en.png`、`i18n-terminal-en.png`、`i18n-browser-en.png`；亮色 `audit-light2-*.png`，暗色 `audit-dark4-*.png`。亮色审计脚本 `audit-light2-theme.mjs`（端口 9675）、暗色 `audit-dark4-theme.mjs`（端口 9677）；两者都强制主题并禁缓存。校准口径：运行时可见文本逐层合成背景审计，不是静态 CSS 逐行审计。

### 6.21 命令节点、上下文正文、双语与静态颜色审计收口（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| Rust 全量 | `cargo test --offline` | **1688 passed / 0 failed**（含 `--test contract`、`--test conformance`、`routes_table`、`server_features`、`acceptance`） |
| 架构门禁 | `cargo run -q -p archcheck --` | `archcheck: ok (.)` |
| Clippy | `cargo clippy --offline --all-targets -- -D warnings` | exit 0 |
| 文档链接 | `node scripts/check-links.cjs` | 325 相对链接 + 705 反引号路径 / 113 文件，全部解析 |
| 译文结构 | `node scripts/check-translations.cjs` | 3 对，`translations match the originals` |
| 前端类型 | `npx tsc --noEmit` | exit 0 |
| 前端全量 | `npx vitest run` | **78 files / 837 passed**（含 `sessionStore` 定时器发布与 `i18n` 回合尾标点修复后的全量复跑） |
| 前端构建 | `npx vite build` | exit 0（684ms；最终复跑） |
| 词条审计 | `node scripts/audit-i18n.cjs` | `zhKeys 857 / cjkValues 807 / enValues 825 / missingEn [] / usedKeys 720 / unknown []` |
| 源码中文字面量 | `node scripts/audit-strings2.mjs` | `count 0 / unique 0` |
| 模块级 t() 冻结 | `node scripts/audit-module-t.mjs` | `[]` |
| 亮色静态声明审计 | `node scripts/audit-light-css.mjs` | `declarations 1035 / files 16 / lowContrast [] / hardcoded [] / hardcodedCount 0` |
| 真机事件 | 会话 `s_e0xyej3z0bepcjgknf4w3yhwmg` | seq 4 `session/system`（1635 bytes / `7926158c3820e68b`）、seq 5 `command/run /plan`、seq 8 `request/context` 同指纹；详细档展开显示真实系统提示词 |
| 英文复数 | 同一真机页 | 统计条 `1 turn · 1 step`；单测覆盖 `2 turns · 3 steps` |
| 英文标点 | 同一真机页 DOM | 回合尾 `turn 1 ended (error)`，不再是中文全角括号 |
| 会话首屏 | 端口 9400 全新页面 | 修复前后台 webview 的 rAF 不触发会永远停在 `Connecting / Sequence 0`；改用 `setTimeout(16)` 发布快照后，打开会话即加载到 `Sequence 14 Online` |

截图：`D:\tmp-shots\audit-context-live-en-final.png`（1280×960 英文亮色详细档，命令节点 + 上下文 1635 bytes/指纹 + 真实系统提示词 + `1 turn · 1 step` + `Sequence 14 Online` 同屏）、`audit-turn-tail-en-final.png`（同一页滚到回合尾，`turn 1 ended (error)` 标点可见）、`audit-command-live-en.png`（标点修复前对照）、`audit-command-light-en.png`（旧标准档对照）。限制：这些都是 1280×960 的英文亮色会话页；设置页、新会话页的英文截图沿用 §6.20，未重拍；未知 slash 命令拒绝态没有日志节点。

### 6.22 UI 细节打磨这一轮（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 前端类型 | `npx tsc --noEmit` | exit 0 |
| 前端全量 | `npx vitest run` | **78 files / 838 passed**（新增 `SettingsPage` 英文标点与 `Sidebar` 折叠 tooltip 断言） |
| 词条审计 | `node scripts/audit-i18n.cjs` | `zhKeys 861 / cjkValues 809 / enValues 826 / missingEn [] / usedKeys 722 / unknown []` |
| 亮色静态声明审计 | `node scripts/audit-light-css.mjs` | `declarations 1038 / files 16 / lowContrast [] / hardcoded [] / hardcodedCount 0` |
| 前端构建 | `npx vite build` | exit 0，686ms（最终构建） |
| 二进制 | `cargo build --bin haijiawe --offline` | exit 0，3.12s；由最终构建重启 9400 服务 |
| 真机 1280×960 | 英文亮色，实际 9400 页面 | 设置导航竖列、包卡三列 271px、过程卡三列 240px；composer 占位 `rgb(100,105,97)` / 13px；正文 `1 turn · 1 step` |
| 真机 768×900 | 同一页面 | 设置导航横向 chips、正文从首屏开始；包卡三列 222px；过程卡三列 217px；字号行仍两列且文字列 335px |
| 真机 560×900 | 同一页面 | 设置字号行单列 465px，说明不再竖排成 7 字宽；过程卡单列；包卡单列；设置导航两行 chips |
| 侧栏 tooltip | 实际 DOM 读数 | 宽栏 `标题\n工作区\nid`；折叠态 `标题\n相对时间 · 状态\nid`，14 条未命名会话仍靠时间与 id 区分 |

截图：`polish-final-settings-1280.png`、`polish-final-new-1280.png`、`polish-final-session-1280.png`、`polish-final-settings-768.png`、`polish-final-new-768.png`、`polish-final-session-768.png`、`polish-final-session-768-collapsed.png`、`polish-final-settings-560-stacked2.png`、`polish-final-settings-560-process2.png`、`polish-final-new-560.png`。限制：本轮只改了 web 层与文档，没有改 Rust；Rust 聚合测试未重跑。560px 的 DevTools 预览图只用于改源码前的对照，最终读数以上面的正式构建截图与 computed style 为准。

### 6.23 设置页 Modal 组件化这一轮（本机实测）

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 前端类型 | `npx tsc --noEmit` | exit 0 |
| 前端全量 | `npx vitest run` | **78 files / 843 passed**（新增 2 条 `SettingsPage dialog`：dialog 结构 + 关闭/完成；Esc/遮罩/内部点击；另加 1 条 `App` 覆盖当前会话并返回原 hash） |
| 词条审计 | `node web/scripts/audit-i18n.cjs` | `zhKeys 863 / cjkValues 810 / enValues 827 / missingEn [] / usedKeys 724 / unknown []` |
| 亮色静态声明审计 | `node web/scripts/audit-light-css.mjs` | `declarations 1041 / files 16 / lowContrast [] / hardcoded [] / hardcodedCount 0` |
| 前端构建 | `npx vite build` | exit 0，683ms；`index-*.css 141.12 kB`、`index-*.js 733.51 kB` |
| 二进制 | `cargo build --bin haijiawe --offline` | **未完成**：正在运行的 9400 进程锁住 `D:\h\target\debug\haijiawe.exe`，cargo 报 `拒绝访问。 (os error 5)`。没有为了重编去杀进程或换 token。 |
| 文档链接 | `node scripts/check-links.cjs` | 325 相对链接 / 712 反引号路径 / 113 文件，全部解析 |
| 契约译文 | `node scripts/check-translations.cjs` | 3 组，结构一致 |
| 真机 1280×960 | 亮色中文，5173 新前端 | dialog `1080×820`（x=100、y=70）；左栏 `184×693` 竖排；面板 client 879；外观卡 `819×486`；底栏 `1078×59`；六节 `scrollWidth ≤ clientWidth + 2` |
| 真机 768×900 | 同一页面 | 整屏 `768×900`；左栏一行 49px；面板 client 753、外观卡 729；面板 `scrollHeight 770 > clientHeight 746`，可滚 |
| 真机 560×900 | 同一页面 | 整屏 `560×900`；左栏中文一行 49px、英文两行 83px；面板 client 545、外观卡 521；底栏 51px（英文 54px），说明与「完成」均在视口内；恢复按钮保持内容宽 |
| 覆盖层 | 从会话打开设置 | `AppFrame` 继续渲染 `viewRoute` 的会话，dialog 之上压暗；关闭回到打开前的 `#/sessions/<id>`，会话没有被卸载 |

截图：`settings-dialog-1280-zh-final.png`（1280×960 亮色中文，dialog 覆盖当前会话）、`settings-dialog-1280-dark-final.png`（1280×960 暗色中文）、`settings-dialog-768-light-final.png`（768×900 亮色中文，整屏）、`settings-dialog-560-zh-final.png`（560×900 亮色中文，整屏、左栏一行）、`settings-dialog-560-en-final.png`（560×900 亮色英文，左栏两行）、`settings-dialog-1280-process-v1.png`（过程节）、`settings-dialog-1280-workbenches-v1.png`（工作台节）、`settings-dialog-560-process-v1.png`（560 英文过程节，面板填满）、`settings-dialog-over-session-v1.png`（从真实会话打开）。限制：最终验收在 5173 的 Vite dev server 上完成，9400 里的二进制仍是旧 build；因此这些截图只能证明前端源码，不代表已嵌入发布二进制。Rust 未改；`cargo build` 尝试过，但被运行中的 9400 锁住 `haijiawe.exe`。

## 7. 还没做

- **i18n 已做到源码级外置与中英双语**：组件里不再有中文字面量，ZH 861 键 / 其中 809 个含 CJK 的唯一值 / EN 826 条；`audit-i18n.cjs` 的 `missingEn` 与 `unknown` 为空，`i18n.test.ts` 再多一道 key 集合与 CJK 覆盖断言。语言开关与 `document.title` 都跟随；内置包名与说明已翻译，自定义包保留服务端原文。仍未拍板的是「英文是否唯一目标语言」：若还要第三种语言，`i18n.ts` 要再加一张完整表，不能靠英文回退。原生文件控件已换成自己的按钮，不再露出浏览器语言。
- **亮色与暗色已做运行时全页可见文本审计，并补了静态声明级颜色审计**：六面复跑均为 0 问题，亮色深底块归零（§4.26）；静态审计 16 个文件 / 1038 条声明，`lowContrast` 与 `hardcoded` 都为空。这不是把 `styles.css` 2647 行逐条读完；隐藏态、未截图的错误态、极端窄屏以及 reduced-motion 仍需后续按需补。
- **命令与上下文八件已接真实事件面**：终端命令、请求上下文、压缩事务、审批命令、QuotaNoticeHost、推理正文都在真实投影/渲染路径上（§4.24）；slash 的 `/plan`、`/help` 有 `command/run` 日志与幂等路由，上下文正文有 `session/system` 的真实来源（§4.27）。诚实的限制是：现有日志没有 compaction 事务与真实 429/402，因此这两条只有组件/投影测试，没有真机截图；未知 slash 命令仍在 Composer 拒绝、不写日志，不伪造一个「拒绝节点」。
- **容器已整搬（§4.18），代价是分页与虚拟化**：`ChatView` + 五个滚动/划词控制器现在是默认容器；older 分页已接（§4.22），滚动位置只到「浏览器本地存储」，`openFile` 只到「有右栏才生效」；老 `Transcript` 回退仍全量读日志。`@tanstack/react-virtual@3.14.28` 已装。
- 包里的 `skills`、`experts` 字段已生效：非空时装配层只把列出的技能/专家交给对应工具（见 [15-workbenches.md](15-workbenches.md) §8）；服务端不接受运行中的界面改写沙箱或审批，这条是刻意的。新建会话是唯一例外，而且只能收窄：页面从目录拿到 `approvals`，在启动参数允许的范围内选更严的审批模式，写进 `session/start.approve`。
- **工具卡是本树自己的，但不再露内部名**：DSH 的工具卡没有搬；本树的 `ToolCard` 已把 `fs_write` 这类内部工具名与 call id 收进详细档，标准/精简档只说「写入文件」（§4.21）。如果以后要求逐像素对齐 DSH 的工具卡，那是另一件搬用工作，不是当前的口径缺口。
- **浏览器页签是本树自己写的，不是 DSH 的 sidebar-browser**：地址归一化、应用历史、iframe 沙箱、每会话地址记忆与「在系统浏览器打开」已接（§4.21）。诚实的限制是：跨源页面的内部跳转读不到、站点拒绝嵌入时只能外开、关沙箱是当前页临时状态。
- **压缩事务现在有卡，但没有真机数据**：`compaction/start|end|summary-error` 已按最后一条未结束事务合并，成功态让位给摘要行，失败/进行中才画事务卡（§4.24）。现有会话没有 compaction 事件，真机只验过摘要卡的组件路径；助手消息级分叉已在暗色与亮色真机各走一遍（§6.19）。
```text
MIT License

Copyright (c) 2026 DeepSeek

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
