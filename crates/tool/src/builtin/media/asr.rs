//! `transcribe`: first-class audio transcription adapter.
//!
//! The harness bundles no speech model and no audio decoder. This tool reads a
//! local audio file, hands it to an operator-supplied ASR command (`H_AGENT_ASR_CMD`,
//! the same environment variable `read_media` transcript uses), and returns the
//! transcript with per-segment start/end times. Long audio is split into bounded
//! segments; each segment is sent to the engine with its range substituted, and
//! the segment texts are merged into one full transcript.
//!
//! A missing command or an executable that cannot be started fails with
//! `asr_unavailable`; a non-zero exit, a timeout, an oversized output or an
//! unreadable engine failure fails with `asr_failed`. A file that is not a
//! recognized audio container is refused before the engine starts.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::builtin::fs::CODE_BINARY;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

/// No ASR command or engine is available on this machine.
pub const CODE_ASR_UNAVAILABLE: &str = "asr_unavailable";
/// The ASR command ran but failed, timed out, printed too much, or gave no usable text.
pub const CODE_ASR_FAILED: &str = "asr_failed";

/// Whole-file size ceiling before the call refuses rather than loading a huge
/// audio body into the harness.
const MAX_AUDIO_BYTES: u64 = 256 << 20;
/// One segment's stdout cap.
const MAX_SEGMENT_OUTPUT_BYTES: usize = 4 << 20;
/// Total transcript text budget across every segment.
const MAX_TRANSCRIPT_CHARS: usize = 40_000;
/// Default segment length in seconds when the container reports a duration.
const DEFAULT_CHUNK_SECONDS: usize = 600;
const MIN_CHUNK_SECONDS: usize = 10;
const MAX_CHUNK_SECONDS: usize = 3_600;
/// Byte ceiling per segment when no test override is installed.
const CHUNK_BYTES: u64 = 16 << 20;
/// Per-engine invocation deadline.
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(300);

/// One segment planned for the call.
#[derive(Debug, Clone, Copy)]
struct Segment {
    index: usize,
    byte_start: u64,
    byte_end: u64,
    start: Option<f64>,
    end: Option<f64>,
}

/// A segment reported in the result.
struct ReportedSegment {
    start: Option<f64>,
    end: Option<f64>,
    text: String,
}

#[derive(Deserialize)]
struct TranscribeArgs {
    path: String,
    /// Segment length in seconds, overriding the default.
    #[serde(default)]
    chunk_seconds: Option<usize>,
}

pub struct TranscribeTool;

impl Tool for TranscribeTool {
    /// The transcript comes from an outside file and an operator command, so the
    /// loop stamps it as untrusted output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Segments read separate files and do not share mutable state.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "transcribe".into(),
            description: "Transcribe a local audio file with a local ASR command. The command \
                 comes from H_AGENT_ASR_CMD and must contain {input} (the audio path); \
                 optional {start}/{end} placeholders receive the segment range in seconds. \
                 Long audio is split into bounded segments; the result lists each segment's \
                 start/end and text plus a merged full transcript. Missing engine fails with \
                 asr_unavailable; a failed/timed-out/oversized engine fails with asr_failed. \
                 Paths are workspace-relative; a path outside the workspace needs \
                 \"escalate\":true and the operator's approval for this one call. Example: \
                 {\"path\":\"notes/meeting.wav\"}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Audio path relative to the workspace root, or an absolute path with escalate:true."},
                    "chunk_seconds":{"type":"integer","minimum":10,"maximum":3600,"description":"Optional segment length in seconds; default 600."},
                    "escalate":{"type":"boolean","description":"Ask the operator to allow this one read outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: TranscribeArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "transcribe: path is required (a path relative to the workspace root)",
            );
        }
        let chunk_seconds = match validate_chunk_seconds(args.chunk_seconds) {
            Ok(seconds) => seconds,
            Err(result) => return result,
        };
        let absolute = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };

        let metadata = match fs::metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(err) => return path_error(&args.path, err),
        };
        if !metadata.is_file() {
            return Result::error(
                CODE_BINARY,
                format!("transcribe: {:?} is not a regular file", args.path),
            );
        }
        let size = metadata.len();
        if size > MAX_AUDIO_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "transcribe: {:?} is {} bytes, above the {} byte limit",
                    args.path, size, MAX_AUDIO_BYTES
                ),
            );
        }

        let head = match read_head(&absolute, 12) {
            Ok(head) => head,
            Err(result) => return result,
        };
        let media_type = match sniff_audio(&head) {
            Some(media_type) => media_type,
            None => {
                return Result::error(
                    CODE_BINARY,
                    format!(
                        "transcribe: {:?} does not look like an audio file (want WAV/MP3/FLAC/OGG/MP4/MOV/M4A/AVI/MKV/WebM); use read_media for container metadata",
                        args.path
                    ),
                )
            }
        };

        let duration = probe_duration(&absolute);
        let template = match asr_template() {
            Ok(template) => template,
            Err(result) => return result,
        };

        let chunk_bytes = chunk_bytes();
        let plan = plan_segments(size, duration, chunk_seconds, chunk_bytes);
        let extension = extension_name(&absolute);
        let mut temp = TempChunks::new();
        let mut segments: Vec<ReportedSegment> = Vec::new();
        let mut truncated = false;
        let mut chars = 0usize;

        for segment in &plan {
            let input = if plan.len() == 1 {
                absolute.clone()
            } else {
                match temp.write_chunk(&absolute, segment, &extension) {
                    Ok(path) => path,
                    Err(result) => return result,
                }
            };
            let text = match run_segment(&template, &input, segment) {
                Ok(text) => text,
                Err(result) => return result,
            };
            let Some(text) = text else { continue };
            let add = text.chars().count();
            if chars + add > MAX_TRANSCRIPT_CHARS {
                let allowed = MAX_TRANSCRIPT_CHARS.saturating_sub(chars);
                let partial: String = text.chars().take(allowed).collect();
                if !partial.is_empty() {
                    chars += partial.chars().count();
                    segments.push(ReportedSegment {
                        start: segment.start,
                        end: segment.end,
                        text: partial,
                    });
                }
                truncated = true;
                break;
            }
            chars += add;
            segments.push(ReportedSegment {
                start: segment.start,
                end: segment.end,
                text,
            });
        }

        if segments.is_empty() {
            return Result::error(
                CODE_ASR_FAILED,
                "transcribe: ASR command returned no transcript text",
            );
        }

        let full = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let display = crate::builtin::fs::display_path(&call, &absolute);
        let outside = crate::path::rel(&call.workspace, &absolute).is_none();

        let mut body = String::new();
        for segment in &segments {
            body.push_str(&format!(
                "- [{}] {}\n",
                format_range(segment.start, segment.end),
                segment.text
            ));
        }
        let output = format!(
            "transcribe: {display} ({media_type}, {size} bytes)\n{body}\n[full transcript]\n{full}"
        );

        let engine = template
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
        let mut result = Result::ok(output)
            .with_meta("audioPath", json!(display))
            .with_meta("mediaType", json!(media_type))
            .with_meta("bytes", json!(size))
            .with_meta("segmentCount", json!(segments.len()))
            .with_meta("textChars", json!(chars))
            .with_meta("transcribedTruncated", json!(truncated))
            .with_meta("engine", json!(engine));
        if let Some(duration) = duration {
            result = result.with_meta("durationSec", json!(round2(duration)));
        }
        if outside {
            result = result.with_meta("outsideWorkspace", json!(true));
        }
        result
    }
}

fn validate_chunk_seconds(chunk_seconds: Option<usize>) -> std::result::Result<usize, Result> {
    let Some(seconds) = chunk_seconds else {
        return Ok(DEFAULT_CHUNK_SECONDS);
    };
    if !(MIN_CHUNK_SECONDS..=MAX_CHUNK_SECONDS).contains(&seconds) {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!(
                "transcribe: chunk_seconds must be between {MIN_CHUNK_SECONDS} and {MAX_CHUNK_SECONDS}"
            ),
        ));
    }
    Ok(seconds)
}

fn plan_segments(
    size: u64,
    duration: Option<f64>,
    chunk_seconds: usize,
    chunk_bytes: u64,
) -> Vec<Segment> {
    let byte_count = usize::try_from(size.div_ceil(chunk_bytes))
        .unwrap_or(1)
        .max(1);
    let second_count = duration
        .map(|seconds| (seconds / chunk_seconds as f64).ceil() as usize)
        .unwrap_or(1);
    let count = byte_count.max(second_count).max(1);
    let mut segments = Vec::with_capacity(count);
    for index in 0..count {
        let byte_start = size.saturating_mul(index as u64) / count as u64;
        let byte_end = size.saturating_mul((index + 1) as u64) / count as u64;
        let start = duration.map(|total| total * byte_start as f64 / size as f64);
        let end = duration.map(|total| total * byte_end as f64 / size as f64);
        segments.push(Segment {
            index,
            byte_start,
            byte_end,
            start,
            end,
        });
    }
    segments
}

/// Temp directory holding per-segment byte slices. Removed on drop, whether the
/// call succeeds or fails, so segments never linger in the workspace.
struct TempChunks {
    dir: Option<PathBuf>,
}

impl TempChunks {
    fn new() -> Self {
        Self { dir: None }
    }

    fn ensure_dir(&mut self) -> std::result::Result<&Path, Result> {
        if self.dir.is_none() {
            let nonce = CHUNK_NONCE.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("h-agent-asr-{}-{}", std::process::id(), nonce));
            fs::create_dir_all(&dir).map_err(|err| {
                Result::error(
                    CODE_IO_ERROR,
                    format!("transcribe: cannot create temporary segment directory: {err}"),
                )
            })?;
            self.dir = Some(dir);
        }
        self.dir.as_deref().ok_or_else(|| {
            Result::error(
                CODE_IO_ERROR,
                "transcribe: temporary segment directory is unavailable",
            )
        })
    }

    fn write_chunk(
        &mut self,
        source: &Path,
        segment: &Segment,
        extension: &str,
    ) -> std::result::Result<PathBuf, Result> {
        let dir = self.ensure_dir()?;
        let name = format!("chunk-{:04}.{extension}", segment.index);
        let path = dir.join(name);
        let len = (segment.byte_end - segment.byte_start) as usize;
        let mut buffer = vec![0u8; len];
        let mut file = fs::File::open(source).map_err(|err| {
            Result::error(
                CODE_IO_ERROR,
                format!("transcribe: cannot read audio: {err}"),
            )
        })?;
        file.seek(SeekFrom::Start(segment.byte_start))
            .map_err(|err| {
                Result::error(CODE_IO_ERROR, format!("transcribe: cannot seek: {err}"))
            })?;
        file.read_exact(&mut buffer).map_err(|err| {
            Result::error(
                CODE_IO_ERROR,
                format!("transcribe: cannot read segment: {err}"),
            )
        })?;
        fs::write(&path, &buffer).map_err(|err| {
            Result::error(
                CODE_IO_ERROR,
                format!("transcribe: cannot write segment: {err}"),
            )
        })?;
        Ok(path)
    }
}

impl Drop for TempChunks {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn run_segment(
    template: &str,
    input: &Path,
    segment: &Segment,
) -> std::result::Result<Option<String>, Result> {
    #[cfg(test)]
    {
        if let Some(stdout) = TEST_ASR_STDOUT.with(|slot| slot.borrow().clone()) {
            record_invocation(input, segment);
            return Ok(nonempty(stdout));
        }
        if let Some(exit_code) = TEST_ASR_EXIT.with(|slot| *slot.borrow()) {
            record_invocation(input, segment);
            return Err(Result::error(
                CODE_ASR_FAILED,
                format!("transcribe: ASR command failed with exit {exit_code}"),
            ));
        }
    }

    let (program, args) = build_command(template, input, segment)
        .map_err(|message| Result::error(CODE_ASR_UNAVAILABLE, message))?;
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(SEGMENT_TIMEOUT)
        .max_output_bytes(MAX_SEGMENT_OUTPUT_BYTES);
    let result = match h_agent_exec::Pipe.run(command) {
        Ok(result) => result,
        Err(error) => {
            return Err(Result::error(
                CODE_ASR_UNAVAILABLE,
                format!(
                    "transcribe: cannot run ASR command: {}; set H_AGENT_ASR_CMD with {{input}} where the audio path goes",
                    error.message()
                ),
            ))
        }
    };
    if result.truncated {
        return Err(Result::error(
            CODE_ASR_FAILED,
            format!(
                "transcribe: ASR output exceeded {MAX_SEGMENT_OUTPUT_BYTES} bytes; the engine printed more than one segment can hold"
            ),
        ));
    }
    if result.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stderr: String = stderr.trim().chars().take(500).collect();
        return Err(Result::error(
            CODE_ASR_FAILED,
            format!(
                "transcribe: ASR command failed with exit {}: {stderr}",
                result.exit_code
            ),
        ));
    }
    let text = String::from_utf8_lossy(&result.stdout).trim().to_string();
    Ok(nonempty(text))
}

fn nonempty(text: String) -> Option<String> {
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn build_command(
    template: &str,
    input: &Path,
    segment: &Segment,
) -> std::result::Result<(String, Vec<String>), String> {
    let mut words = template.split_whitespace();
    let Some(program) = words.next() else {
        return Err(
            "transcribe: H_AGENT_ASR_CMD is empty; configure a local ASR command that includes {input}"
                .to_string(),
        );
    };
    if !template.contains("{input}") {
        return Err(
            "transcribe: H_AGENT_ASR_CMD must contain {input} so the audio path is passed explicitly"
                .to_string(),
        );
    }
    let input_path = input.display().to_string();
    let start = segment
        .start
        .map(|value| format!("{value:.2}"))
        .unwrap_or_default();
    let end = segment
        .end
        .map(|value| format!("{value:.2}"))
        .unwrap_or_default();
    let args = words
        .map(|word| {
            word.replace("{input}", &input_path)
                .replace("{start}", &start)
                .replace("{end}", &end)
        })
        .collect();
    Ok((program.to_string(), args))
}

/// Whether an ASR command is configured right now. Callers use this to offer
/// an automatic transcript when speech recognition is actually available,
/// without turning a missing optional engine into a hard failure.
pub(crate) fn configured() -> bool {
    #[cfg(test)]
    if let Some(template) = TEST_ASR_CMD.with(|slot| slot.borrow().clone()) {
        return !template.trim().is_empty();
    }
    std::env::var("H_AGENT_ASR_CMD")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
}

fn asr_template() -> std::result::Result<String, Result> {
    #[cfg(test)]
    if let Some(template) = TEST_ASR_CMD.with(|slot| slot.borrow().clone()) {
        return Ok(template);
    }
    let value = std::env::var("H_AGENT_ASR_CMD").map_err(|_| {
        Result::error(
            CODE_ASR_UNAVAILABLE,
            "transcribe: no ASR engine configured; set H_AGENT_ASR_CMD with {input} where the audio path goes (e.g. \"whisper-cli -f {input}\")",
        )
    })?;
    if value.trim().is_empty() {
        return Err(Result::error(
            CODE_ASR_UNAVAILABLE,
            "transcribe: H_AGENT_ASR_CMD is empty; set a local ASR command that includes {input}",
        ));
    }
    Ok(value)
}

/// Detect the audio family from the first bytes. The extension is a claim the
/// model can get wrong, so the magic bytes decide; unknown containers are
/// refused before any engine starts.
fn sniff_audio(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "audio/wav",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', b' ', ..] => "video/x-msvideo",
        [0x1A, 0x45, 0xDF, 0xA3, ..] => "video/x-matroska",
        [b'f', b'L', b'a', b'C', ..] => "audio/flac",
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        [b'I', b'D', b'3', ..] => "audio/mpeg",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "audio/mp4",
        [_, b'f', b't', b'y', b'p', ..] => "audio/mp4",
        [0xFF, byte, ..] if (0xE0..=0xFF).contains(byte) => "audio/mpeg",
        _ => return None,
    })
}

fn probe_duration(path: &Path) -> Option<f64> {
    #[cfg(test)]
    if let Some(duration) = TEST_DURATION.with(|slot| *slot.borrow()) {
        return Some(duration);
    }
    crate::builtin::media::probe_duration_seconds(path)
}

fn read_head(path: &Path, length: usize) -> std::result::Result<Vec<u8>, Result> {
    let mut buffer = vec![0u8; length];
    let mut file = fs::File::open(path).map_err(|err| path_error("transcribe", err))?;
    file.read_exact(&mut buffer)
        .map_err(|err| path_error("transcribe", err))?;
    Ok(buffer)
}

fn extension_name(path: &Path) -> String {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension.is_empty() || !extension.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        "bin".to_string()
    } else {
        extension
    }
}

fn format_range(start: Option<f64>, end: Option<f64>) -> String {
    match (start, end) {
        (Some(start), Some(end)) => format!("{start:.2}–{end:.2}s"),
        _ => "range unknown".to_string(),
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn path_error(path: &str, err: std::io::Error) -> Result {
    match err.kind() {
        std::io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("transcribe: {path:?} not found"))
        }
        std::io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("transcribe: {path:?}: permission denied"),
        ),
        _ => Result::error(CODE_IO_ERROR, format!("transcribe: {path:?}: {err}")),
    }
}

static CHUNK_NONCE: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static TEST_ASR_CMD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_ASR_STDOUT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_ASR_EXIT: std::cell::RefCell<Option<i32>> = const { std::cell::RefCell::new(None) };
    static TEST_CHUNK_BYTES: std::cell::RefCell<Option<u64>> = const { std::cell::RefCell::new(None) };
    static TEST_DURATION: std::cell::RefCell<Option<f64>> = const { std::cell::RefCell::new(None) };
    static TEST_INVOCATIONS: std::cell::RefCell<Vec<Invocation>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
#[derive(Clone, Debug)]
struct Invocation {
    input: String,
    start: Option<f64>,
    end: Option<f64>,
}

fn chunk_bytes() -> u64 {
    #[cfg(test)]
    return TEST_CHUNK_BYTES.with(|slot| slot.borrow().unwrap_or(CHUNK_BYTES));
    #[cfg(not(test))]
    CHUNK_BYTES
}

#[cfg(test)]
fn record_invocation(input: &Path, segment: &Segment) {
    TEST_INVOCATIONS.with(|slot| {
        slot.borrow_mut().push(Invocation {
            input: input.display().to_string(),
            start: segment.start,
            end: segment.end,
        });
    });
}

#[cfg(test)]
pub(crate) fn with_test_asr<T>(
    template: Option<&str>,
    stdout: Option<&str>,
    f: impl FnOnce() -> T,
) -> T {
    let old_template = TEST_ASR_CMD.with(|slot| slot.replace(template.map(str::to_string)));
    let old_stdout = TEST_ASR_STDOUT.with(|slot| slot.replace(stdout.map(str::to_string)));
    let out = f();
    TEST_ASR_CMD.with(|slot| *slot.borrow_mut() = old_template);
    TEST_ASR_STDOUT.with(|slot| *slot.borrow_mut() = old_stdout);
    out
}

#[cfg(test)]
struct TemplateOverride(Option<String>);

#[cfg(test)]
impl TemplateOverride {
    fn set(value: &str) -> Self {
        Self(TEST_ASR_CMD.with(|slot| slot.replace(Some(value.to_string()))))
    }
}

#[cfg(test)]
impl Drop for TemplateOverride {
    fn drop(&mut self) {
        TEST_ASR_CMD.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct StdoutOverride(Option<String>);

#[cfg(test)]
impl StdoutOverride {
    fn set(value: &str) -> Self {
        Self(TEST_ASR_STDOUT.with(|slot| slot.replace(Some(value.to_string()))))
    }
}

#[cfg(test)]
impl Drop for StdoutOverride {
    fn drop(&mut self) {
        TEST_ASR_STDOUT.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct ExitOverride(Option<i32>);

#[cfg(test)]
impl ExitOverride {
    fn set(code: i32) -> Self {
        Self(TEST_ASR_EXIT.with(|slot| slot.replace(Some(code))))
    }
}

#[cfg(test)]
impl Drop for ExitOverride {
    fn drop(&mut self) {
        TEST_ASR_EXIT.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct BudgetOverride {
    chunk_bytes: Option<u64>,
    duration: Option<f64>,
}

#[cfg(test)]
impl BudgetOverride {
    fn set(chunk_bytes: Option<u64>, duration: Option<f64>) -> Self {
        Self {
            chunk_bytes: TEST_CHUNK_BYTES.with(|slot| slot.replace(chunk_bytes)),
            duration: TEST_DURATION.with(|slot| slot.replace(duration)),
        }
    }
}

#[cfg(test)]
impl Drop for BudgetOverride {
    fn drop(&mut self) {
        TEST_CHUNK_BYTES.with(|slot| *slot.borrow_mut() = self.chunk_bytes.take());
        TEST_DURATION.with(|slot| *slot.borrow_mut() = self.duration.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-transcribe-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        dir
    }

    fn wav_head() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out
    }

    fn wav_padded(len: usize) -> Vec<u8> {
        let mut out = wav_head();
        out.resize(len, 0);
        out
    }

    fn call(dir: &Path, args: serde_json::Value) -> Call {
        Call::new("c1", "transcribe", args, dir.to_string_lossy().to_string())
    }

    fn reset_invocations() {
        TEST_INVOCATIONS.with(|slot| slot.borrow_mut().clear());
    }

    #[test]
    fn a_missing_file_says_so_with_not_found() {
        let dir = scratch("missing");
        let result = TranscribeTool.call(call(&dir, json!({"path": "nope.wav"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_FOUND);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_audio_file_is_refused_before_the_engine_runs() {
        let dir = scratch("text");
        fs::write(dir.join("fake.wav"), b"not an audio container at all").expect("write");
        let _engine = TemplateOverride::set("agent-no-such-asr {input}");
        let result = TranscribeTool.call(call(&dir, json!({"path": "fake.wav"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        assert!(result.output.contains("does not look like an audio file"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_engine_is_named_not_faked() {
        let dir = scratch("engine-missing");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("agent-no-such-asr {input}");
        let result = TranscribeTool.call(call(&dir, json!({"path": "tone.wav"})));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_ASR_UNAVAILABLE);
        assert!(
            result.output.contains("H_AGENT_ASR_CMD"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_template_without_input_is_unavailable() {
        let dir = scratch("no-input");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("echo hello");
        let result = TranscribeTool.call(call(&dir, json!({"path": "tone.wav"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_ASR_UNAVAILABLE);
        assert!(result.output.contains("{input}"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_single_segment_transcript_is_returned_with_metadata() {
        let dir = scratch("single");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input}");
        let _stdout = StdoutOverride::set("hello world");
        let result = TranscribeTool.call(call(&dir, json!({"path": "tone.wav"})));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("[full transcript]"),
            "{}",
            result.output
        );
        assert!(result.output.contains("hello world"), "{}", result.output);
        assert_eq!(result.meta.get("segmentCount"), Some(&json!(1)));
        assert_eq!(result.meta.get("textChars"), Some(&json!(11)));
        assert_eq!(result.meta.get("transcribedTruncated"), Some(&json!(false)));
        assert_eq!(result.meta.get("engine"), Some(&json!("stub-asr")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_audio_splits_into_segments_with_backfilled_offsets() {
        let dir = scratch("split");
        let bytes = wav_padded(300);
        fs::write(dir.join("talk.wav"), bytes).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input} {start} {end}");
        let _stdout = StdoutOverride::set("segment");
        let _budget = BudgetOverride::set(Some(100), Some(60.0));
        reset_invocations();

        let result = TranscribeTool.call(call(&dir, json!({"path": "talk.wav"})));
        assert!(!result.is_error, "{}", result.output);

        let invocations = TEST_INVOCATIONS.with(|slot| slot.borrow().clone());
        assert_eq!(invocations.len(), 3, "{}", result.output);
        let expected: [(Option<f64>, Option<f64>); 3] = [
            (Some(0.0), Some(20.0)),
            (Some(20.0), Some(40.0)),
            (Some(40.0), Some(60.0)),
        ];
        for (invocation, (start, end)) in invocations.iter().zip(expected.iter()) {
            assert_eq!(invocation.start, *start, "{invocation:?}");
            assert_eq!(invocation.end, *end, "{invocation:?}");
            assert!(invocation.input.contains("chunk-"), "{}", invocation.input);
        }

        assert_eq!(result.meta.get("segmentCount"), Some(&json!(3)));
        assert_eq!(result.meta.get("durationSec"), Some(&json!(60.0)));
        let full = "segment\nsegment\nsegment";
        assert!(result.output.contains(full), "{}", result.output);

        // The per-segment temp directory and its chunks are gone after the call.
        let parents: Vec<PathBuf> = invocations
            .iter()
            .map(|invocation| {
                Path::new(&invocation.input)
                    .parent()
                    .expect("chunk parent")
                    .to_path_buf()
            })
            .collect();
        for parent in parents {
            assert!(!parent.exists(), "temp chunk dir still present: {parent:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn segment_text_is_merged_in_order() {
        let dir = scratch("order");
        let bytes = wav_padded(200);
        fs::write(dir.join("talk.wav"), bytes).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input}");
        let _stdout = StdoutOverride::set("second");
        let _budget = BudgetOverride::set(Some(100), None);
        reset_invocations();

        let result = TranscribeTool.call(call(&dir, json!({"path": "talk.wav"})));
        assert!(!result.is_error, "{}", result.output);
        let invocations = TEST_INVOCATIONS.with(|slot| slot.borrow().clone());
        assert_eq!(invocations.len(), 2);
        // No known duration: segment ranges are reported as unknown, not invented.
        for invocation in &invocations {
            assert!(invocation.start.is_none());
            assert!(invocation.end.is_none());
        }
        assert!(result.output.contains("range unknown"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcript_is_capped_at_the_text_budget_and_flagged() {
        let dir = scratch("truncate");
        fs::write(dir.join("long.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input}");
        let long = "a".repeat(MAX_TRANSCRIPT_CHARS + 1);
        let _stdout = StdoutOverride::set(&long);
        let result = TranscribeTool.call(call(&dir, json!({"path": "long.wav"})));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("transcribedTruncated"), Some(&json!(true)));
        assert_eq!(
            result.meta.get("textChars"),
            Some(&json!(MAX_TRANSCRIPT_CHARS))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_engine_is_asr_failed() {
        let dir = scratch("failed");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input}");
        let _exit = ExitOverride::set(2);
        let result = TranscribeTool.call(call(&dir, json!({"path": "tone.wav"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_ASR_FAILED);
        assert!(result.output.contains("exit 2"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_transcript_is_asr_failed() {
        let dir = scratch("empty");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        let _engine = TemplateOverride::set("stub-asr {input}");
        let _stdout = StdoutOverride::set("   ");
        let result = TranscribeTool.call(call(&dir, json!({"path": "tone.wav"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_ASR_FAILED);
        assert!(
            result.output.contains("no transcript text"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_chunk_seconds_is_rejected_before_any_call() {
        let dir = scratch("chunk-bad");
        fs::write(dir.join("tone.wav"), wav_head()).expect("write");
        for bad in [0usize, 5, 10_000] {
            let result = TranscribeTool.call(call(
                &dir,
                json!({"path": "tone.wav", "chunk_seconds": bad}),
            ));
            assert!(result.is_error, "{bad}: {}", result.output);
            assert_eq!(result.code, ERR_BAD_ARGS, "{bad}: {}", result.output);
            assert!(result.output.contains("chunk_seconds"), "{}", result.output);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sniff_recognises_every_allowed_audio_family() {
        assert_eq!(sniff_audio(b"RIFF\x00\x00\x00\x00WAVE"), Some("audio/wav"));
        assert_eq!(sniff_audio(b"fLaC"), Some("audio/flac"));
        assert_eq!(sniff_audio(b"OggS"), Some("audio/ogg"));
        assert_eq!(sniff_audio(b"ID3\x00"), Some("audio/mpeg"));
        assert_eq!(sniff_audio(b"RIFF\x00\x00\x00\x00WAVE"), Some("audio/wav"));
        assert_eq!(
            sniff_audio(b"RIFF\x00\x00\x00\x00AVI "),
            Some("video/x-msvideo")
        );
        assert_eq!(
            sniff_audio(b"\x1A\x45\xDF\xA3rest"),
            Some("video/x-matroska")
        );
        assert_eq!(sniff_audio(b"\x00ftypM4A "), Some("audio/mp4"));
        assert_eq!(sniff_audio(&[0xFF, 0xFB, 0x10]), Some("audio/mpeg"));
        assert_eq!(sniff_audio(b"hello world"), None);
    }

    #[test]
    fn build_command_substitutes_input_start_and_end() {
        let segment = Segment {
            index: 1,
            byte_start: 100,
            byte_end: 200,
            start: Some(20.0),
            end: Some(40.0),
        };
        let (program, args) = build_command(
            "whisper-cli -f {input} --start {start} --end {end}",
            Path::new("/tmp/a.wav"),
            &segment,
        )
        .expect("template builds");
        assert_eq!(program, "whisper-cli");
        assert_eq!(
            args,
            vec!["-f", "/tmp/a.wav", "--start", "20.00", "--end", "40.00"]
        );
        let missing = build_command("echo {start}", Path::new("/tmp/a.wav"), &segment)
            .expect_err("no {input}");
        assert!(missing.contains("{input}"), "{missing}");
    }
}
