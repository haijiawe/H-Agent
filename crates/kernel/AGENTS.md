# kernel/src 的放置规则

`kernel` 是 L3 门面：只做 `pub use`，不拥有任何逻辑。任何行为改动都应回到真正拥有它的 crate，然后在这里补导出。

- `lib.rs`：按来源 crate 分组重导出宿主嵌入所需的最小面；分组之间的注释解释“为什么这个名字必须在门面上”。
- 不新增 `mod`、不写辅助函数、不在这里做类型转换；需要新接缝时先改所属 crate。
- 增删公开名称时同步 `README.md` 的公开面与 `tests/facade_surface.rs` / `host_skeleton.rs` / `minimal_agent.rs`，并重新跑 `cargo test -p h-agent-kernel`。
- 禁止导入 `h-agent-cli`、`h-agent-server`、`h-agent-store` 或任何未在 `may_import` 列出的 crate。