//! Canonical recording checks and PCM/WAV helpers shared by speech providers.
//!
//! Cloud recognizers and the managed local recognizer accept the same 16 kHz,
//! mono, signed 16-bit PCM WAV recording the browser produces. A malformed
//! header is rejected before any byte leaves the host; a provider never sees a
//! guessed format.

/// Sample rate of the canonical microphone recording.
pub const CANONICAL_RATE: u32 = 16_000;
/// Bytes per second of canonical 16 kHz mono PCM16 audio.
const CANONICAL_BYTES_PER_SECOND: usize = 32_000;
/// Header bytes before the first canonical sample.
const WAVE_HEADER_BYTES: usize = 44;

/// Read a canonical 16 kHz mono PCM16 WAV recording and reject inconsistent
/// lengths. Returns the complete recording duration in seconds.
pub fn validate_wave(audio: &[u8], max_duration_seconds: f64) -> Result<f64, String> {
    if audio.len() < 46
        || &audio[0..4] != b"RIFF"
        || &audio[8..12] != b"WAVE"
        || &audio[12..16] != b"fmt "
        || read_u32(audio, 16) != 16
        || read_u16(audio, 20) != 1
        || read_u16(audio, 22) != 1
        || read_u32(audio, 24) != CANONICAL_RATE
        || read_u32(audio, 28) != CANONICAL_BYTES_PER_SECOND as u32
        || read_u16(audio, 32) != 2
        || read_u16(audio, 34) != 16
        || &audio[36..40] != b"data"
        || read_u32(audio, 4) as usize != audio.len() - 8
        || read_u32(audio, 40) as usize != audio.len() - WAVE_HEADER_BYTES
        || !(audio.len() - WAVE_HEADER_BYTES).is_multiple_of(2)
    {
        return Err("audio must be a canonical 16 kHz mono PCM16 WAV recording".to_string());
    }
    let seconds = (audio.len() - WAVE_HEADER_BYTES) as f64 / CANONICAL_BYTES_PER_SECOND as f64;
    if seconds > max_duration_seconds {
        return Err(format!("audio exceeds {max_duration_seconds} seconds"));
    }
    Ok(seconds)
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// PCM bytes decoded from a provider output or a local TTS command, with the
/// sample rate that gives them their playback speed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmAudio {
    pub sample_rate: u32,
    pub pcm: Vec<u8>,
}

/// Wrap headerless signed 16-bit little-endian mono PCM in a WAV container.
pub fn pcm_to_wave(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let data = &pcm[..pcm.len() - (pcm.len() % 2)];
    let data_len = data.len() as u32;
    let byte_rate = sample_rate.saturating_mul(2);
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// Read one PCM16 WAV file produced by a local synthesis command. Extra RIFF
/// chunks before `data` are skipped, while compressed or multi-channel audio
/// is rejected because callers play headerless mono PCM.
pub fn parse_pcm_wave(bytes: &[u8]) -> Result<PcmAudio, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("TTS command output is not a RIFF/WAVE file".to_string());
    }
    let mut offset = 12usize;
    let mut format: Option<(u16, u16, u32, u16)> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = read_u32(bytes, offset + 4) as usize;
        let body_start = offset + 8;
        let body_end = body_start.saturating_add(size);
        if body_end > bytes.len() {
            return Err("TTS command output has a truncated WAV chunk".to_string());
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err("TTS command output has a short fmt chunk".to_string());
                }
                format = Some((
                    read_u16(bytes, body_start),
                    read_u16(bytes, body_start + 2),
                    read_u32(bytes, body_start + 4),
                    read_u16(bytes, body_start + 14),
                ));
            }
            b"data" => {
                let Some((code, channels, sample_rate, bits)) = format else {
                    return Err("TTS command output has data before fmt".to_string());
                };
                if code != 1 || bits != 16 {
                    return Err("TTS command output must be 16-bit PCM".to_string());
                }
                if channels != 1 {
                    return Err("TTS command output must be mono".to_string());
                }
                if !(8_000..=96_000).contains(&sample_rate) {
                    return Err(format!(
                        "TTS command output has unsupported rate {sample_rate}"
                    ));
                }
                let data = &bytes[body_start..body_end];
                return Ok(PcmAudio {
                    sample_rate,
                    pcm: data[..data.len() - (data.len() % 2)].to_vec(),
                });
            }
            _ => {}
        }
        offset = body_end + (size % 2);
    }
    Err("TTS command output has no data chunk".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(seconds: f64) -> Vec<u8> {
        let samples = (seconds * CANONICAL_RATE as f64) as usize;
        pcm_to_wave(&vec![0u8; samples * 2], CANONICAL_RATE)
    }

    #[test]
    fn accepts_a_canonical_recording_and_reports_seconds() {
        let wave = canonical(1.5);
        let seconds = validate_wave(&wave, 5.0).expect("valid");
        assert!((seconds - 1.5).abs() < 0.001);
    }

    #[test]
    fn rejects_bad_header_odd_length_and_overlong_audio() {
        let mut wave = canonical(1.0);
        wave[25] = 0x00;
        assert!(validate_wave(&wave, 5.0).is_err());
        let mut odd = canonical(1.0);
        odd.push(0);
        assert!(validate_wave(&odd, 5.0).is_err());
        assert!(validate_wave(&canonical(6.0), 5.0).is_err());
    }

    #[test]
    fn pcm_wave_round_trips_through_the_parser() {
        let pcm: Vec<u8> = (0..320u32).map(|v| (v % 251) as u8).collect();
        let wave = pcm_to_wave(&pcm, 24_000);
        let parsed = parse_pcm_wave(&wave).expect("parses");
        assert_eq!(parsed.sample_rate, 24_000);
        assert_eq!(parsed.pcm, pcm);
    }

    #[test]
    fn parser_skips_extra_chunks_and_rejects_non_mono_or_compressed() {
        let pcm = vec![1u8, 2, 3, 4];
        let base = pcm_to_wave(&pcm, 16_000);
        let mut extended = Vec::new();
        extended.extend_from_slice(&base[..36]);
        extended.extend_from_slice(b"LIST");
        extended.extend_from_slice(&4u32.to_le_bytes());
        extended.extend_from_slice(b"INFO");
        extended.extend_from_slice(&base[36..]);
        let riff_len = (extended.len() - 8) as u32;
        extended[4..8].copy_from_slice(&riff_len.to_le_bytes());
        let parsed = parse_pcm_wave(&extended).expect("extra chunk skipped");
        assert_eq!(parsed.pcm, pcm);

        let mut stereo = base.clone();
        stereo[22] = 2;
        assert!(parse_pcm_wave(&stereo).is_err());
        let mut compressed = base;
        compressed[20] = 3;
        assert!(parse_pcm_wave(&compressed).is_err());
    }
}
