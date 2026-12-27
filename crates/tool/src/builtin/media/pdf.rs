//! `read_pdf`: extract the text a PDF actually carries.
//!
//! A PDF is not a text file with a different extension. The characters live in
//! content streams, usually compressed, addressed through a page tree, and
//! encoded through a font's `ToUnicode` CMap. This module implements the small
//! but real subset an agent needs: scan objects, expand object streams, walk the
//! page tree, inflate content streams, and run the text operators with the
//! page's font decoders. It does not rasterize, decrypt, or OCR.
//!
//! The honesty rules are the same as `read_image`:
//! * the path goes through the same workspace containment and escalation gate;
//! * an encrypted PDF is refused, not guessed at;
//! * a scanned PDF with no text layer says so instead of returning an empty
//!   success that looks like an empty document;
//! * the output is capped, and the cap is stated in the result.
//!
//! `flate2` is the only non-std dependency. It is already in the workspace lock
//! file, and std has no inflate.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;

use flate2::read::ZlibDecoder;
use serde::Deserialize;
use serde_json::json;

use crate::builtin::fs::CODE_BINARY;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use crate::Tool;

/// A PDF above this is refused before it is read into memory.
pub const MAX_PDF_BYTES: u64 = 64 << 20;
/// Default text budget returned to the model.
pub const DEFAULT_PDF_CHARS: usize = 40_000;
/// Hard ceiling for one `read_pdf` call.
pub const MAX_PDF_CHARS: usize = 200_000;
/// One decoded stream may not exceed this, or a small PDF could inflate forever.
const MAX_DECODED_STREAM: usize = 32 << 20;
/// Recursion limit for the page tree and Form XObjects.
const MAX_DEPTH: usize = 12;

pub const CODE_PDF_MALFORMED: &str = "pdf_malformed";
pub const CODE_PDF_ENCRYPTED: &str = "pdf_encrypted";
pub const CODE_PDF_PAGE_RANGE: &str = "pdf_page_range";

/// What the shared in-memory reader pulled out of a PDF.
pub(crate) struct PdfText {
    pub(crate) title: Option<String>,
    pub(crate) text: String,
    pub(crate) pages: usize,
    pub(crate) truncated: bool,
}

/// Extract the text layer of a PDF held in memory, capped at `max_chars`
/// characters across all pages in page order.
///
/// This is the same reader `read_pdf` uses. Callers that fetched the bytes
/// themselves (`research`) skip the workspace and approval rules that
/// `ReadPdfTool` applies, so the decision to read stays with them. The error is
/// a short reason the caller can show as-is: a scanned PDF with no text layer,
/// an encrypted one, or bytes that are not a parseable document.
pub(crate) fn extract_text(bytes: &[u8], max_chars: usize) -> std::result::Result<PdfText, String> {
    if bytes.len() as u64 > MAX_PDF_BYTES {
        return Err(format!(
            "PDF is larger than the {} MiB limit",
            MAX_PDF_BYTES >> 20
        ));
    }
    let document = Pdf::parse(bytes.to_vec()).map_err(|error| match error {
        PdfError::Malformed(message) => format!("PDF could not be parsed: {message}"),
        PdfError::Encrypted => "PDF is encrypted; H does not decrypt PDFs".to_string(),
    })?;
    let pages = document.pages();
    if pages.is_empty() {
        return Err("PDF has no page objects".to_string());
    }
    let mut remaining = max_chars.max(1);
    let mut text = String::new();
    let mut notes = Vec::new();
    let mut truncated = false;
    for (index, page) in pages.iter().enumerate() {
        // Give each page a share of what is left, so one huge page cannot eat
        // the whole budget before later pages are seen.
        let share = if index + 1 == pages.len() {
            remaining
        } else {
            remaining / (pages.len() - index)
        };
        let mut sink = Sink::new(share);
        document.extract_page(page, index + 1, &mut sink, &mut notes);
        truncated |= sink.truncated;
        let used = sink.text.chars().count();
        remaining = remaining.saturating_sub(used);
        let page_text = sink.finish();
        if !page_text.is_empty() {
            if !text.is_empty() {
                // The separator is part of the returned text, so it spends the
                // same budget the characters do.
                remaining = remaining.saturating_sub(1);
                text.push('\n');
            }
            text.push_str(&page_text);
        }
        if remaining == 0 {
            truncated |= index + 1 < pages.len();
            break;
        }
    }
    if text.trim().is_empty() {
        return Err("PDF has no extractable text (likely a scanned image without OCR)".to_string());
    }
    Ok(PdfText {
        title: document.title(),
        text,
        pages: pages.len(),
        truncated,
    })
}

pub struct ReadPdfTool;

#[derive(Deserialize)]
struct ReadPdfArgs {
    path: String,
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    max_chars: Option<usize>,
}

impl Tool for ReadPdfTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Reading a file cannot observe another read's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "read_pdf".into(),
            description: "Extract text from a PDF document. Reads the text layer, not a scan: \
                a scanned PDF has no text and the result says so. `pages` is 1-based and accepts \
                ranges (\"1-3,7\"). Paths are workspace-relative; a path outside the workspace \
                needs \"escalate\":true and the operator's approval for this one call. Encrypted \
                PDFs are refused. Example: {\"path\":\"docs/report.pdf\",\"pages\":\"1-5\"}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"PDF path relative to the workspace root, or an absolute path with escalate:true."},
                    "pages":{"type":"string","description":"1-based page selection such as \"1-3,7\". Omit for every page."},
                    "max_chars":{"type":"integer","minimum":1,"maximum":MAX_PDF_CHARS,"description":"Text budget. Default 40000; the result says when it truncated."},
                    "escalate":{"type":"boolean","description":"Ask the operator to allow this one read of a path outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ReadPdfArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "read_pdf: path is required (a path relative to the workspace root)",
            );
        }
        let max_chars = args
            .max_chars
            .unwrap_or(DEFAULT_PDF_CHARS)
            .clamp(1, MAX_PDF_CHARS);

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
                format!("read_pdf: {:?} is not a regular file", args.path),
            );
        }
        if meta.len() > MAX_PDF_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "read_pdf: {:?} is {} bytes, above the {} byte limit; split or compress it first",
                    args.path,
                    meta.len(),
                    MAX_PDF_BYTES
                ),
            );
        }
        let bytes = match fs::read(&absolute) {
            Ok(bytes) => bytes,
            Err(error) => return path_error(&args.path, error),
        };
        if !looks_like_pdf(&bytes) {
            return Result::error(
                CODE_BINARY,
                format!(
                    "read_pdf: {:?} does not start with a %PDF- header; use fs_read for text or read_image for pictures",
                    args.path
                ),
            );
        }

        let document = match Pdf::parse(bytes) {
            Ok(document) => document,
            Err(error) => return error.into_result(&args.path),
        };
        let pages = document.pages();
        if pages.is_empty() {
            return Result::error(
                CODE_PDF_MALFORMED,
                format!("read_pdf: {:?} has no page objects", args.path),
            );
        }
        let selected = match parse_page_selection(args.pages.as_deref(), pages.len()) {
            Ok(selected) => selected,
            Err(message) => return Result::error(CODE_PDF_PAGE_RANGE, message),
        };

        let mut budget = max_chars;
        let mut extracted = Vec::new();
        let mut notes = Vec::new();
        let mut any_truncated = false;
        for (index, page) in selected.iter().enumerate() {
            let remaining = if index + 1 == selected.len() {
                budget
            } else {
                // Give each page a share so one huge page cannot consume the
                // whole result before later selected pages are seen.
                budget.max(1) / (selected.len() - index).max(1)
            };
            let mut sink = Sink::new(remaining);
            document.extract_page(&pages[*page], *page + 1, &mut sink, &mut notes);
            any_truncated |= sink.truncated;
            let used = sink.text.chars().count();
            budget = budget.saturating_sub(used);
            extracted.push((*page + 1, sink.finish()));
            if budget == 0 {
                break;
            }
        }

        let text_chars: usize = extracted.iter().map(|(_, text)| text.chars().count()).sum();
        let total_chars: usize = text_chars;
        let truncated = any_truncated || text_chars >= max_chars;
        let mut output = format!(
            "read_pdf: {} ({} page{}, {} text char{})",
            relative_or_absolute(&call.workspace, &absolute),
            pages.len(),
            if pages.len() == 1 { "" } else { "s" },
            total_chars,
            if total_chars == 1 { "" } else { "s" }
        );
        if let Some(title) = document.title() {
            output.push_str(&format!(" — {title}"));
        }
        output.push('\n');
        if total_chars == 0 {
            output.push_str(
                "No extractable text. This is likely a scanned/image PDF or a font without a \
                 ToUnicode map; OCR it first, or use read_image on a page image.\n",
            );
        } else {
            for (page, text) in &extracted {
                output.push_str(&format!("\n--- page {page} ---\n{text}\n"));
            }
        }
        if truncated {
            output.push_str(&format!(
                "\n[truncated: the {max_chars}-char budget was reached; select fewer pages or raise max_chars]\n"
            ));
        }
        if !notes.is_empty() {
            output.push_str("\n[notes]\n");
            for note in notes.iter().take(20) {
                output.push_str(&format!("- {note}\n"));
            }
            if notes.len() > 20 {
                output.push_str(&format!("- … {} more note(s)\n", notes.len() - 20));
            }
        }

        let mut result = Result::ok(output)
            .with_meta("pageCount", json!(pages.len()))
            .with_meta(
                "selectedPages",
                json!(selected.iter().map(|i| i + 1).collect::<Vec<_>>()),
            )
            .with_meta("textChars", json!(total_chars))
            .with_meta("truncated", json!(truncated));
        if total_chars == 0 {
            result = result.with_meta("likelyScanned", json!(true));
        }
        result.truncated = truncated;
        result
    }
}

fn path_error(path: &str, err: std::io::Error) -> Result {
    match err.kind() {
        std::io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("read_pdf: {path:?} not found"))
        }
        std::io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("read_pdf: {path:?}: permission denied"),
        ),
        _ => Result::error(CODE_IO_ERROR, format!("read_pdf: {path:?}: {err}")),
    }
}

fn relative_or_absolute(workspace: &str, path: &std::path::Path) -> String {
    crate::path::rel(workspace, path).unwrap_or_else(|| crate::path::absolute_display(path))
}

fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes.windows(5).take(1024).any(|window| window == b"%PDF-")
}

fn parse_page_selection(
    input: Option<&str>,
    page_count: usize,
) -> std::result::Result<Vec<usize>, String> {
    let Some(input) = input.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok((0..page_count).collect());
    };
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    for part in input.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("read_pdf: pages {input:?} contains an empty range"));
        }
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (start.trim(), Some(end.trim())),
            None => (part, None),
        };
        let start: usize = start
            .parse()
            .map_err(|_| format!("read_pdf: pages {input:?}: {start:?} is not a page number"))?;
        let end = match end {
            Some("") => page_count,
            Some(end) => end
                .parse()
                .map_err(|_| format!("read_pdf: pages {input:?}: {end:?} is not a page number"))?,
            None => start,
        };
        if start == 0 || end == 0 {
            return Err(format!(
                "read_pdf: pages {input:?} is 1-based; page 0 does not exist"
            ));
        }
        if start > end {
            return Err(format!(
                "read_pdf: pages {input:?}: range {start}-{end} runs backwards"
            ));
        }
        if end > page_count {
            return Err(format!(
                "read_pdf: pages {input:?} names page {end}, but the document has {page_count} page(s)"
            ));
        }
        for page in start..=end {
            if seen.insert(page) {
                selected.push(page - 1);
            }
        }
    }
    if selected.is_empty() {
        return Err(format!("read_pdf: pages {input:?} selected nothing"));
    }
    Ok(selected)
}

#[derive(Debug)]
enum PdfError {
    Malformed(String),
    Encrypted,
}

impl PdfError {
    fn into_result(self, path: &str) -> Result {
        match self {
            Self::Malformed(message) => Result::error(
                CODE_PDF_MALFORMED,
                format!("read_pdf: {path:?} could not be parsed: {message}"),
            ),
            Self::Encrypted => Result::error(
                CODE_PDF_ENCRYPTED,
                format!(
                    "read_pdf: {path:?} is encrypted; H does not decrypt PDFs. Export a text copy or remove the password first"
                ),
            ),
        }
    }
}

type Dict = BTreeMap<String, Value>;

#[derive(Clone, Debug)]
enum Value {
    Null,
    #[allow(dead_code)] // parsed for completeness; no caller reads boolean values
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(String),
    Str(Vec<u8>),
    Array(Vec<Value>),
    Dict(Dict),
    Ref(u32, u16),
    Stream(StreamObj),
}

#[derive(Clone, Debug)]
struct StreamObj {
    dict: Dict,
    data: Vec<u8>,
}

impl Value {
    fn dict(&self) -> Option<&Dict> {
        match self {
            Self::Dict(dict) => Some(dict),
            Self::Stream(stream) => Some(&stream.dict),
            _ => None,
        }
    }

    fn as_name(&self) -> Option<&str> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Real(value) => Some(*value as i64),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Real(value) => Some(*value),
            _ => None,
        }
    }

    fn as_ref(&self) -> Option<(u32, u16)> {
        match self {
            Self::Ref(number, generation) => Some((*number, *generation)),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn take(&mut self, text: &[u8]) -> bool {
        if self.data.get(self.pos..self.pos + text.len()) == Some(text) {
            self.pos += text.len();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        loop {
            while matches!(
                self.peek(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
            ) {
                self.pos += 1;
            }
            if self.peek() == Some(b'%') {
                while !self.eof() && !matches!(self.peek(), Some(b'\r' | b'\n')) {
                    self.pos += 1;
                }
                continue;
            }
            break;
        }
    }

    fn parse_value(&mut self, depth: usize) -> std::result::Result<Value, PdfError> {
        if depth > MAX_DEPTH {
            return Err(PdfError::Malformed("objects nest too deeply".into()));
        }
        self.skip_ws();
        match self.peek() {
            None => Err(PdfError::Malformed("unexpected end of file".into())),
            Some(b'/') => Ok(Value::Name(self.parse_name())),
            Some(b'(') => Ok(Value::Str(self.parse_literal_string()?)),
            Some(b'<') => {
                if self.data.get(self.pos..self.pos + 2) == Some(b"<<") {
                    self.parse_dict(depth)
                } else {
                    Ok(Value::Str(self.parse_hex_string()?))
                }
            }
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        break;
                    }
                    if self.eof() {
                        return Err(PdfError::Malformed("unterminated array".into()));
                    }
                    items.push(self.parse_value(depth + 1)?);
                }
                Ok(Value::Array(items))
            }
            Some(b']') => Err(PdfError::Malformed("unexpected ]".into())),
            Some(b't') if self.take(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.take(b"false") => Ok(Value::Bool(false)),
            Some(b'n') if self.take(b"null") => Ok(Value::Null),
            Some(_) => self.parse_number_or_ref(),
        }
    }

    fn parse_name(&mut self) -> String {
        self.pos += 1;
        let mut name = String::new();
        while let Some(byte) = self.peek() {
            if is_whitespace(byte) || is_delimiter(byte) {
                break;
            }
            if byte == b'#' {
                if let (Some(a), Some(b)) =
                    (self.data.get(self.pos + 1), self.data.get(self.pos + 2))
                {
                    if let (Some(a), Some(b)) = (hex_value(*a), hex_value(*b)) {
                        name.push((a * 16 + b) as char);
                        self.pos += 3;
                        continue;
                    }
                }
            }
            name.push(byte as char);
            self.pos += 1;
        }
        name
    }

    fn parse_literal_string(&mut self) -> std::result::Result<Vec<u8>, PdfError> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut nesting = 1usize;
        while let Some(byte) = self.peek() {
            self.pos += 1;
            match byte {
                b'(' => {
                    nesting += 1;
                    out.push(byte);
                }
                b')' => {
                    nesting -= 1;
                    if nesting == 0 {
                        return Ok(out);
                    }
                    out.push(byte);
                }
                b'\\' => {
                    let Some(escaped) = self.peek() else { break };
                    self.pos += 1;
                    match escaped {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'(' | b')' | b'\\' => out.push(escaped),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut value = (escaped - b'0') as u16;
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(digit @ b'0'..=b'7') => {
                                        value = value * 8 + (digit - b'0') as u16;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(value as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                other => out.push(other),
            }
        }
        Err(PdfError::Malformed("unterminated literal string".into()))
    }

    fn parse_hex_string(&mut self) -> std::result::Result<Vec<u8>, PdfError> {
        self.pos += 1;
        let mut digits = Vec::new();
        while let Some(byte) = self.peek() {
            self.pos += 1;
            match byte {
                b'>' => break,
                _ if is_whitespace(byte) => {}
                _ => match hex_value(byte) {
                    Some(value) => digits.push(value),
                    None => {
                        return Err(PdfError::Malformed(format!(
                            "invalid hex digit {:?} in a string",
                            byte as char
                        )))
                    }
                },
            }
        }
        let mut out = Vec::with_capacity(digits.len() / 2 + 1);
        for pair in digits.chunks(2) {
            let high = pair[0];
            let low = pair.get(1).copied().unwrap_or(0);
            out.push(high * 16 + low);
        }
        Ok(out)
    }

    fn parse_number_or_ref(&mut self) -> std::result::Result<Value, PdfError> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if is_whitespace(byte) || is_delimiter(byte) {
                break;
            }
            self.pos += 1;
        }
        let token = std::str::from_utf8(&self.data[start..self.pos])
            .map_err(|_| PdfError::Malformed("a number is not ASCII".into()))?;
        if let Ok(integer) = token.parse::<i64>() {
            // A reference is `N G R`; try that before returning the number.
            let after_first = self.pos;
            self.skip_ws();
            let second_start = self.pos;
            while let Some(byte) = self.peek() {
                if !byte.is_ascii_digit() {
                    break;
                }
                self.pos += 1;
            }
            if self.pos > second_start {
                if let Ok(generation) = std::str::from_utf8(&self.data[second_start..self.pos])
                    .unwrap_or("")
                    .parse::<u16>()
                {
                    self.skip_ws();
                    if self.take(b"R") && integer >= 0 && integer <= u32::MAX as i64 {
                        return Ok(Value::Ref(integer as u32, generation));
                    }
                }
            }
            self.pos = after_first;
            return Ok(Value::Int(integer));
        }
        if let Ok(real) = token.parse::<f64>() {
            return Ok(Value::Real(real));
        }
        Err(PdfError::Malformed(format!("unknown token {token:?}")))
    }

    fn parse_dict(&mut self, depth: usize) -> std::result::Result<Value, PdfError> {
        self.pos += 2;
        let mut dict = Dict::new();
        loop {
            self.skip_ws();
            if self.data.get(self.pos..self.pos + 2) == Some(b">>") {
                self.pos += 2;
                break;
            }
            if self.eof() {
                return Err(PdfError::Malformed("unterminated dictionary".into()));
            }
            if self.peek() != Some(b'/') {
                return Err(PdfError::Malformed(format!(
                    "dictionary key is not a name near byte {}",
                    self.pos
                )));
            }
            let key = self.parse_name();
            let value = self.parse_value(depth + 1)?;
            dict.insert(key, value);
        }

        // `stream` follows the dictionary with a single EOL. The length is a
        // direct integer in almost every file; when it is indirect, find the
        // `endstream` keyword instead.
        let after_dict = self.pos;
        self.skip_ws();
        if !self.take(b"stream") {
            self.pos = after_dict;
            return Ok(Value::Dict(dict));
        }
        if self.peek() == Some(b'\r') {
            self.pos += 1;
        }
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        let data_start = self.pos;
        let declared = dict.get("Length").and_then(Value::as_i64);
        let mut data_end = None;
        if let Some(length) = declared {
            if length >= 0 {
                let end = data_start.saturating_add(length as usize);
                if end <= self.data.len() {
                    data_end = Some(end);
                    self.pos = end;
                }
            }
        }
        if data_end.is_none() {
            if let Some(relative) = find_subslice(&self.data[data_start..], b"endstream") {
                let mut end = data_start + relative;
                if end > data_start && self.data[end - 1] == b'\n' {
                    end -= 1;
                }
                if end > data_start && self.data[end - 1] == b'\r' {
                    end -= 1;
                }
                data_end = Some(end);
                self.pos = end;
            } else {
                return Err(PdfError::Malformed("stream has no endstream".into()));
            }
        }
        let data_end = data_end.unwrap_or(self.pos);
        self.skip_ws();
        self.take(b"endstream");
        Ok(Value::Stream(StreamObj {
            dict,
            data: self.data[data_start..data_end].to_vec(),
        }))
    }
}

fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

use h_agent_core::codec::hex_digit as hex_value;

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

struct Pdf {
    objects: HashMap<u32, Value>,
    root: Option<u32>,
    info: Option<u32>,
}

impl Pdf {
    fn parse(bytes: Vec<u8>) -> std::result::Result<Self, PdfError> {
        let mut objects = parse_objects(&bytes);
        expand_object_streams(&mut objects)?;
        if objects.is_empty() {
            return Err(PdfError::Malformed("no indirect objects were found".into()));
        }
        let trailer = find_trailer(&bytes, &objects);
        let encrypted = trailer
            .as_ref()
            .and_then(|dict| dict.get("Encrypt"))
            .is_some();
        let root = trailer
            .as_ref()
            .and_then(|dict| dict.get("Root"))
            .and_then(Value::as_ref)
            .map(|(number, _)| number)
            .or_else(|| {
                objects.iter().find_map(|(number, value)| {
                    let dict = value.dict()?;
                    (dict.get("Type").and_then(Value::as_name) == Some("Catalog"))
                        .then_some(*number)
                })
            });
        let info = trailer
            .as_ref()
            .and_then(|dict| dict.get("Info"))
            .and_then(Value::as_ref)
            .map(|(number, _)| number);
        if encrypted {
            return Err(PdfError::Encrypted);
        }
        Ok(Self {
            objects,
            root,
            info,
        })
    }

    fn resolve<'a>(&'a self, value: &'a Value) -> &'a Value {
        let mut current = value;
        let mut hops = 0;
        while let Some((number, _)) = current.as_ref() {
            if hops > 32 {
                break;
            }
            match self.objects.get(&number) {
                Some(next) => current = next,
                None => break,
            }
            hops += 1;
        }
        current
    }

    fn title(&self) -> Option<String> {
        let info = self.info.and_then(|number| self.objects.get(&number))?;
        let title = info.dict()?.get("Title")?;
        let Value::Str(bytes) = self.resolve(title) else {
            return None;
        };
        let decoded = decode_pdf_text(bytes);
        (!decoded.trim().is_empty()).then_some(decoded.trim().to_string())
    }

    fn pages(&self) -> Vec<Page<'_>> {
        let mut pages = Vec::new();
        if let Some(root) = self.root {
            if let Some(catalog) = self.objects.get(&root) {
                if let Some(pages_value) = catalog.dict().and_then(|dict| dict.get("Pages")) {
                    let mut visited = HashSet::new();
                    self.walk_pages(pages_value, None, 0, &mut visited, &mut pages);
                }
            }
        }
        if pages.is_empty() {
            // A damaged file with a broken `/Pages` link can still have page
            // objects; use them rather than claiming the file has no pages.
            let mut numbers: Vec<_> = self
                .objects
                .iter()
                .filter_map(|(number, value)| {
                    let dict = value.dict()?;
                    (dict.get("Type").and_then(Value::as_name) == Some("Page"))
                        .then_some((*number, dict))
                })
                .collect();
            numbers.sort_by_key(|(number, _)| *number);
            for (_, dict) in numbers {
                pages.push(Page {
                    dict,
                    resources: dict.get("Resources"),
                });
            }
        }
        pages
    }

    fn walk_pages<'a>(
        &'a self,
        value: &'a Value,
        inherited: Option<&'a Value>,
        depth: usize,
        visited: &mut HashSet<u32>,
        out: &mut Vec<Page<'a>>,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        if let Value::Ref(number, _) = value {
            if !visited.insert(*number) {
                return;
            }
        }
        let value = self.resolve(value);
        let Some(dict) = value.dict() else { return };
        let resources = dict.get("Resources").or(inherited);
        let kind = dict.get("Type").and_then(Value::as_name);
        let kids = dict.get("Kids").and_then(Value::as_array);
        if let Some(kids) = kids {
            for kid in kids {
                self.walk_pages(kid, resources, depth + 1, visited, out);
            }
            return;
        }
        if kind == Some("Page") || dict.contains_key("Contents") || dict.contains_key("MediaBox") {
            out.push(Page { dict, resources });
        }
    }

    fn extract_page(
        &self,
        page: &Page<'_>,
        page_number: usize,
        sink: &mut Sink,
        notes: &mut Vec<String>,
    ) {
        let contents = page.dict.get("Contents").map(|value| self.resolve(value));
        let data = match contents {
            Some(Value::Array(items)) => {
                let mut out = Vec::new();
                for item in items {
                    let item = self.resolve(item);
                    if let Value::Stream(stream) = item {
                        match self.decode_stream(&stream.dict, &stream.data) {
                            Ok(mut bytes) => {
                                out.append(&mut bytes);
                                out.push(b'\n');
                            }
                            Err(error) => notes.push(format!(
                                "page {page_number}: content stream not decoded: {error}"
                            )),
                        }
                    }
                }
                out
            }
            Some(Value::Stream(stream)) => match self.decode_stream(&stream.dict, &stream.data) {
                Ok(bytes) => bytes,
                Err(error) => {
                    notes.push(format!(
                        "page {page_number}: content stream not decoded: {error}"
                    ));
                    Vec::new()
                }
            },
            _ => Vec::new(),
        };
        if data.is_empty() {
            return;
        }
        let mut runner = ContentRunner {
            pdf: self,
            sink,
            notes,
            page: page_number,
        };
        runner.run(&data, page.resources, 0);
    }

    fn fonts(&self, resources: Option<&Value>) -> HashMap<String, Font> {
        let mut fonts = HashMap::new();
        let Some(resources) = resources.map(|value| self.resolve(value)) else {
            return fonts;
        };
        let Some(font_dict) = resources.dict().and_then(|dict| dict.get("Font")) else {
            return fonts;
        };
        let font_dict = self.resolve(font_dict);
        let Some(entries) = font_dict.dict() else {
            return fonts;
        };
        for (name, value) in entries {
            let font = self.font(value);
            fonts.insert(name.clone(), font);
        }
        fonts
    }

    fn font(&self, value: &Value) -> Font {
        let Some(dict) = self.resolve(value).dict() else {
            return Font::default();
        };
        let subtype = dict.get("Subtype").and_then(Value::as_name);
        let two_byte = subtype == Some("Type0");
        let cmap = dict
            .get("ToUnicode")
            .map(|value| self.resolve(value))
            .and_then(|value| match value {
                Value::Stream(stream) => Some(stream),
                _ => None,
            })
            .and_then(|stream| self.decode_stream(&stream.dict, &stream.data).ok())
            .map(|bytes| CMap::parse(&bytes));
        Font { cmap, two_byte }
    }

    fn xobjects<'a>(&'a self, resources: Option<&'a Value>) -> HashMap<String, &'a StreamObj> {
        let mut objects = HashMap::new();
        let Some(resources) = resources.map(|value| self.resolve(value)) else {
            return objects;
        };
        let Some(xobjects) = resources.dict().and_then(|dict| dict.get("XObject")) else {
            return objects;
        };
        let Some(entries) = self.resolve(xobjects).dict() else {
            return objects;
        };
        for (name, value) in entries {
            if let Value::Stream(stream) = self.resolve(value) {
                if stream.dict.get("Subtype").and_then(Value::as_name) == Some("Form") {
                    objects.insert(name.clone(), stream);
                }
            }
        }
        objects
    }

    fn decode_stream(&self, dict: &Dict, data: &[u8]) -> std::result::Result<Vec<u8>, String> {
        let mut current = data.to_vec();
        let filters = match dict.get("Filter") {
            None => Vec::new(),
            Some(Value::Name(name)) => vec![name.clone()],
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_name().map(str::to_string))
                .collect(),
            Some(other) => return Err(format!("unsupported Filter object {other:?}")),
        };
        let params = dict.get("DecodeParms");
        for (index, filter) in filters.iter().enumerate() {
            current = match filter.as_str() {
                "FlateDecode" | "Fl" => {
                    let mut decoded = Vec::new();
                    let mut decoder = ZlibDecoder::new(current.as_slice());
                    let mut limited = (&mut decoder).take(MAX_DECODED_STREAM as u64 + 1);
                    limited
                        .read_to_end(&mut decoded)
                        .map_err(|error| format!("FlateDecode: {error}"))?;
                    if decoded.len() > MAX_DECODED_STREAM {
                        return Err(format!(
                            "FlateDecode produced more than {MAX_DECODED_STREAM} bytes"
                        ));
                    }
                    if let Some(parms) = stream_param(params, index) {
                        self.apply_predictor(&mut decoded, parms)?;
                    }
                    decoded
                }
                "ASCIIHexDecode" | "AHx" => decode_ascii_hex(&current)?,
                "ASCII85Decode" | "A85" => decode_ascii85(&current)?,
                "RunLengthDecode" | "RL" => decode_run_length(&current)?,
                "LZWDecode" | "LZW" => decode_lzw(&current)?,
                "DCTDecode" | "DCT" | "JPXDecode" | "CCITTFaxDecode" | "CCF" => {
                    // An image inside a content stream is not text. Returning
                    // the compressed bytes would only feed binary noise to the
                    // text parser; callers record this as a note instead.
                    return Err(format!("{filter} is an image filter, not text"));
                }
                other => return Err(format!("unsupported stream filter {other}")),
            };
        }
        Ok(current)
    }

    fn apply_predictor(&self, data: &mut Vec<u8>, parms: &Dict) -> std::result::Result<(), String> {
        let predictor = parms.get("Predictor").and_then(Value::as_i64).unwrap_or(1);
        if predictor <= 1 {
            return Ok(());
        }
        let columns = parms
            .get("Columns")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .max(1) as usize;
        let colors = parms
            .get("Colors")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .max(1) as usize;
        let bits = parms
            .get("BitsPerComponent")
            .and_then(Value::as_i64)
            .unwrap_or(8)
            .max(1) as usize;
        let bytes_per_pixel = (colors * bits).div_ceil(8).max(1);
        let row_bytes = (columns * colors * bits).div_ceil(8).max(1);
        if predictor == 2 {
            if bits != 8 {
                return Err("TIFF predictor with bitsPerComponent != 8 is unsupported".into());
            }
            for row in data.chunks_mut(row_bytes) {
                for index in bytes_per_pixel..row.len() {
                    row[index] = row[index].wrapping_add(row[index - bytes_per_pixel]);
                }
            }
            return Ok(());
        }
        // PNG predictors: each row begins with a filter byte.
        let stride = row_bytes + 1;
        let mut out = Vec::with_capacity(data.len());
        let mut previous = vec![0u8; row_bytes];
        for row in data.chunks(stride) {
            if row.len() < stride {
                break;
            }
            let filter = row[0];
            let mut current = row[1..].to_vec();
            match filter {
                0 => {}
                1 => {
                    for index in bytes_per_pixel..current.len() {
                        current[index] =
                            current[index].wrapping_add(current[index - bytes_per_pixel]);
                    }
                }
                2 => {
                    for (index, byte) in current.iter_mut().enumerate() {
                        *byte = byte.wrapping_add(previous[index]);
                    }
                }
                3 => {
                    for index in 0..current.len() {
                        let left = if index >= bytes_per_pixel {
                            current[index - bytes_per_pixel] as u16
                        } else {
                            0
                        };
                        let up = previous[index] as u16;
                        current[index] = current[index].wrapping_add(((left + up) / 2) as u8);
                    }
                }
                4 => {
                    for index in 0..current.len() {
                        let a = if index >= bytes_per_pixel {
                            current[index - bytes_per_pixel] as i16
                        } else {
                            0
                        };
                        let b = previous[index] as i16;
                        let c = if index >= bytes_per_pixel {
                            previous[index - bytes_per_pixel] as i16
                        } else {
                            0
                        };
                        let p = a + b - c;
                        let pa = (p - a).abs();
                        let pb = (p - b).abs();
                        let pc = (p - c).abs();
                        let predicted = if pa <= pb && pa <= pc {
                            a
                        } else if pb <= pc {
                            b
                        } else {
                            c
                        };
                        current[index] = current[index].wrapping_add(predicted as u8);
                    }
                }
                other => return Err(format!("unknown PNG predictor {other}")),
            }
            out.extend_from_slice(&current);
            previous = current;
        }
        *data = out;
        Ok(())
    }
}

struct Page<'a> {
    dict: &'a Dict,
    resources: Option<&'a Value>,
}

fn parse_objects(data: &[u8]) -> HashMap<u32, Value> {
    let mut objects = HashMap::new();
    let mut covered_until = 0usize;
    // Object headers are line-oriented in practice. The regex is byte-based so
    // a binary comment before the first object cannot make it skip the file.
    // The pattern is a constant; if it ever failed to compile, skipping the
    // scan is safer than aborting the whole extraction.
    let Ok(header) = regex::bytes::Regex::new(r"(?m)^[ \t]*[0-9]+[ \t]+[0-9]+[ \t]+obj\b") else {
        return objects;
    };
    for found in header.find_iter(data) {
        if found.start() < covered_until {
            continue;
        }
        let Some((number, value_start)) = read_object_header(&data[found.start()..]) else {
            continue;
        };
        let mut parser = Parser::new(data, found.start() + value_start);
        if let Ok(value) = parser.parse_value(0) {
            covered_until = parser.pos.max(found.start() + value_start);
            objects.insert(number, value);
        }
    }
    objects
}

fn read_object_header(data: &[u8]) -> Option<(u32, usize)> {
    let mut index = 0usize;
    while matches!(data.get(index), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        index += 1;
    }
    let number_start = index;
    while matches!(data.get(index), Some(byte) if byte.is_ascii_digit()) {
        index += 1;
    }
    if index == number_start {
        return None;
    }
    let number = std::str::from_utf8(&data[number_start..index])
        .ok()?
        .parse()
        .ok()?;
    while matches!(data.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    let generation_start = index;
    while matches!(data.get(index), Some(byte) if byte.is_ascii_digit()) {
        index += 1;
    }
    if index == generation_start {
        return None;
    }
    while matches!(data.get(index), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        index += 1;
    }
    if data.get(index..index + 3) != Some(b"obj") {
        return None;
    }
    Some((number, index + 3))
}

fn expand_object_streams(objects: &mut HashMap<u32, Value>) -> std::result::Result<(), PdfError> {
    let streams: Vec<(u32, StreamObj)> = objects
        .iter()
        .filter_map(|(number, value)| {
            let Value::Stream(stream) = value else {
                return None;
            };
            let kind = stream.dict.get("Type").and_then(Value::as_name);
            (kind == Some("ObjStm")).then_some((*number, stream.clone()))
        })
        .collect();
    for (_, stream) in streams {
        let count = stream
            .dict
            .get("N")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        let first = stream
            .dict
            .get("First")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        if count == 0 {
            continue;
        }
        let decoded = match inflate_for_object_stream(&stream) {
            Ok(decoded) => decoded,
            Err(_) => continue,
        };
        if first > decoded.len() {
            continue;
        }
        let mut header = Parser::new(&decoded, 0);
        let mut pairs = Vec::with_capacity(count);
        for _ in 0..count {
            let number = match header.parse_value(0) {
                Ok(Value::Int(number)) if number >= 0 => number as u32,
                _ => break,
            };
            let offset = match header.parse_value(0) {
                Ok(Value::Int(offset)) if offset >= 0 => offset as usize,
                _ => break,
            };
            pairs.push((number, offset));
        }
        for (number, offset) in pairs {
            if objects.contains_key(&number) {
                continue;
            }
            let start = first.saturating_add(offset);
            if start >= decoded.len() {
                continue;
            }
            let mut parser = Parser::new(&decoded, start);
            if let Ok(value) = parser.parse_value(0) {
                objects.insert(number, value);
            }
        }
    }
    Ok(())
}

fn inflate_for_object_stream(stream: &StreamObj) -> std::result::Result<Vec<u8>, String> {
    let filter = stream.dict.get("Filter").and_then(Value::as_name);
    match filter {
        None => Ok(stream.data.clone()),
        Some("FlateDecode" | "Fl") => {
            let mut decoded = Vec::new();
            let mut decoder = ZlibDecoder::new(stream.data.as_slice());
            let mut limited = (&mut decoder).take(MAX_DECODED_STREAM as u64 + 1);
            limited
                .read_to_end(&mut decoded)
                .map_err(|error| error.to_string())?;
            if decoded.len() > MAX_DECODED_STREAM {
                return Err("object stream exceeds the decode budget".into());
            }
            Ok(decoded)
        }
        Some(other) => Err(format!("object stream filter {other} is unsupported")),
    }
}

fn find_trailer(data: &[u8], objects: &HashMap<u32, Value>) -> Option<Dict> {
    let mut trailer = None;
    let mut search = data.len();
    while search > 0 {
        let Some(found) = data[..search]
            .windows(7)
            .rposition(|window| window == b"trailer")
        else {
            break;
        };
        let mut parser = Parser::new(data, found + 7);
        if let Ok(Value::Dict(dict)) = parser.parse_value(0) {
            trailer = Some(dict);
            break;
        }
        search = found;
    }
    if trailer.is_none() {
        for value in objects.values() {
            let Some(dict) = value.dict() else { continue };
            if dict.get("Root").is_some() {
                trailer = Some(dict.clone());
            }
        }
    }
    trailer
}

fn stream_param(params: Option<&Value>, index: usize) -> Option<&Dict> {
    match params {
        Some(Value::Dict(dict)) if index == 0 => Some(dict),
        Some(Value::Array(items)) => items.get(index).and_then(Value::dict),
        _ => None,
    }
}

fn decode_ascii_hex(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut digits = Vec::new();
    for byte in data {
        match byte {
            b'>' => break,
            _ if is_whitespace(*byte) => {}
            _ => match hex_value(*byte) {
                Some(value) => digits.push(value),
                None => return Err(format!("ASCIIHexDecode: invalid digit {:?}", *byte as char)),
            },
        }
    }
    let mut out = Vec::new();
    for pair in digits.chunks(2) {
        out.push(pair[0] * 16 + pair.get(1).copied().unwrap_or(0));
    }
    Ok(out)
}

fn decode_ascii85(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut group = Vec::new();
    let mut index = 0;
    if data.get(..2) == Some(b"<~") {
        index = 2;
    }
    while index < data.len() {
        let byte = data[index];
        index += 1;
        if byte == b'~' {
            break;
        }
        if is_whitespace(byte) {
            continue;
        }
        if byte == b'z' && group.is_empty() {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&byte) {
            return Err(format!("ASCII85Decode: invalid byte {byte:#x}"));
        }
        group.push(byte - b'!');
        if group.len() == 5 {
            let mut value = 0u32;
            for digit in &group {
                value = value * 85 + *digit as u32;
            }
            out.extend_from_slice(&value.to_be_bytes());
            group.clear();
        }
    }
    if !group.is_empty() {
        let count = group.len();
        while group.len() < 5 {
            group.push(84);
        }
        let mut value = 0u32;
        for digit in &group {
            value = value * 85 + *digit as u32;
        }
        out.extend_from_slice(&value.to_be_bytes()[..count - 1]);
    }
    Ok(out)
}

fn decode_run_length(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < data.len() {
        let length = data[index] as usize;
        index += 1;
        match length {
            128 => break,
            0..=127 => {
                let end = index + length + 1;
                if end > data.len() {
                    return Err("RunLengthDecode: truncated literal run".into());
                }
                out.extend_from_slice(&data[index..end]);
                index = end;
            }
            129..=255 => {
                if index >= data.len() {
                    return Err("RunLengthDecode: truncated repeat run".into());
                }
                let byte = data[index];
                index += 1;
                out.extend(std::iter::repeat_n(byte, 257 - length));
            }
            _ => return Err("RunLengthDecode: invalid length byte".into()),
        }
    }
    Ok(out)
}

fn decode_lzw(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    // PDF LZW uses 9..12-bit codes, clear 256, EOD 257, and an early-change
    // flag that is on by default. This is the decoder from the spec, not a
    // general-purpose TIFF decoder.
    let mut out = Vec::new();
    let mut table: Vec<Vec<u8>> = (0..256).map(|byte| vec![byte as u8]).collect();
    table.push(Vec::new());
    table.push(Vec::new());
    let mut width = 9usize;
    let mut bit_buffer = 0u32;
    let mut bits = 0usize;
    let mut previous: Option<usize> = None;
    let mut index = 0usize;
    while index < data.len() || bits >= width {
        while bits < width && index < data.len() {
            bit_buffer = (bit_buffer << 8) | data[index] as u32;
            index += 1;
            bits += 8;
        }
        if bits < width {
            break;
        }
        let code = ((bit_buffer >> (bits - width)) & ((1 << width) - 1)) as usize;
        bits -= width;
        match code {
            256 => {
                table.truncate(258);
                width = 9;
                previous = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let entry = if let Some(bytes) = table.get(code) {
            bytes.clone()
        } else if let Some(previous) = previous {
            let mut bytes = table[previous].clone();
            if let Some(first) = bytes.first().copied() {
                bytes.push(first);
            }
            bytes
        } else {
            return Err("LZWDecode: first code is not in the table".into());
        };
        out.extend_from_slice(&entry);
        if let Some(previous) = previous {
            let mut new = table[previous].clone();
            if let Some(first) = entry.first().copied() {
                new.push(first);
                table.push(new);
            }
        }
        previous = Some(code);
        if table.len() + 1 >= (1 << width) && width < 12 {
            width += 1;
        }
    }
    Ok(out)
}

struct Sink {
    text: String,
    chars: usize,
    pending_space: bool,
    limit: usize,
    truncated: bool,
}

impl Sink {
    fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            chars: 0,
            pending_space: false,
            limit,
            truncated: false,
        }
    }

    fn push_str(&mut self, value: &str) {
        for ch in value.chars() {
            if self.chars >= self.limit {
                self.truncated = true;
                return;
            }
            if ch.is_whitespace() {
                if self.chars > 0 && !self.text.ends_with('\n') {
                    self.pending_space = true;
                }
                continue;
            }
            if self.pending_space {
                if self.chars > 0 && !self.text.ends_with('\n') {
                    self.text.push(' ');
                    self.chars += 1;
                }
                self.pending_space = false;
            }
            self.text.push(ch);
            self.chars += 1;
        }
    }

    fn space(&mut self) {
        if self.chars > 0 && !self.text.ends_with('\n') {
            self.pending_space = true;
        }
    }

    fn newline(&mut self) {
        while self.text.ends_with(' ') {
            self.text.pop();
            self.chars = self.chars.saturating_sub(1);
        }
        self.pending_space = false;
        if self.chars > 0 && !self.text.ends_with('\n') {
            self.text.push('\n');
            self.chars += 1;
        }
    }

    fn finish(mut self) -> String {
        while self.text.ends_with(' ') || self.text.ends_with('\n') {
            self.text.pop();
        }
        self.text
    }
}

#[derive(Default)]
struct Font {
    cmap: Option<CMap>,
    two_byte: bool,
}

impl Font {
    fn decode(&self, bytes: &[u8]) -> String {
        if let Some(cmap) = &self.cmap {
            let decoded = cmap.decode(bytes);
            if !decoded.is_empty() {
                return decoded;
            }
        }
        if self.two_byte {
            return utf16be_lossy(bytes);
        }
        bytes
            .iter()
            .map(|byte| {
                if *byte >= 32 || *byte == b'\n' || *byte == b'\t' {
                    *byte as char
                } else {
                    ' '
                }
            })
            .collect()
    }
}

#[derive(Clone)]
struct CMap {
    map: HashMap<Vec<u8>, String>,
    lengths: Vec<usize>,
}

impl CMap {
    fn parse(bytes: &[u8]) -> Self {
        let tokens = cmap_tokens(bytes);
        let mut map = HashMap::new();
        let mut lengths = BTreeSet::new();
        let mut index = 0usize;
        while index < tokens.len() {
            let word = match &tokens[index] {
                CMapToken::Word(word) => word.as_str(),
                _ => {
                    index += 1;
                    continue;
                }
            };
            match word {
                "begincodespacerange" => {
                    index += 1;
                    while index + 1 < tokens.len()
                        && !matches!(&tokens[index], CMapToken::Word(word) if word == "endcodespacerange")
                    {
                        if let (CMapToken::Hex(low), CMapToken::Hex(_high)) =
                            (&tokens[index], &tokens[index + 1])
                        {
                            lengths.insert(low.len());
                            index += 2;
                        } else {
                            index += 1;
                        }
                    }
                    index += 1;
                }
                "beginbfchar" => {
                    index += 1;
                    while index + 1 < tokens.len()
                        && !matches!(&tokens[index], CMapToken::Word(word) if word == "endbfchar")
                    {
                        if let (CMapToken::Hex(source), CMapToken::Hex(target)) =
                            (&tokens[index], &tokens[index + 1])
                        {
                            let decoded = utf16be_lossy(target);
                            if !decoded.is_empty() {
                                lengths.insert(source.len());
                                map.insert(source.clone(), decoded);
                            }
                            index += 2;
                        } else {
                            index += 1;
                        }
                    }
                    index += 1;
                }
                "beginbfrange" => {
                    index += 1;
                    while index < tokens.len()
                        && !matches!(&tokens[index], CMapToken::Word(word) if word == "endbfrange")
                    {
                        let (Some(CMapToken::Hex(low)), Some(CMapToken::Hex(high))) =
                            (tokens.get(index), tokens.get(index + 1))
                        else {
                            index += 1;
                            continue;
                        };
                        index += 2;
                        let mut targets = Vec::new();
                        if matches!(tokens.get(index), Some(CMapToken::LBracket)) {
                            index += 1;
                            while let Some(CMapToken::Hex(target)) = tokens.get(index) {
                                targets.push(target.clone());
                                index += 1;
                            }
                            if matches!(tokens.get(index), Some(CMapToken::RBracket)) {
                                index += 1;
                            }
                        } else if let Some(CMapToken::Hex(target)) = tokens.get(index) {
                            targets.push(target.clone());
                            index += 1;
                        }
                        if targets.is_empty() {
                            continue;
                        }
                        let low_value = bytes_to_u32(low);
                        let high_value = bytes_to_u32(high);
                        if high_value < low_value || high_value - low_value > 65_535 {
                            continue;
                        }
                        for offset in 0..=(high_value - low_value) {
                            let source = u32_to_bytes(low_value + offset, low.len());
                            let target = if targets.len() == 1 {
                                increment_utf16(&targets[0], offset)
                            } else {
                                targets
                                    .get(offset as usize)
                                    .map(|target| utf16be_lossy(target))
                                    .unwrap_or_default()
                            };
                            if !target.is_empty() {
                                lengths.insert(source.len());
                                map.insert(source, target);
                            }
                        }
                    }
                    index += 1;
                }
                _ => index += 1,
            }
        }
        let mut lengths: Vec<usize> = lengths.into_iter().filter(|len| *len > 0).collect();
        lengths.sort_unstable_by(|a, b| b.cmp(a));
        Self { map, lengths }
    }

    fn decode(&self, bytes: &[u8]) -> String {
        if self.map.is_empty() {
            return String::new();
        }
        let lengths = if self.lengths.is_empty() {
            vec![1]
        } else {
            self.lengths.clone()
        };
        let mut out = String::new();
        let mut index = 0usize;
        while index < bytes.len() {
            let mut matched = None;
            for length in &lengths {
                if index + length <= bytes.len() {
                    if let Some(value) = self.map.get(&bytes[index..index + length]) {
                        matched = Some((*length, value));
                        break;
                    }
                }
            }
            match matched {
                Some((length, value)) => {
                    out.push_str(value);
                    index += length;
                }
                None => {
                    // A code outside the CMap is usually a glyph the producer
                    // did not map. Skipping one byte keeps the next code aligned
                    // without inventing a character.
                    index += 1;
                }
            }
        }
        out
    }
}

enum CMapToken {
    Hex(Vec<u8>),
    Word(String),
    LBracket,
    RBracket,
}

fn cmap_tokens(bytes: &[u8]) -> Vec<CMapToken> {
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if is_whitespace(byte) {
            index += 1;
            continue;
        }
        if byte == b'%' {
            while index < bytes.len() && !matches!(bytes[index], b'\r' | b'\n') {
                index += 1;
            }
            continue;
        }
        match byte {
            b'<' if bytes.get(index + 1) != Some(&b'<') => {
                index += 1;
                let mut digits = Vec::new();
                while index < bytes.len() && bytes[index] != b'>' {
                    if let Some(value) = hex_value(bytes[index]) {
                        digits.push(value);
                    }
                    index += 1;
                }
                index += 1;
                let mut out = Vec::new();
                for pair in digits.chunks(2) {
                    out.push(pair[0] * 16 + pair.get(1).copied().unwrap_or(0));
                }
                tokens.push(CMapToken::Hex(out));
            }
            b'[' => {
                tokens.push(CMapToken::LBracket);
                index += 1;
            }
            b']' => {
                tokens.push(CMapToken::RBracket);
                index += 1;
            }
            _ => {
                let start = index;
                while index < bytes.len()
                    && !is_whitespace(bytes[index])
                    && !matches!(bytes[index], b'<' | b'>' | b'[' | b']' | b'%')
                {
                    index += 1;
                }
                if index == start {
                    index += 1;
                } else {
                    tokens.push(CMapToken::Word(
                        String::from_utf8_lossy(&bytes[start..index]).into_owned(),
                    ));
                }
            }
        }
    }
    tokens
}

fn bytes_to_u32(bytes: &[u8]) -> u32 {
    let mut value = 0u32;
    for byte in bytes.iter().take(4) {
        value = (value << 8) | *byte as u32;
    }
    value
}

fn u32_to_bytes(value: u32, length: usize) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    bytes[4 - length.min(4)..].to_vec()
}

fn increment_utf16(bytes: &[u8], delta: u32) -> String {
    let mut units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    if let Some(last) = units.last_mut() {
        *last = last.saturating_add(delta as u16);
    }
    String::from_utf16_lossy(&units)
}

fn utf16be_lossy(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    let units = if units.first() == Some(&0xFEFF) {
        &units[1..]
    } else {
        &units[..]
    };
    String::from_utf16_lossy(units)
}

fn decode_pdf_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        utf16be_lossy(&bytes[2..])
    } else {
        bytes
            .iter()
            .map(|byte| if *byte >= 32 { *byte as char } else { ' ' })
            .collect()
    }
}

struct ContentRunner<'a, 'b> {
    pdf: &'a Pdf,
    sink: &'b mut Sink,
    notes: &'b mut Vec<String>,
    page: usize,
}

impl ContentRunner<'_, '_> {
    fn run(&mut self, data: &[u8], resources: Option<&Value>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let fonts = self.pdf.fonts(resources);
        let xobjects = self.pdf.xobjects(resources);
        let mut parser = Parser::new(data, 0);
        let mut operands: Vec<Value> = Vec::new();
        let mut font = Font::default();
        let mut font_size = 12.0f64;
        let mut line_has_text = false;
        loop {
            parser.skip_ws();
            if parser.eof() {
                break;
            }
            let token = match next_content_token(&mut parser) {
                Some(token) => token,
                None => break,
            };
            match token {
                ContentToken::Value(value) => operands.push(value),
                ContentToken::Op(op) => {
                    match op.as_str() {
                        "Tf" => {
                            if let Some(Value::Name(name)) = operands.first() {
                                if let Some(found) = fonts.get(name) {
                                    font = Font {
                                        cmap: found.cmap.clone(),
                                        two_byte: found.two_byte,
                                    };
                                }
                            }
                            if let Some(size) = operands.get(1).and_then(Value::as_f64) {
                                if size > 0.0 {
                                    font_size = size;
                                }
                            }
                        }
                        "Tj" => {
                            if let Some(Value::Str(bytes)) = operands.last() {
                                self.sink.push_str(&font.decode(bytes));
                                line_has_text = true;
                            }
                        }
                        "TJ" => {
                            if let Some(Value::Array(items)) = operands.last() {
                                for item in items {
                                    match item {
                                        Value::Str(bytes) => {
                                            self.sink.push_str(&font.decode(bytes));
                                            line_has_text = true;
                                        }
                                        // A space is roughly a quarter of an em
                                        // in the fonts PDFs actually use. A
                                        // smaller adjustment is kerning; treating
                                        // it as a space splits words such as
                                        // "H" into "Hear th".
                                        Value::Int(adjust) if *adjust <= -200 => self.sink.space(),
                                        Value::Real(adjust) if *adjust <= -200.0 => {
                                            self.sink.space()
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "'" => {
                            self.sink.newline();
                            line_has_text = false;
                            if let Some(Value::Str(bytes)) = operands.last() {
                                self.sink.push_str(&font.decode(bytes));
                                line_has_text = true;
                            }
                        }
                        "\"" => {
                            self.sink.newline();
                            line_has_text = false;
                            if let Some(Value::Str(bytes)) = operands.last() {
                                self.sink.push_str(&font.decode(bytes));
                                line_has_text = true;
                            }
                        }
                        "Td" | "TD" => {
                            let tx = operands.first().and_then(Value::as_f64).unwrap_or(0.0);
                            let ty = operands.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                            if ty.abs() > 0.01 {
                                self.sink.newline();
                                line_has_text = false;
                            } else if tx > 0.01 && tx < font_size * 0.35 {
                                // Chrome splits a word at an arbitrary glyph
                                // boundary and advances by that glyph run's
                                // width. Only a movement narrower than a space
                                // is evidence of an actual word gap; anything
                                // wider is just the next run of the same word.
                                self.sink.space();
                            }
                        }
                        "T*" => {
                            self.sink.newline();
                            line_has_text = false;
                        }
                        "Tm" => {
                            if line_has_text {
                                self.sink.newline();
                                line_has_text = false;
                            }
                        }
                        "BT" => {
                            if line_has_text {
                                self.sink.newline();
                                line_has_text = false;
                            }
                        }
                        "ET" => {
                            self.sink.newline();
                            line_has_text = false;
                        }
                        "Do" => {
                            if depth < MAX_DEPTH {
                                if let Some(Value::Name(name)) = operands.last() {
                                    if let Some(stream) = xobjects.get(name) {
                                        let decoded =
                                            self.pdf.decode_stream(&stream.dict, &stream.data);
                                        let child = stream.dict.get("Resources").cloned();
                                        match decoded {
                                            Ok(decoded) => {
                                                self.run(
                                                    &decoded,
                                                    child.as_ref().or(resources),
                                                    depth + 1,
                                                );
                                            }
                                            Err(error) => self.notes.push(format!(
                                                "page {}: form XObject {name:?} not decoded: {error}",
                                                self.page
                                            )),
                                        }
                                    }
                                }
                            }
                        }
                        "BI" => skip_inline_image(&mut parser),
                        _ => {}
                    }
                    operands.clear();
                }
            }
        }
    }
}

enum ContentToken {
    Value(Value),
    Op(String),
}

fn next_content_token(parser: &mut Parser<'_>) -> Option<ContentToken> {
    parser.skip_ws();
    if parser.eof() {
        return None;
    }
    let byte = parser.peek()?;
    if matches!(
        byte,
        b'(' | b'<' | b'[' | b'/' | b'0'..=b'9' | b'+' | b'-' | b'.'
    ) {
        match parser.parse_value(0) {
            Ok(value) => return Some(ContentToken::Value(value)),
            Err(_) => {
                parser.pos += 1;
                return Some(ContentToken::Op((byte as char).to_string()));
            }
        }
    }
    let start = parser.pos;
    while let Some(byte) = parser.peek() {
        if is_whitespace(byte)
            || matches!(byte, b'[' | b']' | b'(' | b')' | b'<' | b'>' | b'/' | b'%')
        {
            break;
        }
        parser.pos += 1;
    }
    if parser.pos == start {
        parser.pos += 1;
        return Some(ContentToken::Op((byte as char).to_string()));
    }
    Some(ContentToken::Op(
        String::from_utf8_lossy(&parser.data[start..parser.pos]).into_owned(),
    ))
}

fn skip_inline_image(parser: &mut Parser<'_>) {
    let data = parser.data;
    let mut index = parser.pos;
    // Find `ID` as a token, then the matching `EI`. Inline image bytes are
    // arbitrary, so this is a scan with word boundaries, not a parse.
    while index + 1 < data.len() {
        if &data[index..index + 2] == b"ID"
            && (index == 0 || is_whitespace(data[index - 1]))
            && (index + 2 >= data.len() || is_whitespace(data[index + 2]))
        {
            index += 2;
            break;
        }
        index += 1;
    }
    while index + 1 < data.len() {
        if &data[index..index + 2] == b"EI"
            && (index == 0 || is_whitespace(data[index - 1]))
            && (index + 2 >= data.len() || is_whitespace(data[index + 2]))
        {
            parser.pos = index + 2;
            return;
        }
        index += 1;
    }
    parser.pos = data.len();
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE_PDF: &str = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
5 0 obj << >> stream\n\
BT /F1 12 Tf 72 720 Td (Hello PDF) Tj ET\n\
endstream endobj\n\
9 0 obj << /Title <FEFF4F60597D> >> endobj\n\
trailer << /Root 1 0 R /Info 9 0 R >>\n\
%%EOF\n";

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-read-pdf-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        dir
    }

    fn call(dir: &std::path::Path, path: &str) -> Call {
        call_with(dir, json!({"path": path}))
    }

    fn call_with(dir: &std::path::Path, args: serde_json::Value) -> Call {
        Call::new("c1", "read_pdf", args, dir.to_string_lossy().to_string())
    }

    #[test]
    fn a_simple_pdf_yields_its_text_and_metadata() {
        let dir = scratch("simple");
        fs::write(dir.join("hello.pdf"), SIMPLE_PDF).expect("write");
        let result = ReadPdfTool.call(call(&dir, "hello.pdf"));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("Hello PDF"), "{}", result.output);
        assert!(result.output.contains("— 你好"), "{}", result.output);
        assert_eq!(result.meta.get("pageCount").unwrap(), &json!(1));
        assert_eq!(result.meta.get("textChars").unwrap(), &json!(9));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_max_chars_budget_truncates_and_says_so() {
        let dir = scratch("budget");
        fs::write(dir.join("hello.pdf"), SIMPLE_PDF).expect("write");
        let result = ReadPdfTool.call(call_with(
            &dir,
            json!({"path": "hello.pdf", "max_chars": 5}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("truncated").unwrap(), &json!(true));
        assert!(result.output.contains("truncated"), "{}", result.output);
        assert!(!result.output.contains("Hello PDF"), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_page_selection_reads_only_the_chosen_page() {
        let dir = scratch("multi");
        let pdf = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >> endobj\n\
5 0 obj << >> stream\nBT /F1 12 Tf 72 720 Td (First page) Tj ET\nendstream endobj\n\
6 0 obj << >> stream\nBT /F1 12 Tf 72 720 Td (Second page) Tj ET\nendstream endobj\n\
7 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n\
trailer << /Root 1 0 R >>\n";
        fs::write(dir.join("two.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call_with(&dir, json!({"path": "two.pdf", "pages": "2"})));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("Second page"), "{}", result.output);
        assert!(!result.output.contains("First page"), "{}", result.output);
        assert_eq!(result.meta.get("pageCount").unwrap(), &json!(2));
        assert_eq!(result.meta.get("selectedPages").unwrap(), &json!([2]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_page_inside_an_object_stream_is_found() {
        let dir = scratch("objstm");
        let body = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 6 0 R >> >> /Contents 4 0 R >>";
        let object_stream = format!("3 0 {body}");
        let pdf = format!(
            "%PDF-1.5\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
4 0 obj << >> stream\nBT /F1 12 Tf 72 720 Td (From an object stream) Tj ET\nendstream endobj\n\
5 0 obj << /Type /ObjStm /N 1 /First 4 /Length {} >> stream\n{}\nendstream endobj\n\
6 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n\
trailer << /Root 1 0 R >>\n",
            object_stream.len(),
            object_stream
        );
        fs::write(dir.join("objstm.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call(&dir, "objstm.pdf"));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("From an object stream"),
            "{}",
            result.output
        );
        assert_eq!(result.meta.get("pageCount").unwrap(), &json!(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs H_AGENT_PDF_FIXTURE pointing at a real PDF"]
    fn a_real_pdf_fixture_reads_cleanly() {
        let path = std::env::var("H_AGENT_PDF_FIXTURE").expect("H_AGENT_PDF_FIXTURE");
        let path = std::path::PathBuf::from(path);
        let dir = path.parent().expect("fixture parent").to_path_buf();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let result = ReadPdfTool.call(call(&dir, &name));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result
                .meta
                .get("textChars")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                > 0,
            "{}",
            result.output
        );
        println!("{}", result.output);
    }

    #[test]
    fn a_page_selection_is_one_based_and_checked() {
        assert_eq!(parse_page_selection(Some("1"), 3).unwrap(), vec![0]);
        assert_eq!(parse_page_selection(Some("2-3"), 3).unwrap(), vec![1, 2]);
        assert_eq!(parse_page_selection(Some("3,1"), 3).unwrap(), vec![2, 0]);
        assert!(parse_page_selection(Some("0"), 3).is_err());
        assert!(parse_page_selection(Some("4"), 3).is_err());
        assert!(parse_page_selection(Some("3-2"), 3).is_err());
        assert!(parse_page_selection(Some("1,,2"), 3).is_err());
    }

    #[test]
    fn a_non_pdf_is_refused_with_a_usable_next_step() {
        let dir = scratch("text");
        fs::write(dir.join("notes.txt"), b"not a pdf").expect("write");
        let result = ReadPdfTool.call(call(&dir, "notes.txt"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BINARY);
        assert!(result.output.contains("use fs_read for text"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_encrypted_pdf_is_refused_instead_of_decoded() {
        let dir = scratch("encrypted");
        let pdf = SIMPLE_PDF.replace(
            "trailer << /Root 1 0 R /Info 9 0 R >>",
            "trailer << /Root 1 0 R /Info 9 0 R /Encrypt 9 0 R >>",
        );
        fs::write(dir.join("locked.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call(&dir, "locked.pdf"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_PDF_ENCRYPTED);
        assert!(result.output.contains("does not decrypt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_outside_the_workspace_is_refused_before_it_is_opened() {
        let dir = scratch("outside");
        let result = ReadPdfTool.call(call(&dir, "../elsewhere.pdf"));
        assert!(result.is_error);
        assert_eq!(result.code, crate::contract::CODE_OUTSIDE_WORKSPACE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scanned_pdf_says_it_has_no_text_instead_of_returning_an_empty_success() {
        let dir = scratch("scan");
        let pdf = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >> endobj\n\
4 0 obj << /Length 0 >> stream\n\
endstream endobj\n\
trailer << /Root 1 0 R >>\n";
        fs::write(dir.join("scan.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call(&dir, "scan.pdf"));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("No extractable text"),
            "{}",
            result.output
        );
        assert_eq!(result.meta.get("likelyScanned").unwrap(), &json!(true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_to_unicode_cmap_decodes_a_type0_font() {
        let dir = scratch("cmap");
        let content = "BT /F1 12 Tf 72 720 Td <0001> Tj ET";
        let pdf = format!(
            "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Font /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [] /ToUnicode 6 0 R >> endobj\n\
5 0 obj << /Length {} >> stream\n{}\nendstream endobj\n\
6 0 obj << >> stream\n\
/CIDInit /ProcSet findresource begin\n\
12 dict begin begincmap\n\
1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
1 beginbfchar <0001> <4F60> endbfchar\n\
endcmap end end\n\
endstream endobj\n\
trailer << /Root 1 0 R >>\n",
            content.len(),
            content
        );
        fs::write(dir.join("zh.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call(&dir, "zh.pdf"));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains('你'), "{}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flate_content_stream_is_inflated() {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        let content = b"BT /F1 12 Tf 72 720 Td (Compressed hello) Tj ET";
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut pdf = format!(
            "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n\
5 0 obj << /Length {} /Filter /FlateDecode >> stream\n\
",
            compressed.len()
        )
        .into_bytes();
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n");
        let dir = scratch("flate");
        fs::write(dir.join("flate.pdf"), pdf).expect("write");
        let result = ReadPdfTool.call(call(&dir, "flate.pdf"));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("Compressed hello"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
