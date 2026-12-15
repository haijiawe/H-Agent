//! Captures the compiler version and release commit for `haijiawe --version`.
//!
//! Why a build script: the Go build stamped `runtime.Version()` at build time.
//! Rust has no runtime version string, and printing a hard-coded one would go
//! stale the moment the toolchain changes, so the value is read once from the
//! compiler that actually builds this binary.
//!
//! The commit is injected by the release workflow as `HAIJIWE_BUILD_COMMIT`.
//! A working-tree build leaves it unset, which is why `--version` prints
//! `unknown` there. The release job verifies the short hash it injected, so a
//! release cannot silently go back to claiming a working-tree build.

use std::process::Command;

fn build_commit() -> String {
    let raw = std::env::var("HAIJIWE_BUILD_COMMIT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    if raw.len() > 12 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
        raw[..12].to_string()
    } else {
        raw
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=HAIJIWE_BUILD_COMMIT");
    println!("cargo:rustc-env=HAIJIWE_BUILD_COMMIT={}", build_commit());
    let version = Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string()))
        .arg("--version")
        .output()
        .ok()
        .and_then(|out| {
            if out.status.success() {
                String::from_utf8(out.stdout).ok()
            } else {
                None
            }
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=HAIJIWE_RUSTC_VERSION={version}");
}
