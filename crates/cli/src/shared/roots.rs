//! Resolve skill or expert roots for CLI commands.
//!
//! Explicit `--root`s win; otherwise the config's roots, then
//! `<dataDir>/<default_dir>` — the same fallback the turn uses, so a CLI
//! listing sees exactly what the model was offered.

use std::path::PathBuf;

pub(crate) fn from_config(
    explicit: &[String],
    data_dir: &str,
    select: impl FnOnce(&h_agent_config::Config) -> Vec<String>,
    default_dir: &str,
) -> Vec<PathBuf> {
    let cfg = h_agent_config::default_path()
        .ok()
        .and_then(|path| h_agent_config::Config::load(&path).ok())
        .unwrap_or_default();
    resolve(explicit, data_dir, select(&cfg), default_dir)
}

pub(crate) fn resolve(
    explicit: &[String],
    data_dir: &str,
    configured: Vec<String>,
    default_dir: &str,
) -> Vec<PathBuf> {
    if !explicit.is_empty() {
        return explicit.iter().map(PathBuf::from).collect();
    }
    let data_dir = if data_dir.trim().is_empty() {
        crate::default_data_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(data_dir.trim())
    };
    let configured: Vec<PathBuf> = configured
        .into_iter()
        .filter(|root| !root.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    if !configured.is_empty() {
        return configured;
    }
    vec![data_dir.join(default_dir)]
}
