//! Turning `[context]` in `config.json` into the loop's budget and prompt seams.

use h_agent_agent::{ContextBudget, Options as AgentOptions};
use h_agent_config::Config;

use super::refs;

/// The budget for one agent loop.
///
/// A zero `contextWindowTokens` keeps the historical byte threshold alive. A
/// stated window reserves output room and compacts at 80% of the remainder
/// unless the operator gave an explicit `compactAtTokens`.
pub fn budget(cfg: &Config) -> ContextBudget {
    let window = cfg.context.context_window_tokens as usize;
    let mut compact = cfg.context.compact_at_tokens as usize;
    if compact == 0 && window > 0 {
        let reserve = (cfg.context.reserve_output_tokens as usize).min(window.saturating_sub(1));
        let room = window.saturating_sub(reserve);
        compact = (room / 5 * 4).max(1);
    }
    ContextBudget {
        window_tokens: window,
        compact_at_tokens: compact,
        reserve_output_tokens: cfg.context.reserve_output_tokens as usize,
        image_tokens: cfg.context.image_tokens as usize,
        max_images: cfg.context.max_images as usize,
        max_image_bytes: cfg.context.max_image_bytes as usize,
    }
}

/// The prompt-side context for one turn, or `None` when both switches are off.
///
/// `None` is not the same as an empty block: it keeps the loop from walking the
/// message list at all, so an operator who has not opted in runs the loop this
/// crate shipped before the seam existed.
pub fn prompt_sources(cfg: &Config) -> Option<h_agent_context::sources::Limits> {
    if !cfg.context.prompt_time && !cfg.context.prompt_references && !cfg.context.session_references
    {
        return None;
    }
    Some(h_agent_context::sources::Limits {
        time: cfg.context.prompt_time,
        utc_offset_minutes: cfg.context.utc_offset_minutes,
        references: cfg.context.prompt_references,
        max_file_bytes: usize::try_from(cfg.context.reference_max_bytes).unwrap_or(usize::MAX),
        total_bytes: usize::try_from(cfg.context.reference_total_bytes).unwrap_or(usize::MAX),
        max_count: h_agent_context::sources::DEFAULT_MAX_COUNT,
        session_refs: cfg.context.session_references,
        session_max_bytes: usize::try_from(cfg.context.session_max_bytes).unwrap_or(usize::MAX),
    })
}

/// Attach the two seams that need more than a number: how a `session://`
/// reference is read, and when a long turn restates its standing instruction.
///
/// Separate from [`apply`] because both need the data directory, and a caller
/// without one should get the refusal path rather than a guessed reader. A
/// `session://` reference with no reader attached is refused by name in the
/// block; that is the honest outcome, and the loop says so.
pub fn attach(opts: &mut AgentOptions, cfg: &Config, data_dir: &std::path::Path) {
    opts.session_reader = if cfg.context.session_references {
        Some(refs::reader(data_dir))
    } else {
        None
    };
    opts.remind_latest_after =
        (cfg.context.remind_latest_after > 0).then_some(cfg.context.remind_latest_after);
}

/// Fill the context budget, the output cap and the saved per-model generation
/// defaults on options that are about to run.
///
/// The lookup is by the resolved model id this turn will ask for, never by a
/// prefix or by the provider: `gpt-4o` must not inherit `gpt-4`'s temperature.
pub fn apply(opts: &mut AgentOptions, cfg: &Config) {
    opts.context = budget(cfg);
    opts.sources = prompt_sources(cfg);
    // Token mode is not an extra gate beside bytes: it replaces the byte
    // threshold, or a 512 KiB default would compact a 32k-token model far too
    // late and a 1M-token model far too early.
    if opts.context.compact_at_tokens > 0 {
        opts.compact_after_bytes = 0;
    }
    let defaults = cfg.model_defaults_for(&opts.model);
    opts.temperature = defaults.and_then(|row| row.temperature);
    opts.top_p = defaults.and_then(|row| row.top_p);
    opts.reasoning_effort = defaults
        .map(|row| row.reasoning_effort.trim())
        .filter(|effort| !effort.is_empty())
        .map(str::to_string);
    let max_tokens = cfg.max_output_tokens_for(&opts.model);
    opts.max_tokens = (max_tokens > 0).then_some(max_tokens);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(model: &str) -> AgentOptions {
        AgentOptions::new(
            std::sync::Arc::new(FakeProvider),
            std::sync::Arc::new(FakeLog),
            model,
            "s",
            "/work",
        )
    }

    #[test]
    fn the_context_section_is_inert_until_a_switch_is_flipped() {
        let cfg = Config::defaults();
        assert!(prompt_sources(&cfg).is_none());
        let mut cfg = Config::defaults();
        cfg.context.prompt_time = true;
        cfg.context.utc_offset_minutes = 480;
        let limits = prompt_sources(&cfg).expect("sources");
        assert!(limits.time);
        assert!(!limits.references);
        assert_eq!(limits.utc_offset_minutes, 480);
        let mut opts = options("model");
        apply(&mut opts, &cfg);
        assert!(opts.sources.is_some(), "apply must carry the switch");
    }

    #[test]
    fn a_reference_cap_of_zero_means_the_default_not_unlimited() {
        let mut cfg = Config::defaults();
        cfg.context.prompt_references = true;
        cfg.context.reference_max_bytes = 0;
        cfg.context.reference_total_bytes = 0;
        let limits = prompt_sources(&cfg).expect("sources");
        assert_eq!(
            limits.file_bytes(),
            h_agent_context::sources::DEFAULT_MAX_FILE_BYTES
        );
        assert_eq!(
            limits.total(),
            h_agent_context::sources::DEFAULT_TOTAL_BYTES
        );
    }

    #[test]
    fn an_unstated_window_keeps_the_byte_fallback() {
        let cfg = Config::defaults();
        let budget = budget(&cfg);
        assert_eq!(budget.window_tokens, 0);
        assert_eq!(budget.compact_at_tokens, 0);
        assert_eq!(budget.image_tokens, 2048);
        assert_eq!(budget.max_images, 20);
        assert_eq!(budget.max_image_bytes, 20 * 1024 * 1024);
    }

    #[test]
    fn a_stated_window_reserves_output_and_compacts_at_eighty_percent() {
        let mut cfg = Config::defaults();
        cfg.context.context_window_tokens = 100_000;
        cfg.context.reserve_output_tokens = 4_000;
        let budget = budget(&cfg);
        assert_eq!(budget.window_tokens, 100_000);
        assert_eq!(budget.compact_at_tokens, 76_800);
        assert_eq!(budget.reserve_output_tokens, 4_000);
    }

    #[test]
    fn an_explicit_budget_wins_over_the_ratio() {
        let mut cfg = Config::defaults();
        cfg.context.context_window_tokens = 100_000;
        cfg.context.compact_at_tokens = 42_000;
        assert_eq!(budget(&cfg).compact_at_tokens, 42_000);
    }

    #[test]
    fn token_mode_replaces_the_byte_threshold_and_sets_max_tokens() {
        let mut cfg = Config::defaults();
        cfg.context.context_window_tokens = 100_000;
        cfg.context.max_output_tokens = 8_000;
        let mut opts = options("model");
        apply(&mut opts, &cfg);
        assert_eq!(opts.compact_after_bytes, 0);
        assert_eq!(opts.max_tokens, Some(8_000));
        assert_eq!(opts.context.compact_at_tokens, 76_720);
    }

    #[test]
    fn attach_sets_the_reader_and_reminder_only_when_switched_on() {
        let dir = std::env::temp_dir().join("agent-defaults-attach");
        let mut cfg = Config::defaults();
        let mut opts = options("model");
        attach(&mut opts, &cfg, &dir);
        assert!(opts.session_reader.is_none());
        assert!(opts.remind_latest_after.is_none());

        cfg.context.session_references = true;
        cfg.context.remind_latest_after = 2;
        attach(&mut opts, &cfg, &dir);
        assert!(opts.session_reader.is_some());
        assert_eq!(opts.remind_latest_after, Some(2));
    }

    struct FakeProvider;
    impl h_agent_llm::Provider for FakeProvider {
        fn stream(
            &self,
            _req: &h_agent_llm::Request,
        ) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
            Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                "test provider",
            ))
        }
    }

    struct FakeLog;
    impl h_agent_agent::EventLog for FakeLog {
        fn append(&self, _event: &h_agent_core::Event) -> h_agent_core::Result<u64> {
            Ok(1)
        }
        fn last_seq(&self) -> u64 {
            0
        }
        fn read_all(&self) -> h_agent_core::Result<Vec<h_agent_core::Event>> {
            Ok(Vec::new())
        }
    }
}
