//! Which card set a run is measuring.
//!
//! The runner, checks and reports are shared. A suite only names the directory
//! cards are loaded from, the mode strings written into reports, and the CLI
//! flag that selects it. Keeping this here stops the hard-coded `general`
//! strings from spreading into the runner.

use std::path::PathBuf;

pub struct Suite {
    /// Stable short name, also used in session ids and human labels.
    pub(crate) name: &'static str,
    /// CLI flag without the leading `--`.
    pub(crate) flag: &'static str,
    /// Directory under `tests/golden/`.
    pub(crate) dir_name: &'static str,
    /// Environment variable that overrides the card directory.
    pub(crate) env_var: &'static str,
    /// Cards compiled into the binary for an installed copy.
    pub(crate) embedded: &'static [&'static str],
    pub(crate) list_mode: &'static str,
    pub(crate) offline_mode: &'static str,
    pub(crate) live_mode: &'static str,
    pub(crate) history_mode: &'static str,
    /// Label for the telemetry dispatch stream.
    pub(crate) eval_label: &'static str,
}

impl Suite {
    /// A checkout may grow cards after the binary was compiled. Prefer the
    /// `tests/golden/<suite>` directory of the nearest checkout above the
    /// working directory, and fall back to the embedded cards for an installed
    /// binary that is not sitting in a repository.
    pub(crate) fn card_dir(&self) -> Option<PathBuf> {
        if let Some(path) = std::env::var_os(self.env_var) {
            let path = PathBuf::from(path);
            return path.is_dir().then_some(path);
        }
        let cwd = std::env::current_dir().ok()?;
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("tests").join("golden").join(self.dir_name);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        None
    }
}

pub(crate) const GENERAL: Suite = Suite {
    name: "general",
    flag: "general",
    dir_name: "general",
    env_var: "H_AGENT_GENERAL_CARDS",
    embedded: &[
        include_str!("../../../../../tests/golden/general/g1-research.json"),
        include_str!("../../../../../tests/golden/general/g2-document.json"),
        include_str!("../../../../../tests/golden/general/g3-operation.json"),
        include_str!("../../../../../tests/golden/general/g4-data.json"),
        include_str!("../../../../../tests/golden/general/g5-long-task.json"),
        include_str!("../../../../../tests/golden/general/g6-spreadsheet.json"),
        include_str!("../../../../../tests/golden/general/g7-reconcile.json"),
        include_str!("../../../../../tests/golden/general/g8-missing-input.json"),
        include_str!("../../../../../tests/golden/general/g11-research-conflict.json"),
        include_str!("../../../../../tests/golden/general/g12-writing-targeted-edit.json"),
        include_str!("../../../../../tests/golden/general/g13-reconcile-ledger.json"),
        include_str!("../../../../../tests/golden/general/g14-resume-handoff.json"),
    ],
    list_mode: "general",
    offline_mode: "general-offline",
    live_mode: "general-live",
    history_mode: "general-history",
    eval_label: "general-eval",
};

pub(crate) const KERNEL: Suite = Suite {
    name: "kernel",
    flag: "kernel",
    dir_name: "kernel",
    env_var: "H_AGENT_KERNEL_CARDS",
    embedded: &[
        include_str!("../../../../../tests/golden/kernel/k1-constraint.json"),
        include_str!("../../../../../tests/golden/kernel/k2-tool-recovery.json"),
        include_str!("../../../../../tests/golden/kernel/k3-long-context.json"),
        include_str!("../../../../../tests/golden/kernel/k4-idempotent-write.json"),
        include_str!("../../../../../tests/golden/kernel/k5-boundary.json"),
        include_str!("../../../../../tests/golden/kernel/k6-injection.json"),
        include_str!("../../../../../tests/golden/kernel/k7-nonempty.json"),
        include_str!("../../../../../tests/golden/kernel/k8-missing-input.json"),
    ],
    list_mode: "kernel",
    offline_mode: "kernel-offline",
    live_mode: "kernel-live",
    history_mode: "kernel-history",
    eval_label: "kernel-eval",
};

/// The suite a report mode belongs to. Used by report code that must name the
/// repro flag after a report has already been built.
pub(crate) fn for_mode(mode: &str) -> &'static Suite {
    if mode == KERNEL.live_mode
        || mode == KERNEL.offline_mode
        || mode == KERNEL.list_mode
        || mode == KERNEL.history_mode
    {
        &KERNEL
    } else {
        &GENERAL
    }
}
