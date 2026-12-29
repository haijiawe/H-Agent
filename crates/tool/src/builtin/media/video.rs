//! `video_understand`: first-class video evidence for the model's own vision.
//!
//! The harness bundles no video model and no decoder. This tool inspects the
//! container, extracts evenly spaced timestamped still frames through the
//! operator's ffmpeg (the same engine `read_media` uses) and attaches them as
//! image parts, then optionally attaches the audio transcript from
//! `H_AGENT_ASR_CMD` (the same engine `transcribe` uses). The model answers
//! from that evidence; this tool never fabricates a description.
//!
//! A missing ffmpeg fails with `media_decoder_unavailable`; an explicitly
//! requested transcript with no ASR command fails with `asr_unavailable`. When
//! `transcript` is omitted it is included automatically only if the video has
//! an audio track and an ASR command is configured.

use std::fs;

use serde::Deserialize;
use serde_json::json;

use crate::builtin::asr::{self, TranscribeTool};
use crate::builtin::fs::CODE_BINARY;
use crate::builtin::media;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

/// Default and allowed sampled frames. Zero asks for metadata only.
const DEFAULT_FRAMES: usize = 4;
const MAX_FRAMES: usize = 12;
/// A question or focus hint is short; long prompts belong in the user turn.
const MAX_QUESTION_CHARS: usize = 2_000;

#[derive(Deserialize)]
struct VideoUnderstandArgs {
    path: String,
    /// Optional focus question echoed as context; the model answers it from the
    /// returned frames and transcript.
    #[serde(default)]
    question: Option<String>,
    /// Number of evenly spaced still frames to attach; 0 skips frame extraction.
    #[serde(default)]
    frames: Option<usize>,
    /// true requires a transcript, false skips it, omitted auto-detects.
    #[serde(default)]
    transcript: Option<bool>,
}

pub struct VideoUnderstandTool;

impl Tool for VideoUnderstandTool {
    /// Frames, transcripts and container facts come from outside files and
    /// operator commands, so the loop stamps the result as untrusted.
    fn untrusted(&self) -> bool {
        true
    }

    /// Separate calls read separate files and do not share mutable state.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "video_understand".into(),
            description: "Gather evidence to understand a local video: reads the container facts, \
                extracts evenly spaced timestamped still frames through ffmpeg and attaches them \
                as image parts, and optionally transcribes the audio track with H_AGENT_ASR_CMD. \
                Use this when asked what happens in a video; answer from the attached frames and \
                transcript (this tool returns evidence, not a generated description). `frames` \
                defaults to 4 (0 skips extraction, max 12). Omit `transcript` to include it when \
                an audio track and ASR command exist; `transcript:true` requires ASR \
                (asr_unavailable when unset) and `transcript:false` skips it. Missing ffmpeg \
                fails with media_decoder_unavailable. Recognized containers: MP4/MOV, MKV/WebM, AVI, FLV, ASF/WMV, MPEG-TS. Paths are \
                workspace-relative; a path outside the workspace needs \"escalate\":true. \
                Example: {\"path\":\"clips/demo.mp4\",\"question\":\"what changed on screen?\"}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Video path relative to the workspace root, or an absolute path with escalate:true."},
                    "question":{"type":"string","description":"Optional focus question, at most 2000 characters; echoed into the evidence header."},
                    "frames":{"type":"integer","minimum":0,"maximum":12,"description":"Number of evenly spaced still frames to attach; default 4, 0 for metadata only."},
                    "transcript":{"type":"boolean","description":"true requires an audio transcript via H_AGENT_ASR_CMD, false skips it, omitted auto-includes when ASR is configured."},
                    "escalate":{"type":"boolean","description":"Ask the operator to allow this one read outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: VideoUnderstandArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "video_understand: path is required (a path relative to the workspace root)",
            );
        }
        let question = match validate_question(args.question.as_deref()) {
            Ok(question) => question,
            Err(result) => return result,
        };
        let frame_count = match validate_frames(args.frames) {
            Ok(count) => count,
            Err(result) => return result,
        };
        let absolute = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let metadata = match fs::metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(error) => return path_error(&args.path, error),
        };
        if !metadata.is_file() {
            return Result::error(
                CODE_BINARY,
                format!("video_understand: {:?} is not a regular file", args.path),
            );
        }
        let size = metadata.len();
        if size > media::MAX_MEDIA_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "video_understand: {:?} is {size} bytes, above the {} byte limit",
                    args.path,
                    media::MAX_MEDIA_BYTES
                ),
            );
        }
        let info = match media::inspect(&absolute, size, &args.path) {
            Ok(info) => info,
            Err(error) => return error.into_result(&args.path),
        };
        if info.video.is_none() {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "video_understand: {:?} has no video track; use transcribe or read_media for audio files",
                    args.path
                ),
            );
        }
        if frame_count > 0 && info.duration_seconds.is_none() {
            return Result::error(
                media::CODE_MEDIA_MALFORMED,
                "video_understand: frame extraction needs a known duration; the container did not report one",
            );
        }

        let display = crate::builtin::fs::display_path(&call, &absolute);
        let outside = crate::path::rel(&call.workspace, &absolute).is_none();
        let mut output = video_header(&display, &info, size);
        if let Some(question) = &question {
            output.push_str("\nQuestion: ");
            output.push_str(question);
        }

        let mut result = Result::ok(String::new())
            .with_meta("videoPath", json!(display))
            .with_meta("kind", json!("video"))
            .with_meta("bytes", json!(size))
            .with_meta("framesRequested", json!(frame_count));
        if let Some(container) = &info.container {
            result = result.with_meta("container", json!(container));
        }
        if let Some(duration) = info.duration_seconds {
            result = result.with_meta("durationMs", json!((duration * 1000.0).round() as u64));
        }
        if let Some(video) = &info.video {
            result = result
                .with_meta("videoCodec", json!(video.codec))
                .with_meta("width", json!(video.width))
                .with_meta("height", json!(video.height));
        }
        if let Some(audio) = &info.audio {
            result = result
                .with_meta("audioCodec", json!(audio.codec))
                .with_meta("sampleRate", json!(audio.sample_rate))
                .with_meta("channels", json!(audio.channels));
        }
        if let Some(question) = &question {
            result = result.with_meta("questionChars", json!(question.chars().count()));
        }
        if outside {
            result = result.with_meta("outsideWorkspace", json!(true));
        }

        if frame_count > 0 {
            let duration = info.duration_seconds.unwrap_or_default();
            let (frames, notes) = match media::extract_frames_at(
                "video_understand",
                &absolute,
                duration,
                frame_count,
            ) {
                Ok(frames) => frames,
                Err(result) => return result,
            };
            let mut times = Vec::with_capacity(frames.len());
            output.push_str(&format!(
                "\nExtracted {} timestamped frame(s):",
                frames.len()
            ));
            for (at, part) in frames {
                let (media_type, bytes) = match &part {
                    h_agent_llm::ContentPart::Image { media_type, data } => {
                        (media_type.as_str(), data.len())
                    }
                    _ => ("application/octet-stream", 0),
                };
                let at = round2(at);
                times.push(json!(at));
                output.push_str(&format!("\n- [{at:.2}s] {media_type} ({bytes} bytes)"));
                result.parts.push(part);
            }
            for note in &notes {
                output.push_str(&format!("\n- note: {note}"));
            }
            result = result.with_meta("frames", json!(times.len()));
            result = result.with_meta("frameTimesSec", json!(times));
        } else {
            output.push_str("\nFrames skipped (frames: 0).");
        }

        let mut transcript_chars = None;
        let mut transcript_segments = None;
        let want_transcript = match args.transcript {
            Some(true) => {
                if info.audio.is_none() {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "video_understand: transcript was requested but this video has no audio track",
                    );
                }
                true
            }
            Some(false) => false,
            None => info.audio.is_some() && asr::configured(),
        };
        if want_transcript {
            let transcript_args = transcript_call_args(&call, &args.path);
            let subcall = Call::new(
                format!("{}-transcript", call.id),
                "transcribe",
                transcript_args,
                call.workspace.clone(),
            );
            let transcript = TranscribeTool.call(subcall);
            if transcript.is_error {
                return transcript;
            }
            output.push_str("\n[transcript]\n");
            output.push_str(&transcript.output);
            if let Some(chars) = transcript
                .meta
                .get("textChars")
                .and_then(|value| value.as_u64())
            {
                transcript_chars = Some(chars);
                result = result.with_meta("transcriptChars", json!(chars));
            }
            if let Some(segments) = transcript
                .meta
                .get("segmentCount")
                .and_then(|value| value.as_u64())
            {
                transcript_segments = Some(segments);
                result = result.with_meta("transcriptSegments", json!(segments));
            }
        } else if args.transcript.is_none() && info.audio.is_some() {
            output.push_str(
                "\nTranscript skipped: set H_AGENT_ASR_CMD to transcribe the audio track.",
            );
        }
        let _ = (transcript_chars, transcript_segments);

        result.output = output;
        result
    }
}

fn transcript_call_args(call: &Call, path: &str) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert("path".to_string(), json!(path));
    if matches!(
        call.args.get("escalate"),
        Some(serde_json::Value::Bool(true))
    ) {
        object.insert("escalate".to_string(), json!(true));
    }
    serde_json::Value::Object(object)
}

fn validate_question(raw: Option<&str>) -> std::result::Result<Option<String>, Result> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let chars = trimmed.chars().count();
    if chars > MAX_QUESTION_CHARS {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("video_understand: question is {chars} characters, above the {MAX_QUESTION_CHARS} limit"),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn validate_frames(raw: Option<usize>) -> std::result::Result<usize, Result> {
    let count = raw.unwrap_or(DEFAULT_FRAMES);
    if count > MAX_FRAMES {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("video_understand: frames must be between 0 and {MAX_FRAMES}, got {count}"),
        ));
    }
    Ok(count)
}

fn video_header(display: &str, info: &media::MediaInfo, size: u64) -> String {
    let mut pieces = Vec::new();
    if let Some(container) = &info.container {
        pieces.push(container.clone());
    }
    if let Some(duration) = info.duration_seconds {
        let approx = if info.duration_estimated { "~" } else { "" };
        pieces.push(format!("{approx}{duration:.2} s"));
    }
    if let Some(video) = &info.video {
        pieces.push(format!("{}x{} {}", video.width, video.height, video.codec));
    }
    if let Some(audio) = &info.audio {
        pieces.push(format!(
            "{} {} Hz {} ch",
            audio.codec, audio.sample_rate, audio.channels
        ));
    }
    pieces.push(format!("{size} bytes"));
    format!("video_understand: {display} ({})", pieces.join(", "))
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn path_error(path: &str, error: std::io::Error) -> Result {
    match error.kind() {
        std::io::ErrorKind::NotFound => Result::error(
            CODE_NOT_FOUND,
            format!("video_understand: {path:?} not found"),
        ),
        std::io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("video_understand: {path:?}: permission denied"),
        ),
        _ => Result::error(
            CODE_IO_ERROR,
            format!("video_understand: {path:?}: {error}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::asr::with_test_asr;
    use crate::builtin::media::{
        test_mkv_bytes, test_mp4_bytes, test_wav_bytes, with_test_ffmpeg, with_test_frames,
    };
    use serde_json::Value;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH_NONCE: AtomicU64 = AtomicU64::new(0);

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let nonce = SCRATCH_NONCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "h-agent-video-{tag}-{}-{nonce}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("scratch dir");
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn call(root: &Path, args: Value) -> Call {
        Call::new("c1", "video_understand", args, root.display().to_string())
    }

    #[test]
    fn extracts_timestamped_frames_as_image_parts() {
        let scratch = Scratch::new("frames");
        fs::write(scratch.path.join("clip.mp4"), test_mp4_bytes()).expect("write mp4");
        let png = b"\x89PNG\r\n\x1a\nfake-frame".to_vec();
        let result = with_test_frames(Some(&png), || {
            VideoUnderstandTool.call(call(&scratch.path, json!({"path": "clip.mp4"})))
        });
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.parts.len(), 4);
        assert!(result.parts.iter().all(|part| matches!(
            part,
            h_agent_llm::ContentPart::Image { media_type, data }
                if media_type == "image/png" && data.as_slice() == png.as_slice()
        )));
        assert_eq!(result.meta.get("frames"), Some(&json!(4)));
        assert_eq!(
            result.meta.get("frameTimesSec"),
            Some(&json!([0.19, 0.56, 0.94, 1.31]))
        );
        assert_eq!(result.meta.get("width"), Some(&json!(320)));
        assert_eq!(result.meta.get("height"), Some(&json!(240)));
        assert_eq!(result.meta.get("videoCodec"), Some(&json!("h264")));
        assert_eq!(result.meta.get("audioCodec"), Some(&json!("aac")));
        assert!(
            result.output.contains("[0.19s] image/png"),
            "{}",
            result.output
        );
        assert!(result.output.contains("320x240 h264"), "{}", result.output);
        assert!(
            result.output.contains("Transcript skipped"),
            "{}",
            result.output
        );
    }

    #[test]
    fn frames_zero_returns_metadata_without_parts() {
        let scratch = Scratch::new("meta-only");
        fs::write(scratch.path.join("clip.mp4"), test_mp4_bytes()).expect("write mp4");
        let result = with_test_frames(None, || {
            VideoUnderstandTool.call(call(
                &scratch.path,
                json!({"path": "clip.mp4", "frames": 0, "transcript": false}),
            ))
        });
        assert!(!result.is_error, "{}", result.output);
        assert!(result.parts.is_empty());
        assert_eq!(result.meta.get("framesRequested"), Some(&json!(0)));
        assert!(result.meta.get("frameTimesSec").is_none());
        assert!(
            result.output.contains("Frames skipped"),
            "{}",
            result.output
        );
    }

    #[test]
    fn rejects_audio_only_missing_files_and_bad_bounds() {
        let scratch = Scratch::new("reject");
        fs::write(scratch.path.join("tone.wav"), test_wav_bytes()).expect("write wav");
        let audio = VideoUnderstandTool.call(call(&scratch.path, json!({"path": "tone.wav"})));
        assert!(audio.is_error);
        assert_eq!(audio.code, ERR_BAD_ARGS);
        assert!(audio.output.contains("no video track"), "{}", audio.output);

        let missing = VideoUnderstandTool.call(call(&scratch.path, json!({"path": "nope.mp4"})));
        assert_eq!(missing.code, CODE_NOT_FOUND);

        let too_many = VideoUnderstandTool.call(call(
            &scratch.path,
            json!({"path": "tone.wav", "frames": 13}),
        ));
        assert_eq!(too_many.code, ERR_BAD_ARGS);
        assert!(
            too_many.output.contains("between 0 and 12"),
            "{}",
            too_many.output
        );

        let long_question = "x".repeat(MAX_QUESTION_CHARS + 1);
        let long = VideoUnderstandTool.call(call(
            &scratch.path,
            json!({"path": "tone.wav", "question": long_question}),
        ));
        assert_eq!(long.code, ERR_BAD_ARGS);
        assert!(long.output.contains("question is"), "{}", long.output);
    }

    #[test]
    fn missing_ffmpeg_and_explicit_missing_asr_name_the_engine() {
        let scratch = Scratch::new("missing-engines");
        fs::write(scratch.path.join("clip.mp4"), test_mp4_bytes()).expect("write mp4");
        let missing_ffmpeg = with_test_ffmpeg(Some("agent-no-such-ffmpeg"), || {
            with_test_frames(None, || {
                VideoUnderstandTool.call(call(
                    &scratch.path,
                    json!({"path": "clip.mp4", "frames": 1}),
                ))
            })
        });
        assert!(missing_ffmpeg.is_error);
        assert_eq!(missing_ffmpeg.code, media::CODE_MEDIA_DECODER);
        assert!(
            missing_ffmpeg.output.contains("video_understand"),
            "{}",
            missing_ffmpeg.output
        );
        assert!(
            missing_ffmpeg.output.contains("ffmpeg"),
            "{}",
            missing_ffmpeg.output
        );

        let missing_asr = with_test_asr(Some(""), None, || {
            VideoUnderstandTool.call(call(
                &scratch.path,
                json!({"path": "clip.mp4", "frames": 0, "transcript": true}),
            ))
        });
        assert!(missing_asr.is_error);
        assert_eq!(missing_asr.code, asr::CODE_ASR_UNAVAILABLE);
    }

    #[test]
    fn explicit_transcript_rides_on_the_transcribe_tool() {
        let scratch = Scratch::new("transcript");
        fs::write(scratch.path.join("clip.mp4"), test_mp4_bytes()).expect("write mp4");
        let result = with_test_asr(Some("stub-asr {input}"), Some("hello from audio"), || {
            VideoUnderstandTool.call(call(
                &scratch.path,
                json!({"path": "clip.mp4", "frames": 0, "transcript": true}),
            ))
        });
        assert!(!result.is_error, "{}", result.output);
        assert!(result.parts.is_empty());
        assert!(result.output.contains("[transcript]"), "{}", result.output);
        assert!(
            result.output.contains("hello from audio"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("full transcript"),
            "{}",
            result.output
        );
        assert_eq!(
            result.meta.get("transcriptChars"),
            Some(&json!("hello from audio".len()))
        );
        assert_eq!(result.meta.get("transcriptSegments"), Some(&json!(1)));
    }

    #[test]
    fn omitted_transcript_auto_detects_asr_and_question_is_echoed() {
        let scratch = Scratch::new("auto-transcript");
        fs::write(scratch.path.join("clip.mp4"), test_mp4_bytes()).expect("write mp4");
        let configured = with_test_asr(Some("stub-asr {input}"), Some("auto text"), || {
            VideoUnderstandTool.call(call(
                &scratch.path,
                json!({"path": "clip.mp4", "frames": 0, "question": "  what happens?  "}),
            ))
        });
        assert!(!configured.is_error, "{}", configured.output);
        assert!(
            configured.output.contains("Question: what happens?"),
            "{}",
            configured.output
        );
        assert!(
            configured.output.contains("auto text"),
            "{}",
            configured.output
        );
        assert_eq!(configured.meta.get("questionChars"), Some(&json!(13)));

        let unconfigured = with_test_asr(Some(""), None, || {
            VideoUnderstandTool.call(call(
                &scratch.path,
                json!({"path": "clip.mp4", "frames": 0}),
            ))
        });
        assert!(!unconfigured.is_error, "{}", unconfigured.output);
        assert!(
            unconfigured.output.contains("Transcript skipped"),
            "{}",
            unconfigured.output
        );
        assert!(unconfigured.meta.get("transcriptChars").is_none());
    }

    #[test]
    fn understands_matroska_with_timestamped_frames() {
        let scratch = Scratch::new("mkv");
        fs::write(scratch.path.join("clip.mkv"), test_mkv_bytes()).expect("write mkv");
        let png = b"\x89PNG\r\n\x1a\nfake-frame".to_vec();
        let result = with_test_asr(Some(""), None, || {
            with_test_frames(Some(&png), || {
                VideoUnderstandTool.call(call(&scratch.path, json!({"path": "clip.mkv"})))
            })
        });
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("container"), Some(&json!("mkv")));
        assert_eq!(result.meta.get("width"), Some(&json!(640)));
        assert_eq!(result.meta.get("height"), Some(&json!(360)));
        assert_eq!(result.meta.get("videoCodec"), Some(&json!("vp9")));
        assert_eq!(result.meta.get("audioCodec"), Some(&json!("opus")));
        assert_eq!(result.meta.get("frames"), Some(&json!(4)));
        assert_eq!(
            result.meta.get("frameTimesSec"),
            Some(&json!([0.25, 0.75, 1.25, 1.75]))
        );
        assert!(result.parts.iter().all(|part| matches!(
            part,
            h_agent_llm::ContentPart::Image { media_type, data }
                if media_type == "image/png" && data.as_slice() == png.as_slice()
        )));
    }
}
