//! Config-to-loop defaults shared by `h-agent chat`, `h-agent web` and embedded hosts.
//!
//! The loop takes resolved numbers and policies, never a config file. This
//! module is the one place that turns `[context]` and `[cache]` plus the data
//! directory into those values, so every host compacts, prunes and labels its
//! requests the same way.

use std::path::{Path, PathBuf};

use h_agent_agent::Options as AgentOptions;
use h_agent_config::Config;

pub mod cache;
pub mod context;
pub mod refs;

/// Resolved configuration defaults for building one agent loop.
#[derive(Debug, Clone)]
pub struct AgentDefaults {
    cfg: Config,
    provider: String,
    data_dir: PathBuf,
}

impl AgentDefaults {
    pub fn new(
        cfg: impl Into<Config>,
        provider: impl Into<String>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            cfg: cfg.into(),
            provider: provider.into(),
            data_dir: data_dir.into(),
        }
    }

    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn context_budget(&self) -> h_agent_agent::ContextBudget {
        context::budget(&self.cfg)
    }

    pub fn prompt_sources(&self) -> Option<h_agent_context::sources::Limits> {
        context::prompt_sources(&self.cfg)
    }

    pub fn cache_policy(&self) -> h_agent_llm::CachePolicy {
        cache::policy(&self.cfg, &self.provider)
    }

    pub fn prune(&self) -> Option<h_agent_agent::PruneOptions> {
        cache::prune(&self.cfg)
    }

    pub fn session_reader(&self) -> h_agent_agent::sources_turn::SessionReader {
        refs::reader(&self.data_dir)
    }

    pub fn apply_context(&self, opts: &mut AgentOptions) {
        context::apply(opts, &self.cfg);
    }

    pub fn attach_context(&self, opts: &mut AgentOptions) {
        context::attach(opts, &self.cfg, &self.data_dir);
    }

    pub fn apply_cache(&self, opts: &mut AgentOptions) {
        cache::apply(opts, &self.cfg, &self.provider);
    }

    /// Apply the prompt cache policy, context budget, model generation defaults
    /// and the two context seams that need the data directory.
    pub fn apply(&self, opts: &mut AgentOptions) {
        self.apply_cache(opts);
        self.apply_context(opts);
        self.attach_context(opts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_config::CacheProviderConfig;
    use h_agent_llm::{CacheMode, CacheScope, UNKNOWN};

    #[test]
    fn agent_defaults_bundle_context_cache_and_provider_label() {
        let mut cfg = Config::defaults();
        cfg.context.context_window_tokens = 100_000;
        cfg.context.max_output_tokens = 8_000;
        cfg.context.prompt_time = true;
        cfg.context.session_references = true;
        cfg.cache.prune.enabled = true;
        cfg.cache.providers = vec![CacheProviderConfig {
            host: "gateway.example.com".into(),
            mode: h_agent_config::CACHE_MODE_EXPLICIT.to_string(),
            scope: h_agent_config::CACHE_SCOPE_ACCOUNT.to_string(),
            ttl_ms: Some(300_000),
            static_prefix: true,
            allows_history_rewrite: true,
        }];
        let defaults = AgentDefaults::new(cfg, "gateway.example.com", "/tmp/agent-defaults");
        assert_eq!(defaults.provider(), "gateway.example.com");
        assert_eq!(defaults.data_dir(), Path::new("/tmp/agent-defaults"));
        assert_eq!(defaults.context_budget().compact_at_tokens, 76_720);
        assert!(defaults.prompt_sources().is_some());
        assert_eq!(defaults.cache_policy().mode, CacheMode::Explicit);
        assert_eq!(defaults.cache_policy().scope, CacheScope::Account);
        assert!(defaults.prune().is_some());
        assert!(defaults.cache_policy().allows_history_rewrite);
        let unknown = AgentDefaults::new(Config::defaults(), "api.example.test", "/tmp/d");
        assert_eq!(unknown.cache_policy(), UNKNOWN);
    }
}
