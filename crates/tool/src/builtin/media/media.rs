//! `read_media`: the container facts an agent can trust about audio and video.
//!
//! No decoder is bundled: H has no codec library and no speech
//! model. A tool that claimed to "watch" a video or "listen" to audio would either
//! invent an answer or hide a large external dependency. This module parses the
//! container header and reports duration, tracks, codecs, resolution, sample rate
//! and channel count. `frames` and `transcript` call an operator-supplied
//! ffmpeg/ASR command; when those commands are absent the action is refused
//! rather than answered with an empty result.
//!
//! The parsers are small subsets, not format validators:
//! * WAV: RIFF chunks and `fmt ` / `data`.
//! * MP3: ID3v2 skip and the first MPEG audio frame; CBR duration estimate.
//! * FLAC: STREAMINFO.
//! * OGG: Vorbis/Opus identification header and the last granule position.
//! * MP4/MOV/M4A: ISO BMFF `moov` / `mvhd` / track boxes.
//! * MKV/WebM: EBML `Info` duration and `Tracks` codec/resolution/channels.
//! * AVI: RIFF `hdrl` / `avih` / `strl` (`strh` + `strf`) headers.
//! * FLV: header, AMF0 `onMetaData` and audio/video tag codecs.
//! * ASF/WMV: header objects for duration, video and audio stream properties.
//! * MPEG-TS: PAT/PMT stream types, PCR duration and ADTS/MPEG audio headers.
//!
//! A file outside these subsets is refused with `media_unsupported`, naming the
//! containers that are understood, rather than being treated as text.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Deserialize;
use serde_json::json;

use crate::builtin::fs::CODE_BINARY;
use crate::builtin::remote_fs::{RemoteFs, RemoteFsError, RemoteKind};
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

#[path = "containers.rs"]
mod containers;

/// Only the head and tail are read. A multi-gigabyte video must not be loaded
/// into the harness just to learn its duration.
const HEAD_BYTES: usize = 8 << 20;
const TAIL_BYTES: usize = 8 << 20;

/// A metadata-only tool still needs a ceiling: a path that is not a media file
/// should fail before any large allocation.
pub const MAX_MEDIA_BYTES: u64 = 64 << 30;
/// A raw media part is sent inline. Gemini's request ceiling is 20 MB before
/// base64 expansion, so 8 MiB leaves room for the prompt and the tool table.
pub const MAX_ATTACH_BYTES: usize = 8 << 20;
/// One extracted frame is still an inline image; a frame larger than this is
/// refused rather than sent as a truncated PNG.
const MAX_FRAME_BYTES: usize = 8 << 20;
/// All frames together. Twelve 8 MiB frames would be a request no provider
/// accepts; the caller can ask for fewer frames or a shorter clip.
const MAX_FRAMES_TOTAL_BYTES: usize = 16 << 20;

pub const CODE_MEDIA_UNSUPPORTED: &str = "media_unsupported";
pub const CODE_MEDIA_MALFORMED: &str = "media_malformed";
pub const CODE_MEDIA_DECODER: &str = "media_decoder_unavailable";
pub const CODE_MEDIA_ASR: &str = "media_asr_unavailable";

pub struct ReadMediaTool;

#[derive(Deserialize)]
struct ReadMediaArgs {
    path: String,
    /// Extract still frames. Requires an operator-supplied ffmpeg; absent means
    /// the action is refused, never silently omitted.
    #[serde(default)]
    frames: Option<usize>,
    /// Transcribe the audio track. Requires an operator-supplied ASR command.
    #[serde(default)]
    transcript: Option<bool>,
    /// Return the file itself as an audio/video part instead of only metadata.
    /// `auto` follows the container's own kind.
    #[serde(default)]
    attach: Option<AttachKind>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum AttachKind {
    Auto,
    Audio,
    Video,
}

impl Tool for ReadMediaTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "read_media".into(),
            description: "Inspect an audio/video file: container, duration, codecs, resolution, \
                sample rate and channels. `frames` needs an operator-supplied ffmpeg; `transcript` \
                needs H_AGENT_ASR_CMD; `attach` returns the whole file (max 8 MiB) as a media part. \
                Missing engines fail with an explicit code, never an empty answer. Paths outside \
                the workspace need \"escalate\":true."
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Workspace-relative path; absolute needs escalate:true."},
                    "frames":{"type":"integer","minimum":1,"maximum":12,"description":"Video stills; needs ffmpeg."},
                    "transcript":{"type":"boolean","description":"Audio transcript; needs H_AGENT_ASR_CMD."},
                    "attach":{"type":"string","enum":["auto","audio","video"],"description":"Whole file as a media part; max 8 MiB."},
                    "escalate":{"type":"boolean","description":"Approve this one read outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ReadMediaArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "read_media: path is required (a path relative to the workspace root)",
            );
        }
        let absolute = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let meta = match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(error) => return path_error(&args.path, error),
        };
        if !meta.is_file() {
            return Result::error(
                CODE_BINARY,
                format!("read_media: {:?} is not a regular file", args.path),
            );
        }
        if meta.len() > MAX_MEDIA_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "read_media: {:?} is {} bytes, above the {} byte limit",
                    args.path,
                    meta.len(),
                    MAX_MEDIA_BYTES
                ),
            );
        }
        let media = match inspect(&absolute, meta.len(), &args.path) {
            Ok(media) => media,
            Err(error) => return error.into_result(&args.path),
        };
        let mut result = media_result(&media, &args.path, meta.len());
        let mut output = result.output.clone();

        if let Some(attach) = args.attach {
            let wanted = match attach {
                AttachKind::Auto => media.kind,
                AttachKind::Audio => MediaKind::Audio,
                AttachKind::Video => MediaKind::Video,
            };
            if meta.len() > MAX_ATTACH_BYTES as u64 {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "read_media: attach sends the whole file and is limited to {} bytes; {:?} is {} bytes",
                        MAX_ATTACH_BYTES,
                        args.path,
                        meta.len()
                    ),
                );
            }
            match wanted {
                MediaKind::Audio if media.audio.is_none() => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"audio\" needs an audio-only container; this file has no audio track. The tool sends the whole file, never a demuxed track",
                    );
                }
                MediaKind::Audio if media.kind != MediaKind::Audio => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"audio\" sends the whole file, but this is a video container; use attach:\"video\", frames, or transcript",
                    );
                }
                MediaKind::Video if media.video.is_none() => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"video\" was requested but this file has no video track",
                    );
                }
                _ => {}
            }
            let Some(media_type) = attach_media_type(&args.path, &media, wanted) else {
                return Result::error(
                    CODE_MEDIA_UNSUPPORTED,
                    "read_media: this container has no inline media type for attach",
                );
            };
            let file = match fs::File::open(&absolute) {
                Ok(file) => file,
                Err(error) => return path_error(&args.path, error),
            };
            let mut data = Vec::new();
            if let Err(error) = file
                .take(MAX_ATTACH_BYTES as u64 + 1)
                .read_to_end(&mut data)
            {
                return path_error(&args.path, error);
            }
            if data.len() > MAX_ATTACH_BYTES {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "read_media: attach is limited to {MAX_ATTACH_BYTES} bytes; {:?} grew past it while being read",
                        args.path
                    ),
                );
            }
            let bytes = data.len();
            result.parts.push(match wanted {
                MediaKind::Audio => h_agent_llm::ContentPart::audio(media_type, data),
                MediaKind::Video => h_agent_llm::ContentPart::video(media_type, data),
            });
            result = result
                .with_meta("attached", json!(wanted.as_str()))
                .with_meta("attachMediaType", json!(media_type))
                .with_meta("attachBytes", json!(bytes));
            output.push_str(&format!("\nAttached {bytes} bytes as {media_type}."));
            result.output = output.clone();
        }

        if let Some(count) = args.frames {
            let count = count.clamp(1, 12);
            let Some(duration) = media.duration_seconds else {
                return Result::error(
                    CODE_MEDIA_MALFORMED,
                    "read_media: frame extraction needs a known duration; the container did not report one",
                );
            };
            if media.video.is_none() {
                return Result::error(
                    ERR_BAD_ARGS,
                    "read_media: frames was requested but this file has no video track",
                );
            }
            match extract_frames(&absolute, duration, count) {
                Ok((parts, notes)) => {
                    output.push_str(&format!("\nExtracted {} still frame(s).", parts.len()));
                    for note in notes {
                        output.push_str(&format!("\n- {note}"));
                    }
                    result.output = output.clone();
                    let count = parts.len();
                    result.parts.extend(parts);
                    result = result.with_meta("frames", json!(count));
                }
                Err(error) => return error,
            }
        }

        if args.transcript.unwrap_or(false) {
            if media.audio.is_none() {
                return Result::error(
                    ERR_BAD_ARGS,
                    "read_media: transcript was requested but this file has no audio track",
                );
            }
            match transcribe(&absolute, &args.path) {
                Ok(text) => {
                    output.push_str("\n[transcript]\n");
                    output.push_str(&text);
                    result.output = output;
                    result = result.with_meta("transcriptChars", json!(text.chars().count()));
                }
                Err(error) => return error,
            }
        }

        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaKind {
    Audio,
    Video,
}

impl MediaKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct VideoTrack {
    pub(crate) codec: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct AudioTrack {
    pub(crate) codec: String,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
}

#[derive(Debug, Clone)]
pub(crate) struct MediaInfo {
    pub(crate) kind: MediaKind,
    pub(crate) container: Option<String>,
    pub(crate) duration_seconds: Option<f64>,
    /// CBR byte estimate rather than a container timestamp (MP3).
    pub(crate) duration_estimated: bool,
    pub(crate) video: Option<VideoTrack>,
    pub(crate) audio: Option<AudioTrack>,
}

impl MediaInfo {
    fn summary(&self, path: &str) -> String {
        let mut pieces: Vec<String> = Vec::new();
        if let Some(container) = &self.container {
            pieces.push(container.clone());
        }
        if let Some(duration) = self.duration_seconds {
            let approx = if self.duration_estimated { "~" } else { "" };
            pieces.push(format!("{approx}{duration:.2} s"));
        }
        if let Some(video) = &self.video {
            pieces.push(format!("{}x{} {}", video.width, video.height, video.codec));
        }
        if let Some(audio) = &self.audio {
            pieces.push(format!(
                "{} {} Hz {} ch",
                audio.codec, audio.sample_rate, audio.channels
            ));
        }
        format!(
            "read_media: {path} ({}, {})",
            self.kind.as_str(),
            pieces.join(", ")
        )
    }
}

#[derive(Debug)]
pub(crate) enum MediaError {
    Unsupported(String),
    Malformed(String),
}

impl MediaError {
    pub(crate) fn into_result(self, path: &str) -> Result {
        match self {
            Self::Unsupported(message) => Result::error(
                CODE_MEDIA_UNSUPPORTED,
                format!("read_media: {path:?}: {message}"),
            ),
            Self::Malformed(message) => Result::error(
                CODE_MEDIA_MALFORMED,
                format!("read_media: {path:?} could not be parsed: {message}"),
            ),
        }
    }
}

fn path_error(path: &str, error: std::io::Error) -> Result {
    match error.kind() {
        std::io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("read_media: {path:?} not found"))
        }
        std::io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("read_media: {path:?}: permission denied"),
        ),
        _ => Result::error(CODE_IO_ERROR, format!("read_media: {path:?}: {error}")),
    }
}

pub(crate) fn inspect(
    path: &Path,
    size: u64,
    display: &str,
) -> std::result::Result<MediaInfo, MediaError> {
    let (head, tail) = read_edges(path, size)
        .map_err(|error| MediaError::Malformed(format!("read {display:?}: {error}")))?;
    inspect_bytes(&head, &tail, size, display)
}

/// Container-reported duration in seconds, if the parser can read one. Shared
/// with the ASR adapter so segment time offsets follow the same header the
/// metadata reader parses. `None` for an unreadable file or a container that
/// reports no duration.
pub fn probe_duration_seconds(path: &Path) -> Option<f64> {
    let size = fs::metadata(path).ok()?.len();
    inspect(path, size, "").ok()?.duration_seconds
}

/// Parse the two edges of a container. Local reads and the SSH reader both hand
/// their bytes here, so a remote file and a local file are judged by the same
/// parser rather than by two copies that can drift.
fn inspect_bytes(
    head: &[u8],
    tail: &[u8],
    size: u64,
    _display: &str,
) -> std::result::Result<MediaInfo, MediaError> {
    if head.len() < 12 {
        return Err(MediaError::Unsupported(
            "file is too short to contain a media header".into(),
        ));
    }
    if head.starts_with(b"RIFF") && &head[8..12] == b"WAVE" {
        return parse_wav(head);
    }
    if head.starts_with(b"fLaC") {
        return parse_flac(head);
    }
    if head.starts_with(b"OggS") {
        return parse_ogg(head, tail);
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return parse_mp4(head, tail);
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return parse_matroska(head);
    }
    if head.starts_with(b"RIFF") && &head[8..12] == b"AVI " {
        return parse_avi(head);
    }
    if head.starts_with(b"FLV") {
        return containers::parse_flv(head);
    }
    if head.starts_with(&containers::ASF_HEADER_GUID) {
        return containers::parse_asf(head);
    }
    if containers::looks_like_mpegts(head) {
        return containers::parse_mpegts(head, tail);
    }
    if head.starts_with(b"ID3") || looks_like_mp3(head) {
        return parse_mp3(head, size);
    }
    Err(MediaError::Unsupported(
        "not a recognized audio/video container (understood: WAV, MP3, FLAC, OGG, MP4/MOV/M4A, \
         MKV/WebM, AVI, FLV, ASF/WMV, MPEG-TS); read_media does not decode raw streams"
            .to_string(),
    ))
}

fn media_result(media: &MediaInfo, display: &str, size: u64) -> Result {
    let mut result =
        Result::ok(media.summary(display)).with_meta("kind", json!(media.kind.as_str()));
    if let Some(container) = &media.container {
        result = result.with_meta("container", json!(container));
    }
    if let Some(duration) = media.duration_seconds {
        result = result.with_meta("durationMs", json!((duration * 1000.0).round() as u64));
        if media.duration_estimated {
            result = result.with_meta("durationEstimated", json!(true));
        }
    }
    if let Some(video) = &media.video {
        result = result
            .with_meta("videoCodec", json!(video.codec))
            .with_meta("width", json!(video.width))
            .with_meta("height", json!(video.height));
    }
    if let Some(audio) = &media.audio {
        result = result
            .with_meta("audioCodec", json!(audio.codec))
            .with_meta("sampleRate", json!(audio.sample_rate))
            .with_meta("channels", json!(audio.channels));
    }
    result.with_meta("bytes", json!(size))
}

fn read_edges(path: &Path, size: u64) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut file = fs::File::open(path)?;
    let head_len = usize::try_from(size.min(HEAD_BYTES as u64)).unwrap_or(HEAD_BYTES);
    let mut head = vec![0; head_len];
    file.read_exact(&mut head)?;
    let tail_len = usize::try_from(size.min(TAIL_BYTES as u64)).unwrap_or(TAIL_BYTES);
    let mut tail = vec![0; tail_len];
    if size > tail_len as u64 {
        file.seek(SeekFrom::End(-(tail_len as i64)))?;
    } else {
        file.seek(SeekFrom::Start(0))?;
    }
    file.read_exact(&mut tail)?;
    Ok((head, tail))
}

fn attach_media_type(name: &str, media: &MediaInfo, kind: MediaKind) -> Option<&'static str> {
    let extension = Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match (media.container.as_deref(), kind) {
        (Some("wav"), MediaKind::Audio) => Some("audio/wav"),
        (Some("mp3"), MediaKind::Audio) => Some("audio/mpeg"),
        (Some("flac"), MediaKind::Audio) => Some("audio/flac"),
        (Some("ogg"), MediaKind::Audio) => Some("audio/ogg"),
        (Some("mp4"), MediaKind::Audio) => Some("audio/mp4"),
        (Some("mp4"), MediaKind::Video) if extension == "mov" => Some("video/quicktime"),
        (Some("mp4"), MediaKind::Video) => Some("video/mp4"),
        (Some("mkv"), MediaKind::Video) => Some("video/x-matroska"),
        (Some("webm"), MediaKind::Video) => Some("video/webm"),
        (Some("avi"), MediaKind::Video) => Some("video/x-msvideo"),
        (Some("flv"), MediaKind::Video) => Some("video/x-flv"),
        (Some("asf"), MediaKind::Video) if extension == "wmv" => Some("video/x-ms-wmv"),
        (Some("asf"), MediaKind::Video) => Some("video/x-ms-asf"),
        (Some("mpegts"), MediaKind::Video) => Some("video/mp2t"),
        _ => None,
    }
}

/// The remote half of `read_media`: the same container parser over the two
/// edges fetched from the SSH workspace. It deliberately has no `frames` or
/// `transcript` in its schema — remote ffmpeg/ASR is not installed by this
/// tree — and refuses those arguments by name if a caller invents them.
pub struct RemoteReadMediaTool {
    fs: RemoteFs,
}

impl RemoteReadMediaTool {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

#[derive(Deserialize)]
struct RemoteReadMediaArgs {
    path: String,
    #[serde(default)]
    frames: Option<usize>,
    #[serde(default)]
    transcript: Option<bool>,
    #[serde(default)]
    attach: Option<AttachKind>,
}

impl Tool for RemoteReadMediaTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "read_media".into(),
            description: "Inspect an audio/video file in the REMOTE workspace: container, duration, \
                codecs, resolution, sample rate and channels. `attach` returns the whole file (max 8 MiB) \
                as a media part. Remote mode does not run ffmpeg or ASR, so frames and transcript are \
                unavailable. Example: {\"path\":\"media/clip.mp4\"}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Path relative to the remote workspace root."},
                    "attach":{"type":"string","enum":["auto","audio","video"],"description":"Whole file as a media part; max 8 MiB."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: RemoteReadMediaArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "read_media: path is required (a path relative to the remote workspace root)",
            );
        }
        if args.frames.is_some() {
            return Result::error(
                CODE_MEDIA_DECODER,
                "read_media: the remote workspace does not run ffmpeg; fetch the file locally or use a local workspace for frames",
            );
        }
        if args.transcript == Some(true) {
            return Result::error(
                CODE_MEDIA_ASR,
                "read_media: the remote workspace does not run an ASR command; fetch the file locally or use a local workspace for transcript",
            );
        }
        let stat = match self.fs.stat(&args.path) {
            Ok(stat) => stat,
            Err(RemoteFsError::NotFound(_)) => {
                return Result::error(
                    CODE_NOT_FOUND,
                    format!("read_media: {:?} not found on the remote host", args.path),
                )
            }
            Err(error) => return remote_media_error("read_media", &args.path, error),
        };
        if stat.kind == RemoteKind::Dir {
            return Result::error(
                CODE_BINARY,
                format!(
                    "read_media: {:?} is a directory on the remote host",
                    args.path
                ),
            );
        }
        let size = stat.size.unwrap_or(0);
        if size > MAX_MEDIA_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "read_media: {:?} is {size} bytes on the remote host, above the {MAX_MEDIA_BYTES} byte limit",
                    args.path
                ),
            );
        }
        let head_len = usize::try_from(size.min(HEAD_BYTES as u64)).unwrap_or(HEAD_BYTES);
        let tail_len = usize::try_from(size.min(TAIL_BYTES as u64)).unwrap_or(TAIL_BYTES);
        let (head, tail) = match self.fs.read_media_edges(&args.path, head_len, tail_len) {
            Ok(edges) => edges,
            Err(error) => return remote_media_error("read_media", &args.path, error),
        };
        let media = match inspect_bytes(&head, &tail, size, &args.path) {
            Ok(media) => media,
            Err(error) => return error.into_result(&args.path),
        };
        let mut result = media_result(&media, &args.path, size)
            .with_meta("remoteTarget", json!(self.fs.target()))
            .with_meta("remoteWorkspace", json!(self.fs.workspace()));
        let mut output = result.output.clone();

        if let Some(attach) = args.attach {
            let wanted = match attach {
                AttachKind::Auto => media.kind,
                AttachKind::Audio => MediaKind::Audio,
                AttachKind::Video => MediaKind::Video,
            };
            if size > MAX_ATTACH_BYTES as u64 {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "read_media: attach sends the whole file and is limited to {} bytes; {:?} is {size} bytes on the remote host",
                        MAX_ATTACH_BYTES, args.path
                    ),
                );
            }
            match wanted {
                MediaKind::Audio if media.audio.is_none() => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"audio\" needs an audio-only container; this file has no audio track",
                    );
                }
                MediaKind::Audio if media.kind != MediaKind::Audio => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"audio\" sends the whole file, but this is a video container; use attach:\"video\"",
                    );
                }
                MediaKind::Video if media.video.is_none() => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "read_media: attach:\"video\" was requested but this file has no video track",
                    );
                }
                _ => {}
            }
            let Some(media_type) = attach_media_type(&args.path, &media, wanted) else {
                return Result::error(
                    CODE_MEDIA_UNSUPPORTED,
                    "read_media: this container has no inline media type for attach",
                );
            };
            let data =
                match self
                    .fs
                    .read_bytes_capped(&args.path, MAX_ATTACH_BYTES, MAX_ATTACH_BYTES)
                {
                    Ok(data) => data,
                    Err(error) => return remote_media_error("read_media", &args.path, error),
                };
            let bytes = data.len();
            result.parts.push(match wanted {
                MediaKind::Audio => h_agent_llm::ContentPart::audio(media_type, data),
                MediaKind::Video => h_agent_llm::ContentPart::video(media_type, data),
            });
            result = result
                .with_meta("attached", json!(wanted.as_str()))
                .with_meta("attachMediaType", json!(media_type))
                .with_meta("attachBytes", json!(bytes));
            output.push_str(&format!("\nAttached {bytes} bytes as {media_type}."));
            result.output = output;
        }

        result
    }
}

fn remote_media_error(op: &str, path: &str, error: RemoteFsError) -> Result {
    Result::error(error.code(), format!("{op}: {path:?}: {error}"))
}

// ---- WAV -----------------------------------------------------------------

fn parse_wav(data: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let mut pos = 12;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut byte_rate = 0u32;
    let mut bits = 0u16;
    let mut format = 0u16;
    let mut data_size = 0u32;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = le_u32(&data[pos + 4..pos + 8]) as usize;
        let payload = pos + 8;
        if id == b"fmt " && payload + 16 <= data.len() {
            format = le_u16(&data[payload..payload + 2]);
            channels = le_u16(&data[payload + 2..payload + 4]);
            sample_rate = le_u32(&data[payload + 4..payload + 8]);
            byte_rate = le_u32(&data[payload + 8..payload + 12]);
            bits = le_u16(&data[payload + 14..payload + 16]);
            if format == 0xFFFE && payload + 26 <= data.len() {
                format = le_u16(&data[payload + 24..payload + 26]);
            }
        } else if id == b"data" {
            data_size = u32::try_from(size).unwrap_or(u32::MAX);
        }
        let advance = 8usize.saturating_add(size).saturating_add(size & 1);
        if advance == 0 {
            break;
        }
        pos = pos.saturating_add(advance);
    }
    if sample_rate == 0 || channels == 0 {
        return Err(MediaError::Malformed("WAV has no usable fmt chunk".into()));
    }
    let bytes_per_second = if byte_rate > 0 {
        byte_rate
    } else {
        sample_rate
            .saturating_mul(u32::from(channels))
            .saturating_mul(u32::from(bits.max(8)) / 8)
    };
    let duration = if bytes_per_second > 0 && data_size > 0 {
        Some(f64::from(data_size) / f64::from(bytes_per_second))
    } else {
        None
    };
    let codec = match format {
        1 => "pcm".to_string(),
        3 => "pcm_f32".to_string(),
        6 => "alaw".to_string(),
        7 => "mulaw".to_string(),
        other => format!("wav_0x{other:04x}"),
    };
    Ok(MediaInfo {
        kind: MediaKind::Audio,
        container: Some("wav".into()),
        duration_seconds: duration,
        duration_estimated: false,
        video: None,
        audio: Some(AudioTrack {
            codec,
            sample_rate,
            channels,
        }),
    })
}

// ---- FLAC ----------------------------------------------------------------

fn parse_flac(data: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let mut pos = 4;
    while pos + 4 <= data.len() {
        let header = data[pos];
        let last = header & 0x80 != 0;
        let kind = header & 0x7F;
        let length = (usize::from(data[pos + 1]) << 16)
            | (usize::from(data[pos + 2]) << 8)
            | usize::from(data[pos + 3]);
        let payload = pos + 4;
        if kind == 0 {
            if length < 34 || payload + 34 > data.len() {
                return Err(MediaError::Malformed("FLAC STREAMINFO is truncated".into()));
            }
            let block = &data[payload..payload + 34];
            let packed = be_u64(&block[10..18]);
            let sample_rate = ((packed >> 44) & 0xFFFFF) as u32;
            let channels = (((packed >> 41) & 0x7) + 1) as u16;
            let bits = (((packed >> 36) & 0x1F) + 1) as u16;
            let total_samples = packed & 0x0FFF_FFFFF;
            if sample_rate == 0 {
                return Err(MediaError::Malformed("FLAC sample rate is zero".into()));
            }
            let duration = if total_samples > 0 {
                Some(total_samples as f64 / f64::from(sample_rate))
            } else {
                None
            };
            return Ok(MediaInfo {
                kind: MediaKind::Audio,
                container: Some("flac".into()),
                duration_seconds: duration,
                duration_estimated: false,
                video: None,
                audio: Some(AudioTrack {
                    codec: if bits > 16 {
                        "flac24".into()
                    } else {
                        "flac".into()
                    },
                    sample_rate,
                    channels,
                }),
            });
        }
        pos = payload.saturating_add(length);
        if last {
            break;
        }
    }
    Err(MediaError::Malformed(
        "FLAC has no STREAMINFO block in the first 8 MiB".into(),
    ))
}

// ---- OGG -----------------------------------------------------------------

fn parse_ogg(head: &[u8], tail: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let page_payload = ogg_page_payload(head, 0)?;
    let packet = &head[page_payload..];
    let (codec, sample_rate, channels) = if packet.starts_with(b"\x01vorbis") {
        if packet.len() < 16 {
            return Err(MediaError::Malformed("Vorbis header is truncated".into()));
        }
        let channels = u16::from(packet[11]);
        let sample_rate = le_u32(&packet[12..16]);
        ("vorbis", sample_rate, channels)
    } else if packet.starts_with(b"OpusHead") {
        if packet.len() < 19 {
            return Err(MediaError::Malformed("Opus header is truncated".into()));
        }
        ("opus", 48_000, u16::from(packet[9]))
    } else {
        return Err(MediaError::Unsupported(
            "OGG packet is neither Vorbis nor Opus".into(),
        ));
    };
    if sample_rate == 0 || channels == 0 {
        return Err(MediaError::Malformed(
            "OGG identification header has no sample rate or channels".into(),
        ));
    }
    let duration = last_ogg_granule(tail).and_then(|granule| {
        if granule == 0 {
            None
        } else {
            Some(granule as f64 / f64::from(sample_rate))
        }
    });
    Ok(MediaInfo {
        kind: MediaKind::Audio,
        container: Some("ogg".into()),
        duration_seconds: duration,
        duration_estimated: false,
        video: None,
        audio: Some(AudioTrack {
            codec: codec.into(),
            sample_rate,
            channels,
        }),
    })
}

fn ogg_page_payload(data: &[u8], start: usize) -> std::result::Result<usize, MediaError> {
    if start + 27 > data.len() || &data[start..start + 4] != b"OggS" {
        return Err(MediaError::Malformed("missing Ogg page header".into()));
    }
    let segments = usize::from(data[start + 26]);
    let table = start + 27;
    if table + segments > data.len() {
        return Err(MediaError::Malformed(
            "Ogg segment table is truncated".into(),
        ));
    }
    Ok(table + segments)
}

fn last_ogg_granule(tail: &[u8]) -> Option<u64> {
    let mut found = None;
    for window in tail.windows(4) {
        if window == b"OggS" {
            let offset = window.as_ptr() as usize - tail.as_ptr() as usize;
            if offset + 14 <= tail.len() {
                found = Some(le_u64(&tail[offset + 6..offset + 14]));
            }
        }
    }
    found
}

// ---- MP3 -----------------------------------------------------------------

fn looks_like_mp3(data: &[u8]) -> bool {
    find_mp3_frame(data).is_some()
}

fn parse_mp3(head: &[u8], file_size: u64) -> std::result::Result<MediaInfo, MediaError> {
    let Some(offset) = find_mp3_frame(head) else {
        return Err(MediaError::Unsupported(
            "MP3 file has no MPEG audio frame in the first 8 MiB".into(),
        ));
    };
    let frame = &head[offset..];
    let b1 = frame[1];
    let b2 = frame[2];
    let b3 = frame[3];
    let version = (b1 >> 3) & 0x03;
    let layer = (b1 >> 1) & 0x03;
    let bitrate_index = (b2 >> 4) & 0x0F;
    let sample_index = (b2 >> 2) & 0x03;
    let channel_mode = (b3 >> 6) & 0x03;
    let bitrate = match (version, layer) {
        (_, 1) => mp3_bitrate(version, bitrate_index),
        _ => 0,
    };
    let sample_rate = match (version, sample_index) {
        (3, 0) => 44_100,
        (3, 1) => 48_000,
        (3, 2) => 32_000,
        (2, 0) => 22_050,
        (2, 1) => 24_000,
        (2, 2) => 16_000,
        (0, 0) => 11_025,
        (0, 1) => 12_000,
        (0, 2) => 8_000,
        _ => 0,
    };
    if bitrate == 0 || sample_rate == 0 {
        return Err(MediaError::Malformed(
            "MP3 frame has an invalid bitrate or sample rate".into(),
        ));
    }
    let channels = if channel_mode == 3 { 1 } else { 2 };
    let audio_bytes = file_size.saturating_sub(offset as u64);
    let duration = (audio_bytes as f64 * 8.0) / (f64::from(bitrate) * 1000.0);
    Ok(MediaInfo {
        kind: MediaKind::Audio,
        container: Some("mp3".into()),
        duration_seconds: Some(duration),
        duration_estimated: true,
        video: None,
        audio: Some(AudioTrack {
            codec: "mp3".into(),
            sample_rate,
            channels,
        }),
    })
}

fn find_mp3_frame(data: &[u8]) -> Option<usize> {
    let mut start = 0;
    if data.starts_with(b"ID3") && data.len() >= 10 {
        let size = ((usize::from(data[6] & 0x7F)) << 21)
            | ((usize::from(data[7] & 0x7F)) << 14)
            | ((usize::from(data[8] & 0x7F)) << 7)
            | usize::from(data[9] & 0x7F);
        start = 10usize.saturating_add(size);
        if data.get(5).is_some_and(|flags| flags & 0x10 != 0) {
            start = start.saturating_add(10);
        }
    }
    let mut index = start;
    while index + 4 <= data.len() {
        if data[index] == 0xFF && (data[index + 1] & 0xE0) == 0xE0 {
            let b1 = data[index + 1];
            let b2 = data[index + 2];
            let version = (b1 >> 3) & 0x03;
            let layer = (b1 >> 1) & 0x03;
            let bitrate_index = (b2 >> 4) & 0x0F;
            let sample_index = (b2 >> 2) & 0x03;
            if version != 1
                && layer != 0
                && bitrate_index != 0
                && bitrate_index != 15
                && sample_index != 3
            {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn mp3_bitrate(version: u8, index: u8) -> u32 {
    let table: [u32; 16] = if version == 3 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ]
    } else {
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ]
    };
    table.get(usize::from(index)).copied().unwrap_or(0)
}

// ---- MKV / WebM ----------------------------------------------------------

const EBML_ID: u64 = 0x1A45_DFA3;
const EBML_DOCTYPE: u64 = 0x4282;
const EBML_SEGMENT: u64 = 0x1853_8067;
const EBML_INFO: u64 = 0x1549_A966;
const EBML_TIMESTAMP_SCALE: u64 = 0x2AD7B1;
const EBML_DURATION: u64 = 0x4489;
const EBML_TRACKS: u64 = 0x1654_AE6B;
const EBML_TRACK_ENTRY: u64 = 0xAE;
const EBML_TRACK_TYPE: u64 = 0x83;
const EBML_CODEC_ID: u64 = 0x86;
const EBML_VIDEO: u64 = 0xE0;
const EBML_PIXEL_WIDTH: u64 = 0xB0;
const EBML_PIXEL_HEIGHT: u64 = 0xBA;
const EBML_AUDIO: u64 = 0xE1;
const EBML_SAMPLING_FREQUENCY: u64 = 0xB5;
const EBML_CHANNELS: u64 = 0x9F;
const EBML_CLUSTER: u64 = 0x1F43_B675;

#[derive(Default)]
struct MkvTrack {
    kind: u64,
    codec: String,
    width: u32,
    height: u32,
    sample_rate: f64,
    channels: u64,
}

struct MkvState {
    doctype: String,
    scale: u64,
    duration: Option<f64>,
    tracks: Vec<MkvTrack>,
    stopped: bool,
}

fn read_ebml_id(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos + len > data.len() {
        return None;
    }
    let mut value = 0u64;
    for byte in &data[pos..pos + len] {
        value = (value << 8) | u64::from(*byte);
    }
    Some((value, len))
}

/// Returns `(Some(size), len)` for known sizes and `(None, len)` for the
/// all-ones "unknown size" marker used by streaming Segment elements.
fn read_ebml_size(data: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + len > data.len() {
        return None;
    }
    let mut value = u64::from(first) & ((1u64 << (8 - len)) - 1);
    for byte in &data[pos + 1..pos + len] {
        value = (value << 8) | u64::from(*byte);
    }
    let unknown = value == (1u64 << (7 * len)) - 1;
    Some((if unknown { None } else { Some(value) }, len))
}

fn mkv_uint(data: &[u8]) -> Option<u64> {
    if data.is_empty() || data.len() > 8 {
        return None;
    }
    Some(
        data.iter()
            .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte)),
    )
}

fn mkv_float(data: &[u8]) -> Option<f64> {
    match data.len() {
        4 => Some(f64::from(f32::from_be_bytes(data.try_into().ok()?))),
        8 => Some(f64::from_be_bytes(data.try_into().ok()?)),
        _ => None,
    }
}

fn mkv_string(data: &[u8]) -> String {
    let end = data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).trim().to_string()
}

fn mkv_video_codec(id: &str) -> String {
    let upper = id.to_ascii_uppercase();
    if upper.contains("AVC") || upper.contains("H264") {
        "h264".into()
    } else if upper.contains("HEVC") || upper.contains("H265") {
        "h265".into()
    } else {
        match id {
            "V_VP8" => "vp8".into(),
            "V_VP9" => "vp9".into(),
            "V_AV1" => "av1".into(),
            "V_MPEG2" => "mpeg2video".into(),
            "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" => "mpeg4".into(),
            "V_MJPEG" => "mjpeg".into(),
            other => other.to_ascii_lowercase(),
        }
    }
}

fn mkv_audio_codec(id: &str) -> String {
    let upper = id.to_ascii_uppercase();
    if upper.starts_with("A_AAC") {
        "aac".into()
    } else if upper.starts_with("A_PCM") {
        "pcm".into()
    } else {
        match id {
            "A_OPUS" => "opus".into(),
            "A_VORBIS" => "vorbis".into(),
            "A_FLAC" => "flac".into(),
            "A_AC3" => "ac3".into(),
            "A_EAC3" => "eac3".into(),
            "A_DTS" => "dts".into(),
            "A_MPEG/L3" => "mp3".into(),
            other => other.to_ascii_lowercase(),
        }
    }
}

fn parse_mkv_header(data: &[u8], mut pos: usize, end: usize, state: &mut MkvState) {
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        if id == EBML_DOCTYPE {
            state.doctype = mkv_string(&data[start..finish]);
        }
        pos = finish;
    }
}

fn parse_mkv_info(data: &[u8], mut pos: usize, end: usize, state: &mut MkvState) {
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        match id {
            EBML_TIMESTAMP_SCALE => {
                if let Some(scale) = mkv_uint(&data[start..finish]).filter(|scale| *scale > 0) {
                    state.scale = scale;
                }
            }
            EBML_DURATION => {
                if let Some(duration) = mkv_float(&data[start..finish]) {
                    state.duration = Some(duration);
                }
            }
            _ => {}
        }
        pos = finish;
    }
}

fn parse_mkv_video(data: &[u8], mut pos: usize, end: usize, track: &mut MkvTrack) {
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        match id {
            EBML_PIXEL_WIDTH => {
                if let Some(width) = mkv_uint(&data[start..finish]) {
                    track.width = width.try_into().unwrap_or(u32::MAX);
                }
            }
            EBML_PIXEL_HEIGHT => {
                if let Some(height) = mkv_uint(&data[start..finish]) {
                    track.height = height.try_into().unwrap_or(u32::MAX);
                }
            }
            _ => {}
        }
        pos = finish;
    }
}

fn parse_mkv_audio(data: &[u8], mut pos: usize, end: usize, track: &mut MkvTrack) {
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        match id {
            EBML_SAMPLING_FREQUENCY => {
                if let Some(rate) = mkv_float(&data[start..finish]) {
                    track.sample_rate = rate;
                }
            }
            EBML_CHANNELS => {
                if let Some(channels) = mkv_uint(&data[start..finish]) {
                    track.channels = channels;
                }
            }
            _ => {}
        }
        pos = finish;
    }
}

fn parse_mkv_track_entry(data: &[u8], mut pos: usize, end: usize) -> MkvTrack {
    let mut track = MkvTrack::default();
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        match id {
            EBML_TRACK_TYPE => {
                if let Some(kind) = mkv_uint(&data[start..finish]) {
                    track.kind = kind;
                }
            }
            EBML_CODEC_ID => track.codec = mkv_string(&data[start..finish]),
            EBML_VIDEO => parse_mkv_video(data, start, finish, &mut track),
            EBML_AUDIO => parse_mkv_audio(data, start, finish, &mut track),
            _ => {}
        }
        pos = finish;
    }
    track
}

fn parse_mkv_tracks(data: &[u8], mut pos: usize, end: usize, state: &mut MkvState) {
    while pos + 2 <= end {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let Some(size) = size else {
            break;
        };
        let finish = start.saturating_add(size as usize);
        if finish > end {
            break;
        }
        if id == EBML_TRACK_ENTRY {
            state
                .tracks
                .push(parse_mkv_track_entry(data, start, finish));
        }
        pos = finish;
    }
}

fn walk_mkv(data: &[u8], mut pos: usize, end: usize, state: &mut MkvState, depth: u8) {
    if depth > 8 {
        return;
    }
    while pos + 2 <= end && !state.stopped {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((size, size_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let start = pos + id_len + size_len;
        if start > end {
            break;
        }
        let child_end = match size {
            Some(size) => start.saturating_add(size as usize).min(end),
            None => end,
        };
        match id {
            EBML_ID => parse_mkv_header(data, start, child_end, state),
            EBML_SEGMENT => walk_mkv(data, start, child_end, state, depth + 1),
            EBML_INFO => parse_mkv_info(data, start, child_end, state),
            EBML_TRACKS => parse_mkv_tracks(data, start, child_end, state),
            EBML_CLUSTER => {
                state.stopped = true;
                return;
            }
            _ => {}
        }
        let Some(size) = size else {
            break;
        };
        let next = start.saturating_add(size as usize);
        if next > end || next <= pos {
            break;
        }
        pos = next;
    }
}

fn parse_matroska(head: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let mut state = MkvState {
        doctype: String::new(),
        scale: 1_000_000,
        duration: None,
        tracks: Vec::new(),
        stopped: false,
    };
    walk_mkv(head, 0, head.len(), &mut state, 0);
    let container = if state.doctype.eq_ignore_ascii_case("webm") {
        "webm"
    } else {
        "mkv"
    };
    let video = state
        .tracks
        .iter()
        .find(|track| track.kind == 1 && track.width > 0 && track.height > 0)
        .map(|track| VideoTrack {
            codec: if track.codec.is_empty() {
                "unknown".into()
            } else {
                mkv_video_codec(&track.codec)
            },
            width: track.width,
            height: track.height,
        });
    let audio = state
        .tracks
        .iter()
        .find(|track| track.kind == 2 && track.sample_rate > 0.0)
        .map(|track| AudioTrack {
            codec: if track.codec.is_empty() {
                "unknown".into()
            } else {
                mkv_audio_codec(&track.codec)
            },
            sample_rate: track.sample_rate.round().clamp(0.0, u32::MAX as f64) as u32,
            channels: track.channels.min(u64::from(u16::MAX)) as u16,
        });
    if video.is_none() && audio.is_none() {
        return Err(MediaError::Malformed(
            "MKV/WebM contains neither a video nor an audio track this parser understands".into(),
        ));
    }
    let duration_seconds = state
        .duration
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .map(|duration| duration * state.scale as f64 / 1e9);
    Ok(MediaInfo {
        kind: if video.is_some() {
            MediaKind::Video
        } else {
            MediaKind::Audio
        },
        container: Some(container.into()),
        duration_seconds,
        duration_estimated: false,
        video,
        audio,
    })
}

// ---- AVI -----------------------------------------------------------------

#[derive(Default)]
struct AviState {
    micro_per_frame: u32,
    total_frames: u32,
    width: u32,
    height: u32,
    video: Option<VideoTrack>,
    audio: Option<AudioTrack>,
}

fn avi_le_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn avi_le_i32(data: &[u8], offset: usize) -> Option<i32> {
    data.get(offset..offset + 4)
        .map(|bytes| i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn avi_le_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn avi_fourcc(data: &[u8]) -> String {
    let end = data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).trim().to_string()
}

fn avi_video_codec(handler: &str, compression: &str) -> String {
    let raw = if compression.is_empty() {
        handler
    } else {
        compression
    };
    let upper = raw.to_ascii_uppercase();
    match upper.as_str() {
        "H264" | "X264" | "AVC1" | "DAVC" => "h264".into(),
        "HEVC" | "H265" | "HVC1" => "h265".into(),
        "MJPG" => "mjpeg".into(),
        "MPG2" | "MPEG" => "mpeg2video".into(),
        "DIVX" | "DX50" | "MP4V" => "mpeg4".into(),
        "WMV3" => "wmv3".into(),
        "VP80" => "vp8".into(),
        "VP90" => "vp9".into(),
        _ => raw.to_ascii_lowercase(),
    }
}

fn avi_audio_codec(format_tag: u16) -> String {
    match format_tag {
        0x0001 | 0x0003 => "pcm".into(),
        0x0055 => "mp3".into(),
        0x00ff | 0x1600 | 0x1601 | 0x1602 => "aac".into(),
        0x2000 => "ac3".into(),
        0xf1ac => "flac".into(),
        0x704f => "opus".into(),
        other => format!("0x{other:04x}"),
    }
}

fn parse_avi_strl(data: &[u8], mut pos: usize, end: usize, state: &mut AviState) {
    let mut strh: Option<&[u8]> = None;
    let mut strf: Option<&[u8]> = None;
    while pos + 8 <= end {
        let Some(header) = data.get(pos..pos + 8) else {
            break;
        };
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let start = pos + 8;
        let finish = start.saturating_add(size).min(end);
        match &header[0..4] {
            b"strh" => strh = Some(&data[start..finish]),
            b"strf" => strf = Some(&data[start..finish]),
            _ => {}
        }
        let next = finish.saturating_add(size & 1);
        if next <= pos || next > end {
            break;
        }
        pos = next;
    }
    let (Some(strh), Some(strf)) = (strh, strf) else {
        return;
    };
    if strh.len() < 32 {
        return;
    }
    let kind = &strh[0..4];
    let handler = avi_fourcc(&strh[4..8]);
    let scale = avi_le_u32(strh, 20).unwrap_or(0);
    let rate = avi_le_u32(strh, 24).unwrap_or(0);
    let length = avi_le_u32(strh, 32).unwrap_or(0);
    match kind {
        b"vids" if state.video.is_none() => {
            let width = avi_le_i32(strf, 4).map(i32::unsigned_abs).unwrap_or(0);
            let height = avi_le_i32(strf, 8).map(i32::unsigned_abs).unwrap_or(0);
            let compression = strf.get(16..20).map(avi_fourcc).unwrap_or_default();
            let (width, height) = if width > 0 && height > 0 {
                (width, height)
            } else {
                (state.width, state.height)
            };
            if width > 0 && height > 0 {
                state.video = Some(VideoTrack {
                    codec: avi_video_codec(&handler, &compression),
                    width,
                    height,
                });
            }
            if state.total_frames == 0 && rate > 0 && length > 0 {
                state.total_frames = length;
                state.micro_per_frame = scale.saturating_mul(1_000_000) / rate;
            }
        }
        b"auds" if state.audio.is_none() => {
            let format_tag = avi_le_u16(strf, 0).unwrap_or(0);
            let channels = avi_le_u16(strf, 2).unwrap_or(0);
            let sample_rate = avi_le_u32(strf, 4).unwrap_or(0);
            if sample_rate > 0 {
                state.audio = Some(AudioTrack {
                    codec: avi_audio_codec(format_tag),
                    sample_rate,
                    channels,
                });
            }
        }
        _ => {}
    }
}

fn walk_avi(data: &[u8], mut pos: usize, end: usize, state: &mut AviState, depth: u8) {
    if depth > 4 {
        return;
    }
    while pos + 8 <= end {
        let Some(header) = data.get(pos..pos + 8) else {
            break;
        };
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let start = pos + 8;
        let finish = start.saturating_add(size).min(end);
        match &header[0..4] {
            b"LIST" if start + 4 <= finish => {
                let kind = &data[start..start + 4];
                if kind == b"strl" {
                    parse_avi_strl(data, start + 4, finish, state);
                } else {
                    walk_avi(data, start + 4, finish, state, depth + 1);
                }
            }
            b"avih" => {
                let header = &data[start..finish];
                if let Some(value) = avi_le_u32(header, 0) {
                    state.micro_per_frame = value;
                }
                if let Some(value) = avi_le_u32(header, 16) {
                    state.total_frames = value;
                }
                if let Some(value) = avi_le_u32(header, 32) {
                    state.width = value;
                }
                if let Some(value) = avi_le_u32(header, 36) {
                    state.height = value;
                }
            }
            _ => {}
        }
        let next = finish.saturating_add(size & 1);
        if next <= pos || next > end {
            break;
        }
        pos = next;
    }
}

fn parse_avi(head: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let mut state = AviState::default();
    walk_avi(head, 12, head.len(), &mut state, 0);
    if state.video.is_none() && state.audio.is_none() {
        return Err(MediaError::Malformed(
            "AVI contains neither a video nor an audio track this parser understands".into(),
        ));
    }
    let duration_seconds = if state.micro_per_frame > 0 && state.total_frames > 0 {
        Some(f64::from(state.total_frames) * f64::from(state.micro_per_frame) / 1_000_000.0)
    } else {
        None
    };
    Ok(MediaInfo {
        kind: if state.video.is_some() {
            MediaKind::Video
        } else {
            MediaKind::Audio
        },
        container: Some("avi".into()),
        duration_seconds,
        duration_estimated: false,
        video: state.video,
        audio: state.audio,
    })
}

// ---- MP4 / MOV / M4A -----------------------------------------------------

#[derive(Default)]
struct Mp4Track {
    handler: Option<[u8; 4]>,
    codec: Option<String>,
    width: u32,
    height: u32,
    sample_rate: u32,
    channels: u16,
    timescale: u32,
    duration: u64,
}

fn parse_mp4(head: &[u8], tail: &[u8]) -> std::result::Result<MediaInfo, MediaError> {
    let mut info = MediaInfo {
        kind: MediaKind::Audio,
        container: Some("mp4".into()),
        duration_seconds: None,
        duration_estimated: false,
        video: None,
        audio: None,
    };
    let mut tracks: Vec<Mp4Track> = Vec::new();
    let mut found = false;
    for data in [head, tail] {
        if let Some(start) = find_box(data, b"moov") {
            found = true;
            // `find_box` names the box; its children start after the 8-byte
            // size/type header (the fixtures and every producer use the short
            // header for `moov`).
            walk_moov(data, start + 8, data.len(), &mut info, &mut tracks);
            if info.duration_seconds.is_some() || !tracks.is_empty() {
                break;
            }
        }
    }
    if !found {
        return Err(MediaError::Unsupported(
            "MP4 has no moov box in its first or last 8 MiB".into(),
        ));
    }
    if let Some(track) = tracks.iter().find(|track| track.handler == Some(*b"vide")) {
        info.kind = MediaKind::Video;
        info.video = Some(VideoTrack {
            codec: track.codec.clone().unwrap_or_else(|| "unknown".into()),
            width: track.width,
            height: track.height,
        });
    }
    if let Some(track) = tracks.iter().find(|track| track.handler == Some(*b"soun")) {
        if info.kind != MediaKind::Video {
            info.kind = MediaKind::Audio;
        }
        info.audio = Some(AudioTrack {
            codec: track.codec.clone().unwrap_or_else(|| "unknown".into()),
            sample_rate: track.sample_rate,
            channels: track.channels,
        });
    }
    if info.duration_seconds.is_none() {
        let mut best = None;
        for track in &tracks {
            if track.timescale > 0 && track.duration > 0 {
                let seconds = track.duration as f64 / f64::from(track.timescale);
                if best.is_none_or(|current: f64| seconds > current) {
                    best = Some(seconds);
                }
            }
        }
        info.duration_seconds = best;
    }
    if info.video.is_none() && info.audio.is_none() {
        return Err(MediaError::Unsupported(
            "MP4 contains neither a video nor an audio track this parser understands".into(),
        ));
    }
    Ok(info)
}

fn walk_moov(
    data: &[u8],
    start: usize,
    end: usize,
    info: &mut MediaInfo,
    tracks: &mut Vec<Mp4Track>,
) {
    for (kind, payload, payload_end) in boxes(data, start, end) {
        match &kind {
            b"mvhd" => {
                if let Some((timescale, duration)) = parse_time_header(&data[payload..payload_end])
                {
                    if timescale > 0 && duration > 0 {
                        info.duration_seconds = Some(duration as f64 / f64::from(timescale));
                    }
                }
            }
            b"trak" => {
                let mut track = Mp4Track::default();
                walk_trak(data, payload, payload_end, &mut track);
                tracks.push(track);
            }
            _ => {}
        }
    }
}

fn walk_trak(data: &[u8], start: usize, end: usize, track: &mut Mp4Track) {
    for (kind, payload, payload_end) in boxes(data, start, end) {
        match &kind {
            b"tkhd" => {
                if let Some((width, height)) = parse_tkhd(&data[payload..payload_end]) {
                    track.width = width;
                    track.height = height;
                }
            }
            b"mdia" => walk_mdia(data, payload, payload_end, track),
            _ => {}
        }
    }
}

fn walk_mdia(data: &[u8], start: usize, end: usize, track: &mut Mp4Track) {
    for (kind, payload, payload_end) in boxes(data, start, end) {
        match &kind {
            b"mdhd" => {
                if let Some((timescale, duration)) = parse_time_header(&data[payload..payload_end])
                {
                    track.timescale = timescale;
                    track.duration = duration;
                }
            }
            b"hdlr" => {
                let payload = &data[payload..payload_end];
                if payload.len() >= 12 {
                    let mut handler = [0; 4];
                    handler.copy_from_slice(&payload[8..12]);
                    track.handler = Some(handler);
                }
            }
            b"minf" => walk_minf(data, payload, payload_end, track),
            _ => {}
        }
    }
}

fn walk_minf(data: &[u8], start: usize, end: usize, track: &mut Mp4Track) {
    for (kind, payload, payload_end) in boxes(data, start, end) {
        if &kind == b"stbl" {
            walk_stbl(data, payload, payload_end, track);
        }
    }
}

fn walk_stbl(data: &[u8], start: usize, end: usize, track: &mut Mp4Track) {
    for (kind, payload, payload_end) in boxes(data, start, end) {
        if &kind == b"stsd" {
            parse_stsd(&data[payload..payload_end], track);
        }
    }
}

fn parse_stsd(payload: &[u8], track: &mut Mp4Track) {
    if payload.len() < 8 {
        return;
    }
    let entries = be_u32(&payload[4..8]) as usize;
    let mut offset = 8;
    for _ in 0..entries {
        if offset + 8 > payload.len() {
            return;
        }
        let size = be_u32(&payload[offset..offset + 4]) as usize;
        if size < 8 || offset + size > payload.len() {
            return;
        }
        let codec = fourcc(&payload[offset + 4..offset + 8]);
        track.codec = Some(codec);
        let body = offset + 8;
        if track.handler == Some(*b"vide") && body + 28 <= offset + size {
            track.width = u32::from(be_u16(&payload[body + 24..body + 26]));
            track.height = u32::from(be_u16(&payload[body + 26..body + 28]));
        } else if track.handler == Some(*b"soun") && body + 28 <= offset + size {
            track.channels = be_u16(&payload[body + 16..body + 18]);
            let rate = be_u32(&payload[body + 24..body + 28]);
            track.sample_rate = rate >> 16;
        }
        offset += size;
    }
}

/// `mvhd` and `mdhd` share the same versioned header: a 64-bit timescale and
/// duration when version is 1, otherwise 32-bit fields at the version-0 offsets.
fn parse_time_header(payload: &[u8]) -> Option<(u32, u64)> {
    if payload.len() < 20 {
        return None;
    }
    if payload[0] == 1 && payload.len() >= 32 {
        Some((be_u32(&payload[20..24]), be_u64(&payload[24..32])))
    } else {
        Some((
            be_u32(&payload[12..16]),
            u64::from(be_u32(&payload[16..20])),
        ))
    }
}

fn parse_tkhd(payload: &[u8]) -> Option<(u32, u32)> {
    let offset = if payload.first().copied()? == 1 {
        88
    } else {
        76
    };
    if payload.len() < offset + 8 {
        return None;
    }
    let width = be_u32(&payload[offset..offset + 4]) >> 16;
    let height = be_u32(&payload[offset + 4..offset + 8]) >> 16;
    Some((width, height))
}

fn find_box(data: &[u8], wanted: &[u8; 4]) -> Option<usize> {
    let mut index = 0;
    while index + 8 <= data.len() {
        let size = be_u32(&data[index..index + 4]) as usize;
        if &data[index + 4..index + 8] == wanted {
            return Some(index);
        }
        if size < 8 {
            index += 1;
        } else {
            index = index.saturating_add(size);
        }
        if index >= data.len() {
            break;
        }
    }
    None
}

fn boxes(data: &[u8], start: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut offset = start;
    while offset + 8 <= end.min(data.len()) {
        let size32 = be_u32(&data[offset..offset + 4]) as u64;
        let mut header = 8;
        let size = if size32 == 1 {
            if offset + 16 > data.len() {
                break;
            }
            header = 16;
            be_u64(&data[offset + 8..offset + 16])
        } else if size32 == 0 {
            (end.min(data.len()) - offset) as u64
        } else {
            size32
        };
        if size < header || offset as u64 + size > data.len() as u64 {
            break;
        }
        let mut kind = [0; 4];
        kind.copy_from_slice(&data[offset + 4..offset + 8]);
        out.push((kind, offset + header as usize, offset + size as usize));
        offset += size as usize;
    }
    out
}

fn fourcc(data: &[u8]) -> String {
    let text: String = data
        .iter()
        .map(|byte| {
            if byte.is_ascii_graphic() || *byte == b' ' {
                char::from(*byte)
            } else {
                '?'
            }
        })
        .collect();
    match text.as_str() {
        "avc1" | "avc3" => "h264".into(),
        "hvc1" | "hev1" => "hevc".into(),
        "vp09" => "vp9".into(),
        "av01" => "av1".into(),
        "mp4a" => "aac".into(),
        "alac" => "alac".into(),
        "Opus" => "opus".into(),
        "fLaC" => "flac".into(),
        _ => text,
    }
}

// ---- little endian helpers ----------------------------------------------

fn le_u16(data: &[u8]) -> u16 {
    u16::from_le_bytes([data[0], data[1]])
}

fn le_u32(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

fn le_u64(data: &[u8]) -> u64 {
    u64::from_le_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ])
}

fn be_u16(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

fn be_u32(data: &[u8]) -> u32 {
    u32::from_be_bytes([data[0], data[1], data[2], data[3]])
}

fn be_u64(data: &[u8]) -> u64 {
    u64::from_be_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ])
}

// ---- optional decoders ---------------------------------------------------

#[cfg(test)]
thread_local! {
    static TEST_FFMPEG: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_ASR_CMD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_FRAME_PNG: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_test_ffmpeg<T>(program: Option<&str>, f: impl FnOnce() -> T) -> T {
    let saved = TEST_FFMPEG.with(|slot| slot.replace(program.map(str::to_string)));
    let out = f();
    TEST_FFMPEG.with(|slot| *slot.borrow_mut() = saved);
    out
}

#[cfg(test)]
pub(crate) fn with_test_frames<T>(png: Option<&[u8]>, f: impl FnOnce() -> T) -> T {
    let saved = TEST_FRAME_PNG.with(|slot| slot.replace(png.map(|bytes| bytes.to_vec())));
    let out = f();
    TEST_FRAME_PNG.with(|slot| *slot.borrow_mut() = saved);
    out
}

#[cfg(test)]
pub(crate) fn test_mp4_bytes() -> Vec<u8> {
    tests::mp4_bytes()
}

#[cfg(test)]
pub(crate) fn test_wav_bytes() -> Vec<u8> {
    tests::wav_bytes(1, 8_000, 16, 8_000)
}

#[cfg(test)]
pub(crate) fn test_mkv_bytes() -> Vec<u8> {
    tests::matroska_bytes("matroska", 2.0, 640, 360)
}

fn ffmpeg_program() -> String {
    #[cfg(test)]
    if let Some(program) = TEST_FFMPEG.with(|slot| slot.borrow().clone()) {
        return program;
    }
    std::env::var("H_AGENT_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

fn asr_template() -> std::result::Result<String, Result> {
    #[cfg(test)]
    if let Some(template) = TEST_ASR_CMD.with(|slot| slot.borrow().clone()) {
        return Ok(template);
    }
    std::env::var("H_AGENT_ASR_CMD").map_err(|_| {
        Result::error(
            CODE_MEDIA_ASR,
            "read_media: transcription needs an operator-supplied command; set H_AGENT_ASR_CMD \
             (use {input} where the audio path goes, e.g. \"whisper-cli -f {input} -otxt\")",
        )
    })
}

/// Timestamped image parts plus non-fatal extraction notes.
type ExtractedFrames = (Vec<(f64, h_agent_llm::ContentPart)>, Vec<String>);

fn extract_frames(
    path: &Path,
    duration: f64,
    count: usize,
) -> std::result::Result<(Vec<h_agent_llm::ContentPart>, Vec<String>), Result> {
    let program = ffmpeg_program();
    let (frames, notes) = extract_frames_with("read_media", &program, path, duration, count)?;
    Ok((frames.into_iter().map(|(_, part)| part).collect(), notes))
}

/// Extract evenly spaced frames and keep each frame's timestamp so a caller can
/// cite what moment an image came from.
pub(crate) fn extract_frames_at(
    tool: &str,
    path: &Path,
    duration: f64,
    count: usize,
) -> std::result::Result<ExtractedFrames, Result> {
    let program = ffmpeg_program();
    extract_frames_with(tool, &program, path, duration, count)
}

fn extract_frames_with(
    tool: &str,
    program: &str,
    path: &Path,
    duration: f64,
    count: usize,
) -> std::result::Result<ExtractedFrames, Result> {
    let mut parts = Vec::new();
    let mut notes = Vec::new();
    let mut total = 0usize;
    for index in 0..count {
        let fraction = (index as f64 + 0.5) / count as f64;
        let at = (duration * fraction).max(0.0);
        #[cfg(test)]
        if let Some(png) = TEST_FRAME_PNG.with(|slot| slot.borrow().clone()) {
            total += png.len();
            if total > MAX_FRAMES_TOTAL_BYTES {
                return Err(Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "{tool}: extracted frames exceed {MAX_FRAMES_TOTAL_BYTES} bytes; request fewer frames"
                    ),
                ));
            }
            parts.push((at, h_agent_llm::ContentPart::image("image/png", png)));
            continue;
        }
        let command = h_agent_exec::Command::new(program.to_string())
            .args(vec![
                "-v".into(),
                "error".into(),
                "-ss".into(),
                format!("{at:.3}"),
                "-i".into(),
                path.display().to_string(),
                "-frames:v".into(),
                "1".into(),
                "-f".into(),
                "image2pipe".into(),
                "-vcodec".into(),
                "png".into(),
                "-".into(),
            ])
            .timeout(std::time::Duration::from_secs(30))
            .max_output_bytes(MAX_FRAME_BYTES);
        let result = match h_agent_exec::Pipe.run(command) {
            Ok(result) => result,
            Err(error) => {
                return Err(Result::error(
                    CODE_MEDIA_DECODER,
                    format!(
                    "{tool}: cannot run ffmpeg ({program}): {}; install ffmpeg or set H_AGENT_FFMPEG",
                    error.message()
                ),
                ))
            }
        };
        if result.exit_code != 0 {
            return Err(Result::error(
                CODE_MEDIA_DECODER,
                format!(
                    "{tool}: ffmpeg could not extract a frame at {at:.2}s: {}",
                    String::from_utf8_lossy(&result.stderr).trim()
                ),
            ));
        }
        if result.truncated {
            return Err(Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{tool}: frame {index} at {at:.2}s exceeded {MAX_FRAME_BYTES} bytes; request fewer frames or a smaller clip"
                ),
            ));
        }
        if result.stdout.is_empty() {
            notes.push(format!("frame {index} at {at:.2}s was empty"));
            continue;
        }
        total += result.stdout.len();
        if total > MAX_FRAMES_TOTAL_BYTES {
            return Err(Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{tool}: extracted frames exceed {MAX_FRAMES_TOTAL_BYTES} bytes; request fewer frames"
                ),
            ));
        }
        parts.push((
            at,
            h_agent_llm::ContentPart::image("image/png", result.stdout),
        ));
    }
    if parts.is_empty() {
        return Err(Result::error(
            CODE_MEDIA_DECODER,
            format!("{tool}: ffmpeg returned no frames; the file may use a codec this build cannot decode"),
        ));
    }
    Ok((parts, notes))
}

fn transcribe(path: &Path, display: &str) -> std::result::Result<String, Result> {
    let template = asr_template()?;
    transcribe_with(&template, path, display)
}

fn transcribe_with(
    template: &str,
    path: &Path,
    display: &str,
) -> std::result::Result<String, Result> {
    let mut words = template.split_whitespace();
    let Some(program) = words.next() else {
        return Err(Result::error(
            CODE_MEDIA_ASR,
            "read_media: H_AGENT_ASR_CMD is empty",
        ));
    };
    let input = path.display().to_string();
    let args: Vec<String> = words.map(|word| word.replace("{input}", &input)).collect();
    if !template.contains("{input}") {
        return Err(Result::error(
            CODE_MEDIA_ASR,
            "read_media: H_AGENT_ASR_CMD must contain {input} so the audio path is passed explicitly",
        ));
    }
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(std::time::Duration::from_secs(300))
        .max_output_bytes(4 << 20);
    let result = h_agent_exec::Pipe.run(command).map_err(|error| {
        Result::error(
            CODE_MEDIA_ASR,
            format!(
                "read_media: cannot run H_AGENT_ASR_CMD: {}",
                error.message()
            ),
        )
    })?;
    if result.exit_code != 0 {
        return Err(Result::error(
            CODE_MEDIA_ASR,
            format!(
                "read_media: ASR command failed on {display:?} with exit {}: {}",
                result.exit_code,
                String::from_utf8_lossy(&result.stderr).trim()
            ),
        ));
    }
    let text = String::from_utf8_lossy(&result.stdout).trim().to_string();
    if text.is_empty() {
        return Err(Result::error(
            CODE_MEDIA_ASR,
            "read_media: ASR command returned no text",
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_exec::Runner;
    use h_agent_llm::ContentPart;
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct QueuedReplies {
        replies: Mutex<VecDeque<Vec<u8>>>,
    }

    impl Runner for QueuedReplies {
        fn run(
            &self,
            command: h_agent_exec::Command,
        ) -> h_agent_core::Result<h_agent_exec::Result> {
            let joined = command.args.join(" ");
            let start = joined.find("__H_FS_").expect("script carries a marker");
            let rest = &joined[start..];
            let from = "__H_FS_".len();
            let end = from + rest[from..].find("__").expect("marker has a closing fence") + 2;
            let marker = &rest[..end];
            let body = self
                .replies
                .lock()
                .expect("queue")
                .pop_front()
                .expect("a queued remote reply");
            let mut stdout = marker.as_bytes().to_vec();
            stdout.push(b'\n');
            stdout.extend_from_slice(&body);
            Ok(h_agent_exec::Result {
                stdout,
                stderr: Vec::new(),
                exit_code: 0,
                duration: Duration::ZERO,
                truncated: false,
                cancelled: false,
            })
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join("agent-media-tests").join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create scratch");
        root
    }

    fn run(root: &Path, relative: &str) -> Result {
        run_args(root, json!({"path": relative}))
    }

    fn run_args(root: &Path, args: serde_json::Value) -> Result {
        let call = Call::new("media-test", "read_media", args, root.display().to_string());
        ReadMediaTool.call(call)
    }

    #[test]
    fn a_remote_media_file_is_parsed_and_attached_from_the_same_edges() {
        let wav = wav_bytes(1, 8_000, 8, 80);
        let size = wav.len();
        let mut edges = format!("{size} {size}\n").into_bytes();
        edges.extend_from_slice(&wav);
        edges.extend_from_slice(&wav);
        let mut attach = format!("{size}\n").into_bytes();
        attach.extend_from_slice(&wav);
        let runner = Arc::new(QueuedReplies {
            replies: Mutex::new(VecDeque::from(vec![
                format!("file\t{size}\n").into_bytes(),
                edges,
                attach,
            ])),
        });
        let shell = crate::remote::RemoteShell::new("host", "/srv/repo").expect("shell");
        let tool = RemoteReadMediaTool::new(RemoteFs::new(shell).with_runner(runner));
        let result = tool.call(Call::new(
            "remote-media",
            "read_media",
            json!({"path":"media/tone.wav","attach":"audio"}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            result.meta.get("remoteWorkspace"),
            Some(&json!("/srv/repo"))
        );
        assert_eq!(result.meta.get("attached"), Some(&json!("audio")));
        assert_eq!(result.parts.len(), 1);
        match &result.parts[0] {
            ContentPart::Audio { media_type, data } => {
                assert_eq!(media_type, "audio/wav");
                assert_eq!(data.as_slice(), wav.as_slice());
            }
            other => panic!("expected an audio part, got {other:?}"),
        }
    }

    #[test]
    fn remote_frames_and_transcript_are_refused_before_any_io() {
        let shell = crate::remote::RemoteShell::new("host", "/srv/repo").expect("shell");
        let tool = RemoteReadMediaTool::new(RemoteFs::new(shell));
        let frames = tool.call(Call::new(
            "remote-frames",
            "read_media",
            json!({"path":"media/clip.mp4","frames":2}),
            ".",
        ));
        assert_eq!(frames.code, CODE_MEDIA_DECODER);
        let transcript = tool.call(Call::new(
            "remote-transcript",
            "read_media",
            json!({"path":"media/clip.mp4","transcript":true}),
            ".",
        ));
        assert_eq!(transcript.code, CODE_MEDIA_ASR);
    }

    #[test]
    fn a_wav_reports_duration_and_format() {
        let root = scratch("wav");
        let path = root.join("tone.wav");
        let data = wav_bytes(1, 44_100, 16, 44_100);
        fs::write(&path, &data).expect("write wav");
        let result = run(&root, "tone.wav");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("wav"));
        assert!(result.output.contains("44.1 kHz") || result.output.contains("44100 Hz"));
        assert!(result.output.contains("1 ch"));
        assert_eq!(
            result.meta.get("kind").and_then(|v| v.as_str()),
            Some("audio")
        );
    }

    #[test]
    fn a_flac_streaminfo_is_read() {
        let root = scratch("flac");
        let path = root.join("tone.flac");
        fs::write(&path, flac_bytes(48_000, 2, 48_000)).expect("write flac");
        let result = run(&root, "tone.flac");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("flac"));
        assert!(result.output.contains("2 ch"));
        assert!(result.output.contains("48000 Hz"));
    }

    #[test]
    fn an_mp3_frame_is_read_and_duration_estimated() {
        let root = scratch("mp3");
        let path = root.join("tone.mp3");
        let mut data = vec![0xFF, 0xFB, 0x90, 0x64];
        data.extend(vec![0; 40_000]);
        fs::write(&path, &data).expect("write mp3");
        let result = run(&root, "tone.mp3");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("mp3"));
        assert!(result.output.contains("44100 Hz"));
    }

    #[test]
    fn an_mp4_moov_is_read() {
        let root = scratch("mp4");
        let path = root.join("clip.mp4");
        fs::write(&path, mp4_bytes()).expect("write mp4");
        let result = run(&root, "clip.mp4");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("1.50 s"), "{}", result.output);
        assert!(result.output.contains("320x240"));
        assert!(result.output.contains("h264"));
        assert!(result.output.contains("aac"));
    }

    #[test]
    fn matroska_webm_and_avi_headers_are_read() {
        let root = scratch("mkv-avi");
        fs::write(
            root.join("clip.mkv"),
            matroska_bytes("matroska", 2.5, 640, 360),
        )
        .expect("write mkv");
        let result = run(&root, "clip.mkv");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("mkv"), "{}", result.output);
        assert!(result.output.contains("2.50 s"), "{}", result.output);
        assert!(result.output.contains("640x360"), "{}", result.output);
        assert!(result.output.contains("vp9"), "{}", result.output);
        assert!(result.output.contains("opus"), "{}", result.output);
        assert!(result.output.contains("48000 Hz 2 ch"), "{}", result.output);

        fs::write(
            root.join("clip.webm"),
            matroska_bytes("webm", 1.25, 1280, 720),
        )
        .expect("write webm");
        let result = run(&root, "clip.webm");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("webm"), "{}", result.output);
        assert!(result.output.contains("1.25 s"), "{}", result.output);
        assert!(result.output.contains("1280x720"), "{}", result.output);

        fs::write(root.join("clip.avi"), avi_bytes()).expect("write avi");
        let result = run(&root, "clip.avi");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("avi"), "{}", result.output);
        assert!(result.output.contains("2.00 s"), "{}", result.output);
        assert!(result.output.contains("640x360"), "{}", result.output);
        assert!(result.output.contains("h264"), "{}", result.output);
        assert!(result.output.contains("mp3"), "{}", result.output);
        assert!(result.output.contains("44100 Hz 2 ch"), "{}", result.output);
    }

    #[test]
    fn a_truncated_or_trackless_matroska_is_malformed_not_accepted() {
        let headless = ebml_elem(
            &[0x1A, 0x45, 0xDF, 0xA3],
            ebml_elem(&[0x42, 0x82], b"webm".to_vec()),
        );
        assert!(parse_matroska(&headless).is_err());
        assert!(parse_avi(b"RIFF\x00\x00\x00\x00AVI ").is_err());
    }

    #[test]
    fn an_unknown_binary_is_refused_by_name() {
        let root = scratch("binary");
        let path = root.join("blob.bin");
        fs::write(&path, b"not a media container").expect("write blob");
        let result = run(&root, "blob.bin");
        assert!(result.is_error);
        assert_eq!(result.code, CODE_MEDIA_UNSUPPORTED);
    }

    /// Run manually on a machine with Windows' own media assets. The synthetic
    /// fixtures prove the field offsets; this proves the parser meets files it
    /// did not write.
    #[test]
    #[ignore = "reads C:\\Windows\\Media fixtures; run with --ignored"]
    fn real_system_wav_and_mp3_read_cleanly() {
        for (workspace, path, needle) in [
            ("C:\\Windows", "C:\\Windows\\Media\\Alarm01.wav", "wav"),
            (
                "C:\\Windows",
                "C:\\Windows\\ImmersiveControlPanel\\SystemSettings\\Assets\\Aria.mp3",
                "mp3",
            ),
        ] {
            let mut call = Call::new("media-real", "read_media", json!({"path": path}), workspace);
            call.approved_escalation = true;
            let result = ReadMediaTool.call(call);
            assert!(!result.is_error, "{path}: {}", result.output);
            assert!(result.output.contains(needle), "{path}: {}", result.output);
        }
    }

    /// Run manually against a producer the parser did not write. `H_AGENT_MEDIA_MP4`
    /// names the file; without it the test is a no-op-by-ignore.
    #[test]
    #[ignore = "reads a real MP4 named by H_AGENT_MEDIA_MP4; run with --ignored"]
    fn a_real_mp4_reports_its_tracks() {
        let Ok(path) = std::env::var("H_AGENT_MEDIA_MP4") else {
            return;
        };
        let workspace = Path::new(&path)
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_else(|| ".".into());
        let mut call = Call::new(
            "media-real-mp4",
            "read_media",
            json!({"path": path}),
            workspace,
        );
        call.approved_escalation = true;
        let result = ReadMediaTool.call(call);
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("mp4"), "{}", result.output);
        assert!(result.output.contains("video"), "{}", result.output);
        assert!(result.output.contains("x"), "{}", result.output);
    }

    #[test]
    fn attach_returns_the_whole_wav_as_an_audio_part() {
        let root = scratch("attach-audio");
        let wav = wav_bytes(1, 8_000, 16, 8_000);
        fs::write(root.join("tone.wav"), &wav).expect("write wav");
        let result = run_args(&root, json!({"path": "tone.wav", "attach": "auto"}));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("attached"), Some(&json!("audio")));
        assert_eq!(
            result.meta.get("attachMediaType"),
            Some(&json!("audio/wav"))
        );
        match &result.parts[0] {
            ContentPart::Audio { media_type, data } => {
                assert_eq!(media_type, "audio/wav");
                assert_eq!(data, &wav);
            }
            other => panic!("expected an audio part, got {other:?}"),
        }
    }

    #[test]
    fn attach_returns_an_mp4_as_a_video_part_and_refuses_a_fake_audio_attach() {
        let root = scratch("attach-video");
        fs::write(root.join("clip.mp4"), mp4_bytes()).expect("write mp4");
        let result = run_args(&root, json!({"path": "clip.mp4", "attach": "video"}));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            result.meta.get("attachMediaType"),
            Some(&json!("video/mp4"))
        );
        match &result.parts[0] {
            ContentPart::Video { media_type, .. } => assert_eq!(media_type, "video/mp4"),
            other => panic!("expected a video part, got {other:?}"),
        }

        let refused = run_args(&root, json!({"path": "clip.mp4", "attach": "audio"}));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, ERR_BAD_ARGS);
    }

    #[test]
    fn attach_is_bounded() {
        let root = scratch("attach-bound");
        let mut wav = wav_bytes(1, 8_000, 16, 8_000);
        wav.resize(MAX_ATTACH_BYTES + 1, 0);
        fs::write(root.join("big.wav"), &wav).expect("write wav");
        let result = run_args(&root, json!({"path": "big.wav", "attach": "auto"}));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, ERR_BAD_ARGS);
    }

    #[test]
    fn a_truncated_mp4_is_refused_not_a_panic() {
        let root = scratch("mp4-truncated");
        let full = mp4_bytes();
        fs::write(root.join("cut.mp4"), &full[..full.len() / 3]).expect("write mp4");
        let result = run(&root, "cut.mp4");
        assert!(result.is_error, "{}", result.output);
        assert!(
            result.code == CODE_MEDIA_MALFORMED || result.code == CODE_MEDIA_UNSUPPORTED,
            "{}",
            result.code
        );
    }

    struct EngineOverrides {
        ffmpeg: Option<String>,
        asr: Option<String>,
    }

    impl EngineOverrides {
        fn set(ffmpeg: Option<&str>, asr: Option<&str>) -> Self {
            Self {
                ffmpeg: TEST_FFMPEG.with(|slot| slot.replace(ffmpeg.map(str::to_string))),
                asr: TEST_ASR_CMD.with(|slot| slot.replace(asr.map(str::to_string))),
            }
        }
    }

    impl Drop for EngineOverrides {
        fn drop(&mut self) {
            TEST_FFMPEG.with(|slot| *slot.borrow_mut() = self.ffmpeg.take());
            TEST_ASR_CMD.with(|slot| *slot.borrow_mut() = self.asr.take());
        }
    }

    #[test]
    fn a_missing_frame_engine_is_named_not_silently_omitted() {
        let root = scratch("frames-missing");
        fs::write(root.join("clip.mp4"), mp4_bytes()).expect("write mp4");
        let _engines = EngineOverrides::set(Some("agent-no-such-ffmpeg"), None);
        let result = run_args(&root, json!({"path": "clip.mp4", "frames": 1}));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_MEDIA_DECODER);
        assert!(result.output.contains("ffmpeg"), "{}", result.output);
    }

    #[test]
    fn a_missing_asr_engine_is_named_not_faked() {
        let root = scratch("asr-missing");
        fs::write(root.join("tone.wav"), wav_bytes(1, 8_000, 16, 8_000)).expect("write wav");
        let _engines = EngineOverrides::set(None, Some("agent-no-such-asr {input}"));
        let result = run_args(&root, json!({"path": "tone.wav", "transcript": true}));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_MEDIA_ASR);
        assert!(result.output.contains("ASR"), "{}", result.output);
    }

    /// The framework around the optional engines, against a stub that speaks
    /// their command line: every frame becomes an image part, and the ASR
    /// stdout becomes the transcript. This does not prove a decode or a
    /// transcription — only that an installed engine's output reaches the
    /// caller instead of being dropped on a code path no test ever entered.
    #[test]
    #[ignore = "needs H_AGENT_STUB_MEDIA_ENGINE; run with --ignored"]
    fn the_configured_engines_output_reaches_the_result() {
        let Ok(engine) = std::env::var("H_AGENT_STUB_MEDIA_ENGINE") else {
            return;
        };
        let root = scratch("engines-stub");
        fs::write(root.join("clip.mp4"), mp4_bytes()).expect("write mp4");
        fs::write(root.join("tone.wav"), wav_bytes(1, 8_000, 16, 8_000)).expect("write wav");
        let asr = format!("{engine} --asr {{input}}");
        let _engines = EngineOverrides::set(Some(&engine), Some(&asr));

        let frames = run_args(&root, json!({"path": "clip.mp4", "frames": 2}));
        let transcript = run_args(&root, json!({"path": "tone.wav", "transcript": true}));

        assert!(!frames.is_error, "{}", frames.output);
        assert_eq!(frames.parts.len(), 2, "{}", frames.output);
        assert!(frames.parts.iter().all(|part| matches!(
            part,
            ContentPart::Image { media_type, data } if media_type == "image/png" && data.starts_with(b"\x89PNG")
        )));
        assert_eq!(frames.meta.get("frames"), Some(&json!(2)));

        assert!(!transcript.is_error, "{}", transcript.output);
        assert!(
            transcript.output.contains("stub transcript"),
            "{}",
            transcript.output
        );
        assert_eq!(
            transcript.meta.get("transcriptChars"),
            Some(&json!("stub transcript".len()))
        );
    }

    pub(super) fn wav_bytes(channels: u16, sample_rate: u32, bits: u16, frames: u32) -> Vec<u8> {
        let data_size = frames * u32::from(channels) * u32::from(bits / 8);
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits / 8);
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36u32 + data_size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(sample_rate.to_le_bytes());
        out.extend(byte_rate.to_le_bytes());
        out.extend((channels * bits / 8).to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend(data_size.to_le_bytes());
        out.resize(out.len() + data_size as usize, 0);
        out
    }

    fn flac_bytes(sample_rate: u32, channels: u16, frames: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(b"fLaC");
        out.push(0x80); // last block, STREAMINFO
        out.extend([0, 0, 34]);
        let mut block = vec![0u8; 34];
        block[0..2].copy_from_slice(&4096u16.to_be_bytes());
        block[2..4].copy_from_slice(&4096u16.to_be_bytes());
        let packed = (u64::from(sample_rate) << 44)
            | (u64::from(channels - 1) << 41)
            | (15u64 << 36)
            | u64::from(frames);
        block[10..18].copy_from_slice(&packed.to_be_bytes());
        out.extend(block);
        out
    }

    pub(super) fn mp4_bytes() -> Vec<u8> {
        // Minimal ftyp + moov/mvhd/trak(video)/trak(audio). The sizes and
        // offsets are deliberately hand-built so this test does not share a
        // bug with a generic box writer.
        fn boxed(kind: &[u8; 4], body: Vec<u8>) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend(((body.len() + 8) as u32).to_be_bytes());
            out.extend(kind);
            out.extend(body);
            out
        }
        let mut ftyp = Vec::new();
        ftyp.extend(b"isom");
        ftyp.extend([0, 0, 0, 0]);
        ftyp.extend(b"isom");
        let mut mvhd = vec![0u8; 100];
        mvhd[0] = 0;
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&1500u32.to_be_bytes());
        let mut tkhd = vec![0u8; 84];
        tkhd[76..80].copy_from_slice(&(320u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(240u32 << 16).to_be_bytes());
        let mut hdlr_video = vec![0u8; 24];
        hdlr_video[8..12].copy_from_slice(b"vide");
        let mut stsd_video = vec![0u8; 8 + 16 + 70];
        stsd_video[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd_video[8..12].copy_from_slice(&70u32.to_be_bytes());
        stsd_video[12..16].copy_from_slice(b"avc1");
        stsd_video[8 + 8 + 24..8 + 8 + 26].copy_from_slice(&320u16.to_be_bytes());
        stsd_video[8 + 8 + 26..8 + 8 + 28].copy_from_slice(&240u16.to_be_bytes());
        let mut hdlr_audio = vec![0u8; 24];
        hdlr_audio[8..12].copy_from_slice(b"soun");
        let mut stsd_audio = vec![0u8; 8 + 16 + 70];
        stsd_audio[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd_audio[8..12].copy_from_slice(&70u32.to_be_bytes());
        stsd_audio[12..16].copy_from_slice(b"mp4a");
        stsd_audio[8 + 8 + 16..8 + 8 + 18].copy_from_slice(&2u16.to_be_bytes());
        stsd_audio[8 + 8 + 24..8 + 8 + 28].copy_from_slice(&(48_000u32 << 16).to_be_bytes());
        let video = boxed(b"trak", {
            let mut body = Vec::new();
            body.extend(boxed(b"tkhd", tkhd));
            body.extend(boxed(b"mdia", {
                let mut mdia = Vec::new();
                let mut mdhd = vec![0u8; 24];
                mdhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
                mdhd[16..20].copy_from_slice(&1500u32.to_be_bytes());
                mdia.extend(boxed(b"mdhd", mdhd));
                mdia.extend(boxed(b"hdlr", hdlr_video));
                mdia.extend(boxed(b"minf", boxed(b"stbl", boxed(b"stsd", stsd_video))));
                mdia
            }));
            body
        });
        let audio = boxed(b"trak", {
            let mut body = Vec::new();
            let mut tkhd = vec![0u8; 84];
            tkhd[76..80].copy_from_slice(&(48_000u32 << 16).to_be_bytes());
            tkhd[80..84].copy_from_slice(&(2u32 << 16).to_be_bytes());
            body.extend(boxed(b"tkhd", tkhd));
            body.extend(boxed(b"mdia", {
                let mut mdia = Vec::new();
                let mut mdhd = vec![0u8; 24];
                mdhd[12..16].copy_from_slice(&48_000u32.to_be_bytes());
                mdhd[16..20].copy_from_slice(&72_000u32.to_be_bytes());
                mdia.extend(boxed(b"mdhd", mdhd));
                mdia.extend(boxed(b"hdlr", hdlr_audio));
                mdia.extend(boxed(b"minf", boxed(b"stbl", boxed(b"stsd", stsd_audio))));
                mdia
            }));
            body
        });
        let moov = boxed(b"moov", {
            let mut body = Vec::new();
            body.extend(boxed(b"mvhd", mvhd));
            body.extend(video);
            body.extend(audio);
            body
        });
        let mut out = Vec::new();
        out.extend(boxed(b"ftyp", ftyp));
        out.extend(moov);
        out
    }

    fn ebml_elem(id: &[u8], body: Vec<u8>) -> Vec<u8> {
        assert!(body.len() < (1 << 28));
        let len = body.len();
        let mut out = id.to_vec();
        out.push(0x10 | ((len >> 24) as u8 & 0x0F));
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
        out.extend(body);
        out
    }

    fn ebml_uint_body(value: u64) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }

    fn ebml_f64_body(value: f64) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }

    pub(super) fn matroska_bytes(
        doctype: &str,
        duration_seconds: f64,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let header = ebml_elem(
            &[0x1A, 0x45, 0xDF, 0xA3],
            ebml_elem(&[0x42, 0x82], doctype.as_bytes().to_vec()),
        );
        let info = ebml_elem(
            &[0x15, 0x49, 0xA9, 0x66],
            [
                ebml_elem(&[0x2A, 0xD7, 0xB1], ebml_uint_body(1_000_000)),
                // Duration is expressed in TimestampScale ticks (1 ms each).
                ebml_elem(&[0x44, 0x89], ebml_f64_body(duration_seconds * 1000.0)),
            ]
            .concat(),
        );
        let video_entry = ebml_elem(
            &[0xAE],
            [
                ebml_elem(&[0x83], ebml_uint_body(1)),
                ebml_elem(&[0x86], b"V_VP9".to_vec()),
                ebml_elem(
                    &[0xE0],
                    [
                        ebml_elem(&[0xB0], ebml_uint_body(u64::from(width))),
                        ebml_elem(&[0xBA], ebml_uint_body(u64::from(height))),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let audio_entry = ebml_elem(
            &[0xAE],
            [
                ebml_elem(&[0x83], ebml_uint_body(2)),
                ebml_elem(&[0x86], b"A_OPUS".to_vec()),
                ebml_elem(
                    &[0xE1],
                    [
                        ebml_elem(&[0xB5], ebml_f64_body(48_000.0)),
                        ebml_elem(&[0x9F], ebml_uint_body(2)),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let tracks = ebml_elem(
            &[0x16, 0x54, 0xAE, 0x6B],
            [video_entry, audio_entry].concat(),
        );
        let segment = ebml_elem(&[0x18, 0x53, 0x80, 0x67], [info, tracks].concat());
        [header, segment].concat()
    }

    pub(super) fn avi_bytes() -> Vec<u8> {
        fn chunk(id: &[u8; 4], body: Vec<u8>) -> Vec<u8> {
            let mut out = Vec::new();
            let pad = body.len() % 2 == 1;
            out.extend_from_slice(id);
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
            if pad {
                out.push(0);
            }
            out
        }
        fn list(kind: &[u8; 4], children: Vec<u8>) -> Vec<u8> {
            let mut body = kind.to_vec();
            body.extend(children);
            chunk(b"LIST", body)
        }
        let mut avih = vec![0u8; 56];
        avih[0..4].copy_from_slice(&40_000u32.to_le_bytes());
        avih[16..20].copy_from_slice(&50u32.to_le_bytes());
        avih[32..36].copy_from_slice(&640u32.to_le_bytes());
        avih[36..40].copy_from_slice(&360u32.to_le_bytes());
        let mut video_strh = vec![0u8; 56];
        video_strh[0..4].copy_from_slice(b"vids");
        video_strh[4..8].copy_from_slice(b"H264");
        video_strh[20..24].copy_from_slice(&1u32.to_le_bytes());
        video_strh[24..28].copy_from_slice(&25u32.to_le_bytes());
        video_strh[32..36].copy_from_slice(&50u32.to_le_bytes());
        let mut video_strf = vec![0u8; 40];
        video_strf[0..4].copy_from_slice(&40u32.to_le_bytes());
        video_strf[4..8].copy_from_slice(&640i32.to_le_bytes());
        video_strf[8..12].copy_from_slice(&360i32.to_le_bytes());
        video_strf[14..16].copy_from_slice(&24u16.to_le_bytes());
        video_strf[16..20].copy_from_slice(b"H264");
        let video_strl = list(
            b"strl",
            [chunk(b"strh", video_strh), chunk(b"strf", video_strf)].concat(),
        );
        let mut audio_strh = vec![0u8; 56];
        audio_strh[0..4].copy_from_slice(b"auds");
        audio_strh[20..24].copy_from_slice(&1u32.to_le_bytes());
        audio_strh[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        audio_strh[32..36].copy_from_slice(&44_100u32.to_le_bytes());
        let mut audio_strf = vec![0u8; 18];
        audio_strf[0..2].copy_from_slice(&0x0055u16.to_le_bytes());
        audio_strf[2..4].copy_from_slice(&2u16.to_le_bytes());
        audio_strf[4..8].copy_from_slice(&44_100u32.to_le_bytes());
        audio_strf[8..12].copy_from_slice(&16_000u32.to_le_bytes());
        audio_strf[12..14].copy_from_slice(&1u16.to_le_bytes());
        let audio_strl = list(
            b"strl",
            [chunk(b"strh", audio_strh), chunk(b"strf", audio_strf)].concat(),
        );
        let hdrl = list(
            b"hdrl",
            [chunk(b"avih", avih), [video_strl, audio_strl].concat()].concat(),
        );
        let mut body = b"AVI ".to_vec();
        body.extend(hdrl);
        let mut out = b"RIFF".to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }
}
