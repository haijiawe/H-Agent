//! History as the loop needs it: the fold, the image budget, compaction, pruning.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use agent_evolution_core::{Event, EventType, Result};
use agent_evolution_llm::Message;
use agent_evolution_session::Snapshot;
use serde_json::{json, Map, Value};

use crate::history::{to_llm_messages_with_image_budget, ImageBudget, OffloadedImage};

use super::*;

impl Agent {
    pub(super) fn build_history(
        &self,
        snapshot: &Snapshot,
        system: &str,
        turn: u32,
        record_offloads: bool,
    ) -> Result<Vec<Message>> {
        // Attachments arrive as bodies in the caller's blob store, so the loop
        // only asks for the parts it was told it can supply. With no hook this
        // is byte for byte the text-only history it has always built.
        let hidden = self.opt.hidden.clone();
        let hide = move |seq: u64| hidden.as_ref().map(|hook| hook(seq)).unwrap_or(false);
        let already = self.image_offload_set()?;
        let budget = ImageBudget {
            max_images: self.opt.context.max_images,
            max_image_bytes: self.opt.context.max_image_bytes,
        };
        let gate = |seq: u64, part: usize| already.contains(&(seq, part));
        let (history, dropped) = match &self.opt.attachments {
            Some(hook) => to_llm_messages_with_image_budget(
                snapshot,
                system,
                hook.as_ref(),
                &hide,
                &gate,
                budget,
            ),
            None => to_llm_messages_with_image_budget(
                snapshot,
                system,
                &|_| Vec::new(),
                &hide,
                &gate,
                budget,
            ),
        };
        if record_offloads {
            self.record_image_offloads(turn, &dropped)?;
        }
        Ok(history)
    }

    /// Read the offload rows once, then remember them. A restart has to see
    /// rows written by an earlier process, or it would send an image the previous
    /// request already decided not to carry.
    pub(super) fn image_offload_set(&self) -> Result<BTreeSet<(u64, usize)>> {
        let mut guard = self
            .image_offloads
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let mut set = BTreeSet::new();
            for event in self.opt.log.read_all()? {
                if event.typ != EventType::IMAGE_OFFLOAD.as_str() {
                    continue;
                }
                let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
                    continue;
                };
                let Some(seq) = payload.get("seq").and_then(Value::as_u64) else {
                    continue;
                };
                let Some(part) = payload.get("part").and_then(Value::as_u64) else {
                    continue;
                };
                set.insert((seq, part as usize));
            }
            *guard = Some(set);
        }
        Ok(guard.clone().unwrap_or_default())
    }

    pub(super) fn record_image_offloads(
        &self,
        turn: u32,
        dropped: &[OffloadedImage],
    ) -> Result<()> {
        if dropped.is_empty() {
            return Ok(());
        }
        let mut guard = self
            .image_offloads
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for image in dropped {
            self.emit(
                turn,
                0,
                (
                    EventType::IMAGE_OFFLOAD,
                    json!({
                        "seq": image.seq,
                        "part": image.part,
                        "mediaType": image.media_type,
                        "bytes": image.bytes,
                        "reason": image.reason,
                    }),
                ),
            )?;
            if let Some(set) = guard.as_mut() {
                set.insert((image.seq, image.part));
            }
        }
        Ok(())
    }

    pub(super) fn compact_if_needed(
        &self,
        history: &mut Vec<Message>,
        pruned: &mut Pruned,
        system: &str,
    ) -> Result<()> {
        // Two thresholds can request the same operation. Bytes remain the
        // fallback for every caller that has not stated a window; tokens are
        // the honest choice when the operator has, because tool schemas and
        // CJK text do not scale with bytes the way ASCII prose does.
        let over_tokens = self.opt.context.compact_at_tokens > 0 && {
            let tools = self
                .opt
                .tools
                .as_ref()
                .map(|runner| runner.specs())
                .unwrap_or_default();
            crate::budget::request_tokens(history, &tools, self.opt.context.image_tokens)
                > self.opt.context.compact_at_tokens
        };
        if !(self.opt.compact_after_bytes > 0
            && request_bytes(history) > self.opt.compact_after_bytes)
            && !over_tokens
        {
            return Ok(());
        }
        // Nothing was replaceable (the tail is all there is) or the summarizer
        // said so on the log. The turn proceeds: compaction is best effort.
        if !self.compact_now()? {
            return Ok(());
        }
        self.rebuild_history_after_compaction(history, pruned, system)
    }

    /// Rebuild the in-memory request history after `compact_now` wrote a
    /// summary. The log is the source: the projection now starts at the
    /// summary, so the next builder and every hook see the same shortened
    /// history a restart would.
    pub(super) fn rebuild_history_after_compaction(
        &self,
        history: &mut Vec<Message>,
        pruned: &mut Pruned,
        system: &str,
    ) -> Result<()> {
        let mut fresh = self.snapshot()?;
        // A summary replaces the older half, so the prune pass runs again on
        // what is left: the counts reported from here on describe the history
        // this request actually carries.
        *pruned = self.prune_snapshot(&mut fresh)?;
        *history =
            self.build_history(&fresh, system, self.cur_turn.load(Ordering::Relaxed), false)?;
        Ok(())
    }

    // ---- setup ------------------------------------------------------------

    /// Compact the log's older turns once, writing the same three records the
    /// manual path writes: `compaction/start`, then either
    /// `compaction/summary` or `compaction/summary-error`, then
    /// `compaction/end`.
    ///
    /// The transaction is opened before anyone is asked for text, so a process
    /// that dies here leaves an orphan a reader can see (the session crate's
    /// `open_compaction` reports exactly that) instead of a silent half-write.
    ///
    /// Returns whether a summary actually replaced a range. `Ok(false)` is not
    /// an error: a log whose only remaining records are the recent tail has
    /// nothing to compact, and a summarizer that failed has already said so on
    /// the log.
    pub(super) fn compact_now(&self) -> Result<bool> {
        // Planning is a streaming fold: the selector needs turn spans and
        // call/result pairs, not payloads. This is the one reader that cannot
        // avoid touching the whole log, but it no longer has to keep it alive.
        let mut planner = agent_evolution_session::CompactionPlanner::new(0);
        self.opt.log.read_after(0, &mut |event| {
            planner.push(event)?;
            Ok(())
        })?;
        let plan = planner.finish();
        if plan.is_empty() {
            return Ok(false);
        }
        // Exactly the events the plan covers, in log order: the summary replaces
        // that range and nothing else, so handing it the whole log would
        // describe events the record does not claim. A second pass clones only
        // this range; the first pass kept no events alive.
        let mut covered: Vec<Event> = Vec::new();
        self.opt.log.read_after(0, &mut |event| {
            if event.seq >= plan.from && event.seq <= plan.to {
                covered.push(event.clone());
            }
            Ok(())
        })?;
        self.emit(
            0,
            0,
            (
                EventType::COMPACTION_START,
                json!({"from": plan.from, "to": plan.to}),
            ),
        )?;
        // No fallback text: a summary that is not the model's words would become
        // the permanent record of what those events said.
        let summarizer = crate::summarizer::ProviderSummarizer::new(
            Some(Arc::clone(&self.opt.provider)),
            self.opt.model.clone(),
        );
        let text = match summarizer.summarize(&covered) {
            Ok(text) if !text.trim().is_empty() => text,
            Ok(_) => {
                let mut payload =
                    json!({"reason": "empty", "message": "the summarizer returned no text"});
                if let Some(meta) = summarizer.metadata_json() {
                    payload["meta"] = meta;
                }
                self.emit(0, 0, (EventType::COMPACTION_SUMMARY_ERROR, payload))?;
                self.emit(
                    0,
                    0,
                    (
                        EventType::COMPACTION_END,
                        json!({"ok": false, "reason": "empty"}),
                    ),
                )?;
                return Ok(false);
            }
            Err(err) => {
                let mut payload = json!({"reason": "error", "message": err.message()});
                if let Some(meta) = summarizer.metadata_json() {
                    payload["meta"] = meta;
                }
                self.emit(0, 0, (EventType::COMPACTION_SUMMARY_ERROR, payload))?;
                self.emit(
                    0,
                    0,
                    (
                        EventType::COMPACTION_END,
                        json!({"ok": false, "reason": "error"}),
                    ),
                )?;
                return Ok(false);
            }
        };
        let mut payload = Map::new();
        payload.insert("summary".into(), json!(text));
        payload.insert("replaces".into(), json!({"from": plan.from, "to": plan.to}));
        if let Some(meta) = summarizer.metadata_json() {
            payload.insert("meta".into(), meta);
        }
        self.emit(
            0,
            0,
            (EventType::COMPACTION_SUMMARY, Value::Object(payload)),
        )?;
        self.emit(0, 0, (EventType::COMPACTION_END, json!({"ok": true})))?;
        Ok(true)
    }

    /// Shorten this snapshot's old tool results in place, and say what happened.
    ///
    /// Nothing is touched unless a prune is configured. A configured prune on a
    /// line whose cache policy forbids history rewrites comes back `blocked`
    /// instead of acting: there the trim saves context bytes but makes the
    /// provider rebuild the whole cached prefix at full price, which costs more
    /// than it saves (ADR-0009 §3). Saying "blocked" is the point — an operator
    /// who turned the knob deserves to know the line refused it.
    pub(super) fn prune_snapshot(&self, snap: &mut Snapshot) -> Result<Pruned> {
        let Some(opts) = self.opt.prune else {
            return Ok(Pruned::default());
        };
        if !self.opt.cache.allows_history_rewrite {
            return Ok(Pruned {
                blocked: true,
                ..Pruned::default()
            });
        }
        let outputs: Vec<agent_evolution_context::ToolOutput> = snap
            .messages
            .iter()
            .filter(|m| {
                m.kind == agent_evolution_session::projection::MESSAGE_TOOL && !m.call_id.is_empty()
            })
            .map(|m| agent_evolution_context::ToolOutput {
                seq: m.seq,
                call_id: m.call_id.clone(),
                output: m.text.clone(),
            })
            .collect();
        // A result whose call is not on the log is an orphan; the context crate
        // refuses to trim those, and the set is built the same way the history
        // builder builds it so the two cannot drift.
        let mut paired: BTreeSet<String> = BTreeSet::new();
        for m in &snap.messages {
            if m.kind == agent_evolution_session::projection::MESSAGE_ASSISTANT {
                for call in &m.tool_calls {
                    paired.insert(call.id.clone());
                }
            }
        }
        let trims = agent_evolution_context::prune_tool_outputs(
            &outputs,
            &paired,
            opts.keep_recent,
            opts.max_output_bytes,
        );
        let mut bytes_saved = 0usize;
        let mut records = Vec::new();
        for trim in &trims {
            if let Some(m) = snap.messages.iter_mut().find(|m| m.seq == trim.seq) {
                // The marker itself costs bytes, so a short result can come back
                // bigger than it went in. A trim that does not save is not a
                // trim; leave the record alone and do not count it.
                let saved = m.text.len().saturating_sub(trim.output.len());
                if saved == 0 {
                    continue;
                }
                let bytes_before = m.text.len();
                let bytes_after = trim.output.len();
                let call_id = m.call_id.clone();
                m.text = trim.output.clone();
                bytes_saved += saved;
                records.push(PruneRecord {
                    seq: trim.seq,
                    call_id,
                    output: trim.output.clone(),
                    bytes_before,
                    bytes_after,
                });
            }
        }
        if records.is_empty() {
            return Ok(Pruned::default());
        }
        // The replacements are a surface operation, not an edit of the tool
        // result: append one row that points at their seqs, then the next
        // replay sends the model the same shortened history this request used.
        let items: Vec<Value> = records
            .iter()
            .map(|record| {
                json!({
                    "seq": record.seq,
                    "callId": record.call_id,
                    "output": record.output,
                    "bytesBefore": record.bytes_before,
                    "bytesAfter": record.bytes_after,
                })
            })
            .collect();
        self.emit(
            0,
            0,
            (
                EventType::COMPACTION_PRUNE,
                json!({"items": items, "bytesSaved": bytes_saved}),
            ),
        )?;
        Ok(Pruned {
            results: records.len(),
            bytes_saved,
            blocked: false,
        })
    }
}
