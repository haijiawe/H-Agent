//! Asking a human a question from inside a tool call.
//!
//! A model that needs a decision only a person can make has nowhere to put the
//! question: a turn is a stream of tool results, and none of them is a human.
//! [`Asker`] is the seam between the tool and whatever surface can actually
//! reach a person — the browser in `h-agent web`, stdin in `h-agent chat`.
//!
//! It returns text rather than a boolean because the useful answer to "which of
//! these two APIs do you mean" is a sentence. Failure is a `Result`: nobody
//! reachable, a timeout, and a refusal are three different facts, and the tool
//! reports which one happened instead of collapsing them into "no".

use crate::contract::Call;

/// One question, anchored to the `ask_user` call that asked it.
#[derive(Clone, Debug)]
pub struct AskRequest {
    /// The call being served. Its id is what the surface correlates the
    /// question with, since the log already recorded the `tool/call`.
    pub call: Call,
    /// The question, already trimmed. Empty questions never reach an asker.
    pub question: String,
}

/// What a timed question produced before the caller gives up waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskOutcome {
    /// The person answered before the wait elapsed.
    Answered(String),
    /// The question is still pending in the session. The turn may continue;
    /// a later answer arrives as a new user message, not as a rewritten tool
    /// result.
    Pending,
}

/// Somewhere a question can be delivered. Implementations block until the
/// person answers, declines, or the surface gives up.
pub trait Asker: Send + Sync {
    /// Deliver the question and return the person's answer.
    ///
    /// The error string is the surface's own sentence — "no answer in 600s",
    /// "the user declined to answer", "stdin is not a terminal" — because the
    /// model reads it and can only act on a concrete reason.
    fn ask(&self, request: AskRequest) -> std::result::Result<String, String>;

    /// Deliver the question and wait at most `wait_ms` for an answer.
    ///
    /// The default keeps the blocking contract for surfaces with no way to
    /// keep a question pending (stdin): they simply answer when they answer.
    fn ask_timed(
        &self,
        request: AskRequest,
        _wait_ms: u64,
    ) -> std::result::Result<AskOutcome, String> {
        self.ask(request).map(AskOutcome::Answered)
    }
}
