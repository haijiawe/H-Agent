//! 底层名字：全套运行时名字的唯一锚点，固定不可改。
//!
//! 大写 `HAIJIWE` 是展示名与环境变量前缀（`HAIJIWE_*`、`X-HAIJIWE-Protocol`），
//! 小写 `haijiawe` 是包前缀、二进制名、状态目录与协议的机器标识
//! （`haijiawe-*`、`haijiawe.exe`、`~/.haijiawe`、`haijiawe.v1`）。
//!
//! 这个名字是底层锚点：改了二进制名，进程在启动时直接拒绝运行；
//! 改了常量、包名或二进制名却没同步这一个文件，`crates/core/tests/identity.rs`
//! 会失败并指出漂移的那一处。上层展示文案可以另起名字，底层名字不动。

/// 展示名：大写 `HAIJIWE`。
pub const BRAND: &str = "HAIJIWE";

/// 底层机器名：小写 `haijiawe`，也是 crate 包前缀与二进制名。
pub const NAME: &str = "haijiawe";

/// 环境变量前缀，如 `HAIJIWE_HOME`、`HAIJIWE_API_KEY`。
pub const ENV_PREFIX: &str = "HAIJIWE_";

/// 指定数据目录的环境变量。
pub const HOME_ENV: &str = "HAIJIWE_HOME";

/// 默认状态目录名，挂在用户主目录下。
pub const HOME_DIR: &str = ".haijiawe";

/// WebSocket 子协议名。
pub const WS_SUBPROTOCOL: &str = "haijiawe.v1";

/// 每个 HTTP 响应都携带的协议版本头。
pub const PROTOCOL_HEADER: &str = "X-HAIJIWE-Protocol";

/// 当前二进制名和底层名不一致时返回拒绝启动的错误；同名返回 `None`。
///
/// 底层名字固定不可改：改名后的二进制直接拒绝启动，而不是带着错位的
/// `HAIJIWE_*` 与 `.haijiawe` 静默跑下去。
pub fn binary_mismatch_error(exe_stem: &str) -> Option<String> {
    let exe_stem = exe_stem.trim();
    if exe_stem.is_empty() || exe_stem.eq_ignore_ascii_case(NAME) {
        return None;
    }
    Some(format!(
        "error: 底层名字固定为 {NAME}（{BRAND}），当前二进制名是 {exe_stem}；底层名字不可修改，拒绝启动。"
    ))
}
