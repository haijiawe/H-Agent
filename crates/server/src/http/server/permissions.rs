//! The process-level permission catalog: named presets that bundle a sandbox
//! mode with an approval mode, the way the desktop product names them.
//!
//! The catalog is not session history. Options belong to this process and are
//! answered by `GET /api/permissions`; which one is in force belongs to the
//! session and is folded from `sandbox/mode` + `session/approve` rows.

use h_agent_protocol::{PermissionCatalog, PermissionPreset};

/// One preset in the shipped table. `value` is what the wire carries; the
/// sandbox/approve members are what the switch writes.
struct Preset {
    value: &'static str,
    name: &'static str,
    description: &'static str,
    sandbox: &'static str,
    approve: &'static str,
}

/// The presets this build offers.
///
/// `read-only` is the narrowest: the agent may read the workspace but no write
/// reaches disk. `workspace-write` is the ordinary one: tools write below the
/// workspace and a wider attempt asks. `danger-full-access` is the explicit
/// escalation: no sandbox and no prompts, reachable only through the risk gate.
/// A preset whose sandbox this host cannot build is not listed at all;
/// `full-access` is a no-op enforcer, so it always is.
const PRESETS: &[Preset] = &[
    Preset {
        value: "read-only",
        name: "read-only",
        description: "Read the workspace without writing; switch to a wider preset to change files.",
        sandbox: "read-only",
        approve: "web",
    },
    Preset {
        value: "workspace-write",
        name: "workspace-write",
        description: "Write inside the workspace and permitted temporary directories; wider retries require approval.",
        sandbox: "workspace-write",
        approve: "web",
    },
    Preset {
        value: "auto",
        name: "auto",
        description: "The model reviews each tool call first; denied calls are escalated for your approval. Runs tools with full file access.",
        sandbox: "full-access",
        approve: "auto",
    },
    Preset {
        value: "danger-full-access",
        name: "danger-full-access",
        description: "Full file access without approval prompts.",
        sandbox: "full-access",
        approve: "never",
    },
];

/// Machine values, in table order, for tests and route documentation.
pub(super) const VALUES: &[&str] = &["read-only", "workspace-write", "auto", "danger-full-access"];

/// The complete catalog for this process. `default_sandbox` is what a session
/// with nothing recorded runs under.
pub(super) fn catalog(default_sandbox: &str, default_approve: &str) -> PermissionCatalog {
    let presets: Vec<PermissionPreset> = PRESETS
        .iter()
        .map(|preset| PermissionPreset {
            value: preset.value.to_string(),
            name: preset.name.to_string(),
            description: Some(preset.description.to_string()),
            sandbox: preset.sandbox.to_string(),
            approve: preset.approve.to_string(),
        })
        .collect();
    let default_preset = PRESETS
        .iter()
        .find(|preset| preset.sandbox == default_sandbox && preset.approve == default_approve)
        .map(|preset| preset.value.to_string())
        .unwrap_or_default();
    PermissionCatalog {
        presets,
        default_preset,
        default_sandbox: default_sandbox.to_string(),
        default_approve: default_approve.to_string(),
    }
}

/// Resolve one preset by its wire value. `None` is a refusal: a name the
/// process does not offer must not be guessed into a wider bundle.
pub(super) fn resolve(value: &str) -> Option<(String, String, String)> {
    PRESETS
        .iter()
        .find(|preset| preset.value == value)
        .map(|preset| {
            (
                preset.value.to_string(),
                preset.sandbox.to_string(),
                preset.approve.to_string(),
            )
        })
}
