use crate::cache::Cache;
use crate::router::percent_decode;
use crate::http_parser::{Request, Response};

/// What a handler sees: the request, the route's parameters, the cache, and the
/// response it is building. The request is an ordinary HTTP request.
pub struct Ctx {
    req: Request,
    params: Vec<(String, String)>,
    cache: Cache,
    status: u16,
    answered: bool,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Ctx {
    pub(crate) fn new(req: Request, params: Vec<(String, String)>, cache: Cache) -> Ctx {
        Ctx { req, params, cache, status: 200, answered: false, headers: Vec::new(), body: Vec::new() }
    }

    pub fn method(&self) -> &str {
        &self.req.method
    }
    pub fn path(&self) -> &str {
        self.req.path()
    }
    /// A route parameter (`:name` or `*name`); empty when there is none.
    pub fn param(&self, name: &str) -> &str {
        self.params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }
    /// A query-string value, percent-decoded; empty when missing.
    pub fn query(&self, name: &str) -> String {
        for pair in self.req.query().unwrap_or("").split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if percent_decode(k, true) == name {
                return percent_decode(v, true);
            }
        }
        String::new()
    }
    pub fn header(&self, name: &str) -> &str {
        self.req.header(name).unwrap_or("")
    }
    /// The current time. Use it instead of `SystemTime::now()` in a handler so that a test can set and advance it.
    pub fn now(&self) -> std::time::SystemTime {
        self.cache.now()
    }
    /// The caller's IP, as set by graft-engine (never taken from the client).
    pub fn client_ip(&self) -> &str {
        self.header("X-Graft-Client-IP")
    }
    pub fn body(&self) -> &[u8] {
        &self.req.body
    }
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// Calls another executable over graft-engine's pipes (no network is involved) and returns its
    /// status and body. It works only if graft-engine's config puts both executables in a common
    /// `network` group; otherwise the status is 403. `path` may carry a query string.
    pub fn service(&self, name: &str, method: &str, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        // a service of your own is a plain name; one of another account is `account@service`
        let (account, service) = match name.split_once('@') {
            Some((a, s)) => (Some(a), s),
            None => (None, name),
        };
        let account_ok = account.map_or(true, |a| !a.is_empty() && a.len() <= 63 && a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        if !account_ok || service.is_empty() || !service.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("graft: bad service name {name:?} (letters, digits, - and _; account@service for another account's)"));
        }
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        self.cache.call(&method.to_ascii_uppercase(), &format!("/service/{name}{path}"), body)
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
    }
    /// Adds a header and keeps any of that name already set: one `Set-Cookie` per cookie.
    pub fn add_header(&mut self, name: &str, value: &str) {
        self.headers.push((name.to_string(), value.to_string()));
    }
    /// Answers with a plain-text body.
    pub fn string(&mut self, code: u16, text: &str) {
        self.answered = true;
        self.set_header("Content-Type", "text/plain; charset=utf-8");
        self.status = code;
        self.body = text.as_bytes().to_vec();
    }
    /// Answers with a body you have already serialised as JSON.
    pub fn json_text(&mut self, code: u16, json: &str) {
        self.answered = true;
        self.set_header("Content-Type", "application/json");
        self.status = code;
        self.body = json.as_bytes().to_vec();
    }
    /// Whether the response is set (`status`, `string`, `json_text`): a middleware that answers ends its route's chain.
    pub fn answered(&self) -> bool {
        self.answered
    }
    /// Answers with a status and no body.
    pub fn status(&mut self, code: u16) {
        self.answered = true;
        self.status = code;
        self.body.clear();
    }

    pub(crate) fn into_response(self) -> Response {
        let mut r = Response::new(self.status, self.body);
        r.headers = self.headers;
        r
    }
}

/// Percent-encodes everything but unreserved characters, so a channel name or reason is one path segment.
fn encode_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// WebSockets. graft-engine holds the connections; an executable decides who may join, handles what
/// clients say, and pushes to them with these calls (over its pipe, like the cache).
impl Ctx {
    /// The connection a request is about (0 when it is not a WebSocket event). Set by graft-engine.
    pub fn ws_conn(&self) -> u64 {
        self.req.header("X-Graft-WS-Conn").and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    }

    /// Whether the message being handled is binary rather than text.
    pub fn ws_binary(&self) -> bool {
        self.req.header("X-Graft-WS-Type") == Some("binary")
    }

    /// Lets a connecting client in, putting it in the named channels.
    pub fn ws_accept(&mut self, channels: &[&str]) {
        if !channels.is_empty() {
            self.set_header("X-Graft-WS-Subscribe", &channels.join(","));
        }
        self.status(200);
    }

    fn ws_call(&self, method: &str, target: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        let (status, reply) = self.cache.call(method, target, body)?;
        if status / 100 != 2 {
            return Err(format!("graft: websocket call: status {status}: {}", String::from_utf8_lossy(&reply).trim()));
        }
        Ok(reply)
    }

    fn ws_publish(&self, channel: &str, data: &[u8], suffix: &str) -> Result<usize, String> {
        if channel.is_empty() {
            return Err("graft: empty channel name".to_string());
        }
        let reply = self.ws_call("POST", &format!("/ws/publish/{}{suffix}", encode_component(channel)), data)?;
        Ok(String::from_utf8_lossy(&reply).trim().parse().unwrap_or(0))
    }

    /// Sends a text message to every client of this executable in `channel`; returns how many it
    /// was sent to. Channels belong to the executable: no other can hear them. This is the
    /// broadcast: call it from any request, or from a cron job.
    pub fn publish(&self, channel: &str, data: &[u8]) -> Result<usize, String> {
        self.ws_publish(channel, data, "")
    }

    /// `publish` with a binary message.
    pub fn publish_binary(&self, channel: &str, data: &[u8]) -> Result<usize, String> {
        self.ws_publish(channel, data, "?type=binary")
    }

    /// Puts a connected client in a channel.
    pub fn ws_subscribe(&self, conn: u64, channel: &str) -> Result<(), String> {
        self.ws_call("PUT", &format!("/ws/subscribe/{conn}/{}", encode_component(channel)), b"").map(|_| ())
    }

    /// Takes a client out of a channel.
    pub fn ws_unsubscribe(&self, conn: u64, channel: &str) -> Result<(), String> {
        self.ws_call("DELETE", &format!("/ws/subscribe/{conn}/{}", encode_component(channel)), b"").map(|_| ())
    }

    /// Sends a text message to one client.
    pub fn ws_send(&self, conn: u64, data: &[u8]) -> Result<(), String> {
        self.ws_call("POST", &format!("/ws/send/{conn}"), data).map(|_| ())
    }

    /// Ends a client's connection with a close code (1000 normal; 4000-4999 are yours) and reason.
    pub fn ws_close(&self, conn: u64, code: u16, reason: &str) -> Result<(), String> {
        self.ws_call("DELETE", &format!("/ws/conn/{conn}?code={code}&reason={}", encode_component(reason)), b"").map(|_| ())
    }
}
