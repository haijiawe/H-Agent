//! Built-in subscription lines and their wire facts.
//!
//! A subscription line is more than a provider name: it fixes the wire dialect
//! (OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages), the
//! upstream base URL, and how the operator proves who they are. Keeping those
//! facts in one table means `provider`, `oauth.preset`, `haijiawe auth login` and
//! `config.validate` cannot drift apart.
//!
//! Lines whose login is a browser/device flow still get their OAuth endpoints
//! filled by [`crate::OAuthConfig::resolved`]. Lines marked [`AuthKind::ApiKey`]
//! have no OAuth registration: `haijiawe auth login` reads `HAIJIWE_API_KEY` once
//! and stores it in the token file, and `HAIJIWE_API_KEY` alone is enough for a
//! request when no token file exists.

/// The wire dialect a line speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireApi {
    /// OpenAI Chat Completions (`/chat/completions`).
    OpenAi,
    /// OpenAI Responses (`/responses`).
    Responses,
    /// OpenAI Codex's Responses variant with its own account header.
    Codex,
    /// Anthropic Messages (`/messages`).
    Anthropic,
}

impl WireApi {
    /// The spelling used by `config.provider`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Responses => "responses",
            Self::Codex => "codex",
            Self::Anthropic => "anthropic",
        }
    }
}

/// How a line authenticates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    /// A static provider key. `haijiawe auth login` stores `HAIJIWE_API_KEY`.
    ApiKey,
    /// An OAuth flow whose public endpoints are filled by `OAuthConfig::resolved`.
    OAuth,
    /// WorkBuddy's browser state/poll flow.
    WorkBuddy,
}

/// One built-in subscription line.
#[derive(Debug, Clone, Copy)]
pub struct SubscriptionLine {
    /// Canonical id.
    pub id: &'static str,
    /// Human label used in diagnostics and docs.
    pub label: &'static str,
    /// Wire dialect.
    pub api: WireApi,
    /// Default base URL. Empty means the token names it (WorkBuddy, Copilot).
    pub base_url: &'static str,
    /// Authentication kind.
    pub auth: AuthKind,
}

impl SubscriptionLine {
    /// True when `haijiawe auth login` can persist this line with an API key.
    pub const fn is_api_key(&self) -> bool {
        matches!(self.auth, AuthKind::ApiKey)
    }
}

/// The built-in subscription catalogue is retired.
///
/// The product no longer ships a curated list of vendor plans: model access is
/// configured through `customProviders` (DSH-style provider + discovered model
/// ids). The type and the lookup helpers stay because OAuth token files and
/// migrated configs still carry a `preset` string; `find` simply resolves no
/// line until the new platform design lands.
pub const LINES: &[SubscriptionLine] = &[];

/// Resolve a line by canonical id or a compatibility alias.
///
/// Aliases are input-only: the returned line always carries the canonical id,
/// so a token file written by one spelling is readable by another process using
/// a different one.
pub fn find(name: &str) -> Option<&'static SubscriptionLine> {
    let lower = name.trim().to_ascii_lowercase();
    let canonical = canonical_alias(lower.as_str());
    LINES.iter().find(|line| line.id == canonical)
}

/// Map every accepted spelling to the canonical id.
pub fn canonical_alias(name: &str) -> &str {
    match name {
        "claude" => "anthropic",
        "claude-subscription" => "anthropic",
        "codex" => "openai-codex",
        "codex-chatgpt" => "openai-codex",
        "kimi-coding" => "kimi",
        "kimi-code" => "kimi",
        "grok" => "xai",
        "copilot" => "github-copilot",
        "workbuddy-cn" | "workbuddy-subscription" => "workbuddy",
        "opencode" => "opencode-zen",
        "minimax" | "minimax-coding" => "minimax-code",
        "minimax-global" | "minimax-code-intl" => "minimax-code-global",
        "glm" | "zcode" | "zai-coding" => "glm-coding-plan",
        "glm-intl" | "zai" => "glm-coding-plan-intl",
        "glm-key" | "zcode-key" => "glm-coding-plan-key",
        "glm-key-intl" | "zai-key" => "glm-coding-plan-key-intl",
        "qwen-token-plan" | "qianwen" => "qianwen-token-plan",
        "bailian-token-plan" => "alibaba-token-plan",
        "ark" => "volcengine-ark",
        "step-plan" => "step-code",
        "step-plan-oversea" => "step-code-oversea",
        _ => name,
    }
}

/// All API-key line ids, for diagnostics and tests.
pub fn api_key_lines() -> impl Iterator<Item = &'static SubscriptionLine> {
    LINES.iter().filter(|line| line.is_api_key())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_catalog_is_retired() {
        // The settings page must not resurrect a vendor-plan list by accident.
        assert!(LINES.is_empty());
        assert!(find("anthropic").is_none());
        assert_eq!(api_key_lines().count(), 0);
    }

    #[test]
    fn every_line_has_a_unique_id_and_a_usable_base_or_a_token_base() {
        let mut seen = std::collections::BTreeSet::new();
        for line in LINES {
            assert!(
                seen.insert(line.id),
                "duplicate subscription id {}",
                line.id
            );
            assert!(!line.id.is_empty());
            assert!(!line.label.is_empty());
            if line.auth == AuthKind::ApiKey || line.auth == AuthKind::OAuth {
                assert!(
                    line.base_url.starts_with("https://"),
                    "{} has no https base",
                    line.id
                );
            }
        }
    }
}
