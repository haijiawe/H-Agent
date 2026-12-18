//! Static asset path checks, MIME types, and gzip. A child module so it can
//! use the parent's private `Request`/`Response` types.

use super::*;

/// Reject `..` and absolute-looking segments so a static request cannot leave
/// its root, while keeping normal nested paths intact.
pub(super) fn clean_static_path(relative: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

pub(super) fn safe_static_file(root: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        // A colon is how Windows spells a drive-relative path (`C:..`), and
        // `\` is its separator. Neither is a static asset name on any platform.
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('\\')
            || part.contains(':')
        {
            return None;
        }
        path.push(part);
    }
    let root = fs::canonicalize(root).ok()?;
    let target = fs::canonicalize(&path).ok()?;
    if target.starts_with(&root) && target.is_file() {
        Some(target)
    } else {
        None
    }
}

pub(super) fn shell_bytes(root: &Path) -> Vec<u8> {
    fs::read(root.join("index.html")).unwrap_or_default()
}

/// Whether the client said it accepts gzip.
///
/// Deliberately exact: `gzip` as a token, not a substring — `gzip;q=0` refuses it,
/// and a header that merely mentions gzip in another token is not consent. `*` is
/// not treated as consent either: a proxy that accepts anything is not the same as
/// a browser that asked for this encoding, and guessing wrong makes every response
/// unreadable to a client that did not want it.
pub(super) fn accepts_gzip(request: &Request) -> bool {
    let Some(header) = request.header("Accept-Encoding") else {
        return false;
    };
    header.split(',').any(|part| {
        let mut fields = part.split(';');
        let token = fields.next().unwrap_or("").trim();
        if !token.eq_ignore_ascii_case("gzip") {
            return false;
        }
        // `q=0` is an explicit refusal of gzip. Any other q is acceptance.
        !fields.any(|field| {
            let field = field.trim();
            field.eq_ignore_ascii_case("q=0")
                || field.eq_ignore_ascii_case("q=0.0")
                || field.eq_ignore_ascii_case("q=0.00")
                || field.eq_ignore_ascii_case("q=0.000")
        })
    })
}

/// Compress a static body when the client asked for gzip and it is worth it.
///
/// Only static assets go through here. API responses stay uncompressed on purpose:
/// they are small, they are read while debugging, and a compressed JSON error is a
/// worse experience than a slightly larger one.
///
/// A body that does not shrink is sent as-is with no `Content-Encoding`: claiming
/// gzip for bytes that grew would make every client decompress to the same size and
/// would lie about what happened. `Vary` is always sent, including on the
/// uncompressed path, because a cache that saw only one variant would serve gzip to
/// a client that cannot read it.
pub(super) fn maybe_gzip(request: &Request, response: Response) -> Response {
    let wanted = accepts_gzip(request);
    let response = response.header("Vary", "Accept-Encoding");
    if !wanted || response.body.is_empty() {
        return response;
    }
    let mut encoder = flate2::bufread::GzEncoder::new(
        std::io::Cursor::new(response.body.as_slice()),
        flate2::Compression::fast(),
    );
    let mut compressed = Vec::new();
    if std::io::Read::read_to_end(&mut encoder, &mut compressed).is_err() {
        // Compression is an optimisation. Failing it must not fail the request, so
        // the original bytes go out unchanged and the header says so.
        return response;
    }
    if compressed.len() >= response.body.len() {
        return response;
    }
    Response {
        status: response.status,
        headers: response.headers,
        body: compressed,
    }
    .header("Content-Encoding", "gzip")
}

pub(super) fn static_response(name: &str, body: Vec<u8>, head_only: bool) -> Response {
    let content_type = if name.ends_with(".html") || name.is_empty() || !name.contains('.') {
        "text/html; charset=utf-8"
    } else if name.ends_with(".js") || name.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if name.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if name.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if name.ends_with(".svg") {
        "image/svg+xml"
    } else if name.ends_with(".png") {
        "image/png"
    } else if name.ends_with(".ico") {
        "image/x-icon"
    } else if name.ends_with(".woff2") {
        "font/woff2"
    } else {
        "application/octet-stream"
    };
    let response = Response::new(200, if head_only { Vec::new() } else { body })
        .header("Content-Type", content_type)
        .header("X-Content-Type-Options", "nosniff");
    if content_type.starts_with("text/html") {
        // The shell is never embedded; the CSP directives here do not constrain
        // scripts or styles, so they cannot break the SPA, but they close the
        // clickjacking and plugin/base-URL holes that X-Frame-Options alone
        // does not cover on newer browsers.
        return response.header("X-Frame-Options", "DENY").header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' ws: wss:; worker-src 'self' blob:; frame-src 'self' http: https:; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'self'; object-src 'none'",
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "h-agent-static-assets-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch");
        root
    }

    #[test]
    fn the_shell_refuses_to_be_framed_and_sniffs_nothing() {
        let response = static_response("index.html", b"<!doctype html>".to_vec(), false);
        let header = |name: &str| {
            response
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(header("X-Frame-Options"), Some("DENY"));
        assert_eq!(header("X-Content-Type-Options"), Some("nosniff"));
        assert!(header("Content-Security-Policy").is_some_and(|value| {
            value.contains("default-src 'self'")
                && value.contains("script-src 'self'")
                && value.contains("frame-ancestors 'none'")
        }));
    }

    #[test]
    fn an_asset_gets_nosniff_without_a_frame_policy() {
        let response = static_response("app.js", b"export {}".to_vec(), false);
        let header = |name: &str| {
            response
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(header("X-Content-Type-Options"), Some("nosniff"));
        assert_eq!(header("X-Frame-Options"), None);
    }

    #[test]
    fn a_windows_drive_relative_path_is_not_a_static_asset() {
        let root = scratch("drive-relative");
        fs::write(root.join("index.html"), "shell").expect("index");
        assert_eq!(safe_static_file(&root, "C:../secret.txt"), None);
        assert_eq!(safe_static_file(&root, "C:/Windows/win.ini"), None);
        assert_eq!(
            safe_static_file(&root, "index.html"),
            Some(fs::canonicalize(root.join("index.html")).expect("canonical"))
        );
        let _ = fs::remove_dir_all(root);
    }
}
