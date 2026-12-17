//! The one place that turns event-log facts into the reader-visible view.
//!
//! The server, the SQLite index, and the projection each used to answer the
//! same questions (title, status, timestamps) with their own copy of the
//! rules. A divergence there is silent: every reader still returns a
//! plausible answer, just not the same one. These helpers are the shared
//! answer so a rule can only be changed once.

use crate::projection::is_abort_reason;
use crate::Snapshot;

/// The contract's title budget (`docs/contracts/api.md` §4.2): 60 Unicode
/// characters, never bytes, so a CJK character counts as one.
pub const TITLE_CHARS: usize = 60;

/// `idle`, `running`, `awaiting_approval`, `ended`, `aborted` — the strings
/// the API and the store row both carry. They match
/// `h_agent_protocol::status`, but this crate is below the protocol crate and
/// must not depend on it.
pub const STATUS_IDLE: &str = "idle";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_AWAITING_APPROVAL: &str = "awaiting_approval";
pub const STATUS_ENDED: &str = "ended";
pub const STATUS_ABORTED: &str = "aborted";

/// Fold a user message into the title the API exposes.
///
/// Runs of whitespace (including newlines) collapse to one space and the ends
/// are trimmed. A message with nothing left returns `None`: it must not claim
/// a name, or the session would be stuck with an empty label forever. More
/// than [`TITLE_CHARS`] characters are cut on a character boundary and one
/// `…` is appended.
pub fn title_from_text(text: &str) -> Option<String> {
    let normalized = text.split_whitespace().collect::<Vec<&str>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(TITLE_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{head}…"))
    } else {
        Some(head)
    }
}

/// Resolve the reader-visible title from the two recorded titles and a fallback
/// derived from the first message: human rename, then model title, then the
/// first thing the user said. All branches use the same clipping rule.
pub fn resolve_title(renamed_to: &str, titled: &str, fallback: Option<&str>) -> String {
    if !renamed_to.trim().is_empty() {
        title_from_text(renamed_to).unwrap_or_default()
    } else if !titled.trim().is_empty() {
        title_from_text(titled).unwrap_or_default()
    } else {
        fallback
            .and_then(title_from_text)
            .unwrap_or_default()
    }
}

/// The status precedence every reader must use.
///
/// `ended` outranks everything: a session that has ended cannot be running,
/// even if a stale approval row was never answered. An abort-like reason
/// turns `ended` into `aborted`. Before that, an unanswered approval makes the
/// session wait for a person; only then does an open turn mean running.
pub fn status(
    ended: bool,
    end_reason: &str,
    has_pending_approval: bool,
    turn_open: bool,
) -> &'static str {
    if ended {
        if is_abort_reason(end_reason) {
            STATUS_ABORTED
        } else {
            STATUS_ENDED
        }
    } else if has_pending_approval {
        STATUS_AWAITING_APPROVAL
    } else if turn_open {
        STATUS_RUNNING
    } else {
        STATUS_IDLE
    }
}

/// The summary fields shared by the HTTP list, the session detail, and the
/// SQLite index. `title` is already folded; an absent title is the empty
/// string because the crate's wire types omit it rather than invent one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub status: String,
    pub last_seq: u64,
    pub turns: u32,
    pub workspace: String,
    pub model: String,
    pub archived: bool,
}

impl SessionView {
    /// Build the view from an already-folded projection. Callers that need
    /// `archived` (the server keeps it because the projection does not) pass
    /// it in; everything else is derived here.
    pub fn from_snapshot(
        snapshot: &Snapshot,
        created_at: i64,
        updated_at: i64,
        archived: bool,
    ) -> SessionView {
        // Precedence, in one place: a human rename, then the title the model
        // proposed, then the first thing the user actually said. A title is a
        // label, and a label someone typed outranks one that was guessed.
        let first_message = snapshot
            .messages
            .iter()
            .filter(|message| message.kind == "user")
            .find_map(|message| title_from_text(&message.text));
        let title = resolve_title(
            &snapshot.renamed_to,
            &snapshot.titled,
            first_message.as_deref(),
        );
        let turns = if snapshot.counters.turns == 0 {
            u32::try_from(snapshot.turns.len()).unwrap_or(u32::MAX)
        } else {
            u32::try_from(snapshot.counters.turns).unwrap_or(u32::MAX)
        };
        SessionView {
            id: snapshot.session_id.clone(),
            title,
            created_at,
            updated_at,
            status: status(
                snapshot.ended,
                &snapshot.end_reason,
                !snapshot.pending_approvals.is_empty(),
                snapshot
                    .turns
                    .iter()
                    .any(|turn| turn.status == crate::projection::TURN_RUNNING),
            )
            .to_owned(),
            last_seq: snapshot.last_seq,
            turns,
            workspace: snapshot.cwd.clone(),
            model: snapshot.model.clone(),
            archived,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_collapses_whitespace_and_clips_at_sixty_characters() {
        assert_eq!(title_from_text("  a \n\t b  "), Some("a b".into()));
        assert_eq!(title_from_text(" \n\t "), None);
        let long = "界".repeat(100);
        let title = title_from_text(&long).expect("title");
        assert_eq!(title.chars().count(), TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
        assert_eq!(title.chars().filter(|c| *c == '界').count(), TITLE_CHARS);
    }

    #[test]
    fn status_precedence_is_the_same_for_every_reader() {
        assert_eq!(status(true, "abort", true, true), STATUS_ABORTED);
        assert_eq!(status(true, "done", true, true), STATUS_ENDED);
        assert_eq!(status(false, "", true, true), STATUS_AWAITING_APPROVAL);
        assert_eq!(status(false, "", false, true), STATUS_RUNNING);
        assert_eq!(status(false, "", false, false), STATUS_IDLE);
    }

    #[test]
    fn a_blank_first_message_does_not_claim_the_title() {
        let mut snapshot = Snapshot::default();
        snapshot.messages.push(crate::projection::Message {
            kind: "user".into(),
            text: "  \n\t ".into(),
            ..Default::default()
        });
        snapshot.messages.push(crate::projection::Message {
            kind: "user".into(),
            text: "second message".into(),
            ..Default::default()
        });
        let view = SessionView::from_snapshot(&snapshot, 1, 2, false);
        assert_eq!(view.title, "second message");
    }
}
