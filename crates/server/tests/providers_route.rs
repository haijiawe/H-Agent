//! `GET /api/providers` against a real loopback listener.
//!
//! The route is a serialiser, not a reader: the fixture hands it a finished
//! snapshot and the test checks the JSON shape. The separate guarantee that
//! building the snapshot never reads a secret lives with the CLI builder, where
//! the filesystem and environment are actually touched.

mod common;

use common::Fixture;
use haijiawe_server::providers_route::{
    Admin, AdminError, CatalogModel, CatalogReply, CatalogRequest, CurrentModelReply, CustomModel,
    CustomProvider, CustomProviderRequest, CustomProvidersReply, DefaultsReply, DefaultsRequest,
    DraftCatalogRequest, EffortReply, EffortRequest, KeyRequest, ModelDefaults, ModelSwitchReply,
    Mutation, OAuthRequest, OAuthStart, OAuthStatus, ProbeReply, ProbeRequest, SelectRequest,
};
use haijiawe_server::{ProviderLine, ProviderReport, ProviderRoute};
use serde_json::Value;
use std::sync::Arc;

struct FakeAdmin;

impl Admin for FakeAdmin {
    fn select(&self, request: SelectRequest) -> Result<Mutation, AdminError> {
        Ok(Mutation {
            provider: request.provider,
            account: request.account,
            label: "Fake line".into(),
            model: request.model,
            restart_required: true,
            message: "written".into(),
        })
    }

    fn set_key(&self, request: KeyRequest) -> Result<Mutation, AdminError> {
        Ok(Mutation {
            provider: request.provider,
            account: request.account,
            label: "Fake line".into(),
            model: request.model,
            restart_required: true,
            message: "key written".into(),
        })
    }

    fn begin_oauth(&self, request: OAuthRequest) -> Result<OAuthStart, AdminError> {
        Ok(OAuthStart {
            id: "login-1".into(),
            provider: request.provider,
            account: request.account,
            state: "starting".into(),
        })
    }

    fn oauth_status(&self, id: &str) -> Result<OAuthStatus, AdminError> {
        if id != "login-1" {
            return Err(AdminError::not_found("no such browser login"));
        }
        Ok(OAuthStatus {
            id: "login-1".into(),
            provider: "anthropic".into(),
            account: String::new(),
            state: "waiting".into(),
            url: "https://example.test/authorize".into(),
            code: "ABCD".into(),
            message: "waiting".into(),
        })
    }

    fn probe(&self, request: ProbeRequest) -> Result<ProbeReply, AdminError> {
        Ok(ProbeReply {
            ok: true,
            provider: if request.provider.is_empty() {
                "anthropic".into()
            } else {
                request.provider
            },
            account: request.account,
            model: request.model,
            status: 200,
            latency_ms: 7,
            message: "线路已响应".into(),
        })
    }

    fn catalog(&self, request: CatalogRequest) -> Result<CatalogReply, AdminError> {
        Ok(CatalogReply {
            ok: true,
            provider: if request.provider.is_empty() {
                "anthropic".into()
            } else {
                request.provider
            },
            account: request.account,
            status: 200,
            latency_ms: 9,
            models: vec![CatalogModel {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                context_window_tokens: 200_000,
                max_output_tokens: 8_192,
                reasoning: true,
                reasoning_efforts: vec!["low".into(), "high".into()],
                capabilities: vec!["tools".into(), "vision".into()],
                configured: true,
            }],
            truncated: false,
            message: "已从上游获取 1 个模型".into(),
        })
    }

    fn catalog_draft(&self, request: DraftCatalogRequest) -> Result<CatalogReply, AdminError> {
        Ok(CatalogReply {
            ok: true,
            provider: if request.provider.is_empty() {
                "draft".into()
            } else {
                request.provider
            },
            account: String::new(),
            status: 200,
            latency_ms: 4,
            models: vec![CatalogModel {
                id: "draft-model".into(),
                name: "Draft Model".into(),
                context_window_tokens: 32_000,
                max_output_tokens: 4_096,
                reasoning: false,
                reasoning_efforts: Vec::new(),
                capabilities: vec!["tools".into()],
                configured: false,
            }],
            truncated: false,
            message: "draft".into(),
        })
    }

    fn select_model(&self, model: &str) -> Result<ModelSwitchReply, AdminError> {
        Ok(ModelSwitchReply {
            model: model.trim().into(),
            runtime: true,
            message: "switched".into(),
        })
    }

    fn current_model(&self) -> Result<CurrentModelReply, AdminError> {
        Ok(CurrentModelReply {
            model: "claude-sonnet-4".into(),
            runtime: true,
        })
    }

    fn write_defaults(&self, request: DefaultsRequest) -> Result<DefaultsReply, AdminError> {
        Ok(DefaultsReply {
            provider: if request.provider.is_empty() {
                "anthropic".into()
            } else {
                request.provider
            },
            model: if request.model.is_empty() {
                "claude-sonnet-4".into()
            } else {
                request.model
            },
            defaults: ModelDefaults {
                temperature: request.temperature,
                top_p: request.top_p,
                max_output_tokens: request.max_output_tokens,
                reasoning_effort: request.reasoning_effort,
            },
            restart_required: true,
            message: "saved".into(),
        })
    }

    fn select_effort(&self, request: EffortRequest) -> Result<EffortReply, AdminError> {
        Ok(EffortReply {
            model: "claude-sonnet-4".into(),
            effort: request.effort,
            applied: true,
            message: "effort set".into(),
        })
    }

    fn custom_providers(&self) -> Result<CustomProvidersReply, AdminError> {
        Ok(CustomProvidersReply {
            providers: vec![CustomProvider {
                id: "company-gateway".into(),
                label: "公司网关".into(),
                api: "openai".into(),
                base_url: "https://gateway.example.com/v1".into(),
                api_key_env: String::new(),
                models: vec![CustomModel {
                    id: "deepseek-chat".into(),
                    name: "DeepSeek Chat".into(),
                }],
                active: false,
                active_model: String::new(),
                credential: "missing".into(),
            }],
            restart_required: true,
            message: "from config".into(),
        })
    }

    fn save_custom_provider(
        &self,
        request: CustomProviderRequest,
    ) -> Result<CustomProvidersReply, AdminError> {
        Ok(CustomProvidersReply {
            providers: vec![CustomProvider {
                id: request.id,
                label: request.label,
                api: request.api,
                base_url: request.base_url,
                api_key_env: request.api_key_env,
                models: request.models,
                active: false,
                active_model: String::new(),
                credential: "missing".into(),
            }],
            restart_required: true,
            message: "saved".into(),
        })
    }

    fn delete_custom_provider(&self, id: &str) -> Result<CustomProvidersReply, AdminError> {
        if id != "company-gateway" {
            return Err(AdminError::not_found("no such custom platform"));
        }
        Ok(CustomProvidersReply {
            providers: Vec::new(),
            restart_required: true,
            message: "deleted".into(),
        })
    }
}

fn snapshot() -> ProviderReport {
    ProviderReport {
        available: true,
        provider: "anthropic".into(),
        account: "work".into(),
        account_separated: true,
        label: "Claude subscription".into(),
        model: "claude-sonnet-4".into(),
        api: "anthropic".into(),
        endpoint: "api.anthropic.com".into(),
        auth: "oauth".into(),
        credential: "token-file".into(),
        context_window_tokens: 200_000,
        max_output_tokens: 8_192,
        defaults: ModelDefaults {
            temperature: Some(0.2),
            top_p: Some(0.9),
            max_output_tokens: 4_096,
            reasoning_effort: "high".into(),
        },
        fallback: vec![ProviderRoute {
            name: "backup".into(),
            provider: "openai".into(),
            model: "gpt-backup".into(),
            endpoint: "api.openai.com".into(),
            auth: "api-key".into(),
            credential: "environment".into(),
        }],
        lines: vec![ProviderLine {
            id: "anthropic".into(),
            label: "Claude subscription".into(),
            api: "anthropic".into(),
            endpoint: "api.anthropic.com".into(),
            auth: "oauth".into(),
            active: true,
            accounts: vec![
                haijiawe_server::ProviderAccount {
                    id: String::new(),
                    label: "默认".into(),
                    active: false,
                },
                haijiawe_server::ProviderAccount {
                    id: "work".into(),
                    label: "work".into(),
                    active: true,
                },
            ],
            ..ProviderLine::default()
        }],
        note: "snapshot".into(),
    }
}

#[test]
fn serves_the_snapshot_without_a_secret() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "snapshot",
        "providers-test",
        |options| {
            options.providers = snapshot();
        },
    );
    let (status, body) = fixture.call("GET", "/api/providers", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["available"], true);
    assert_eq!(value["provider"], "anthropic");
    assert_eq!(value["account"], "work");
    assert_eq!(value["accountSeparated"], true);
    assert_eq!(value["label"], "Claude subscription");
    assert_eq!(value["model"], "claude-sonnet-4");
    assert_eq!(value["api"], "anthropic");
    assert_eq!(value["endpoint"], "api.anthropic.com");
    assert_eq!(value["auth"], "oauth");
    assert_eq!(value["credential"], "token-file");
    assert_eq!(value["contextWindowTokens"], 200_000);
    assert_eq!(value["maxOutputTokens"], 8_192);
    assert_eq!(value["defaults"]["temperature"], 0.2);
    assert_eq!(value["defaults"]["topP"], 0.9);
    assert_eq!(value["defaults"]["maxOutputTokens"], 4_096);
    assert_eq!(value["defaults"]["reasoningEffort"], "high");
    assert_eq!(value["fallback"][0]["name"], "backup");
    assert_eq!(value["fallback"][0]["credential"], "environment");
    assert_eq!(value["lines"][0]["active"], true);
    assert!(value["note"]
        .as_str()
        .unwrap_or_default()
        .contains("snapshot"));
    assert!(
        !body.to_ascii_lowercase().contains("secret"),
        "the route must never grow a secret field: {body}"
    );
}

#[test]
fn a_server_without_a_snapshot_says_so_instead_of_inventing_a_line() {
    let fixture = Fixture::start("haijiawe-providers", "empty", "providers-test");
    let (status, body) = fixture.call("GET", "/api/providers", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["available"], false);
    assert_eq!(value["provider"], "");
    assert_eq!(value["lines"].as_array().map(Vec::len), Some(0));
}

#[test]
fn the_route_is_get_only() {
    let fixture = Fixture::start("haijiawe-providers", "method", "providers-test");
    let (status, body) = fixture.call("POST", "/api/providers", Some(&serde_json::json!({})));
    assert_eq!(status, 405, "{body}");
}

#[test]
fn the_write_routes_refuse_a_get_and_a_missing_body() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "write-shape",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call("GET", "/api/providers/select", None);
    assert_eq!(status, 405, "{body}");
    let (status, body) = fixture.call("POST", "/api/providers/select", None);
    assert_eq!(status, 422, "{body}");
}

#[test]
fn custom_platforms_are_read_created_and_deleted_without_a_secret() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "custom",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call("GET", "/api/providers/custom", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["providers"][0]["id"], "company-gateway");
    assert_eq!(value["providers"][0]["credential"], "missing");
    assert!(!body.to_ascii_lowercase().contains("sk-"));

    let (status, body) = fixture.call(
        "POST",
        "/api/providers/custom",
        Some(&serde_json::json!({
            "id": "company-gateway",
            "label": "公司网关",
            "api": "openai",
            "baseUrl": "https://gateway.example.com/v1",
            "apiKeyEnv": "",
            "models": [{"id":"deepseek-chat","name":"DeepSeek Chat"}]
        })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        value["providers"][0]["baseUrl"],
        "https://gateway.example.com/v1"
    );

    let (status, body) = fixture.call("DELETE", "/api/providers/custom/company-gateway", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["providers"].as_array().unwrap().len(), 0);

    let (status, body) = fixture.call("DELETE", "/api/providers/custom/missing", None);
    assert_eq!(status, 404, "{body}");
}

#[test]
fn select_and_key_return_the_write_shape_without_echoing_the_key() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "write-key",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/select",
        Some(&serde_json::json!({ "provider": "anthropic", "account": "work", "model": "claude" })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["provider"], "anthropic");
    assert_eq!(value["account"], "work");
    assert_eq!(value["restartRequired"], true);

    let (status, body) = fixture.call(
        "POST",
        "/api/providers/key",
        Some(&serde_json::json!({
            "provider": "glm-coding-plan-key",
            "account": "work",
            "key": "sk-test-secret",
            "model": "glm-5"
        })),
    );
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("sk-test-secret"), "{body}");
}

#[test]
fn a_probe_is_a_post_that_reports_the_line_without_a_body_or_secret() {
    let fixture = Fixture::with("haijiawe-providers", "probe", "providers-test", |options| {
        options.provider_admin = Some(Arc::new(FakeAdmin));
    });
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/probe",
        Some(&serde_json::json!({"provider":"anthropic","account":"work","model":"claude"})),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["provider"], "anthropic");
    assert_eq!(value["account"], "work");
    assert_eq!(value["status"], 200);
    assert_eq!(value["latencyMs"], 7);
    assert!(!body.to_ascii_lowercase().contains("token"), "{body}");
    let (status, body) = fixture.call("GET", "/api/providers/probe", None);
    assert_eq!(status, 405, "{body}");
}

#[test]
fn a_catalog_is_a_get_that_returns_declared_model_metadata_without_a_secret() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "catalog",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "GET",
        "/api/providers/catalog?provider=anthropic&account=work",
        None,
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["provider"], "anthropic");
    assert_eq!(value["account"], "work");
    assert_eq!(value["status"], 200);
    assert_eq!(value["latencyMs"], 9);
    assert_eq!(value["models"][0]["id"], "claude-sonnet-4");
    assert_eq!(value["models"][0]["contextWindowTokens"], 200_000);
    assert_eq!(value["models"][0]["maxOutputTokens"], 8_192);
    assert_eq!(value["models"][0]["reasoning"], true);
    assert_eq!(value["models"][0]["reasoningEfforts"][0], "low");
    assert_eq!(value["models"][0]["capabilities"][0], "tools");
    assert!(!body.contains("accessToken"), "{body}");
    assert!(!body.contains("sk-"), "{body}");

    let (status, body) = fixture.call(
        "POST",
        "/api/providers/catalog",
        Some(&serde_json::json!({})),
    );
    assert_eq!(status, 405, "{body}");
}

#[test]
fn a_draft_catalog_post_uses_the_form_without_saving_or_echoing_the_key() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "catalog-draft",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/catalog/draft",
        Some(&serde_json::json!({
            "provider": "company-gateway",
            "api": "anthropic",
            "baseUrl": "https://gateway.example.com/v1",
            "apiKeyEnv": "",
            "key": "sk-draft-secret"
        })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["provider"], "company-gateway");
    assert_eq!(value["models"][0]["id"], "draft-model");
    assert!(!body.contains("sk-draft-secret"), "{body}");
    assert!(!body.contains("apiKeyEnv"), "{body}");

    let (status, body) = fixture.call("GET", "/api/providers/catalog/draft", None);
    assert_eq!(status, 405, "{body}");
}

#[test]
fn defaults_are_a_post_that_returns_the_saved_shape() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "defaults",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/defaults",
        Some(&serde_json::json!({
            "provider": "anthropic",
            "model": "claude-sonnet-4",
            "temperature": 0.3,
            "topP": 0.8,
            "maxOutputTokens": 2048,
            "reasoningEffort": "medium"
        })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["provider"], "anthropic");
    assert_eq!(value["model"], "claude-sonnet-4");
    assert_eq!(value["defaults"]["temperature"], 0.3);
    assert_eq!(value["defaults"]["topP"], 0.8);
    assert_eq!(value["defaults"]["maxOutputTokens"], 2048);
    assert_eq!(value["defaults"]["reasoningEffort"], "medium");
    assert_eq!(value["restartRequired"], true);
    assert!(!body.contains("accessToken"), "{body}");
    assert!(!body.contains("sk-"), "{body}");

    let (status, body) = fixture.call("GET", "/api/providers/defaults", None);
    assert_eq!(status, 405, "{body}");
}

#[test]
fn effort_is_a_live_post_and_refuses_get() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "effort",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/effort",
        Some(&serde_json::json!({ "effort": "medium" })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["model"], "claude-sonnet-4");
    assert_eq!(value["effort"], "medium");
    assert_eq!(value["applied"], true);
    assert!(!body.contains("accessToken"), "{body}");

    let (status, body) = fixture.call("GET", "/api/providers/effort", None);
    assert_eq!(status, 405, "{body}");
}

#[test]
fn model_switch_is_a_live_post_and_get_reports_the_running_id() {
    let fixture = Fixture::with(
        "haijiawe-providers",
        "model-switch",
        "providers-test",
        |options| {
            options.provider_admin = Some(Arc::new(FakeAdmin));
        },
    );
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/model",
        Some(&serde_json::json!({ "model": "claude-sonnet-4" })),
    );
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["model"], "claude-sonnet-4");
    assert_eq!(value["runtime"], true);
    assert_eq!(value["message"], "switched");

    let (status, body) = fixture.call("GET", "/api/providers/model", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["model"], "claude-sonnet-4");
    assert_eq!(value["runtime"], true);
}

#[test]
fn oauth_start_returns_a_pollable_handle_and_unknown_ids_are_404() {
    let fixture = Fixture::with("haijiawe-providers", "oauth", "providers-test", |options| {
        options.provider_admin = Some(Arc::new(FakeAdmin));
    });
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/oauth",
        Some(&serde_json::json!({ "provider": "anthropic" })),
    );
    assert_eq!(status, 202, "{body}");
    let start: Value = serde_json::from_str(&body).expect("json");
    let id = start["id"].as_str().expect("id");
    assert_eq!(id, "login-1");

    let (status, body) = fixture.call("GET", &format!("/api/providers/oauth/{id}"), None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["state"], "waiting");
    assert_eq!(value["url"], "https://example.test/authorize");
    assert_eq!(value["code"], "ABCD");

    let (status, body) = fixture.call("GET", "/api/providers/oauth/missing", None);
    assert_eq!(status, 404, "{body}");
}

#[test]
fn a_server_without_a_writer_answers_501_instead_of_pretending() {
    let fixture = Fixture::start("haijiawe-providers", "no-admin", "providers-test");
    let (status, body) = fixture.call(
        "POST",
        "/api/providers/select",
        Some(&serde_json::json!({ "provider": "anthropic" })),
    );
    assert_eq!(status, 501, "{body}");
    assert!(body.contains("not_implemented"), "{body}");
}
