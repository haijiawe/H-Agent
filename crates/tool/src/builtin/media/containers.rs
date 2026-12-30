use super::{AudioTrack, MediaError, MediaInfo, MediaKind, VideoTrack};

fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn be_u24(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 3)?;
    Some((u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]))
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn le_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn le_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

// ---- FLV ------------------------------------------------------------------

fn flv_video_codec(id: u32) -> String {
    match id {
        2 => "h263",
        3 => "screen",
        4 => "vp6",
        5 => "vp6a",
        6 => "screen2",
        7 => "h264",
        12 => "hevc",
        _ => "unknown",
    }
    .into()
}

fn flv_audio_codec(id: u32) -> String {
    match id {
        0 => "pcm",
        1 => "adpcm",
        2 => "mp3",
        4 => "nellymoser",
        5 => "nellymoser8",
        6 => "nellymoser16",
        7 => "g711a",
        8 => "g711u",
        10 => "aac",
        11 => "speex",
        _ => "unknown",
    }
    .into()
}

#[derive(Default)]
struct FlvMeta {
    duration: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
}

fn amf0_string(data: &[u8], pos: &mut usize) -> Option<String> {
    let len = usize::from(be_u16(data, *pos)?);
    let start = pos.checked_add(2)?;
    let bytes = data.get(start..start.checked_add(len)?)?;
    *pos = start + len;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn amf0_skip(data: &[u8], pos: &mut usize, depth: u8) -> Option<()> {
    if depth >= 8 {
        return None;
    }
    let marker = *data.get(*pos)?;
    *pos += 1;
    match marker {
        0 => *pos = pos.checked_add(8)?,
        1 => *pos = pos.checked_add(1)?,
        2 | 12 => {
            let len = if marker == 12 {
                let value = usize::try_from(be_u32(data, *pos)?).ok()?;
                *pos = pos.checked_add(4)?;
                value
            } else {
                let value = usize::from(be_u16(data, *pos)?);
                *pos = pos.checked_add(2)?;
                value
            };
            *pos = pos.checked_add(len)?;
            if *pos > data.len() {
                return None;
            }
        }
        3 => {
            for _ in 0..256 {
                if data.get(*pos) == Some(&0)
                    && data.get(*pos + 1) == Some(&0)
                    && data.get(*pos + 2) == Some(&9)
                {
                    *pos += 3;
                    return Some(());
                }
                let _ = amf0_string(data, pos)?;
                amf0_skip(data, pos, depth + 1)?;
            }
            return None;
        }
        5 | 6 => {}
        7 => *pos = pos.checked_add(2)?,
        8 => {
            *pos = pos.checked_add(4)?;
            for _ in 0..256 {
                if data.get(*pos) == Some(&0)
                    && data.get(*pos + 1) == Some(&0)
                    && data.get(*pos + 2) == Some(&9)
                {
                    *pos += 3;
                    return Some(());
                }
                let _ = amf0_string(data, pos)?;
                amf0_skip(data, pos, depth + 1)?;
            }
            return None;
        }
        10 => {
            let count = usize::try_from(be_u32(data, *pos)?).ok()?.min(256);
            *pos = pos.checked_add(4)?;
            for _ in 0..count {
                amf0_skip(data, pos, depth + 1)?;
            }
        }
        11 => {
            *pos = pos.checked_add(10)?;
            amf0_skip(data, pos, depth + 1)?;
        }
        _ => return None,
    }
    (*pos <= data.len()).then_some(())
}

fn amf0_number(data: &[u8], pos: &mut usize) -> Option<Option<f64>> {
    if *data.get(*pos)? == 0 {
        let bytes = data.get(*pos + 1..*pos + 9)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        *pos += 9;
        return Some(Some(f64::from_be_bytes(raw)));
    }
    let mut after = *pos;
    amf0_skip(data, &mut after, 0)?;
    *pos = after;
    Some(None)
}

fn parse_flv_metadata(payload: &[u8]) -> FlvMeta {
    let mut meta = FlvMeta::default();
    let mut pos = 0usize;
    if payload.first() != Some(&2) {
        return meta;
    }
    pos += 1;
    let Some(name) = amf0_string(payload, &mut pos) else {
        return meta;
    };
    if name != "onMetaData" {
        return meta;
    }
    let Some(marker) = payload.get(pos) else {
        return meta;
    };
    if *marker != 8 && *marker != 3 {
        return meta;
    }
    pos += 1;
    if *marker == 8 {
        pos += 4;
    }
    for _ in 0..256 {
        let Some(key) = amf0_string(payload, &mut pos) else {
            break;
        };
        if key.is_empty() && payload.get(pos) == Some(&9) {
            break;
        }
        let Some(number) = amf0_number(payload, &mut pos) else {
            break;
        };
        match key.as_str() {
            "duration" => meta.duration = number.filter(|v| *v > 0.0 && v.is_finite()),
            "width" => meta.width = number.map(|v| v.max(0.0).round() as u32),
            "height" => meta.height = number.map(|v| v.max(0.0).round() as u32),
            "videocodecid" => meta.video_codec = number.map(|v| flv_video_codec(v as u32)),
            "audiocodecid" => meta.audio_codec = number.map(|v| flv_audio_codec(v as u32)),
            "audiosamplerate" => meta.sample_rate = number.map(|v| v.max(0.0).round() as u32),
            "audiochannels" => meta.channels = number.map(|v| v.max(0.0).round() as u16),
            _ => {}
        }
    }
    meta
}

pub(super) fn parse_flv(head: &[u8]) -> Result<MediaInfo, MediaError> {
    if head.len() < 9 || &head[..3] != b"FLV" {
        return Err(MediaError::Malformed("FLV header is truncated".into()));
    }
    let data_offset = usize::try_from(be_u32(head, 5).unwrap_or(0)).unwrap_or(usize::MAX);
    if !(9..=head.len()).contains(&data_offset) {
        return Err(MediaError::Malformed(
            "FLV data offset lies outside the header".into(),
        ));
    }
    let mut meta = FlvMeta::default();
    let mut video_codec: Option<String> = None;
    let mut audio_codec: Option<String> = None;
    let mut audio_sample_rate: u32 = 0;
    let mut audio_channels: u16 = 0;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut seen_video = false;
    let mut seen_audio = false;
    let mut max_timestamp = 0u32;
    let mut pos = data_offset;
    // The first tag is preceded by PreviousTagSize0 (4 bytes).
    if pos.checked_add(4).is_some_and(|n| n <= head.len()) {
        pos += 4;
        let mut tags = 0usize;
        while pos + 11 <= head.len() && tags < 4096 {
            tags += 1;
            let tag_type = head[pos];
            let data_size =
                usize::try_from(be_u24(head, pos + 1).unwrap_or(0)).unwrap_or(usize::MAX);
            let timestamp = be_u24(head, pos + 4).unwrap_or(0) | (u32::from(head[pos + 7]) << 24);
            let data_start = pos + 11;
            let Some(data_end) = data_start.checked_add(data_size) else {
                break;
            };
            if data_end > head.len() {
                break;
            }
            let payload = &head[data_start..data_end];
            if tag_type == 8 || tag_type == 9 {
                max_timestamp = max_timestamp.max(timestamp);
                if tag_type == 9 && !payload.is_empty() {
                    let codec = payload[0] & 0x0F;
                    if codec != 0 {
                        video_codec = Some(flv_video_codec(u32::from(codec)));
                        seen_video = true;
                    }
                }
                if tag_type == 8 && !payload.is_empty() {
                    let flags = payload[0];
                    let format = flags >> 4;
                    if format != 0 {
                        audio_codec = Some(flv_audio_codec(u32::from(format)));
                        seen_audio = true;
                    }
                    if format == 10 {
                        audio_sample_rate = 44_100;
                        audio_channels = u16::from((flags & 1) + 1);
                    } else {
                        audio_sample_rate = match (flags >> 2) & 3 {
                            0 => 5_512,
                            1 => 11_025,
                            2 => 22_050,
                            _ => 44_100,
                        };
                        audio_channels = u16::from((flags & 1) + 1);
                    }
                }
            } else if tag_type == 18 {
                meta = parse_flv_metadata(payload);
                if meta.width.is_some() {
                    width = meta.width.unwrap_or(0);
                }
                if meta.height.is_some() {
                    height = meta.height.unwrap_or(0);
                }
                if let Some(codec) = &meta.video_codec {
                    video_codec = Some(codec.clone());
                    seen_video = true;
                }
                if let Some(codec) = &meta.audio_codec {
                    audio_codec = Some(codec.clone());
                    seen_audio = true;
                }
                if let Some(rate) = meta.sample_rate {
                    audio_sample_rate = rate;
                }
                if let Some(channels) = meta.channels {
                    audio_channels = channels;
                }
            }
            let Some(next) = data_end.checked_add(4) else {
                break;
            };
            if next <= pos || next > head.len() {
                break;
            }
            pos = next;
        }
    }
    let duration = meta.duration.or_else(|| {
        if max_timestamp > 0 {
            Some(f64::from(max_timestamp) / 1000.0)
        } else {
            None
        }
    });
    if !seen_video && !seen_audio && video_codec.is_none() && audio_codec.is_none() {
        return Err(MediaError::Malformed(
            "FLV contains neither a video nor an audio tag this parser understands".into(),
        ));
    }
    let video = seen_video.then(|| VideoTrack {
        codec: video_codec.unwrap_or_else(|| "unknown".into()),
        width,
        height,
    });
    let audio = seen_audio.then(|| AudioTrack {
        codec: audio_codec.unwrap_or_else(|| "unknown".into()),
        sample_rate: audio_sample_rate,
        channels: audio_channels,
    });
    Ok(MediaInfo {
        kind: if video.is_some() {
            MediaKind::Video
        } else {
            MediaKind::Audio
        },
        container: Some("flv".into()),
        duration_seconds: duration,
        duration_estimated: false,
        video,
        audio,
    })
}

// ---- ASF / WMV ------------------------------------------------------------

pub(super) const ASF_HEADER_GUID: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_FILE_PROPERTIES_GUID: [u8; 16] = [
    0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];
const ASF_STREAM_PROPERTIES_GUID: [u8; 16] = [
    0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];
const ASF_VIDEO_MEDIA_GUID: [u8; 16] = [
    0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B,
];
const ASF_AUDIO_MEDIA_GUID: [u8; 16] = [
    0x40, 0x9E, 0x69, 0xF8, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B,
];

fn asf_video_codec(fourcc: &[u8]) -> String {
    let tag = String::from_utf8_lossy(fourcc).to_ascii_uppercase();
    match tag.as_str() {
        "WMV1" => "wmv1",
        "WMV2" => "wmv2",
        "WMV3" => "wmv3",
        "WVC1" | "VC-1" => "vc1",
        "MSS1" => "mss1",
        "MSS2" => "mss2",
        "MP43" => "mp43",
        "MP4S" => "mpeg4",
        "H264" | "X264" | "AVC1" => "h264",
        _ => "unknown",
    }
    .into()
}

fn asf_audio_codec(format_tag: u16) -> String {
    match format_tag {
        0x0001 => "pcm",
        0x0002 => "ms_adpcm",
        0x0003 => "mp3",
        0x000A => "wmavoice",
        0x0050 => "mpeg",
        0x0055 => "mp3",
        0x0160 => "wma1",
        0x0161 => "wma2",
        0x0162 => "wmapro",
        0x0163 => "wmalossless",
        _ => "unknown",
    }
    .into()
}

fn parse_asf_stream_properties(payload: &[u8]) -> Option<(Option<VideoTrack>, Option<AudioTrack>)> {
    if payload.len() < 54 {
        return None;
    }
    let stream_type = &payload[0..16];
    let type_len = usize::try_from(le_u32(payload, 40)?).ok()?;
    let data_start = 54usize;
    let data = payload.get(data_start..data_start.checked_add(type_len)?)?;
    if stream_type == ASF_VIDEO_MEDIA_GUID {
        if data.len() < 11 {
            return None;
        }
        let width = le_u32(data, 0).unwrap_or(0);
        let height = le_u32(data, 4).unwrap_or(0);
        let codec = data
            .get(11 + 16..11 + 20)
            .map(asf_video_codec)
            .unwrap_or_else(|| "unknown".into());
        return Some((
            Some(VideoTrack {
                codec,
                width,
                height,
            }),
            None,
        ));
    }
    if stream_type == ASF_AUDIO_MEDIA_GUID && data.len() >= 16 {
        let format_tag = le_u16(data, 0)?;
        let channels = le_u16(data, 2).unwrap_or(0);
        let sample_rate = le_u32(data, 4).unwrap_or(0);
        return Some((
            None,
            Some(AudioTrack {
                codec: asf_audio_codec(format_tag),
                sample_rate,
                channels,
            }),
        ));
    }
    Some((None, None))
}

pub(super) fn parse_asf(head: &[u8]) -> Result<MediaInfo, MediaError> {
    if head.len() < 30 || head[..16] != ASF_HEADER_GUID {
        return Err(MediaError::Malformed("ASF header is truncated".into()));
    }
    let header_size = usize::try_from(le_u64(head, 16).unwrap_or(0)).unwrap_or(usize::MAX);
    if header_size < 30 || header_size > head.len() {
        return Err(MediaError::Malformed(
            "ASF header size lies outside the first 8 MiB".into(),
        ));
    }
    let count = usize::try_from(le_u32(head, 24).unwrap_or(0))
        .unwrap_or(0)
        .min(512);
    let mut pos = 30usize;
    let mut duration: Option<f64> = None;
    let mut video: Option<VideoTrack> = None;
    let mut audio: Option<AudioTrack> = None;
    for _ in 0..count {
        if pos + 24 > header_size {
            break;
        }
        let guid = &head[pos..pos + 16];
        let size = usize::try_from(le_u64(head, pos + 16).unwrap_or(0)).unwrap_or(usize::MAX);
        if size < 24 {
            break;
        }
        let Some(end) = pos.checked_add(size) else {
            break;
        };
        if end > header_size {
            break;
        }
        let payload = &head[pos + 24..end];
        if guid == ASF_FILE_PROPERTIES_GUID && payload.len() >= 80 {
            let play_duration = le_u64(payload, 40).unwrap_or(0);
            let preroll_ms = le_u64(payload, 56).unwrap_or(0);
            let seconds = play_duration as f64 / 10_000_000.0 - preroll_ms as f64 / 1000.0;
            if seconds > 0.0 && seconds.is_finite() {
                duration = Some(seconds);
            }
        } else if guid == ASF_STREAM_PROPERTIES_GUID {
            if let Some((stream_video, stream_audio)) = parse_asf_stream_properties(payload) {
                if stream_video.is_some() && video.is_none() {
                    video = stream_video;
                }
                if stream_audio.is_some() && audio.is_none() {
                    audio = stream_audio;
                }
            }
        }
        pos = end;
    }
    if video.is_none() && audio.is_none() {
        return Err(MediaError::Malformed(
            "ASF/WMV contains neither a video nor an audio stream this parser understands".into(),
        ));
    }
    Ok(MediaInfo {
        kind: if video.is_some() {
            MediaKind::Video
        } else {
            MediaKind::Audio
        },
        container: Some("asf".into()),
        duration_seconds: duration,
        duration_estimated: false,
        video,
        audio,
    })
}

// ---- MPEG-TS --------------------------------------------------------------

const TS_PACKET: usize = 188;

/// True when `data` begins on an MPEG-TS packet boundary with at least three
/// consecutive 0x47 sync bytes 188 bytes apart.
pub(super) fn looks_like_mpegts(data: &[u8]) -> bool {
    data.len() >= TS_PACKET * 3 && (0..3).all(|packet| data.get(packet * TS_PACKET) == Some(&0x47))
}

fn find_ts_sync_offset(data: &[u8]) -> Option<usize> {
    if data.len() < TS_PACKET * 2 {
        return None;
    }
    (0..TS_PACKET.min(data.len() - TS_PACKET * 2 + 1)).find(|&offset| {
        data[offset] == 0x47
            && data.get(offset + TS_PACKET) == Some(&0x47)
            && data.get(offset + TS_PACKET * 2) == Some(&0x47)
    })
}

fn ts_pcr(payload: &[u8]) -> Option<u64> {
    let b = payload.get(0..6)?;
    let base = (u64::from(b[0]) << 25)
        | (u64::from(b[1]) << 17)
        | (u64::from(b[2]) << 9)
        | (u64::from(b[3]) << 1)
        | (u64::from(b[4]) >> 7);
    let ext = (u64::from(b[4] & 0x01) << 8) | u64::from(b[5]);
    Some(base * 300 + ext)
}

fn ts_stream_kind(stream_type: u8) -> Option<(&'static str, bool)> {
    match stream_type {
        0x01 => Some(("mpeg1", true)),
        0x02 => Some(("mpeg2", true)),
        0x10 => Some(("mpeg4", true)),
        0x1B => Some(("h264", true)),
        0x24 => Some(("hevc", true)),
        0xEA => Some(("vc1", true)),
        0x03 | 0x04 => Some(("mp3", false)),
        0x0F | 0x11 => Some(("aac", false)),
        0x81 => Some(("ac3", false)),
        0x87 => Some(("eac3", false)),
        0x82 => Some(("dts", false)),
        _ => None,
    }
}

fn ts_elementary(data: &[u8]) -> Option<&[u8]> {
    if data.get(0..3) == Some(&[0x00, 0x00, 0x01]) {
        let header_len = if matches!(data.get(3), Some(0xBE | 0xBF)) {
            0
        } else {
            usize::from(*data.get(8)?)
        };
        return data.get(9 + header_len..);
    }
    Some(data)
}

fn scan_adts(data: &[u8]) -> Option<(u32, u16)> {
    for i in 0..data.len().saturating_sub(6).min(2048) {
        let h = &data[i..i + 7];
        if h[0] != 0xFF || (h[1] & 0xF0) != 0xF0 || (h[1] & 0x06) != 0 {
            continue;
        }
        let rate_index = usize::from((h[2] >> 2) & 0x0F);
        let rates = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000, 7_350,
        ];
        let Some(sample_rate) = rates.get(rate_index).copied() else {
            continue;
        };
        let channel_config = ((h[2] & 0x01) << 2) | (h[3] >> 6);
        let channels = match channel_config {
            1..=6 => u16::from(channel_config),
            7 => 8,
            _ => 0,
        };
        return Some((sample_rate, channels));
    }
    None
}

fn scan_mpeg_audio(data: &[u8]) -> Option<(u32, u16)> {
    for i in 0..data.len().saturating_sub(4).min(2048) {
        let h = &data[i..i + 4];
        if h[0] != 0xFF || (h[1] & 0xE0) != 0xE0 {
            continue;
        }
        let version = (h[1] >> 3) & 0x03;
        let layer = (h[1] >> 1) & 0x03;
        let rate_index = usize::from((h[2] >> 2) & 0x03);
        if version == 1 || layer == 0 || rate_index == 3 {
            continue;
        }
        let base = [44_100u32, 48_000, 32_000][rate_index];
        let sample_rate = match version {
            3 => base,
            2 => base / 2,
            _ => base / 4,
        };
        let channel_mode = h[3] >> 6;
        return Some((sample_rate, if channel_mode == 3 { 1 } else { 2 }));
    }
    None
}

#[derive(Default)]
struct TsState {
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    audio_pid: Option<u16>,
    video_codec: Option<String>,
    video_width: u32,
    video_height: u32,
    video_bytes: Vec<u8>,
    audio_codec: Option<String>,
    audio_sample_rate: u32,
    audio_channels: u16,
    min_pcr: Option<u64>,
    max_pcr: Option<u64>,
    pat_done: bool,
    pmt_done: bool,
}

/// A bounded MSB-first reader for media RBSP / bitstream fields.
struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.bit / 8)?;
        let value = u32::from((byte >> (7 - (self.bit % 8))) & 1);
        self.bit += 1;
        Some(value)
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.bit()?;
        }
        Some(value)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.bits(zeros)?;
        Some(((1u64 << zeros) - 1 + u64::from(rest)) as u32)
    }

    fn se(&mut self) -> Option<i32> {
        let value = self.ue()?;
        if value % 2 == 1 {
            i32::try_from(value / 2 + 1).ok()
        } else {
            i32::try_from(value / 2).ok().map(|v| -v)
        }
    }
}

fn remove_emulation_prevention(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0usize;
    for &byte in nal {
        if zeros >= 2 && byte == 0x03 {
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// Parse an H.264 SPS NAL (starting at the NAL header byte) for cropped
/// display dimensions. Returns `None` when the RBSP is truncated or uses an
/// unsupported profile/colour layout.
fn parse_h264_sps(nal: &[u8]) -> Option<(u32, u32)> {
    if nal.first().is_none_or(|header| header & 0x1F != 7) {
        return None;
    }
    let rbsp = remove_emulation_prevention(&nal[1..]);
    let mut r = BitReader::new(&rbsp);
    let profile_idc = r.bits(8)?;
    let _constraints = r.bits(8)?;
    let _level = r.bits(8)?;
    let _sps_id = r.ue()?;
    let mut chroma_format_idc = 1u32;
    let mut separate_colour_plane = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            return None;
        }
        if chroma_format_idc == 3 {
            separate_colour_plane = r.bit()? == 1;
        }
        let _bit_depth_luma = r.ue()?;
        let _bit_depth_chroma = r.ue()?;
        let _qpprime = r.bit()?;
        if r.bit()? == 1 {
            let lists = if chroma_format_idc != 3 { 8 } else { 12 };
            for index in 0..lists {
                if r.bit()? == 1 {
                    let size = if index < 6 { 16 } else { 64 };
                    let mut last_scale = 8i32;
                    let mut next_scale = 8i32;
                    for _ in 0..size {
                        if next_scale != 0 {
                            let delta = r.se()?;
                            next_scale = (last_scale + delta + 256) % 256;
                        }
                        if next_scale != 0 {
                            last_scale = next_scale;
                        }
                    }
                }
            }
        }
    }
    let _log2_max_frame_num = r.ue()?;
    let poc_type = r.ue()?;
    match poc_type {
        0 => {
            let _log2_max_poc = r.ue()?;
        }
        1 => {
            let _delta_zero = r.bit()?;
            let _offset_non_ref = r.se()?;
            let _offset_top_bottom = r.se()?;
            let cycle = r.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                let _offset = r.se()?;
            }
        }
        2 => {}
        _ => return None,
    }
    let _max_num_ref_frames = r.ue()?;
    let _gaps = r.bit()?;
    let width_mbs = u64::from(r.ue()?) + 1;
    let height_map_units = u64::from(r.ue()?) + 1;
    let frame_mbs_only = r.bit()? as u64;
    if frame_mbs_only == 0 {
        let _mb_adaptive = r.bit()?;
    }
    let _direct_8x8 = r.bit()?;
    let (mut crop_left, mut crop_right, mut crop_top, mut crop_bottom) = (0u64, 0, 0, 0);
    if r.bit()? == 1 {
        crop_left = u64::from(r.ue()?);
        crop_right = u64::from(r.ue()?);
        crop_top = u64::from(r.ue()?);
        crop_bottom = u64::from(r.ue()?);
    }
    let (sub_width, sub_height) = match (chroma_format_idc, separate_colour_plane) {
        (_, true) | (0, false) => (1u64, 1u64),
        (1, false) => (2, 2),
        (2, false) => (2, 1),
        _ => (1, 1),
    };
    let crop_unit_x = sub_width;
    let crop_unit_y = sub_height * (2 - frame_mbs_only);
    let width = width_mbs
        .saturating_mul(16)
        .saturating_sub((crop_left + crop_right).saturating_mul(crop_unit_x));
    let height = (2 - frame_mbs_only)
        .saturating_mul(height_map_units)
        .saturating_mul(16)
        .saturating_sub((crop_top + crop_bottom).saturating_mul(crop_unit_y));
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    Some((width as u32, height as u32))
}

/// Scan an Annex-B byte stream for the first H.264 SPS and return its size.
fn scan_h264_sps(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let nal_start = i + 3;
            let nal_type = data[nal_start] & 0x1F;
            let mut end = nal_start + 1;
            while end + 2 < data.len() {
                if data[end] == 0
                    && data[end + 1] == 0
                    && (data[end + 2] == 1 || (data[end + 2] == 0 && data.get(end + 3) == Some(&1)))
                {
                    break;
                }
                end += 1;
            }
            if end + 2 >= data.len() {
                end = data.len();
            }
            if nal_type == 7 {
                if let Some(size) = parse_h264_sps(&data[nal_start..end]) {
                    return Some(size);
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    None
}

/// Parse an HEVC SPS NAL (two-byte NAL header included) for cropped display
/// dimensions. Only the leading sequence-parameter fields are read.
fn parse_hevc_sps(nal: &[u8]) -> Option<(u32, u32)> {
    if nal.len() < 3 || (nal[0] >> 1) & 0x3F != 33 {
        return None;
    }
    let rbsp = remove_emulation_prevention(&nal[2..]);
    let mut r = BitReader::new(&rbsp);
    let _vps_id = r.bits(4)?;
    let max_sub_layers_minus1 = r.bits(3)?;
    if max_sub_layers_minus1 > 6 {
        return None;
    }
    let _temporal_nesting = r.bit()?;
    let _profile_space = r.bits(2)?;
    let _tier = r.bit()?;
    let _profile_idc = r.bits(5)?;
    let _compat = r.bits(32)?;
    let _source_flags = r.bits(4)?;
    let _reserved = r.bits(44)?;
    let _level_idc = r.bits(8)?;
    let mut profile_present = [false; 7];
    let mut level_present = [false; 7];
    for index in 0..max_sub_layers_minus1 as usize {
        profile_present[index] = r.bit()? == 1;
        level_present[index] = r.bit()? == 1;
    }
    for _ in max_sub_layers_minus1..8 {
        let _reserved_zero_2bits = r.bits(2)?;
    }
    for index in 0..max_sub_layers_minus1 as usize {
        if profile_present[index] {
            let _sub_profile = r.bits(88)?;
        }
        if level_present[index] {
            let _sub_level = r.bits(8)?;
        }
    }
    let _sps_id = r.ue()?;
    let chroma_format_idc = r.ue()?;
    if chroma_format_idc > 3 {
        return None;
    }
    let separate_colour_plane = if chroma_format_idc == 3 {
        r.bit()? == 1
    } else {
        false
    };
    let pic_width = u64::from(r.ue()?);
    let pic_height = u64::from(r.ue()?);
    let (mut crop_left, mut crop_right, mut crop_top, mut crop_bottom) = (0u64, 0, 0, 0);
    if r.bit()? == 1 {
        crop_left = u64::from(r.ue()?);
        crop_right = u64::from(r.ue()?);
        crop_top = u64::from(r.ue()?);
        crop_bottom = u64::from(r.ue()?);
    }
    let chroma = if separate_colour_plane {
        0
    } else {
        chroma_format_idc
    };
    let sub_width = if matches!(chroma, 1 | 2) { 2u64 } else { 1u64 };
    let sub_height = if chroma == 1 { 2u64 } else { 1u64 };
    let width = pic_width.saturating_sub((crop_left + crop_right).saturating_mul(sub_width));
    let height = pic_height.saturating_sub((crop_top + crop_bottom).saturating_mul(sub_height));
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    Some((width as u32, height as u32))
}

/// Scan an Annex-B byte stream for the first HEVC SPS and return its size.
fn scan_hevc_sps(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && i + 3 < data.len() {
            let nal_start = i + 3;
            let mut end = nal_start + 1;
            while end + 2 < data.len() {
                if data[end] == 0
                    && data[end + 1] == 0
                    && (data[end + 2] == 1 || (data[end + 2] == 0 && data.get(end + 3) == Some(&1)))
                {
                    break;
                }
                end += 1;
            }
            if end + 2 >= data.len() {
                end = data.len();
            }
            if data.len() > nal_start && (data[nal_start] >> 1) & 0x3F == 33 {
                if let Some(size) = parse_hevc_sps(&data[nal_start..end]) {
                    return Some(size);
                }
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

/// Parse an MPEG-2 video sequence header payload (after the `00 00 01 B3`
/// start code) plus an optional following sequence extension. Returns the
/// display dimensions encoded by the header and its 2-bit extensions.
fn parse_mpeg2_sequence(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 8 {
        return None;
    }
    let mut r = BitReader::new(data);
    let base_width = r.bits(12)?;
    let base_height = r.bits(12)?;
    let aspect = r.bits(4)?;
    if !(1..=4).contains(&aspect) {
        return None;
    }
    let frame_rate = r.bits(4)?;
    if !(1..=8).contains(&frame_rate) {
        return None;
    }
    let _bitrate = r.bits(18)?;
    if r.bit()? != 1 {
        return None;
    }
    let _vbv = r.bits(10)?;
    let _flags = r.bits(3)?;
    let mut width = base_width;
    let mut height = base_height;
    let lookahead_end = data.len().min(8 + 64);
    let mut pos = 8usize;
    while pos + 4 <= lookahead_end {
        if data[pos] == 0 && data[pos + 1] == 0 && data[pos + 2] == 1 && data[pos + 3] == 0xB5 {
            let mut ext = BitReader::new(&data[pos + 4..]);
            if ext.bits(4)? == 1 {
                let _profile_level = ext.bits(8)?;
                let _progressive = ext.bit()?;
                let _chroma = ext.bits(2)?;
                let width_ext = ext.bits(2)?;
                let height_ext = ext.bits(2)?;
                width |= width_ext << 12;
                height |= height_ext << 12;
            }
            break;
        }
        pos += 1;
    }
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    Some((width, height))
}

/// Scan an MPEG-1/2 elementary stream for its sequence header.
fn scan_mpeg2_sequence(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0usize;
    while i + 8 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && data[i + 3] == 0xB3 {
            if let Some(size) = parse_mpeg2_sequence(&data[i + 4..]) {
                return Some(size);
            }
        }
        i += 1;
    }
    None
}

/// Parse an MPEG-4 Part 2 video-object-layer start code (first byte
/// `0x20..=0x2F`) plus payload for rectangular-object dimensions.
fn parse_mpeg4_vol(nal: &[u8]) -> Option<(u32, u32)> {
    let code = *nal.first()?;
    if code & 0xF0 != 0x20 {
        return None;
    }
    let mut r = BitReader::new(&nal[1..]);
    let _random = r.bit()?;
    let _object_type = r.bits(8)?;
    if r.bit()? == 1 {
        let _verid = r.bits(4)?;
        let _priority = r.bits(3)?;
    }
    if r.bits(4)? == 15 {
        let _par_width = r.bits(8)?;
        let _par_height = r.bits(8)?;
    }
    if r.bit()? == 1 {
        let _chroma_format = r.bits(2)?;
        let _low_delay = r.bit()?;
        if r.bit()? == 1 {
            let _first_bitrate = r.bits(15)?;
            let _marker = r.bit()?;
            let _latter_bitrate = r.bits(15)?;
            let _marker = r.bit()?;
            let _first_vbv_size = r.bits(15)?;
            let _marker = r.bit()?;
            let _latter_vbv_size = r.bits(3)?;
            let _first_occupancy = r.bits(11)?;
            let _marker = r.bit()?;
            let _latter_occupancy = r.bits(15)?;
            let _marker = r.bit()?;
        }
    }
    let shape = r.bits(2)?;
    if shape != 0 {
        return None;
    }
    let _marker = r.bit()?;
    let time_inc_res = r.bits(16)?;
    let _marker = r.bit()?;
    if r.bit()? == 1 {
        let bits = if time_inc_res > 1 {
            32 - (time_inc_res - 1).leading_zeros()
        } else {
            1
        };
        let _fixed_inc = r.bits(bits)?;
    }
    let _marker = r.bit()?;
    let width = r.bits(13)?;
    let _marker = r.bit()?;
    let height = r.bits(13)?;
    let _marker = r.bit()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

fn scan_mpeg4_vol(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && data[i + 3] & 0xF0 == 0x20 {
            if let Some(size) = parse_mpeg4_vol(&data[i + 3..]) {
                return Some(size);
            }
        }
        i += 1;
    }
    None
}

/// Parse a VC-1 advanced-profile sequence header (payload after `00 00 01 0F`).
fn parse_vc1_sequence(data: &[u8]) -> Option<(u32, u32)> {
    let mut r = BitReader::new(data);
    if r.bits(2)? != 3 {
        return None;
    }
    let _level = r.bits(3)?;
    let _chroma = r.bits(2)?;
    let _frmrtq = r.bits(3)?;
    let _bitrtq = r.bits(5)?;
    let _postproc = r.bit()?;
    let width = (r.bits(12)? + 1) * 2;
    let height = (r.bits(12)? + 1) * 2;
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    Some((width, height))
}

fn scan_vc1_sequence(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0usize;
    while i + 6 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && data[i + 3] == 0x0F {
            if let Some(size) = parse_vc1_sequence(&data[i + 4..]) {
                return Some(size);
            }
        }
        i += 1;
    }
    None
}

fn ts_packet_payload(packet: &[u8], pusi: bool) -> (&[u8], bool) {
    if packet.len() < 4 {
        return (&[], pusi);
    }
    let afc = (packet[3] >> 4) & 0x03;
    let mut offset = 4usize;
    if afc & 0x02 != 0 {
        let Some(len) = packet.get(4).map(|v| usize::from(*v)) else {
            return (&[], pusi);
        };
        offset = 5usize.saturating_add(len);
    }
    if afc & 0x01 == 0 || offset >= packet.len() {
        return (&[], pusi);
    }
    let mut payload = &packet[offset..];
    if pusi {
        let Some(pointer) = payload.first().copied() else {
            return (&[], false);
        };
        let start = 1 + usize::from(pointer);
        if start > payload.len() {
            return (&[], false);
        }
        payload = &payload[start..];
    }
    (payload, pusi)
}

fn parse_pat_section(section: &[u8], state: &mut TsState) {
    if section.len() < 8 || section[0] != 0x00 {
        return;
    }
    let section_length = (usize::from(section[1] & 0x0F) << 8) | usize::from(section[2]);
    let end = (3 + section_length).min(section.len());
    let mut pos = 8usize;
    while pos + 4 <= end.saturating_sub(4) {
        let program = u16::from_be_bytes([section[pos], section[pos + 1]]);
        let pid = (u16::from(section[pos + 2] & 0x1F) << 8) | u16::from(section[pos + 3]);
        if program != 0 && pid != 0x1FFF {
            state.pmt_pid = Some(pid);
            state.pat_done = true;
            break;
        }
        pos += 4;
    }
}

fn parse_pmt_section(section: &[u8], state: &mut TsState) {
    if section.len() < 12 || section[0] != 0x02 {
        return;
    }
    let section_length = (usize::from(section[1] & 0x0F) << 8) | usize::from(section[2]);
    let end = (3 + section_length).min(section.len()).saturating_sub(4);
    let program_info_length = (usize::from(section[10] & 0x0F) << 8) | usize::from(section[11]);
    let mut pos = 12usize.saturating_add(program_info_length);
    while pos + 5 <= end {
        let stream_type = section[pos];
        let pid = (u16::from(section[pos + 1] & 0x1F) << 8) | u16::from(section[pos + 2]);
        let info_length =
            (usize::from(section[pos + 3] & 0x0F) << 8) | usize::from(section[pos + 4]);
        if let Some((codec, video)) = ts_stream_kind(stream_type) {
            if video && state.video_pid.is_none() {
                state.video_pid = Some(pid);
                state.video_codec = Some(codec.into());
            } else if !video && state.audio_pid.is_none() {
                state.audio_pid = Some(pid);
                state.audio_codec = Some(codec.into());
            }
        }
        let Some(next) = pos.checked_add(5 + info_length) else {
            break;
        };
        if next <= pos || next > end {
            break;
        }
        pos = next;
    }
    state.pmt_done = state.video_pid.is_some() || state.audio_pid.is_some();
}

fn walk_ts(data: &[u8], state: &mut TsState) {
    let Some(start) = find_ts_sync_offset(data) else {
        return;
    };
    let mut pos = start;
    let mut packets = 0usize;
    while pos + TS_PACKET <= data.len() && packets < 30_000 {
        let packet = &data[pos..pos + TS_PACKET];
        if packet[0] != 0x47 {
            pos += 1;
            continue;
        }
        packets += 1;
        let pusi = packet[1] & 0x40 != 0;
        let pid = (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2]);
        let afc = (packet[3] >> 4) & 0x03;
        if afc & 0x02 != 0 && packet.len() >= 12 && packet[4] >= 7 && packet[5] & 0x10 != 0 {
            if let Some(pcr) = ts_pcr(&packet[6..12]) {
                state.min_pcr = Some(state.min_pcr.map_or(pcr, |cur| cur.min(pcr)));
                state.max_pcr = Some(state.max_pcr.map_or(pcr, |cur| cur.max(pcr)));
            }
        }
        let (payload, has_start) = ts_packet_payload(packet, pusi);
        if pid == 0 && has_start && !state.pat_done {
            parse_pat_section(payload, state);
        } else if state.pmt_pid == Some(pid) && has_start && !state.pmt_done {
            parse_pmt_section(payload, state);
        } else if state.video_pid == Some(pid) {
            if state.video_width == 0 && state.video_bytes.len() < 256 * 1024 {
                let elementary = if has_start {
                    ts_elementary(payload).unwrap_or(payload)
                } else {
                    payload
                };
                state.video_bytes.extend_from_slice(elementary);
            }
        } else if state.audio_pid == Some(pid) {
            if state.audio_sample_rate == 0 {
                let elementary = if has_start {
                    ts_elementary(payload).unwrap_or(payload)
                } else {
                    payload
                };
                if let Some(codec) = state.audio_codec.as_deref() {
                    let parsed = match codec {
                        "aac" => scan_adts(elementary),
                        "mp3" => scan_mpeg_audio(elementary),
                        _ => None,
                    };
                    if let Some((rate, channels)) = parsed {
                        state.audio_sample_rate = rate;
                        state.audio_channels = channels;
                    }
                }
            }
        }
        pos += TS_PACKET;
    }
    if state.video_width == 0 && !state.video_bytes.is_empty() {
        let size = match state.video_codec.as_deref() {
            Some("h264") => scan_h264_sps(&state.video_bytes),
            Some("hevc") => scan_hevc_sps(&state.video_bytes),
            Some("mpeg1" | "mpeg2") => scan_mpeg2_sequence(&state.video_bytes),
            Some("mpeg4") => scan_mpeg4_vol(&state.video_bytes),
            Some("vc1") => scan_vc1_sequence(&state.video_bytes),
            _ => None,
        };
        if let Some((width, height)) = size {
            state.video_width = width;
            state.video_height = height;
        }
    }
}

pub(super) fn parse_mpegts(head: &[u8], tail: &[u8]) -> Result<MediaInfo, MediaError> {
    if !looks_like_mpegts(head) {
        return Err(MediaError::Malformed(
            "MPEG-TS stream does not begin with consecutive 0x47 sync packets".into(),
        ));
    }
    let mut state = TsState::default();
    walk_ts(head, &mut state);
    if tail != head {
        let mut end_state = TsState::default();
        walk_ts(tail, &mut end_state);
        if state.video_codec.is_none() {
            state.video_codec = end_state.video_codec;
        }
        if state.video_width == 0 {
            state.video_width = end_state.video_width;
            state.video_height = end_state.video_height;
        }
        if state.audio_codec.is_none() {
            state.audio_codec = end_state.audio_codec;
        }
        if state.audio_sample_rate == 0 {
            state.audio_sample_rate = end_state.audio_sample_rate;
            state.audio_channels = end_state.audio_channels;
        }
        if let Some(min) = end_state.min_pcr {
            state.min_pcr = Some(state.min_pcr.map_or(min, |cur| cur.min(min)));
        }
        if let Some(max) = end_state.max_pcr {
            state.max_pcr = Some(state.max_pcr.map_or(max, |cur| cur.max(max)));
        }
    }
    if state.video_codec.is_none() && state.audio_codec.is_none() {
        return Err(MediaError::Malformed(
            "MPEG-TS PMT lists neither a video nor an audio stream this parser understands".into(),
        ));
    }
    let duration = match (state.min_pcr, state.max_pcr) {
        (Some(min), Some(max)) if max > min => Some((max - min) as f64 / 27_000_000.0),
        _ => None,
    };
    let video = state.video_codec.map(|codec| VideoTrack {
        codec,
        width: state.video_width,
        height: state.video_height,
    });
    let audio = state.audio_codec.map(|codec| AudioTrack {
        codec,
        sample_rate: state.audio_sample_rate,
        channels: state.audio_channels,
    });
    Ok(MediaInfo {
        kind: if video.is_some() {
            MediaKind::Video
        } else {
            MediaKind::Audio
        },
        container: Some("mpegts".into()),
        duration_seconds: duration,
        duration_estimated: false,
        video,
        audio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::media::{media_result, MediaKind};
    use serde_json::json;

    fn flv_tag(tag_type: u8, timestamp: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![tag_type];
        let len = payload.len() as u32;
        out.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
        out.extend_from_slice(&[
            (timestamp & 0xff) as u8,
            ((timestamp >> 8) & 0xff) as u8,
            ((timestamp >> 16) & 0xff) as u8,
            (timestamp >> 24) as u8,
        ]);
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(payload);
        out.extend_from_slice(&(payload.len() as u32 + 11).to_be_bytes());
        out
    }

    fn flv_meta_tag() -> Vec<u8> {
        let mut payload = vec![0x02, 0, 10];
        payload.extend_from_slice(b"onMetaData");
        payload.push(0x08);
        payload.extend_from_slice(&7u32.to_be_bytes());
        for (key, value) in [
            ("duration", 3.5),
            ("width", 640.0),
            ("height", 360.0),
            ("videocodecid", 7.0),
            ("audiocodecid", 10.0),
            ("audiosamplerate", 44_100.0),
            ("audiochannels", 2.0),
        ] {
            payload.extend_from_slice(&(key.len() as u16).to_be_bytes());
            payload.extend_from_slice(key.as_bytes());
            payload.push(0);
            payload.extend_from_slice(&f64::to_be_bytes(value));
        }
        payload.extend_from_slice(&[0, 0, 9]);
        flv_tag(18, 0, &payload)
    }

    fn flv_bytes() -> Vec<u8> {
        let mut out = b"FLV\x01\x05\x00\x00\x00\x09".to_vec();
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&flv_meta_tag());
        out.extend_from_slice(&flv_tag(9, 0, &[0x17, 0x00, 0, 0, 0, 1, 2]));
        out.extend_from_slice(&flv_tag(8, 0, &[0xAF, 0x00, 0x12, 0x10]));
        out.extend_from_slice(&flv_tag(9, 3_500, &[0x17, 0x01, 0, 0, 0, 3, 4]));
        out
    }

    fn le_u64_bytes(value: u64) -> [u8; 8] {
        value.to_le_bytes()
    }

    fn asf_object(guid: &[u8; 16], payload: &[u8]) -> Vec<u8> {
        let mut out = guid.to_vec();
        out.extend_from_slice(&le_u64_bytes(24 + payload.len() as u64));
        out.extend_from_slice(payload);
        out
    }

    fn asf_file_properties(play_100ns: u64, preroll_ms: u64) -> Vec<u8> {
        let mut payload = vec![0u8; 80];
        payload[40..48].copy_from_slice(&le_u64_bytes(play_100ns));
        payload[56..64].copy_from_slice(&le_u64_bytes(preroll_ms));
        asf_object(&ASF_FILE_PROPERTIES_GUID, &payload)
    }

    fn asf_video_stream() -> Vec<u8> {
        let mut data = vec![0u8; 51];
        data[0..4].copy_from_slice(&1280u32.to_le_bytes());
        data[4..8].copy_from_slice(&720u32.to_le_bytes());
        data[9..11].copy_from_slice(&40u16.to_le_bytes());
        data[11..15].copy_from_slice(&40u32.to_le_bytes());
        data[15..19].copy_from_slice(&1280u32.to_le_bytes());
        data[19..23].copy_from_slice(&720u32.to_le_bytes());
        data[27..31].copy_from_slice(b"WMV3");
        let mut payload = vec![0u8; 54];
        payload[0..16].copy_from_slice(&ASF_VIDEO_MEDIA_GUID);
        payload[40..44].copy_from_slice(&(data.len() as u32).to_le_bytes());
        payload.extend_from_slice(&data);
        asf_object(&ASF_STREAM_PROPERTIES_GUID, &payload)
    }

    fn asf_audio_stream() -> Vec<u8> {
        let mut data = vec![0u8; 18];
        data[0..2].copy_from_slice(&0x0161u16.to_le_bytes());
        data[2..4].copy_from_slice(&2u16.to_le_bytes());
        data[4..8].copy_from_slice(&44_100u32.to_le_bytes());
        let mut payload = vec![0u8; 54];
        payload[0..16].copy_from_slice(&ASF_AUDIO_MEDIA_GUID);
        payload[40..44].copy_from_slice(&(data.len() as u32).to_le_bytes());
        payload.extend_from_slice(&data);
        asf_object(&ASF_STREAM_PROPERTIES_GUID, &payload)
    }

    fn asf_bytes() -> Vec<u8> {
        let children = [
            asf_file_properties(20_000_000, 500),
            asf_video_stream(),
            asf_audio_stream(),
        ];
        let total: usize = 30 + children.iter().map(Vec::len).sum::<usize>();
        let mut out = ASF_HEADER_GUID.to_vec();
        out.extend_from_slice(&le_u64_bytes(total as u64));
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&[1, 2]);
        for child in children {
            out.extend_from_slice(&child);
        }
        out
    }

    fn ts_packet(pid: u16, pusi: bool, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![
            0x47,
            (if pusi { 0x40 } else { 0 }) | ((pid >> 8) as u8 & 0x1F),
            pid as u8,
            0x10,
        ];
        out.extend_from_slice(payload);
        out.resize(TS_PACKET, 0xFF);
        out
    }

    fn pcr_packet(pid: u16, pcr: u64) -> Vec<u8> {
        let base = pcr / 300;
        let ext = pcr % 300;
        let mut out = vec![
            0x47,
            ((pid >> 8) as u8 & 0x1F),
            pid as u8,
            0x20,
            183,
            0x10,
            (base >> 25) as u8,
            (base >> 17) as u8,
            (base >> 9) as u8,
            (base >> 1) as u8,
            ((base as u8 & 1) << 7) | 0x7E | ((ext >> 8) as u8 & 1),
            ext as u8,
        ];
        out.resize(TS_PACKET, 0xFF);
        out
    }

    fn mpegts_bytes() -> Vec<u8> {
        let mut pat = vec![0x00, 0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00];
        pat.extend_from_slice(&[0x00, 0x01, 0xE1, 0x00]);
        pat.extend_from_slice(&[0; 4]);
        let mut pmt = vec![
            0x00, 0x02, 0xB0, 0x18, 0x00, 0x01, 0xC1, 0x00, 0x00, 0xE1, 0x01, 0xF0, 0x00,
        ];
        pmt.extend_from_slice(&[0x1B, 0xE1, 0x01, 0xF0, 0x00]);
        pmt.extend_from_slice(&[0x0F, 0xE1, 0x02, 0xF0, 0x00]);
        pmt.extend_from_slice(&[0; 4]);
        let mut audio = vec![
            0x00, 0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x80, 0x00, 0xFF, 0xF1, 0x50, 0x80,
            0x02, 0x1F, 0xFC, 0x00,
        ];
        audio.extend_from_slice(&[0u8; 16]);
        let mut video = vec![
            0x00, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x01, 0x09,
            0xF0, 0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1F, 0xF4, 0x05, 0x01, 0x7F, 0xCB,
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
        ];
        video.extend_from_slice(&[0u8; 8]);
        let mut out = Vec::new();
        out.extend_from_slice(&ts_packet(0, true, &pat));
        out.extend_from_slice(&ts_packet(0x100, true, &pmt));
        out.extend_from_slice(&pcr_packet(0x101, 0));
        out.extend_from_slice(&ts_packet(0x102, true, &audio));
        out.extend_from_slice(&ts_packet(0x101, true, &video));
        out.extend_from_slice(&pcr_packet(0x101, 4 * 27_000_000));
        out
    }

    fn mpegts_video_with(stream_type: u8, elementary: &[u8]) -> Vec<u8> {
        let mut pat = vec![0x00, 0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00];
        pat.extend_from_slice(&[0x00, 0x01, 0xE1, 0x00]);
        pat.extend_from_slice(&[0; 4]);
        let mut pmt = vec![
            0x00, 0x02, 0xB0, 0x18, 0x00, 0x01, 0xC1, 0x00, 0x00, 0xE1, 0x01, 0xF0, 0x00,
        ];
        pmt.extend_from_slice(&[stream_type, 0xE1, 0x01, 0xF0, 0x00]);
        pmt.extend_from_slice(&[0x0F, 0xE1, 0x02, 0xF0, 0x00]);
        pmt.extend_from_slice(&[0; 4]);
        let mut video = vec![0x00, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00];
        video.extend_from_slice(elementary);
        let mut out = Vec::new();
        out.extend_from_slice(&ts_packet(0, true, &pat));
        out.extend_from_slice(&ts_packet(0x100, true, &pmt));
        out.extend_from_slice(&pcr_packet(0x101, 0));
        out.extend_from_slice(&ts_packet(0x101, true, &video));
        out
    }

    #[test]
    fn reads_flv_metadata_and_tags() {
        let info = parse_flv(&flv_bytes()).expect("flv");
        assert_eq!(info.kind, MediaKind::Video);
        assert_eq!(info.container.as_deref(), Some("flv"));
        assert!((info.duration_seconds.expect("duration") - 3.5).abs() < 1e-6);
        let video = info.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("h264", 640, 360)
        );
        let audio = info.audio.expect("audio");
        assert_eq!(
            (audio.codec.as_str(), audio.sample_rate, audio.channels),
            ("aac", 44_100, 2)
        );
        assert!(parse_flv(b"FLV\x01\x05\x00\x00\x00\x09").is_err());
        assert!(parse_flv(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00").is_err());
    }

    #[test]
    fn h264_sps_reports_cropped_dimensions_and_rejects_bad_nals() {
        let sps = [0x67, 0x42, 0x00, 0x1F, 0xF4, 0x05, 0x01, 0x7F, 0xCB];
        assert_eq!(parse_h264_sps(&sps), Some((640, 360)));
        assert_eq!(parse_h264_sps(&[0x65, 0x42, 0x00, 0x1F, 0xF4]), None);
        assert_eq!(parse_h264_sps(&[0x67, 0x42]), None);
    }

    #[test]
    fn hevc_sps_and_mpeg2_sequence_report_dimensions() {
        let hevc_sps = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x03, 0x00,
            0x00, 0x03, 0x00, 0x5D, 0x00, 0x00, 0xA0, 0x02, 0x80, 0x80, 0x2D, 0x10,
        ];
        assert_eq!(parse_hevc_sps(&hevc_sps), Some((1280, 720)));
        let cropped_hevc_sps = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x03, 0x00,
            0x00, 0x03, 0x00, 0x5D, 0x00, 0x00, 0xA0, 0x03, 0xC0, 0x80, 0x11, 0x07, 0xCA,
        ];
        assert_eq!(parse_hevc_sps(&cropped_hevc_sps), Some((1920, 1080)));
        assert_eq!(parse_hevc_sps(&[0x40, 0x01, 0x01, 0x01]), None);
        assert_eq!(parse_hevc_sps(&hevc_sps[..2]), None);
        let mut annex_b = vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x01, 0x00, 0x00, 0x01];
        annex_b.extend_from_slice(&hevc_sps);
        assert_eq!(scan_hevc_sps(&annex_b), Some((1280, 720)));

        let mpeg2_720 = [
            0x00, 0x00, 0x01, 0xB3, 0x2D, 0x02, 0x40, 0x13, 0xFF, 0xFF, 0xFF, 0xF8,
        ];
        assert_eq!(parse_mpeg2_sequence(&mpeg2_720[4..]), Some((720, 576)));
        let mpeg2_1080 = [
            0x00, 0x00, 0x01, 0xB3, 0x78, 0x04, 0x38, 0x13, 0xFF, 0xFF, 0xFF, 0xF8, 0x00, 0x00,
            0x01, 0xB5, 0x14, 0x4A, 0x00, 0x01, 0x00, 0x00,
        ];
        assert_eq!(parse_mpeg2_sequence(&mpeg2_1080[4..]), Some((1920, 1080)));
        assert_eq!(parse_mpeg2_sequence(&[0u8; 8]), None);

        let hevc = parse_mpegts(
            &mpegts_video_with(0x24, &annex_b[4..]),
            &mpegts_video_with(0x24, &annex_b[4..]),
        )
        .expect("hevc ts");
        let video = hevc.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("hevc", 1280, 720)
        );
        let mpeg2 = parse_mpegts(
            &mpegts_video_with(0x02, &mpeg2_720),
            &mpegts_video_with(0x02, &mpeg2_720),
        )
        .expect("mpeg2 ts");
        let video = mpeg2.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("mpeg2", 720, 576)
        );
    }

    #[test]
    fn mpeg4_vol_and_vc1_sequence_report_dimensions() {
        let vol = [
            0x00, 0x00, 0x01, 0x20, 0x00, 0x84, 0x40, 0xFA, 0x28, 0xA0, 0x21, 0xE0, 0x80,
        ];
        assert_eq!(parse_mpeg4_vol(&vol[3..]), Some((640, 480)));
        assert_eq!(scan_mpeg4_vol(&vol), Some((640, 480)));
        assert_eq!(parse_mpeg4_vol(&[0x30, 0x00]), None);
        assert_eq!(parse_mpeg4_vol(&vol[3..7]), None);
        let vc1 = [0x00, 0x00, 0x01, 0x0F, 0xD2, 0x00, 0x13, 0xF0, 0xB3, 0x00];
        assert_eq!(parse_vc1_sequence(&vc1[4..]), Some((640, 360)));
        assert_eq!(scan_vc1_sequence(&vc1), Some((640, 360)));
        assert_eq!(parse_vc1_sequence(&[0; 4]), None);

        let mpeg4 = parse_mpegts(
            &mpegts_video_with(0x10, &vol),
            &mpegts_video_with(0x10, &vol),
        )
        .expect("mpeg4 ts");
        let video = mpeg4.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("mpeg4", 640, 480)
        );
        let wmv = parse_mpegts(
            &mpegts_video_with(0xEA, &vc1),
            &mpegts_video_with(0xEA, &vc1),
        )
        .expect("vc1 ts");
        let video = wmv.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("vc1", 640, 360)
        );
    }

    #[test]
    fn reads_asf_file_properties_and_stream_types() {
        let info = parse_asf(&asf_bytes()).expect("asf");
        assert_eq!(info.container.as_deref(), Some("asf"));
        assert!((info.duration_seconds.expect("duration") - 1.5).abs() < 1e-6);
        let video = info.video.expect("video");
        assert_eq!(
            (video.codec.as_str(), video.width, video.height),
            ("wmv3", 1280, 720)
        );
        let audio = info.audio.expect("audio");
        assert_eq!(
            (audio.codec.as_str(), audio.sample_rate, audio.channels),
            ("wma2", 44_100, 2)
        );
        assert!(parse_asf(&ASF_HEADER_GUID).is_err());
        assert!(parse_asf(&[0u8; 30]).is_err());
    }

    #[test]
    fn reads_mpegts_pmt_pcr_and_adts_audio() {
        let bytes = mpegts_bytes();
        assert!(looks_like_mpegts(&bytes));
        let info = parse_mpegts(&bytes, &bytes).expect("mpegts");
        assert_eq!(info.kind, MediaKind::Video);
        assert_eq!(info.container.as_deref(), Some("mpegts"));
        assert!((info.duration_seconds.expect("duration") - 4.0).abs() < 1e-3);
        let video = info.video.expect("video");
        assert_eq!(video.codec, "h264");
        assert_eq!((video.width, video.height), (640, 360));
        let audio = info.audio.expect("audio");
        assert_eq!(
            (audio.codec.as_str(), audio.sample_rate, audio.channels),
            ("aac", 44_100, 2)
        );
        assert!(!looks_like_mpegts(&[0u8; 600]));
        assert!(parse_mpegts(&[0u8; 600], &[0u8; 600]).is_err());
    }

    #[test]
    fn inspect_bytes_dispatches_new_containers_and_media_types() {
        for (name, bytes, container, mime) in [
            ("clip.flv", flv_bytes(), "flv", "video/x-flv"),
            ("clip.wmv", asf_bytes(), "asf", "video/x-ms-wmv"),
            ("clip.ts", mpegts_bytes(), "mpegts", "video/mp2t"),
        ] {
            let info = super::super::inspect_bytes(&bytes, &bytes, bytes.len() as u64, name)
                .unwrap_or_else(|_| panic!("{name} should inspect"));
            assert_eq!(info.container.as_deref(), Some(container), "{name}");
            assert_eq!(
                super::super::attach_media_type(name, &info, info.kind),
                Some(mime),
                "{name}"
            );
        }
    }

    #[test]
    fn new_containers_expose_metadata_through_media_result() {
        let info = parse_flv(&flv_bytes()).expect("flv");
        let result = media_result(&info, "clip.flv", 100);
        assert_eq!(result.meta.get("container"), Some(&json!("flv")));
        assert_eq!(result.meta.get("videoCodec"), Some(&json!("h264")));
        assert_eq!(result.meta.get("sampleRate"), Some(&json!(44_100)));
    }
}
