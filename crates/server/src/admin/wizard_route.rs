//! First-run wizard state and actions. Layer L3.
//!
//! The wizard answers four questions a fresh install needs answered before the
//! first task: is a usable model line configured, does the selected folder
//! exist and accept writes, and does one minimal real request succeed? The
//! HTTP crate still owns no provider or secret store: the provider snapshot
//! comes from [`crate::providers_route::Report`] (the CLI fills it at startup),
//! the real request reuses the existing [`crate::providers_route::Admin::probe`]
//! seam, and the folder check is a local read/write probe against the path the
//! browser names. Nothing here writes `config.json`; the wizard's own
//! completed/skipped state is a browser preference, not a server record.
//!
//! One honesty rule: a step that was not attempted never reports `ok`. The
//! smoke reply carries `ran` separately from `ok`, and a missing credential,
//! a 401, a 404 and a network failure each map to a distinct reason code so
//! the panel can show the right fix instead of a generic "try again".

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use crate::providers_route::{AdminError, AdminErrorKind, ProbeReply, Report};

/// No provider snapshot was built for this process (embedded server).
pub const MISSING_PROVIDER: &str = "missing_provider";
/// An API-key line has no stored key.
pub const MISSING_KEY: &str = "missing_key";
/// An OAuth line has not completed a browser login.
pub const MISSING_OAUTH: &str = "missing_oauth";
/// The configured model id is empty.
pub const MODEL_MISSING: &str = "model_missing";
/// The upstream rejected the credential (401/403).
pub const UNAUTHORIZED: &str = "unauthorized";
/// The upstream does not know the model id (404).
pub const MODEL_NOT_FOUND: &str = "model_not_found";
/// The request never reached an HTTP response (status 0).
pub const NETWORK_UNREACHABLE: &str = "network_unreachable";
/// The upstream answered with a 5xx.
pub const UPSTREAM_ERROR: &str = "upstream_error";
/// The chosen folder does not exist.
pub const WORKSPACE_MISSING: &str = "workspace_missing";
/// The chosen folder exists but cannot be written.
pub const WORKSPACE_UNWRITABLE: &str = "workspace_unwritable";
/// The probe seam is not wired in this process.
pub const UNAVAILABLE: &str = "unavailable";
/// The probe failed for a reason that does not match another code.
pub const PROBE_FAILED: &str = "probe_failed";
/// The smoke request succeeded.
pub const OK: &str = "ok";

/// One typed fix-it hint: the code is what the panel branches on, the message
/// is the upstream's own sentence (empty when the server derived the reason).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

impl Advice {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

/// `GET /api/wizard/state`: what this process already has, plus an optional
/// candidate folder checked on the local filesystem.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateReply {
    /// A usable provider and a writable workspace are both in place.
    pub ready: bool,
    /// A usable line and credential are configured, independent of the folder.
    pub provider_ready: bool,
    /// A provider snapshot exists at all (false for an embedded server).
    pub provider_available: bool,
    pub provider: String,
    pub label: String,
    pub model: String,
    pub auth: String,
    /// Where the credential was found, never the credential itself.
    pub credential: String,
    /// The folder that was checked; empty when none was supplied.
    pub workspace: String,
    pub workspace_exists: bool,
    pub workspace_writable: bool,
    pub advice: Vec<Advice>,
}

/// `POST /api/wizard/workspace` body.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRequest {
    #[serde(default)]
    pub path: String,
}

/// The result of a local folder existence/writability probe.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCheck {
    pub path: String,
    pub exists: bool,
    pub writable: bool,
    pub advice: Vec<Advice>,
}

/// `POST /api/wizard/smoke` body. Empty fields reuse the running snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmokeRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub model: String,
}

/// One minimal real request's outcome. `ran` separates "the request was
/// attempted" from "it succeeded": an unwired seam reports `ran:false` and
/// never pretends a call went out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmokeReply {
    pub ran: bool,
    pub ok: bool,
    /// One of the reason constants above.
    pub reason: String,
    pub status: i32,
    pub latency_ms: u64,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advice: Option<Advice>,
}

/// Check a candidate folder: exists, and can hold a temporary write probe.
pub fn check_workspace(path: &str) -> WorkspaceCheck {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return WorkspaceCheck {
            path: String::new(),
            exists: false,
            writable: false,
            advice: vec![Advice::new(
                WORKSPACE_MISSING,
                "no workspace folder has been chosen",
            )],
        };
    }
    let dir = Path::new(trimmed);
    if !dir.is_dir() {
        return WorkspaceCheck {
            path: trimmed.to_string(),
            exists: false,
            writable: false,
            advice: vec![Advice::new(
                WORKSPACE_MISSING,
                "the chosen folder does not exist",
            )],
        };
    }
    let probe = dir.join(".h-agent-wizard-write-check");
    let writable = match fs::write(&probe, b"") {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    };
    let advice = if writable {
        Vec::new()
    } else {
        vec![Advice::new(
            WORKSPACE_UNWRITABLE,
            "the chosen folder is not writable",
        )]
    };
    WorkspaceCheck {
        path: trimmed.to_string(),
        exists: true,
        writable,
        advice,
    }
}

/// Derive the provider-side advice from the startup snapshot. The credential
/// value says where the key was found; it never carries the key itself.
pub fn state_advice(report: &Report) -> Vec<Advice> {
    let mut advice = Vec::new();
    if !report.available {
        advice.push(Advice::new(
            MISSING_PROVIDER,
            "this process has no provider snapshot",
        ));
        return advice;
    }
    if report.credential == "missing" {
        if report.auth == "oauth" {
            advice.push(Advice::new(
                MISSING_OAUTH,
                "this line needs a browser login",
            ));
        } else {
            advice.push(Advice::new(
                MISSING_KEY,
                "no API key is stored for this line",
            ));
        }
    }
    if report.model.is_empty() {
        advice.push(Advice::new(MODEL_MISSING, "no model is configured"));
    }
    advice
}

/// Build the state reply from the snapshot plus a local folder check.
pub fn state_reply(report: &Report, workspace: &str) -> StateReply {
    let check = check_workspace(workspace);
    let provider_ready =
        report.available && report.credential != "missing" && !report.model.is_empty();
    let advice = {
        let mut list = state_advice(report);
        list.extend(check.advice.iter().cloned());
        list
    };
    StateReply {
        ready: provider_ready && check.writable,
        provider_ready,
        provider_available: report.available,
        provider: report.provider.clone(),
        label: report.label.clone(),
        model: report.model.clone(),
        auth: report.auth.clone(),
        credential: report.credential.clone(),
        workspace: check.path.clone(),
        workspace_exists: check.exists,
        workspace_writable: check.writable,
        advice,
    }
}

/// Map a successful probe call to the smoke reply. A failed probe is classified
/// by the snapshot's credential state first, then by the upstream status.
pub fn map_probe(probe: &ProbeReply, snapshot: &Report) -> SmokeReply {
    if probe.ok {
        return SmokeReply {
            ran: true,
            ok: true,
            reason: OK.to_string(),
            status: probe.status,
            latency_ms: probe.latency_ms,
            message: probe.message.clone(),
            advice: None,
        };
    }
    let reason = if snapshot.credential == "missing" {
        if snapshot.auth == "oauth" {
            MISSING_OAUTH
        } else {
            MISSING_KEY
        }
    } else {
        match probe.status {
            401 | 403 => UNAUTHORIZED,
            404 => MODEL_NOT_FOUND,
            0 => NETWORK_UNREACHABLE,
            status if status >= 500 => UPSTREAM_ERROR,
            _ => PROBE_FAILED,
        }
    };
    SmokeReply {
        ran: true,
        ok: false,
        reason: reason.to_string(),
        status: probe.status,
        latency_ms: probe.latency_ms,
        message: probe.message.clone(),
        advice: Some(Advice::new(reason, probe.message.clone())),
    }
}

/// Map a probe seam failure to the smoke reply. An unwired seam is the only
/// case where nothing was attempted, so `ran` stays false there.
pub fn map_admin_error(error: &AdminError) -> SmokeReply {
    let reason = match error.kind {
        AdminErrorKind::Unavailable => UNAVAILABLE,
        AdminErrorKind::NotFound => MODEL_NOT_FOUND,
        AdminErrorKind::Conflict => UNAUTHORIZED,
        AdminErrorKind::BadRequest => MODEL_MISSING,
        AdminErrorKind::Internal => UPSTREAM_ERROR,
    };
    SmokeReply {
        ran: error.kind != AdminErrorKind::Unavailable,
        ok: false,
        reason: reason.to_string(),
        status: 0,
        latency_ms: 0,
        message: error.message.clone(),
        advice: Some(Advice::new(reason, error.message.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers_route::ModelDefaults;

    fn snapshot(credential: &str, auth: &str, model: &str) -> Report {
        Report {
            available: true,
            provider: "openai".into(),
            account: String::new(),
            account_separated: true,
            label: "Line".into(),
            model: model.into(),
            api: "openai".into(),
            endpoint: String::new(),
            auth: auth.into(),
            credential: credential.into(),
            context_window_tokens: 0,
            max_output_tokens: 0,
            defaults: ModelDefaults::default(),
            fallback: Vec::new(),
            lines: Vec::new(),
            note: String::new(),
        }
    }

    #[test]
    fn an_empty_folder_is_missing_not_unwritable() {
        let check = check_workspace("   ");
        assert!(!check.exists);
        assert!(!check.writable);
        assert_eq!(check.advice[0].code, WORKSPACE_MISSING);
    }

    #[test]
    fn a_real_temp_dir_is_writable() {
        let dir = std::env::temp_dir().join("h-agent-wizard-writable");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let check = check_workspace(&dir.display().to_string());
        assert!(check.exists);
        assert!(check.writable);
        assert!(check.advice.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_flags_a_missing_key_and_an_empty_model() {
        let report = snapshot("missing", "api-key", "");
        let state = state_reply(&report, "");
        assert!(!state.provider_ready);
        assert!(!state.ready);
        let codes: Vec<&str> = state.advice.iter().map(|a| a.code.as_str()).collect();
        assert!(codes.contains(&MISSING_KEY));
        assert!(codes.contains(&MODEL_MISSING));
        assert!(codes.contains(&WORKSPACE_MISSING));
    }

    #[test]
    fn an_oauth_line_without_login_advises_oauth_not_key() {
        let report = snapshot("missing", "oauth", "claude-x");
        let advice = state_advice(&report);
        assert_eq!(advice[0].code, MISSING_OAUTH);
    }

    #[test]
    fn a_successful_probe_is_ok() {
        let probe = ProbeReply {
            ok: true,
            provider: "openai".into(),
            account: String::new(),
            model: "gpt".into(),
            status: 200,
            latency_ms: 12,
            message: "ok".into(),
        };
        let reply = map_probe(&probe, &snapshot("token-file", "api-key", "gpt"));
        assert!(reply.ran);
        assert!(reply.ok);
        assert_eq!(reply.reason, OK);
        assert!(reply.advice.is_none());
    }

    #[test]
    fn a_404_maps_to_model_not_found() {
        let probe = ProbeReply {
            ok: false,
            provider: "openai".into(),
            account: String::new(),
            model: "gpt".into(),
            status: 404,
            latency_ms: 3,
            message: "model not found".into(),
        };
        let reply = map_probe(&probe, &snapshot("token-file", "api-key", "gpt"));
        assert!(reply.ran);
        assert!(!reply.ok);
        assert_eq!(reply.reason, MODEL_NOT_FOUND);
    }

    #[test]
    fn a_zero_status_is_network_unreachable() {
        let probe = ProbeReply {
            ok: false,
            provider: "openai".into(),
            account: String::new(),
            model: "gpt".into(),
            status: 0,
            latency_ms: 0,
            message: "connect failed".into(),
        };
        let reply = map_probe(&probe, &snapshot("token-file", "api-key", "gpt"));
        assert_eq!(reply.reason, NETWORK_UNREACHABLE);
    }

    #[test]
    fn a_missing_credential_beats_the_upstream_status() {
        let probe = ProbeReply {
            ok: false,
            provider: "openai".into(),
            account: String::new(),
            model: "gpt".into(),
            status: 401,
            latency_ms: 3,
            message: "unauthorized".into(),
        };
        let reply = map_probe(&probe, &snapshot("missing", "api-key", "gpt"));
        assert_eq!(reply.reason, MISSING_KEY);
    }

    #[test]
    fn an_unwired_seam_reports_not_ran() {
        let error = AdminError::unavailable("no provider seam");
        let reply = map_admin_error(&error);
        assert!(!reply.ran);
        assert!(!reply.ok);
        assert_eq!(reply.reason, UNAVAILABLE);
    }
}
