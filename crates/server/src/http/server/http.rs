//! HTTP/1.1 wire types, parser, failures, and response helpers.

use super::*;

// ---------------------------------------------------------------------------
// HTTP/1.1 wire types. One request per connection: the extra connection setup
// is cheaper than keeping a reader alive across an upgrade, and "Connection:
// close" is explicit on every response so clients never guess.
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) query: HashMap<String, String>,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    pub(super) fn query(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
}

#[derive(Debug)]
pub(super) struct Response {
    pub(super) status: u16,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
}

impl Response {
    pub(super) fn new(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
        }
    }
    pub(super) fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }
    pub(super) fn json(status: u16, value: &impl Serialize) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => {
                Self::new(status, body).header("Content-Type", "application/json; charset=utf-8")
            }
            Err(_) => error_response(500, code::INTERNAL, "could not encode response", None, None),
        }
    }
    pub(super) fn write_to(&self, stream: &mut TcpStream) -> io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            self.status,
            reason_phrase(self.status)
        );
        let mut has_protocol = false;
        for (name, value) in &self.headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
            if name.eq_ignore_ascii_case(HEADER_VERSION) {
                has_protocol = true;
            }
        }
        // Every response, including static and pre-auth failures, advertises
        // the wire version. Clients use it to tell a proxy error from us.
        if !has_protocol {
            head.push_str(HEADER_VERSION);
            head.push_str(": 1\r\n");
        }
        head.push_str("Content-Length: ");
        head.push_str(&self.body.len().to_string());
        head.push_str("\r\nConnection: close\r\n\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

pub(super) fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        428 => "Precondition Required",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

pub(super) fn read_request(stream: &mut TcpStream) -> io::Result<Request> {
    let mut raw = Vec::with_capacity(4096);
    let mut buffer = [0u8; 8192];
    let header_end = loop {
        if let Some(index) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break index + 4;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request header too large",
            ));
        }
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed before headers",
            ));
        }
        raw.extend_from_slice(&buffer[..read]);
    };

    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let _version = parts.next().unwrap_or_default();
    if method.is_empty() || target.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed request line",
        ));
    }

    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    let mut query = HashMap::new();
    let path = match target.split_once('?') {
        Some((path, raw_query)) => {
            for pair in raw_query.split('&') {
                if let Some((key, value)) = pair.split_once('=') {
                    query.insert(percent_decode(key), percent_decode(value));
                }
            }
            path.to_string()
        }
        None => target.clone(),
    };

    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read]);
        if body.len() > MAX_BODY + 1 {
            break;
        }
    }
    body.truncate(content_length.min(body.len()));
    // A short body is not a smaller request: the client promised
    // `content_length` bytes and closed first. Returning the prefix would let
    // dispatch act on a request the peer never finished. Oversized bodies are
    // left for the route, which answers 413 with a body-specific message.
    if content_length <= MAX_BODY && body.len() < content_length {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "request body shorter than Content-Length",
        ));
    }
    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

pub(super) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
            {
                out.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(super) struct ApiFailure {
    pub(super) status: u16,
    pub(super) code: &'static str,
    pub(super) message: String,
    pub(super) details: Option<Value>,
    pub(super) allow: Option<&'static str>,
    pub(super) retry_after: Option<u64>,
}

impl ApiFailure {
    pub(super) fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
            allow: None,
            retry_after: None,
        }
    }
    pub(super) fn bad(message: impl Into<String>) -> Self {
        Self::new(400, code::BAD_REQUEST, message)
    }
    pub(super) fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
    pub(super) fn allowed(mut self, allow: &'static str) -> Self {
        self.allow = Some(allow);
        self
    }
    /// `Retry-After` in seconds, rounded up and never below one: a client told
    /// to wait `0` seconds would retry immediately and be refused again.
    pub(super) fn retry_after(mut self, wait: Duration) -> Self {
        let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        self.retry_after = Some(secs.max(1));
        self
    }
    pub(super) fn into_response(self) -> Response {
        let body = ErrorResponse {
            error: APIError {
                code: self.code.to_string(),
                message: self.message,
                details: self.details,
            },
        };
        let mut response = Response::json(self.status, &body);
        if let Some(allow) = self.allow {
            response = response.header("Allow", allow);
        }
        if let Some(secs) = self.retry_after {
            response = response.header("Retry-After", secs.to_string());
        }
        response
    }
}

pub(super) type ApiResult<T> = std::result::Result<T, ApiFailure>;

pub(super) fn error_response(
    status: u16,
    code: &str,
    message: &str,
    details: Option<Value>,
    allow: Option<&str>,
) -> Response {
    let body = ErrorResponse {
        error: APIError {
            code: code.to_string(),
            message: message.to_string(),
            details,
        },
    };
    let mut response = Response::json(status, &body);
    if let Some(allow) = allow {
        response = response.header("Allow", allow);
    }
    response
}

pub(super) fn method_not_allowed(allow: &'static str) -> ApiFailure {
    ApiFailure::new(405, code::METHOD_NOT_ALLOWED, "method not allowed").allowed(allow)
}
