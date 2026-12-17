# api/ —— 先读 README.md

这里是浏览器与服务端之间的 wire 边界。完整目录和边界见 `README.md`。

四条硬规矩：

1. `api/` 根下只放 `README.md`、`AGENTS.md` 和 6 个功能目录；新路由先选目录，测试跟着源文件走。
2. `core/protocol.ts` 与 `crates/protocol/src/protocol/mod.rs` 同一次提交改；组件只从 `core/types.ts` 拿协议类型。
3. 解码器必须防御：缺字段、旧服务端 404、未知枚举都降级成“未报告/空列表”，不抛错、不编造。
4. `202 accepted` 不等于回合成功；成功与否从事件日志或 board 读。
