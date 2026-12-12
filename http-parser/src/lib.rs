//! Minimal HTTP/1.1 reader and writer. No JSON, no sockets, no processes.

use std::fmt;
use std::io::{self, BufRead, Read};

pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum ParseError {
    Malformed(String),
    HeadersTooLarge,
    BodyTooLarge,
    ChunkedUnsupported,
    Io(io::Error),
}

impl ParseError {
    pub fn status(&self) -> u16 {
        match self {
            ParseError::Malformed(_) | ParseError::Io(_) => 400,
            ParseError::HeadersTooLarge => 431,
            ParseError::BodyTooLarge => 413,
            ParseError::ChunkedUnsupported => 501,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Malformed(m) => write!(f, "malformed message: {m}"),
            ParseError::HeadersTooLarge => write!(f, "headers too large"),
            ParseError::BodyTooLarge => write!(f, "body too large"),
            ParseError::ChunkedUnsupported => write!(f, "chunked bodies are not supported"),
            ParseError::Io(e) => write!(f, "i/o error: {e}"),
        }
    }
}

impl std::error::Error for ParseError {}

fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn set(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    if let Some(h) = headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
        h.1 = value.to_string();
    } else {
        headers.push((name.to_string(), value.to_string()));
    }
}

fn write_headers(out: &mut Vec<u8>, headers: &[(String, String)], body_len: usize) {
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("transfer-encoding") {
            continue;
        }
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("Content-Length: {body_len}\r\n\r\n").as_bytes());
}

impl Request {
    pub fn new(method: &str, target: &str) -> Request {
        Request {
            method: method.to_string(),
            target: target.to_string(),
            version: "HTTP/1.1".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    pub fn query(&self) -> Option<&str> {
        self.target.split_once('?').map(|(_, q)| q)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        find(&self.headers, name)
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        set(&mut self.headers, name, value);
    }

    pub fn remove_header(&mut self, name: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("{} {} HTTP/1.1\r\n", self.method, self.target).into_bytes();
        write_headers(&mut out, &self.headers, self.body.len());
        out.extend_from_slice(&self.body);
        out
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

impl Response {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            reason: reason_phrase(status).to_string(),
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        find(&self.headers, name)
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        set(&mut self.headers, name, value);
    }

    pub fn remove_header(&mut self, name: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {} {}\r\n", self.status, self.reason).into_bytes();
        write_headers(&mut out, &self.headers, self.body.len());
        out.extend_from_slice(&self.body);
        out
    }
}

/// Reads one line (without its line ending), spending from `budget`.
/// `Ok(None)` means EOF before any byte.
fn read_line<R: BufRead>(r: &mut R, budget: &mut usize) -> Result<Option<String>, ParseError> {
    let mut buf = Vec::new();
    // Read at most budget + 1 bytes so an endless line cannot grow memory.
    let n = r
        .by_ref()
        .take(*budget as u64 + 1)
        .read_until(b'\n', &mut buf)
        .map_err(ParseError::Io)?;
    if n == 0 {
        return Ok(None);
    }
    if n > *budget {
        return Err(ParseError::HeadersTooLarge);
    }
    if buf.last() != Some(&b'\n') {
        return Err(ParseError::Malformed("unexpected end of headers".into()));
    }
    *budget -= n;
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| ParseError::Malformed("header is not valid utf-8".into()))
}

/// RFC 9110 token: what a method or header name may be made of.
fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A request target Go's `url.ParseRequestURI` will also accept: no control
/// characters and every `%` followed by two hex digits.
fn valid_target(t: &str) -> bool {
    let b = t.as_bytes();
    if b.iter().any(|&c| c < 0x20 || c == 0x7f) {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            match b.get(i + 1..i + 3) {
                Some(h) if h.iter().all(u8::is_ascii_hexdigit) => i += 3,
                _ => return false,
            }
        } else {
            i += 1;
        }
    }
    true
}

fn count(headers: &[(String, String)], name: &str) -> usize {
    headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).count()
}

/// Reads the first line and the header block. `Ok(None)` is a clean EOF.
fn read_head<R: BufRead>(
    r: &mut R,
) -> Result<Option<(String, Vec<(String, String)>)>, ParseError> {
    let mut budget = MAX_HEADER_BYTES;
    let first = match read_line(r, &mut budget)? {
        Some(l) => l,
        None => return Ok(None),
    };
    let mut headers = Vec::new();
    loop {
        let line = read_line(r, &mut budget)?
            .ok_or_else(|| ParseError::Malformed("unexpected end of headers".into()))?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| ParseError::Malformed(format!("bad header line: {line}")))?;
        if !is_token(name) {
            return Err(ParseError::Malformed(format!("bad header name: {name}")));
        }
        let value = value.trim();
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(ParseError::Malformed(format!("bad characters in header {name}")));
        }
        headers.push((name.to_string(), value.to_string()));
    }
    Ok(Some((first, headers)))
}

fn read_body<R: BufRead>(r: &mut R, headers: &[(String, String)], max_body: usize) -> Result<Vec<u8>, ParseError> {
    // Go's reader refuses any Transfer-Encoding on a request except chunked, and
    // chunked bodies are not forwarded, so none is accepted.
    if find(headers, "transfer-encoding").is_some() {
        return Err(ParseError::ChunkedUnsupported);
    }
    if count(headers, "content-length") > 1 {
        return Err(ParseError::Malformed("more than one Content-Length".into()));
    }
    let len = match find(headers, "content-length") {
        None => return Ok(Vec::new()),
        Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => v
            .parse::<usize>()
            .map_err(|_| ParseError::Malformed(format!("bad Content-Length: {v}")))?,
        Some(v) => return Err(ParseError::Malformed(format!("bad Content-Length: {v}"))),
    };
    if len > max_body {
        return Err(ParseError::BodyTooLarge);
    }
    // Read what actually arrives instead of allocating `len` up front, so a
    // client that declares 1 MB and sends nothing costs no memory.
    let mut body = Vec::new();
    r.by_ref().take(len as u64).read_to_end(&mut body).map_err(ParseError::Io)?;
    if body.len() != len {
        return Err(ParseError::Malformed("body shorter than Content-Length".into()));
    }
    Ok(body)
}

pub fn read_request<R: BufRead>(r: &mut R) -> Result<Option<Request>, ParseError> {
    read_request_limited(r, MAX_BODY_BYTES)
}

/// The same, for a reader that expects bodies larger than the default: a channel between programs of one operator that
/// carries whole files, say. The limit is still a limit: a longer body is refused (413) without being read.
pub fn read_request_limited<R: BufRead>(r: &mut R, max_body: usize) -> Result<Option<Request>, ParseError> {
    let (first, headers) = match read_head(r)? {
        Some(h) => h,
        None => return Ok(None),
    };
    let mut parts = first.split(' ');
    let (method, target, version) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(m), Some(t), Some(v), None) if !m.is_empty() && !t.is_empty() => (m, t, v),
        _ => return Err(ParseError::Malformed(format!("bad request line: {first}"))),
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ParseError::Malformed(format!("unsupported version: {version}")));
    }
    if !is_token(method) {
        return Err(ParseError::Malformed(format!("bad method: {method}")));
    }
    if !valid_target(target) {
        return Err(ParseError::Malformed("bad request target".into()));
    }
    if count(&headers, "host") > 1 {
        return Err(ParseError::Malformed("more than one Host header".into()));
    }
    let body = read_body(r, &headers, max_body)?;
    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        version: version.to_string(),
        headers,
        body,
    }))
}

pub fn read_response<R: BufRead>(r: &mut R) -> Result<Option<Response>, ParseError> {
    let (first, headers) = match read_head(r)? {
        Some(h) => h,
        None => return Ok(None),
    };
    let mut parts = first.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let status = parts.next().and_then(|s| s.parse::<u16>().ok());
    let reason = parts.next().unwrap_or("");
    let status = match status {
        Some(s) if version.starts_with("HTTP/1.") => s,
        _ => return Err(ParseError::Malformed(format!("bad status line: {first}"))),
    };
    let body = read_body(r, &headers, MAX_BODY_BYTES)?;
    Ok(Some(Response {
        status,
        reason: reason.to_string(),
        headers,
        body,
    }))
}

/// Either kind of message, for a stream that carries both: the pipe between graft-engine
/// and an executable holds requests (calls) one way and responses (answers) the other,
/// and each side must tell which one is next.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request(Request),
    Response(Response),
}

/// Reads the next message of either kind. `Ok(None)` is a clean end of input.
///
/// A response begins `HTTP/`; anything else is read as a request. Two bytes decide
/// it (`HEAD` also begins with `H`), and they are put back in front of the stream,
/// so nothing is buffered here that the next call would miss.
pub fn read_message<R: BufRead>(r: &mut R) -> Result<Option<Message>, ParseError> {
    let mut prefix = [0u8; 2];
    let mut have = 0;
    while have < 1 {
        match r.read(&mut prefix[..1]) {
            Ok(0) => return Ok(None),
            Ok(n) => have += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(ParseError::Io(e)),
        }
    }
    if prefix[0] == b'H' {
        loop {
            match r.read(&mut prefix[1..2]) {
                Ok(0) => break, // a lone "H" then end: the request parser reports it
                Ok(_) => {
                    have = 2;
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(ParseError::Io(e)),
            }
        }
    }
    let is_response = have == 2 && prefix[0] == b'H' && prefix[1] == b'T';
    let mut chained = io::Cursor::new(prefix[..have].to_vec()).chain(&mut *r);
    if is_response {
        Ok(read_response(&mut chained)?.map(Message::Response))
    } else {
        Ok(read_request(&mut chained)?.map(Message::Request))
    }
}
