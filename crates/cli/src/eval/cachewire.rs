//! Turning `[cache]` in `config.json` into the two facts the loop reads.
//!
//! The loop (`haijiawe-agent`) deliberately takes a resolved [`CachePolicy`] and a
//! [`PruneOptions`], not a config file: a library that parses an operator's JSON
//! would have to decide policy, and policy belongs where the operator can see
//! it. This module is that decision, in one place, so `chat`, `web` and `eval`
//! cannot disagree about what a line promises.

use haijiawe_agent::{Options as AgentOptions, PruneOptions};
use haijiawe_config::Config;
use haijiawe_llm::{CacheMode, CachePolicy, CacheScope, UNKNOWN};

/// The policy for one request target.
///
/// An operator declaration replaces the built-in row for that host outright —
/// merging would mean a field the operator left at its default silently keeps a
/// built-in value it never saw. A host nobody declared keeps whatever the
/// built-in table says, and an unknown host stays [`UNKNOWN`], which denies the
/// history rewrite.
pub fn policy(cfg: &Config, provider: &str) -> CachePolicy {
    let key = haijiawe_llm::host_key(provider);
    if key.is_empty() {
        return UNKNOWN;
    }
    let Some(decl) = cfg
        .cache
        .providers
        .iter()
        .find(|decl| haijiawe_llm::host_key(&decl.host) == key)
    else {
        return haijiawe_llm::policy_for(provider);
    };
    // `Config::validate` rejects other spellings at load time; reaching this
    // fallback means someone built a `Config` in code and skipped validation,
    // and "unknown" is the safe answer there too.
    CachePolicy {
        mode: match decl.mode.as_str() {
            haijiawe_config::CACHE_MODE_AUTOMATIC => CacheMode::Automatic,
            haijiawe_config::CACHE_MODE_EXPLICIT => CacheMode::Explicit,
            _ => CacheMode::Unknown,
        },
        scope: match decl.scope.as_str() {
            haijiawe_config::CACHE_SCOPE_SHARED => CacheScope::Shared,
            haijiawe_config::CACHE_SCOPE_ACCOUNT => CacheScope::Account,
            _ => CacheScope::Unknown,
        },
        ttl_ms: decl.ttl_ms,
        static_prefix: decl.static_prefix,
        allows_history_rewrite: decl.allows_history_rewrite,
    }
}

/// The trim the operator asked for, if any.
pub fn prune(cfg: &Config) -> Option<PruneOptions> {
    if !cfg.cache.prune.enabled {
        return None;
    }
    Some(PruneOptions {
        keep_recent: cfg.cache.prune.keep_recent,
        max_output_bytes: cfg.cache.prune.max_output_bytes,
    })
}

/// Fill the label, the policy and the trim on options that are about to run.
///
/// The label and the policy are resolved together on purpose: the policy is
/// looked up *by* the label, and a caller that sets one without the other gets
/// a request whose `request/context` names a host it did not price. Taking the
/// provider as an argument makes the ordering mistake impossible to write.
pub fn apply(opts: &mut AgentOptions, cfg: &Config, provider: &str) {
    opts.provider_name = provider.to_string();
    opts.cache = policy(cfg, provider);
    opts.prune = prune(cfg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use haijiawe_config::CacheProviderConfig;

    fn declared(host: &str, allows: bool) -> CacheProviderConfig {
        CacheProviderConfig {
            host: host.into(),
            mode: haijiawe_config::CACHE_MODE_EXPLICIT.to_string(),
            scope: haijiawe_config::CACHE_SCOPE_ACCOUNT.to_string(),
            ttl_ms: Some(300_000),
            static_prefix: true,
            allows_history_rewrite: allows,
        }
    }

    #[test]
    fn a_declaration_replaces_the_builtin_row_for_that_host() {
        let mut cfg = Config::defaults();
        // OpenAI's built-in row says "no rewrite"; the operator's own gateway
        // says otherwise, and the operator is the one who measured it.
        cfg.cache.providers = vec![declared("https://Gateway.Example.com:8443/v1", true)];

        let policy = policy(&cfg, "gateway.example.com");
        assert_eq!(policy.mode, CacheMode::Explicit);
        assert_eq!(policy.scope, CacheScope::Account);
        assert_eq!(policy.ttl_ms, Some(300_000));
        assert!(policy.static_prefix);
        assert!(policy.allows_history_rewrite);
    }

    #[test]
    fn an_undeclared_host_still_gets_the_builtin_answer() {
        let cfg = Config::defaults();
        let resolved = policy(&cfg, "api.openai.com");
        assert_eq!(resolved.mode, CacheMode::Automatic);
        assert!(!resolved.allows_history_rewrite);
        assert_eq!(policy(&cfg, "api.example.test"), UNKNOWN);
    }

    #[test]
    fn the_trim_is_off_until_it_is_switched_on() {
        let cfg = Config::defaults();
        assert!(prune(&cfg).is_none());

        let mut cfg = Config::defaults();
        cfg.cache.prune.enabled = true;
        let prune = prune(&cfg).expect("enabled");
        assert_eq!(prune.keep_recent, 3);
        assert_eq!(prune.max_output_bytes, 2048);
    }
}
