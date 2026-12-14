//! Turning `[context]` in `config.json` into the loop's budget.
//!
//! The loop deliberately takes resolved numbers, not a config file. This is the
//! one place that decides what an operator's window means, so `chat`, `web` and
//! `eval` cannot compact at different points.

use agent_evolution_agent::{ContextBudget, Options as AgentOptions};
use agent_evolution_config::Config;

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

/// Fill the context budget, the output cap and the saved per-model generation
/// defaults on options that are about to run.
///
/// The lookup is by the resolved model id this turn will ask for, never by a
/// prefix or by the provider: `gpt-4o` must not inherit `gpt-4`'s temperature.
pub fn apply(opts: &mut AgentOptions, cfg: &Config) {
    opts.context = budget(cfg);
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
        let mut opts = AgentOptions::new(
            std::sync::Arc::new(FakeProvider),
            std::sync::Arc::new(FakeLog),
            "model",
            "s",
            "/work",
        );
        apply(&mut opts, &cfg);
        assert_eq!(opts.compact_after_bytes, 0);
        assert_eq!(opts.max_tokens, Some(8_000));
        assert_eq!(opts.context.compact_at_tokens, 76_720);
    }

    struct FakeProvider;
    impl agent_evolution_llm::Provider for FakeProvider {
        fn stream(
            &self,
            _req: &agent_evolution_llm::Request,
        ) -> agent_evolution_core::Result<Box<dyn agent_evolution_llm::Stream>> {
            Err(agent_evolution_core::Error::new(
                agent_evolution_core::ErrorKind::Invalid,
                "test provider",
            ))
        }
    }

    struct FakeLog;
    impl agent_evolution_agent::EventLog for FakeLog {
        fn append(
            &self,
            _event: &agent_evolution_core::Event,
        ) -> agent_evolution_core::Result<u64> {
            Ok(1)
        }
        fn last_seq(&self) -> u64 {
            0
        }
        fn read_all(&self) -> agent_evolution_core::Result<Vec<agent_evolution_core::Event>> {
            Ok(Vec::new())
        }
    }
}
