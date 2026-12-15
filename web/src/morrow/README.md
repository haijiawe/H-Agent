# Morrow 宿主壳

这是生产工作台 `#/s/<id>`（以及独立整页 `#/host`）的宿主壳，派生自
`youyuwangzi0001/Morrow@1cc508d`（MIT，见 `LICENSE`）。入口是
`shell/MorrowHostPage.tsx`，由 `web/src/App.tsx` 懒加载；`shell/MorrowHostShell.tsx`
负责固定左栏/中列与可停靠右栏/底栏。旧的 `#/morrow` 预览入口已经退休，书签会被送到
宿主；`shell/MorrowPreviewPage.tsx` 只留作样式与布局的对照夹具，不再进入产品路由。

生产会话页的对话、审批和输入仍由 `web/src/components/session/` 负责，宿主通过
`shared/haijiaweAdapter.ts` 接上同一份 `SessionStore`。

宿主右栏的「团队」页是新的生产入口：它把工具、子代理、交付、成本和团队板装进
同一个懒加载面板，写动作仍走 `api/control` 的现有路由。旧的 `#/classic/<id>`
保留为旧书签兼容回退，不再是产品入口；团队页不依赖它挂载。

## 目录

```text
morrow/
├─ shell/          宿主与兼容夹具：HostPage、HostShell、HostTeamPanel、Sidebar、
│                  Titlebar、ResizeHandle、canvasWidth、Find、Palette
│                  morrow.css、morrow-shell.css、morrow-tokens.css、
│                  morrow-primitives.css、morrow-find.css
├─ shared/         types、icons、inline、fonts、demo、haijiaweAdapter
├─ conversation/   MorrowConversation、MorrowComposer
│                  morrow-chat.css、morrow-composer.css
├─ workspace/      Projects、FileTree、Git、Terminal、Search、Checkpoints、
│                  Canvas、DocPage 及各自的 CSS
├─ work/           Goal、Todos、Progress、Boards、SuperAgent、Skills、
│                  Connectors 及各自的 CSS
├─ memory/         MorrowMemory、MorrowSchedules、morrow-memory.css
├─ delivery/       MorrowPresents
├─ LICENSE         Morrow 的 MIT 文本
├─ README.md       这张图
└─ AGENTS.md       给 agent 的硬规矩
```

## 边界

| 目录 | 拥有 | 不放在这里 |
| --- | --- | --- |
| `shell/` | 宿主入口、可停靠壳、标题栏、左栏、右轨、团队页、画布拖拽、全局搜索/命令面、基础 CSS | 具体业务数据源 |
| `shared/` | 跨面板共享的类型、图标、inline 渲染、字体、demo、真实会话 adapter | 只被一个面板使用的组件 |
| `conversation/` | 中列对话流、输入区 | 会话页的生产 `Composer` |
| `workspace/` | 项目、文件树、Git、终端、工作区搜索、检查点、画布与文档页 | HAIJIWE 的生产工作台 `components/ide/` |
| `work/` | 目标、待办、进展、团队板、子代理、技能、连接器 | `crates/team`、`crates/subagent` 的运行时 |
| `memory/` | 记忆与定时任务 | `crates/schedule` 的规则引擎 |
| `delivery/` | 交付清单 | 生产交付面板 `components/delivery/` |

## 规则

1. 宿主壳的面板只收 props，不直接读 `SessionStore`；真实数据由 `shared/haijiaweAdapter.ts` 折成 `MorrowShellModel`。
2. `morrow` 根下不再新增散文件。新组件先选目录；根目录只保留 `LICENSE`、`README.md`、`AGENTS.md` 和 7 个目录。
3. 测试与源文件同目录，`<Component>.test.tsx`；CSS 跟着 owner 走。`shell/morrow.css` 是唯一的样式汇总入口，顺序是 token → primitives → shell → conversation → workspace。
4. 派生文件头保留 `Derived from ... (MIT). See ../LICENSE.`；不要把上游 `vendor/` 的东西复制进来再改成本地名。
5. 生产壳只通过显式文件路径复用所需面板和 `shell/morrow.css`；不要为了复用把整个预览壳或旧 `#/classic` 拉进首屏。
