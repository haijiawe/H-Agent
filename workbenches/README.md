---
dir: workbenches
role: 随树发布的工作台能力包；一个目录一个工作台
gate: cargo test -p h-agent-workbench --offline
---

# workbenches

这里放**内置**的工作台能力包。一个工作台是一个目录，目录里一个 `WORKBENCH.md`：
frontmatter 声明它是什么，正文就是它交给模型的系统提示词。

六个包随二进制一起编译进去（`crates/workbench` 的 `builtin()`），所以一台从没建过
`<data>/workbenches` 的机器也能启动，并且拿到的就是这六个。

| slug | 名字 | 默认停靠页 | 允许的页 | 工具 |
| --- | --- | --- | --- | --- |
| `general` | 通用 | none | files, terminal | 全量，搜索模式按需加载 |
| `chat` | 对话 | none | 空 | 空 |
| `coding` | 编程 | files | files, terminal | 核心 + `tool_search` |
| `writing` | 写作 | manuscript | manuscript, files | 全量减去 `shell`、`worktree` |
| `ptc` | PTC 模式 | files | files, terminal | 全量，但根模式只向模型暴露 `run_script` |
| `creator` | 创造模式 | files | files, terminal | 全量；组合 `plugin-dev` 与通用能力，用来改造 H-Agent 自己的插件与模式 |

插件分两类，统一写在 frontmatter 的 `plugins:` 列表里：

- **内置预设模块**（`crates/workbench/src/plugins.rs`）：`files`、`shell`、`search`、`jobs`、
  `skills`、`goal`、`planning`、`compaction`、`delegation`、`ask`、`todo`、`progress`、
  `present`、`document`、`memory`、`ptc-root`、`plugin-dev`。它们可追加提示词段或请求运行
  模式（`ptc-root`）；`plugin-dev` 只带一段插件/模式开发指导。
- **外部插件**（`<dataDir>/plugins/<name>/plugin.json` 或市集包）：写合法插件名即可，模式
  引用它即激活；名字必须是 `^[a-z0-9][a-z0-9._-]{0,63}$`。当前模式引用的插件缺失或
  加载失败会在建运行时直接报错（`workbench "<slug>" requires plugin "<name>"...`），
  不会静默跳过。插件的工具以 `<plugin>.<tool>` 注册，提示词节追加到系统提示词尾部。

未知格式、重复 id 在读取时拒绝。非通配符的 `tools` 策略会把所组合插件声明的工具并入允许
名单（本构建没有的工具忽略，`deny` 仍然最后减）。

`coding` 用 `search: true` 和 `core: [...]` 只直接广告常用工具；其余工具由模型调用
`tool_search` 后，在下一步加入工具列表。`core` 必须是 `tools` 的子集，`search: true`
时不能为空；`batch` 永远不进入核心或搜索结果。

## 怎么写一个

目录名必须等于 frontmatter 里的 `slug`，文件名必须是 `WORKBENCH.md`。别的 `.md`
（包括本文件）不会被当成包，所以你可以在这里写文档。

必填三个键：`slug`、`name`、`tools`。`tools` 必填是故意的——忘写一行就等于放开
全部工具，而 `tools: ["*"]` 是唯一显式说「全量」的写法。

其余键：`description`、`emoji`、`dock`（`none`/`files`/`terminal`/`manuscript`）、
`tabs`、`deny`、`search`、`core`、`skills`、`experts`、`model`、`plugins`。**未知键会被拒绝**，因为把 `tools`
打成 `tool` 会静默变成一个不受限制的包。

`dock` 不是 `none` 时必须出现在 `tabs` 里。`deny` 在 `tools` 之后减，deny 赢；
`deny: ["*"]` 会被拒绝，要「一个工具都不给」请写 `tools: []`。

## 不要做

- 不要在这里放代码。包是数据，正文是提示词，不是脚本。
- 不要直接改这个目录里的内置文件来定制：它们编进二进制、只读。要改就在
  `<dataDir>/workbenches/<slug>/WORKBENCH.md` 写自定义包，或在创造模式里新建/克隆。
- 不要把插件写成内置专用：外部工具、功能和界面都按统一插件目录封装
  （`plugin.json` + `contributes.ui` + `ui/`），模式只负责选择组合。
- 不要用工作台提权。它只能**减**工具，沙箱与审批仍然由启动时的 `--sandbox` /
  `--approve` 决定，一个包不能把 `read-only` 变成 `full-access`。

## 生效时机

Web 进程每轮构建宿主前会重扫工作台根与插件根，并比较能力文件指纹（`WORKBENCH.md`、
插件清单与资源、界面面板、技能文件）；文件改动后下一轮对话自动重建工具面，无需重启。
设置页的「重新扫描插件」调用 `POST /api/plugins/reload` 立即推进能力纪元；创建/保存/删除
自定义模式也会即时报给下一次宿主构建。修改 Rust 源码或内嵌前端资源仍需重新构建并重启。
