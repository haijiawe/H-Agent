//! Turning attachment metadata in the log back into bytes for the model.
//!
//! The log records what a message carried, never the bytes themselves
//! (`docs/contracts/events-v1.md` §4.0.1): bodies live in `<dataDir>/blobs/`.
//! This module is the seam between those two facts — it reads the blob store for
//! the messages the projection just rebuilt and hands the agent loop the parts it
//! can actually send.
//!
//! Two rules matter here:
//!
//! 1. A body that cannot be read is skipped, not fatal. The turn still runs on
//!    the text; refusing to send anything because one screenshot was collected by
//!    `haijiawe doctor --prune-profiles` would be worse than sending less.
//! 2. Images, audio and video become parts. A `diff` or `file` attachment is a
//!    reference the model may fetch with a tool; inlining its bytes would be a
//!    second, silent way to spend the context window.
//!
//! The three inline families are deliberately separate from `file`: an uploaded
//! body has a blob id, while a `file` attachment names a workspace path. A
//! `diff` is text the model can read as text, so it is not inlined either.

use std::path::{Path, PathBuf};

use haijiawe_llm::ContentPart;
use haijiawe_protocol::attachment_kind;
use haijiawe_session::projection::{Message, MESSAGE_TOOL};
use haijiawe_tool::builtin::remote_fs::RemoteFs;

/// A hook suitable for `haijiawe_agent::Options::attachments`.
///
/// `data_dir` is where the server wrote the blobs, so the CLI must resolve it the
/// same way the server did: `<dataDir>/blobs`, no per-session nesting.
/// `workspace` is what a `read_image` path is relative to; passing `None` means
/// tool-returned images are not re-sent, only uploaded attachments are.
pub fn parts_hook(
    data_dir: &Path,
    workspace: Option<PathBuf>,
) -> impl Fn(&Message) -> Vec<ContentPart> + Send + Sync {
    let blobs = haijiawe_session::Blobs::new(data_dir.join(BLOBS_DIR));
    move |message: &Message| {
        let mut parts = parts_from(&blobs, message);
        if let Some(root) = &workspace {
            if let Some(part) = tool_image(root, message) {
                parts.push(part);
            }
        }
        parts
    }
}

/// The `--ssh-fs` counterpart: uploaded attachments still come from the local
/// blob store, but a `read_image` result is re-read from the SSH workspace by
/// the same relative path it recorded.
pub fn remote_parts_hook(
    data_dir: &Path,
    remote: RemoteFs,
) -> impl Fn(&Message) -> Vec<ContentPart> + Send + Sync {
    let blobs = haijiawe_session::Blobs::new(data_dir.join(BLOBS_DIR));
    move |message: &Message| {
        let mut parts = parts_from(&blobs, message);
        if let Some(part) = remote_tool_image(&remote, message) {
            parts.push(part);
        }
        parts
    }
}

/// The type `haijiawe_agent::Options::attachments` accepts.
pub type PartsHook = std::sync::Arc<dyn Fn(&Message) -> Vec<ContentPart> + Send + Sync>;

/// Pick the local or remote re-reader without making every caller spell out
/// two opaque closure types. Uploaded attachments remain local in either case;
/// only the `read_image` path changes.
pub fn parts_hook_with_remote(
    data_dir: &Path,
    workspace: Option<PathBuf>,
    remote: Option<RemoteFs>,
) -> PartsHook {
    match remote {
        Some(remote) => std::sync::Arc::new(remote_parts_hook(data_dir, remote)),
        None => std::sync::Arc::new(parts_hook(data_dir, workspace)),
    }
}

/// The directory the server uses for bodies, spelled once.
pub const BLOBS_DIR: &str = "blobs";

/// The meta key `read_image` records so a later turn can find its file again.
pub const IMAGE_PATH_META: &str = "imagePath";
/// Written by `read_image` only when the host approved a path outside the
/// workspace. It is not a model argument; the history hook refuses an absolute
/// path unless this result says the approval happened.
pub const IMAGE_OUTSIDE_META: &str = "outsideWorkspace";

/// Re-read the file a tool pointed at.
///
/// A tool message carries text plus `meta.imagePath` (a workspace-relative
/// path). The bytes were never in the log, so this reads them from disk again —
/// which is the whole reason the path is recorded rather than the body.
fn tool_image(workspace: &Path, message: &Message) -> Option<ContentPart> {
    if message.kind != MESSAGE_TOOL {
        return None;
    }
    let meta = message.meta.as_ref()?;
    let relative = meta.get(IMAGE_PATH_META)?.as_str()?.trim();
    if relative.is_empty() {
        return None;
    }
    // Resolve through the shared helper so a `..` in the log cannot walk out of
    // the workspace, and re-sniff: the file may have been replaced by text
    // since the tool read it, and a wrong media type fails the request rather
    // than degrading.
    let outside = meta
        .get(IMAGE_OUTSIDE_META)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let absolute = if outside {
        let path = PathBuf::from(relative);
        if !path.is_absolute() {
            return None;
        }
        path
    } else {
        haijiawe_tool::resolve(workspace, relative).ok()?
    };
    if std::fs::metadata(&absolute).ok()?.len() > haijiawe_tool::MAX_IMAGE_BYTES {
        return None;
    }
    let data = std::fs::read(&absolute).ok()?;
    let sniffed = sniff_image(&data)?;
    Some(ContentPart::image(sniffed, data))
}

/// Re-read a `read_image` result from the SSH workspace.
///
/// Remote mode never records an absolute local path: the result carries a
/// workspace-relative path plus the host/workspace as diagnostics. A file that
/// vanished or is no longer an image is skipped, exactly like the local hook.
fn remote_tool_image(remote: &RemoteFs, message: &Message) -> Option<ContentPart> {
    if message.kind != MESSAGE_TOOL {
        return None;
    }
    let meta = message.meta.as_ref()?;
    // A local non-escalated `read_image` also records a relative `imagePath`.
    // `remoteTarget` is the marker that the bytes came from the SSH workspace,
    // so a history recorded before `--ssh-fs` is not silently redirected there.
    let target = meta.get("remoteTarget")?.as_str()?.trim();
    if target.is_empty() {
        return None;
    }
    if meta
        .get(IMAGE_OUTSIDE_META)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let relative = meta.get(IMAGE_PATH_META)?.as_str()?.trim();
    if relative.is_empty() {
        return None;
    }
    let (data, size, truncated) = remote
        .read_capped(relative, haijiawe_tool::MAX_IMAGE_BYTES as usize)
        .ok()?;
    if truncated || size > haijiawe_tool::MAX_IMAGE_BYTES {
        return None;
    }
    let sniffed = sniff_image(&data)?;
    Some(ContentPart::image(sniffed, data))
}

fn sniff_image(data: &[u8]) -> Option<&'static str> {
    Some(match data {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineKind {
    Image,
    Audio,
    Video,
}

/// Does this attachment carry a body the model can be shown?
///
/// The wire kind decides for uploaded bodies. The old fallback for `image/*`
/// stays because older clients sent `kind:"attachment"` with an image media
/// type; audio and video did not exist then, so they require an explicit kind
/// rather than being inferred from a `file` reference that has no body.
fn inline_kind(kind: &str, media_type: &str) -> Option<InlineKind> {
    match kind {
        attachment_kind::IMAGE => Some(InlineKind::Image),
        attachment_kind::AUDIO => Some(InlineKind::Audio),
        attachment_kind::VIDEO => Some(InlineKind::Video),
        _ if media_type.starts_with("image/") => Some(InlineKind::Image),
        _ => None,
    }
}

fn media_type_from_name(name: &str) -> Option<&'static str> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn default_media_type(kind: InlineKind, name: &str) -> &'static str {
    match kind {
        InlineKind::Image => "image/png",
        InlineKind::Audio => media_type_from_name(name)
            .filter(|media_type| media_type.starts_with("audio/"))
            .unwrap_or("application/octet-stream"),
        InlineKind::Video => media_type_from_name(name)
            .filter(|media_type| media_type.starts_with("video/"))
            .unwrap_or("application/octet-stream"),
    }
}

fn parts_from(blobs: &haijiawe_session::Blobs, message: &Message) -> Vec<ContentPart> {
    message
        .attachments
        .iter()
        .filter_map(|attachment| {
            let kind = inline_kind(&attachment.kind, &attachment.media_type)?;
            // `file` attachments name a workspace path and carry no body; only
            // an uploaded one has an id, and an id is the blob name.
            let id = attachment.id.trim();
            if id.is_empty() {
                return None;
            }
            let data = blobs.get(id).ok()?;
            let media_type = if attachment.media_type.trim().is_empty() {
                default_media_type(kind, &attachment.name).to_string()
            } else {
                attachment.media_type.clone()
            };
            Some(match kind {
                InlineKind::Image => ContentPart::image(media_type, data),
                InlineKind::Audio => ContentPart::audio(media_type, data),
                InlineKind::Video => ContentPart::video(media_type, data),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    use haijiawe_exec::{Command as ExecCommand, Result as ExecResult, Runner};
    use haijiawe_session::projection::{Attachment, Message};

    /// One queued body for the remote read; the marker is copied from the
    /// generated script so the re-reader sees the same protocol.
    struct OneShot {
        body: Mutex<Option<Vec<u8>>>,
    }

    impl Runner for OneShot {
        fn run(&self, command: ExecCommand) -> haijiawe_core::Result<ExecResult> {
            let joined = command.args.join(" ");
            let start = joined.find("__H_FS_").expect("marker");
            let tail = &joined[start + 12..];
            let end = tail.find("__").expect("marker tail");
            let marker = &joined[start..start + 12 + end + 2];
            let body = self.body.lock().expect("body").take().expect("one body");
            let mut stdout = marker.as_bytes().to_vec();
            stdout.push(b'\n');
            stdout.extend(body);
            Ok(ExecResult {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
                duration: Duration::ZERO,
                truncated: false,
                cancelled: false,
            })
        }
    }

    fn message_with(attachments: Vec<Attachment>) -> Message {
        Message {
            kind: haijiawe_session::projection::MESSAGE_USER.to_string(),
            text: "look at this".to_string(),
            attachments,
            ..Message::default()
        }
    }

    fn upload(id: &str, media_type: &str) -> Attachment {
        uploaded(attachment_kind::IMAGE, "shot.png", media_type, id)
    }

    fn uploaded(kind: &str, name: &str, media_type: &str, id: &str) -> Attachment {
        Attachment {
            kind: kind.to_string(),
            id: id.to_string(),
            media_type: media_type.to_string(),
            name: name.to_string(),
            bytes: 4,
            ..Attachment::default()
        }
    }

    #[test]
    fn an_uploaded_image_becomes_an_image_part() {
        let dir = std::env::temp_dir().join(format!("haijiawe-attach-{}-hook", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let blobs = haijiawe_session::Blobs::new(dir.join(BLOBS_DIR));
        let id = blobs.put(&[0x89, 0x50, 0x4E, 0x47]).expect("write blob");
        let hook = parts_hook(&dir, None);
        let parts = hook(&message_with(vec![upload(&id, "image/png")]));
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data, &[0x89, 0x50, 0x4E, 0x47]);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_message_without_attachments_contributes_nothing() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-plain", std::process::id()));
        let hook = parts_hook(&dir, None);
        assert!(hook(&message_with(Vec::new())).is_empty());
    }

    #[test]
    fn a_missing_body_is_skipped_rather_than_fatal() {
        // The id is well formed but no blob was ever written under it: the turn
        // must still run on the text.
        let dir = std::env::temp_dir().join(format!("haijiawe-attach-{}-gone", std::process::id()));
        let hook = parts_hook(&dir, None);
        let id = "0123456789abcdef0123456789abcdef";
        assert!(hook(&message_with(vec![upload(id, "image/png")])).is_empty());
    }

    #[test]
    fn a_reference_without_an_id_is_not_read() {
        let dir = std::env::temp_dir().join(format!("haijiawe-attach-{}-ref", std::process::id()));
        let hook = parts_hook(&dir, None);
        // `kind: file` names a workspace path; the path must never be opened here.
        let reference = Attachment {
            kind: "file".to_string(),
            path: "src/main.rs".to_string(),
            bytes: 0,
            ..Attachment::default()
        };
        assert!(hook(&message_with(vec![reference])).is_empty());
    }

    #[test]
    fn an_uploaded_audio_without_a_media_type_uses_its_name() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-audio-name", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let blobs = haijiawe_session::Blobs::new(dir.join(BLOBS_DIR));
        let id = blobs.put(b"RIFF").expect("audio blob");
        let hook = parts_hook(&dir, None);
        let parts = hook(&message_with(vec![uploaded(
            attachment_kind::AUDIO,
            "voice.wav",
            "",
            &id,
        )]));
        match &parts[0] {
            ContentPart::Audio { media_type, .. } => assert_eq!(media_type, "audio/wav"),
            other => panic!("expected an audio part, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uploaded_media_families_are_inlined_and_plain_files_are_not() {
        assert_eq!(
            inline_kind(attachment_kind::IMAGE, "image/png"),
            Some(InlineKind::Image)
        );
        assert_eq!(
            inline_kind(attachment_kind::AUDIO, "audio/wav"),
            Some(InlineKind::Audio)
        );
        assert_eq!(
            inline_kind(attachment_kind::VIDEO, "video/mp4"),
            Some(InlineKind::Video)
        );
        assert_eq!(
            inline_kind("attachment", "image/jpeg"),
            Some(InlineKind::Image)
        );
        assert_eq!(inline_kind(attachment_kind::FILE, "text/plain"), None);
        assert_eq!(inline_kind(attachment_kind::DIFF, ""), None);
    }

    #[test]
    fn uploaded_audio_and_video_become_the_right_parts() {
        let dir = std::env::temp_dir().join(format!("haijiawe-attach-{}-av", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let blobs = haijiawe_session::Blobs::new(dir.join(BLOBS_DIR));
        let audio_id = blobs.put(b"RIFFaudio").expect("audio blob");
        let video_id = blobs.put(b"ftypvideo").expect("video blob");
        let hook = parts_hook(&dir, None);
        let parts = hook(&message_with(vec![
            uploaded(attachment_kind::AUDIO, "voice.wav", "audio/wav", &audio_id),
            uploaded(attachment_kind::VIDEO, "clip.mp4", "video/mp4", &video_id),
        ]));
        assert_eq!(parts.len(), 2);
        match &parts[0] {
            ContentPart::Audio { media_type, data } => {
                assert_eq!(media_type, "audio/wav");
                assert_eq!(data, b"RIFFaudio");
            }
            other => panic!("expected an audio part, got {other:?}"),
        }
        match &parts[1] {
            ContentPart::Video { media_type, data } => {
                assert_eq!(media_type, "video/mp4");
                assert_eq!(data, b"ftypvideo");
            }
            other => panic!("expected a video part, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tool_message(meta: serde_json::Value) -> Message {
        Message {
            kind: MESSAGE_TOOL.to_string(),
            text: "read_image: shot.png (image/png, 4 bytes)".to_string(),
            call_id: "c1".to_string(),
            meta: Some(meta),
            ..Message::default()
        }
    }

    #[test]
    fn a_tool_that_returned_an_image_is_read_again_from_the_workspace() {
        let root =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-tool", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::write(workspace.join("shot.png"), [0x89, 0x50, 0x4E, 0x47]).expect("image");
        let hook = parts_hook(&root, Some(workspace));
        let parts = hook(&tool_message(
            serde_json::json!({"imagePath": "shot.png", "mediaType": "image/png"}),
        ));
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data, &[0x89, 0x50, 0x4E, 0x47]);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_remote_tool_image_is_read_again_through_the_ssh_workspace() {
        let root =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-remote", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut body = b"8\n".to_vec();
        body.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        let shell = haijiawe_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("shell");
        let remote = RemoteFs::new(shell).with_runner(std::sync::Arc::new(OneShot {
            body: Mutex::new(Some(body)),
        }));
        let hook = parts_hook_with_remote(&root, None, Some(remote));
        let parts = hook(&tool_message(serde_json::json!({
            "imagePath": "artifacts/shot.png",
            "mediaType": "image/png",
            "remoteTarget": "deploy@host"
        })));
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data, &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
        // A local non-escalated result has a relative imagePath but no
        // remoteTarget; the remote hook must not redirect it to the SSH host.
        let local = hook(&tool_message(
            serde_json::json!({"imagePath": "artifacts/shot.png"}),
        ));
        assert!(local.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tool_image_path_outside_the_workspace_is_not_opened() {
        let root = std::env::temp_dir().join(format!("haijiawe-attach-{}-esc", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).expect("workspace");
        // The secret lives beside the workspace, not inside it.
        let outside = root.join("secret.png");
        std::fs::write(&outside, [0x89, 0x50, 0x4E, 0x47]).expect("secret");
        let hook = parts_hook(&root, Some(workspace));
        let parts = hook(&tool_message(
            serde_json::json!({"imagePath": "../secret.png"}),
        ));
        assert!(parts.is_empty());

        // An absolute path is not a second way out: without the host-written
        // approval marker it is refused exactly like a relative escape.
        let absolute = hook(&tool_message(serde_json::json!({
            "imagePath": outside.to_string_lossy()
        })));
        assert!(absolute.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_approved_outside_tool_image_is_read_again() {
        let root =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-outside-ok", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let outside = root.join("secret.png");
        std::fs::write(&outside, [0x89, 0x50, 0x4E, 0x47]).expect("image");
        let hook = parts_hook(&root, Some(workspace));
        let parts = hook(&tool_message(serde_json::json!({
            "imagePath": outside.to_string_lossy(),
            "mediaType": "image/png",
            "outsideWorkspace": true
        })));
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data, &[0x89, 0x50, 0x4E, 0x47]);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tool_meta_naming_a_file_that_is_no_longer_an_image_is_skipped() {
        let root =
            std::env::temp_dir().join(format!("haijiawe-attach-{}-gone2", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::write(workspace.join("shot.png"), "not an image").expect("text");
        let hook = parts_hook(&root, Some(workspace));
        // The declared media type would be a lie; the bytes decide.
        let parts = hook(&tool_message(
            serde_json::json!({"imagePath": "shot.png", "mediaType": "image/png"}),
        ));
        assert!(parts.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
