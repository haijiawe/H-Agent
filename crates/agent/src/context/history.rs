//! Rebuilding the model's history from the event log.
//!
//! Invariant I1: there is exactly one copy of the truth — the append-only log.
//! Every turn re-reads it and re-projects it through `agent_evolution_session`; the agent
//! never keeps its own history between turns.

use std::collections::BTreeSet;

use agent_evolution_core::codec::base64_encoded_len;
use agent_evolution_llm::{ContentPart, Message, Role, ToolCall};
use agent_evolution_session::projection::{
    Message as ProjectedMessage, MESSAGE_ASSISTANT, MESSAGE_SUMMARY, MESSAGE_TOOL, MESSAGE_USER,
};
use agent_evolution_session::Snapshot;
use serde_json::Value;

/// Caps on the images one request may carry. Zero on either member means that
/// dimension is unbounded; both zero disables offloading entirely.
///
/// `max_image_bytes` counts what the request actually carries, which is base64:
/// every provider dialect inlines images as base64 text, so raw bytes would
/// under-report the payload by a third and a cap chosen to fit a route limit
/// would not fit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImageBudget {
    pub max_images: usize,
    pub max_image_bytes: usize,
}

impl ImageBudget {
    pub fn unlimited() -> Self {
        Self::default()
    }

    pub fn is_unlimited(self) -> bool {
        self.max_images == 0 && self.max_image_bytes == 0
    }
}

/// One image the request builder withheld. The projected record keeps its
/// bytes; this is the fact the loop writes as `image/offload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffloadedImage {
    /// Seq of the user message or tool result that owns the image.
    pub seq: u64,
    /// Index of the image part inside that message's parts list.
    pub part: usize,
    pub media_type: String,
    pub bytes: usize,
    /// Why it was withheld; `image_budget` is the only producer today.
    pub reason: &'static str,
}

/// The history with an image budget applied.
///
/// `already_offloaded` names parts a previous request already withheld, so a
/// second turn does not send them again or write a second row for them. Images
/// are kept newest-first: a request over budget sacrifices the oldest image
/// before the one the operator just attached. Each dropped part is replaced by
/// a text marker, never silently deleted, so the model knows it is missing
/// something and the log still holds the bytes.
pub fn to_llm_messages_with_image_budget(
    snap: &Snapshot,
    system: &str,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    hidden: &dyn Fn(u64) -> bool,
    already_offloaded: &dyn Fn(u64, usize) -> bool,
    budget: ImageBudget,
) -> (Vec<Message>, Vec<OffloadedImage>) {
    let skip = closed_hidden_set(snap, hidden);
    let mut out = Vec::with_capacity(snap.messages.len() + 1);
    if !system.is_empty() {
        out.push(Message::system(system));
    }
    let mut images = Vec::new();
    for m in &snap.messages {
        if skip.contains(&m.seq) {
            continue;
        }
        push_message(&mut out, m, parts_for, already_offloaded, &mut images);
    }
    // The budget runs before the wire repair: repair may insert or drop
    // messages, and the candidate indexes were captured against this exact
    // list. Replacing a part after a shift could hide the wrong message.
    let offloaded = apply_image_budget(&mut out, &images, budget);
    repair_tool_pairs(&mut out);
    (out, offloaded)
}

/// The marker that stands in for an image the request did not carry. It names
/// enough to find the original row, and says explicitly that the log still has
/// it: a model that needs the image again should re-read rather than assume the
/// image was empty or the tool failed.
fn offload_marker(seq: u64, part: usize, media_type: &str, bytes: usize) -> String {
    format!(
        "[image offloaded: seq {seq} part {part} ({media_type}, {bytes} bytes); \
         the session log keeps the original]"
    )
}

struct ImageCandidate {
    message: usize,
    part: usize,
    seq: u64,
    media_type: String,
    bytes: usize,
    /// Length of the base64 text this image becomes on the wire.
    wire_bytes: usize,
}

/// Base64 length of `bytes` bytes, including padding. This is the value a route
/// limit sees, and the one the budget is expressed in. The arithmetic lives
/// with the encoder in `agent_evolution_core::codec` so a limit and the bytes it
/// limits cannot drift.
pub fn base64_wire_bytes(bytes: usize) -> usize {
    base64_encoded_len(bytes)
}

fn apply_image_budget(
    out: &mut [Message],
    images: &[ImageCandidate],
    budget: ImageBudget,
) -> Vec<OffloadedImage> {
    if budget.is_unlimited() || images.is_empty() {
        return Vec::new();
    }
    let mut drop = vec![false; images.len()];
    let mut kept = 0usize;
    let mut bytes = 0usize;
    for (index, image) in images.iter().enumerate().rev() {
        let count_full = budget.max_images > 0 && kept >= budget.max_images;
        let bytes_full = budget.max_image_bytes > 0
            && bytes.saturating_add(image.wire_bytes) > budget.max_image_bytes;
        if count_full || bytes_full {
            drop[index] = true;
        } else {
            kept += 1;
            bytes = bytes.saturating_add(image.wire_bytes);
        }
    }
    let mut offloaded = Vec::new();
    for (index, image) in images.iter().enumerate() {
        if !drop[index] {
            continue;
        }
        if let Some(part) = out
            .get_mut(image.message)
            .and_then(|message| message.parts.get_mut(image.part))
        {
            *part = ContentPart::text(offload_marker(
                image.seq,
                image.part,
                &image.media_type,
                image.bytes,
            ));
        }
        offloaded.push(OffloadedImage {
            seq: image.seq,
            part: image.part,
            media_type: image.media_type.clone(),
            bytes: image.bytes,
            reason: "image_budget",
        });
    }
    offloaded
}

/// Turn the projected snapshot into the model message list, with the (possibly
/// truncated) system prompt leading. Tool calls attached to an assistant
/// message by the projection are carried through verbatim.
pub fn to_llm_messages(snap: &Snapshot, system: &str) -> Vec<Message> {
    to_llm_messages_with_parts(snap, system, &|_| Vec::new())
}

/// The same list, but each user message may carry non-text parts — the images
/// named by its attachments.
///
/// `parts_for` is the seam, not the work: this crate knows which messages exist
/// and in what order, while the bytes live in the caller's blob store. Keeping
/// the lookup out of here is what stops the history builder from needing a data
/// directory. A message whose parts come back empty is encoded exactly as it was
/// before this function existed.
pub fn to_llm_messages_with_parts(
    snap: &Snapshot,
    system: &str,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
) -> Vec<Message> {
    to_llm_messages_hiding(snap, system, parts_for, &|_| false)
}

/// How a compressed block changes the model's view.
///
/// The two modes own the same pairing rule; they differ only in what stands in
/// for the records they take out.
#[derive(Debug, Clone, Copy)]
pub enum SurfaceMode<'a> {
    /// The historic behaviour: the selected records are left out and nothing is
    /// put in their place.
    Hide,
    /// Replace the selected records with one `user` message carrying `summary`.
    ///
    /// An empty or whitespace-only summary means "do not replace": the block is
    /// ignored and every record stays visible. That is the conservative
    /// direction — send the model more rather than a request it cannot use.
    Replace { summary: &'a str },
}

/// The same list, with the seq ranges a compressed block hides left out.
///
/// `hidden` is the seam: the ledger lives with the surface that owns the log, so
/// this crate is told which seqs are behind a summary rather than shown one.
///
/// Hiding is **not** a plain filter, because a tool call and its result are two
/// records that only mean something together. Hiding one and keeping the other
/// produces a request every provider rejects: a tool message with no call, or a
/// call with no result. So the set is closed first — a hidden call takes its
/// result with it, and a hidden result takes its call — and only then applied.
pub fn to_llm_messages_hiding(
    snap: &Snapshot,
    system: &str,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    hidden: &dyn Fn(u64) -> bool,
) -> Vec<Message> {
    to_llm_messages_with_mode(snap, system, parts_for, hidden, SurfaceMode::Hide)
}

/// The same list, with the hidden records **replaced** by one summary message.
///
/// The summary is inserted where the first replaced record sat, so the turn
/// order the model reads is the same as the order it actually happened in. The
/// replaced set is closed over tool-call pairs exactly as [`SurfaceMode::Hide`]
/// does it, so a selected call brings its result and a selected result brings
/// its call: the request never carries half a pair.
pub fn to_llm_messages_replacing(
    snap: &Snapshot,
    system: &str,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    hidden: &dyn Fn(u64) -> bool,
    summary: &str,
) -> Vec<Message> {
    to_llm_messages_with_mode(
        snap,
        system,
        parts_for,
        hidden,
        SurfaceMode::Replace { summary },
    )
}

/// The one implementation both public shims call. `mode` decides whether the
/// closed set is dropped (`Hide`) or stood in for by a summary (`Replace`).
pub fn to_llm_messages_with_mode(
    snap: &Snapshot,
    system: &str,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    hidden: &dyn Fn(u64) -> bool,
    mode: SurfaceMode<'_>,
) -> Vec<Message> {
    let mut skip = closed_hidden_set(snap, hidden);
    let mut summary_message: Option<&str> = None;
    if let SurfaceMode::Replace { summary } = mode {
        if summary.trim().is_empty() || skip.is_empty() {
            // Nothing safe to stand in for: show the originals. A replacement
            // with no summary, or with an empty selection, would otherwise add
            // a message and hide nothing useful.
            skip.clear();
        } else {
            summary_message = Some(summary);
        }
    }
    let insert_at = summary_message.map(|_| insertion_index(snap, &skip));
    let mut out = Vec::with_capacity(snap.messages.len() + 2);
    if !system.is_empty() {
        out.push(Message::system(system));
    }
    for (index, m) in snap.messages.iter().enumerate() {
        if Some(index) == insert_at {
            if let Some(text) = summary_message {
                out.push(Message::user(text));
            }
        }
        if skip.contains(&m.seq) {
            continue;
        }
        push_message(&mut out, m, parts_for, &|_, _| false, &mut Vec::new());
    }
    if let Some(text) = summary_message {
        if insert_at == Some(snap.messages.len()) {
            out.push(Message::user(text));
        }
    }
    repair_tool_pairs(&mut out);
    out
}

/// Text a provider sees for a call whose host died before a result was written.
///
/// This is a **wire** repair, not a log write: the log keeps the open call and
/// the recovery contract keeps it unanswered. But a request that carries a tool
/// call with no matching tool message is rejected by every provider, so the next
/// turn after a crash could not start. The text says what is actually known —
/// the side effect may or may not have happened — rather than inventing success.
const INTERRUPTED_TOOL_RESULT: &str = "interrupted: no tool/result was recorded for this call. The host died before the tool returned, so its side effect may or may not have happened. Inspect the workspace before repeating it. If this call carried an idempotencyKey, reuse the same key when repeating the same effect: the tool will return the recorded result or refuse because the outcome is unknown, instead of running twice.";

/// Close the two directions a provider validates: every assistant tool call gets
/// exactly one tool result, and no tool result names a call that is not there.
///
/// A crash can leave either half in the log. The repair happens only in the
/// model history; nothing is appended to the event log, so a reader still sees
/// the open call and can count it.
fn repair_tool_pairs(out: &mut Vec<Message>) {
    let mut declared: BTreeSet<String> = BTreeSet::new();
    let mut answered: BTreeSet<String> = BTreeSet::new();
    for message in out.iter() {
        for call in &message.tool_calls {
            declared.insert(call.id.clone());
        }
        if let Some(id) = &message.tool_call_id {
            answered.insert(id.clone());
        }
    }
    // A result whose call is gone cannot be sent: providers reject a tool
    // message with no matching call. Dropping it here loses no log byte.
    out.retain(|message| match &message.tool_call_id {
        Some(id) => declared.contains(id),
        None => true,
    });

    let mut repaired = Vec::with_capacity(out.len());
    for message in out.drain(..) {
        let missing: Vec<String> = if message.role == Role::Assistant {
            message
                .tool_calls
                .iter()
                .filter(|call| !answered.contains(&call.id))
                .map(|call| call.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        repaired.push(message);
        for id in missing {
            repaired.push(Message::tool_result(
                id.clone(),
                INTERRUPTED_TOOL_RESULT.to_string(),
            ));
            answered.insert(id);
        }
    }
    *out = repaired;
}

/// Where the summary message goes: the index of the first record it replaces.
/// `skip` is non-empty whenever a summary is being inserted, so a matching
/// index always exists.
fn insertion_index(snap: &Snapshot, skip: &BTreeSet<u64>) -> usize {
    snap.messages
        .iter()
        .position(|m| skip.contains(&m.seq))
        .unwrap_or(snap.messages.len())
}

/// Renders one projected message into the model list.
/// The parts of one message, with images a previous request already offloaded
/// replaced by their marker. Images still in play are recorded as candidates so
/// the budget pass can drop them after the whole request is assembled.
fn parts_with_gate(
    m: &ProjectedMessage,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    already_offloaded: &dyn Fn(u64, usize) -> bool,
    images: &mut Vec<ImageCandidate>,
    message: usize,
) -> Vec<ContentPart> {
    let mut out = Vec::new();
    for (part_index, part) in parts_for(m).into_iter().enumerate() {
        match part {
            ContentPart::Image { media_type, data } => {
                let bytes = data.len();
                if already_offloaded(m.seq, part_index) {
                    out.push(ContentPart::text(offload_marker(
                        m.seq,
                        part_index,
                        &media_type,
                        bytes,
                    )));
                    continue;
                }
                images.push(ImageCandidate {
                    message,
                    part: part_index,
                    seq: m.seq,
                    media_type: media_type.clone(),
                    bytes,
                    wire_bytes: base64_wire_bytes(bytes),
                });
                out.push(ContentPart::Image { media_type, data });
            }
            other => out.push(other),
        }
    }
    out
}

fn push_message(
    out: &mut Vec<Message>,
    m: &ProjectedMessage,
    parts_for: &dyn Fn(&ProjectedMessage) -> Vec<ContentPart>,
    already_offloaded: &dyn Fn(u64, usize) -> bool,
    images: &mut Vec<ImageCandidate>,
) {
    match m.kind.as_str() {
        MESSAGE_USER => {
            let mut msg = Message::user(&m.text);
            let message_index = out.len();
            let parts = parts_with_gate(m, parts_for, already_offloaded, images, message_index);
            if !parts.is_empty() {
                msg = msg.with_parts(parts);
            }
            out.push(msg);
        }
        MESSAGE_ASSISTANT => {
            // A provider failure records an assistant row so the log says what
            // happened, but that row has no text and no calls. Sending it back
            // would make every continuation of a failed turn fail validation
            // before a request is even made ("llm: message N is empty").
            if m.text.is_empty() && m.tool_calls.is_empty() {
                return;
            }
            let mut msg = Message::assistant(&m.text);
            msg.tool_calls = m
                .tool_calls
                .iter()
                .map(|c| ToolCall {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    args: c.args.clone().unwrap_or_else(|| serde_json::json!({})),
                })
                .collect();
            out.push(msg);
        }
        MESSAGE_TOOL => {
            // A tool result is data from outside the operator's trust boundary.
            // The live loop wraps it before it reaches the model; rebuild the
            // same wrapper here from the marker the loop recorded, so a cold
            // restart cannot quietly drop the boundary.
            let text = match m.meta.as_ref().and_then(|meta| meta.get("untrusted")) {
                Some(Value::Bool(true)) => crate::untrusted::wrap(&m.name, m.text.clone()),
                _ => m.text.clone(),
            };
            let mut msg = Message::tool_result(&m.call_id, &text);
            // A tool that fetched bytes had to leave them out of its text
            // (a tool message is text-only), so its parts come back the
            // same way a user message's do: through the caller's store.
            let message_index = out.len();
            let parts = parts_with_gate(m, parts_for, already_offloaded, images, message_index);
            if !parts.is_empty() {
                msg = msg.with_parts(parts);
            }
            out.push(msg);
        }
        MESSAGE_SUMMARY => out.push(Message::system(&m.text)),
        _ => {} // errors and unknown kinds never reach the model
    }
}

/// The seqs to leave out, closed over tool-call pairs.
///
/// Two passes are enough: the first collects the records a block names, and the
/// second pulls in the partner of any tool call or result that is already out.
/// A third would find nothing new — a partner's partner is the record itself.
fn closed_hidden_set(snap: &Snapshot, hidden: &dyn Fn(u64) -> bool) -> BTreeSet<u64> {
    let mut seqs: BTreeSet<u64> = BTreeSet::new();
    let mut call_ids: BTreeSet<String> = BTreeSet::new();
    for m in &snap.messages {
        if !hidden(m.seq) {
            continue;
        }
        seqs.insert(m.seq);
        if m.kind == MESSAGE_ASSISTANT {
            for call in &m.tool_calls {
                call_ids.insert(call.id.clone());
            }
        }
        if m.kind == MESSAGE_TOOL && !m.call_id.is_empty() {
            call_ids.insert(m.call_id.clone());
        }
    }
    if call_ids.is_empty() {
        return seqs;
    }
    for m in &snap.messages {
        let partner = match m.kind.as_str() {
            MESSAGE_TOOL => call_ids.contains(&m.call_id),
            MESSAGE_ASSISTANT => m.tool_calls.iter().any(|call| call_ids.contains(&call.id)),
            _ => false,
        };
        if partner {
            seqs.insert(m.seq);
        }
    }
    seqs
}

/// The number of the next turn: one more than the last recorded turn, or 1.
pub fn next_turn(snap: &Snapshot) -> u32 {
    snap.turns.last().map(|t| t.number + 1).unwrap_or(1)
}

/// The number of the newest turn that has no end record, if any. This is how a
/// turn already opened by the HTTP layer (PromptRecorded) is adopted.
pub fn open_turn(snap: &Snapshot) -> u32 {
    match snap.turns.last() {
        Some(t) if t.end_seq == 0 => t.number,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_message(bytes: usize) -> Message {
        Message::user("see").with_parts(vec![ContentPart::image("image/png", vec![0u8; bytes])])
    }

    fn candidate(message: usize, seq: u64, bytes: usize) -> ImageCandidate {
        ImageCandidate {
            message,
            part: 0,
            seq,
            media_type: "image/png".to_owned(),
            bytes,
            wire_bytes: base64_wire_bytes(bytes),
        }
    }

    #[test]
    fn an_old_image_is_replaced_by_a_marker_when_the_count_is_full() {
        let mut messages = vec![image_message(4), image_message(4)];
        let images = vec![candidate(0, 10, 4), candidate(1, 11, 4)];
        let dropped = apply_image_budget(
            &mut messages,
            &images,
            ImageBudget {
                max_images: 1,
                max_image_bytes: 0,
            },
        );
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].seq, 10);
        assert!(matches!(messages[0].parts[0], ContentPart::Text(_)));
        assert!(matches!(messages[1].parts[0], ContentPart::Image { .. }));
        let ContentPart::Text(marker) = &messages[0].parts[0] else {
            panic!("no marker");
        };
        assert!(marker.contains("seq 10"));
    }

    #[test]
    fn a_bytes_cap_counts_base64_not_raw_bytes() {
        // Two 3-byte images: 4 base64 bytes each, so a 4-byte cap keeps one.
        let mut messages = vec![image_message(3), image_message(3)];
        let images = vec![candidate(0, 10, 3), candidate(1, 11, 3)];
        let dropped = apply_image_budget(
            &mut messages,
            &images,
            ImageBudget {
                max_images: 0,
                max_image_bytes: 4,
            },
        );
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].seq, 10);
        assert_eq!(dropped[0].bytes, 3);
        assert!(matches!(messages[1].parts[0], ContentPart::Image { .. }));

        // A raw-bytes cap of 3 would have kept an image that costs 4 on the
        // wire; the budget must refuse it instead of letting the request grow
        // by a third past what was configured.
        let mut messages = vec![image_message(3)];
        let images = vec![candidate(0, 10, 3)];
        let dropped = apply_image_budget(
            &mut messages,
            &images,
            ImageBudget {
                max_images: 0,
                max_image_bytes: 3,
            },
        );
        assert_eq!(dropped.len(), 1);
        assert!(matches!(messages[0].parts[0], ContentPart::Text(_)));
    }

    #[test]
    fn an_unlimited_budget_touches_nothing() {
        let mut messages = vec![image_message(3)];
        let images = vec![candidate(0, 10, 3)];
        let dropped = apply_image_budget(&mut messages, &images, ImageBudget::unlimited());
        assert!(dropped.is_empty());
        assert!(matches!(messages[0].parts[0], ContentPart::Image { .. }));
    }
}
