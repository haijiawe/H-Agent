//! `image_gen`: first-class local image generation and editing adapter.
//!
//! The harness bundles no image model. This tool validates the prompt and output
//! path, hands an operator-supplied local command (`H_AGENT_IMAGE_CMD`) an
//! explicit argument vector, and only publishes the result after checking that
//! the engine actually wrote a recognized image. Nothing here calls a cloud
//! service: the command is the only model boundary, and an unset command means
//! the tool is not registered at all.
//!
//! A missing command or a launcher that cannot start fails with
//! `image_unavailable`; a non-zero exit, timeout, oversized output or invalid
//! image bytes fails with `image_failed`. Editing takes an optional source image
//! through `input`; the template's `{input}` placeholder is then mandatory.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::builtin::fs::CODE_BINARY;
use crate::builtin::image::sniff_media_type_bytes;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

/// No image command is configured on this machine.
pub const CODE_IMAGE_UNAVAILABLE: &str = "image_unavailable";
/// The image command ran but failed, timed out, printed too much, or wrote no valid image.
pub const CODE_IMAGE_FAILED: &str = "image_failed";
/// The target path already exists and `overwrite: true` was not passed.
pub const CODE_IMAGE_EXISTS: &str = "image_exists";

/// A source image for editing is capped like `read_image`.
const MAX_INPUT_BYTES: u64 = 8 << 20;
/// An engine's output image is capped before it is adopted into the workspace.
const MAX_OUTPUT_BYTES: u64 = 64 << 20;
/// One engine's stdout cap; it is used as a short status line, not as the image.
const MAX_ENGINE_OUTPUT_BYTES: usize = 4 << 20;
/// Prompt length limit; long prompts are clipped by the model's own context long before this.
const MAX_PROMPT_CHARS: usize = 4_000;
/// Negative prompt length limit.
const MAX_NEGATIVE_CHARS: usize = 2_000;
/// Default and allowed image side lengths.
const DEFAULT_SIDE: u32 = 1024;
const MIN_SIDE: u32 = 64;
const MAX_SIDE: u32 = 4_096;
/// Per-engine invocation deadline.
const ENGINE_TIMEOUT: Duration = Duration::from_secs(300);
/// Output report cap for a single line of command text.
const MAX_REPORT_DETAIL_CHARS: usize = 1_000;

#[derive(Deserialize)]
struct ImageGenArgs {
    /// What to draw, or how to change the source image.
    prompt: String,
    /// Output image, workspace-relative, ending in .png/.jpg/.jpeg/.webp.
    path: String,
    /// Optional source image for editing.
    #[serde(default)]
    input: Option<String>,
    #[serde(default)]
    negative_prompt: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    seed: Option<u64>,
    /// Replace an existing output path instead of refusing.
    #[serde(default)]
    overwrite: bool,
}

pub struct ImageGenTool;

impl Tool for ImageGenTool {
    /// The engine is an outside program and its report is untrusted text.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "image_gen".into(),
            description: "Generate or edit a local image with a local image command. The command \
                 comes from H_AGENT_IMAGE_CMD and must contain {prompt} and {path} (the output \
                 file path); optional {input}, {negative}, {width}, {height} and {seed} \
                 placeholders are filled when the matching arguments or defaults exist. When \
                 editing, pass input and the template must contain {input}. The output is \
                 written transactionally through a temporary file and must sniff as a real \
                 image; .png/.jpg/.jpeg/.webp are accepted. Missing engine fails with \
                 image_unavailable; a failed/timed-out/oversized or non-image result fails \
                 with image_failed. Paths are workspace-relative. Example: \
                 {\"prompt\":\"a red fox in snow\",\"path\":\"art/fox.png\"}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "prompt":{"type":"string","description":"What to generate, or how to edit the source image."},
                    "path":{"type":"string","description":"Output image path relative to the workspace root; must end with .png, .jpg, .jpeg or .webp."},
                    "input":{"type":"string","description":"Optional source image path for editing; requires {input} in H_AGENT_IMAGE_CMD."},
                    "negative_prompt":{"type":"string","description":"Optional negative prompt, substituted into {negative}."},
                    "width":{"type":"integer","minimum":64,"maximum":4096,"description":"Output width in pixels; default 1024."},
                    "height":{"type":"integer","minimum":64,"maximum":4096,"description":"Output height in pixels; default 1024."},
                    "seed":{"type":"integer","minimum":0,"description":"Optional seed substituted into {seed}."},
                    "overwrite":{"type":"boolean","description":"Replace an existing output file instead of failing with image_exists."}
                },
                "required":["prompt","path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ImageGenArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let prompt = match validate_prompt(&args.prompt) {
            Ok(prompt) => prompt,
            Err(result) => return result,
        };
        let negative = match validate_negative(args.negative_prompt.as_deref()) {
            Ok(negative) => negative,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "image_gen: path is required (a path relative to the workspace root)",
            );
        }
        let output = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !has_image_extension(&output) {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "image_gen: {:?} must end with .png, .jpg, .jpeg or .webp",
                    args.path
                ),
            );
        }
        let width = match validate_side(args.width, "width") {
            Ok(side) => side,
            Err(result) => return result,
        };
        let height = match validate_side(args.height, "height") {
            Ok(side) => side,
            Err(result) => return result,
        };
        if output.exists() {
            if !output.is_file() {
                return Result::error(
                    CODE_IMAGE_EXISTS,
                    format!(
                        "image_gen: {} exists and is not a regular file",
                        output.display()
                    ),
                );
            }
            if !args.overwrite {
                return Result::error(
                    CODE_IMAGE_EXISTS,
                    format!(
                        "image_gen: {} already exists; pass overwrite: true if replacing it is intended",
                        output.display()
                    ),
                );
            }
        }

        let input = match args.input.as_deref() {
            Some(raw) if !raw.trim().is_empty() => match validate_input(&call, raw) {
                Ok(path) => Some(path),
                Err(result) => return result,
            },
            Some(_) => {
                return Result::error(ERR_BAD_ARGS, "image_gen: input must not be empty");
            }
            None => None,
        };

        let template = match image_template() {
            Ok(template) => template,
            Err(result) => return result,
        };
        if !template.contains("{prompt}") || !template.contains("{path}") {
            return Result::error(
                CODE_IMAGE_UNAVAILABLE,
                "image_gen: H_AGENT_IMAGE_CMD must contain {prompt} and {path} so the prompt and output file are passed explicitly",
            );
        }
        if template.contains("{input}") && input.is_none() {
            return Result::error(
                ERR_BAD_ARGS,
                "image_gen: H_AGENT_IMAGE_CMD expects {input}; pass input with the source image for editing",
            );
        }
        if input.is_some() && !template.contains("{input}") {
            return Result::error(
                ERR_BAD_ARGS,
                "image_gen: H_AGENT_IMAGE_CMD does not contain {input}; provide an editing command template that accepts the source image",
            );
        }

        let parent = output.parent().map(Path::to_path_buf);
        if let Some(parent) = &parent {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = fs::create_dir_all(parent) {
                    return Result::error(
                        CODE_IO_ERROR,
                        format!(
                            "image_gen: cannot create output directory {}: {error}",
                            parent.display()
                        ),
                    );
                }
            }
        }
        let temp = temporary_output(&output);
        let invocation = Invocation {
            prompt: &prompt,
            output: &temp,
            input: input.as_deref(),
            negative: &negative,
            width,
            height,
            seed: args.seed,
        };
        let report = match run_engine(&template, &invocation) {
            Ok(report) => report,
            Err(result) => {
                cleanup_temp(&temp);
                return result;
            }
        };

        let (bytes, media_type) = match verify_output(&temp) {
            Ok(checked) => checked,
            Err(result) => {
                cleanup_temp(&temp);
                return result;
            }
        };
        if args.overwrite && output.exists() {
            if let Err(error) = fs::remove_file(&output) {
                cleanup_temp(&temp);
                return Result::error(
                    CODE_IO_ERROR,
                    format!(
                        "image_gen: cannot replace existing output {}: {error}",
                        output.display()
                    ),
                );
            }
        }
        if let Err(error) = fs::rename(&temp, &output) {
            cleanup_temp(&temp);
            return Result::error(
                CODE_IO_ERROR,
                format!(
                    "image_gen: cannot publish output {}: {error}",
                    output.display()
                ),
            );
        }

        let display = crate::builtin::fs::display_path(&call, &output);
        let engine = template
            .split_whitespace()
            .next()
            .unwrap_or("image-command");
        let detail = clip_one_line(&report, MAX_REPORT_DETAIL_CHARS);
        let mut body = format!(
            "image_gen: {display} ({media_type}, {bytes} bytes, {width}x{height})\nfile: {}\nengine: {engine}\n",
            output.display()
        );
        if input.is_some() {
            body.push_str("edited: true\n");
        }
        if !detail.is_empty() {
            body.push_str(&format!("engine output: {detail}\n"));
        }
        let mut result = Result::ok(body)
            .with_meta("path", json!(display))
            .with_meta("mediaType", json!(media_type))
            .with_meta("bytes", json!(bytes))
            .with_meta("width", json!(width))
            .with_meta("height", json!(height))
            .with_meta("edited", json!(input.is_some()))
            .with_meta("engine", json!(engine))
            .with_meta("promptChars", json!(prompt.chars().count()));
        if let Some(seed) = args.seed {
            result = result.with_meta("seed", json!(seed));
        }
        result
    }
}

struct Invocation<'a> {
    prompt: &'a str,
    output: &'a Path,
    input: Option<&'a Path>,
    negative: &'a str,
    width: u32,
    height: u32,
    seed: Option<u64>,
}

fn validate_prompt(raw: &str) -> std::result::Result<String, Result> {
    let prompt = raw.trim();
    if prompt.is_empty() {
        return Err(Result::error(ERR_BAD_ARGS, "image_gen: prompt is required"));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("image_gen: prompt is longer than {MAX_PROMPT_CHARS} characters"),
        ));
    }
    Ok(prompt.to_string())
}

fn validate_negative(raw: Option<&str>) -> std::result::Result<String, Result> {
    let negative = raw.unwrap_or("").trim();
    if negative.chars().count() > MAX_NEGATIVE_CHARS {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("image_gen: negative_prompt is longer than {MAX_NEGATIVE_CHARS} characters"),
        ));
    }
    Ok(negative.to_string())
}

fn validate_side(raw: Option<u32>, label: &str) -> std::result::Result<u32, Result> {
    let side = raw.unwrap_or(DEFAULT_SIDE);
    if !(MIN_SIDE..=MAX_SIDE).contains(&side) {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("image_gen: {label} must be between {MIN_SIDE} and {MAX_SIDE} pixels"),
        ));
    }
    Ok(side)
}

fn validate_input(call: &Call, raw: &str) -> std::result::Result<PathBuf, Result> {
    let path = crate::builtin::fs::resolve_path(call, raw)?;
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(error) => {
            return Err(path_error("image_gen input", raw, error));
        }
    };
    if !meta.is_file() {
        return Err(Result::error(
            CODE_BINARY,
            format!("image_gen: input {raw:?} is not a regular file"),
        ));
    }
    if meta.len() > MAX_INPUT_BYTES {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!(
                "image_gen: input {raw:?} is {} bytes, above the {} byte limit",
                meta.len(),
                MAX_INPUT_BYTES
            ),
        ));
    }
    if sniff_head(&path).is_none() {
        return Err(Result::error(
            CODE_BINARY,
            format!(
                "image_gen: input {raw:?} does not look like an image; use read_image to inspect it"
            ),
        ));
    }
    Ok(path)
}

fn has_image_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp")
    )
}

fn temporary_output(output: &Path) -> PathBuf {
    static NONCE: AtomicU64 = AtomicU64::new(1);
    let extension = output
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("png");
    let parent = output.parent().unwrap_or_else(|| Path::new(""));
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let name = format!(".h-agent-image-{}-{nonce}.{extension}", std::process::id());
    let temp = parent.join(name);
    if temp.exists() {
        let _ = fs::remove_file(&temp);
    }
    temp
}

/// Sniff the first 16 bytes instead of loading a multi-megabyte image just to
/// read its magic number.
fn sniff_head(path: &Path) -> Option<&'static str> {
    let mut head = [0u8; 16];
    let mut file = fs::File::open(path).ok()?;
    let read = file.read(&mut head).ok()?;
    sniff_media_type_bytes(&head[..read])
}

fn cleanup_temp(temp: &Path) {
    let _ = fs::remove_file(temp);
}

fn verify_output(path: &Path) -> std::result::Result<(u64, &'static str), Result> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(_) => {
            return Err(Result::error(
                CODE_IMAGE_FAILED,
                "image_gen: the engine reported success but did not write the output image",
            ))
        }
    };
    if !meta.is_file() || meta.len() == 0 {
        return Err(Result::error(
            CODE_IMAGE_FAILED,
            "image_gen: the engine wrote an empty or non-file output",
        ));
    }
    if meta.len() > MAX_OUTPUT_BYTES {
        return Err(Result::error(
            CODE_IMAGE_FAILED,
            format!(
                "image_gen: output is {} bytes, above the {} byte limit",
                meta.len(),
                MAX_OUTPUT_BYTES
            ),
        ));
    }
    let media_type = match sniff_head(path) {
        Some(media_type) => media_type,
        None => {
            return Err(Result::error(
                CODE_IMAGE_FAILED,
                "image_gen: the engine wrote bytes that do not look like an image (want PNG, JPEG, WebP, GIF, BMP, TIFF or ICO)",
            ))
        }
    };
    Ok((meta.len(), media_type))
}

fn run_engine(template: &str, invocation: &Invocation<'_>) -> std::result::Result<String, Result> {
    #[cfg(test)]
    {
        if let Some(code) = TEST_IMAGE_EXIT.with(|slot| *slot.borrow()) {
            record_invocation(invocation);
            return Err(Result::error(
                CODE_IMAGE_FAILED,
                format!("image_gen: image command failed with exit {code}"),
            ));
        }
        if let Some(bytes) = TEST_IMAGE_WRITE.with(|slot| slot.borrow().clone()) {
            record_invocation(invocation);
            if let Err(error) = fs::write(invocation.output, &bytes) {
                return Err(Result::error(
                    CODE_IO_ERROR,
                    format!("image_gen: test engine could not write: {error}"),
                ));
            }
            let stdout = TEST_IMAGE_STDOUT
                .with(|slot| slot.borrow().clone())
                .unwrap_or_default();
            return Ok(stdout);
        }
    }

    let (program, args) = build_command(template, invocation)
        .map_err(|message| Result::error(CODE_IMAGE_UNAVAILABLE, message))?;
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(ENGINE_TIMEOUT)
        .max_output_bytes(MAX_ENGINE_OUTPUT_BYTES);
    let result = match h_agent_exec::Pipe.run(command) {
        Ok(result) => result,
        Err(error) => {
            return Err(Result::error(
                CODE_IMAGE_UNAVAILABLE,
                format!(
                    "image_gen: cannot run image command: {}; set H_AGENT_IMAGE_CMD with {{prompt}} and {{path}}",
                    error.message()
                ),
            ))
        }
    };
    if result.truncated {
        return Err(Result::error(
            CODE_IMAGE_FAILED,
            format!("image_gen: image command output exceeded {MAX_ENGINE_OUTPUT_BYTES} bytes"),
        ));
    }
    if result.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stderr: String = stderr.trim().chars().take(500).collect();
        return Err(Result::error(
            CODE_IMAGE_FAILED,
            format!(
                "image_gen: image command failed with exit {}: {stderr}",
                result.exit_code
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
}

fn build_command(
    template: &str,
    invocation: &Invocation<'_>,
) -> std::result::Result<(String, Vec<String>), String> {
    let mut words = template.split_whitespace();
    let Some(program) = words.next() else {
        return Err(
            "image_gen: H_AGENT_IMAGE_CMD is empty; configure a local image command with {prompt} and {path}"
                .to_string(),
        );
    };
    if !template.contains("{prompt}") || !template.contains("{path}") {
        return Err("image_gen: H_AGENT_IMAGE_CMD must contain {prompt} and {path}".to_string());
    }
    let output = invocation.output.display().to_string();
    let input = invocation
        .input
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let seed = invocation
        .seed
        .map(|seed| seed.to_string())
        .unwrap_or_default();
    let values = [
        ("{prompt}", invocation.prompt.to_string()),
        ("{path}", output),
        ("{input}", input),
        ("{negative}", invocation.negative.to_string()),
        ("{width}", invocation.width.to_string()),
        ("{height}", invocation.height.to_string()),
        ("{seed}", seed),
    ];
    let args = words.map(|word| expand_word(word, &values)).collect();
    Ok((program.to_string(), args))
}

/// Expand one template word in a single pass so a prompt containing literal
/// `{path}` or `{negative}` text is never rewritten a second time.
fn expand_word(word: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(index) = rest.find('{') {
        out.push_str(&rest[..index]);
        let tail = &rest[index..];
        if let Some((placeholder, value)) = values
            .iter()
            .find(|(placeholder, _)| tail.starts_with(*placeholder))
        {
            out.push_str(value);
            rest = &tail[placeholder.len()..];
        } else {
            out.push('{');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn image_template() -> std::result::Result<String, Result> {
    #[cfg(test)]
    if let Some(template) = TEST_IMAGE_CMD.with(|slot| slot.borrow().clone()) {
        return Ok(template);
    }
    let value = std::env::var("H_AGENT_IMAGE_CMD").map_err(|_| {
        Result::error(
            CODE_IMAGE_UNAVAILABLE,
            "image_gen: no image engine configured; set H_AGENT_IMAGE_CMD with {prompt} and {path} (e.g. \"local-image --prompt {prompt} --out {path}\")",
        )
    })?;
    if value.trim().is_empty() {
        return Err(Result::error(
            CODE_IMAGE_UNAVAILABLE,
            "image_gen: H_AGENT_IMAGE_CMD is empty; set a local image command that includes {prompt} and {path}",
        ));
    }
    Ok(value)
}

fn clip_one_line(text: &str, max_chars: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(max_chars).collect()
}

fn path_error(op: &str, path: &str, err: std::io::Error) -> Result {
    match err.kind() {
        std::io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("{op}: {path:?} not found"))
        }
        std::io::ErrorKind::PermissionDenied => {
            Result::error(CODE_DENIED, format!("{op}: {path:?}: permission denied"))
        }
        _ => Result::error(CODE_IO_ERROR, format!("{op}: {path:?}: {err}")),
    }
}

#[cfg(test)]
thread_local! {
    static TEST_IMAGE_CMD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_IMAGE_WRITE: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
    static TEST_IMAGE_STDOUT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_IMAGE_EXIT: std::cell::RefCell<Option<i32>> = const { std::cell::RefCell::new(None) };
    static TEST_IMAGE_INVOCATIONS: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_invocation(invocation: &Invocation<'_>) {
    let mut parts = vec![invocation.prompt.to_string()];
    parts.push(invocation.output.display().to_string());
    if let Some(input) = invocation.input {
        parts.push(input.display().to_string());
    }
    parts.push(invocation.negative.to_string());
    parts.push(format!("{}x{}", invocation.width, invocation.height));
    parts.push(
        invocation
            .seed
            .map(|seed| seed.to_string())
            .unwrap_or_default(),
    );
    TEST_IMAGE_INVOCATIONS.with(|slot| slot.borrow_mut().push(parts));
}

#[cfg(test)]
struct TemplateOverride(Option<String>);

#[cfg(test)]
impl TemplateOverride {
    fn set(value: &str) -> Self {
        Self(TEST_IMAGE_CMD.with(|slot| slot.replace(Some(value.to_string()))))
    }
}

#[cfg(test)]
impl Drop for TemplateOverride {
    fn drop(&mut self) {
        TEST_IMAGE_CMD.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct WriteOverride(Option<Vec<u8>>);

#[cfg(test)]
impl WriteOverride {
    fn set(value: &[u8]) -> Self {
        Self(TEST_IMAGE_WRITE.with(|slot| slot.replace(Some(value.to_vec()))))
    }
}

#[cfg(test)]
impl Drop for WriteOverride {
    fn drop(&mut self) {
        TEST_IMAGE_WRITE.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct StdoutOverride(Option<String>);

#[cfg(test)]
impl StdoutOverride {
    fn set(value: &str) -> Self {
        Self(TEST_IMAGE_STDOUT.with(|slot| slot.replace(Some(value.to_string()))))
    }
}

#[cfg(test)]
impl Drop for StdoutOverride {
    fn drop(&mut self) {
        TEST_IMAGE_STDOUT.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
struct ExitOverride(Option<i32>);

#[cfg(test)]
impl ExitOverride {
    fn set(code: i32) -> Self {
        Self(TEST_IMAGE_EXIT.with(|slot| slot.replace(Some(code))))
    }
}

#[cfg(test)]
impl Drop for ExitOverride {
    fn drop(&mut self) {
        TEST_IMAGE_EXIT.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-image-gen-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        dir
    }

    fn png_bytes() -> Vec<u8> {
        b"\x89PNG\r\n\x1a\nfake-image-body".to_vec()
    }

    fn call(dir: &Path, args: serde_json::Value) -> Call {
        Call::new("c1", "image_gen", args, dir.to_string_lossy().to_string())
    }

    fn reset_invocations() {
        TEST_IMAGE_INVOCATIONS.with(|slot| slot.borrow_mut().clear());
    }

    #[test]
    fn empty_prompt_and_bad_dimensions_are_rejected_before_any_call() {
        let dir = scratch("args");
        let _engine = TemplateOverride::set("stub-image {prompt} {path}");
        let _write = WriteOverride::set(&png_bytes());
        for args in [
            json!({"prompt": "  ", "path": "art/a.png"}),
            json!({"prompt": "fox", "path": "art/a.png", "width": 32}),
            json!({"prompt": "fox", "path": "art/a.png", "height": 5000}),
        ] {
            let result = ImageGenTool.call(call(&dir, args));
            assert!(result.is_error, "{}", result.output);
            assert_eq!(result.code, ERR_BAD_ARGS, "{}", result.output);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_template_missing_output_placeholder_is_unavailable() {
        let dir = scratch("no-path");
        let _engine = TemplateOverride::set("stub-image {prompt}");
        let result = ImageGenTool.call(call(&dir, json!({"prompt": "fox", "path": "art/a.png"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_IMAGE_UNAVAILABLE);
        assert!(result.output.contains("{path}"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_successful_generation_writes_an_image_and_reports_metadata() {
        let dir = scratch("ok");
        let _engine = TemplateOverride::set(
            "stub-image --prompt {prompt} --negative {negative} --size {width}x{height} --seed {seed} --out {path}",
        );
        let _write = WriteOverride::set(&png_bytes());
        let _stdout = StdoutOverride::set("rendered ok");
        reset_invocations();
        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "a red fox", "path": "art/fox.png", "width": 640, "height": 480, "seed": 7}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            fs::read(dir.join("art/fox.png")).expect("output"),
            png_bytes()
        );
        assert!(result.output.contains("image/png"), "{}", result.output);
        assert!(result.output.contains("640x480"), "{}", result.output);
        assert_eq!(result.meta.get("mediaType"), Some(&json!("image/png")));
        assert_eq!(result.meta.get("width"), Some(&json!(640)));
        assert_eq!(result.meta.get("height"), Some(&json!(480)));
        assert_eq!(result.meta.get("edited"), Some(&json!(false)));
        assert_eq!(result.meta.get("seed"), Some(&json!(7)));
        let invocations = TEST_IMAGE_INVOCATIONS.with(|slot| slot.borrow().clone());
        assert_eq!(invocations.len(), 1);
        assert_eq!(invocations[0][0], "a red fox");
        assert_eq!(invocations[0][3], "640x480");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_existing_output_is_refused_without_overwrite() {
        let dir = scratch("exists");
        fs::create_dir_all(dir.join("art")).expect("dir");
        fs::write(dir.join("art/fox.png"), b"keep me").expect("seed");
        let _engine = TemplateOverride::set("stub-image {prompt} {path}");
        let _write = WriteOverride::set(&png_bytes());
        let result = ImageGenTool.call(call(&dir, json!({"prompt": "fox", "path": "art/fox.png"})));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_IMAGE_EXISTS);
        assert_eq!(fs::read(dir.join("art/fox.png")).expect("kept"), b"keep me");

        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "fox", "path": "art/fox.png", "overwrite": true}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            fs::read(dir.join("art/fox.png")).expect("replaced"),
            png_bytes()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_passes_the_source_image() {
        let dir = scratch("edit");
        fs::write(dir.join("source.png"), png_bytes()).expect("source");
        let _engine =
            TemplateOverride::set("stub-image --prompt {prompt} --input {input} --out {path}");
        let _write = WriteOverride::set(&png_bytes());
        reset_invocations();
        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "make it night", "path": "art/night.png", "input": "source.png"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("edited"), Some(&json!(true)));
        assert!(result.output.contains("edited: true"), "{}", result.output);
        let invocations = TEST_IMAGE_INVOCATIONS.with(|slot| slot.borrow().clone());
        assert_eq!(invocations.len(), 1);
        assert!(
            invocations[0][2].ends_with("source.png"),
            "{:?}",
            invocations[0]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_requires_input_both_ways() {
        let dir = scratch("edit-shape");
        fs::write(dir.join("source.png"), png_bytes()).expect("source");
        let _engine = TemplateOverride::set("stub-image --prompt {prompt} --out {path}");
        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "night", "path": "art/night.png", "input": "source.png"}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("{input}"), "{}", result.output);

        let _engine =
            TemplateOverride::set("stub-image --prompt {prompt} --input {input} --out {path}");
        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "night", "path": "art/night.png"}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("input"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_image_input_is_refused_before_the_engine_runs() {
        let dir = scratch("bad-input");
        fs::write(dir.join("notes.png"), b"not an image").expect("write");
        let _engine = TemplateOverride::set("stub-image {prompt} {input} {path}");
        let _write = WriteOverride::set(&png_bytes());
        let result = ImageGenTool.call(call(
            &dir,
            json!({"prompt": "night", "path": "art/night.png", "input": "notes.png"}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        assert!(
            result.output.contains("does not look like an image"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_engine_is_image_failed_and_leaves_no_output() {
        let dir = scratch("failed");
        let _engine = TemplateOverride::set("stub-image {prompt} {path}");
        let _exit = ExitOverride::set(2);
        let result = ImageGenTool.call(call(&dir, json!({"prompt": "fox", "path": "art/fox.png"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_IMAGE_FAILED);
        assert!(result.output.contains("exit 2"), "{}", result.output);
        assert!(!dir.join("art/fox.png").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_image_output_is_image_failed_and_cleaned_up() {
        let dir = scratch("bad-output");
        let _engine = TemplateOverride::set("stub-image {prompt} {path}");
        let _write = WriteOverride::set(b"not an image at all");
        let result = ImageGenTool.call(call(&dir, json!({"prompt": "fox", "path": "art/fox.png"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_IMAGE_FAILED);
        assert!(
            result.output.contains("do not look like an image"),
            "{}",
            result.output
        );
        assert!(!dir.join("art/fox.png").exists());
        let temp_leftovers: Vec<_> = fs::read_dir(dir.join("art"))
            .map(|entries| {
                entries
                    .filter_map(std::result::Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".h-agent-image-")
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            temp_leftovers.is_empty(),
            "temp output left behind: {temp_leftovers:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_substitutes_placeholders() {
        let invocation = Invocation {
            prompt: "a red fox",
            output: Path::new("/tmp/out.png"),
            input: Some(Path::new("/tmp/in.png")),
            negative: "blurry",
            width: 640,
            height: 480,
            seed: Some(42),
        };
        let (program, args) = build_command(
            "local-image --prompt {prompt} --input {input} --negative {negative} --size {width}x{height} --seed {seed} --out {path}",
            &invocation,
        )
        .expect("template builds");
        assert_eq!(program, "local-image");
        assert_eq!(
            args,
            vec![
                "--prompt",
                "a red fox",
                "--input",
                "/tmp/in.png",
                "--negative",
                "blurry",
                "--size",
                "640x480",
                "--seed",
                "42",
                "--out",
                "/tmp/out.png"
            ]
        );
        let missing = build_command("local-image {prompt}", &invocation).expect_err("no {path}");
        assert!(missing.contains("{path}"), "{missing}");

        let literal = Invocation {
            prompt: "a fox holding a sign that says {path}",
            output: Path::new("/tmp/out.png"),
            input: None,
            negative: "",
            width: DEFAULT_SIDE,
            height: DEFAULT_SIDE,
            seed: None,
        };
        let (_, args) = build_command("local-image {prompt} --out {path}", &literal)
            .expect("literal placeholder builds");
        assert_eq!(args[0], "a fox holding a sign that says {path}");
        assert_eq!(args[2], "/tmp/out.png");
    }
}
