//! Compact, lossless timing record for one model stream attempt.
//!
//! The full chunk list is what the model actually sent; this module packs
//! consecutive text/reasoning/tool-call deltas into runs with `time0` and `dt`
//! so a replay can reconstruct every fragment boundary without storing one
//! JSON object per token. Raw chunks cover usage and the finish reason, which
//! have no run form.

use agent_evolution_llm::{ToolCallDelta, Usage};
use serde::Serialize;

/// One record embedded in `assistant/message.stream` or
/// `assistant/attempt.stream`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum StreamRecord {
    /// Consecutive text deltas. `time0` is the first fragment's timestamp;
    /// `dt[i]` is the gap from fragment `i` to fragment `i + 1`.
    #[serde(rename = "text-chunks", rename_all = "camelCase")]
    TextChunks {
        time0: i64,
        index: u32,
        dt: Vec<i64>,
        texts: Vec<String>,
        #[serde(skip)]
        last_time: i64,
    },
    /// Consecutive reasoning deltas, same time shape as [`Self::TextChunks`].
    #[serde(rename = "reasoning-chunks", rename_all = "camelCase")]
    ReasoningChunks {
        time0: i64,
        index: u32,
        dt: Vec<i64>,
        texts: Vec<String>,
        #[serde(skip)]
        last_time: i64,
    },
    /// Consecutive argument fragments for one tool call.
    #[serde(rename = "tool-call-chunks", rename_all = "camelCase")]
    ToolCallChunks {
        time0: i64,
        index: u32,
        dt: Vec<i64>,
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        args: Vec<String>,
        #[serde(skip)]
        last_time: i64,
    },
    /// A tool-call fragment that cannot be packed: an empty id or name.
    #[serde(rename = "tool-call-delta", rename_all = "camelCase")]
    ToolCallRaw {
        time: i64,
        index: u32,
        id: String,
        name: String,
        arguments_delta: String,
    },
    /// A usage report the provider sent mid-stream.
    #[serde(rename = "usage", rename_all = "camelCase")]
    UsageRaw { time: i64, usage: Usage },
    /// The provider's finish reason.
    #[serde(rename = "finish", rename_all = "camelCase")]
    FinishRaw { time: i64, stop_reason: String },
}

/// Accumulates one attempt. Calling `into_records` closes it; a failed attempt
/// keeps every fragment it saw before the failure.
#[derive(Debug, Default)]
pub struct StreamRecorder {
    records: Vec<StreamRecord>,
}

impl StreamRecorder {
    pub fn text(&mut self, time: i64, text: &str) {
        self.push_text(time, text, false);
    }

    pub fn reasoning(&mut self, time: i64, reasoning: &str) {
        self.push_text(time, reasoning, true);
    }

    fn push_text(&mut self, time: i64, fragment: &str, reasoning: bool) {
        if let Some(record) = self.records.last_mut() {
            let packed = match record {
                StreamRecord::TextChunks {
                    dt,
                    texts,
                    last_time,
                    ..
                } if !reasoning => Some((dt, texts, last_time)),
                StreamRecord::ReasoningChunks {
                    dt,
                    texts,
                    last_time,
                    ..
                } if reasoning => Some((dt, texts, last_time)),
                _ => None,
            };
            if let Some((dt, texts, last_time)) = packed {
                dt.push(time - *last_time);
                texts.push(fragment.to_string());
                *last_time = time;
                return;
            }
        }
        if reasoning {
            self.records.push(StreamRecord::ReasoningChunks {
                time0: time,
                index: 0,
                dt: Vec::new(),
                texts: vec![fragment.to_string()],
                last_time: time,
            });
        } else {
            self.records.push(StreamRecord::TextChunks {
                time0: time,
                index: 0,
                dt: Vec::new(),
                texts: vec![fragment.to_string()],
                last_time: time,
            });
        }
    }

    pub fn tool_call(&mut self, time: i64, delta: &ToolCallDelta) {
        if delta.id.is_empty() || delta.name.is_empty() {
            self.records.push(StreamRecord::ToolCallRaw {
                time,
                index: delta.index as u32,
                id: delta.id.clone(),
                name: delta.name.clone(),
                arguments_delta: delta.args_fragment.clone(),
            });
            return;
        }
        if let Some(StreamRecord::ToolCallChunks {
            dt,
            args,
            last_time,
            index,
            id,
            name,
            ..
        }) = self.records.last_mut()
        {
            if *index == delta.index as u32
                && *id == delta.id
                && name.as_deref() == Some(delta.name.as_str())
            {
                dt.push(time - *last_time);
                args.push(delta.args_fragment.clone());
                *last_time = time;
                return;
            }
        }
        self.records.push(StreamRecord::ToolCallChunks {
            time0: time,
            index: delta.index as u32,
            dt: Vec::new(),
            id: delta.id.clone(),
            name: Some(delta.name.clone()),
            args: vec![delta.args_fragment.clone()],
            last_time: time,
        });
    }

    pub fn usage(&mut self, time: i64, usage: Usage) {
        self.records.push(StreamRecord::UsageRaw { time, usage });
    }

    pub fn finish(&mut self, time: i64, stop_reason: &str) {
        self.records.push(StreamRecord::FinishRaw {
            time,
            stop_reason: stop_reason.to_string(),
        });
    }

    pub fn into_records(self) -> Vec<StreamRecord> {
        self.records
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(index: usize, id: &str, name: &str, fragment: &str) -> ToolCallDelta {
        ToolCallDelta {
            index,
            id: id.into(),
            name: name.into(),
            args_fragment: fragment.into(),
        }
    }

    #[test]
    fn consecutive_text_deltas_become_one_timed_run() {
        let mut recorder = StreamRecorder::default();
        recorder.text(10, "a");
        recorder.text(13, "b");
        recorder.text(20, "c");
        let records = recorder.into_records();
        assert_eq!(
            records,
            vec![StreamRecord::TextChunks {
                time0: 10,
                index: 0,
                dt: vec![3, 7],
                texts: vec!["a".into(), "b".into(), "c".into()],
                last_time: 20,
            }]
        );
    }

    #[test]
    fn a_reasoning_fragment_breaks_a_text_run() {
        let mut recorder = StreamRecorder::default();
        recorder.text(10, "a");
        recorder.reasoning(11, "think");
        recorder.text(12, "b");
        let records = recorder.into_records();
        assert_eq!(records.len(), 3);
        assert!(matches!(records[0], StreamRecord::TextChunks { .. }));
        assert!(matches!(records[1], StreamRecord::ReasoningChunks { .. }));
        assert!(matches!(records[2], StreamRecord::TextChunks { .. }));
    }

    #[test]
    fn tool_call_fragments_pack_and_a_new_id_starts_a_new_run() {
        let mut recorder = StreamRecorder::default();
        recorder.tool_call(10, &delta(0, "call_1", "read", "{\"p"));
        recorder.tool_call(15, &delta(0, "call_1", "read", "\":1}"));
        recorder.tool_call(20, &delta(1, "call_2", "write", "{}"));
        let records = recorder.into_records();
        assert_eq!(records.len(), 2);
        match &records[0] {
            StreamRecord::ToolCallChunks { dt, args, .. } => {
                assert_eq!(dt, &[5]);
                assert_eq!(args, &["{\"p".to_string(), "\":1}".to_string()]);
            }
            _ => panic!("first record should be a run"),
        }
    }

    #[test]
    fn an_empty_id_is_a_raw_chunk_not_a_run() {
        let mut recorder = StreamRecorder::default();
        recorder.tool_call(10, &delta(0, "", "read", "{}"));
        assert!(matches!(
            recorder.into_records().as_slice(),
            [StreamRecord::ToolCallRaw { .. }]
        ));
    }

    #[test]
    fn usage_and_finish_are_raw_records_in_order() {
        let mut recorder = StreamRecorder::default();
        recorder.usage(
            10,
            Usage {
                input_tokens: 3,
                ..Usage::default()
            },
        );
        recorder.finish(11, "tool_calls");
        let records = recorder.into_records();
        assert!(matches!(records[0], StreamRecord::UsageRaw { .. }));
        assert!(matches!(records[1], StreamRecord::FinishRaw { .. }));
    }

    #[test]
    fn the_wire_shape_is_the_contract_shape() {
        let mut recorder = StreamRecorder::default();
        recorder.text(10, "a");
        recorder.text(13, "b");
        recorder.tool_call(20, &delta(0, "call_1", "read", "{}"));
        recorder.finish(21, "tool_calls");
        let value = serde_json::to_value(recorder.into_records()).expect("serialize");

        assert_eq!(value[0]["type"], "text-chunks");
        assert_eq!(value[0]["time0"], 10);
        assert_eq!(value[0]["dt"], serde_json::json!([3]));
        assert_eq!(value[0]["texts"], serde_json::json!(["a", "b"]));
        assert!(
            value[0].get("lastTime").is_none(),
            "the accumulator's bookkeeping must not reach the wire"
        );

        assert_eq!(value[1]["type"], "tool-call-chunks");
        assert_eq!(value[1]["args"], serde_json::json!([r#"{}"#]));
        assert_eq!(value[1]["id"], "call_1");
        assert_eq!(value[1]["name"], "read");

        assert_eq!(value[2]["type"], "finish");
        assert_eq!(value[2]["stopReason"], "tool_calls");
    }
}
