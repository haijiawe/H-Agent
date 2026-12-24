//! Generic adapter that lets a plugin manage credentials for a custom provider.
//!
//! Nothing in this module knows about subscriptions, OAuth endpoints or account
//! pools: it starts the installed plugin through the same JSON-RPC host other
//! plugins use, then forwards each model request's preparation to
//! `providers/request/prepare`. The plugin folder owns all provider-specific
//! state and refreshes tokens inside its own data directory.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h_agent_config::{Config, CustomProviderConfig};
use h_agent_llm::{
    PreparedRequest, ProviderErrorAdvice, ProviderErrorAdvisor, ProviderErrorContext,
    RequestPrepContext, RequestPreparer,
};
use h_agent_plugin::{Host, LoadOptions, ProviderFailureRequest, ProviderModelSpec};

const ADVISOR_BODY_MAX: usize = 16_384;
const ADVISOR_MESSAGE_MAX: usize = 1_000;

fn clip_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

/// Start a host rooted at the config's plugin directories and load one plugin
/// with its persistent `<dataDir>/plugin-data/<name>` data directory.
///
/// This is the admin/CLI path (unsandboxed), used for sign-in flows, account
/// listing and the per-request provider hook. The plugin still runs under the
/// manifest's declared permissions; the host only passes its data dir.
pub fn load_plugin_host(cfg: &Config, plugin: &str) -> Result<Host, String> {
    let plugin = plugin.trim();
    if plugin.is_empty() {
        return Err("plugin-managed provider has no plugin name".to_string());
    }
    let mut host = Host::start(std::path::Path::new(&cfg.plugin_root()));
    let bundles = PathBuf::from(&cfg.data_dir).join("market").join("bundles");
    if bundles.is_dir() {
        host.add_root(&bundles);
    }
    let plugin_data = PathBuf::from(&cfg.data_dir)
        .join("plugin-data")
        .join(plugin);
    host.load_with(
        plugin,
        LoadOptions {
            data_dir: Some(plugin_data),
            ..LoadOptions::default()
        },
    )
    .map_err(|error| error.message().to_string())?;
    Ok(host)
}

struct RuntimeState {
    plugin: String,
    provider: String,
    plugin_root: PathBuf,
    bundles: Option<PathBuf>,
    data_dir: PathBuf,
    host: Mutex<Option<Host>>,
}

/// Lazy, long-lived plugin host for one plugin-managed provider. The first
/// model request spawns the plugin; later requests reuse the process and pay
/// one stdio round trip for fresh credentials/headers.
#[derive(Clone)]
pub struct PluginProviderRuntime {
    state: Arc<RuntimeState>,
}

impl PluginProviderRuntime {
    pub fn new(cfg: &Config, custom: &CustomProviderConfig) -> Result<Self, String> {
        let plugin = custom.plugin.trim().to_string();
        if plugin.is_empty() {
            return Err(format!(
                "provider {:?} is marked auth=plugin but has no plugin name",
                custom.id
            ));
        }
        let bundles = PathBuf::from(&cfg.data_dir).join("market").join("bundles");
        Ok(Self {
            state: Arc::new(RuntimeState {
                plugin,
                provider: custom.id.clone(),
                plugin_root: PathBuf::from(cfg.plugin_root()),
                bundles: bundles.is_dir().then_some(bundles),
                data_dir: PathBuf::from(&cfg.data_dir)
                    .join("plugin-data")
                    .join(custom.plugin.trim()),
                host: Mutex::new(None),
            }),
        })
    }

    fn ensure_host(&self, slot: &mut Option<Host>) -> Result<(), String> {
        if slot.is_some() {
            return Ok(());
        }
        let mut host = Host::start(&self.state.plugin_root);
        if let Some(bundles) = &self.state.bundles {
            host.add_root(bundles);
        }
        host.load_with(
            &self.state.plugin,
            LoadOptions {
                data_dir: Some(self.state.data_dir.clone()),
                ..LoadOptions::default()
            },
        )
        .map_err(|error| error.message().to_string())?;
        *slot = Some(host);
        Ok(())
    }

    /// Ask the plugin what this request needs. Errors are stringly because the
    /// caller is the LLM client, whose provider seam reports transport errors as
    /// strings. No credential is ever logged here.
    pub fn prepare(&self, model: &str, phase: &str) -> Result<PreparedRequest, String> {
        let mut guard = self
            .state
            .host
            .lock()
            .map_err(|_| "plugin provider lock is poisoned".to_string())?;
        let host = {
            self.ensure_host(&mut guard)?;
            guard
                .as_ref()
                .ok_or_else(|| "plugin host was not created".to_string())?
        };
        let prepared = host
            .provider_prepare_request(&self.state.plugin, &self.state.provider, model, phase)
            .map_err(|error| error.message().to_string())?;
        Ok(PreparedRequest {
            api_key: prepared.api_key,
            auth_scheme: prepared.auth_scheme,
            base_url: prepared.base_url,
            headers: prepared.headers.into_iter().collect(),
        })
    }

    pub fn preparer(&self) -> RequestPreparer {
        let runtime = self.clone();
        Arc::new(move |context: &RequestPrepContext| {
            runtime.prepare(&context.model, &context.phase)
        })
    }

    /// Ask the plugin for the provider's live model catalogue when it claims
    /// `providerModels`.
    pub fn models(&self) -> Result<Vec<ProviderModelSpec>, String> {
        let mut guard = self
            .state
            .host
            .lock()
            .map_err(|_| "plugin provider lock is poisoned".to_string())?;
        let host = {
            self.ensure_host(&mut guard)?;
            let Some(host) = guard.as_ref() else {
                return Err("plugin provider host is not available".to_string());
            };
            host
        };
        host.provider_models(&self.state.plugin, &self.state.provider)
            .map(|catalog| catalog.models)
            .map_err(|error| error.message().to_string())
    }

    /// Best-effort retry/error classification hook. Any plugin failure, timeout
    /// or protocol mistake leaves the host's original upstream error untouched.
    fn advise_failure(&self, context: &ProviderErrorContext) -> Option<ProviderErrorAdvice> {
        let mut guard = self.state.host.lock().ok()?;
        if self.ensure_host(&mut guard).is_err() {
            return None;
        }
        let host = guard.as_ref()?;
        if !host
            .capabilities(&self.state.plugin)
            .is_some_and(|capabilities| capabilities.provider_retry)
        {
            return None;
        }
        let error = &context.error;
        let request = ProviderFailureRequest {
            provider: self.state.provider.clone(),
            model: clip_utf8(&context.model, 200),
            phase: context.phase.clone(),
            status: error.status.clamp(0, 599),
            code: clip_utf8(&error.code, 128),
            retryable: error.retryable,
            retry_after_ms: error.retry_after.as_millis().min(3_600_000) as u64,
            body: clip_utf8(&error.body, ADVISOR_BODY_MAX),
            message: clip_utf8(&error.message, ADVISOR_MESSAGE_MAX),
        };
        let advice = host
            .provider_request_failure(&self.state.plugin, &self.state.provider, &request)
            .ok()?;
        Some(ProviderErrorAdvice {
            retryable: advice.retryable,
            retry_after: advice.retry_after_ms.map(Duration::from_millis),
            code: advice.code,
            message: advice.message,
        })
    }

    pub fn error_advisor(&self) -> ProviderErrorAdvisor {
        let runtime = self.clone();
        Arc::new(move |context: &ProviderErrorContext| runtime.advise_failure(context))
    }
}

struct GlobalAdvisorState {
    plugin_root: PathBuf,
    bundles: Option<PathBuf>,
    data_dir: PathBuf,
    plugins: Vec<String>,
    provider: String,
    hosts: Mutex<std::collections::HashMap<String, Option<Host>>>,
}

/// Ask every enabled plugin that claims `providerRetry` to classify a failed
/// request for *any* host platform. This is the open counterpart of
/// [`PluginProviderRuntime::error_advisor`]: built-in lines, OAuth lines and
/// non-plugin custom providers all consult the same plugins. Errors and empty
/// advice are ignored so the host's original upstream error is never lost.
#[derive(Clone)]
pub struct PluginFailureAdvisor {
    state: Arc<GlobalAdvisorState>,
}

impl PluginFailureAdvisor {
    pub fn new(cfg: &Config, provider: &str) -> Self {
        let bundles = PathBuf::from(&cfg.data_dir).join("market").join("bundles");
        let mut plugins: Vec<String> = Vec::new();
        for name in &cfg.plugins.enabled {
            let name = name.trim();
            if !name.is_empty() && !plugins.iter().any(|known| known == name) {
                plugins.push(name.to_string());
            }
        }
        Self {
            state: Arc::new(GlobalAdvisorState {
                plugin_root: PathBuf::from(cfg.plugin_root()),
                bundles: bundles.is_dir().then_some(bundles),
                data_dir: PathBuf::from(&cfg.data_dir),
                plugins,
                provider: provider.trim().to_string(),
                hosts: Mutex::new(std::collections::HashMap::new()),
            }),
        }
    }

    fn advise(&self, context: &ProviderErrorContext) -> Option<ProviderErrorAdvice> {
        if self.state.plugins.is_empty() || self.state.provider.is_empty() {
            return None;
        }
        let error = &context.error;
        let request = ProviderFailureRequest {
            provider: self.state.provider.clone(),
            model: clip_utf8(&context.model, 200),
            phase: context.phase.clone(),
            status: error.status.clamp(0, 599),
            code: clip_utf8(&error.code, 128),
            retryable: error.retryable,
            retry_after_ms: error.retry_after.as_millis().min(3_600_000) as u64,
            body: clip_utf8(&error.body, ADVISOR_BODY_MAX),
            message: clip_utf8(&error.message, ADVISOR_MESSAGE_MAX),
        };
        let mut hosts = self.state.hosts.lock().ok()?;
        for plugin in &self.state.plugins {
            if !hosts.contains_key(plugin) {
                let loaded = (|| -> Result<Host, String> {
                    let mut host = Host::start(&self.state.plugin_root);
                    if let Some(bundles) = &self.state.bundles {
                        host.add_root(bundles);
                    }
                    host.load_with(
                        plugin,
                        LoadOptions {
                            data_dir: Some(self.state.data_dir.join("plugin-data").join(plugin)),
                            ..LoadOptions::default()
                        },
                    )
                    .map_err(|error| error.message().to_string())?;
                    Ok(host)
                })();
                // `None` remembers "tried and unavailable" so a broken plugin
                // is not respawned on every failed model request.
                hosts.insert(plugin.clone(), loaded.ok());
            }
            let Some(host) = hosts.get(plugin).and_then(Option::as_ref) else {
                continue;
            };
            if !host
                .capabilities(plugin)
                .is_some_and(|capabilities| capabilities.provider_retry)
            {
                continue;
            }
            let Ok(advice) =
                host.provider_request_failure_global(plugin, &self.state.provider, &request)
            else {
                continue;
            };
            if advice.retryable.is_none()
                && advice.retry_after_ms.is_none()
                && advice.code.is_none()
                && advice.message.is_none()
            {
                continue;
            }
            return Some(ProviderErrorAdvice {
                retryable: advice.retryable,
                retry_after: advice.retry_after_ms.map(Duration::from_millis),
                code: advice.code,
                message: advice.message,
            });
        }
        None
    }

    pub fn error_advisor(&self) -> ProviderErrorAdvisor {
        let runtime = self.clone();
        Arc::new(move |context: &ProviderErrorContext| runtime.advise(context))
    }
}
