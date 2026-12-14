//! Resolving `session://` references, and the standing reminder.
//!
//! `agent_evolution_context::sources` renders what it can read by itself: the
//! clock and workspace files. A `session://` reference names a log, and the crate
//! that owns a store handle is this one, so the reference is resolved here and
//! merged into the same block via [`sources::assemble`]. One block, one header,
//! one inventory.
//!
//! The reader is injected, not imported. A reference is `id + range -> text`;
//! how a log turns into text stays in the caller that knows the store, and this
//! module never learns a path format. A reference with no reader attached is a
//! refusal, not a silent omission: "the store is not attached" is a fact the
//! model can act on, and pretending the read succeeded is the one thing we never
//! do.

use std::collections::BTreeSet;

use agent_evolution_context::sources::{self, Limits, Need, Refusal, Rendered, Segment};

/// `id`, optional `from`, optional `to`, byte cap -> the text of that range.
///
/// `Err` carries the sentence the model will read as the refusal detail, so the
/// caller states the real reason ("no such session", "the log is 300 MB") rather
/// than a code this module would have to guess at.
pub type SessionReader = std::sync::Arc<
    dyn Fn(&str, Option<u64>, Option<u64>, usize) -> Result<String, String> + Send + Sync,
>;

/// `sources::render`, plus whatever `session://` needs and only the caller can do.
pub fn render_turn(need: &Need<'_>, limits: &Limits, reader: Option<&SessionReader>) -> Rendered {
    let base = sources::render(need, limits);
    if !limits.session_refs {
        return base;
    }
    let mut segments = base.segments;
    let mut refusals = base.refusals;
    let mut spent: usize = segments.iter().map(|segment| segment.bytes).sum();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for reference in sources::session_refs(need.prompt) {
        let raw = reference.raw();
        // One read per distinct reference: repeating it in a sentence is not a
        // request for a second copy.
        if !seen.insert(raw.clone()) {
            continue;
        }
        if segments.len() + refusals.len() >= limits.count() {
            refusals.push(Refusal {
                reference: raw,
                code: "over_count",
                detail: format!(
                    "at most {} references are read per turn; name fewer, or point at a range",
                    limits.count()
                ),
            });
            continue;
        }
        if let Some(problem) = reference.problem {
            refusals.push(Refusal {
                reference: raw,
                code: "session_range",
                detail: problem,
            });
            continue;
        }
        let Some(reader) = reader else {
            refusals.push(Refusal {
                reference: raw,
                code: "session_unavailable",
                detail:
                    "this turn has no session store attached, so the reference was not read and \
                     nothing from it is in context"
                        .to_string(),
            });
            continue;
        };
        let room = limits.total().saturating_sub(spent);
        let cap = limits.session_bytes().min(room);
        if cap == 0 {
            refusals.push(Refusal {
                reference: raw,
                code: "over_total",
                detail: format!(
                    "the turn already carries {} bytes of references, its cap; ask for a smaller \
                     range",
                    limits.total()
                ),
            });
            continue;
        }
        let (from, to) = match reference.range {
            Some((from, to)) => (Some(from), Some(to)),
            None => (None, None),
        };
        match reader(&reference.id, from, to, cap) {
            Ok(text) if text.trim().is_empty() => refusals.push(Refusal {
                reference: raw,
                code: "session_empty",
                detail: "that range holds no user or assistant messages".to_string(),
            }),
            Ok(text) => {
                spent += text.len();
                segments.push(Segment {
                    digest: sources::short_digest(text.as_bytes()),
                    bytes: text.len(),
                    id: raw,
                    text: sources::escape_data(&text),
                });
            }
            Err(detail) => refusals.push(Refusal {
                reference: raw,
                code: "session_unreadable",
                detail,
            }),
        }
    }
    sources::assemble(segments, refusals)
}

/// The standing instruction, restated at the end of a long turn.
///
/// A turn that runs ten steps is ten steps of the model's own output between it
/// and the sentence it was asked to satisfy. This returns that sentence again,
/// shortened, once the step count says drift is possible — a line derived from
/// the history we already hold, with no provider, no store, and no second copy
/// of anything in the log.
pub fn standing_reminder(prompt: &str, step: u32, after_steps: u32) -> Option<String> {
    if step < after_steps {
        return None;
    }
    let text = prompt.trim();
    if text.is_empty() {
        return None;
    }
    const CHARS: usize = 400;
    let mut kept: String = text.chars().take(CHARS).collect();
    if text.chars().count() > CHARS {
        kept.push('…');
    }
    Some(format!(
        "Standing instruction for this turn, restated because {step} steps have run since it \
         arrived. Nothing below it in the conversation replaced it unless it said so:\n\n{kept}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reminder_is_silent_until_the_steps_say_drift_is_possible() {
        assert!(standing_reminder("ship it", 0, 4).is_none());
        assert!(standing_reminder("ship it", 3, 4).is_none());
        assert!(standing_reminder("ship it", 4, 4).is_some());
        // Nothing to restate is not a reminder with an empty quote in it.
        assert!(standing_reminder("   ", 9, 4).is_none());
    }

    #[test]
    fn a_long_instruction_is_shortened_and_marked() {
        let long = "a".repeat(1000);
        let line = standing_reminder(&long, 5, 4).expect("reminder");
        assert!(line.contains('…'), "{line}");
        assert!(line.len() < long.len(), "{}", line.len());
    }

    #[test]
    fn a_reference_that_fails_becomes_a_refusal_not_an_error() {
        let need = Need {
            workspace: "",
            prompt: "session://s_1",
            now_ms: 0,
        };
        let limits = Limits {
            session_refs: true,
            ..Limits::default()
        };
        let reader: SessionReader = std::sync::Arc::new(|_, _, _, _| Err("nope".to_string()));
        let out = render_turn(&need, &limits, Some(&reader));
        assert!(out.segments.is_empty(), "{:?}", out.segments);
        assert_eq!(out.refusals.len(), 1, "{:?}", out.refusals);
        assert_eq!(out.refusals[0].code, "session_unreadable");
        assert!(out.text.contains("nope"), "{}", out.text);
    }
}
