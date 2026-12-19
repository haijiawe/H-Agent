//! Operator policy and audit trail for the desktop `computer` tool.
//!
//! Both are plain files under the process data directory so the settings UI and
//! the tool process read the same source of truth without an IPC channel:
//! `<dataDir>/computer-policy.json` and `<dataDir>/computer/activity.jsonl`.
//! The default policy is `allow-all` to preserve the historical behavior on
//! installations that never configured one.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const POLICY_MODE_ALLOW_ALL: &str = "allow-all";
pub const POLICY_MODE_ALLOWLIST: &str = "allowlist";
pub const ACTIVITY_LIMIT_MAX: usize = 500;

/// Which applications/windows the desktop tool may observe or drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComputerPolicy {
    /// `allow-all` keeps the historical unrestricted behavior; `allowlist`
    /// permits only windows/processes matching one of the patterns below.
    pub mode: String,
    /// Process image names or paths; `*` and `?` wildcards are supported.
    pub allowed_apps: Vec<String>,
    /// Window title patterns (case-insensitive, `*`/`?` wildcards).
    pub allowed_windows: Vec<String>,
    /// Applications explicitly authorized for control (input actions). This is
    /// separate from the operator's per-call tool approval: observation may be
    /// allowed while control of an app still requires naming it here. Empty
    /// means "same as allowedApps" for backwards compatibility.
    pub authorized_apps: Vec<String>,
    /// Window title patterns (case-insensitive, `*`/`?` wildcards) explicitly
    /// authorized for control. A matching window may be driven even when its
    /// process is not in `authorizedApps`; this is the persistent, window-level
    /// grant. Empty means none.
    pub authorized_windows: Vec<String>,
    /// Whether the tool may synthesize system-wide mouse/keyboard input.
    /// Closed by default: observation works, input is refused until the
    /// operator turns this on.
    pub allow_system_input: bool,
}

impl Default for ComputerPolicy {
    fn default() -> Self {
        Self {
            mode: POLICY_MODE_ALLOW_ALL.to_string(),
            allowed_apps: Vec::new(),
            allowed_windows: Vec::new(),
            authorized_apps: Vec::new(),
            authorized_windows: Vec::new(),
            allow_system_input: false,
        }
    }
}

/// One audit row written for every `computer` tool invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerActivity {
    pub ts: i64,
    pub action: String,
    #[serde(default)]
    pub target: String,
    pub allowed: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
}

pub fn policy_path(data_dir: &Path) -> PathBuf {
    data_dir.join("computer-policy.json")
}

pub fn activity_path(data_dir: &Path) -> PathBuf {
    data_dir.join("computer").join("activity.jsonl")
}

pub fn load_policy(data_dir: &Path) -> ComputerPolicy {
    let Ok(bytes) = fs::read(policy_path(data_dir)) else {
        return ComputerPolicy::default();
    };
    serde_json::from_slice::<ComputerPolicy>(&bytes)
        .map(|policy| normalize(policy).unwrap_or_default())
        .unwrap_or_default()
}

pub fn normalize(mut policy: ComputerPolicy) -> Result<ComputerPolicy, String> {
    let mode = policy.mode.trim().to_ascii_lowercase();
    if mode != POLICY_MODE_ALLOW_ALL && mode != POLICY_MODE_ALLOWLIST {
        return Err(format!(
            "policy mode must be {POLICY_MODE_ALLOW_ALL:?} or {POLICY_MODE_ALLOWLIST:?}"
        ));
    }
    policy.mode = mode;
    policy.allowed_apps = clean_patterns(policy.allowed_apps);
    policy.allowed_windows = clean_patterns(policy.allowed_windows);
    policy.authorized_apps = clean_patterns(policy.authorized_apps);
    policy.authorized_windows = clean_patterns(policy.authorized_windows);
    Ok(policy)
}

pub fn save_policy(data_dir: &Path, policy: ComputerPolicy) -> Result<ComputerPolicy, String> {
    let policy = normalize(policy)?;
    fs::create_dir_all(data_dir).map_err(|err| format!("create {}: {err}", data_dir.display()))?;
    let path = policy_path(data_dir);
    let bytes =
        serde_json::to_vec_pretty(&policy).map_err(|err| format!("encode policy: {err}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).map_err(|err| format!("write {}: {err}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|err| format!("rename {}: {err}", tmp.display()))?;
    Ok(policy)
}

fn clean_patterns(patterns: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pattern in patterns {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Case-insensitive glob match supporting `*` (any run) and `?` (one char).
pub fn matches_pattern(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.trim().to_lowercase().chars().collect();
    let value: Vec<char> = value.trim().to_lowercase().chars().collect();
    let (mut p, mut v) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = v;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            mark += 1;
            v = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn app_matches(patterns: &[String], app: &str) -> bool {
    let normalized = app.replace('\\', "/");
    let basename = normalized.rsplit('/').next().unwrap_or(normalized.as_str());
    patterns.iter().any(|pattern| {
        matches_pattern(pattern, app)
            || matches_pattern(pattern, &normalized)
            || matches_pattern(pattern, basename)
    })
}

/// Decide whether a window/process pair is allowed by `policy`.
pub fn authorize(policy: &ComputerPolicy, title: &str, app: &str) -> Result<(), String> {
    if policy.mode == POLICY_MODE_ALLOW_ALL {
        return Ok(());
    }
    if policy.mode != POLICY_MODE_ALLOWLIST {
        return Err(format!("unknown computer policy mode {:?}", policy.mode));
    }
    let window_ok = !title.is_empty()
        && policy
            .allowed_windows
            .iter()
            .any(|pattern| matches_pattern(pattern, title));
    let app_ok = !app.is_empty() && app_matches(&policy.allowed_apps, app);
    if window_ok || app_ok {
        Ok(())
    } else {
        Err(format!(
            "computer policy allowlist does not permit window {title:?} (app {app:?}); update allowedApps/allowedWindows in settings"
        ))
    }
}

/// Control (mutating input) authorization. Separate from the allowlist above:
/// an app can be visible/allowed for observation while still not being
/// authorized for pointer or keyboard control.
pub fn authorize_control(policy: &ComputerPolicy, title: &str, app: &str) -> Result<(), String> {
    authorize(policy, title, app)?;
    let window_authorized = !title.is_empty()
        && policy
            .authorized_windows
            .iter()
            .any(|pattern| matches_pattern(pattern, title));
    if window_authorized {
        return Ok(());
    }
    let control_patterns: &[String] = if policy.authorized_apps.is_empty() {
        &policy.allowed_apps
    } else {
        &policy.authorized_apps
    };
    if !control_patterns.is_empty() && (app.is_empty() || !app_matches(control_patterns, app)) {
        return Err(format!(
            "application {app:?} (window {title:?}) is not authorized for control; observation is allowed, but input requires adding the app to authorizedApps or the window title to authorizedWindows in settings"
        ));
    }
    Ok(())
}

/// Whether system-wide synthetic input is enabled. Closed unless the operator
/// explicitly turned it on in the policy file.
pub fn system_input_allowed(policy: &ComputerPolicy) -> bool {
    policy.allow_system_input
}

pub fn append_activity(data_dir: &Path, entry: &ComputerActivity) {
    let path = activity_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(entry) else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Newest-first audit rows, capped to `limit`.
pub fn read_activity(data_dir: &Path, limit: usize) -> Vec<Value> {
    let limit = limit.clamp(1, ACTIVITY_LIMIT_MAX);
    let Ok(text) = fs::read_to_string(activity_path(data_dir)) else {
        return Vec::new();
    };
    let mut rows: Vec<Value> = text
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .take(limit)
        .collect();
    rows.shrink_to_fit();
    rows
}

pub fn clear_activity(data_dir: &Path) -> Result<(), String> {
    let path = activity_path(data_dir);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("remove {}: {err}", path.display())),
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_allows_everything() {
        let policy = ComputerPolicy::default();
        assert!(authorize(&policy, "Any Window", "anything.exe").is_ok());
    }

    #[test]
    fn allowlist_checks_windows_and_apps_with_wildcards() {
        let policy = normalize(ComputerPolicy {
            mode: POLICY_MODE_ALLOWLIST.into(),
            allowed_apps: vec!["chrome.exe".into(), "C:/Tools/*".into()],
            allowed_windows: vec!["*Notepad*".into()],
            ..ComputerPolicy::default()
        })
        .unwrap();
        assert!(authorize(&policy, "notes.txt - Notepad", "notepad.exe").is_ok());
        assert!(authorize(
            &policy,
            "New Tab",
            r"C:\Program Files\Google\Chrome\chrome.exe"
        )
        .is_ok());
        assert!(authorize(&policy, "Terminal", "pwsh.exe").is_err());
    }

    #[test]
    fn control_authorization_is_separate_from_observation() {
        let policy = normalize(ComputerPolicy {
            mode: POLICY_MODE_ALLOWLIST.into(),
            allowed_apps: vec!["notepad.exe".into(), "calc.exe".into()],
            allowed_windows: vec![],
            authorized_apps: vec!["notepad.exe".into()],
            authorized_windows: vec!["* - Calculator".into()],
            allow_system_input: true,
        })
        .unwrap();
        assert!(authorize(&policy, "Chrome", "chrome.exe").is_err());
        assert!(authorize_control(&policy, "Chrome", "chrome.exe").is_err());
        assert!(authorize_control(&policy, "notes - Notepad", "notepad.exe").is_ok());
        // A persistent window-title grant authorizes control of that window
        // even though its process is not in authorizedApps.
        assert!(authorize_control(&policy, "Calculator - Calculator", "calc.exe").is_ok());
        assert!(authorize_control(&policy, "Other window", "calc.exe").is_err());
        assert!(!system_input_allowed(&ComputerPolicy::default()));
        assert!(system_input_allowed(&policy));
    }

    #[test]
    fn window_grants_round_trip_through_the_policy_file() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-computer-windows-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let saved = save_policy(
            &dir,
            ComputerPolicy {
                mode: POLICY_MODE_ALLOWLIST.into(),
                allowed_apps: vec!["notepad.exe".into()],
                authorized_apps: vec![],
                authorized_windows: vec!["* - Notepad".into(), "  ".into(), "* - Notepad".into()],
                ..ComputerPolicy::default()
            },
        )
        .unwrap();
        assert_eq!(saved.authorized_windows, vec!["* - Notepad".to_string()]);
        let loaded = load_policy(&dir);
        assert_eq!(loaded.authorized_windows, vec!["* - Notepad".to_string()]);
        assert!(authorize_control(&loaded, "notes - Notepad", "notepad.exe").is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_mode_is_rejected() {
        let policy = ComputerPolicy {
            mode: "whatever".into(),
            ..ComputerPolicy::default()
        };
        assert!(normalize(policy).is_err());
    }

    #[test]
    fn activity_round_trips_and_clears() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-computer-policy-{}-{}",
            std::process::id(),
            now_ms()
        ));
        append_activity(
            &dir,
            &ComputerActivity {
                ts: 1,
                action: "click".into(),
                target: "10,20".into(),
                allowed: true,
                reason: String::new(),
                call_id: "c1".into(),
            },
        );
        append_activity(
            &dir,
            &ComputerActivity {
                ts: 2,
                action: "focus".into(),
                target: "42".into(),
                allowed: false,
                reason: "denied".into(),
                call_id: "c2".into(),
            },
        );
        let rows = read_activity(&dir, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["action"], "focus");
        clear_activity(&dir).unwrap();
        assert!(read_activity(&dir, 10).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
