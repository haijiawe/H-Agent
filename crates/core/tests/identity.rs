//! 底层名字的门禁守卫。
//!
//! 改上层展示名不需要动这里；但把包名、二进制名或运行时锚点改名却没同步
//! `crates/core/src/identity.rs` 时，这个测试会失败并指出漂移位置。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use haijiawe_core::identity;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("resolve workspace root")
}

fn quoted_values(text: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        let mut value = String::new();
        for next in chars.by_ref() {
            if next == '"' {
                break;
            }
            value.push(next);
        }
        values.push(value);
    }
    values
}

fn section_of(line: &str) -> Option<String> {
    let inner = line.trim().strip_prefix('[')?.strip_suffix(']')?;
    Some(inner.trim_matches('[').trim_matches(']').to_string())
}

fn package_name(manifest: &str) -> Option<String> {
    let mut section = String::new();
    for raw in manifest.lines() {
        let line = raw.trim();
        if let Some(next) = section_of(line) {
            section = next;
            continue;
        }
        if section != "package" {
            continue;
        }
        let Some(rest) = line.strip_prefix("name") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn bin_names(manifest: &str) -> Vec<String> {
    let mut section = String::new();
    let mut names = Vec::new();
    for raw in manifest.lines() {
        let line = raw.trim();
        if let Some(next) = section_of(line) {
            section = next;
            continue;
        }
        if section != "bin" {
            continue;
        }
        let Some(rest) = line.strip_prefix("name") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        if !value.is_empty() {
            names.push(value.to_string());
        }
    }
    names
}

fn member_manifests(root: &Path) -> BTreeSet<PathBuf> {
    let root_manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    let mut members = Vec::new();
    for line in root_manifest.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("members") else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(list) = rest.strip_prefix('=') {
            members = quoted_values(list);
            break;
        }
    }
    assert!(!members.is_empty(), "root Cargo.toml has no members list");

    let mut manifests = BTreeSet::new();
    for member in members {
        let path = root.join(&member);
        if member.contains('*') {
            let parent = path.parent().expect("member glob parent");
            for entry in fs::read_dir(parent).expect("read member glob directory") {
                let entry = entry.expect("read member entry");
                let manifest = entry.path().join("Cargo.toml");
                if manifest.is_file() {
                    manifests.insert(manifest);
                }
            }
        } else {
            let manifest = path.join("Cargo.toml");
            if manifest.is_file() {
                manifests.insert(manifest);
            }
        }
    }
    manifests
}

#[test]
fn identity_matches_workspace_names() {
    let root = workspace_root();
    let name = identity::NAME;
    let prefix = format!("{name}-");
    let mut checked = 0;
    let manifests = member_manifests(&root);
    assert!(!manifests.is_empty(), "no workspace manifests found");
    for manifest in manifests {
        let text = fs::read_to_string(&manifest).expect("read member manifest");
        let package = package_name(&text)
            .unwrap_or_else(|| panic!("{} has no [package] name", manifest.display()));
        // 构建期工具 archcheck 不是产品名的一部分，单独放行。
        if package == "archcheck" {
            continue;
        }
        assert!(
            package == name || package.starts_with(&prefix),
            "底层名字不一致：identity::NAME = \"{name}\"，但 {} 的 [package] name = \"{package}\"。\n底层名字固定不可改：包名前缀应是 `{prefix}`，二进制名应是 `{name}`；门禁报到这里说明有人改断了底层名字。",
            manifest.strip_prefix(&root).unwrap_or(&manifest).display()
        );
        checked += 1;
    }
    assert!(checked > 0, "no product crate checked");

    let cli = fs::read_to_string(root.join("crates/cli/Cargo.toml")).expect("read cli manifest");
    let bins = bin_names(&cli);
    assert!(
        bins.iter().any(|bin| bin == name),
        "底层名字不一致：identity::NAME = \"{name}\"，但 crates/cli/Cargo.toml 的 [[bin]] name = {bins:?}。\n二进制名必须跟着底层名字走。"
    );
}

#[test]
fn identity_constants_agree() {
    let name = identity::NAME;
    assert_eq!(identity::BRAND, "HAIJIWE");
    assert_eq!(name, "haijiawe");
    assert_eq!(identity::ENV_PREFIX, format!("{}_", identity::BRAND));
    assert_eq!(identity::HOME_ENV, format!("{}HOME", identity::ENV_PREFIX));
    assert_eq!(identity::HOME_DIR, format!(".{name}"));
    assert_eq!(identity::WS_SUBPROTOCOL, format!("{name}.v1"));
    assert_eq!(
        identity::PROTOCOL_HEADER,
        format!("X-{}-Protocol", identity::BRAND)
    );
}

#[test]
fn mismatched_binary_is_rejected() {
    assert_eq!(identity::binary_mismatch_error(identity::NAME), None);
    assert_eq!(
        identity::binary_mismatch_error(&identity::NAME.to_uppercase()),
        None
    );
    let error =
        identity::binary_mismatch_error("renamed").expect("different name gives a hard error");
    assert!(error.contains(identity::NAME), "{error}");
    assert!(error.contains(identity::BRAND), "{error}");
    assert!(error.contains("renamed"), "{error}");
    assert!(
        error.contains("拒绝启动"),
        "the mismatch must refuse to start: {error}"
    );
}
