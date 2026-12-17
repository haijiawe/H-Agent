# Market 目录规则

`crates/market` 是 L2 插件市场：索引解析、校验和下载、tar/tar.gz 编解码、安装/卸载记录。它只依赖 `h-agent-core` 和 `h-agent-net`。

## 放置

- 包格式放 `src/archive/`；索引、下载、打包、安装、记录放 `src/install/`。
- `shared/error.rs` 放两个目录共用的拒绝词表；不要为某个目录复制一份。
- `src/lib.rs` 只放模块清单和公开 re-export；不要往根新增实现文件。
- 测试跟源文件放在同一个文件；跨 HTTP/安装流程测试留在 `crates/market/tests/`，夹具在 `tests/fixtures/`。

## 模块路径

- `src/lib.rs` 用 `#[path = "archive/<file>.rs"]` / `#[path = "install/<file>.rs"]` 指向实现，`#[path = "shared/error.rs"]` 保留 `error` 模块名；模块名仍在 crate 根，例如 `pub mod inflate;`。
- 不要改 `crate::inflate`、`crate::install`、`crate::store` 等调用路径；公开类型继续从 crate 根 re-export。
- `include_bytes!` 是相对源文件解析的；搬文件后要按新深度调整到 `tests/fixtures/`。

## 边界

- 摘要必须在字节落盘后按实际内容校验；不匹配是拒绝，不是警告。
- 解包路径必须落在目标目录内；符号链接和 `..` 都要在读者和写者两侧拒绝。
- 安装全有或全无；失败不能留下半份记录或半棵目录。
- 门禁：`cargo test -p h-agent-market`、`cargo clippy -p h-agent-market -- -D warnings`、`cargo run -q -p archcheck --offline`。
