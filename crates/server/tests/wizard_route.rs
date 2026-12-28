//! First-run wizard routes against a real loopback listener.
//!
//! The route derives readiness from the startup snapshot, probes the named
//! folder on the local filesystem, and reuses the existing provider probe
//! seam for the smoke request. The tests pin the honesty contract: an
//! unwired seam reports `ran:false`, a failed probe never reports `ok`, and
//! every failure class maps to a distinct reason code.

mod common;

use common::Fixture;
use h_agent_server::providers_route::{
    Admin, AdminError, AdminErrorKind, CatalogReply, CatalogRequest, DefaultsReply,
    DefaultsRequest, KeyRequest, Mutation, OAuthRequest, OAuthStart, OAuthStatus, ProbeReply,
    ProbeRequest, SelectRequest,
};
use h_agent_server::{ModelDefaults, ProviderReport};
use serde_json::Value;
use std::sync::Arc;

/// A stub whose probe answer is fixed by the test; every other provider
/// seam method is unavailable, which the wizard never calls.
struct FakeAdmin {
    probe: Result<ProbeReply, AdminError>,
}

impl Admin for FakeAdmin {
    fn select(&self, _: SelectRequest) -> Result<Mutation, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
    fn set_key(&self, _: KeyRequest) -> Result<Mutation, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
    fn begin_oauth(&self, _: OAuthRequest) -> Result<OAuthStart, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
    fn oauth_status(&self, _: &str) -> Result<OAuthStatus, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
    fn probe(&self, _: ProbeRequest) -> Result<ProbeReply, AdminError> {
        self.probe.clone()
    }
    fn catalog(&self, _: CatalogRequest) -> Result<CatalogReply, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
    fn write_defaults(&self, _: DefaultsRequest) -> Result<DefaultsReply, AdminError> {
        Err(AdminError::unavailable("not used by the wizard"))
    }
}

fn admin(probe: Result<ProbeReply, AdminError>) -> Arc<dyn Admin> {
    Arc::new(FakeAdmin { probe })
}

fn configured_snapshot(credential: &str, auth: &str, model: &str) -> ProviderReport {
    ProviderReport {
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

fn probe_reply(ok: bool, status: i32, message: &str) -> ProbeReply {
    ProbeReply {
        ok,
        provider: "openai".into(),
        account: String::new(),
        model: "gpt".into(),
        status,
        latency_ms: 5,
        message: message.into(),
    }
}

#[test]
fn empty_state_says_no_provider_instead_of_inventing_one() {
    let fixture = Fixture::start("agent-wizard", "empty", "wizard-test");
    let (status, body) = fixture.call("GET", "/api/wizard/state", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["providerAvailable"], false);
    assert_eq!(value["providerReady"], false);
    assert_eq!(value["ready"], false);
    let codes: Vec<&str> = value["advice"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|item| item["code"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(codes.contains(&"missing_provider"));
}

#[test]
fn configured_line_is_provider_ready_but_not_ready_without_a_writable_folder() {
    let fixture = Fixture::with("agent-wizard", "configured", "wizard-test", |options| {
        options.providers = configured_snapshot("token-file", "api-key", "gpt");
    });
    let (status, body) = fixture.call("GET", "/api/wizard/state", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["providerAvailable"], true);
    assert_eq!(value["providerReady"], true);
    assert_eq!(value["ready"], false);
    let codes: Vec<&str> = value["advice"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|item| item["code"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(!codes.contains(&"missing_key"));
    assert!(!codes.contains(&"missing_oauth"));
}

#[test]
fn a_nonexistent_folder_is_marked_missing() {
    let fixture = Fixture::start("agent-wizard", "folder-missing", "wizard-test");
    let missing = fixture.data_dir.join("does-not-exist");
    let (status, body) = fixture.call(
        "POST",
        "/api/wizard/workspace",
        Some(&serde_json::json!({ "path": missing.display().to_string() })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["exists"], false);
    assert_eq!(value["writable"], false);
    assert_eq!(value["advice"][0]["code"], "workspace_missing");
}

#[test]
fn a_temp_folder_is_writable() {
    let fixture = Fixture::start("agent-wizard", "folder-writable", "wizard-test");
    let dir = fixture.data_dir.join("ws");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let (status, body) = fixture.call(
        "POST",
        "/api/wizard/workspace",
        Some(&serde_json::json!({ "path": dir.display().to_string() })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["exists"], true);
    assert_eq!(value["writable"], true);
    assert!(value["advice"].as_array().unwrap().is_empty());
}

#[test]
fn a_successful_smoke_reports_ran_and_ok() {
    let fixture = Fixture::with("agent-wizard", "smoke-ok", "wizard-test", |options| {
        options.provider_admin = Some(admin(Ok(probe_reply(true, 200, "line answered"))));
        options.providers = configured_snapshot("token-file", "api-key", "gpt");
    });
    let (status, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ran"], true);
    assert_eq!(value["ok"], true);
    assert_eq!(value["reason"], "ok");
    assert!(value["advice"].is_null());
}

#[test]
fn a_404_smoke_failure_maps_to_model_not_found() {
    let fixture = Fixture::with("agent-wizard", "smoke-404", "wizard-test", |options| {
        options.provider_admin = Some(admin(Ok(probe_reply(false, 404, "model not found"))));
        options.providers = configured_snapshot("token-file", "api-key", "gpt");
    });
    let (status, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ran"], true);
    assert_eq!(value["ok"], false);
    assert_eq!(value["reason"], "model_not_found");
    assert_eq!(value["advice"]["code"], "model_not_found");
}

#[test]
fn a_zero_status_smoke_failure_maps_to_network_unreachable() {
    let fixture = Fixture::with("agent-wizard", "smoke-net", "wizard-test", |options| {
        options.provider_admin = Some(admin(Ok(probe_reply(false, 0, "connect failed"))));
        options.providers = configured_snapshot("token-file", "api-key", "gpt");
    });
    let (status, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["reason"], "network_unreachable");
}

#[test]
fn a_missing_credential_beats_the_upstream_status() {
    let fixture = Fixture::with("agent-wizard", "smoke-key", "wizard-test", |options| {
        options.provider_admin = Some(admin(Ok(probe_reply(false, 401, "unauthorized"))));
        options.providers = configured_snapshot("missing", "api-key", "gpt");
    });
    let (status, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["reason"], "missing_key");
}

#[test]
fn an_unwired_seam_reports_not_ran_without_faking_success() {
    let fixture = Fixture::start("agent-wizard", "smoke-no-admin", "wizard-test");
    let (status, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ran"], false);
    assert_eq!(value["ok"], false);
    assert_eq!(value["reason"], "unavailable");
}

#[test]
fn the_smoke_reply_never_carries_a_secret() {
    let fixture = Fixture::with("agent-wizard", "smoke-secret", "wizard-test", |options| {
        options.provider_admin = Some(admin(Ok(probe_reply(false, 401, "credential rejected"))));
        options.providers = configured_snapshot("missing", "api-key", "gpt");
    });
    let (_, body) = fixture.call("POST", "/api/wizard/smoke", Some(&serde_json::json!({})));
    assert!(!body.to_ascii_lowercase().contains("sk-"), "{body}");
    assert!(!body.to_ascii_lowercase().contains("secret"), "{body}");
}

#[test]
fn the_wizard_state_is_get_only_and_unknown_subpaths_are_404() {
    let fixture = Fixture::start("agent-wizard", "method", "wizard-test");
    let (status, _) = fixture.call("POST", "/api/wizard/state", Some(&serde_json::json!({})));
    assert_eq!(status, 405, "state must be GET");
    let (status, _) = fixture.call("GET", "/api/wizard/unknown", None);
    assert_eq!(status, 404, "unknown subpath");
}

#[test]
fn an_oauth_error_kind_is_classified_as_unauthorized() {
    let error = AdminError {
        kind: AdminErrorKind::Conflict,
        message: "login expired".into(),
    };
    let reply = h_agent_server::wizard_route::map_admin_error(&error);
    assert_eq!(reply.reason, "unauthorized");
    assert!(reply.ran);
}
