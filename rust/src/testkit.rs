//! A test client: call an app's handlers without graft-engine. It uses the same router and handlers as a real run;
//! only what is outside the process is replaced: the cache is in memory (its time to live follows the injected clock)
//! and other services answer what you stub.
//!
//! ```
//! # use graft::{App, Ctx};
//! # use std::time::{Duration, UNIX_EPOCH};
//! let mut app = App::new();
//! app.get("/hello/:name", |c: &mut Ctx| { let s = format!("hello, {}", c.param("name")); c.string(200, &s) });
//! let t = app.test();
//! t.set_now(UNIX_EPOCH + Duration::from_secs(1_000));
//! let r = t.request("GET", "/hello/Ada").send();
//! assert_eq!((r.status, r.text().as_str()), (200, "hello, Ada"));
//! ```
//!
//! CORS is not decided here: graft-engine does that before the app is called. `manifest().cors_*` is what you
//! declared, and `mcloud test` checks it against sample origins with the engine's own rules.

use crate::cache::Cache;
use crate::router::percent_decode;
use crate::App;
use crate::http_parser::Request;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// One call the app made to another service.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceCall {
    pub name: String,
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

struct State {
    now: SystemTime,
    data: HashMap<String, (Vec<u8>, Option<SystemTime>)>,
    stubs: HashMap<String, (u16, Vec<u8>)>,
    calls: Vec<ServiceCall>,
}

/// Stands in for graft-engine's pipe: an in-memory cache and canned service replies.
pub(crate) struct Mem(Mutex<State>);

impl Mem {
    pub(crate) fn new() -> Arc<Mem> {
        Arc::new(Mem(Mutex::new(State { now: SystemTime::now(), data: HashMap::new(), stubs: HashMap::new(), calls: Vec::new() })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn now(&self) -> SystemTime {
        self.state().now
    }

    pub(crate) fn call(&self, method: &str, target: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let mut st = self.state();
        if let Some(rest) = target.strip_prefix("/cache/") {
            let (raw, query) = rest.split_once('?').unwrap_or((rest, ""));
            let key = percent_decode(raw, false);
            return Ok(match method {
                "PUT" => {
                    let expires = query.strip_prefix("ttl=").and_then(|n| n.parse::<u64>().ok()).filter(|n| *n > 0).map(|n| st.now + Duration::from_secs(n));
                    st.data.insert(key, (body.to_vec(), expires));
                    (204, Vec::new())
                }
                "GET" => {
                    let now = st.now;
                    match st.data.get(&key) {
                        Some((_, Some(exp))) if now >= *exp => {
                            st.data.remove(&key);
                            (404, Vec::new())
                        }
                        Some((v, _)) => (200, v.clone()),
                        None => (404, Vec::new()),
                    }
                }
                "DELETE" => {
                    st.data.remove(&key);
                    (204, Vec::new())
                }
                _ => (405, Vec::new()),
            });
        }
        if let Some(rest) = target.strip_prefix("/service/") {
            let (name, path) = rest.split_once('/').map(|(n, p)| (n, format!("/{p}"))).unwrap_or((rest, "/".to_string()));
            st.calls.push(ServiceCall { name: name.to_string(), method: method.to_string(), path: path.clone(), body: body.to_vec() });
            return match st.stubs.get(&format!("{method} {name}{path}")) {
                Some((status, reply)) => Ok((*status, reply.clone())),
                None => Err(format!("graft test: no stub for the service call {method} {name}{path} (use stub_service)")),
            };
        }
        Ok((404, Vec::new()))
    }
}

/// What a handler answered.
#[derive(Debug, Clone, PartialEq)]
pub struct TestResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl TestResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub struct TestClient<'a> {
    app: &'a App,
    cache: Cache,
    mem: Arc<Mem>,
}

/// A request being built by [`TestClient::request`].
pub struct TestRequest<'a, 'b> {
    client: &'b TestClient<'a>,
    req: Request,
}

impl<'a, 'b> TestRequest<'a, 'b> {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.req.headers.push((name.to_string(), value.to_string()));
        self
    }
    pub fn body(mut self, body: &[u8]) -> Self {
        self.req.body = body.to_vec();
        self
    }
    /// A JSON body from text you wrote (the SDK has no JSON library of its own).
    pub fn json_text(self, json: &str) -> Self {
        self.header("Content-Type", "application/json").body(json.as_bytes())
    }
    /// Runs the request through the app's router and handler.
    pub fn send(self) -> TestResponse {
        self.client.run(self.req)
    }
}

impl App {
    /// A client to test this app: its cache becomes in-memory and its clock the test's.
    pub fn test(&self) -> TestClient<'_> {
        let mem = Mem::new();
        TestClient { app: self, cache: Cache::in_memory(mem.clone()), mem }
    }
}

impl<'a> TestClient<'a> {
    pub fn request<'b>(&'b self, method: &str, target: &str) -> TestRequest<'a, 'b> {
        TestRequest { client: self, req: Request::new(&method.to_ascii_uppercase(), target) }
    }

    fn run(&self, req: Request) -> TestResponse {
        let resp = self.app.route_request(req, &self.cache);
        TestResponse { status: resp.status, headers: resp.headers, body: resp.body }
    }

    /// Sets the time handlers, jobs and cache expiry see.
    pub fn set_now(&self, t: SystemTime) {
        self.mem.state().now = t;
    }

    /// Moves the clock forward.
    pub fn advance(&self, d: Duration) {
        self.mem.state().now += d;
    }

    pub fn now(&self) -> SystemTime {
        self.mem.now()
    }

    /// The app's cache, in memory: seed it before a call and inspect it after.
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    pub fn manifest(&self) -> crate::Manifest {
        self.app.manifest()
    }

    /// Runs the Init steps in order, as the deployment does once; the first error stops it.
    pub fn run_init(&self) -> Result<(), String> {
        self.app.run_inits(&self.cache)
    }

    /// Fires the cron job registered under `key`, the way the engine's scheduler does. An unknown key is a 404.
    pub fn run_cron(&self, key: &str) -> TestResponse {
        let mut req = Request::new("POST", &format!("/__cron/{key}"));
        req.headers.push(("X-Graft-Cron".to_string(), key.to_string()));
        self.run(req)
    }

    /// Makes `c.service(name, method, path, ..)` answer `status` and `body`. `path` includes the query string.
    pub fn stub_service(&self, name: &str, method: &str, path: &str, status: u16, body: &[u8]) {
        self.mem.state().stubs.insert(format!("{} {name}{path}", method.to_ascii_uppercase()), (status, body.to_vec()));
    }

    /// The calls made to other services so far, in order, stubbed or not.
    pub fn service_calls(&self) -> Vec<ServiceCall> {
        self.mem.state().calls.clone()
    }
}
