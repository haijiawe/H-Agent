//! `read_image`: show the model a file that happens to be a picture.
//!
//! Ported in spirit from DSH's `read_image`, which this tree lacked. The shape is
//! forced by the transport rather than chosen: a tool result is a *text* message
//! on every chat-completions wire, so the bytes cannot ride there. They leave
//! through [`crate::Result::parts`], the loop turns them into a follow-up user
//! message, and the log records only a path and a size — the same discipline
//! attachments follow (`docs/contracts/events-v1.md` §4.0.1).
//!
//! The consequence worth stating: what the model sees next turn is re-read from
//! disk by the same history hook, so an image stays visible for the rest of the
//! session without a base64 copy of it in the log. If the file is deleted, the
//! history loses the image and says so in the tool output that named it.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::builtin::fs::CODE_BINARY;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

/// Refuse anything above this; a large PNG at 4 bytes per pixel base64-expands to
/// roughly a third of a megabyte of request per screenshot.
pub const MAX_IMAGE_BYTES: u64 = 8 << 20;

/// The image families a chat-completions message can express. Listed as a
/// denylist-free allowlist because a wrong `media_type` is a rejected request,
/// not a degraded one.
pub const ALLOWED_MEDIA_TYPES: [&str; 7] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/x-icon",
];

/// No OCR command or engine is available on this machine.
pub const CODE_OCR_UNAVAILABLE: &str = "ocr_unavailable";
/// The OCR command ran but failed or did not print Tesseract TSV.
pub const CODE_OCR_FAILED: &str = "ocr_failed";

/// Largest stdout accepted from the OCR command; Tesseract TSV for one image is
/// far smaller, so crossing this means the command is printing something else.
const MAX_OCR_OUTPUT_BYTES: usize = 4 << 20;
/// Text budget for one OCR result. Box and confidence stay attached to every kept line.
const MAX_OCR_CHARS: usize = 40_000;
const DEFAULT_OCR_LANG: &str = "eng";
const OCR_TEMPLATE: &str = "tesseract {input} stdout -l {lang} tsv";

pub struct ReadImageTool;

#[derive(Deserialize)]
struct ReadImageArgs {
    path: String,
    /// Run the operator-supplied OCR command instead of returning the image bytes.
    #[serde(default)]
    ocr: Option<bool>,
    /// Tesseract language code for OCR (`eng`, `eng+chi_sim`, ...).
    #[serde(default)]
    lang: Option<String>,
}

impl Tool for ReadImageTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "read_image".into(),
            description: format!(
                "Read an image file so you can see it. Supports {} up to {} MiB. \
                 Set \"ocr\":true to extract text instead (no image part): runs a local OCR \
                 command (default tesseract {{input}} stdout -l {{lang}} tsv; override with \
                 H_AGENT_OCR_CMD, which must contain {{input}}) and returns per-line text, \
                 pixel box and confidence; optional \"lang\" defaults to \"eng\" \
                 (e.g. \"eng+chi_sim\"). Missing engine fails with ocr_unavailable. \
                 Paths are workspace-relative; a path outside the workspace needs \
                 \"escalate\":true and the operator's approval for this one call. \
                 The bytes are shown to you once: later turns re-read the same file, \
                 so do not read it twice just to remember it. Example: \
                 {{\"path\":\"docs/screenshot.png\"}}",
                ALLOWED_MEDIA_TYPES.join(", "),
                MAX_IMAGE_BYTES / (1 << 20)
            ),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Image path relative to the workspace root, or an absolute path with escalate:true."},
                    "ocr":{"type":"boolean","description":"Extract text with a local OCR command instead of returning the image; default tesseract TSV or H_AGENT_OCR_CMD."},
                    "lang":{"type":"string","description":"Tesseract language code for ocr:true, default \"eng\" (e.g. \"eng+chi_sim\")."},
                    "escalate":{"type":"boolean","description":"Ask the operator to allow this one read of a path outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ReadImageArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "read_image: path is required (a path relative to the workspace root)",
            );
        }

        let absolute = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };

        let meta = match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(err) => return path_error(&args.path, err),
        };
        if !meta.is_file() {
            return Result::error(
                CODE_BINARY,
                format!("read_image: {:?} is not a regular file", args.path),
            );
        }
        if meta.len() > MAX_IMAGE_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "read_image: {:?} is {} bytes, above the {} byte limit; downscale it first",
                    args.path,
                    meta.len(),
                    MAX_IMAGE_BYTES
                ),
            );
        }

        let media_type = match sniff_media_type(&absolute) {
            Some(media_type) => media_type,
            None => {
                return Result::error(
                    CODE_BINARY,
                    format!(
                        "read_image: {:?} does not look like an image (want one of {}); use fs_read for text",
                        args.path,
                        ALLOWED_MEDIA_TYPES.join(", ")
                    ),
                )
            }
        };

        let inside = crate::path::rel(&call.workspace, &absolute);
        let outside = inside.is_none();
        let image_path = inside.unwrap_or_else(|| crate::path::absolute_display(&absolute));
        let want_ocr = args.ocr.unwrap_or(false);
        if args.lang.is_some() && !want_ocr {
            return Result::error(ERR_BAD_ARGS, "read_image: lang requires ocr:true");
        }
        if want_ocr {
            let lang = match validate_ocr_lang(args.lang.as_deref().unwrap_or(DEFAULT_OCR_LANG)) {
                Ok(lang) => lang,
                Err(result) => return result,
            };
            let ocr = match run_ocr(&absolute, lang) {
                Ok(ocr) => ocr,
                Err(result) => return result,
            };
            let mut result = Result::ok(format!(
                "read_image: {image_path} ({media_type}, {} bytes)\n{}",
                meta.len(),
                format_ocr_result(&ocr)
            ))
            .with_meta("imagePath", json!(image_path))
            .with_meta("mediaType", json!(media_type))
            .with_meta("bytes", json!(meta.len()))
            .with_meta("ocrLanguage", json!(lang))
            .with_meta("ocrLines", json!(ocr.lines.len()))
            .with_meta("ocrWords", json!(ocr.words))
            .with_meta("ocrTextChars", json!(ocr.chars))
            .with_meta("ocrTruncated", json!(ocr.truncated));
            if let Some(confidence) = ocr.mean_confidence {
                result = result.with_meta("ocrMeanConfidence", json!(confidence));
            }
            if outside {
                result = result.with_meta("outsideWorkspace", json!(true));
            }
            return result;
        }

        let data = match fs::read(&absolute) {
            Ok(data) => data,
            Err(err) => return path_error(&args.path, err),
        };

        // The output line is what a later turn re-reads: it names the file, so the
        // hook can find it again without the bytes being anywhere in the log.
        let mut result = Result::ok(format!(
            "read_image: {image_path} ({media_type}, {} bytes)",
            data.len()
        ))
        .with_meta("imagePath", json!(image_path))
        .with_meta("mediaType", json!(media_type))
        .with_meta("bytes", json!(data.len() as u64));
        if outside {
            // This flag is written by the host after an approved escalation; it
            // is not a model argument. The history hook only follows an
            // absolute imagePath when the result carries it.
            result = result.with_meta("outsideWorkspace", json!(true));
        }
        result.with_parts(vec![h_agent_llm::ContentPart::image(media_type, data)])
    }
}

#[cfg(test)]
thread_local! {
    static TEST_OCR_CMD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_OCR_STDOUT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn ocr_template() -> String {
    #[cfg(test)]
    if let Some(template) = TEST_OCR_CMD.with(|slot| slot.borrow().clone()) {
        return template;
    }
    std::env::var("H_AGENT_OCR_CMD")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| OCR_TEMPLATE.to_string())
}

fn validate_ocr_lang(lang: &str) -> std::result::Result<&str, Result> {
    let trimmed = lang.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '_' | '-' | '.'))
    {
        return Err(Result::error(
            ERR_BAD_ARGS,
            "read_image: lang must be a Tesseract language code such as \"eng\" or \"eng+chi_sim\"",
        ));
    }
    Ok(trimmed)
}

fn build_ocr_command(
    template: &str,
    input: &str,
    lang: &str,
) -> std::result::Result<(String, Vec<String>), String> {
    let mut words = template.split_whitespace();
    let Some(program) = words.next() else {
        return Err(
            "read_image: OCR command is empty; install Tesseract or set H_AGENT_OCR_CMD (with {input})"
                .to_string(),
        );
    };
    if !template.contains("{input}") {
        return Err(
            "read_image: H_AGENT_OCR_CMD must contain {input} so the image path is passed explicitly"
                .to_string(),
        );
    }
    let args = words
        .map(|word| word.replace("{input}", input).replace("{lang}", lang))
        .collect();
    Ok((program.to_string(), args))
}

#[derive(Debug, Clone, PartialEq)]
struct OcrLine {
    page: u32,
    text: String,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    confidence: Option<f64>,
    words: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct OcrText {
    lines: Vec<OcrLine>,
    words: usize,
    chars: usize,
    mean_confidence: Option<f64>,
    truncated: bool,
}

struct OcrLineBuilder {
    page: u32,
    text: String,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    confidence_sum: f64,
    confidence_count: usize,
    words: usize,
}

impl OcrLineBuilder {
    fn new(page: u32) -> Self {
        Self {
            page,
            text: String::new(),
            left: i32::MAX,
            top: i32::MAX,
            right: i32::MIN,
            bottom: i32::MIN,
            confidence_sum: 0.0,
            confidence_count: 0,
            words: 0,
        }
    }

    fn push(
        &mut self,
        text: &str,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        confidence: Option<f64>,
    ) {
        append_ocr_word(&mut self.text, text);
        self.left = self.left.min(left);
        self.top = self.top.min(top);
        self.right = self.right.max(left.saturating_add(width));
        self.bottom = self.bottom.max(top.saturating_add(height));
        if let Some(confidence) = confidence {
            self.confidence_sum += confidence;
            self.confidence_count += 1;
        }
        self.words += 1;
    }

    fn finish(self) -> (OcrLine, f64, usize) {
        let line_confidence = if self.confidence_count > 0 {
            Some(round_confidence(
                self.confidence_sum / self.confidence_count as f64,
            ))
        } else {
            None
        };
        let confidence_sum = self.confidence_sum;
        let confidence_count = self.confidence_count;
        (
            OcrLine {
                page: self.page,
                text: self.text,
                left: self.left,
                top: self.top,
                right: self.right,
                bottom: self.bottom,
                confidence: line_confidence,
                words: self.words,
            },
            confidence_sum,
            confidence_count,
        )
    }
}

fn round_confidence(value: f64) -> f64 {
    (value.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

/// Join Tesseract words inside one line. Tesseract emits one "word" per CJK
/// token, so putting spaces between CJK tokens would invent gaps that are not
/// in the image.
fn append_ocr_word(text: &mut String, word: &str) {
    if !text.is_empty() {
        let previous = text.chars().last().unwrap_or(' ');
        let next = word.chars().next().unwrap_or(' ');
        if !is_cjk(previous) && !is_cjk(next) {
            text.push(' ');
        }
    }
    text.push_str(word);
}

/// Parse Tesseract's TSV (`tesseract <image> stdout -l <lang> tsv`).
///
/// Only word rows (level 5) are used: each line's text joins its words, its box
/// is the union of their boxes, and its confidence is the mean of words that
/// report a non-negative confidence. A header without words is a valid empty
/// result (a blank image); output without the header is rejected so arbitrary
/// text is never mistaken for OCR coordinates.
fn parse_ocr_tsv(stdout: &str) -> std::result::Result<OcrText, &'static str> {
    let mut raw_lines = stdout
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.trim_end_matches('\r'));
    let header = loop {
        match raw_lines.next() {
            Some(line) if line.trim().is_empty() => continue,
            Some(line) => break line,
            None => return Err("empty output"),
        }
    };
    let columns: Vec<&str> = header.split('\t').map(str::trim).collect();
    if columns.len() < 12 || columns[0] != "level" || columns[6] != "left" || columns[11] != "text"
    {
        return Err("expected a Tesseract TSV header (level ... left ... text)");
    }

    let mut builders: Vec<(u32, u32, u32, u32, OcrLineBuilder)> = Vec::new();
    for raw in raw_lines {
        let columns: Vec<&str> = raw.split('\t').collect();
        if columns.len() < 12 || columns[0].trim() != "5" {
            continue;
        }
        let text = columns[11..].join("\t");
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let (
            Ok(page),
            Ok(block),
            Ok(paragraph),
            Ok(line),
            Ok(left),
            Ok(top),
            Ok(width),
            Ok(height),
        ) = (
            columns[1].trim().parse::<u32>(),
            columns[2].trim().parse::<u32>(),
            columns[3].trim().parse::<u32>(),
            columns[4].trim().parse::<u32>(),
            columns[6].trim().parse::<i32>(),
            columns[7].trim().parse::<i32>(),
            columns[8].trim().parse::<i32>(),
            columns[9].trim().parse::<i32>(),
        )
        else {
            continue;
        };
        let confidence = columns[10]
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0);
        let same_line = builders
            .last()
            .is_some_and(|(p, b, pa, l, _)| (*p, *b, *pa, *l) == (page, block, paragraph, line));
        if !same_line {
            builders.push((page, block, paragraph, line, OcrLineBuilder::new(page)));
        }
        let Some((_, _, _, _, builder)) = builders.last_mut() else {
            continue;
        };
        builder.push(text, left, top, width, height, confidence);
    }

    let mut all_lines = Vec::with_capacity(builders.len());
    let mut confidence_sum = 0.0;
    let mut confidence_count = 0usize;
    for (_, _, _, _, builder) in builders {
        let (line, sum, count) = builder.finish();
        confidence_sum += sum;
        confidence_count += count;
        all_lines.push(line);
    }
    let mean_confidence = if confidence_count > 0 {
        Some(round_confidence(confidence_sum / confidence_count as f64))
    } else {
        None
    };

    let mut kept = Vec::new();
    let mut chars = 0usize;
    let mut truncated = false;
    for line in all_lines {
        let count = line.text.chars().count();
        if chars + count > MAX_OCR_CHARS {
            let remaining = MAX_OCR_CHARS.saturating_sub(chars);
            if remaining > 0 {
                let mut clipped = line;
                clipped.text = clipped.text.chars().take(remaining).collect();
                chars += remaining;
                kept.push(clipped);
            }
            truncated = true;
            break;
        }
        chars += count;
        kept.push(line);
    }
    let words = kept.iter().map(|line| line.words).sum();
    Ok(OcrText {
        lines: kept,
        words,
        chars,
        mean_confidence,
        truncated,
    })
}

fn format_ocr_result(ocr: &OcrText) -> String {
    let mut out = format!("[ocr] {} line(s), {} word(s)", ocr.lines.len(), ocr.words);
    if let Some(confidence) = ocr.mean_confidence {
        out.push_str(&format!(", mean confidence {confidence:.1}"));
    }
    if ocr.truncated {
        out.push_str(&format!(", truncated at {MAX_OCR_CHARS} chars"));
    }
    out.push('\n');
    if ocr.lines.is_empty() {
        out.push_str("no text recognized");
        return out;
    }
    for line in &ocr.lines {
        let confidence = line
            .confidence
            .map(|value| format!("{value:.1}"))
            .unwrap_or_else(|| "n/a".to_string());
        out.push_str(&format!(
            "- [page {}, box {},{} {}x{}, conf {}, {} word(s)] {}\n",
            line.page,
            line.left,
            line.top,
            line.right.saturating_sub(line.left),
            line.bottom.saturating_sub(line.top),
            confidence,
            line.words,
            line.text
        ));
    }
    out.trim_end().to_string()
}

fn parse_ocr_stdout(stdout: &str) -> std::result::Result<OcrText, Result> {
    if stdout.trim().is_empty() {
        return Err(Result::error(
            CODE_OCR_FAILED,
            "read_image: OCR command returned no output; expected Tesseract TSV on stdout",
        ));
    }
    parse_ocr_tsv(stdout).map_err(|reason| {
        Result::error(
            CODE_OCR_FAILED,
            format!(
                "read_image: OCR command output is not Tesseract TSV ({reason}); use a command that prints TSV, e.g. \"tesseract {{input}} stdout -l {{lang}} tsv\""
            ),
        )
    })
}

fn run_ocr(path: &Path, lang: &str) -> std::result::Result<OcrText, Result> {
    #[cfg(test)]
    if let Some(stdout) = TEST_OCR_STDOUT.with(|slot| slot.borrow().clone()) {
        return parse_ocr_stdout(&stdout);
    }
    let template = ocr_template();
    let (program, args) = build_ocr_command(&template, &path.display().to_string(), lang)
        .map_err(|message| Result::error(CODE_OCR_UNAVAILABLE, message))?;
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(Duration::from_secs(120))
        .max_output_bytes(MAX_OCR_OUTPUT_BYTES);
    let result = match h_agent_exec::Pipe.run(command) {
        Ok(result) => result,
        Err(error) => {
            return Err(Result::error(
                CODE_OCR_UNAVAILABLE,
                format!(
                    "read_image: cannot run OCR command: {}; install Tesseract or set H_AGENT_OCR_CMD (with {{input}} where the image path goes, e.g. \"tesseract {{input}} stdout -l {{lang}} tsv\")",
                    error.message()
                ),
            ));
        }
    };
    if result.truncated {
        return Err(Result::error(
            CODE_OCR_FAILED,
            format!(
                "read_image: OCR command output exceeded {MAX_OCR_OUTPUT_BYTES} bytes; use a smaller image or a TSV-only command"
            ),
        ));
    }
    if result.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stderr: String = stderr.trim().chars().take(500).collect();
        return Err(Result::error(
            CODE_OCR_FAILED,
            format!(
                "read_image: OCR command failed with exit {}: {stderr}",
                result.exit_code
            ),
        ));
    }
    let stdout = String::from_utf8_lossy(&result.stdout);
    parse_ocr_stdout(&stdout)
}

fn path_error(path: &str, err: std::io::Error) -> Result {
    match err.kind() {
        std::io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("read_image: {path:?} not found"))
        }
        std::io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("read_image: {path:?}: permission denied"),
        ),
        _ => Result::error(CODE_IO_ERROR, format!("read_image: {path:?}: {err}")),
    }
}

/// Detect the image family from the first bytes.
///
/// Chosen over trusting the extension because the extension is a claim the model
/// can get wrong, and a wrong `media_type` is a rejected request rather than a
/// degraded one. Only formats on the allowlist are reported, so this doubles as
/// the "is this an image at all" answer.
pub fn sniff_media_type(path: &Path) -> Option<&'static str> {
    let bytes = fs::read(path).ok()?;
    sniff_media_type_bytes(&bytes)
}

/// Detect the image family from bytes already in hand.
///
/// The remote `read_image` transfers the body before it can sniff it, so the
/// decision has to be made on a slice; the local tool is a thin wrapper around
/// this same table so the two cannot disagree about what counts as an image.
pub fn sniff_media_type_bytes(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] => "image/bmp",
        [b'I', b'I', 0x2A, 0x00, ..] | [b'M', b'M', 0x00, 0x2A, ..] => "image/tiff",
        [0x00, 0x00, 0x01, 0x00, ..] => "image/x-icon",
        // WebP is `RIFF....WEBP`; the fourcc sits at offset 8.
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::CODE_OUTSIDE_WORKSPACE;

    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-read-image-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        dir
    }

    fn call(dir: &Path, path: &str) -> Call {
        Call::new(
            "c1",
            "read_image",
            json!({"path": path}),
            dir.to_string_lossy().to_string(),
        )
    }

    #[test]
    fn a_png_becomes_one_image_part_and_the_output_names_it() {
        let dir = scratch("png");
        fs::write(dir.join("shot.png"), PNG).expect("write");
        let result = ReadImageTool.call(call(&dir, "shot.png"));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "read_image: shot.png (image/png, 8 bytes)");
        assert_eq!(result.parts.len(), 1);
        match &result.parts[0] {
            h_agent_llm::ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data.as_slice(), PNG);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
        // The metadata a later turn needs to find the file again.
        assert_eq!(result.meta.get("imagePath").unwrap(), &json!("shot.png"));
        assert_eq!(result.meta.get("bytes").unwrap(), &json!(8));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_line_carries_no_bytes() {
        // The result is what the loop writes into the log; parts are `serde(skip)`.
        let dir = scratch("log");
        fs::write(dir.join("shot.png"), PNG).expect("write");
        let result = ReadImageTool.call(call(&dir, "shot.png"));
        let encoded = serde_json::to_string(&result).expect("serialize");
        assert!(
            !encoded.contains("iVBOR"),
            "base64 leaked into the result: {encoded}"
        );
        assert!(!encoded.contains("\"parts\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_extension_with_image_bytes_is_read() {
        // The sniff decides, not the name: a PNG saved as `.dat` is still a PNG.
        let dir = scratch("sniff");
        fs::write(dir.join("mystery.dat"), PNG).expect("write");
        let result = ReadImageTool.call(call(&dir, "mystery.dat"));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("image/png"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_named_image_that_is_really_text_is_refused_with_a_usable_next_step() {
        let dir = scratch("text");
        fs::write(dir.join("fake.png"), b"not a picture at all").expect("write");
        let result = ReadImageTool.call(call(&dir, "fake.png"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        assert!(result.output.contains("use fs_read for text"));
        assert!(result.parts.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_above_the_limit_is_refused_before_being_read() {
        let dir = scratch("big");
        let mut data = Vec::from(PNG);
        data.resize((MAX_IMAGE_BYTES + 1) as usize, 0);
        fs::write(dir.join("big.png"), &data).expect("write");
        let result = ReadImageTool.call(call(&dir, "big.png"));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("downscale it first"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_outside_the_workspace_is_refused_before_being_opened() {
        let dir = scratch("outside");
        let result = ReadImageTool.call(call(&dir, "../elsewhere.png"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_OUTSIDE_WORKSPACE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_outside_image_needs_approval_and_is_still_remembered() {
        use crate::builtin::fs::CODE_ESCALATION;

        let root = scratch("outside-approved");
        let workspace = root.join("ws");
        fs::create_dir_all(&workspace).expect("workspace");
        let outside = root.join("secret.png");
        fs::write(&outside, PNG).expect("image");
        let path = outside.to_string_lossy().to_string();

        let request = || {
            Call::new(
                "c1",
                "read_image",
                json!({"path": path, "escalate": true}),
                workspace.to_string_lossy().to_string(),
            )
        };
        let refused = ReadImageTool.call(request());
        assert!(refused.is_error);
        assert_eq!(refused.code, CODE_ESCALATION);
        assert!(refused.output.contains("escalation requested"));

        let mut approved = request();
        approved.approved_escalation = true;
        let result = ReadImageTool.call(approved);
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.parts.len(), 1);
        assert_eq!(result.meta.get("outsideWorkspace").unwrap(), &json!(true));
        assert_eq!(
            result.meta.get("imagePath").unwrap(),
            &json!(crate::path::absolute_display(&outside))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_file_says_so_with_not_found() {
        let dir = scratch("missing");
        let result = ReadImageTool.call(call(&dir, "nope.png"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_FOUND);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_is_not_a_file() {
        let dir = scratch("dir");
        fs::create_dir_all(dir.join("pictures")).expect("create");
        let result = ReadImageTool.call(call(&dir, "pictures"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sniff_recognises_every_allowed_family() {
        assert_eq!(sniff_media_type_bytes(&PNG), Some("image/png"));
        assert_eq!(
            sniff_media_type_bytes(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(
            sniff_media_type_bytes(&[b'G', b'I', b'F', b'8', 0x39, 0x61]),
            Some("image/gif")
        );
        assert_eq!(
            sniff_media_type_bytes(&[b'B', b'M', 0, 0]),
            Some("image/bmp")
        );
        assert_eq!(
            sniff_media_type_bytes(&[b'I', b'I', 0x2A, 0x00]),
            Some("image/tiff")
        );
        assert_eq!(
            sniff_media_type_bytes(&[0x00, 0x00, 0x01, 0x00]),
            Some("image/x-icon")
        );
        assert_eq!(
            sniff_media_type_bytes(&[b'R', b'I', b'F', b'F', 0, 0, 0, 0, b'W', b'E', b'B', b'P']),
            Some("image/webp")
        );
        assert_eq!(sniff_media_type_bytes(b"hello"), None);
    }

    const OCR_TSV: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
1\t1\t0\t0\t0\t0\t0\t0\t400\t200\t-1\t\n\
4\t1\t1\t1\t1\t0\t10\t20\t100\t20\t-1\t\n\
5\t1\t1\t1\t1\t1\t10\t20\t40\t20\t90.0\tHello\n\
5\t1\t1\t1\t1\t2\t55\t20\t40\t20\t80.0\tworld\n\
5\t1\t1\t1\t2\t1\t12\t50\t60\t20\t70.0\t你好\n\
5\t1\t1\t1\t2\t2\t80\t50\t60\t20\t-1\t世界\n";

    struct OcrTemplateOverride(Option<String>);

    impl OcrTemplateOverride {
        fn set(value: &str) -> Self {
            Self(TEST_OCR_CMD.with(|slot| slot.replace(Some(value.to_string()))))
        }
    }

    impl Drop for OcrTemplateOverride {
        fn drop(&mut self) {
            TEST_OCR_CMD.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }

    struct OcrStdoutOverride(Option<String>);

    impl OcrStdoutOverride {
        fn set(value: &str) -> Self {
            Self(TEST_OCR_STDOUT.with(|slot| slot.replace(Some(value.to_string()))))
        }
    }

    impl Drop for OcrStdoutOverride {
        fn drop(&mut self) {
            TEST_OCR_STDOUT.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }

    #[test]
    fn ocr_tsv_parses_lines_boxes_and_confidence() {
        let parsed = parse_ocr_tsv(OCR_TSV).expect("sample TSV parses");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.words, 4);
        assert_eq!(
            parsed.chars,
            "Hello world".chars().count() + "你好世界".chars().count()
        );
        assert!(!parsed.truncated);
        assert_eq!(parsed.mean_confidence, Some(80.0));

        let first = &parsed.lines[0];
        assert_eq!(first.page, 1);
        assert_eq!(first.text, "Hello world");
        assert_eq!(
            (first.left, first.top, first.right, first.bottom),
            (10, 20, 95, 40)
        );
        assert_eq!(first.confidence, Some(85.0));
        assert_eq!(first.words, 2);

        let second = &parsed.lines[1];
        assert_eq!(
            second.text, "你好世界",
            "CJK tokens join without invented spaces"
        );
        assert_eq!(
            (second.left, second.top, second.right, second.bottom),
            (12, 50, 140, 70)
        );
        assert_eq!(second.confidence, Some(70.0));
        assert_eq!(second.words, 2);
    }

    #[test]
    fn ocr_tsv_rejects_non_tsv_and_accepts_a_header_without_words() {
        assert!(parse_ocr_tsv("Hello\nworld").is_err());
        assert!(parse_ocr_tsv("").is_err());
        let header = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n";
        let empty = parse_ocr_tsv(header).expect("header-only output is valid");
        assert!(empty.lines.is_empty());
        assert_eq!(empty.words, 0);
        assert_eq!(empty.mean_confidence, None);
        assert!(!empty.truncated);
        assert_eq!(
            format_ocr_result(&empty),
            "[ocr] 0 line(s), 0 word(s)\nno text recognized"
        );
    }

    #[test]
    fn ocr_tsv_truncates_at_the_text_budget() {
        let header = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n";
        let long = "a".repeat(30_000);
        let long_again = "b".repeat(30_000);
        let tsv = format!(
            "{header}5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t95\t{long}\n\
5\t1\t1\t1\t2\t1\t0\t20\t10\t10\t95\t{long_again}\n"
        );
        let parsed = parse_ocr_tsv(&tsv).expect("long TSV parses");
        assert!(parsed.truncated);
        assert_eq!(parsed.chars, MAX_OCR_CHARS);
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text.chars().count(), 30_000);
        assert_eq!(parsed.lines[1].text.chars().count(), MAX_OCR_CHARS - 30_000);
    }

    #[test]
    fn ocr_template_needs_input_and_replaces_lang() {
        let (program, args) = build_ocr_command(OCR_TEMPLATE, "/tmp/a.png", "eng+chi_sim")
            .expect("default template builds");
        assert_eq!(program, "tesseract");
        assert_eq!(
            args,
            vec!["/tmp/a.png", "stdout", "-l", "eng+chi_sim", "tsv"]
        );
        let missing =
            build_ocr_command("echo {lang}", "/tmp/a.png", "eng").expect_err("no {input}");
        assert!(missing.contains("{input}"), "{missing}");
        let empty = build_ocr_command("   ", "/tmp/a.png", "eng").expect_err("empty template");
        assert!(empty.contains("empty"), "{empty}");
    }

    #[test]
    fn ocr_requires_lang_only_with_ocr_and_a_valid_code() {
        let dir = scratch("ocr-lang");
        fs::write(dir.join("shot.png"), PNG).expect("write");
        let without_ocr =
            ReadImageTool.call(call_json(&dir, json!({"path": "shot.png", "lang": "eng"})));
        assert!(without_ocr.is_error);
        assert_eq!(without_ocr.code, ERR_BAD_ARGS);
        assert!(without_ocr.output.contains("requires ocr:true"));
        let long = "a".repeat(65);
        for bad in ["", "eng chi", "eng;rm", long.as_str()] {
            let result = ReadImageTool.call(call_json(
                &dir,
                json!({"path": "shot.png", "ocr": true, "lang": bad}),
            ));
            assert!(result.is_error, "{bad:?}: {}", result.output);
            assert_eq!(result.code, ERR_BAD_ARGS, "{bad:?}: {}", result.output);
            assert!(result.output.contains("lang must be"), "{}", result.output);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_ocr_engine_is_named_not_faked() {
        let dir = scratch("ocr-missing");
        fs::write(dir.join("shot.png"), PNG).expect("write");
        let _engine = OcrTemplateOverride::set("agent-no-such-ocr {input} {lang}");
        let result = ReadImageTool.call(call_json(&dir, json!({"path": "shot.png", "ocr": true})));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_OCR_UNAVAILABLE);
        assert!(result.output.contains("Tesseract"), "{}", result.output);
        assert!(
            result.output.contains("H_AGENT_OCR_CMD"),
            "{}",
            result.output
        );
        assert!(result.parts.is_empty());

        let _no_input = OcrTemplateOverride::set("echo {lang}");
        let refused = ReadImageTool.call(call_json(&dir, json!({"path": "shot.png", "ocr": true})));
        assert!(refused.is_error);
        assert_eq!(refused.code, CODE_OCR_UNAVAILABLE);
        assert!(refused.output.contains("{input}"), "{}", refused.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_refuses_non_images_before_running_the_engine() {
        let dir = scratch("ocr-text");
        fs::write(dir.join("fake.png"), b"not an image").expect("write");
        let _engine = OcrTemplateOverride::set("agent-no-such-ocr {input} {lang}");
        let result = ReadImageTool.call(call_json(&dir, json!({"path": "fake.png", "ocr": true})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        assert!(result.output.contains("does not look like an image"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_true_returns_structured_lines_without_an_image_part() {
        let dir = scratch("ocr-ok");
        fs::write(dir.join("shot.png"), PNG).expect("write");
        let _stdout = OcrStdoutOverride::set(OCR_TSV);
        let result = ReadImageTool.call(call_json(
            &dir,
            json!({"path": "shot.png", "ocr": true, "lang": "eng+chi_sim"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.parts.is_empty(),
            "ocr mode returns text, not image bytes"
        );
        assert!(result.output.starts_with("read_image: shot.png (image/png, 8 bytes)\n[ocr] 2 line(s), 4 word(s), mean confidence 80.0"), "{}", result.output);
        assert!(
            result
                .output
                .contains("- [page 1, box 10,20 85x20, conf 85.0, 2 word(s)] Hello world"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("- [page 1, box 12,50 128x20, conf 70.0, 2 word(s)] 你好世界"),
            "{}",
            result.output
        );
        assert_eq!(
            result.meta.get("ocrLanguage").unwrap(),
            &json!("eng+chi_sim")
        );
        assert_eq!(result.meta.get("ocrLines").unwrap(), &json!(2));
        assert_eq!(result.meta.get("ocrWords").unwrap(), &json!(4));
        assert_eq!(result.meta.get("ocrTruncated").unwrap(), &json!(false));
        assert_eq!(result.meta.get("ocrMeanConfidence").unwrap(), &json!(80.0));
        assert_eq!(result.meta.get("ocrTextChars").unwrap(), &json!(15));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_failure_and_bad_output_have_explicit_codes() {
        let empty = parse_ocr_stdout("").expect_err("empty output is an error");
        assert_eq!(empty.code, CODE_OCR_FAILED);
        assert!(empty.output.contains("Tesseract TSV"), "{}", empty.output);
        let garbage = parse_ocr_stdout("plain text, not TSV").expect_err("garbage is an error");
        assert_eq!(garbage.code, CODE_OCR_FAILED);
        assert!(
            garbage.output.contains("not Tesseract TSV"),
            "{}",
            garbage.output
        );
    }

    fn call_json(dir: &Path, args: serde_json::Value) -> Call {
        Call::new("c1", "read_image", args, dir.to_string_lossy().to_string())
    }

    /// The sniff, applied to bytes rather than to a path.
    fn sniff_media_type_bytes(bytes: &[u8]) -> Option<&'static str> {
        Some(match bytes {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            [b'B', b'M', ..] => "image/bmp",
            [b'I', b'I', 0x2A, 0x00, ..] | [b'M', b'M', 0x00, 0x2A, ..] => "image/tiff",
            [0x00, 0x00, 0x01, 0x00, ..] => "image/x-icon",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
            _ => return None,
        })
    }
}
