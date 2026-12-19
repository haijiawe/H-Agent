//! Cloud speech providers. DeepSeek uses its `/v1/tools/asr` and
//! `/v1/tools/tts` protocol; OpenAI-compatible transcription and speech
//! endpoints cover OpenAI, Groq and any self-hosted gateway exposing the same
//! shapes. Requests never follow redirects, never retry, and never log audio,
//! text, or credentials.

use std::time::{Duration, Instant};

use h_agent_net::{Client, ClientOptions};
use serde_json::{json, Value};

use super::config::{ProviderConfig, MAX_AUDIO_BYTES};
use super::wav;
use super::{Transcript, TtsAudio, VoiceError};
use crate::periphery::store::{clip, random_token};

const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TTS_RESPONSE_BYTES: usize = 64 << 20;
const MESSAGE_LIMIT: usize = 200;

fn client(timeout_ms: u64, max_bytes: usize) -> Result<Client, VoiceError> {
    Client::new(ClientOptions {
        timeout: Duration::from_millis(timeout_ms),
        max_bytes,
        max_redirects: 0,
        ..Default::default()
    })
    .map_err(|error| {
        VoiceError::new(
            "service-unavailable",
            format!("HTTP client unavailable: {}", error.message()),
        )
    })
}

fn transport_error(error: h_agent_core::Error) -> VoiceError {
    let message = error.message().to_lowercase();
    if message.contains("timed out") || message.contains("timeout") {
        VoiceError::new("timeout", "speech service timed out")
    } else {
        VoiceError::new(
            "service-unavailable",
            format!("speech service request failed: {}", error.message()),
        )
    }
}

fn bearer_headers(key: &str) -> Vec<(String, String)> {
    vec![
        ("Authorization".to_string(), format!("Bearer {key}")),
        ("Accept".to_string(), "application/json".to_string()),
    ]
}

fn service_message(response: &h_agent_net::Response) -> Option<String> {
    let value: Value = serde_json::from_slice(&response.body).ok()?;
    let message = value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| value.get("message").and_then(Value::as_str))?;
    let clipped = clip(message.trim(), MESSAGE_LIMIT);
    if clipped.is_empty() {
        None
    } else {
        Some(clipped)
    }
}

fn failure_from_status(status: u16, response: &h_agent_net::Response, tts: bool) -> VoiceError {
    let code = match status {
        401 | 403 => "api-key-invalid",
        402 => "quota-exceeded",
        400 | 413 | 422 => {
            if tts {
                "text-rejected"
            } else {
                "invalid-audio"
            }
        }
        404 => "service-unavailable",
        408 | 504 => "timeout",
        429 | 503 => "rate-limited",
        _ => "service-error",
    };
    let detail = service_message(response)
        .map(|message| format!(": {message}"))
        .unwrap_or_default();
    VoiceError::new(code, format!("HTTP {status}{detail}"))
}

fn extracted_message(response: &h_agent_net::Response) -> String {
    service_message(response)
        .map(|message| format!("speech service rejected the request: {message}"))
        .unwrap_or_else(|| format!("speech service returned HTTP {}", response.status))
}

pub fn deepseek_asr_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/tools/asr")
    } else {
        format!("{base}/v1/tools/asr")
    }
}

pub fn deepseek_tts_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/tools/tts")
    } else {
        format!("{base}/v1/tools/tts")
    }
}

/// OpenAI-compatible routes always live under `/v1`; a base that already ends
/// in a version segment (`/v1`, `/openai/v1`) is used as-is.
pub fn openai_url(base_url: &str, tail: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let last = base.rsplit('/').next().unwrap_or("");
    let has_version = last.len() >= 2
        && last.starts_with('v')
        && last[1..].bytes().all(|byte| byte.is_ascii_digit());
    if has_version {
        format!("{base}{tail}")
    } else {
        format!("{base}/v1{tail}")
    }
}

fn multipart_field(boundary: &str, name: &str, value: &str) -> Vec<u8> {
    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        .into_bytes()
}

fn multipart_file(boundary: &str, name: &str, filename: &str, audio: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: audio/wav\r\n\r\n"
    )
    .into_bytes();
    out.extend_from_slice(audio);
    out.extend_from_slice(b"\r\n");
    out
}

fn parse_transcript_response(
    response: &h_agent_net::Response,
    started: Instant,
) -> Result<Transcript, VoiceError> {
    let value: Value = serde_json::from_slice(&response.body)
        .map_err(|_| VoiceError::new("service-error", "speech service returned invalid JSON"))?;
    let text = value.get("text").and_then(Value::as_str).ok_or_else(|| {
        VoiceError::new("service-error", "speech service response has no text field")
    })?;
    let audio_seconds = value
        .get("duration_ms")
        .and_then(Value::as_f64)
        .map(|ms| ms / 1000.0)
        .unwrap_or(0.0);
    Ok(Transcript {
        text: text.to_string(),
        audio_seconds,
        inference_seconds: started.elapsed().as_secs_f64(),
    })
}

/// DeepSeek cloud transcription (`deepseek-asr`): canonical WAV sent as the
/// single multipart `file` field to `/v1/tools/asr`.
pub fn transcribe_deepseek(
    provider: &ProviderConfig,
    audio: &[u8],
    language: &str,
) -> Result<Transcript, VoiceError> {
    let key = provider.resolved_api_key().ok_or_else(|| {
        VoiceError::new(
            "sign-in-required",
            format!(
                "{} requires an API key; set {} or save one in Voice settings",
                provider.display_name(),
                provider.effective_api_key_env()
            ),
        )
    })?;
    let audio_seconds = wav::validate_wave(audio, provider.effective_max_duration())
        .map_err(|message| VoiceError::new("invalid-audio", message))?;
    if audio.len() > provider.effective_max_bytes().min(MAX_AUDIO_BYTES) {
        return Err(VoiceError::new(
            "invalid-audio",
            format!(
                "recording is {} bytes; the provider accepts {}",
                audio.len(),
                provider.effective_max_bytes()
            ),
        ));
    }
    let _ = language;
    let boundary = format!(
        "h-agent-speech-{}",
        random_token(12).unwrap_or_else(|_| "boundary".to_string())
    );
    let mut body = multipart_file(&boundary, "file", "recording.wav", audio);
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let client = client(provider.effective_timeout_ms(), MAX_RESPONSE_BYTES)?;
    let started = Instant::now();
    let response = client
        .post_with_headers(
            &deepseek_asr_url(&provider.effective_base_url()),
            &content_type,
            &bearer_headers(&key),
            &body,
        )
        .map_err(transport_error)?;
    if response.status == 200 {
        if response.truncated {
            return Err(VoiceError::new(
                "service-error",
                "speech response exceeded the size limit",
            ));
        }
        let mut transcript = parse_transcript_response(&response, started)?;
        transcript.audio_seconds = if transcript.audio_seconds > 0.0 {
            transcript.audio_seconds
        } else {
            audio_seconds
        };
        return Ok(transcript);
    }
    Err(failure_from_status(response.status, &response, false))
}

/// OpenAI-compatible transcription (`openai-transcription`), used by OpenAI
/// Whisper, Groq Whisper and compatible gateways.
pub fn transcribe_openai(
    provider: &ProviderConfig,
    audio: &[u8],
    language: &str,
) -> Result<Transcript, VoiceError> {
    let key = provider.resolved_api_key().ok_or_else(|| {
        VoiceError::new(
            "sign-in-required",
            format!(
                "{} requires an API key; set {} or save one in Voice settings",
                provider.display_name(),
                provider.effective_api_key_env()
            ),
        )
    })?;
    let audio_seconds = wav::validate_wave(audio, provider.effective_max_duration())
        .map_err(|message| VoiceError::new("invalid-audio", message))?;
    if audio.len() > provider.effective_max_bytes().min(MAX_AUDIO_BYTES) {
        return Err(VoiceError::new(
            "invalid-audio",
            format!(
                "recording is {} bytes; the provider accepts {}",
                audio.len(),
                provider.effective_max_bytes()
            ),
        ));
    }
    let model = provider
        .effective_model()
        .unwrap_or_else(|| "whisper-1".to_string());
    let boundary = format!(
        "h-agent-speech-{}",
        random_token(12).unwrap_or_else(|_| "boundary".to_string())
    );
    let mut body = Vec::new();
    body.extend_from_slice(&multipart_field(&boundary, "model", &model));
    if !language.is_empty() && language != "auto" {
        body.extend_from_slice(&multipart_field(&boundary, "language", language));
    }
    body.extend_from_slice(&multipart_file(&boundary, "file", "recording.wav", audio));
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let client = client(provider.effective_timeout_ms(), MAX_RESPONSE_BYTES)?;
    let started = Instant::now();
    let response = client
        .post_with_headers(
            &openai_url(&provider.effective_base_url(), "/audio/transcriptions"),
            &content_type,
            &bearer_headers(&key),
            &body,
        )
        .map_err(transport_error)?;
    if response.status == 200 {
        if response.truncated {
            return Err(VoiceError::new(
                "service-error",
                "speech response exceeded the size limit",
            ));
        }
        let mut transcript = parse_transcript_response(&response, started)?;
        transcript.audio_seconds = audio_seconds;
        return Ok(transcript);
    }
    Err(failure_from_status(response.status, &response, false))
}

fn parse_tts_audio(
    response: &h_agent_net::Response,
    sample_rate: u32,
) -> Result<TtsAudio, VoiceError> {
    if response.status != 200 {
        return Err(failure_from_status(response.status, response, true));
    }
    let content_type = response
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("application/json") || content_type.starts_with("text/") {
        return Err(VoiceError::new(
            "service-error",
            extracted_message(response),
        ));
    }
    if response.truncated {
        return Err(VoiceError::new(
            "service-error",
            "synthesized audio exceeded the response size limit",
        ));
    }
    if response.body.is_empty() {
        return Err(VoiceError::new(
            "service-error",
            "speech service returned no audio",
        ));
    }
    if !response.body.len().is_multiple_of(2) {
        return Err(VoiceError::new(
            "service-error",
            "speech service returned an odd number of PCM bytes",
        ));
    }
    Ok(TtsAudio {
        pcm: response.body.clone(),
        sample_rate,
    })
}

/// DeepSeek synthesis (`deepseek-tts`): plain text in, raw 24 kHz mono PCM16
/// out from `/v1/tools/tts`.
pub fn synthesize_deepseek(
    provider: &ProviderConfig,
    text: &str,
    voice: &str,
) -> Result<TtsAudio, VoiceError> {
    let key = provider.resolved_api_key().ok_or_else(|| {
        VoiceError::new(
            "sign-in-required",
            format!(
                "{} requires an API key; set {} or save one in Voice settings",
                provider.display_name(),
                provider.effective_api_key_env()
            ),
        )
    })?;
    let characters = text.encode_utf16().count();
    let limit = provider.effective_max_characters() as usize;
    if text.trim().is_empty() {
        return Err(VoiceError::new("text-rejected", "text is empty"));
    }
    if characters > limit {
        return Err(VoiceError::new(
            "text-rejected",
            format!("text is {characters} UTF-16 code units; the provider accepts {limit}"),
        ));
    }
    let payload = json!({
        "text": text,
        "voice_id": voice,
        "format": "pcm",
        "filter_markdown": false,
    });
    let body = serde_json::to_vec(&payload)
        .map_err(|err| VoiceError::new("service-error", format!("encode request: {err}")))?;
    let client = client(provider.effective_timeout_ms(), MAX_TTS_RESPONSE_BYTES)?;
    let response = client
        .post_json_with_headers(
            &deepseek_tts_url(&provider.effective_base_url()),
            &bearer_headers(&key),
            &body,
        )
        .map_err(transport_error)?;
    parse_tts_audio(&response, provider.effective_sample_rate())
}

/// OpenAI-compatible synthesis (`openai-tts`): `POST /audio/speech` with
/// `response_format: "pcm"` returns raw 24 kHz mono PCM16.
pub fn synthesize_openai(
    provider: &ProviderConfig,
    text: &str,
    voice: &str,
) -> Result<TtsAudio, VoiceError> {
    let key = provider.resolved_api_key().ok_or_else(|| {
        VoiceError::new(
            "sign-in-required",
            format!(
                "{} requires an API key; set {} or save one in Voice settings",
                provider.display_name(),
                provider.effective_api_key_env()
            ),
        )
    })?;
    let characters = text.encode_utf16().count();
    let limit = provider.effective_max_characters() as usize;
    if text.trim().is_empty() {
        return Err(VoiceError::new("text-rejected", "text is empty"));
    }
    if characters > limit {
        return Err(VoiceError::new(
            "text-rejected",
            format!("text is {characters} UTF-16 code units; the provider accepts {limit}"),
        ));
    }
    let model = provider
        .effective_model()
        .unwrap_or_else(|| "gpt-4o-mini-tts".to_string());
    let payload = json!({
        "model": model,
        "input": text,
        "voice": voice,
        "response_format": "pcm",
    });
    let body = serde_json::to_vec(&payload)
        .map_err(|err| VoiceError::new("service-error", format!("encode request: {err}")))?;
    let client = client(provider.effective_timeout_ms(), MAX_TTS_RESPONSE_BYTES)?;
    let response = client
        .post_json_with_headers(
            &openai_url(&provider.effective_base_url(), "/audio/speech"),
            &bearer_headers(&key),
            &body,
        )
        .map_err(transport_error)?;
    parse_tts_audio(&response, provider.effective_sample_rate())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, content_type: &str, body: &[u8]) -> h_agent_net::Response {
        h_agent_net::Response {
            status,
            headers: vec![("content-type".to_string(), content_type.to_string())],
            url: "https://speech.test".to_string(),
            body: body.to_vec(),
            truncated: false,
        }
    }

    #[test]
    fn endpoints_join_versioned_and_bare_base_urls() {
        assert_eq!(
            deepseek_asr_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/tools/asr"
        );
        assert_eq!(
            deepseek_asr_url("https://gateway.test/deepseek/v1/"),
            "https://gateway.test/deepseek/v1/tools/asr"
        );
        assert_eq!(
            deepseek_tts_url("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/tools/tts"
        );
        assert_eq!(
            openai_url("https://api.openai.com/v1", "/audio/transcriptions"),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_url("https://api.openai.com", "/audio/speech"),
            "https://api.openai.com/v1/audio/speech"
        );
        assert_eq!(
            openai_url("https://api.groq.com/openai/v1", "/audio/transcriptions"),
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
    }

    #[test]
    fn statuses_map_to_stable_failure_codes() {
        let body = br#"{"error":{"message":"bad key"}}"#;
        assert_eq!(
            failure_from_status(401, &response(401, "application/json", body), false).code,
            "api-key-invalid"
        );
        assert_eq!(
            failure_from_status(429, &response(429, "application/json", body), false).code,
            "rate-limited"
        );
        assert_eq!(
            failure_from_status(402, &response(402, "application/json", body), true).code,
            "quota-exceeded"
        );
        assert_eq!(
            failure_from_status(413, &response(413, "application/json", body), true).code,
            "text-rejected"
        );
        assert_eq!(
            failure_from_status(413, &response(413, "application/json", body), false).code,
            "invalid-audio"
        );
        assert_eq!(
            failure_from_status(500, &response(500, "text/html", b"gateway"), false).code,
            "service-error"
        );
    }

    #[test]
    fn json_body_under_200_for_tts_is_reported_as_error_not_audio() {
        let body = br#"{"error":{"message":"quota"}}"#;
        let error = parse_tts_audio(&response(200, "application/json", body), 24_000)
            .expect_err("must not treat JSON as PCM");
        assert_eq!(error.code, "service-error");
        assert!(error.message.contains("quota"));

        let audio = parse_tts_audio(
            &response(200, "application/octet-stream", &[1, 2, 3, 4]),
            24_000,
        )
        .expect("audio");
        assert_eq!(audio.sample_rate, 24_000);
        assert_eq!(audio.pcm, vec![1, 2, 3, 4]);
        let odd = parse_tts_audio(&response(200, "audio/pcm", &[1, 2, 3]), 24_000)
            .expect_err("odd bytes");
        assert_eq!(odd.code, "service-error");
    }
}
