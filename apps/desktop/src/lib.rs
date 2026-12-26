//! Testable pieces of the H-Agent desktop shell.
//!
//! The Tauri window lives in the binary; the child-process handshake and
//! lifecycle live here so they can be exercised without a GUI on the Windows
//! desktop CI runner.
pub mod server;
