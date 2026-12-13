//! A conservative token estimate for the request budget.
//!
//! The loop has no tokenizer: adding one would be a dependency and a
//! per-model table, and a wrong tokenizer is more dangerous than an honest
//! over-estimate. This module therefore estimates *high* enough to keep a
//! request under a model's window, and names every estimate as an estimate.
//!
//! ASCII text is charged one token per three bytes. CJK and other non-ASCII
//! text is charged one token per character. An image is charged a fixed
//! [`DEFAULT_IMAGE_TOKENS`] because the wire carries bytes, not dimensions.
//! Tool schemas are charged too: they are part of the request and ignoring
//! them is how a 25-tool surface quietly overflows a small window.

use agent_evolution_llm::{ContentPart, Message, ToolSpec};

/// Tokens charged for one image when the caller has no better number.
///
/// A 1024x1024 high-detail image usually fits below this; a larger image can
/// exceed it. Under-counting an image produces a provider 400, so the value is
/// conservative.
pub const DEFAULT_IMAGE_TOKENS: usize = 2048;

/// Fixed per-message cost for role markers and framing.
const MESSAGE_OVERHEAD: usize = 4;

/// The fraction of a compaction threshold at which the model is warned.
///
/// The threshold itself belongs to the caller (`compact_after_bytes` or
/// `compact_at_tokens`); this is the line before it. The warning arrives while
/// the history is still small enough to leave in a usable state: the model can
/// close the current step instead of meeting a summary at a turn boundary with
/// no say in it. It is advisory, not a gate: a request may cross this line and
/// continue.
pub const WARN_AT_PERCENT: usize = 80;

/// How full a request is against a stated budget, as a whole percentage.
///
/// `None` when no budget is stated: zero means "not configured", and a warning
/// about a budget nobody set would be invented rather than measured. The
/// division truncates, so `100` means the limit was reached and not merely
/// rounded up to.
pub fn fill_percent(used: usize, limit: usize) -> Option<usize> {
    if limit == 0 {
        return None;
    }
    Some(used.saturating_mul(100) / limit)
}

/// Estimate the tokens in one text fragment.
pub fn text_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    // Round up: a partial token is still a token on the wire.
    ascii.div_ceil(3) + other
}

/// Estimate the tokens in a full request: messages plus the tool table.
///
/// This is an upper-bound estimate, not a bill. It is used only to decide
/// whether compaction should run; the provider's usage remains the number the
/// UI and the log report.
pub fn request_tokens(messages: &[Message], tools: &[ToolSpec], image_tokens: usize) -> usize {
    let image_tokens = image_tokens.max(1);
    let mut total = 0usize;
    for message in messages {
        total += MESSAGE_OVERHEAD;
        total += text_tokens(&message.content);
        if let Some(id) = &message.tool_call_id {
            total += text_tokens(id);
        }
        for call in &message.tool_calls {
            total += text_tokens(&call.id);
            total += text_tokens(&call.name);
            total += text_tokens(&call.args.to_string());
        }
        for part in &message.parts {
            match part {
                ContentPart::Text(text) => total += text_tokens(text),
                ContentPart::Image { .. } => total += image_tokens,
                // A media part is billed by duration on the provider side and
                // this tree does not know the bitrate; one token per KiB is a
                // deliberately coarse upper bound for audio and video alike.
                ContentPart::Audio { data, .. } | ContentPart::Video { data, .. } => {
                    total += (data.len() / 1024).max(1);
                }
            }
        }
    }
    for tool in tools {
        total += text_tokens(&tool.name);
        total += text_tokens(&tool.description);
        total += text_tokens(&tool.schema.to_string());
        total += MESSAGE_OVERHEAD;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_fill_is_only_computed_against_a_stated_budget() {
        // Zero means "no budget was stated", not "a budget of zero": a warning
        // against it would be invented.
        assert_eq!(fill_percent(5_000, 0), None);
        assert_eq!(fill_percent(0, 1_000), Some(0));
        assert_eq!(fill_percent(800, 1_000), Some(80));
        // Truncated, not rounded: 100 means the limit was reached, and a request
        // just under it must not read as one that is over.
        assert_eq!(fill_percent(999, 1_000), Some(99));
        assert_eq!(fill_percent(2_500, 1_000), Some(250));
    }

    #[test]
    fn ascii_is_three_bytes_per_token_and_rounds_up() {
        assert_eq!(text_tokens(""), 0);
        assert_eq!(text_tokens("abc"), 1);
        assert_eq!(text_tokens("abcd"), 2);
    }

    #[test]
    fn cjk_is_charged_per_character() {
        assert_eq!(text_tokens("你好"), 2);
        assert_eq!(text_tokens("a你"), 2);
    }

    #[test]
    fn images_and_tool_schemas_are_not_free() {
        let messages = vec![
            Message::user("hi").with_parts(vec![ContentPart::image("image/png", vec![0u8; 8])])
        ];
        let text_only = vec![Message::user("hi")];
        let tools = vec![ToolSpec {
            name: "read".into(),
            description: "read a file".into(),
            schema: json!({"type": "object"}),
        }];
        let without = request_tokens(&text_only, &[], 0);
        let with_image = request_tokens(&messages, &[], DEFAULT_IMAGE_TOKENS);
        let with_tools = request_tokens(&messages, &tools, DEFAULT_IMAGE_TOKENS);
        assert!(with_image >= without + DEFAULT_IMAGE_TOKENS);
        assert!(with_tools > with_image);
    }

    #[test]
    fn audio_and_video_are_charged_by_bulk() {
        let text = vec![Message::user("hi")];
        let with_audio =
            vec![Message::user("hi")
                .with_parts(vec![ContentPart::audio("audio/wav", vec![0u8; 4096])])];
        let with_video =
            vec![Message::user("hi")
                .with_parts(vec![ContentPart::video("video/mp4", vec![0u8; 8192])])];
        let base = request_tokens(&text, &[], 0);
        assert_eq!(request_tokens(&with_audio, &[], 0), base + 4);
        assert_eq!(request_tokens(&with_video, &[], 0), base + 8);
    }
}
