---
dir: crates/workbench
layer: L1
role: 把 Markdown 写的工作台能力包读成可校验的声明
public: [Error, ErrorKind, Result, Workbench, Set, CatalogEntry, Dock, Tab, PresetPlugin, scan, builtin, prompt_for, missing_tools, effective_tools, effective_tools_with_external, valid_slug, ERROR_CODES, DOCKS, TABS, KEYS, PACK_FILE]
may_import: [h-agent-markdown]
must_not: [h-agent-core, h-agent-config, h-agent-session, h-agent-tool, serde, tokio]
gate: cargo test -p h-agent-workbench --offline
---

# h-agent-workbench

## 做什么

读 `workbenches/<slug>/WORKBENCH.md`：frontmatter 是声明，正文是系统提示词。
产出一个被校验过的 `Set`，以及两个纯函数，把声明变成工具名单。

三条决定，和 `h-agent-experts` 同源：

1. **拒绝，不警告。** 读不懂的包是错误，文案里带文件路径和修法。警告会让半个包
   启动一个会话，而丢掉的那半通常正是约束它的那半。
2. **正文是字节。** 提示词逐字节返回，CRLF、tab、看起来像围栏的行、缺失的结尾
   换行都保留。规范化换行会改变模型被告知的内容。
3. **组装是纯函数。** `missing_tools` 与 `effective_tools` 吃名字吐名字，没有时钟、
   没有文件系统、没有注册表句柄，所以「同一个包产生同一个 agent」是一条测试。

## 目录

| 目录 | 放什么 |
| --- | --- |
| `support/` | 共享的 frontmatter 解析、文件读取、错误和引用工具 |
| `pack/` | 读取 `WORKBENCH.md`、内置包、工具收窄（`pack/mod.rs`） |
| `store/` | 把工作台包写回磁盘：`Draft` 序列化并回读校验（`store/mod.rs`） |
| `plugins.rs` | 内置预设插件注册表：id、说明、工具元数据、提示词追加段与运行模式（`ptc-root`）；外部插件名也在这里做语法校验（合法名跳过解析，由宿主对照插件目录） |

`src/lib.rs` 只放模块清单和 re-export。

## 公开面

| 项 | 是什么 |
| --- | --- |
| `scan(root)` | 读一棵树。root 不存在 = 空集（正常机器）；root 是文件 = 拒绝 |
| `builtin()` | 编译进二进制的六个包（general/chat/coding/writing/ptc/creator）。**可失败**，不 panic |
| `Plugins` / `PresetPlugin` | `plugins:` 解析校验（内置与合法外部插件名）、追加提示词（`full_prompt`）和 `ptc_root()` 模式推导；`Workbench::external_plugins()` 暴露外部插件名，`is_builtin_plugin(id)` 区分内外 |
| `Set::get` / `workbenches` / `catalog` | 按 slug 查、按 walk 顺序列、给序列化用的纯数据视图 |
| `prompt_for(set, slug)` | 正文原样；未知 slug 返回 None |
| `missing_tools(pack, available)` | 包点名但本构建没有的工具。通配符时为空 |
| `effective_tools(pack, available)` | 先 allow 后 deny，按 available 顺序，deny 赢 |
| `effective_tools_with_external(pack, available, external)` | 同上，并把模式组合的外部插件声明的工具名并入显式白名单；`deny` 仍最后减 |
| `Dock` / `Tab` / `DOCKS` / `TABS` / `KEYS` | 闭合词汇表，UI 与契约共用同一份拼写 |
| `ERROR_CODES` | 九个稳定错误码，doctor 可以打印全集 |

## 依赖与边界

只用标准库和 L0 共享助手 `h-agent-markdown`（路径/引号/受限读取/拒绝壳），L1。它不知道会话是什么、注册表是什么、HTTP 是什么。过滤真实注册表、拼装最终系统提示词，属于拥有那些东西的调用方（`crates/cli` 的 wiring）。

不引入 serde：`CatalogEntry` 是纯 String/Vec 的接缝，wire 形状由 L3 拥有。

## 不要做

- 不要在这里过滤注册表或起进程。这个 crate 只读文件、只回答问题。
- 不要把 `tools` 变成可选。必填是 fail closed 的那一格。
- 不要接受未知 frontmatter 键。一个 typo 不该静默变成「不限制」。
- 不要截断超限的包。1 MiB 以上拒绝，因为半个提示词是没人审阅过的提示词。
- 不要在库代码里对解析结果 unwrap。`builtin()` 因此返回 Result。
