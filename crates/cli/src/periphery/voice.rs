//! Voice input: bounded audio uploads transcribed by the operator-supplied
//! `H_AGENT_ASR_CMD` engine. Transcription is a pure request/response path: it
//! writes no session event; the caller decides whether the text is submitted.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::store::{decode_base64, parse_json_body, random_token};
use crate::periphery::Response;

const MAX_AUDIO_BYTES: usize = 8 << 20;

pub fn asr_hint() -> &'static str {
    "transcription needs an operator-supplied command; set H_AGENT_ASR_CMD \
     (use {input} where the audio path goes, e.g. \"whisper-cli -f {input} -otxt\")"
}

/// Split a command template on whitespace while honouring single/double
/// quotes, so an operator can pass paths or prompts with spaces.
pub fn split_command_template(template: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in template.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            c if c.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if quote.is_some() {
        return Err("H_AGENT_ASR_CMD has an unterminated quote".to_string());
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

pub fn transcribe_file(path: &Path) -> Result<String, String> {
    let template = std::env::var("H_AGENT_ASR_CMD").map_err(|_| asr_hint().to_string())?;
    let template = template.trim();
    if template.is_empty() {
        return Err("H_AGENT_ASR_CMD is empty".to_string());
    }
    if !template.contains("{input}") {
        return Err(
            "H_AGENT_ASR_CMD must contain {input} so the audio path is passed explicitly"
                .to_string(),
        );
    }
    let words = split_command_template(template)?;
    let Some((program, rest)) = words.split_first() else {
        return Err("H_AGENT_ASR_CMD is empty".to_string());
    };
    let input = path.display().to_string();
    let args: Vec<String> = rest
        .iter()
        .map(|word| word.replace("{input}", &input))
        .collect();
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(Duration::from_secs(300))
        .max_output_bytes(4 << 20);
    let result = h_agent_exec::Pipe
        .run(command)
        .map_err(|err| format!("cannot run H_AGENT_ASR_CMD: {}", err.message()))?;
    if result.exit_code != 0 {
        return Err(format!(
            "ASR command failed with exit {}: {}",
            result.exit_code,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&result.stdout).trim().to_string();
    if text.is_empty() {
        return Err("ASR command produced no text".to_string());
    }
    Ok(text)
}

fn audio_extension(mime_type: &str) -> &'static str {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/webm" | "video/webm" => "webm",
        "audio/ogg" | "application/ogg" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "video/mp4" => "m4a",
        "audio/flac" | "audio/x-flac" => "flac",
        _ => "wav",
    }
}

fn temp_audio_path(data_dir: &Path, mime_type: &str) -> Result<PathBuf, String> {
    let directory = data_dir.join("voice");
    fs::create_dir_all(&directory)
        .map_err(|err| format!("create {}: {err}", directory.display()))?;
    let suffix = random_token(8)?;
    Ok(directory.join(format!(
        "upload-{suffix}.{}",
        audio_extension(mime_type)
    )))
}

pub fn is_configured() -> bool {
    std::env::var("H_AGENT_ASR_CMD")
        .ok()
        .is_some_and(|value| value.trim().contains("{input}"))
}

pub fn status_report(data_dir: &Path) -> Value {
    let configured = is_configured();
    json!({
        "configured": configured,
        "hint": if configured { Value::Null } else { json!(asr_hint()) },
        "maxBytes": MAX_AUDIO_BYTES,
        "accepts": ["audio/wav", "audio/webm", "audio/ogg", "audio/mpeg", "audio/mp4", "audio/flac"],
        "tempDir": data_dir.join("voice").display().to_string(),
    })
}

pub fn handle_transcribe(data_dir: &Path, body: &[u8]) -> Response {
    if std::env::var("H_AGENT_ASR_CMD")
        .ok()
        .is_none_or(|value| value.trim().is_empty())
    {
        return Response::error(503, "not_configured", asr_hint());
    }
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(encoded) = payload
        .get("audioBase64")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    else {
        return Response::error(400, "bad_request", "voice transcribe requires audioBase64");
    };
    let Some(bytes) = decode_base64(encoded) else {
        return Response::error(400, "bad_request", "audioBase64 is not valid base64");
    };
    if bytes.is_empty() {
        return Response::error(422, "unprocessable", "the audio payload is empty");
    }
    if bytes.len() > MAX_AUDIO_BYTES {
        return Response::error(
            422,
            "unprocessable",
            format!(
                "audio is {} bytes; the cap is {MAX_AUDIO_BYTES}",
                bytes.len()
            ),
        );
    }
    let mime_type = payload
        .get("mimeType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("audio/wav");
    let path = match temp_audio_path(data_dir, mime_type) {
        Ok(path) => path,
        Err(message) => return Response::error(500, "internal_error", message),
    };
    if let Err(err) = fs::write(&path, &bytes) {
        return Response::error(500, "internal_error", format!("write audio: {err}"));
    }
    let outcome = transcribe_file(&path);
    let _ = fs::remove_file(&path);
    match outcome {
        Ok(text) => Response::json(
            200,
            &json!({
                "text": text,
                "bytes": bytes.len(),
                "mimeType": mime_type,
                "wroteSessionEvent": false,
            }),
        ),
        Err(message) => Response::error(422, "transcription_failed", message),
    }
}

pub const USAGE: &str = "usage: h-agent voice <audio-file> [flags]

Transcribe one audio file with H_AGENT_ASR_CMD (which must contain {input}).
Transcription writes no session event and does not submit a prompt.

flags:
  --json        print {\"text\": ..., \"file\": ...}
  -h, --help    this message
";

pub fn run_cli(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return 0;
    }
    let mut json = false;
    let mut file: Option<String> = None;
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            let _ = writeln!(stderr, "voice: unknown flag {arg}");
            return 2;
        } else if file.is_none() {
            file = Some(arg.clone());
        } else {
            let _ = writeln!(stderr, "voice: unexpected argument {arg:?}");
            return 2;
        }
    }
    let Some(file) = file else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    };
    let path = PathBuf::from(&file);
    if !path.is_file() {
        let _ = writeln!(stderr, "voice: no such audio file {file:?}");
        return 1;
    }
    match transcribe_file(&path) {
        Ok(text) => {
            if json {
                let _ = writeln!(stdout, "{}", json!({ "text": text, "file": file }));
            } else {
                let _ = writeln!(stdout, "{text}");
            }
            0
        }
        Err(message) => {
            let _ = writeln!(stderr, "voice: {message}");
            1
        }
    }
}
