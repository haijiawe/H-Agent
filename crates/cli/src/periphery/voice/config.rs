//! Persistent voice configuration: ordered STT/TTS provider rosters, saved
//! selections, and provider settings. Secrets are accepted inline or read from
//! an environment variable, and are never copied into status snapshots.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::periphery::store::write_json;

pub const DEFAULT_STT_PROVIDER: &str = "auto";
pub const DEFAULT_TTS_PROVIDER: &str = "auto";
pub const DEFAULT_LANGUAGE: &str = "auto";
pub const MAX_AUDIO_BYTES: usize = 8 << 20;
pub const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
pub const SENSEVOICE_DEFAULT_ORIGINS: [&str; 2] =
    ["https://huggingface.co", "https://hf-mirror.com"];
pub const DEFAULT_SENSEVOICE_COMMAND: &str = "sherpa-onnx-offline --tokens={tokens} --sense-voice-model={model} --sense-voice-language={language} --num-threads={threads} {input}";

pub const STT_KINDS: [&str; 4] = [
    "deepseek-asr",
    "openai-transcription",
    "command",
    "sensevoice-local",
];
pub const TTS_KINDS: [&str; 3] = ["deepseek-tts", "openai-tts", "command-tts"];

fn default_true() -> bool {
    true
}

fn default_stt_provider() -> String {
    DEFAULT_STT_PROVIDER.to_string()
}

fn default_tts_provider() -> String {
    DEFAULT_TTS_PROVIDER.to_string()
}

fn default_language() -> String {
    DEFAULT_LANGUAGE.to_string()
}

/// One STT or TTS provider. Fields that do not apply to a kind stay absent;
/// readers fill effective defaults through the helper methods below.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub languages: Option<Vec<String>>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub max_duration_seconds: Option<f64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub voices: Option<Vec<String>>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub max_characters: Option<u32>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub precision: Option<String>,
    #[serde(default)]
    pub model_directory: Option<String>,
    #[serde(default)]
    pub vad_model_path: Option<String>,
    #[serde(default)]
    pub model_origins: Option<Vec<String>>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default, skip_serializing)]
    pub clear_api_key: Option<bool>,
}

impl ProviderConfig {
    pub fn kind_label(kind: &str) -> &'static str {
        match kind {
            "deepseek-asr" => "DeepSeek ASR",
            "openai-transcription" => "OpenAI-compatible transcription",
            "command" => "Local command",
            "sensevoice-local" => "SenseVoice (local)",
            "deepseek-tts" => "DeepSeek TTS",
            "openai-tts" => "OpenAI-compatible TTS",
            "command-tts" => "Local TTS command",
            _ => "Voice provider",
        }
    }

    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| Self::kind_label(&self.kind).to_string())
    }

    pub fn is_local(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "command" | "sensevoice-local" | "command-tts"
        )
    }

    pub fn location(&self) -> &'static str {
        if self.is_local() {
            "host-local"
        } else {
            "cloud"
        }
    }

    pub fn effective_base_url(&self) -> String {
        self.base_url
            .clone()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| match self.kind.as_str() {
                "deepseek-asr" | "deepseek-tts" => DEEPSEEK_BASE_URL.to_string(),
                "openai-tts" => OPENAI_BASE_URL.to_string(),
                _ => OPENAI_BASE_URL.to_string(),
            })
    }

    pub fn effective_model(&self) -> Option<String> {
        self.model
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| match self.kind.as_str() {
                "openai-transcription" => Some("whisper-1".to_string()),
                "openai-tts" => Some("gpt-4o-mini-tts".to_string()),
                _ => None,
            })
    }

    pub fn effective_api_key_env(&self) -> String {
        self.api_key_env
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| match self.kind.as_str() {
                "deepseek-asr" | "deepseek-tts" => "DEEPSEEK_API_KEY".to_string(),
                "openai-transcription" | "openai-tts" => "OPENAI_API_KEY".to_string(),
                _ => String::new(),
            })
    }

    /// Inline key first, then the configured environment variable.
    pub fn resolved_api_key(&self) -> Option<String> {
        if let Some(key) = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(key.to_string());
        }
        let env_name = self.effective_api_key_env();
        if env_name.is_empty() {
            return None;
        }
        std::env::var(&env_name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    pub fn effective_languages(&self) -> Vec<String> {
        self.languages
            .clone()
            .filter(|values| !values.is_empty())
            .unwrap_or_else(|| match self.kind.as_str() {
                "sensevoice-local" => vec!["auto", "zh", "en", "yue", "ja", "ko"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                "openai-transcription" => vec![
                    "auto", "zh", "en", "ja", "ko", "fr", "de", "es", "ru", "pt", "it",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                _ => vec!["auto".to_string()],
            })
    }

    /// A provider accepts the hint when it lists it; an unlisted hint becomes
    /// `auto`, matching DSH's provider contract.
    pub fn effective_language(&self, hint: &str) -> String {
        let hint = hint.trim();
        let languages = self.effective_languages();
        if languages.iter().any(|value| value == hint) {
            hint.to_string()
        } else {
            "auto".to_string()
        }
    }

    pub fn effective_max_bytes(&self) -> usize {
        self.max_bytes
            .map(|value| value as usize)
            .unwrap_or(MAX_AUDIO_BYTES)
            .clamp(1024, MAX_AUDIO_BYTES)
    }

    pub fn effective_max_duration(&self) -> f64 {
        self.max_duration_seconds.unwrap_or(120.0).clamp(0.1, 600.0)
    }

    pub fn effective_timeout_ms(&self) -> u64 {
        let fallback = match self.kind.as_str() {
            "openai-transcription" | "openai-tts" => 60_000,
            "command" | "sensevoice-local" | "command-tts" => 300_000,
            _ => 30_000,
        };
        self.timeout_ms.unwrap_or(fallback).clamp(1_000, 600_000)
    }

    pub fn effective_voices(&self) -> Vec<String> {
        self.voices
            .clone()
            .filter(|values| !values.is_empty())
            .unwrap_or_else(|| match self.kind.as_str() {
                "deepseek-tts" => vec!["stella".to_string(), "tide".to_string()],
                "openai-tts" => [
                    "alloy", "ash", "coral", "echo", "fable", "onyx", "nova", "sage", "shimmer",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                _ => vec!["default".to_string()],
            })
    }

    pub fn effective_sample_rate(&self) -> u32 {
        let fallback = match self.kind.as_str() {
            "deepseek-tts" | "openai-tts" => 24_000,
            _ => 24_000,
        };
        self.sample_rate.unwrap_or(fallback).clamp(8_000, 96_000)
    }

    pub fn effective_max_characters(&self) -> u32 {
        let fallback = match self.kind.as_str() {
            "deepseek-tts" => 5000,
            "openai-tts" => 4096,
            _ => 2000,
        };
        self.max_characters.unwrap_or(fallback).clamp(1, 20_000)
    }

    pub fn effective_precision(&self) -> &str {
        match self.precision.as_deref() {
            Some("fp32") => "fp32",
            _ => "int8",
        }
    }

    pub fn effective_threads(&self) -> u32 {
        self.threads.unwrap_or(2).clamp(1, 64)
    }

    pub fn effective_model_origins(&self) -> Vec<String> {
        let origins = self
            .model_origins
            .clone()
            .filter(|values| !values.is_empty())
            .unwrap_or_else(|| {
                SENSEVOICE_DEFAULT_ORIGINS
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect()
            });
        origins
            .into_iter()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .collect()
    }

    /// Effective STT command template. The legacy `H_AGENT_ASR_CMD` is still
    /// read for the `command` provider so existing installations keep working.
    pub fn effective_stt_command(&self) -> Option<String> {
        if let Some(command) = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(command.to_string());
        }
        match self.kind.as_str() {
            "command" => std::env::var("H_AGENT_ASR_CMD")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            "sensevoice-local" => Some(DEFAULT_SENSEVOICE_COMMAND.to_string()),
            _ => None,
        }
    }

    pub fn effective_tts_command(&self) -> Option<String> {
        if let Some(command) = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(command.to_string());
        }
        match self.kind.as_str() {
            "command-tts" => std::env::var("H_AGENT_TTS_CMD")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SttSettings {
    #[serde(default = "default_stt_provider")]
    pub provider_id: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub auto_order: Vec<String>,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsSettings {
    #[serde(default = "default_tts_provider")]
    pub provider_id: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub auto_order: Vec<String>,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceConfig {
    pub stt: SttSettings,
    pub tts: TtsSettings,
}

fn base(
    id: &str,
    kind: &str,
    name: &str,
    base_url: Option<&str>,
    model: Option<&str>,
    api_key_env: Option<&str>,
) -> ProviderConfig {
    ProviderConfig {
        id: id.to_string(),
        kind: kind.to_string(),
        name: Some(name.to_string()),
        enabled: true,
        base_url: base_url.map(str::to_string),
        model: model.map(str::to_string),
        api_key: None,
        api_key_env: api_key_env.map(str::to_string),
        languages: None,
        max_bytes: None,
        max_duration_seconds: None,
        timeout_ms: None,
        voices: None,
        sample_rate: None,
        max_characters: None,
        command: None,
        precision: None,
        model_directory: None,
        vad_model_path: None,
        model_origins: None,
        threads: None,
        clear_api_key: None,
    }
}

impl Default for VoiceConfig {
    fn default() -> Self {
        let stt_providers = vec![
            {
                let mut provider = base(
                    "deepseek-asr",
                    "deepseek-asr",
                    "DeepSeek ASR",
                    Some(DEEPSEEK_BASE_URL),
                    None,
                    Some("DEEPSEEK_API_KEY"),
                );
                provider.languages = Some(vec!["auto".to_string()]);
                provider.max_duration_seconds = Some(120.0);
                provider.timeout_ms = Some(30_000);
                provider
            },
            {
                let mut provider = base(
                    "openai-whisper",
                    "openai-transcription",
                    "OpenAI Whisper",
                    Some(OPENAI_BASE_URL),
                    Some("whisper-1"),
                    Some("OPENAI_API_KEY"),
                );
                provider.max_duration_seconds = Some(120.0);
                provider.timeout_ms = Some(60_000);
                provider
            },
            {
                let mut provider = base(
                    "groq-whisper",
                    "openai-transcription",
                    "Groq Whisper",
                    Some(GROQ_BASE_URL),
                    Some("whisper-large-v3-turbo"),
                    Some("GROQ_API_KEY"),
                );
                provider.max_duration_seconds = Some(120.0);
                provider.timeout_ms = Some(60_000);
                provider
            },
            {
                let mut provider = base(
                    "sensevoice-local",
                    "sensevoice-local",
                    "SenseVoice (local)",
                    None,
                    None,
                    None,
                );
                provider.precision = Some("int8".to_string());
                provider.threads = Some(2);
                provider.max_duration_seconds = Some(120.0);
                provider.timeout_ms = Some(300_000);
                provider
            },
            {
                let mut provider = base("command", "command", "Local command", None, None, None);
                provider.timeout_ms = Some(300_000);
                provider
            },
        ];
        let tts_providers = vec![
            {
                let mut provider = base(
                    "deepseek-tts",
                    "deepseek-tts",
                    "DeepSeek TTS",
                    Some(DEEPSEEK_BASE_URL),
                    None,
                    Some("DEEPSEEK_API_KEY"),
                );
                provider.voices = Some(vec!["stella".to_string(), "tide".to_string()]);
                provider.sample_rate = Some(24_000);
                provider.max_characters = Some(5000);
                provider.timeout_ms = Some(30_000);
                provider
            },
            {
                let mut provider = base(
                    "openai-tts",
                    "openai-tts",
                    "OpenAI TTS",
                    Some(OPENAI_BASE_URL),
                    Some("gpt-4o-mini-tts"),
                    Some("OPENAI_API_KEY"),
                );
                provider.sample_rate = Some(24_000);
                provider.max_characters = Some(4096);
                provider.timeout_ms = Some(60_000);
                provider
            },
            {
                let mut provider = base(
                    "command-tts",
                    "command-tts",
                    "Local TTS command",
                    None,
                    None,
                    None,
                );
                provider.voices = Some(vec!["default".to_string()]);
                provider.sample_rate = Some(24_000);
                provider.max_characters = Some(2000);
                provider.timeout_ms = Some(120_000);
                provider
            },
        ];
        Self {
            stt: SttSettings {
                provider_id: DEFAULT_STT_PROVIDER.to_string(),
                language: DEFAULT_LANGUAGE.to_string(),
                auto_order: stt_providers
                    .iter()
                    .map(|provider| provider.id.clone())
                    .collect(),
                providers: stt_providers,
            },
            tts: TtsSettings {
                provider_id: DEFAULT_TTS_PROVIDER.to_string(),
                voice: None,
                auto_order: tts_providers
                    .iter()
                    .map(|provider| provider.id.clone())
                    .collect(),
                providers: tts_providers,
            },
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("voice").join("config.json")
}

impl VoiceConfig {
    /// Load the saved file; a missing or unreadable file yields the built-in
    /// provider roster so status stays available before any configuration.
    pub fn load(data_dir: &Path) -> Self {
        let path = config_path(data_dir);
        let Some(bytes) = fs::read(&path).ok() else {
            return Self::default();
        };
        match serde_json::from_slice::<VoiceConfig>(&bytes) {
            Ok(mut config) => {
                config.normalize_after_load();
                config
            }
            Err(_) => Self::default(),
        }
    }

    fn normalize_after_load(&mut self) {
        for (provider, is_stt) in self
            .stt
            .providers
            .iter_mut()
            .map(|provider| (provider, true))
            .chain(
                self.tts
                    .providers
                    .iter_mut()
                    .map(|provider| (provider, false)),
            )
        {
            let _ = is_stt;
            provider.clear_api_key = None;
            provider.id = provider.id.trim().to_string();
            provider.kind = provider.kind.trim().to_string();
            if provider
                .name
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
            {
                provider.name = None;
            }
            if provider.languages.as_ref().is_some_and(Vec::is_empty) {
                provider.languages = None;
            }
            if provider.voices.as_ref().is_some_and(Vec::is_empty) {
                provider.voices = None;
            }
        }
        if self.stt.auto_order.is_empty() {
            self.stt.auto_order = self
                .stt
                .providers
                .iter()
                .map(|provider| provider.id.clone())
                .collect();
        }
        if self.tts.auto_order.is_empty() {
            self.tts.auto_order = self
                .tts
                .providers
                .iter()
                .map(|provider| provider.id.clone())
                .collect();
        }
        if self.stt.provider_id.trim().is_empty() {
            self.stt.provider_id = DEFAULT_STT_PROVIDER.to_string();
        }
        if self.tts.provider_id.trim().is_empty() {
            self.tts.provider_id = DEFAULT_TTS_PROVIDER.to_string();
        }
        if self.stt.language.trim().is_empty() {
            self.stt.language = DEFAULT_LANGUAGE.to_string();
        }
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let value =
            serde_json::to_value(self).map_err(|err| format!("encode voice config: {err}"))?;
        write_json(&config_path(data_dir), &value)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !value.chars().any(char::is_whitespace)
        && !value.contains('@')
}

fn valid_env_name(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(first) if first == '_' || first.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn trim_option(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn dedupe_strings(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() && !out.contains(&trimmed) {
            out.push(trimmed);
        }
    }
    out
}

fn normalize_common(provider: &mut ProviderConfig) {
    provider.id = provider.id.trim().to_string();
    provider.kind = provider.kind.trim().to_string();
    provider.name = trim_option(provider.name.clone());
    provider.base_url = trim_option(provider.base_url.clone()).map(|value| {
        let trimmed = value.trim_end_matches('/').to_string();
        trimmed
    });
    provider.model = trim_option(provider.model.clone());
    provider.api_key = trim_option(provider.api_key.clone());
    provider.api_key_env = trim_option(provider.api_key_env.clone());
    provider.command = trim_option(provider.command.clone());
    provider.model_directory = trim_option(provider.model_directory.clone());
    provider.vad_model_path = trim_option(provider.vad_model_path.clone());
    provider.precision = trim_option(provider.precision.clone());
    if provider.clear_api_key == Some(true) {
        provider.api_key = None;
    }
    provider.clear_api_key = None;
}

fn validate_numbers(provider: &ProviderConfig, is_stt: bool) -> Result<(), String> {
    if let Some(bytes) = provider.max_bytes {
        if !(1024..=MAX_AUDIO_BYTES as u64).contains(&bytes) {
            return Err(format!(
                "maxBytes must be between 1024 and {MAX_AUDIO_BYTES}"
            ));
        }
    }
    if let Some(seconds) = provider.max_duration_seconds {
        if !seconds.is_finite() || !(0.1..=600.0).contains(&seconds) {
            return Err("maxDurationSeconds must be between 0.1 and 600".to_string());
        }
    }
    if let Some(timeout) = provider.timeout_ms {
        if !(1_000..=600_000).contains(&timeout) {
            return Err("timeoutMs must be between 1000 and 600000".to_string());
        }
    }
    if let Some(threads) = provider.threads {
        if !(1..=64).contains(&threads) {
            return Err("threads must be between 1 and 64".to_string());
        }
    }
    if !is_stt {
        if let Some(rate) = provider.sample_rate {
            if !(8_000..=96_000).contains(&rate) {
                return Err("sampleRate must be between 8000 and 96000".to_string());
            }
        }
        if let Some(chars) = provider.max_characters {
            if !(1..=20_000).contains(&chars) {
                return Err("maxCharacters must be between 1 and 20000".to_string());
            }
        }
    }
    Ok(())
}

fn validate_stt(provider: &mut ProviderConfig) -> Result<(), String> {
    if !STT_KINDS.contains(&provider.kind.as_str()) {
        return Err(format!(
            "unknown STT provider kind {:?}; expected one of {}",
            provider.kind,
            STT_KINDS.join(", ")
        ));
    }
    if !matches!(
        provider.kind.as_str(),
        "deepseek-asr" | "openai-transcription" | "sensevoice-local" | "command"
    ) {
        return Err(format!("{} is not an STT provider kind", provider.kind));
    }
    if let Some(values) = provider.languages.clone() {
        let mut languages = dedupe_strings(values);
        if languages.is_empty() {
            languages.push("auto".to_string());
        }
        if !languages.iter().any(|value| value == "auto") {
            languages.insert(0, "auto".to_string());
        }
        provider.languages = Some(languages);
    }
    match provider.kind.as_str() {
        "command" => {
            let command = provider
                .effective_stt_command()
                .ok_or_else(|| "the command provider requires a command template".to_string())?;
            if !command.contains("{input}") {
                return Err("the command template must contain {input}".to_string());
            }
        }
        "sensevoice-local" => {
            if let Some(command) = provider.command.as_deref() {
                if !command.contains("{input}") {
                    return Err("the SenseVoice command override must contain {input}".to_string());
                }
            }
            if let Some(precision) = provider.precision.as_deref() {
                if !matches!(precision, "int8" | "fp32") {
                    return Err("precision must be int8 or fp32".to_string());
                }
            }
            if let Some(origins) = provider.model_origins.clone() {
                let origins = dedupe_strings(origins);
                if origins.is_empty() {
                    return Err("modelOrigins must list at least one origin".to_string());
                }
                for origin in &origins {
                    if !valid_url(origin) {
                        return Err(format!("model origin {origin:?} must be an http(s) URL"));
                    }
                }
                provider.model_origins = Some(origins);
            }
        }
        _ => {}
    }
    if let Some(base_url) = provider.base_url.as_deref() {
        if !valid_url(base_url) {
            return Err(format!("baseUrl {base_url:?} must be an http(s) URL"));
        }
    }
    if let Some(env_name) = provider.api_key_env.as_deref() {
        if !env_name.is_empty() && !valid_env_name(env_name) {
            return Err(format!(
                "apiKeyEnv {env_name:?} is not a valid environment name"
            ));
        }
    }
    validate_numbers(provider, true)?;
    Ok(())
}

fn validate_tts(provider: &mut ProviderConfig) -> Result<(), String> {
    if !TTS_KINDS.contains(&provider.kind.as_str()) {
        return Err(format!(
            "unknown TTS provider kind {:?}; expected one of {}",
            provider.kind,
            TTS_KINDS.join(", ")
        ));
    }
    if let Some(values) = provider.voices.clone() {
        let voices = dedupe_strings(values);
        if voices.is_empty() {
            return Err("voices must list at least one voice id".to_string());
        }
        provider.voices = Some(voices);
    }
    if let Some(base_url) = provider.base_url.as_deref() {
        if !valid_url(base_url) {
            return Err(format!("baseUrl {base_url:?} must be an http(s) URL"));
        }
    }
    if let Some(env_name) = provider.api_key_env.as_deref() {
        if !env_name.is_empty() && !valid_env_name(env_name) {
            return Err(format!(
                "apiKeyEnv {env_name:?} is not a valid environment name"
            ));
        }
    }
    if provider.kind == "command-tts" {
        let command = provider
            .effective_tts_command()
            .ok_or_else(|| "the command-tts provider requires a command template".to_string())?;
        if !command.contains("{output}") {
            return Err("the TTS command template must contain {output}".to_string());
        }
        if !command.contains("{text_file}") && !command.contains("{text}") {
            return Err("the TTS command template must contain {text_file} or {text}".to_string());
        }
    }
    validate_numbers(provider, false)?;
    Ok(())
}

impl VoiceConfig {
    pub fn upsert_stt(&mut self, mut provider: ProviderConfig) -> Result<ProviderConfig, String> {
        if !valid_id(&provider.id) || provider.id == "auto" {
            return Err(
                "provider id must be 1-48 letters, digits, '.', '_' or '-' and not \"auto\""
                    .to_string(),
            );
        }
        let clear = provider.clear_api_key == Some(true);
        normalize_common(&mut provider);
        let existing = self
            .stt
            .providers
            .iter()
            .find(|current| current.id == provider.id);
        if !clear && existing.is_some() && provider.api_key.is_none() {
            provider.api_key = existing.and_then(|current| current.api_key.clone());
        }
        validate_stt(&mut provider)?;
        if let Some(current) = self
            .stt
            .providers
            .iter_mut()
            .find(|current| current.id == provider.id)
        {
            *current = provider.clone();
        } else {
            self.stt.providers.push(provider.clone());
            if !self.stt.auto_order.contains(&provider.id) {
                self.stt.auto_order.push(provider.id.clone());
            }
        }
        Ok(provider)
    }

    pub fn upsert_tts(&mut self, mut provider: ProviderConfig) -> Result<ProviderConfig, String> {
        if !valid_id(&provider.id) || provider.id == "auto" {
            return Err(
                "provider id must be 1-48 letters, digits, '.', '_' or '-' and not \"auto\""
                    .to_string(),
            );
        }
        let clear = provider.clear_api_key == Some(true);
        normalize_common(&mut provider);
        let existing = self
            .tts
            .providers
            .iter()
            .find(|current| current.id == provider.id);
        if !clear && existing.is_some() && provider.api_key.is_none() {
            provider.api_key = existing.and_then(|current| current.api_key.clone());
        }
        validate_tts(&mut provider)?;
        if let Some(current) = self
            .tts
            .providers
            .iter_mut()
            .find(|current| current.id == provider.id)
        {
            *current = provider.clone();
        } else {
            self.tts.providers.push(provider.clone());
            if !self.tts.auto_order.contains(&provider.id) {
                self.tts.auto_order.push(provider.id.clone());
            }
        }
        Ok(provider)
    }

    pub fn remove_stt(&mut self, id: &str) -> bool {
        let before = self.stt.providers.len();
        self.stt.providers.retain(|provider| provider.id != id);
        self.stt.auto_order.retain(|entry| entry != id);
        if self.stt.provider_id == id {
            self.stt.provider_id = DEFAULT_STT_PROVIDER.to_string();
        }
        self.stt.providers.len() != before
    }

    pub fn remove_tts(&mut self, id: &str) -> bool {
        let before = self.tts.providers.len();
        self.tts.providers.retain(|provider| provider.id != id);
        self.tts.auto_order.retain(|entry| entry != id);
        if self.tts.provider_id == id {
            self.tts.provider_id = DEFAULT_TTS_PROVIDER.to_string();
        }
        self.tts.providers.len() != before
    }

    pub fn stt_provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.stt.providers.iter().find(|provider| provider.id == id)
    }

    pub fn tts_provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.tts.providers.iter().find(|provider| provider.id == id)
    }

    /// Resolve a saved or requested TTS voice against a provider: the saved
    /// voice while offered, otherwise the provider's default (first voice).
    pub fn resolved_voice(&self, provider: &ProviderConfig) -> String {
        let voices = provider.effective_voices();
        self.tts
            .voice
            .as_deref()
            .filter(|voice| voices.iter().any(|value| value == voice))
            .map(str::to_string)
            .unwrap_or_else(|| voices.first().cloned().unwrap_or_default())
    }
}

/// Sanitized provider settings for status snapshots. Secrets stay out; the
/// UI only learns whether an inline key exists and which env var is consulted.
pub fn provider_settings_json(provider: &ProviderConfig) -> Value {
    let mut value = serde_json::to_value(provider).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("apiKey");
        object.remove("clearApiKey");
        let inline = provider
            .api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty());
        let env_name = provider.effective_api_key_env();
        let env_set = !env_name.is_empty()
            && std::env::var(&env_name)
                .ok()
                .is_some_and(|entry| !entry.trim().is_empty());
        object.insert("apiKeySet".to_string(), Value::Bool(inline));
        object.insert("apiKeyEnvSet".to_string(), Value::Bool(env_set));
        object.insert("apiKeyEnvEffective".to_string(), Value::String(env_name));
        match provider.kind.as_str() {
            "deepseek-asr" | "openai-transcription" | "sensevoice-local" | "command" => {
                object.insert(
                    "baseUrlEffective".to_string(),
                    Value::String(provider.effective_base_url()),
                );
                if let Some(model) = provider.effective_model() {
                    object.insert("modelEffective".to_string(), Value::String(model));
                }
                object.insert(
                    "languagesEffective".to_string(),
                    serde_json::json!(provider.effective_languages()),
                );
                object.insert(
                    "maxBytesEffective".to_string(),
                    serde_json::json!(provider.effective_max_bytes()),
                );
                object.insert(
                    "maxDurationSecondsEffective".to_string(),
                    serde_json::json!(provider.effective_max_duration()),
                );
                object.insert(
                    "timeoutMsEffective".to_string(),
                    serde_json::json!(provider.effective_timeout_ms()),
                );
                object.insert(
                    "commandEffective".to_string(),
                    match provider.effective_stt_command() {
                        Some(command) => Value::String(command),
                        None => Value::Null,
                    },
                );
                if provider.kind == "sensevoice-local" {
                    object.insert(
                        "precisionEffective".to_string(),
                        Value::String(provider.effective_precision().to_string()),
                    );
                    object.insert(
                        "threadsEffective".to_string(),
                        serde_json::json!(provider.effective_threads()),
                    );
                    object.insert(
                        "modelOriginsEffective".to_string(),
                        serde_json::json!(provider.effective_model_origins()),
                    );
                }
            }
            _ => {
                object.insert(
                    "baseUrlEffective".to_string(),
                    Value::String(provider.effective_base_url()),
                );
                if let Some(model) = provider.effective_model() {
                    object.insert("modelEffective".to_string(), Value::String(model));
                }
                object.insert(
                    "voicesEffective".to_string(),
                    serde_json::json!(provider.effective_voices()),
                );
                object.insert(
                    "sampleRateEffective".to_string(),
                    serde_json::json!(provider.effective_sample_rate()),
                );
                object.insert(
                    "maxCharactersEffective".to_string(),
                    serde_json::json!(provider.effective_max_characters()),
                );
                object.insert(
                    "timeoutMsEffective".to_string(),
                    serde_json::json!(provider.effective_timeout_ms()),
                );
                object.insert(
                    "commandEffective".to_string(),
                    match provider.effective_tts_command() {
                        Some(command) => Value::String(command),
                        None => Value::Null,
                    },
                );
            }
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_offer_several_cloud_and_local_providers() {
        let config = VoiceConfig::default();
        let stt_kinds: Vec<&str> = config
            .stt
            .providers
            .iter()
            .map(|p| p.kind.as_str())
            .collect();
        assert!(stt_kinds.contains(&"deepseek-asr"));
        assert!(stt_kinds.contains(&"openai-transcription"));
        assert!(stt_kinds.contains(&"sensevoice-local"));
        assert!(
            config
                .stt
                .providers
                .iter()
                .filter(|p| p.location() == "cloud")
                .count()
                >= 3
        );
        let tts_kinds: Vec<&str> = config
            .tts
            .providers
            .iter()
            .map(|p| p.kind.as_str())
            .collect();
        assert!(tts_kinds.contains(&"deepseek-tts"));
        assert!(tts_kinds.contains(&"openai-tts"));
        assert!(tts_kinds.contains(&"command-tts"));
    }

    #[test]
    fn upsert_preserves_secret_when_payload_omits_it_and_validation_rejects_bad_templates() {
        let mut config = VoiceConfig::default();
        let mut provider = config
            .stt_provider("deepseek-asr")
            .cloned()
            .expect("builtin");
        provider.api_key = Some("sk-test".to_string());
        provider.name = Some("DeepSeek cloud".to_string());
        config.upsert_stt(provider).expect("upsert");
        let mut second = config.stt_provider("deepseek-asr").cloned().expect("saved");
        assert_eq!(second.api_key.as_deref(), Some("sk-test"));
        second.api_key = None;
        second.name = Some("Renamed".to_string());
        config.upsert_stt(second).expect("upsert");
        let saved = config.stt_provider("deepseek-asr").expect("saved");
        assert_eq!(saved.api_key.as_deref(), Some("sk-test"));
        assert_eq!(saved.name.as_deref(), Some("Renamed"));

        let bad = ProviderConfig {
            id: "my-command".to_string(),
            kind: "command".to_string(),
            command: Some("whisper --no-input".to_string()),
            ..Default::default()
        };
        assert!(config.upsert_stt(bad).is_err());

        let bad_tts = ProviderConfig {
            id: "my-tts".to_string(),
            kind: "command-tts".to_string(),
            command: Some("espeak {text}".to_string()),
            ..Default::default()
        };
        assert!(config.upsert_tts(bad_tts).is_err());
    }

    #[test]
    fn sanitized_settings_never_include_the_inline_key() {
        let config = VoiceConfig::default();
        let mut provider = config
            .tts_provider("deepseek-tts")
            .cloned()
            .expect("builtin");
        provider.api_key = Some("sk-secret-value".to_string());
        let json = provider_settings_json(&provider);
        assert!(json.get("apiKey").is_none());
        assert_eq!(json["apiKeySet"], Value::Bool(true));
        assert!(!json.to_string().contains("sk-secret-value"));
    }

    #[test]
    fn unsupported_language_falls_back_to_auto() {
        let mut provider = ProviderConfig {
            id: "p".to_string(),
            kind: "deepseek-asr".to_string(),
            ..Default::default()
        };
        assert_eq!(provider.effective_language("zh"), "auto");
        assert_eq!(provider.effective_language("auto"), "auto");
        provider.kind = "sensevoice-local".to_string();
        assert_eq!(provider.effective_language("zh"), "zh");
        assert_eq!(provider.effective_language("fr"), "auto");
    }
}
