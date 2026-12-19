//! Local speech providers and managed model preparation.
//!
//! Two local shapes are supported: an arbitrary operator command (`command`
//! and `command-tts`) and a managed SenseVoice setup. The managed setup
//! downloads the fixed ONNX assets with size and SHA-256 verification, reports
//! real byte progress, and then invokes a locally installed `sherpa-onnx`
//! runtime. Model assets are host-owned: preparation is independent of the
//! HTTP request that started it and can be cancelled explicitly.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use h_agent_net::{Client, ClientOptions};
use serde::Serialize;

use super::config::{ProviderConfig, DEFAULT_SENSEVOICE_COMMAND};
use super::wav::{self, PcmAudio};
use super::{Transcript, TtsAudio, VoiceError};
use crate::periphery::store::{clip, now_ms, random_token};

const PROBE_TIMEOUT_MS: u64 = 3_000;
const DOWNLOAD_TIMEOUT_SECS: u64 = 600;
const MAX_COMMAND_OUTPUT_BYTES: usize = 16 << 20;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepStep {
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFailure {
    pub resource: String,
    pub source: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparationState {
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<PrepStep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<DownloadFailure>,
}

impl PreparationState {
    pub fn simple(phase: &str, reason: Option<&str>, message: Option<String>) -> Self {
        Self {
            phase: phase.to_string(),
            reason: reason.map(str::to_string),
            message,
            resource: None,
            completed_bytes: None,
            total_bytes: None,
            started_at: None,
            step: None,
            steps: None,
            download: None,
        }
    }
}

struct PreparedEntry {
    state: Mutex<PreparationState>,
    cancel: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    source: Option<String>,
    started_at: i64,
}

fn registry() -> &'static Mutex<HashMap<String, Arc<PreparedEntry>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<PreparedEntry>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn entry_key(data_dir: &Path, provider_id: &str) -> String {
    format!("{}::{provider_id}", data_dir.display())
}

fn lock_state(entry: &PreparedEntry) -> std::sync::MutexGuard<'_, PreparationState> {
    match entry.state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[derive(Clone, Copy)]
struct Asset {
    step: &'static str,
    name: &'static str,
    path: &'static str,
    bytes: u64,
    sha256: &'static str,
}

const TOKENS: Asset = Asset {
    step: "model",
    name: "tokens.txt",
    path: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/2365baeacb507f821a0c8120fcee3d484dba7a07/tokens.txt",
    bytes: 315_894,
    sha256: "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
};

const MODEL_INT8: Asset = Asset {
    step: "model",
    name: "model.int8.onnx",
    path: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/2365baeacb507f821a0c8120fcee3d484dba7a07/model.int8.onnx",
    bytes: 239_233_841,
    sha256: "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51",
};

const MODEL_FP32: Asset = Asset {
    step: "model",
    name: "model.onnx",
    path: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/2365baeacb507f821a0c8120fcee3d484dba7a07/model.onnx",
    bytes: 937_617_178,
    sha256: "977016bd9c79f9eb343430b5cc305e07ab64d5212dff41b0dcfa1694bee9a8cb",
};

const VAD: Asset = Asset {
    step: "vad",
    name: "silero_vad.onnx",
    path: "csukuangfj/vad/resolve/fba88cd2e921609e7675c3aaf51e0b9b295da4bc/silero_vad.onnx",
    bytes: 1_807_522,
    sha256: "a35ebf52fd3ce5f1469b2a36158dba761bc47b973ea3382b3186ca15b1f5af28",
};

fn model_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("voice").join("models").join("sensevoice")
}

fn needed_assets(precision: &str) -> Vec<Asset> {
    let model = if precision == "fp32" {
        MODEL_FP32
    } else {
        MODEL_INT8
    };
    vec![TOKENS, model, VAD]
}

fn marker_path(data_dir: &Path, precision: &str) -> PathBuf {
    model_dir(data_dir).join(format!(".prepared-{precision}"))
}

fn files_ready(data_dir: &Path, precision: &str) -> bool {
    let marker = marker_path(data_dir, precision);
    let Ok(content) = fs::read_to_string(&marker) else {
        return false;
    };
    if content.trim() != precision {
        return false;
    }
    needed_assets(precision).iter().all(|asset| {
        fs::metadata(model_dir(data_dir).join(asset.name))
            .map(|meta| meta.is_file() && meta.len() == asset.bytes)
            .unwrap_or(false)
    })
}

/// Managed or explicit SenseVoice files that inference will actually read.
struct ResolvedModel {
    dir: PathBuf,
    model: PathBuf,
    tokens: PathBuf,
    vad: Option<PathBuf>,
}

fn explicit_model(provider: &ProviderConfig) -> Result<ResolvedModel, String> {
    let dir = PathBuf::from(
        provider
            .model_directory
            .as_deref()
            .map(str::trim)
            .unwrap_or(""),
    );
    if !dir.is_dir() {
        return Err(format!("modelDirectory {} does not exist", dir.display()));
    }
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return Err(format!(
            "modelDirectory {} has no tokens.txt",
            dir.display()
        ));
    }
    let preferred = dir.join(if provider.effective_precision() == "fp32" {
        "model.onnx"
    } else {
        "model.int8.onnx"
    });
    let model = if preferred.is_file() {
        preferred
    } else {
        let mut candidates: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|err| format!("read {}: {err}", dir.display()))?
            .filter_map(|entry| entry.ok().map(|item| item.path()))
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
            })
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name != "silero_vad.onnx")
            })
            .collect();
        candidates.sort();
        candidates
            .into_iter()
            .next()
            .ok_or_else(|| format!("modelDirectory {} has no model .onnx file", dir.display()))?
    };
    let vad = provider
        .vad_model_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    Ok(ResolvedModel {
        dir,
        model,
        tokens,
        vad,
    })
}

fn resolved_model(data_dir: &Path, provider: &ProviderConfig) -> Result<ResolvedModel, String> {
    if provider
        .model_directory
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        let mut resolved = explicit_model(provider)?;
        if resolved.vad.is_none() {
            let managed_vad = model_dir(data_dir).join(VAD.name);
            if managed_vad.is_file() {
                resolved.vad = Some(managed_vad);
            }
        }
        return Ok(resolved);
    }
    let dir = model_dir(data_dir);
    let precision = provider.effective_precision();
    let assets = needed_assets(precision);
    let model_asset = assets
        .iter()
        .find(|asset| asset.name.starts_with("model."))
        .copied()
        .ok_or_else(|| "no SenseVoice model asset".to_string())?;
    let model = dir.join(model_asset.name);
    let tokens = dir.join(TOKENS.name);
    let vad = dir.join(VAD.name);
    if !model.is_file() || !tokens.is_file() {
        return Err("SenseVoice model files are not prepared".to_string());
    }
    Ok(ResolvedModel {
        dir,
        model,
        tokens,
        vad: if vad.is_file() { Some(vad) } else { None },
    })
}

/// Readiness of the model files alone (before checking the local runtime).
pub fn preparation_state(data_dir: &Path, provider: &ProviderConfig) -> PreparationState {
    let key = entry_key(data_dir, &provider.id);
    if let Ok(guard) = registry().lock() {
        if let Some(entry) = guard.get(&key) {
            if entry.active.load(Ordering::SeqCst) {
                return lock_state(entry).clone();
            }
            let state = lock_state(entry).clone();
            if matches!(state.phase.as_str(), "failed" | "cancelled")
                && !provider.explicit_model_configured()
            {
                return state;
            }
        }
    }
    preparation_state_from_disk(data_dir, provider)
}

trait ExplicitModelConfigured {
    fn explicit_model_configured(&self) -> bool;
}

impl ExplicitModelConfigured for ProviderConfig {
    fn explicit_model_configured(&self) -> bool {
        self.model_directory
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    }
}

fn steps_json(statuses: [(&str, &str, Option<i64>); 4]) -> Vec<PrepStep> {
    statuses
        .into_iter()
        .map(|(kind, status, started_at)| PrepStep {
            kind: kind.to_string(),
            status: status.to_string(),
            started_at,
        })
        .collect()
}

fn pending_state() -> PreparationState {
    PreparationState {
        phase: "unprepared".to_string(),
        reason: None,
        message: None,
        resource: None,
        completed_bytes: None,
        total_bytes: None,
        started_at: None,
        step: None,
        steps: Some(steps_json([
            ("check", "pending", None),
            ("model", "pending", None),
            ("vad", "pending", None),
            ("verify", "pending", None),
        ])),
        download: None,
    }
}

fn preparation_state_from_disk(data_dir: &Path, provider: &ProviderConfig) -> PreparationState {
    if provider.explicit_model_configured() {
        return match explicit_model(provider) {
            Ok(_) => PreparationState::simple("ready", None, None),
            Err(message) => PreparationState::simple("failed", None, Some(message)),
        };
    }
    if files_ready(data_dir, provider.effective_precision()) {
        PreparationState::simple("ready", None, None)
    } else {
        pending_state()
    }
}

/// Availability of a local command provider: the template only needs the
/// required placeholder; the executable is checked when invoked.
pub fn command_template_ready(provider: &ProviderConfig, stt: bool) -> bool {
    let command = if stt {
        provider.effective_stt_command()
    } else {
        provider.effective_tts_command()
    };
    let Some(command) = command else {
        return false;
    };
    if !split_command_template(&command).is_ok_and(|words| !words.is_empty()) {
        return false;
    }
    if stt {
        command.contains("{input}")
    } else {
        command.contains("{output}")
            && (command.contains("{text_file}") || command.contains("{text}"))
    }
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
        return Err("command template has an unterminated quote".to_string());
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

fn program_available(program: &str) -> bool {
    let path = Path::new(program);
    if program.contains('/') || program.contains('\\') {
        return path.is_file();
    }
    let Some(env_path) = std::env::var_os("PATH") else {
        return false;
    };
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|ext| !ext.trim().is_empty())
            .map(|ext| ext.trim().to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&env_path) {
        let direct = dir.join(program);
        if direct.is_file() {
            return true;
        }
        if cfg!(windows) {
            for ext in &extensions {
                let candidate = dir.join(format!("{program}{ext}"));
                if candidate.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

/// First program word of a command template, used for readiness checks.
pub fn template_program(template: &str) -> Option<String> {
    split_command_template(template)
        .ok()
        .and_then(|words| words.into_iter().next())
}

pub fn runtime_available(template: &str) -> bool {
    template_program(template)
        .map(|program| program_available(&program))
        .unwrap_or(false)
}

fn substitute_words(template: &str, replacements: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let words = split_command_template(template)?;
    Ok(words
        .into_iter()
        .map(|word| {
            let mut result = word;
            for (key, value) in replacements {
                result = result.replace(key, value);
            }
            result
        })
        .collect())
}

fn run_command_words(
    words: &[String],
    timeout_ms: u64,
    label: &str,
) -> Result<h_agent_exec::Result, VoiceError> {
    let Some((program, args)) = words.split_first() else {
        return Err(VoiceError::new(
            "runtime-required",
            format!("{label} command is empty"),
        ));
    };
    let command = h_agent_exec::Command::new(program)
        .args(args.to_vec())
        .timeout(Duration::from_millis(timeout_ms))
        .max_output_bytes(MAX_COMMAND_OUTPUT_BYTES);
    let result = h_agent_exec::Pipe.run(command).map_err(|err| {
        VoiceError::new(
            "service-error",
            format!("cannot run {label}: {}", err.message()),
        )
    })?;
    if result.exit_code != 0 {
        let stderr = clip(String::from_utf8_lossy(&result.stderr).trim(), 300);
        return Err(VoiceError::new(
            "service-error",
            format!(
                "{label} failed with exit {}{}",
                result.exit_code,
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                }
            ),
        ));
    }
    Ok(result)
}

/// Extract the transcript from a local command's stdout. `sherpa-onnx-offline`
/// ends with a JSON object carrying `text`; plain-text engines print the text
/// as the last non-empty line.
pub fn parse_command_transcript(stdout: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("speech command produced no text".to_string());
    }
    for line in trimmed.lines().rev() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
            if let Some(found) = value.get("text").and_then(serde_json::Value::as_str) {
                return Ok(found.trim().to_string());
            }
        }
    }
    let last = trimmed
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    Ok(last.to_string())
}

/// Run an operator-supplied STT command (`command` provider or legacy
/// `H_AGENT_ASR_CMD`).
pub fn transcribe_command(
    provider: &ProviderConfig,
    audio_path: &Path,
    language: &str,
) -> Result<Transcript, VoiceError> {
    let template = provider.effective_stt_command().ok_or_else(|| {
        VoiceError::new(
            "runtime-required",
            "local transcription command is not configured; set command or H_AGENT_ASR_CMD (include {input})",
        )
    })?;
    if !template.contains("{input}") {
        return Err(VoiceError::new(
            "runtime-required",
            "the transcription command template must contain {input}",
        ));
    }
    let input = audio_path.display().to_string();
    let words = substitute_words(&template, &[("{input}", &input), ("{language}", language)])
        .map_err(|message| VoiceError::new("runtime-required", message))?;
    let started = std::time::Instant::now();
    let output = run_command_words(&words, provider.effective_timeout_ms(), "ASR command")?;
    let parsed = parse_command_transcript(&output.stdout)
        .map_err(|message| VoiceError::new("service-error", message))?;
    if parsed.is_empty() {
        return Err(VoiceError::new(
            "service-error",
            "ASR command produced no text",
        ));
    }
    Ok(Transcript {
        text: parsed,
        audio_seconds: 0.0,
        inference_seconds: started.elapsed().as_secs_f64(),
    })
}

/// Run the managed SenseVoice provider through the local runtime command.
pub fn transcribe_sensevoice(
    data_dir: &Path,
    provider: &ProviderConfig,
    audio_path: &Path,
    audio_seconds: f64,
    language: &str,
) -> Result<Transcript, VoiceError> {
    let template = provider
        .effective_stt_command()
        .unwrap_or_else(|| DEFAULT_SENSEVOICE_COMMAND.to_string());
    if !template.contains("{input}") {
        return Err(VoiceError::new(
            "runtime-required",
            "the SenseVoice command template must contain {input}",
        ));
    }
    let Some(program) = template_program(&template) else {
        return Err(VoiceError::new(
            "runtime-required",
            "SenseVoice command is empty",
        ));
    };
    if !program_available(&program) {
        return Err(VoiceError::new(
            "runtime-required",
            format!(
                "SenseVoice runtime {program:?} was not found; install sherpa-onnx (sherpa-onnx-offline) or override the command"
            ),
        ));
    }
    let resolved = resolved_model(data_dir, provider).map_err(|message| {
        VoiceError::new(
            "unprepared",
            format!("{message}; prepare SenseVoice in Voice settings first"),
        )
    })?;
    let model = resolved.model.display().to_string();
    let tokens = resolved.tokens.display().to_string();
    let directory = resolved.dir.display().to_string();
    let vad = resolved
        .vad
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let input = audio_path.display().to_string();
    let threads = provider.effective_threads().to_string();
    let words = substitute_words(
        &template,
        &[
            ("{input}", &input),
            ("{model}", &model),
            ("{tokens}", &tokens),
            ("{vad}", &vad),
            ("{model_dir}", &directory),
            ("{language}", language),
            ("{threads}", &threads),
        ],
    )
    .map_err(|message| VoiceError::new("runtime-required", message))?;
    let started = std::time::Instant::now();
    let output = run_command_words(&words, provider.effective_timeout_ms(), "SenseVoice")?;
    let parsed = parse_command_transcript(&output.stdout)
        .map_err(|message| VoiceError::new("service-error", message))?;
    Ok(Transcript {
        text: parsed,
        audio_seconds,
        inference_seconds: started.elapsed().as_secs_f64(),
    })
}

/// Run an operator-supplied TTS command and parse the WAV file it writes.
pub fn synthesize_command(
    data_dir: &Path,
    provider: &ProviderConfig,
    text: &str,
) -> Result<TtsAudio, VoiceError> {
    let template = provider.effective_tts_command().ok_or_else(|| {
        VoiceError::new(
            "runtime-required",
            "local TTS command is not configured; set command or H_AGENT_TTS_CMD (include {output} and {text_file})",
        )
    })?;
    if !template.contains("{output}") {
        return Err(VoiceError::new(
            "runtime-required",
            "the TTS command template must contain {output}",
        ));
    }
    if !template.contains("{text_file}") && !template.contains("{text}") {
        return Err(VoiceError::new(
            "runtime-required",
            "the TTS command template must contain {text_file} or {text}",
        ));
    }
    if text.trim().is_empty() {
        return Err(VoiceError::new("text-rejected", "text is empty"));
    }
    let characters = text.encode_utf16().count();
    let limit = provider.effective_max_characters() as usize;
    if characters > limit {
        return Err(VoiceError::new(
            "text-rejected",
            format!("text is {characters} UTF-16 code units; the provider accepts {limit}"),
        ));
    }
    let directory = data_dir.join("voice").join("tts-tmp");
    fs::create_dir_all(&directory).map_err(|err| {
        VoiceError::new(
            "service-error",
            format!("create {}: {err}", directory.display()),
        )
    })?;
    let suffix = random_token(8).map_err(|message| VoiceError::new("service-error", message))?;
    let text_path = directory.join(format!("text-{suffix}.txt"));
    let output_path = directory.join(format!("output-{suffix}.wav"));
    if let Err(err) = fs::write(&text_path, text.as_bytes()) {
        return Err(VoiceError::new(
            "service-error",
            format!("write text file: {err}"),
        ));
    }
    let text_file = text_path.display().to_string();
    let output = output_path.display().to_string();
    let words = match substitute_words(
        &template,
        &[
            ("{text_file}", &text_file),
            ("{text}", text),
            ("{output}", &output),
        ],
    ) {
        Ok(words) => words,
        Err(message) => {
            let _ = fs::remove_file(&text_path);
            return Err(VoiceError::new("runtime-required", message));
        }
    };
    let outcome = run_command_words(&words, provider.effective_timeout_ms(), "TTS command");
    let _ = fs::remove_file(&text_path);
    outcome?;
    let bytes = fs::read(&output_path).map_err(|err| {
        VoiceError::new(
            "service-error",
            format!("TTS command did not write {}: {err}", output_path.display()),
        )
    });
    let _ = fs::remove_file(&output_path);
    let bytes = bytes?;
    let parsed: PcmAudio =
        wav::parse_pcm_wave(&bytes).map_err(|message| VoiceError::new("service-error", message))?;
    Ok(TtsAudio {
        pcm: parsed.pcm,
        sample_rate: parsed.sample_rate,
    })
}

fn probe_origin(origin: &str, asset: &Asset) -> bool {
    let url = format!("{origin}/{}", asset.path);
    let Ok(client) = Client::new(ClientOptions {
        timeout: Duration::from_millis(PROBE_TIMEOUT_MS),
        max_bytes: 2048,
        max_redirects: 2,
        ..Default::default()
    }) else {
        return false;
    };
    let headers = vec![("Range".to_string(), "bytes=0-0".to_string())];
    match client.get_with_headers(&url, &headers) {
        Ok(response) => response.status == 200 || response.status == 206,
        Err(_) => false,
    }
}

fn origin_only(origin: &str) -> String {
    let mut origin = origin.trim().to_string();
    if let Some(at) = origin.find('@') {
        origin = origin[at + 1..].to_string();
    }
    if let Some(query) = origin.find(['?', '#']) {
        origin.truncate(query);
    }
    origin.trim_end_matches('/').to_string()
}

fn classify_download_error(error: &h_agent_core::Error) -> String {
    let message = error.message().to_lowercase();
    if message.contains("timed out") || message.contains("timeout") {
        "timeout".to_string()
    } else if message.contains("dns") || message.contains("resolve") || message.contains("lookup") {
        "dns".to_string()
    } else if message.contains("certificate") || message.contains("tls") || message.contains("cert")
    {
        "certificate".to_string()
    } else {
        "network".to_string()
    }
}

fn set_step_running(state: &mut PreparationState, kind: &str) {
    if let Some(steps) = state.steps.as_mut() {
        for step in steps {
            if step.kind == kind && step.status == "pending" {
                step.status = "running".to_string();
                if step.started_at.is_none() {
                    step.started_at = Some(now_ms());
                }
            } else if step.kind == kind && step.status == "running" && step.started_at.is_none() {
                step.started_at = Some(now_ms());
            }
        }
    }
    state.step = Some(kind.to_string());
}

fn set_step_status(state: &mut PreparationState, kind: &str, status: &str) {
    if let Some(steps) = state.steps.as_mut() {
        for step in steps {
            if step.kind == kind {
                step.status = status.to_string();
                if status == "running" && step.started_at.is_none() {
                    step.started_at = Some(now_ms());
                }
            }
        }
    }
}

fn finish_cancelled(entry: &PreparedEntry, step_kind: &str) {
    let mut state = lock_state(entry);
    if let Some(steps) = state.steps.as_mut() {
        for step in steps {
            if step.kind == step_kind || step.status == "running" {
                step.status = "cancelled".to_string();
            }
        }
    }
    state.phase = "cancelled".to_string();
    state.reason = None;
    state.message = None;
    state.resource = None;
    state.completed_bytes = None;
    state.total_bytes = None;
    state.step = Some(step_kind.to_string());
    state.download = None;
    entry.active.store(false, Ordering::SeqCst);
}

fn finish_failed(entry: &PreparedEntry, step_kind: &str, failure: DownloadFailure) {
    let mut state = lock_state(entry);
    if let Some(steps) = state.steps.as_mut() {
        for step in steps {
            if step.kind == step_kind {
                step.status = "failed".to_string();
            } else if step.status == "running" {
                step.status = "pending".to_string();
            }
        }
    }
    state.phase = "failed".to_string();
    state.reason = None;
    state.message = Some(format!(
        "SenseVoice preparation failed while handling {}",
        failure.resource
    ));
    state.resource = None;
    state.completed_bytes = None;
    state.total_bytes = None;
    state.step = Some(step_kind.to_string());
    state.download = Some(failure);
    entry.active.store(false, Ordering::SeqCst);
}

fn cancelled(entry: &PreparedEntry) -> bool {
    entry.cancel.load(Ordering::SeqCst)
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    Ok(())
}

fn file_matches(path: &Path, asset: &Asset) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    bytes.len() as u64 == asset.bytes && h_agent_core::sha256_hex(&bytes) == asset.sha256
}

/// Download or reuse one asset, verifying size and SHA-256 before the final
/// file appears. Returns `Ok(false)` when cancel was observed.
fn fetch_asset(
    entry: &PreparedEntry,
    asset: &Asset,
    origin: &str,
    target: &Path,
) -> Result<bool, DownloadFailure> {
    let failure = |reason: &str, status: Option<u16>, code: Option<String>| DownloadFailure {
        resource: asset.name.to_string(),
        source: origin_only(origin),
        reason: reason.to_string(),
        code,
        status,
    };
    if target.is_file() {
        let meta = fs::metadata(target).ok();
        if meta.as_ref().is_some_and(|meta| meta.len() == asset.bytes)
            && file_matches(target, asset)
        {
            return Ok(true);
        }
        let _ = fs::remove_file(target);
    }
    if cancelled(entry) {
        return Ok(false);
    }
    if let Err(message) = ensure_parent(target) {
        return Err(failure("storage", None, Some(message)));
    }
    let url = format!("{origin}/{}", asset.path);
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(DOWNLOAD_TIMEOUT_SECS),
        max_bytes: asset.bytes as usize + 1024,
        max_redirects: 5,
        ..Default::default()
    })
    .map_err(|error| failure("network", None, Some(classify_download_error(&error))))?;
    let response = client
        .get(&url)
        .map_err(|error| failure(&classify_download_error(&error), None, None))?;
    if !response.is_success() {
        return Err(failure("http", Some(response.status), None));
    }
    if response.truncated || response.body.len() as u64 != asset.bytes {
        return Err(failure(
            "integrity",
            None,
            Some("size mismatch".to_string()),
        ));
    }
    if h_agent_core::sha256_hex(&response.body) != asset.sha256 {
        return Err(failure(
            "integrity",
            None,
            Some("sha256 mismatch".to_string()),
        ));
    }
    if cancelled(entry) {
        return Ok(false);
    }
    let part = target.with_extension("part");
    if let Err(err) = fs::write(&part, &response.body) {
        let _ = fs::remove_file(&part);
        return Err(failure("storage", None, Some(format!("write: {err}"))));
    }
    if let Err(err) = fs::rename(&part, target) {
        let _ = fs::remove_file(&part);
        return Err(failure("storage", None, Some(format!("rename: {err}"))));
    }
    Ok(true)
}

fn run_prepare(
    data_dir: PathBuf,
    provider: ProviderConfig,
    requested_source: Option<String>,
    entry: Arc<PreparedEntry>,
) {
    let precision = provider.effective_precision().to_string();
    let assets = needed_assets(&precision);
    let dir = model_dir(&data_dir);
    {
        let mut state = lock_state(&entry);
        if state.steps.is_none() {
            state.steps = pending_state().steps;
        }
        state.phase = "checking".to_string();
        state.started_at = Some(now_ms());
        state.step = Some("check".to_string());
        set_step_running(&mut state, "check");
    }
    if cancelled(&entry) {
        finish_cancelled(&entry, "check");
        return;
    }
    if let Err(err) = fs::create_dir_all(&dir) {
        finish_failed(
            &entry,
            "check",
            DownloadFailure {
                resource: "model".to_string(),
                source: requested_source
                    .clone()
                    .map(|value| origin_only(&value))
                    .or_else(|| {
                        provider
                            .effective_model_origins()
                            .first()
                            .map(|value| origin_only(value))
                    })
                    .unwrap_or_default(),
                reason: "storage".to_string(),
                code: Some(format!("create directory: {err}")),
                status: None,
            },
        );
        return;
    }
    {
        let mut state = lock_state(&entry);
        set_step_status(&mut state, "check", "complete");
    }

    let origins = provider.effective_model_origins();
    let explicit_source = requested_source.clone().or_else(|| {
        if origins.len() == 1 {
            origins.first().cloned()
        } else {
            None
        }
    });
    let origin = if let Some(source) = explicit_source {
        source
    } else {
        let mut picked: Option<String> = None;
        for candidate in &origins {
            if cancelled(&entry) {
                finish_cancelled(&entry, "check");
                return;
            }
            if probe_origin(candidate, &TOKENS) {
                picked = Some(candidate.clone());
                break;
            }
        }
        let Some(origin) = picked else {
            let first = origins.first().cloned().unwrap_or_default();
            {
                let mut state = lock_state(&entry);
                set_step_status(&mut state, "check", "complete");
            }
            finish_failed(
                &entry,
                "model",
                DownloadFailure {
                    resource: TOKENS.name.to_string(),
                    source: origin_only(&first),
                    reason: "network".to_string(),
                    code: Some("no reachable model origin".to_string()),
                    status: None,
                },
            );
            return;
        };
        origin
    };

    {
        let mut state = lock_state(&entry);
        set_step_running(&mut state, "model");
        state.phase = "downloading".to_string();
        state.resource = Some(assets[0].name.to_string());
        state.completed_bytes = Some(0);
        state.total_bytes = Some(assets.iter().map(|asset| asset.bytes).sum());
    }

    let mut completed: u64 = 0;
    for (index, asset) in assets.iter().enumerate() {
        if cancelled(&entry) {
            finish_cancelled(&entry, asset.step);
            return;
        }
        {
            let mut state = lock_state(&entry);
            state.phase = if asset.step == "vad" {
                set_step_running(&mut state, "vad");
                if index > 0 {
                    set_step_status(&mut state, "model", "complete");
                }
                "downloading".to_string()
            } else {
                set_step_running(&mut state, "model");
                "downloading".to_string()
            };
            state.resource = Some(asset.name.to_string());
            state.completed_bytes = Some(completed);
            state.total_bytes = Some(assets.iter().map(|item| item.bytes).sum());
            state.step = Some(asset.step.to_string());
        }
        let target = dir.join(asset.name);
        match fetch_asset(&entry, asset, &origin, &target) {
            Ok(true) => {
                completed += asset.bytes;
                let mut state = lock_state(&entry);
                state.completed_bytes = Some(completed);
            }
            Ok(false) => {
                finish_cancelled(&entry, asset.step);
                return;
            }
            Err(failure) => {
                finish_failed(&entry, asset.step, failure);
                return;
            }
        }
    }
    {
        let mut state = lock_state(&entry);
        set_step_status(&mut state, "model", "complete");
        set_step_running(&mut state, "verify");
    }
    if cancelled(&entry) {
        finish_cancelled(&entry, "verify");
        return;
    }
    // Every file was size- and hash-checked as it was fetched or reused.
    let marker = marker_path(&data_dir, &precision);
    if let Err(err) = fs::write(&marker, format!("{precision}\n")) {
        finish_failed(
            &entry,
            "verify",
            DownloadFailure {
                resource: "prepared marker".to_string(),
                source: origin_only(&origin),
                reason: "storage".to_string(),
                code: Some(format!("write marker: {err}")),
                status: None,
            },
        );
        return;
    }
    let mut state = lock_state(&entry);
    set_step_status(&mut state, "verify", "complete");
    set_step_status(&mut state, "vad", "complete");
    state.phase = "ready".to_string();
    state.reason = None;
    state.message = None;
    state.resource = None;
    state.completed_bytes = Some(completed);
    state.total_bytes = Some(assets.iter().map(|asset| asset.bytes).sum());
    state.step = Some("verify".to_string());
    state.download = None;
    entry.active.store(false, Ordering::SeqCst);
}

/// Start or join model preparation for a SenseVoice provider.
pub fn prepare_start(
    data_dir: &Path,
    provider: &ProviderConfig,
    download_source: Option<String>,
) -> Result<PreparationState, VoiceError> {
    if provider.explicit_model_configured() {
        let state = preparation_state_from_disk(data_dir, provider);
        if state.phase == "ready" {
            return Ok(state);
        }
        return Err(VoiceError::new(
            "not_preparable",
            state
                .message
                .unwrap_or_else(|| "configured modelDirectory is not usable".to_string()),
        ));
    }
    let origins = provider.effective_model_origins();
    let requested = download_source
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty());
    if let Some(source) = requested.as_deref() {
        if !origins.iter().any(|origin| origin == source) {
            return Err(VoiceError::new(
                "invalid_source",
                format!("download source {source:?} is not advertised by this provider"),
            ));
        }
    }
    if files_ready(data_dir, provider.effective_precision()) {
        return Ok(PreparationState::simple("ready", None, None));
    }
    let key = entry_key(data_dir, &provider.id);
    let mut guard = registry().lock().map_err(|_| {
        VoiceError::new("service-error", "voice preparation registry is unavailable")
    })?;
    if let Some(entry) = guard.get(&key) {
        if entry.active.load(Ordering::SeqCst) {
            if entry.source != requested {
                return Err(VoiceError::new(
                    "source_locked",
                    "preparation is already running with a different download source",
                ));
            }
            return Ok(lock_state(entry).clone());
        }
    }
    let mut initial = pending_state();
    initial.phase = "checking".to_string();
    initial.started_at = Some(now_ms());
    initial.step = Some("check".to_string());
    set_step_running(&mut initial, "check");
    let entry = Arc::new(PreparedEntry {
        state: Mutex::new(initial.clone()),
        cancel: Arc::new(AtomicBool::new(false)),
        active: Arc::new(AtomicBool::new(true)),
        source: requested.clone(),
        started_at: now_ms(),
    });
    guard.insert(key, entry.clone());
    drop(guard);
    let data_dir = data_dir.to_path_buf();
    let provider = provider.clone();
    let thread_entry = entry.clone();
    let spawned = std::thread::Builder::new()
        .name("h-agent-voice-prepare".to_string())
        .spawn(move || run_prepare(data_dir, provider, requested, thread_entry));
    if let Err(err) = spawned {
        let mut state = lock_state(&entry);
        state.phase = "failed".to_string();
        state.message = Some(format!("could not start preparation thread: {err}"));
        entry.active.store(false, Ordering::SeqCst);
        return Err(VoiceError::new(
            "service-error",
            "could not start preparation thread",
        ));
    }
    Ok(initial)
}

/// Request cancellation; the worker reports `cancelled` at its next checkpoint.
pub fn prepare_cancel(data_dir: &Path, provider: &ProviderConfig) -> PreparationState {
    let key = entry_key(data_dir, &provider.id);
    if let Ok(guard) = registry().lock() {
        if let Some(entry) = guard.get(&key) {
            if entry.active.load(Ordering::SeqCst) {
                entry.cancel.store(true, Ordering::SeqCst);
                let mut state = lock_state(entry);
                let step = state.step.clone().unwrap_or_else(|| "model".to_string());
                state.phase = "cancelling".to_string();
                state.started_at = Some(entry.started_at);
                state.step = Some(step);
                return state.clone();
            }
            return lock_state(entry).clone();
        }
    }
    preparation_state(data_dir, provider)
}

/// Download source origins advertised for one provider (`downloadSources`).
pub fn download_sources(provider: &ProviderConfig) -> Vec<String> {
    if provider.explicit_model_configured() {
        Vec::new()
    } else {
        provider.effective_model_origins()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_templates_split_quotes_and_reject_unclosed_quotes() {
        let words =
            split_command_template("whisper -f {input} --prompt \"hello world\"").expect("splits");
        assert_eq!(
            words,
            vec!["whisper", "-f", "{input}", "--prompt", "hello world"]
        );
        assert!(split_command_template("whisper \"unclosed").is_err());
    }

    #[test]
    fn command_transcript_reads_sherpa_json_or_last_plain_line() {
        let sherpa = b"config log line\n{\"text\":\"hello world\",\"tokens\":[]}\n";
        assert_eq!(
            parse_command_transcript(sherpa).expect("json"),
            "hello world"
        );
        let plain = b"first line\nsecond line\n\n";
        assert_eq!(
            parse_command_transcript(plain).expect("plain"),
            "second line"
        );
        assert!(parse_command_transcript(b"   \n").is_err());
    }

    #[test]
    fn command_transcript_parses_json_without_truncating_inner_text() {
        let line = r#"{"text":"你好，世界","tokens":["你"]}"#.as_bytes();
        assert_eq!(parse_command_transcript(line).expect("text"), "你好，世界");
    }

    #[test]
    fn preparation_state_starts_unprepared_for_a_fresh_data_dir() {
        let dir = std::env::temp_dir().join(format!("h-agent-voice-prep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let config = super::super::config::VoiceConfig::default();
        let provider = config.stt_provider("sensevoice-local").expect("builtin");
        let state = preparation_state(&dir, provider);
        assert_eq!(state.phase, "unprepared");
        let steps = state.steps.expect("steps");
        assert_eq!(steps.len(), 4);
        assert!(steps.iter().all(|step| step.status == "pending"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_template_validation_requires_placeholders() {
        let mut provider = ProviderConfig {
            id: "cmd".to_string(),
            kind: "command".to_string(),
            enabled: true,
            ..Default::default()
        };
        assert!(!command_template_ready(&provider, true));
        provider.command = Some("whisper -f {input}".to_string());
        assert!(command_template_ready(&provider, true));
        provider.command = Some("whisper -f input".to_string());
        assert!(!command_template_ready(&provider, true));

        let mut tts = ProviderConfig {
            id: "tts".to_string(),
            kind: "command-tts".to_string(),
            enabled: true,
            ..Default::default()
        };
        assert!(!command_template_ready(&tts, false));
        tts.command = Some("espeak -f {text_file} -w {output}".to_string());
        assert!(command_template_ready(&tts, false));
    }
}
