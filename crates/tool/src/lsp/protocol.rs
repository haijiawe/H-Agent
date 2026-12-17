//! LSP framing and URI helpers.
//!
//! LSP messages are a `Content-Length` header followed by one JSON body. The
//! reader is deliberately strict about the length: a truncated frame is an
//! error, not an empty response, because a language server that died mid-body
//! must not look like a server that answered nothing.

use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::Value;

const MAX_MESSAGE_BYTES: usize = 64 << 20;

pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let Some(length) = length else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "lsp: message has no Content-Length header",
        ));
    };
    if length > MAX_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("lsp: message of {length} bytes is above the {MAX_MESSAGE_BYTES} byte limit"),
        ));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("lsp: body: {err}")))?;
    Ok(Some(value))
}

pub fn write_message<W: Write>(w: &mut W, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("lsp: encode: {err}")))?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

/// A `file://` URI. Percent-encodes path bytes so a workspace with a space or a
/// non-ASCII directory still produces a legal URI.
pub fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let body = h_agent_core::codec::percent_encode_path(&text);
    if text.starts_with('/') {
        format!("file://{body}")
    } else {
        format!("file:///{body}")
    }
}

