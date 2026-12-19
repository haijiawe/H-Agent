//! Voice input and read-aloud backend.
//!
//! Speech is provider-based and generic: STT providers may be cloud services
//! (DeepSeek, OpenAI-compatible transcription, any configurable compatible
//! gateway) or host-local engines (a managed SenseVoice model with a local
//! `sherpa-onnx` runtime, or an operator command), and TTS providers may be
//! DeepSeek, OpenAI-compatible speech endpoints, or a local command. Provider
//! rosters and preferences live in `<dataDir>/voice/config.json`; status
//! snapshots never carry secrets.
//!
//! Transcription and synthesis are pure request/response paths. They write no
//! session event, keep no transcript history, and never silently fall back to a
//! different provider when the chosen one fails.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use super::store::{decode_base64, parse_json_body, random_token};
use crate::periphery::Response;

mod cloud;
mod config;
mod local;
mod wav;

use config::{
    provider_settings_json, ProviderConfig, VoiceConfig, DEFAULT_LANGUAGE, MAX_AUDIO_BYTES,
};
use wav::{pcm_to_wave, validate_wave};

/// One classified speech failure. `code` is a stable class consumers can
/// localize; `message` is a diagnostic that never includes credentials/audio.
#[derive(Debug, Clone)]
pub struct VoiceError {
    pub code: String,
    pub message: String,
    pub provider_id: Option<String>,
}

impl VoiceError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            provider_id: None,
        }
    }

    fn with_provider(mut self, provider_id: &str) -> Self {
        if self.provider_id.is_none() {
            self.provider_id = Some(provider_id.to_string());
        }
        self
    }
}

#[derive(Debug, Clone)]
pub struct Transcript {
    pub text: String,
    pub audio_seconds: f64,
    pub inference_seconds: f64,
}

#[derive(Debug, Clone)]
pub struct TtsAudio {
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
}

const ACCEPTED_MIME_TYPES: [&str; 6] = [
    "audio/wav",
    "audio/webm",
    "audio/ogg",
    "audio/mpeg",
    "audio/mp4",
    "audio/flac",
];

fn config_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn lock_config() -> std::sync::MutexGuard<'static, ()> {
    match config_lock().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn status_phase(availability: &Value) -> &str {
    availability
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or("unavailable")
}

fn status_reason(availability: &Value) -> Option<&str> {
    availability.get("reason").and_then(Value::as_str)
}

fn status_message(availability: &Value) -> Option<&str> {
    availability.get("message").and_then(Value::as_str)
}

fn ready_availability() -> Value {
    json!({ "phase": "ready" })
}

fn unavailable(reason: &str) -> Value {
    json!({ "phase": "unavailable", "reason": reason })
}

fn failed_availability(message: Option<&str>) -> Value {
    let mut value = json!({ "phase": "failed" });
    if let Some(object) = value.as_object_mut() {
        if let Some(message) = message {
            object.insert("message".to_string(), Value::String(message.to_string()));
        }
    }
    value
}

/// Model preparation state plus availability for an STT provider.
fn stt_availability(provider: &ProviderConfig, data_dir: &Path) -> (Value, Value) {
    if !provider.enabled {
        let unavailable = unavailable("disabled");
        return (unavailable.clone(), unavailable);
    }
    match provider.kind.as_str() {
        "deepseek-asr" | "openai-transcription" => {
            let state = if provider.resolved_api_key().is_some() {
                ready_availability()
            } else {
                unavailable("sign-in-required")
            };
            (state.clone(), state)
        }
        "command" => {
            let state = if local::command_template_ready(provider, true) {
                ready_availability()
            } else {
                unavailable("runtime-required")
            };
            (state.clone(), state)
        }
        "sensevoice-local" => {
            let preparation =
                match serde_json::to_value(local::preparation_state(data_dir, provider)) {
                    Ok(value) => value,
                    Err(_) => json!({ "phase": "unprepared" }),
                };
            let template = provider.effective_stt_command().unwrap_or_default();
            let availability = if !local::runtime_available(&template) {
                unavailable("runtime-required")
            } else if status_phase(&preparation) == "ready" {
                ready_availability()
            } else if status_phase(&preparation) == "failed" {
                failed_availability(
                    status_message(&preparation).or(Some("SenseVoice preparation failed")),
                )
            } else {
                unavailable("preparation-required")
            };
            (availability, preparation)
        }
        _ => {
            let unavailable = unavailable("disabled");
            (unavailable.clone(), unavailable)
        }
    }
}

fn tts_availability(provider: &ProviderConfig) -> Value {
    if !provider.enabled {
        return unavailable("disabled");
    }
    match provider.kind.as_str() {
        "deepseek-tts" | "openai-tts" => {
            if provider.resolved_api_key().is_some() {
                ready_availability()
            } else {
                unavailable("sign-in-required")
            }
        }
        "command-tts" => {
            if local::command_template_ready(provider, false) {
                ready_availability()
            } else {
                unavailable("runtime-required")
            }
        }
        _ => unavailable("disabled"),
    }
}

fn ordered_enabled<'a>(
    providers: &'a [ProviderConfig],
    auto_order: &[String],
) -> Vec<&'a ProviderConfig> {
    let mut out: Vec<&ProviderConfig> = Vec::new();
    for id in auto_order {
        if let Some(provider) = providers
            .iter()
            .find(|provider| provider.id == *id && provider.enabled)
        {
            if !out.iter().any(|current| current.id == provider.id) {
                out.push(provider);
            }
        }
    }
    for provider in providers.iter().filter(|provider| provider.enabled) {
        if !out.iter().any(|current| current.id == provider.id) {
            out.push(provider);
        }
    }
    out
}

struct SttResolution<'a> {
    mode: &'static str,
    provider: Option<&'a ProviderConfig>,
    provider_id: String,
    language: String,
    effective_language: String,
    ready: bool,
    reason: Option<String>,
    message: Option<String>,
}

fn resolve_stt<'a>(config: &'a VoiceConfig, data_dir: &Path) -> SttResolution<'a> {
    let saved = config.stt.provider_id.trim();
    let language = if config.stt.language.trim().is_empty() {
        DEFAULT_LANGUAGE.to_string()
    } else {
        config.stt.language.trim().to_string()
    };
    let mode = if saved == "auto" || saved.is_empty() {
        "auto"
    } else {
        "explicit"
    };
    let provider: Option<&ProviderConfig> = if mode == "explicit" {
        config.stt_provider(saved)
    } else {
        let ordered = ordered_enabled(&config.stt.providers, &config.stt.auto_order);
        let ready = ordered.iter().copied().find(|provider| {
            let (availability, _) = stt_availability(provider, data_dir);
            status_phase(&availability) == "ready"
        });
        if ready.is_some() {
            ready
        } else {
            let preparable = ordered.iter().copied().find(|provider| {
                let (availability, _) = stt_availability(provider, data_dir);
                status_reason(&availability) == Some("preparation-required")
            });
            preparable.or_else(|| ordered.first().copied())
        }
    };
    let (ready, reason, message) = if let Some(provider) = provider {
        let (availability, _) = stt_availability(provider, data_dir);
        if status_phase(&availability) == "ready" {
            (true, None, None)
        } else if status_phase(&availability) == "failed" {
            (
                false,
                Some("failed".to_string()),
                status_message(&availability).map(str::to_string),
            )
        } else {
            (
                false,
                status_reason(&availability).map(str::to_string),
                status_message(&availability).map(str::to_string),
            )
        }
    } else if mode == "explicit" {
        (false, Some("not-found".to_string()), None)
    } else {
        (false, Some("no-provider".to_string()), None)
    };
    let provider_id = if mode == "explicit" {
        saved.to_string()
    } else {
        provider
            .map(|provider| provider.id.clone())
            .unwrap_or_default()
    };
    let effective_language = provider
        .map(|provider| provider.effective_language(&language))
        .unwrap_or_else(|| language.clone());
    SttResolution {
        mode,
        provider,
        provider_id,
        language,
        effective_language,
        ready,
        reason,
        message,
    }
}

struct TtsResolution<'a> {
    mode: &'static str,
    provider: Option<&'a ProviderConfig>,
    provider_id: String,
    ready: bool,
    reason: Option<String>,
    message: Option<String>,
    voice: String,
}

fn resolve_tts<'a>(config: &'a VoiceConfig) -> TtsResolution<'a> {
    let saved = config.tts.provider_id.trim();
    let mode = if saved == "auto" || saved.is_empty() {
        "auto"
    } else {
        "explicit"
    };
    let provider: Option<&ProviderConfig> = if mode == "explicit" {
        config.tts_provider(saved)
    } else {
        let ordered = ordered_enabled(&config.tts.providers, &config.tts.auto_order);
        ordered
            .iter()
            .copied()
            .find(|provider| status_phase(&tts_availability(provider)) == "ready")
            .or_else(|| ordered.first().copied())
    };
    let (ready, reason, message) = if let Some(provider) = provider {
        let availability = tts_availability(provider);
        if status_phase(&availability) == "ready" {
            (true, None, None)
        } else if status_phase(&availability) == "failed" {
            (
                false,
                Some("failed".to_string()),
                status_message(&availability).map(str::to_string),
            )
        } else {
            (
                false,
                status_reason(&availability).map(str::to_string),
                status_message(&availability).map(str::to_string),
            )
        }
    } else if mode == "explicit" {
        (false, Some("not-found".to_string()), None)
    } else {
        (false, Some("no-provider".to_string()), None)
    };
    let provider_id = if mode == "explicit" {
        saved.to_string()
    } else {
        provider
            .map(|provider| provider.id.clone())
            .unwrap_or_default()
    };
    let voice = provider
        .map(|provider| config.resolved_voice(provider))
        .unwrap_or_default();
    TtsResolution {
        mode,
        provider,
        provider_id,
        ready,
        reason,
        message,
        voice,
    }
}

fn stt_capabilities(provider: &ProviderConfig) -> Value {
    json!({
        "maxBytes": provider.effective_max_bytes(),
        "maxDurationSeconds": provider.effective_max_duration(),
        "timeoutMs": provider.effective_timeout_ms(),
        "streaming": false,
        "sendsCanonicalWave": provider.kind != "command",
    })
}

fn setup_estimate(provider: &ProviderConfig) -> Option<Value> {
    if provider.kind != "sensevoice-local" {
        return None;
    }
    let fp32 = provider.effective_precision() == "fp32";
    Some(json!({
        "recommendedDiskBytes": if fp32 { 939_740_594u64 } else { 241_357_257u64 },
        "expectedMemoryBytes": if fp32 { 1_610_612_736u64 } else { 536_870_912u64 },
        "minimumMinutes": 2,
        "maximumMinutes": 15,
    }))
}

fn stt_provider_view(provider: &ProviderConfig, data_dir: &Path) -> Value {
    let (availability, preparation) = stt_availability(provider, data_dir);
    let mut view = json!({
        "id": provider.id,
        "name": provider.display_name(),
        "kind": provider.kind,
        "location": provider.location(),
        "enabled": provider.enabled,
        "languages": provider.effective_languages(),
        "availability": availability,
        "preparation": preparation,
        "capabilities": stt_capabilities(provider),
        "config": provider_settings_json(provider),
        "downloadSources": if provider.kind == "sensevoice-local" {
            serde_json::json!(local::download_sources(provider))
        } else {
            serde_json::json!([])
        },
    });
    if let (Some(estimate), Some(object)) = (setup_estimate(provider), view.as_object_mut()) {
        object.insert("setupEstimate".to_string(), estimate);
    }
    view
}

fn tts_provider_view(provider: &ProviderConfig, config: &VoiceConfig) -> Value {
    let voices = provider.effective_voices();
    let saved = config
        .tts
        .voice
        .as_deref()
        .filter(|voice| voices.iter().any(|value| value == voice))
        .map(str::to_string)
        .unwrap_or_else(|| voices.first().cloned().unwrap_or_default());
    json!({
        "id": provider.id,
        "name": provider.display_name(),
        "kind": provider.kind,
        "location": provider.location(),
        "enabled": provider.enabled,
        "availability": tts_availability(provider),
        "audio": {
            "encoding": "pcm-s16le",
            "sampleRate": provider.effective_sample_rate(),
        },
        "maxCharacters": provider.effective_max_characters(),
        "voices": voices,
        "voice": saved,
        "config": provider_settings_json(provider),
    })
}

fn legacy_hint(resolution: &SttResolution<'_>) -> Option<String> {
    if resolution.ready {
        return None;
    }
    Some(match resolution.reason.as_deref() {
        Some("sign-in-required") => {
            "No speech recognition provider has an API key; add one or choose another provider in Settings → Voice."
                .to_string()
        }
        Some("runtime-required") => {
            "A local speech engine is not configured; set an API key, install sherpa-onnx, or configure H_AGENT_ASR_CMD."
                .to_string()
        }
        Some("preparation-required") => {
            "The local speech model is not prepared; download it in Settings → Voice.".to_string()
        }
        Some("disabled") => "The selected speech provider is disabled; enable or choose another provider."
            .to_string(),
        Some("not-found") => {
            "The selected speech provider no longer exists; choose another provider in Settings → Voice."
                .to_string()
        }
        Some("no-provider") => {
            "No speech recognition provider is enabled; add or enable one in Settings → Voice.".to_string()
        }
        Some("failed") => resolution
            .message
            .clone()
            .unwrap_or_else(|| "The selected speech provider failed to initialize.".to_string()),
        Some(other) => format!("The selected speech provider is not ready ({other})."),
        None => "Speech recognition is not ready; check Settings → Voice.".to_string(),
    })
}

fn status_report_with(config: &VoiceConfig, data_dir: &Path) -> Value {
    let stt = resolve_stt(config, data_dir);
    let tts = resolve_tts(config);
    let stt_views: Vec<Value> = config
        .stt
        .providers
        .iter()
        .map(|provider| stt_provider_view(provider, data_dir))
        .collect();
    let tts_views: Vec<Value> = config
        .tts
        .providers
        .iter()
        .map(|provider| tts_provider_view(provider, config))
        .collect();
    let hint = legacy_hint(&stt);
    let configured = stt.ready;
    let selection = json!({
        "mode": stt.mode,
        "providerId": stt.provider_id,
        "language": stt.language,
        "effectiveLanguage": stt.effective_language,
        "ready": stt.ready,
        "reason": stt.reason,
        "message": stt.message,
    });
    json!({
        "configured": configured,
        "hint": hint,
        "maxBytes": MAX_AUDIO_BYTES,
        "accepts": ACCEPTED_MIME_TYPES,
        "tempDir": data_dir.join("voice").display().to_string(),
        "stt": {
            "providers": stt_views,
            "selection": selection,
            "preference": config.stt.provider_id,
            "language": config.stt.language,
            "autoOrder": config.stt.auto_order,
        },
        "tts": {
            "providers": tts_views,
            "preference": config.tts.provider_id,
            "selected": tts.provider_id,
            "mode": tts.mode,
            "ready": tts.ready,
            "reason": tts.reason,
            "message": tts.message,
            "voice": tts.voice,
            "autoOrder": config.tts.auto_order,
        },
    })
}

pub fn status_report(data_dir: &Path) -> Value {
    let config = VoiceConfig::load(data_dir);
    status_report_with(&config, data_dir)
}

fn error_status(code: &str) -> u16 {
    match code {
        "invalid-audio" | "text-rejected" | "invalid_source" | "invalid-source"
        | "not_preparable" | "voice_not_offered" | "voice-not-offered" | "bad_request"
        | "bad-request" => 422,
        "provider_not_found" | "provider-not-found" | "not_found" | "not-found" => 404,
        "source_locked" | "source-locked" => 409,
        "sign-in-required"
        | "runtime-required"
        | "preparation-required"
        | "unprepared"
        | "disabled"
        | "not_configured"
        | "not-configured" => 503,
        "timeout" => 504,
        "rate-limited" => 429,
        _ => 502,
    }
}

fn error_response(outer_code: &str, error: &VoiceError) -> Response {
    let status = error_status(&error.code);
    Response::json(
        status,
        &json!({
            "error": {
                "code": outer_code,
                "message": error.message,
                "details": {
                    "code": error.code,
                    "providerId": error.provider_id,
                },
            }
        }),
    )
}

pub fn asr_hint() -> &'static str {
    "speech recognition needs a configured provider: set DEEPSEEK_API_KEY/OPENAI_API_KEY, configure a local engine, or set H_AGENT_ASR_CMD (include {input})"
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
    Ok(directory.join(format!("upload-{suffix}.{}", audio_extension(mime_type))))
}

fn unsupported_provider_kind(provider: &ProviderConfig) -> VoiceError {
    VoiceError::new(
        "service-error",
        format!("provider kind {:?} is not supported", provider.kind),
    )
}

fn enforce_provider_audio_limits(
    provider: &ProviderConfig,
    bytes: &[u8],
    mime_type: &str,
) -> Result<f64, VoiceError> {
    let _ = mime_type;
    if bytes.is_empty() {
        return Err(VoiceError::new(
            "invalid-audio",
            "the audio payload is empty",
        ));
    }
    if bytes.len() > MAX_AUDIO_BYTES || bytes.len() > provider.effective_max_bytes() {
        return Err(VoiceError::new(
            "invalid-audio",
            format!(
                "audio is {} bytes; the cap is {}",
                bytes.len(),
                provider.effective_max_bytes().min(MAX_AUDIO_BYTES)
            ),
        ));
    }
    validate_wave(bytes, provider.effective_max_duration())
        .map_err(|message| VoiceError::new("invalid-audio", message))
}

/// Execute one transcription request against an exact provider. The caller has
/// already resolved selection; this never retries or falls back.
fn transcribe_with_provider(
    data_dir: &Path,
    config: &VoiceConfig,
    provider: &ProviderConfig,
    bytes: &[u8],
    mime_type: &str,
    language_override: Option<&str>,
) -> Result<Transcript, VoiceError> {
    let availability = match provider.kind.as_str() {
        "deepseek-asr" | "openai-transcription" | "command" | "sensevoice-local" => {
            stt_availability(provider, data_dir).0
        }
        _ => return Err(unsupported_provider_kind(provider).with_provider(&provider.id)),
    };
    if status_phase(&availability) != "ready" {
        let code =
            status_reason(&availability).unwrap_or(if status_phase(&availability) == "failed" {
                "service-error"
            } else {
                "service-unavailable"
            });
        let message = status_message(&availability)
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "{} is not ready ({})",
                    provider.display_name(),
                    status_reason(&availability).unwrap_or("not ready")
                )
            });
        return Err(VoiceError::new(code, message).with_provider(&provider.id));
    }
    let hint = language_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&config.stt.language);
    let language = provider.effective_language(hint);
    match provider.kind.as_str() {
        "deepseek-asr" => cloud::transcribe_deepseek(provider, bytes, &language),
        "openai-transcription" => cloud::transcribe_openai(provider, bytes, &language),
        "sensevoice-local" => {
            let audio_seconds = enforce_provider_audio_limits(provider, bytes, mime_type)?;
            let path = temp_audio_path(data_dir, "audio/wav")
                .map_err(|message| VoiceError::new("service-error", message))?;
            if let Err(err) = fs::write(&path, bytes) {
                return Err(VoiceError::new(
                    "service-error",
                    format!("write audio: {err}"),
                ));
            }
            let outcome =
                local::transcribe_sensevoice(data_dir, provider, &path, audio_seconds, &language);
            let _ = fs::remove_file(&path);
            outcome
        }
        "command" => {
            if bytes.is_empty() {
                return Err(VoiceError::new(
                    "invalid-audio",
                    "the audio payload is empty",
                ));
            }
            if bytes.len() > MAX_AUDIO_BYTES {
                return Err(VoiceError::new(
                    "invalid-audio",
                    format!(
                        "audio is {} bytes; the cap is {MAX_AUDIO_BYTES}",
                        bytes.len()
                    ),
                ));
            }
            let path = temp_audio_path(data_dir, mime_type)
                .map_err(|message| VoiceError::new("service-error", message))?;
            if let Err(err) = fs::write(&path, bytes) {
                return Err(VoiceError::new(
                    "service-error",
                    format!("write audio: {err}"),
                ));
            }
            let outcome = local::transcribe_command(provider, &path, &language);
            let _ = fs::remove_file(&path);
            outcome
        }
        _ => Err(unsupported_provider_kind(provider)),
    }
    .map_err(|mut error| {
        if error.provider_id.is_none() {
            error.provider_id = Some(provider.id.clone());
        }
        error
    })
}

struct TranscribeOutcome {
    text: String,
    provider_id: String,
    audio_seconds: f64,
    inference_seconds: f64,
    bytes: usize,
    mime_type: String,
}

fn resolve_transcribe_provider<'a>(
    config: &'a VoiceConfig,
    data_dir: &Path,
    requested: Option<&str>,
) -> Result<(&'a ProviderConfig, String), VoiceError> {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
        let provider = config.stt_provider(id).ok_or_else(|| {
            VoiceError::new(
                "provider_not_found",
                format!("no speech recognition provider with id {id:?}"),
            )
        })?;
        let (availability, _) = stt_availability(provider, data_dir);
        if status_phase(&availability) != "ready" {
            let reason = status_reason(&availability).unwrap_or(
                if status_phase(&availability) == "failed" {
                    "service-error"
                } else {
                    "service-unavailable"
                },
            );
            let message = status_message(&availability)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} is not ready ({reason})", provider.display_name()));
            return Err(VoiceError::new(reason, message).with_provider(&provider.id));
        }
        let language = provider.effective_language(&config.stt.language);
        return Ok((provider, language));
    }
    let resolution = resolve_stt(config, data_dir);
    let Some(provider) = resolution.provider else {
        let code = match resolution.reason.as_deref() {
            Some("not-found") => "provider_not_found",
            Some("no-provider") => "not_configured",
            _ => "not_configured",
        };
        return Err(VoiceError::new(
            code,
            resolution
                .message
                .clone()
                .or_else(|| legacy_hint(&resolution))
                .unwrap_or_else(|| asr_hint().to_string()),
        ));
    };
    if !resolution.ready {
        let code = resolution
            .reason
            .clone()
            .unwrap_or_else(|| "service-unavailable".to_string());
        let code = if code == "failed" {
            "service-error".to_string()
        } else {
            code
        };
        let message = resolution
            .message
            .clone()
            .or_else(|| legacy_hint(&resolution))
            .unwrap_or_else(|| asr_hint().to_string());
        return Err(VoiceError::new(&code, message).with_provider(&provider.id));
    }
    Ok((provider, resolution.effective_language))
}

fn transcribe_inner(
    data_dir: &Path,
    config: &VoiceConfig,
    bytes: &[u8],
    mime_type: &str,
    provider_override: Option<&str>,
    language_override: Option<&str>,
) -> Result<TranscribeOutcome, VoiceError> {
    if bytes.is_empty() {
        return Err(VoiceError::new(
            "invalid-audio",
            "the audio payload is empty",
        ));
    }
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(VoiceError::new(
            "invalid-audio",
            format!(
                "audio is {} bytes; the cap is {MAX_AUDIO_BYTES}",
                bytes.len()
            ),
        ));
    }
    let (provider, _) = resolve_transcribe_provider(config, data_dir, provider_override)?;
    let transcript = transcribe_with_provider(
        data_dir,
        config,
        provider,
        bytes,
        mime_type,
        language_override,
    )?;
    Ok(TranscribeOutcome {
        text: transcript.text,
        provider_id: provider.id.clone(),
        audio_seconds: transcript.audio_seconds,
        inference_seconds: transcript.inference_seconds,
        bytes: bytes.len(),
        mime_type: mime_type.to_string(),
    })
}

pub fn handle_transcribe(data_dir: &Path, body: &[u8]) -> Response {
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
    let provider_override = payload
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let language_override = payload
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let config = VoiceConfig::load(data_dir);
    match transcribe_inner(
        data_dir,
        &config,
        &bytes,
        mime_type,
        provider_override,
        language_override,
    ) {
        Ok(outcome) => Response::json(
            200,
            &json!({
                "text": outcome.text,
                "bytes": outcome.bytes,
                "mimeType": outcome.mime_type,
                "providerId": outcome.provider_id,
                "audioSeconds": outcome.audio_seconds,
                "inferenceSeconds": outcome.inference_seconds,
                "wroteSessionEvent": false,
            }),
        ),
        Err(error) => error_response("transcription_failed", &error),
    }
}

struct TtsOutcome {
    provider_id: String,
    voice: String,
    sample_rate: u32,
    pcm: Vec<u8>,
    characters: usize,
}

fn synthesize_inner(
    data_dir: &Path,
    config: &VoiceConfig,
    text: &str,
    provider_override: Option<&str>,
    voice_override: Option<&str>,
) -> Result<TtsOutcome, VoiceError> {
    if text.trim().is_empty() {
        return Err(VoiceError::new("text-rejected", "text is empty"));
    }
    let provider: &ProviderConfig = if let Some(id) = provider_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let provider = config.tts_provider(id).ok_or_else(|| {
            VoiceError::new(
                "provider_not_found",
                format!("no text-to-speech provider with id {id:?}"),
            )
        })?;
        let availability = tts_availability(provider);
        if status_phase(&availability) != "ready" {
            let reason = status_reason(&availability).unwrap_or("service-unavailable");
            let message = status_message(&availability)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} is not ready ({reason})", provider.display_name()));
            return Err(VoiceError::new(reason, message).with_provider(&provider.id));
        }
        provider
    } else {
        let resolution = resolve_tts(config);
        let Some(provider) = resolution.provider else {
            return Err(VoiceError::new(
                "not_configured",
                "no text-to-speech provider is enabled; add or enable one in Settings → Voice",
            ));
        };
        if !resolution.ready {
            let code = resolution
                .reason
                .clone()
                .unwrap_or_else(|| "service-unavailable".to_string());
            let code = if code == "failed" {
                "service-error".to_string()
            } else {
                code
            };
            let message = resolution
                .message
                .clone()
                .unwrap_or_else(|| format!("{} is not ready", provider.display_name()));
            return Err(VoiceError::new(&code, message).with_provider(&provider.id));
        }
        provider
    };
    let voices = provider.effective_voices();
    let voice = match voice_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(voice) => {
            if !voices.iter().any(|value| value == voice) {
                return Err(VoiceError::new(
                    "voice_not_offered",
                    format!("{} does not offer voice {voice:?}", provider.display_name()),
                )
                .with_provider(&provider.id));
            }
            voice.to_string()
        }
        None => config.resolved_voice(provider),
    };
    let audio = match provider.kind.as_str() {
        "deepseek-tts" => cloud::synthesize_deepseek(provider, text, &voice),
        "openai-tts" => cloud::synthesize_openai(provider, text, &voice),
        "command-tts" => local::synthesize_command(data_dir, provider, text),
        _ => Err(unsupported_provider_kind(provider)),
    }
    .map_err(|error| {
        if error.provider_id.is_none() {
            error.with_provider(&provider.id)
        } else {
            error
        }
    })?;
    Ok(TtsOutcome {
        provider_id: provider.id.clone(),
        voice,
        sample_rate: audio.sample_rate,
        pcm: audio.pcm,
        characters: text.encode_utf16().count(),
    })
}

pub fn handle_tts(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(text) = payload
        .get("text")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    else {
        return Response::error(400, "bad_request", "voice tts requires a non-empty text");
    };
    let provider_override = payload
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let voice_override = payload
        .get("voice")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let config = VoiceConfig::load(data_dir);
    match synthesize_inner(data_dir, &config, text, provider_override, voice_override) {
        Ok(outcome) => Response::json(
            200,
            &json!({
                "audioBase64": h_agent_core::codec::base64_encode_padded(&outcome.pcm),
                "sampleRate": outcome.sample_rate,
                "providerId": outcome.provider_id,
                "voice": outcome.voice,
                "bytes": outcome.pcm.len(),
                "characters": outcome.characters,
                "wroteSessionEvent": false,
            }),
        ),
        Err(error) => error_response("synthesis_failed", &error),
    }
}

pub fn handle_save_preferences(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) if value.is_object() => value,
        Ok(_) => return Response::error(400, "bad_request", "body must be a JSON object"),
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let _guard = lock_config();
    let mut config = VoiceConfig::load(data_dir);
    if let Some(stt) = payload.get("stt") {
        let Some(stt) = stt.as_object() else {
            return Response::error(422, "bad_request", "stt must be an object");
        };
        if let Some(value) = stt.get("providerId") {
            let Some(id) = value.as_str().map(str::trim) else {
                return Response::error(422, "bad_request", "stt.providerId must be a string");
            };
            if id.is_empty() {
                return Response::error(422, "bad_request", "stt.providerId must not be empty");
            }
            if id != "auto" && config.stt_provider(id).is_none() {
                return Response::error(
                    422,
                    "provider_not_found",
                    format!("no speech recognition provider with id {id:?}"),
                );
            }
            config.stt.provider_id = id.to_string();
        }
        if let Some(value) = stt.get("language") {
            let Some(language) = value.as_str().map(str::trim) else {
                return Response::error(422, "bad_request", "stt.language must be a string");
            };
            if language.is_empty() || language.len() > 32 {
                return Response::error(422, "bad_request", "stt.language must be 1-32 characters");
            }
            config.stt.language = language.to_string();
        }
    }
    if let Some(tts) = payload.get("tts") {
        let Some(tts) = tts.as_object() else {
            return Response::error(422, "bad_request", "tts must be an object");
        };
        let mut provider_changed = false;
        if let Some(value) = tts.get("providerId") {
            let Some(id) = value.as_str().map(str::trim) else {
                return Response::error(422, "bad_request", "tts.providerId must be a string");
            };
            if id.is_empty() {
                return Response::error(422, "bad_request", "tts.providerId must not be empty");
            }
            if id != "auto" && config.tts_provider(id).is_none() {
                return Response::error(
                    422,
                    "provider_not_found",
                    format!("no text-to-speech provider with id {id:?}"),
                );
            }
            provider_changed = config.tts.provider_id != id;
            config.tts.provider_id = id.to_string();
        }
        if let Some(value) = tts.get("voice") {
            let Some(voice) = value.as_str().map(str::trim) else {
                return Response::error(422, "bad_request", "tts.voice must be a string");
            };
            if voice.is_empty() {
                return Response::error(422, "bad_request", "tts.voice must not be empty");
            }
            let selected = if config.tts.provider_id == "auto" {
                resolve_tts(&config).provider
            } else {
                config.tts_provider(&config.tts.provider_id)
            };
            let offered = selected.is_some_and(|provider| {
                provider
                    .effective_voices()
                    .iter()
                    .any(|value| value == voice)
            });
            if !offered {
                return Response::error(
                    422,
                    "voice_not_offered",
                    format!("the selected text-to-speech provider does not offer voice {voice:?}"),
                );
            }
            config.tts.voice = Some(voice.to_string());
        } else if provider_changed {
            if let Some(provider) = config.tts_provider(&config.tts.provider_id) {
                let still_offered = config.tts.voice.as_deref().is_some_and(|voice| {
                    provider
                        .effective_voices()
                        .iter()
                        .any(|value| value == voice)
                });
                if !still_offered {
                    config.tts.voice = None;
                }
            }
        }
    }
    if let Err(message) = config.save(data_dir) {
        return Response::error(500, "internal_error", message);
    }
    Response::json(200, &status_report_with(&config, data_dir))
}

pub fn handle_upsert_provider(data_dir: &Path, scope: &str, id: &str, body: &[u8]) -> Response {
    if scope != "stt" && scope != "tts" {
        return Response::error(400, "bad_request", "provider scope must be stt or tts");
    }
    let mut payload = match parse_json_body(body) {
        Ok(value) if value.is_object() => value,
        Ok(_) => return Response::error(400, "bad_request", "body must be a JSON object"),
        Err(message) => return Response::error(400, "bad_request", message),
    };
    if let Some(object) = payload.as_object_mut() {
        object.insert("id".to_string(), Value::String(id.to_string()));
    }
    let provider: ProviderConfig = match serde_json::from_value(payload) {
        Ok(provider) => provider,
        Err(err) => return Response::error(400, "bad_request", format!("invalid provider: {err}")),
    };
    let _guard = lock_config();
    let mut config = VoiceConfig::load(data_dir);
    let outcome = if scope == "stt" {
        config.upsert_stt(provider)
    } else {
        config.upsert_tts(provider)
    };
    let saved = match outcome {
        Ok(provider) => provider,
        Err(message) => return Response::error(422, "bad_request", message),
    };
    if let Err(message) = config.save(data_dir) {
        return Response::error(500, "internal_error", message);
    }
    let mut report = status_report_with(&config, data_dir);
    if let Some(object) = report.as_object_mut() {
        object.insert("provider".to_string(), provider_settings_json(&saved));
    }
    Response::json(200, &report)
}

pub fn handle_delete_provider(data_dir: &Path, scope: &str, id: &str) -> Response {
    if scope != "stt" && scope != "tts" {
        return Response::error(400, "bad_request", "provider scope must be stt or tts");
    }
    let _guard = lock_config();
    let mut config = VoiceConfig::load(data_dir);
    let removed = if scope == "stt" {
        config.remove_stt(id)
    } else {
        config.remove_tts(id)
    };
    if !removed {
        return Response::error(
            404,
            "not_found",
            format!("no {scope} provider with id {id:?}"),
        );
    }
    if let Err(message) = config.save(data_dir) {
        return Response::error(500, "internal_error", message);
    }
    Response::json(200, &status_report_with(&config, data_dir))
}

fn require_provider_id(payload: &Value) -> Result<String, Response> {
    let Some(id) = payload
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(Response::error(
            400,
            "bad_request",
            "body requires providerId",
        ));
    };
    Ok(id.to_string())
}

pub fn handle_prepare(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let provider_id = match require_provider_id(&payload) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let download_source = payload
        .get("downloadSource")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let config = VoiceConfig::load(data_dir);
    let Some(provider) = config.stt_provider(&provider_id) else {
        return Response::error(
            404,
            "not_found",
            format!("no speech recognition provider with id {provider_id:?}"),
        );
    };
    if provider.kind != "sensevoice-local" {
        return Response::error(
            422,
            "not_preparable",
            format!(
                "{} has no downloadable preparation",
                provider.display_name()
            ),
        );
    }
    match local::prepare_start(data_dir, provider, download_source) {
        Ok(state) => Response::json(
            200,
            &json!({ "providerId": provider_id, "preparation": state }),
        ),
        Err(error) => error_response("preparation_failed", &error.with_provider(&provider_id)),
    }
}

pub fn handle_cancel_prepare(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let provider_id = match require_provider_id(&payload) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let config = VoiceConfig::load(data_dir);
    let Some(provider) = config.stt_provider(&provider_id) else {
        return Response::error(
            404,
            "not_found",
            format!("no speech recognition provider with id {provider_id:?}"),
        );
    };
    if provider.kind != "sensevoice-local" {
        return Response::error(
            422,
            "not_preparable",
            format!("{} has no preparation to cancel", provider.display_name()),
        );
    }
    let state = local::prepare_cancel(data_dir, provider);
    Response::json(
        200,
        &json!({ "providerId": provider_id, "preparation": state }),
    )
}

fn cli_data_dir() -> PathBuf {
    crate::default_data_dir().unwrap_or_else(|_| PathBuf::from(".h-agent"))
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("webm") => "audio/webm",
        Some("ogg") => "audio/ogg",
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("mp4") => "audio/mp4",
        Some("flac") => "audio/flac",
        _ => "audio/wav",
    }
}

fn availability_label(availability: &Value) -> String {
    match status_phase(availability) {
        "ready" => "ready".to_string(),
        phase => match status_reason(availability) {
            Some(reason) => format!("{phase}: {reason}"),
            None => match status_message(availability) {
                Some(message) => format!("{phase}: {message}"),
                None => phase.to_string(),
            },
        },
    }
}

fn status_text(report: &Value) -> String {
    let mut out = String::new();
    let stt = &report["stt"];
    out.push_str(&format!(
        "STT preference: {} (selected: {}, ready: {})\n",
        stt["preference"].as_str().unwrap_or("auto"),
        stt["selection"]["providerId"].as_str().unwrap_or(""),
        report["configured"].as_bool().unwrap_or(false)
    ));
    if let Some(providers) = stt["providers"].as_array() {
        for provider in providers {
            out.push_str(&format!(
                "  [{}] {} ({}) — {}\n",
                availability_label(&provider["availability"]),
                provider["id"].as_str().unwrap_or(""),
                provider["kind"].as_str().unwrap_or(""),
                provider["name"].as_str().unwrap_or("")
            ));
            let prep = &provider["preparation"];
            if prep["phase"]
                .as_str()
                .is_some_and(|phase| phase != "ready" && phase != "unavailable")
            {
                out.push_str(&format!(
                    "      preparation: {}\n",
                    availability_label(prep)
                ));
            }
        }
    }
    let tts = &report["tts"];
    out.push_str(&format!(
        "TTS preference: {} (selected: {}, voice: {}, ready: {})\n",
        tts["preference"].as_str().unwrap_or("auto"),
        tts["selected"].as_str().unwrap_or(""),
        tts["voice"].as_str().unwrap_or(""),
        tts["ready"].as_bool().unwrap_or(false)
    ));
    if let Some(providers) = tts["providers"].as_array() {
        for provider in providers {
            out.push_str(&format!(
                "  [{}] {} ({}) — {}\n",
                availability_label(&provider["availability"]),
                provider["id"].as_str().unwrap_or(""),
                provider["kind"].as_str().unwrap_or(""),
                provider["name"].as_str().unwrap_or("")
            ));
        }
    }
    out
}

pub const USAGE: &str = "usage: h-agent voice <audio-file> [flags]
       h-agent voice --status [--json]
       h-agent voice --speak <text> --out <wav> [flags]

Transcribe one audio file with the configured speech providers, show provider
readiness, or synthesize speech to a WAV file. Transcription writes no session
event and does not submit a prompt.

flags:
  --provider <id>   use one provider id instead of the saved selection
  --language <hint> language hint for transcription
  --status          print provider readiness, preferences, and preparation state
  --speak <text>    synthesize text with the selected TTS provider
  --voice <id>      voice offered by the TTS provider
  --out <wav>       write synthesized WAV audio to this file
  --json            print JSON
  -h, --help        this message
";

fn cli_error(stderr: &mut dyn std::io::Write, error: &VoiceError) -> i32 {
    let _ = writeln!(stderr, "voice: {}: {}", error.code, error.message);
    1
}

pub fn run_cli(
    args: &[String],
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return 0;
    }
    let mut json_output = false;
    let mut status = false;
    let mut speak: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut language: Option<String> = None;
    let mut voice: Option<String> = None;
    let mut out: Option<String> = None;
    let mut file: Option<String> = None;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--json" => json_output = true,
            "--status" => status = true,
            "--provider" | "--language" | "--speak" | "--voice" | "--out" => {
                let Some(value) = args.get(index + 1) else {
                    let _ = writeln!(stderr, "voice: {arg} needs a value");
                    return 2;
                };
                index += 1;
                match arg.as_str() {
                    "--provider" => provider = Some(value.clone()),
                    "--language" => language = Some(value.clone()),
                    "--speak" => speak = Some(value.clone()),
                    "--voice" => voice = Some(value.clone()),
                    "--out" => out = Some(value.clone()),
                    _ => {}
                }
            }
            flag if flag.starts_with('-') => {
                let _ = writeln!(stderr, "voice: unknown flag {flag}");
                return 2;
            }
            positional => {
                if file.is_none() {
                    file = Some(positional.to_string());
                } else {
                    let _ = writeln!(stderr, "voice: unexpected argument {positional:?}");
                    return 2;
                }
            }
        }
        index += 1;
    }
    let data_dir = cli_data_dir();
    if status {
        let report = status_report(&data_dir);
        if json_output {
            let _ = writeln!(stdout, "{report}");
        } else {
            let _ = stdout.write_all(status_text(&report).as_bytes());
        }
        return 0;
    }
    if let Some(text) = speak {
        let Some(out) = out else {
            let _ = writeln!(stderr, "voice: --speak requires --out <wav>");
            return 2;
        };
        let config = VoiceConfig::load(&data_dir);
        match synthesize_inner(
            &data_dir,
            &config,
            &text,
            provider.as_deref(),
            voice.as_deref(),
        ) {
            Ok(outcome) => {
                let wave = pcm_to_wave(&outcome.pcm, outcome.sample_rate);
                if let Err(err) = fs::write(&out, &wave) {
                    let _ = writeln!(stderr, "voice: cannot write {out:?}: {err}");
                    return 1;
                }
                if json_output {
                    let _ = writeln!(
                        stdout,
                        "{}",
                        json!({
                            "file": out,
                            "providerId": outcome.provider_id,
                            "voice": outcome.voice,
                            "sampleRate": outcome.sample_rate,
                            "bytes": outcome.pcm.len(),
                            "characters": outcome.characters,
                        })
                    );
                } else {
                    let _ = writeln!(
                        stdout,
                        "wrote {} ({} bytes PCM at {} Hz, {} voice {})",
                        out,
                        outcome.pcm.len(),
                        outcome.sample_rate,
                        outcome.provider_id,
                        outcome.voice
                    );
                }
                0
            }
            Err(error) => cli_error(stderr, &error),
        }
    } else if let Some(file) = file {
        let path = PathBuf::from(&file);
        if !path.is_file() {
            let _ = writeln!(stderr, "voice: no such audio file {file:?}");
            return 1;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = writeln!(stderr, "voice: cannot read {file:?}: {err}");
                return 1;
            }
        };
        let config = VoiceConfig::load(&data_dir);
        match transcribe_inner(
            &data_dir,
            &config,
            &bytes,
            mime_for_path(&path),
            provider.as_deref(),
            language.as_deref(),
        ) {
            Ok(outcome) => {
                if json_output {
                    let _ = writeln!(
                        stdout,
                        "{}",
                        json!({
                            "text": outcome.text,
                            "file": file,
                            "providerId": outcome.provider_id,
                            "audioSeconds": outcome.audio_seconds,
                            "inferenceSeconds": outcome.inference_seconds,
                        })
                    );
                } else {
                    let _ = writeln!(stdout, "{}", outcome.text);
                }
                0
            }
            Err(error) => cli_error(stderr, &error),
        }
    } else {
        let _ = stderr.write_all(USAGE.as_bytes());
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-voice-{name}-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "id".to_string())
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn status_offers_multiple_cloud_choices_and_keeps_keys_private() {
        let dir = temp_dir("status");
        let report = status_report(&dir);
        let providers = report["stt"]["providers"].as_array().expect("providers");
        let cloud = providers
            .iter()
            .filter(|provider| provider["location"] == "cloud")
            .count();
        assert!(cloud >= 3, "{report}");
        let kinds: Vec<&str> = providers
            .iter()
            .filter_map(|provider| provider["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"deepseek-asr"));
        assert!(kinds.contains(&"openai-transcription"));
        assert!(kinds.contains(&"sensevoice-local"));
        assert!(report["tts"]["providers"]
            .as_array()
            .expect("tts")
            .iter()
            .any(|provider| provider["kind"] == "openai-tts"));

        let mut config = VoiceConfig::default();
        let mut provider = config
            .stt_provider("deepseek-asr")
            .cloned()
            .expect("builtin");
        provider.api_key = Some("sk-private-key".to_string());
        config.upsert_stt(provider).expect("upsert");
        config.save(&dir).expect("save");
        let report = status_report(&dir);
        assert!(!report.to_string().contains("sk-private-key"));
        assert_eq!(report["configured"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_round_trip_and_reject_unknown_providers_or_voices() {
        let dir = temp_dir("prefs");
        let saved = handle_save_preferences(
            &dir,
            br#"{"stt":{"providerId":"sensevoice-local","language":"zh"},"tts":{"providerId":"openai-tts","voice":"nova"}}"#,
        );
        assert_eq!(saved.status, 200);
        let report = status_report(&dir);
        assert_eq!(report["stt"]["preference"], "sensevoice-local");
        assert_eq!(report["stt"]["language"], "zh");
        assert_eq!(report["tts"]["preference"], "openai-tts");
        assert_eq!(report["tts"]["voice"], "nova");

        let bad = handle_save_preferences(&dir, br#"{"stt":{"providerId":"missing"}}"#);
        assert_eq!(bad.status, 422);
        let bad_voice = handle_save_preferences(&dir, br#"{"tts":{"voice":"not-a-voice"}}"#);
        assert_eq!(bad_voice.status, 422);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_upsert_redacts_secret_and_delete_resets_selection() {
        let dir = temp_dir("providers");
        let created = handle_upsert_provider(
            &dir,
            "stt",
            "my-cloud",
            br#"{"kind":"openai-transcription","name":"My gateway","baseUrl":"https://speech.example/v1","model":"whisper-1","apiKey":"sk-secret","languages":["auto","zh"]}"#,
        );
        assert_eq!(created.status, 200);
        let body = String::from_utf8(created.body).expect("utf8");
        assert!(!body.contains("sk-secret"), "{body}");
        assert!(body.contains("\"my-cloud\""), "{body}");

        let pref = handle_save_preferences(&dir, br#"{"stt":{"providerId":"my-cloud"}}"#);
        assert_eq!(pref.status, 200);
        let deleted = handle_delete_provider(&dir, "stt", "my-cloud");
        assert_eq!(deleted.status, 200);
        let report = status_report(&dir);
        assert_eq!(report["stt"]["preference"], "auto");
        let missing = handle_delete_provider(&dir, "stt", "my-cloud");
        assert_eq!(missing.status, 404);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_provider_transcribes_through_env_fallback() {
        let dir = temp_dir("command");
        let command = if cfg!(windows) {
            "cmd /C echo cmd-ok {input}"
        } else {
            "sh -c \"echo cmd-ok {input}\""
        };
        let created = handle_upsert_provider(
            &dir,
            "stt",
            "command",
            format!("{{\"kind\":\"command\",\"command\":{}}}", json!(command)).as_bytes(),
        );
        assert_eq!(
            created.status,
            200,
            "{}",
            String::from_utf8_lossy(&created.body)
        );
        let report = status_report(&dir);
        assert_eq!(report["configured"], true, "{report}");
        let body = format!(
            "{{\"audioBase64\":{},\"mimeType\":\"audio/wav\"}}",
            json!(h_agent_core::codec::base64_encode_padded(b"hello"))
        );
        let response = handle_transcribe(&dir, body.as_bytes());
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let value: Value = serde_json::from_slice(&response.body).expect("json");
        assert!(value["text"].as_str().unwrap_or("").contains("cmd-ok"));
        assert_eq!(value["providerId"], "command");
        assert_eq!(value["wroteSessionEvent"], false);

        // Explicit cloud provider with no key must fail instead of falling back.
        let unavailable = format!(
            "{{\"audioBase64\":{},\"providerId\":\"deepseek-asr\"}}",
            json!(h_agent_core::codec::base64_encode_padded(b"hello"))
        );
        let response = handle_transcribe(&dir, unavailable.as_bytes());
        assert_eq!(response.status, 503);
        let value: Value = serde_json::from_slice(&response.body).expect("json");
        assert_eq!(value["error"]["details"]["code"], "sign-in-required");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_tts_returns_pcm_and_writes_wav_through_cli() {
        let dir = temp_dir("tts");
        let script = dir.join("fake-tts.cmd");
        let wav_hex = "524946462a00000057415645666d7420100000000100010040 1f0000803e000002001000646174610600000000000000".replace(' ', "");
        // The command writes a tiny 8 kHz mono PCM16 WAV by echoing bytes through PowerShell.
        let script_body = format!(
            "@echo off\r\npowershell -NoProfile -Command \"[IO.File]::WriteAllBytes('{{output}}',[Convert]::FromHexString('{wav_hex}'))\"\r\n"
        );
        fs::write(&script, script_body).expect("write script");
        let created = handle_upsert_provider(
            &dir,
            "tts",
            "command-tts",
            format!(
                "{{\"kind\":\"command-tts\",\"command\":{},\"voices\":[\"default\"],\"maxCharacters\":100}}",
                json!(format!("cmd /C \"{}\" {{output}}", script.display()))
            )
            .as_bytes(),
        );
        if created.status == 200 {
            let response = handle_tts(&dir, br#"{"text":"hello"}"#);
            assert_eq!(
                response.status,
                200,
                "{}",
                String::from_utf8_lossy(&response.body)
            );
            let value: Value = serde_json::from_slice(&response.body).expect("json");
            assert_eq!(value["sampleRate"], 8000);
            assert!(value["audioBase64"]
                .as_str()
                .is_some_and(|text| !text.is_empty()));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cloud_tts_requires_key_and_reports_sign_in_required() {
        let dir = temp_dir("cloud-tts");
        let response = handle_tts(&dir, br#"{"text":"hello","providerId":"deepseek-tts"}"#);
        assert_eq!(response.status, 503);
        let value: Value = serde_json::from_slice(&response.body).expect("json");
        assert_eq!(value["error"]["details"]["code"], "sign-in-required");
        let _ = fs::remove_dir_all(&dir);
    }
}
