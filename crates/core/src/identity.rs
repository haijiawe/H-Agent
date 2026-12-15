//! 底层名字：全套运行时名字的唯一锚点。
//!
//! 二改时展示名、提示词、README 可以换；包前缀、环境变量、状态目录、WS
//! 子协议、协议头是运行时的底名，换它们要同时改这里，否则
//! `crates/core/tests/identity.rs` 会失败并指出漂移的那一处。
//! 二进制被改名时，`binary_mismatch_note` 只给一行提示，不拦截运行。

/// crate 包前缀、二进制名与各运行时名字的共同词根。
pub const NAME: &str = "wen";

/// 环境变量前缀，如 `WEN_HOME`、`WEN_API_KEY`。
pub const ENV_PREFIX: &str = "WEN_";

/// 指定数据目录的环境变量。
pub const HOME_ENV: &str = "WEN_HOME";

/// 默认状态目录名，挂在用户主目录下。
pub const HOME_DIR: &str = ".wen";

/// WebSocket 子协议名。
pub const WS_SUBPROTOCOL: &str = "wen.v1";

/// 每个 HTTP 响应都携带的协议版本头。
pub const PROTOCOL_HEADER: &str = "X-WEN-Protocol";

/// 当前二进制名和底层名不一致时返回一行提示；同名返回 `None`。
///
/// 只提示、不改变任何行为：调用方把它打到 stderr 就够，不该拒绝启动。
pub fn binary_mismatch_note(exe_stem: &str) -> Option<String> {
    let exe_stem = exe_stem.trim();
    if exe_stem.is_empty() || exe_stem.eq_ignore_ascii_case(NAME) {
        return None;
    }
    Some(format!(
        "note: 底层名字是 {NAME}，当前二进制名是 {exe_stem}；功能不受影响，运行时仍按 {ENV_PREFIX}* 与 {HOME_DIR} 查找。"
    ))
}
