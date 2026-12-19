---
dir: workbenches
role: 随树发布的工作台能力包；一个目录一个工作台
gate: cargo test -p h-agent-workbench --offline
---

# workbenches

这里放**内置**的工作台能力包。一个工作台是一个目录，目录里一个 `WORKBENCH.md`：
frontmatter 声明它是什么，正文就是它交给模型的系统提示词。

五个包随二进制一起编译进去（`crates/workbench` 的 `builtin()`），所以一台从没建过
`<data>/workbenches` 的机器也能启动，并且拿到的就是这五个。

| slug | 名字 | 默认停靠页 | 允许的页 | 工具 |
| --- | --- | --- | --- | --- |
| `general` | 通用 | none | files, terminal | 全量 |
| `chat` | 对话 | none | 空 | 空 |
| `coding` | 编程 | files | files, terminal | 核心 + `tool_search` |
| `writing` | 写作 | manuscript | manuscript, files | 全量减去 `shell`、`worktree` |
| `ptc` | PTC 模式 | files | files, terminal | 全量，但根模式只向模型暴露 `run_script` |

`ptc` 组合了 `ptc-root` 预设插件：脚本引擎自动开启，模型只看到 `run_script`，
其他工具在脚本里用 `tools.<name>(args)` 调用，完整 schema 用 `help(name)` 按需查。
组合插件的通用语法是 frontmatter 里的 `plugins: [files, shell, ptc-root]`，可用 id 见
`crates/workbench/src/plugins.rs`（未知或重复 id 在读取时拒绝）。非通配符的 `tools` 策略会把
所组合插件声明的工具并入允许名单（本构建没有的工具忽略，`deny` 仍然最后减）。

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
- 不要指望热重载。包在会话建立时读一次；改了包要新建会话才生效。
- 不要用工作台提权。它只能**减**工具，沙箱与审批仍然由启动时的 `--sandbox` /
  `--approve` 决定，一个包不能把 `read-only` 变成 `full-access`。
