---
dir: crates/markdown
layer: L0
role: 供 Markdown 加载器共用的确定性文本、受限读取与拒绝信封
public: [text, fsio, frontmatter, refusal]
may_import: []
must_not:
  - depend on any other crate
  - decide a loader's frontmatter policy
  - touch the network or spawn a process
gate: cargo test -p h-agent-markdown --offline
---

# h-agent-markdown

## 做什么

`h-agent-skill`、`h-agent-experts` 和 `h-agent-workbench` 都从用户拥有的目录读取
Markdown + frontmatter，并把结果变成可逐字节比对的诊断。它们的**策略**不同——技能见坏键警告并丢弃，
名册与工作台直接拒绝——所以解析器留在各自 crate。它们真正共享的是下面的管道：

- `text`：正斜杠路径、固定英文 I/O 措辞、`quote`、词法 `clean_path`、裁掉末尾不完整 UTF-8 字节。
- `fsio`：`Fs` 测试缝、`RealFs`、`Entry`/`Meta`、1 MiB 上限的 `read_capped` 和带动作/路径的 `ReadFailure`。
- `frontmatter`：带引号状态的 `split_flow` 与单层 `unquote`。
- `refusal`：`ErrorCode` 与 `Refusal<K>`，统一各加载器拒绝类型的壳和 `code: message` 显示。

## 公开面

- `text::{display, describe_io, quote, clean_path, trim_incomplete_rune}`
- `fsio::{MAX_FILE_BYTES, Entry, Meta, Fs, RealFs, ReadFailure, read_capped}`
- `frontmatter::{split_flow, unquote}`
- `refusal::{ErrorCode, Refusal}`

## 依赖与边界

L0，只用标准库，没有任何 crate 依赖。它不带任何加载器的错误码枚举、frontmatter 策略或目录遍历规则；
这些属于具体加载器。它也不实现 YAML 的其余部分。

## 不要做

- 不要把某个加载器的 `ErrorKind` 或解析策略搬进来；共享的是壳和底座，不是决定。
- 不要在这里读环境变量、联网、起进程或做缓存。
- 不要为了少写几行而把语义不同的校验（例如各加载器的 `valid_key` 规则）硬合并。