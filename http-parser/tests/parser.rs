use http_parser::*;
use std::io::Cursor;

fn req(s: &str) -> Result<Option<Request>, ParseError> {
    read_request(&mut Cursor::new(s.as_bytes().to_vec()))
}

#[test]
fn parses_simple_get() {
    let r = req("GET /a/b?x=1 HTTP/1.1\r\nHost: h\r\n\r\n").unwrap().unwrap();
    assert_eq!(r.method, "GET");
    assert_eq!(r.path(), "/a/b");
    assert_eq!(r.query(), Some("x=1"));
    assert_eq!(r.header("host"), Some("h"));
    assert_eq!(r.header("HOST"), Some("h"));
}

#[test]
fn parses_body_by_content_length() {
    let r = req("POST /p HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello").unwrap().unwrap();
    assert_eq!(r.body, b"hello");
}

#[test]
fn reads_pipelined_requests_then_eof() {
    let mut c = Cursor::new(
        b"GET /1 HTTP/1.1\r\n\r\nPOST /2 HTTP/1.1\r\nContent-Length: 2\r\n\r\nab".to_vec(),
    );
    let a = read_request(&mut c).unwrap().unwrap();
    let b = read_request(&mut c).unwrap().unwrap();
    assert_eq!(a.path(), "/1");
    assert_eq!(b.path(), "/2");
    assert_eq!(b.body, b"ab");
    assert!(read_request(&mut c).unwrap().is_none());
}

#[test]
fn chunked_request_is_501() {
    let e = req("POST /p HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap_err();
    assert!(matches!(e, ParseError::ChunkedUnsupported));
    assert_eq!(e.status(), 501);
}

#[test]
fn oversize_headers_is_431() {
    let big = "a".repeat(17 * 1024);
    let e = req(&format!("GET / HTTP/1.1\r\nX-Big: {}\r\n\r\n", big)).unwrap_err();
    assert!(matches!(e, ParseError::HeadersTooLarge));
    assert_eq!(e.status(), 431);
}

#[test]
fn oversize_body_is_413_without_reading_it() {
    let e = req(&format!("POST /p HTTP/1.1\r\nContent-Length: {}\r\n\r\n", http_parser::MAX_BODY_BYTES + 1)).unwrap_err();
    assert!(matches!(e, ParseError::BodyTooLarge));
    assert_eq!(e.status(), 413);
}

#[test]
fn bad_request_line_is_400() {
    let e = req("GET\r\n\r\n").unwrap_err();
    assert!(matches!(e, ParseError::Malformed(_)));
    assert_eq!(e.status(), 400);
}

#[test]
fn truncated_body_is_400() {
    let e = req("POST /p HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc").unwrap_err();
    assert_eq!(e.status(), 400);
}

#[test]
fn request_round_trips() {
    let mut r = Request::new("POST", "/x?y=2");
    r.set_header("Host", "h");
    r.set_header("Transfer-Encoding", "identity");
    r.body = b"payload".to_vec();
    let bytes = r.to_bytes();
    let back = read_request(&mut Cursor::new(bytes)).unwrap().unwrap();
    assert_eq!(back.method, "POST");
    assert_eq!(back.target, "/x?y=2");
    assert_eq!(back.body, b"payload");
    assert_eq!(back.header("content-length"), Some("7"));
    assert_eq!(back.header("transfer-encoding"), None);
}

#[test]
fn reads_responses_in_sequence() {
    let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhiHTTP/1.1 204 No Content\r\n\r\n".to_vec();
    let mut c = Cursor::new(raw);
    let a = read_response(&mut c).unwrap().unwrap();
    assert_eq!((a.status, a.body.as_slice()), (200, &b"hi"[..]));
    let b = read_response(&mut c).unwrap().unwrap();
    assert_eq!(b.status, 204);
    assert!(b.body.is_empty());
    assert!(read_response(&mut c).unwrap().is_none());
}

#[test]
fn response_to_bytes_starts_with_status_line() {
    let s = String::from_utf8(Response::new(200, "hi").to_bytes()).unwrap();
    assert!(s.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(s.contains("Content-Length: 2"));
}

// Requests Go's http.ReadRequest refuses. If Rust lets one through, Go stops
// reading the batch there and every request after it fails (see sdk/go
// TestGoRejectsTheSameMalformedRequests, which checks Go really refuses them).
const REJECTED_BY_GO: &[&str] = &[
    "GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
    "GET / HTTP/1.1\r\nX: a\x01b\r\n\r\n",
    "GET / HTTP/1.1\r\nX: a\rb\r\n\r\n",
    "GET / HTTP/1.1\r\nX(A): 1\r\n\r\n",
    "GET / HTTP/1.1\r\n: empty-name\r\n\r\n",
    "GET /hello/%zz HTTP/1.1\r\n\r\n",
    "GET /a%2 HTTP/1.1\r\n\r\n",
    "GET /a\x01b HTTP/1.1\r\n\r\n",
    "G(T / HTTP/1.1\r\n\r\n",
    "GET / HTTP/2.0\r\n\r\n",
    "GET / HTTP/1.x\r\n\r\n",
    "POST / HTTP/1.1\r\nContent-Length: +1\r\n\r\na",
    "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na",
    "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
    "POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
    "POST / HTTP/1.1\r\nTransfer-Encoding: identity\r\n\r\n",
];

#[test]
fn rejects_what_go_rejects() {
    for raw in REJECTED_BY_GO {
        assert!(req(raw).is_err(), "should have been rejected: {raw:?}");
    }
}

#[test]
fn still_accepts_ordinary_oddities() {
    let ok = [
        "GET / HTTP/1.0\r\n\r\n",
        "GET /a%20b?x=%41 HTTP/1.1\r\nHost: h\r\nX-Tab: a\tb\r\n\r\n",
        "GET /ünï HTTP/1.1\r\n\r\n",
        "POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
    ];
    for raw in ok {
        assert!(req(raw).unwrap().is_some(), "should have been accepted: {raw:?}");
    }
}

#[test]
fn body_is_not_allocated_from_the_header_alone() {
    // 1 MB declared, 3 bytes sent: must fail as truncated, not allocate-and-block.
    let e = req("POST /p HTTP/1.1\r\nContent-Length: 1000000\r\n\r\nabc").unwrap_err();
    assert_eq!(e.status(), 400);
}

// ---- read_message: one stream carrying both requests and responses ----------

use http_parser::{read_message, Message};
use std::io::{BufReader, Read};

#[test]
fn read_message_tells_requests_from_responses_and_ends_cleanly() {
    let raw = b"PUT /cache/k HTTP/1.1\r\nX-Graft-Call: 7\r\nContent-Length: 1\r\n\r\nv\
HTTP/1.1 204 No Content\r\nX-Graft-Call: 7\r\nContent-Length: 0\r\n\r\n\
HEAD /x HTTP/1.1\r\n\r\n";
    let mut r = BufReader::new(&raw[..]);
    match read_message(&mut r).unwrap() {
        Some(Message::Request(q)) => assert_eq!((q.method.as_str(), q.target.as_str(), q.body.as_slice()), ("PUT", "/cache/k", &b"v"[..])),
        other => panic!("expected a request, got {other:?}"),
    }
    match read_message(&mut r).unwrap() {
        Some(Message::Response(p)) => assert_eq!((p.status, p.header("X-Graft-Call")), (204, Some("7"))),
        other => panic!("expected a response, got {other:?}"),
    }
    // HEAD starts with 'H' like HTTP/1.1 does: it must still be a request.
    match read_message(&mut r).unwrap() {
        Some(Message::Request(q)) => assert_eq!(q.method, "HEAD"),
        other => panic!("expected a request, got {other:?}"),
    }
    assert!(read_message(&mut r).unwrap().is_none());
}

/// A reader that hands over one byte per read, like a slow pipe.
struct Drip<'a>(&'a [u8]);
impl Read for Drip<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.0.is_empty() || out.is_empty() {
            return Ok(0);
        }
        out[0] = self.0[0];
        self.0 = &self.0[1..];
        Ok(1)
    }
}

#[test]
fn read_message_copes_with_a_stream_that_arrives_a_byte_at_a_time() {
    let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokGET /a HTTP/1.1\r\n\r\n";
    let mut r = BufReader::with_capacity(1, Drip(raw));
    assert!(matches!(read_message(&mut r).unwrap(), Some(Message::Response(p)) if p.body == b"ok"));
    assert!(matches!(read_message(&mut r).unwrap(), Some(Message::Request(q)) if q.target == "/a"));
    assert!(read_message(&mut r).unwrap().is_none());
}

#[test]
fn read_message_reports_garbage() {
    let mut r = BufReader::new(&b"\x01\x02 nonsense\r\n\r\n"[..]);
    assert!(read_message(&mut r).is_err());
}

#[test]
fn a_caller_may_allow_a_larger_body_than_the_default() {
    let body = vec![b'x'; 11 * 1024 * 1024];
    let mut wire = format!("PUT /f HTTP/1.1\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    wire.extend_from_slice(&body);
    // the default stays what it was
    assert!(matches!(read_request(&mut Cursor::new(wire.clone())).unwrap_err(), ParseError::BodyTooLarge));
    let r = read_request_limited(&mut Cursor::new(wire.clone()), 20 * 1024 * 1024).unwrap().unwrap();
    assert_eq!(r.body.len(), body.len());
    // and the caller's own limit is a limit
    assert!(matches!(read_request_limited(&mut Cursor::new(wire), 5 * 1024 * 1024).unwrap_err(), ParseError::BodyTooLarge));
}
