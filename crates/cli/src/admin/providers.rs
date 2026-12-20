//! Build the read-only provider snapshot served by `GET /api/providers`.
//!
//! This lives in the CLI because it is the only layer allowed to read
//! `config.json`, the subscription catalogue and the token file. The HTTP crate
//! receives the finished [`ProviderReport`] through `Options::providers`; it
//! never learns how to find a key.
//!
//! The report answers four operator questions without exposing a secret:
//! which line is running, which model it asks for, which endpoint and wire
//! dialect it speaks, and *where* a credential was found. The catalogue is
//! included so a reader can see the alternatives without opening the source.

use h_agent_config::subscription::{self, SubscriptionLine};
use h_agent_config::Config;
use h_agent_server::{ModelDefaults, ProviderAccount, ProviderLine, ProviderReport, ProviderRoute};

/// What a credential probe saw. Kept explicit so tests do not read the
/// operator's real environment or token file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CredentialProbe {
    pub token_file: bool,
    /// `H_AGENT_API_KEY` is set and non-blank.
    pub api_key: bool,
}

impl CredentialProbe {
    /// Probe the process environment and the token file the OAuth runtime would
    /// use. The token value is never returned or shown; only its `preset` is
    /// compared with the line this process will call. A file left by another
    /// line therefore does not make the panel claim this line is logged in.
    pub fn detect(cfg: &Config) -> Self {
        let token_file = if crate::oauth_applies(cfg) {
            let wanted = cfg.oauth.resolved().preset_name();
            crate::oauth::stored_preset(cfg)
                .ok()
                .flatten()
                .is_some_and(|preset| {
                    subscription::canonical_alias(&preset.to_ascii_lowercase())
                        == subscription::canonical_alias(&wanted.to_ascii_lowercase())
                })
        } else {
            false
        };
        let api_key = std::env::var("H_AGENT_API_KEY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        Self {
            token_file,
            api_key,
        }
    }
}

/// Build the snapshot for a process that resolved `model` at startup.
pub fn report(cfg: &Config, model: &str) -> ProviderReport {
    report_with(cfg, model, CredentialProbe::detect(cfg))
}

/// Build the snapshot with an explicit probe. Public for tests and for callers
/// that already know their credential state.
pub fn report_with(cfg: &Config, model: &str, probe: CredentialProbe) -> ProviderReport {
    let id = active_id(cfg);
    let line = subscription::find(&id);
    let custom = cfg.custom_provider(&id);
    let label = line
        .map(|line| line.label.to_string())
        .or_else(|| custom.map(|custom| custom.label.clone()))
        .unwrap_or_else(|| default_label(&id));
    let auth = if custom.is_some() {
        "api-key".to_string()
    } else {
        auth_of(line)
    };
    let credential = if let Some(custom) = custom {
        custom_credential_for(cfg, custom, probe)
    } else {
        credential_for(&auth, probe)
    };
    let options = crate::llm_options(cfg);
    let api = api_name(options.api, &id);
    let endpoint = endpoint_label(&options.base_url);

    let fallback = cfg
        .fallback
        .iter()
        .map(|route| {
            let provider = canonical(if route.provider.trim().is_empty() {
                &id
            } else {
                route.provider.trim()
            });
            let route_line = subscription::find(&provider);
            let route_custom = cfg.custom_provider(&provider);
            let route_endpoint = if !route.base_url.trim().is_empty() {
                endpoint_label(&route.base_url)
            } else if route.provider.trim().is_empty() {
                String::new()
            } else if let Some(custom) = route_custom {
                endpoint_label(&custom.base_url)
            } else {
                route_line
                    .map(|line| endpoint_label(line.base_url))
                    .unwrap_or_default()
            };
            let (auth, credential) = if route.api_key_env.trim().is_empty() {
                // A fallback without its own key variable is not separately
                // verified: it reuses whatever credential the primary line
                // resolved. Saying `inherited` is the honest fact; copying the
                // primary label would claim this route found that source itself.
                ("primary".to_string(), "inherited".to_string())
            } else {
                let present = std::env::var(route.api_key_env.trim())
                    .map(|value| !value.trim().is_empty())
                    .unwrap_or(false);
                (
                    "api-key".to_string(),
                    if present { "environment" } else { "missing" }.to_string(),
                )
            };
            ProviderRoute {
                name: route.name.trim().to_string(),
                provider,
                model: route.model.trim().to_string(),
                endpoint: route_endpoint,
                auth,
                credential,
            }
        })
        .collect();

    let mut lines: Vec<ProviderLine> = subscription::LINES
        .iter()
        .map(|line| {
            let accounts = crate::oauth::accounts_for_line(cfg, line.id)
                .into_iter()
                .map(|account| ProviderAccount {
                    active: line.id == id && account.id == cfg.oauth.account.trim(),
                    id: account.id,
                    label: account.label,
                })
                .collect();
            ProviderLine {
                id: line.id.to_string(),
                label: line.label.to_string(),
                api: line.api.as_str().to_string(),
                endpoint: endpoint_label(line.base_url),
                auth: auth_of(Some(line)),
                active: line.id == id,
                accounts,
                custom: false,
                models: Vec::new(),
                api_key_env: String::new(),
            }
        })
        .collect();
    lines.extend(cfg.custom_providers.iter().map(|custom| ProviderLine {
        id: custom.id.clone(),
        label: custom.label.clone(),
        api: custom.api.clone(),
        endpoint: endpoint_label(&custom.base_url),
        auth: "api-key".to_string(),
        active: custom.id == id,
        accounts: Vec::new(),
        custom: true,
        models: custom.models.iter().map(|model| model.id.clone()).collect(),
        api_key_env: custom.api_key_env.clone(),
    }));

    let account = if crate::oauth_applies(cfg) {
        cfg.oauth.account.trim().to_string()
    } else {
        String::new()
    };
    let defaults = cfg
        .model_defaults_for(model)
        .map(|row| ModelDefaults {
            temperature: row.temperature,
            top_p: row.top_p,
            max_output_tokens: row.max_output_tokens,
            reasoning_effort: row.reasoning_effort.trim().to_string(),
        })
        .unwrap_or_default();
    ProviderReport {
        available: true,
        provider: id,
        account,
        account_separated: cfg.oauth.token_file.trim().is_empty(),
        label,
        model: model.trim().to_string(),
        api,
        endpoint,
        auth,
        credential,
        context_window_tokens: cfg.context.context_window_tokens,
        max_output_tokens: cfg.context.max_output_tokens,
        defaults,
        fallback,
        lines,
        note: "snapshot from process start; edit config.json and restart to change".to_string(),
    }
}

/// The canonical line id the process is using.
///
/// Order matters: `config.provider` is the operator's explicit dialect, then the
/// OAuth preset (which is what a token login records), then `H_AGENT_PROVIDER`,
/// then the historical OpenAI-compatible default.
fn active_id(cfg: &Config) -> String {
    let explicit = cfg.provider.trim();
    if !explicit.is_empty() {
        return canonical(explicit);
    }
    let preset = cfg.oauth.preset_name();
    if !preset.trim().is_empty() {
        return canonical(&preset);
    }
    let env = std::env::var("H_AGENT_PROVIDER").unwrap_or_default();
    if env.trim().is_empty() {
        "openai".to_string()
    } else {
        canonical(env.trim())
    }
}

fn canonical(name: &str) -> String {
    subscription::canonical_alias(&name.trim().to_ascii_lowercase()).to_string()
}

fn default_label(id: &str) -> String {
    if id == "openai" {
        "OpenAI-compatible".to_string()
    } else {
        id.to_string()
    }
}

fn auth_of(line: Option<&SubscriptionLine>) -> String {
    match line.map(|line| line.auth) {
        Some(subscription::AuthKind::ApiKey) => "api-key",
        Some(subscription::AuthKind::OAuth) => "oauth",
        Some(subscription::AuthKind::WorkBuddy) => "workbuddy",
        // An unknown gateway has no catalogue entry; it is OpenAI-compatible
        // with a key unless the OAuth section says otherwise. The caller uses
        // the endpoint and credential fields to tell the rest.
        None => "api-key",
    }
    .to_string()
}

fn credential_for(auth: &str, probe: CredentialProbe) -> String {
    if probe.token_file {
        return "token-file".to_string();
    }
    if auth == "oauth" || auth == "workbuddy" {
        // A static environment key cannot stand in for a subscription token:
        // `llm_options` installs the token provider, not the environment key.
        return "missing".to_string();
    }
    if probe.api_key {
        "environment".to_string()
    } else {
        "missing".to_string()
    }
}

/// Credential source for an operator-defined platform. Its token file uses the
/// custom id as preset; its key may also come from the row's own environment
/// variable, which is checked by name and never returned.
fn custom_credential_for(
    cfg: &Config,
    custom: &h_agent_config::CustomProviderConfig,
    probe: CredentialProbe,
) -> String {
    let mut target = cfg.clone();
    target.provider = custom.id.clone();
    target.base_url.clear();
    target.oauth.preset = custom.id.clone();
    // `llm_options` reads this variable first and falls back to the token
    // file, so the report must describe the same precedence.
    if !custom.api_key_env.trim().is_empty()
        && std::env::var(custom.api_key_env.trim())
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        return "environment".to_string();
    }
    if crate::oauth::stored_preset(&target)
        .ok()
        .flatten()
        .is_some_and(|preset| preset.eq_ignore_ascii_case(&custom.id))
    {
        return "token-file".to_string();
    }
    if probe.api_key {
        return "environment".to_string();
    }
    "missing".to_string()
}

fn api_name(api: Option<h_agent_llm::Api>, id: &str) -> String {
    let name = match api {
        Some(h_agent_llm::Api::OpenAi) => "openai",
        Some(h_agent_llm::Api::Anthropic) => "anthropic",
        Some(h_agent_llm::Api::Gemini) => "gemini",
        Some(h_agent_llm::Api::Responses) => "responses",
        Some(h_agent_llm::Api::Codex) => "codex",
        None => match id {
            "anthropic" => "anthropic",
            "openai-codex" => "codex",
            "gemini" => "gemini",
            _ => "openai",
        },
    };
    name.to_string()
}

/// Keep only the authority. A base URL can carry a query, a path or credentials;
/// none of those belong in a status pane.
fn endpoint_label(url: &str) -> String {
    crate::provider_label(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_config::FallbackRouteConfig;

    fn config() -> Config {
        Config::defaults()
    }

    #[test]
    fn a_report_carries_only_the_current_models_saved_defaults() {
        let mut cfg = Config::defaults();
        cfg.model = "model-a".into();
        cfg.set_model_default(h_agent_config::ModelDefaultConfig {
            model: "model-a".into(),
            temperature: Some(0.5),
            top_p: Some(0.7),
            max_output_tokens: 1024,
            reasoning_effort: "low".into(),
        });
        cfg.set_model_default(h_agent_config::ModelDefaultConfig {
            model: "model-b".into(),
            temperature: Some(1.0),
            ..h_agent_config::ModelDefaultConfig::default()
        });
        let report = report_with(
            &cfg,
            "model-a",
            CredentialProbe {
                token_file: false,
                api_key: false,
            },
        );
        assert_eq!(report.defaults.temperature, Some(0.5));
        assert_eq!(report.defaults.top_p, Some(0.7));
        assert_eq!(report.defaults.max_output_tokens, 1024);
        assert_eq!(report.defaults.reasoning_effort, "low");
        let other = report_with(
            &cfg,
            "model-b",
            CredentialProbe {
                token_file: false,
                api_key: false,
            },
        );
        assert_eq!(other.defaults.temperature, Some(1.0));
        assert_eq!(other.defaults.top_p, None);
        assert_eq!(other.defaults.max_output_tokens, 0);
    }

    #[test]
    fn an_api_key_line_can_be_served_by_the_environment_without_exposing_it() {
        let mut cfg = config();
        cfg.provider = "relayone".into();
        let report = report_with(
            &cfg,
            "relay-model",
            CredentialProbe {
                token_file: false,
                api_key: true,
            },
        );
        assert_eq!(report.provider, "relayone");
        assert_eq!(report.auth, "api-key");
        assert_eq!(report.credential, "environment");
        let json = serde_json::to_string(&report).expect("encode");
        assert!(!json.contains("H_AGENT_API_KEY"));
        assert!(!json.contains("relay-model-secret"));
    }

    #[test]
    fn an_empty_default_token_file_is_not_a_credential() {
        let dir = std::env::temp_dir().join(format!("agent-provider-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp data dir");
        std::fs::write(dir.join("oauth.json"), "{}").expect("write stray token file");
        let mut cfg = config();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        assert!(
            !CredentialProbe::detect(&cfg).token_file,
            "a file the client would never read is not a credential"
        );
        cfg.oauth.preset = "anthropic".into();
        assert!(
            !CredentialProbe::detect(&cfg).token_file,
            "an empty token file is not a credential even when OAuth is configured"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_routes_keep_their_order_and_never_copy_a_key() {
        let mut cfg = config();
        cfg.provider = "openai".into();
        cfg.fallback = vec![
            FallbackRouteConfig {
                name: "backup".into(),
                provider: "anthropic".into(),
                model: "claude-haiku".into(),
                base_url: "https://backup.example.com/v1".into(),
                api_key_env: "BACKUP_KEY".into(),
            },
            FallbackRouteConfig {
                name: "same-line".into(),
                ..FallbackRouteConfig::default()
            },
        ];
        let report = report_with(
            &cfg,
            "primary-model",
            CredentialProbe {
                token_file: false,
                api_key: false,
            },
        );
        assert_eq!(report.fallback.len(), 2);
        assert_eq!(report.fallback[0].name, "backup");
        assert_eq!(report.fallback[0].provider, "anthropic");
        assert_eq!(report.fallback[0].endpoint, "backup.example.com");
        assert_eq!(report.fallback[0].auth, "api-key");
        assert_eq!(report.fallback[0].credential, "missing");
        assert_eq!(report.fallback[1].name, "same-line");
        assert_eq!(report.fallback[1].auth, "primary");
        assert_eq!(report.fallback[1].credential, "inherited");
        assert!(!serde_json::to_string(&report)
            .expect("encode")
            .contains("BACKUP_KEY"));
    }

    #[test]
    fn an_unknown_gateway_is_still_described_honestly() {
        let mut cfg = config();
        cfg.provider = "my-gateway".into();
        let report = report_with(
            &cfg,
            "m",
            CredentialProbe {
                token_file: false,
                api_key: true,
            },
        );
        assert_eq!(report.provider, "my-gateway");
        assert_eq!(report.label, "my-gateway");
        assert_eq!(report.auth, "api-key");
        assert_eq!(report.credential, "environment");
    }

    #[test]
    fn a_custom_platform_is_reported_from_its_own_row_not_the_builtin_catalog() {
        let mut cfg = config();
        cfg.provider = "company-gateway".into();
        cfg.custom_providers = vec![h_agent_config::CustomProviderConfig {
            id: "company-gateway".into(),
            label: "公司网关".into(),
            api: "anthropic".into(),
            base_url: "https://gateway.example.com/v1".into(),
            api_key_env: String::new(),
            models: vec![h_agent_config::CustomModelConfig {
                id: "deepseek-v4".into(),
                name: "DeepSeek V4".into(),
            }],
            auth: String::new(),
            plugin: String::new(),
        }];
        let report = report_with(
            &cfg,
            "deepseek-v4",
            CredentialProbe {
                token_file: false,
                api_key: true,
            },
        );
        assert_eq!(report.provider, "company-gateway");
        assert_eq!(report.label, "公司网关");
        assert_eq!(report.api, "anthropic");
        assert_eq!(report.endpoint, "gateway.example.com");
        assert_eq!(report.auth, "api-key");
        assert_eq!(report.credential, "environment");
        let line = report
            .lines
            .iter()
            .find(|line| line.id == "company-gateway")
            .expect("custom line is in the catalogue");
        assert!(line.custom);
        assert_eq!(line.models, vec!["deepseek-v4"]);
        assert!(line.active);
    }
}
