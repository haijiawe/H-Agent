//! The contract between the agent loop and a language-model provider.
//!
//! Layer L2. `contract` is the frozen surface owned by the consumer; the
//! wire clients (OpenAI-compatible, Anthropic Messages, Gemini and OpenAI
//! Responses) share one blocking transport behind it. Provider-specific
//! options stay in the provider module.

#![forbid(unsafe_op_in_unsafe_fn)]

#[path = "providers/anthropic.rs"]
mod anthropic;
#[path = "contract/cache.rs"]
mod cache;
#[path = "contract/contract.rs"]
mod contract;
#[path = "routing/fallback.rs"]
mod fallback;
#[path = "routing/gate.rs"]
mod gate;
#[path = "providers/gemini.rs"]
mod gemini;
#[path = "providers/openai.rs"]
mod openai;
#[path = "routing/preflight.rs"]
mod preflight;
#[path = "providers/responses.rs"]
mod responses;
#[path = "providers/sse.rs"]
mod sse;

pub use cache::*;
pub use contract::*;
pub use fallback::*;
pub use gate::*;
pub use openai::*;
pub use preflight::*;
pub use sse::provider_error;
