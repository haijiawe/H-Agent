//! What a provider's prompt cache actually is, as a declared fact.
//!
//! A `cacheReadTokens` counter proves one request *was* served from a cache.
//! It does not prove the next request will be, that the cache is keyed per
//! account, or how long an entry survives. Those are properties of the line,
//! not of one response, so they are declared here once and everything else —
//! trace output today, history-rewrite decisions next — reads them from here.
//!
//! The default is [`UNKNOWN`], and unknown is not a synonym for "no cache": it
//! means nobody has written down what this line does. Code that would trade
//! tokens or rewrite history for a cache must treat it as "do not".
//!
//! Keys are the authority an operator configured (`api.openai.com`,
//! `api.openai.com:443`, `https://api.deepseek.com/v1` all normalise to a host),
//! because that is what the harness actually knows about a provider: it speaks
//! one wire and calls whatever answers it.

use crate::ToolSpec;

/// How a line caches, as far as anyone has written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMode {
    /// The service caches by itself; the client sends nothing to opt in.
    Automatic,
    /// The client marks cache breakpoints (or their equivalent) explicitly.
    Explicit,
    /// Not declared. Treated as "do not optimise for a cache".
    Unknown,
}

/// Who shares a cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheScope {
    /// Entries are shared across callers of the same endpoint/credential.
    Shared,
    /// Entries belong to one account; rotating credentials loses them.
    Account,
    Unknown,
}

impl CacheMode {
    /// The spelling `trace`, the config file and the wire all use.
    pub const fn label(self) -> &'static str {
        match self {
            CacheMode::Automatic => "automatic",
            CacheMode::Explicit => "explicit",
            CacheMode::Unknown => "unknown",
        }
    }
}

impl CacheScope {
    /// The spelling `trace`, the config file and the wire all use.
    pub const fn label(self) -> &'static str {
        match self {
            CacheScope::Shared => "shared",
            CacheScope::Account => "account",
            CacheScope::Unknown => "unknown",
        }
    }
}

/// One line's declared cache behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePolicy {
    pub mode: CacheMode,
    pub scope: CacheScope,
    /// Lifetime of an entry, when a vendor publishes one. `None` means "not
    /// published", never "zero": several vendors only describe a range.
    pub ttl_ms: Option<u64>,
    /// Whether the line reuses an unchanged prompt prefix at all. When false,
    /// reordering or rewriting an earlier message costs nothing on the wire.
    pub static_prefix: bool,
    /// Whether rewriting history (pruning an old tool result, replacing a range)
    /// is expected to pay for itself on this line.
    ///
    /// False by default and false for every line that reuses a prefix: the
    /// rewrite saves tokens that were about to be billed at the cache-read
    /// price and forces a rebuild at the write price, so the saving is smaller
    /// than the bill.
    pub allows_history_rewrite: bool,
}

/// The declaration for a line nobody has described: no mode, no lifetime, no
/// permission to rewrite history.
pub const UNKNOWN: CachePolicy = CachePolicy {
    mode: CacheMode::Unknown,
    scope: CacheScope::Unknown,
    ttl_ms: None,
    static_prefix: false,
    allows_history_rewrite: false,
};

impl Default for CachePolicy {
    /// Unknown is the only honest default: a line nobody described must not be
    /// treated as cacheable, and a provider built without a policy sends no
    /// breakpoints.
    fn default() -> Self {
        UNKNOWN
    }
}

/// Declarations this build ships.
///
/// Only lines whose caching is documented by the vendor are listed. A missing
/// row is [`UNKNOWN`], which is the honest answer for a private gateway, a
/// local server, or a vendor nobody has read the documentation of — and it is
/// also the answer that keeps a caller from spending money on a guess.
const DECLARED: &[(&str, CachePolicy)] = &[
    // Prompt caching is automatic for sufficiently long prompts and the cache
    // is scoped to the organisation, so two requests on one credential share
    // it. No fixed lifetime is published ("usually 5-10 minutes, up to an
    // hour"), which is why ttl_ms is None rather than a guess.
    (
        "api.openai.com",
        CachePolicy {
            mode: CacheMode::Automatic,
            scope: CacheScope::Shared,
            ttl_ms: None,
            static_prefix: true,
            allows_history_rewrite: false,
        },
    ),
    // DeepSeek's context caching is automatic and needs no request parameter.
    // The vendor documents the effect, not a lifetime, so the lifetime stays
    // undeclared.
    (
        "api.deepseek.com",
        CachePolicy {
            mode: CacheMode::Automatic,
            scope: CacheScope::Unknown,
            ttl_ms: None,
            static_prefix: true,
            allows_history_rewrite: false,
        },
    ),
    // Anthropic's Messages API caches only at breakpoints the client marks.
    // The default ephemeral lifetime is documented; a longer TTL is not
    // declared here because the vendor publishes it as a separate opt-in.
    (
        "api.anthropic.com",
        CachePolicy {
            mode: CacheMode::Explicit,
            scope: CacheScope::Account,
            ttl_ms: None,
            static_prefix: true,
            allows_history_rewrite: false,
        },
    ),
];

/// The policy for the authority this harness was pointed at.
///
/// Accepts a bare host, a host with a port, or a full base URL; anything with
/// no registered host answers [`UNKNOWN`]. Matching is case-insensitive and a
/// trailing dot (a fully-qualified name) is ignored.
pub fn policy_for(provider: &str) -> CachePolicy {
    let host = host_key(provider);
    if host.is_empty() {
        return UNKNOWN;
    }
    DECLARED
        .iter()
        .find(|(name, _)| *name == host)
        .map(|(_, policy)| *policy)
        .unwrap_or(UNKNOWN)
}

/// A fingerprint of the tool table **as it goes on the wire**: name,
/// description and parameter schema, in request order.
///
/// A cache key is the bytes of the prefix, and the tool table sits inside it.
/// Comparing names alone therefore misses the cheapest possible drift: someone
/// edits one description, every name stays put, and every request after that
/// pays for a rebuilt prefix. This is the value that makes that edit visible.
///
/// Schemas are serialised canonically, so a map that merely prints its keys in
/// another order — the same schema on the wire — does not fake a change. The
/// digest is FNV-1a 64 through the same `fingerprint` the log uses for prompts,
/// so a reader compares one family of strings.
pub fn tools_fingerprint(tools: &[ToolSpec]) -> String {
    tools_fingerprint_and_bytes(tools).0
}

/// The same wire-shape tool table as [`tools_fingerprint`], plus its UTF-8
/// byte length. One pass gives a request log both the digest of the cached
/// tool prefix and its size, so a card can tell an edited schema from a
/// merely reordered one without serialising the table twice.
pub fn tools_fingerprint_and_bytes(tools: &[ToolSpec]) -> (String, usize) {
    let mut table = String::new();
    for tool in tools {
        table.push_str(&tool.name);
        table.push('\u{1f}');
        table.push_str(&tool.description);
        table.push('\u{1f}');
        match h_agent_core::canonical(&tool.schema) {
            Ok(schema) => table.push_str(&schema),
            // A schema that will not serialise is still part of the table. Fold
            // in its debug shape rather than dropping it, or two different
            // tables would fingerprint alike.
            Err(_) => table.push_str(&format!("{:?}", tool.schema)),
        }
        table.push('\u{1e}');
    }
    (h_agent_core::fingerprint(table.as_bytes()), table.len())
}

/// The host part of whatever the caller passed, lower-cased, with any port
/// removed. This is the key both the built-in table and an operator declaration
/// are matched on, so `https://Gateway.Example.com:8443/v1` and
/// `gateway.example.com` are the same line.
pub fn host_key(provider: &str) -> String {
    let rest = match provider.trim().split_once("://") {
        Some((_, rest)) => rest,
        None => provider.trim(),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    // Strip a port only when it is one: an IPv6 literal keeps its colons and
    // there is no bracket handling here because no provider label carries one.
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unlisted_host_is_undeclared_and_may_not_rewrite_history() {
        let policy = policy_for("api.example.test:8443");
        assert_eq!(policy.mode, CacheMode::Unknown);
        assert_eq!(policy.scope, CacheScope::Unknown);
        assert!(policy.ttl_ms.is_none());
        assert!(!policy.static_prefix);
        assert!(!policy.allows_history_rewrite);
    }

    #[test]
    fn a_declared_host_is_recognised_through_url_port_and_case() {
        for spelling in [
            "api.openai.com",
            "api.openai.com:443",
            "https://api.openai.com/v1",
            "API.OpenAI.com",
            "api.openai.com.",
        ] {
            let policy = policy_for(spelling);
            assert_eq!(policy.mode, CacheMode::Automatic, "{spelling}");
            assert_eq!(policy.scope, CacheScope::Shared, "{spelling}");
            assert!(policy.static_prefix, "{spelling}");
        }
        let deepseek = policy_for("https://api.deepseek.com/v1/");
        assert_eq!(deepseek.mode, CacheMode::Automatic);
        assert!(deepseek.static_prefix);

        let anthropic = policy_for("https://api.anthropic.com/v1");
        assert_eq!(anthropic.mode, CacheMode::Explicit);
        assert_eq!(anthropic.scope, CacheScope::Account);
        assert!(anthropic.static_prefix);
    }

    #[test]
    fn a_prefix_line_never_allows_a_history_rewrite() {
        // Every declared line reuses an unchanged prefix; on all of them a
        // rewrite trades a 0.1x read for a full-price rebuild.
        for (host, policy) in DECLARED {
            if policy.static_prefix {
                assert!(!policy.allows_history_rewrite, "{host}");
            }
        }
    }

    #[test]
    fn an_empty_or_garbage_provider_declares_nothing() {
        for spelling in ["", "   ", "://", "/v1"] {
            assert_eq!(policy_for(spelling), UNKNOWN, "{spelling:?}");
        }
    }

    fn tool(name: &str, description: &str, schema: serde_json::Value) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            schema,
        }
    }

    #[test]
    fn a_tool_description_edit_moves_the_fingerprint_while_every_name_stays() {
        let before = vec![tool(
            "read",
            "read a file",
            serde_json::json!({"type": "object"}),
        )];
        let after = vec![tool(
            "read",
            "read a file (now with ranges)",
            serde_json::json!({"type": "object"}),
        )];
        assert_eq!(before[0].name, after[0].name);
        assert_ne!(
            tools_fingerprint(&before),
            tools_fingerprint(&after),
            "a description edit rewrites the prefix and must be visible"
        );
    }

    #[test]
    fn a_schema_whose_keys_reordered_is_the_same_fingerprint() {
        let one = vec![tool(
            "read",
            "read a file",
            serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
        )];
        let other = vec![tool(
            "read",
            "read a file",
            serde_json::json!({"required": ["path"], "properties": {"path": {"type": "string"}}, "type": "object"}),
        )];
        assert_eq!(
            tools_fingerprint(&one),
            tools_fingerprint(&other),
            "the wire bytes are the same, so the fingerprint must be too"
        );
    }

    #[test]
    fn tool_order_is_part_of_the_prefix() {
        let read = tool("read", "read a file", serde_json::json!({"type": "object"}));
        let shell = tool(
            "shell",
            "run a command",
            serde_json::json!({"type": "object"}),
        );
        assert_ne!(
            tools_fingerprint(&[read.clone(), shell.clone()]),
            tools_fingerprint(&[shell, read]),
            "the same tools in another order are another prefix"
        );
    }

    #[test]
    fn an_empty_table_still_fingerprints() {
        // Not None: "no tools" is a fact about the request, and two requests
        // that both carried none carried the same prefix.
        assert_eq!(tools_fingerprint(&[]), tools_fingerprint(&[]));
        assert_eq!(tools_fingerprint(&[]).len(), 16);
        assert_eq!(tools_fingerprint_and_bytes(&[]).1, 0);
    }

    #[test]
    fn tools_bytes_match_the_same_wire_table_the_fingerprint_hashes() {
        let tools = vec![
            tool("read", "read a file", serde_json::json!({"type": "object"})),
            tool(
                "shell",
                "run a command",
                serde_json::json!({"type": "object", "properties": {"cmd": {"type": "string"}}}),
            ),
        ];
        let (fingerprint, bytes) = tools_fingerprint_and_bytes(&tools);
        assert_eq!(fingerprint, tools_fingerprint(&tools));
        assert!(bytes > tools[1].description.len());
        // Reordering changes the prefix bytes but not their total size.
        let (reordered, reordered_bytes) =
            tools_fingerprint_and_bytes(&[tools[1].clone(), tools[0].clone()]);
        assert_ne!(reordered, fingerprint);
        assert_eq!(reordered_bytes, bytes);
    }
}
