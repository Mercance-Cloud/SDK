//! graft: write a graft-engine executable in Rust.
//!
//! graft-engine starts the executable with a batch of HTTP requests on stdin and
//! expects the answers on stdout, in the same order. Handlers look like any web
//! controller:
//!
//! ```no_run
//! use graft::{App, Ctx};
//! use std::time::Duration;
//!
//! fn main() {
//!     let mut app = App::new();
//!     app.get("/hello/:name", |c: &mut Ctx| {
//!         let s = format!("hello, {}", c.param("name"));
//!         c.string(200, &s)
//!     });
//!     app.init(|cache| cache.put("deployed", b"yes", Duration::from_secs(86_400))); // once, at deployment
//!     app.cron("heartbeat", "0 * * * *", |c: &mut Ctx| c.status(200));
//!     app.run();
//! }
//! ```
//!
//! stdout belongs to the protocol: log with `eprintln!`, never `println!`.

mod cache;
mod ctx;
/// The HTTP/1.1 wire parser this SDK speaks over the pipes (vendored module, so the SDK
/// crate is self-contained).
pub mod http_parser;
mod link;
mod manifest;
mod router;
mod schedule;
mod testkit;
mod websocket;

pub use cache::Cache;
pub use ctx::Ctx;
pub use manifest::{Cors, Manifest, ManifestRoute};
pub use testkit::{ServiceCall, TestClient, TestRequest, TestResponse};
pub use schedule::{Month, Schedule, Weekday};
pub use websocket::WebSocket;

use crate::http_parser::{read_message, Message, Request, Response, MAX_BODY_BYTES, MAX_HEADER_BYTES};
use link::{Event, Link};
use router::{match_segs, parse_pattern, split_path, Seg};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type HandlerFn = Arc<dyn Fn(&mut Ctx) + Send + Sync>;
type InitFn = Box<dyn Fn(&Cache) -> Result<(), String> + Send + Sync>;

struct Route {
    method: String,
    pattern: String,
    segs: Vec<Seg>,
    handler: HandlerFn,
}

/// A route being registered (`App::route`): its middlewares, then its handler.
pub struct RouteBuilder<'a> {
    app: &'a mut App,
    method: String,
    pattern: String,
    chain: Vec<HandlerFn>,
}

impl RouteBuilder<'_> {
    /// A middleware: it runs before what follows, and when it answers nothing after it runs.
    pub fn with<F: Fn(&mut Ctx) + Send + Sync + 'static>(mut self, f: F) -> Self {
        self.chain.push(Arc::new(f));
        self
    }

    /// The route's handler, last in its chain. Panics on a duplicate route, since that is a bug in the program.
    pub fn handle<F: Fn(&mut Ctx) + Send + Sync + 'static>(mut self, f: F) {
        self.chain.push(Arc::new(f));
        let chain = self.chain;
        self.app.add_route(&self.method, &self.pattern, move |c: &mut Ctx| {
            for h in &chain {
                h(c);
                if c.answered() {
                    return;
                }
            }
        });
    }
}

struct CronJob {
    key: String,
    spec: String,
    handler: HandlerFn,
}

/// The routes, init steps and cron jobs of one executable.
#[derive(Default)]
pub struct App {
    routes: Vec<Route>,
    inits: Vec<InitFn>,
    crons: Vec<CronJob>,
    /// What the manifest reports (see `manifest.rs`).
    decls: Vec<ManifestRoute>,
    cors_default: Option<Cors>,
    cors_paths: Vec<(String, Cors)>,
    /// External DNS names declared in code, reported in the manifest.
    egress_hosts: Vec<String>,
}

impl App {
    pub fn new() -> App {
        App::default()
    }

    /// Registers a handler for a method and pattern (`/users/:id`, `/files/*path`).
    /// Panics on a duplicate route, since that is a bug in the program.
    pub fn handle<F>(&mut self, method: &str, pattern: &str, f: F)
    where
        F: Fn(&mut Ctx) + Send + Sync + 'static,
    {
        let method = method.to_ascii_uppercase();
        self.add_route(&method, pattern, f);
        self.declare(&method, manifest::route_pattern(pattern));
    }

    /// Registers a route for a method and pattern (`/sites/:id/pages/:page`, `/files/*path`) and returns it, to
    /// put middlewares in front of a handler: `app.route("GET", "/admin/:id").with(auth).handle(page)`. The
    /// functions run in order, middlewares first and the handler last; the chain stops at the first one that
    /// answers (`status`, `string`, `json_text`), as a middleware that refuses the request does.
    ///
    /// Left without `handle`, the route is only registered: graft learns it (the manifest reports it) and the
    /// program's own router serves it (this SDK answers 404 for it).
    pub fn route(&mut self, method: &str, pattern: &str) -> RouteBuilder<'_> {
        let method = method.to_ascii_uppercase();
        self.declare(&method, manifest::route_pattern(pattern));
        RouteBuilder { app: self, method, pattern: pattern.to_string(), chain: Vec::new() }
    }

    /// Registers a route without reporting it in the manifest (a WebSocket path's internal routes).
    pub(crate) fn add_route<F>(&mut self, method: &str, pattern: &str, f: F)
    where
        F: Fn(&mut Ctx) + Send + Sync + 'static,
    {
        let method = method.to_string();
        assert!(
            !self.routes.iter().any(|r| r.method == method && r.pattern == pattern),
            "graft: route {method} {pattern} registered twice"
        );
        self.routes.push(Route { method, pattern: pattern.to_string(), segs: parse_pattern(pattern), handler: Arc::new(f) });
    }

    pub fn get<F: Fn(&mut Ctx) + Send + Sync + 'static>(&mut self, pattern: &str, f: F) {
        self.handle("GET", pattern, f)
    }
    pub fn post<F: Fn(&mut Ctx) + Send + Sync + 'static>(&mut self, pattern: &str, f: F) {
        self.handle("POST", pattern, f)
    }
    pub fn put<F: Fn(&mut Ctx) + Send + Sync + 'static>(&mut self, pattern: &str, f: F) {
        self.handle("PUT", pattern, f)
    }
    pub fn delete<F: Fn(&mut Ctx) + Send + Sync + 'static>(&mut self, pattern: &str, f: F) {
        self.handle("DELETE", pattern, f)
    }
    pub fn patch<F: Fn(&mut Ctx) + Send + Sync + 'static>(&mut self, pattern: &str, f: F) {
        self.handle("PATCH", pattern, f)
    }

    /// A setup step. It runs once, when graft-engine deploys the executable (the run
    /// started with `--graft-init`), in declaration order, before the cron jobs are
    /// registered. It never runs while serving requests. An `Err` stops the init
    /// run: later steps and the cron registration are skipped and the exit code is 1.
    pub fn init<F>(&mut self, f: F)
    where
        F: Fn(&Cache) -> Result<(), String> + Send + Sync + 'static,
    {
        self.inits.push(Box::new(f));
    }

    /// Declares a cron job. `spec` is a typed `Schedule` (`Schedule::daily(3, 0)`), 5 cron fields
    /// (`"0 3 * * *"`) or words (`"daily at 3am"`,
    /// `"every monday at 9am"`), always UTC; graft-engine reads it and refuses a job it cannot read or that
    /// would run more than once an hour. graft-engine runs the job: it starts this
    /// executable with `POST /__cron/<key>`. The key must be unique; Rust has no
    /// function names to derive one from, so it is explicit.
    pub fn cron<F>(&mut self, key: &str, spec: impl AsRef<str>, f: F)
    where
        F: Fn(&mut Ctx) + Send + Sync + 'static,
    {
        assert!(
            !key.is_empty() && key.len() <= 64 && key.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
            "graft: cron key {key:?} must be 1-64 characters from A-Z a-z 0-9 . _ -"
        );
        let spec = spec.as_ref();
        let fields: Vec<&str> = spec.split_whitespace().collect();
        assert!(!fields.is_empty(), "graft: cron spec is empty");
        assert!(!self.crons.iter().any(|j| j.key == key), "graft: cron key {key:?} registered twice");
        self.crons.push(CronJob { key: key.to_string(), spec: fields.join(" "), handler: Arc::new(f) });
    }

    /// For a program that serves HTTP with its own server and router and uses this App only to tell graft what
    /// it serves (routes registered with no handler, CORS, egress). Call it first in `main`: when graft-engine
    /// runs the program to ask (`--graft-manifest`) or to set it up (`--graft-init`: init steps and cron jobs), it
    /// answers and exits; otherwise it returns and the program goes on to serve. Cache, cron fires and service
    /// calls need the SDK's own server (`run_http`).
    pub fn handle_graft_runs(&self) {
        if std::env::args().skip(1).any(|a| a == "--graft-manifest" || a == "--graft-init") {
            self.run()
        }
    }

    /// The executable's main: `--graft-init` runs setup and registers cron jobs,
    /// anything else serves the batch on stdin to stdout. Never returns.
    pub fn run(&self) -> ! {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let mut err = io::stderr();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let code = self.run_with(&args, &|k| std::env::var(k).ok(), io::BufReader::new(io::stdin()), &mut out, &mut err);
        let _ = out.flush();
        std::process::exit(code)
    }

    /// `run` with its environment spelled out, so it can be tested.
    pub fn run_with<R: BufRead + Send + 'static, W: Write, E: Write>(
        &self,
        args: &[String],
        env: &dyn Fn(&str) -> Option<String>,
        input: R,
        out: &mut W,
        err: &mut E,
    ) -> i32 {
        let entered = SystemTime::now();
        let cache = Cache::new(Link::new());

        if args.iter().any(|a| a == "--graft-manifest") {
            return match out.write_all(format!("{}\n", self.manifest().to_json()).as_bytes()).and_then(|_| out.flush()) {
                Ok(()) => 0,
                Err(e) => {
                    let _ = writeln!(err, "{e}");
                    1
                }
            };
        }

        if args.iter().any(|a| a == "--graft-init") {
            return match self.run_init(input, out, &cache) {
                Ok(()) => 0,
                Err(e) => {
                    let _ = writeln!(err, "{e}");
                    1
                }
            };
        }

        // GRAFT_SPAWN_UNIX_NANOS: the wall-clock moment graft-engine asked the OS to
        // start this process. The gap to now is the boot cost.
        let boot_us: Option<u64> = env("GRAFT_SPAWN_UNIX_NANOS")
            .and_then(|n| n.parse::<u128>().ok())
            .and_then(|spawned| {
                let now = entered.duration_since(UNIX_EPOCH).ok()?.as_nanos();
                now.checked_sub(spawned).map(|gap| (gap / 1000) as u64)
            });
        // How many requests this run was handed: once they are all answered, the run is over,
        // even though graft-engine keeps stdin open a little longer for replies.
        let expected = args
            .iter()
            .find_map(|a| a.strip_prefix("--graft-batch="))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n > 0);
        let started = Instant::now();
        let result = self.serve_with(input, out, &cache, boot_us, expected);
        let _ = writeln!(
            err,
            "[graft-rs] pid={} boot_us={} serve_us={} started_at_unix_nanos={}",
            std::process::id(),
            boot_us.map(|b| b.to_string()).unwrap_or_else(|| "-1".into()),
            started.elapsed().as_micros(),
            entered.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        );
        match result {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(err, "graft: {e}");
                1
            }
        }
    }

    /// The init run: every init step, then the cron registration, talking to graft-engine over
    /// the same pipes as a serving run (calls on `out`, replies on `input`).
    fn run_init<R: BufRead + Send + 'static, W: Write>(&self, input: R, out: &mut W, cache: &Cache) -> Result<(), String> {
        let (tx, rx) = channel::<Event>();
        cache.link().attach(tx.clone());
        link::spawn_reader(input, cache.link().clone(), tx.clone()).map_err(|e| format!("graft: cannot start the reader thread: {e}"))?;
        let result = std::thread::scope(|scope| {
            let done = tx.clone();
            scope.spawn(move || {
                let _ = done.send(Event::Done(self.init_steps(cache)));
            });
            // This thread owns stdout: the steps' calls are written here.
            loop {
                match rx.recv() {
                    Ok(Event::Call(bytes)) => {
                        if let Err(e) = out.write_all(&bytes).and_then(|_| out.flush()) {
                            return Err(format!("graft: cannot write to graft-engine: {e}"));
                        }
                    }
                    Ok(Event::Done(result)) => return result,
                    Ok(_) => {}
                    Err(_) => return Err("graft: init worker vanished".to_string()),
                }
            }
        });
        cache.link().detach();
        result
    }

    pub(crate) fn run_inits(&self, cache: &Cache) -> Result<(), String> {
        for (i, step) in self.inits.iter().enumerate() {
            step(cache).map_err(|e| format!("graft: init step {} failed: {e}", i + 1))?;
        }
        Ok(())
    }

    fn init_steps(&self, cache: &Cache) -> Result<(), String> {
        self.run_inits(cache)?;
        let mut jobs: Vec<&CronJob> = self.crons.iter().collect();
        jobs.sort_by(|a, b| a.key.cmp(&b.key));
        let body: String = jobs.iter().map(|j| format!("{} {}\n", j.key, j.spec)).collect();
        let (status, reply) = cache.link().call("PUT", "/cron", body.as_bytes())?;
        if status / 100 == 2 {
            Ok(())
        } else {
            Err(format!("graft: register: status {status}: {}", String::from_utf8_lossy(&reply).trim()))
        }
    }

    /// Serves a batch: each request is handed to a handler thread the moment it has
    /// been read (the input does not have to end first), and the answers are written
    /// to `out` in request order, each as soon as it and every answer before it is ready.
    pub fn serve<R: BufRead + Send + 'static, W: Write>(&self, input: R, out: &mut W) -> io::Result<()> {
        self.serve_with(input, out, &Cache::unconfigured(), None, None)
    }

    fn serve_with<R: BufRead + Send + 'static, W: Write>(
        &self,
        input: R,
        out: &mut W,
        cache: &Cache,
        boot_us: Option<u64>,
        expected: Option<usize>,
    ) -> io::Result<()> {
        let (tx, rx) = channel::<Event>();
        cache.link().attach(tx.clone());
        link::spawn_reader(input, cache.link().clone(), tx.clone())?;
        let mut input_error: Option<String> = None;
        let result = std::thread::scope(|scope| -> io::Result<()> {
            let (mut seen, mut written, mut input_done) = (0usize, 0usize, false);
            // An answer waiting for its turn; `None` marks one already written early (a tagged request).
            let mut waiting: HashMap<usize, Option<Response>> = HashMap::new();
            let mut tags: HashMap<usize, String> = HashMap::new();
            // This thread owns stdout: answers and the handlers' calls are both written here.
            loop {
                if expected.is_some_and(|n| written >= n) || (input_done && written == seen) {
                    return Ok(());
                }
                let Ok(event) = rx.recv() else { return Ok(()) };
                match event {
                    Event::Request(req) => {
                        let i = seen;
                        seen += 1;
                        // graft-engine tags a request with an id and matches the answer by it, so a tagged
                        // request is answered the moment it is ready, whatever came before it.
                        if let Some(id) = req.header("X-Graft-Req") {
                            tags.insert(i, id.to_string());
                        }
                        let tx2 = tx.clone();
                        let spawned = std::thread::Builder::new().name("graft-handler".into()).spawn_scoped(scope, move || {
                            let _ = tx2.send(Event::Answer(i, self.dispatch(req, cache, boot_us)));
                        });
                        if spawned.is_err() {
                            let _ = tx.send(Event::Answer(i, Response::new(502, "could not start a handler thread")));
                        }
                    }
                    Event::Answer(i, mut resp) => {
                        if let Some(id) = tags.remove(&i) {
                            resp.set_header("X-Graft-Req", &id);
                            write_response(out, resp)?;
                            out.flush()?;
                            waiting.insert(i, None);
                        } else {
                            waiting.insert(i, Some(resp));
                        }
                        while let Some(slot) = waiting.remove(&written) {
                            if let Some(r) = slot {
                                write_response(out, r)?;
                                out.flush()?;
                            }
                            written += 1;
                        }
                    }
                    Event::Call(bytes) => {
                        out.write_all(&bytes)?;
                        out.flush()?;
                    }
                    Event::InputEnded(e) => {
                        input_done = true;
                        input_error = e;
                    }
                    Event::Done(_) => {}
                }
            }
        });
        cache.link().detach();
        result?;
        match input_error {
            Some(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e)),
            None => Ok(()),
        }
    }

    /// The executable's main in HTTP mode: `--graft-manifest` and `--graft-init` behave exactly
    /// as in `run`; otherwise the same routes serve over HTTP on `$PORT` (8080 when unset)
    /// while the pipe link stays alive in the background for cache, cron and service calls.
    pub fn run_http(&self) -> ! {
        // The plain Stdout handle (not the lock): the writer thread owns it while serving.
        let mut out = io::stdout();
        let mut err = io::stderr();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
        let addr = if port.contains(':') { port.clone() } else { format!("0.0.0.0:{port}") };
        let code = match TcpListener::bind(&addr) {
            Ok(listener) => self.run_http_with(&args, &|k| std::env::var(k).ok(), io::BufReader::new(io::stdin()), &mut out, &mut err, listener),
            Err(e) => {
                let _ = writeln!(err, "graft: cannot listen on {addr}: {e}");
                1
            }
        };
        let _ = out.flush();
        std::process::exit(code)
    }

    /// `run_http` with its environment and socket spelled out, so it can be tested.
    pub fn run_http_with<R: BufRead + Send + 'static, W: Write + Send, E: Write>(
        &self,
        args: &[String],
        env: &dyn Fn(&str) -> Option<String>,
        input: R,
        out: &mut W,
        err: &mut E,
        listener: TcpListener,
    ) -> i32 {
        let entered = SystemTime::now();
        let cache = Cache::new(Link::new());
        if args.iter().any(|a| a == "--graft-manifest") {
            return match out.write_all(format!("{}\n", self.manifest().to_json()).as_bytes()).and_then(|_| out.flush()) {
                Ok(()) => 0,
                Err(e) => {
                    let _ = writeln!(err, "{e}");
                    1
                }
            };
        }
        if args.iter().any(|a| a == "--graft-init") {
            return match self.run_init(input, out, &cache) {
                Ok(()) => 0,
                Err(e) => {
                    let _ = writeln!(err, "{e}");
                    1
                }
            };
        }
        let boot_us: Option<u64> = env("GRAFT_SPAWN_UNIX_NANOS")
            .and_then(|n| n.parse::<u128>().ok())
            .and_then(|spawned| entered.duration_since(UNIX_EPOCH).ok()?.as_nanos().checked_sub(spawned).map(|gap| (gap / 1000) as u64));
        match self.serve_http_with(listener, input, out, &cache, boot_us) {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(err, "graft: {e}");
                1
            }
        }
    }

    /// Serves this app over HTTP on `listener` while the pipe link runs in the background:
    /// stdin requests (cron fires) are dispatched and answered on stdout exactly as in pipe
    /// mode, and handlers' cache/service calls travel over the same pipes.
    pub fn serve_http<R: BufRead + Send + 'static, W: Write + Send>(&self, listener: TcpListener, input: R, out: &mut W) -> io::Result<()> {
        self.serve_http_with(listener, input, out, &Cache::unconfigured(), None)
    }

    fn serve_http_with<R: BufRead + Send + 'static, W: Write + Send>(
        &self,
        listener: TcpListener,
        input: R,
        out: &mut W,
        cache: &Cache,
        boot_us: Option<u64>,
    ) -> io::Result<()> {
        let (tx, rx) = channel::<Event>();
        cache.link().attach(tx.clone());
        link::spawn_reader(input, cache.link().clone(), tx.clone())?;
        listener.set_nonblocking(true)?;
        let writer_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result = std::thread::scope(|scope| -> io::Result<()> {
            let done = writer_done.clone();
            let writer = scope.spawn(move || {
                let mut out = out;
                loop {
                    match rx.recv() {
                        Ok(Event::Call(bytes)) => {
                            if out.write_all(&bytes).and_then(|_| out.flush()).is_err() {
                                break;
                            }
                        }
                        Ok(Event::Request(req)) => {
                            // A cron fire (or service call) arriving over the pipe: dispatch it
                            // and answer on stdout, echoing its tag like the pipe loop does.
                            let id = req.header("X-Graft-Req").map(str::to_string);
                            let mut resp = self.dispatch(req, cache, boot_us);
                            if let Some(id) = id {
                                resp.set_header("X-Graft-Req", &id);
                            }
                            if write_response(&mut out, resp).is_err() {
                                break;
                            }
                        }
                        Ok(Event::InputEnded(_)) => break,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let accept_result = loop {
                if writer_done.load(std::sync::atomic::Ordering::SeqCst) {
                    break Ok(());
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let app = self;
                        scope.spawn(move || {
                            handle_tcp_conn(stream, move |req| app.dispatch(req, cache, boot_us));
                        });
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => break Err(e),
                }
            };
            let _ = writer.join();
            accept_result
        });
        cache.link().detach();
        result
    }

    /// Runs one request through the app, timing the handler.
    fn dispatch(&self, req: Request, cache: &Cache, boot_us: Option<u64>) -> Response {        let started = Instant::now();
        let mut resp = catch_unwind(AssertUnwindSafe(|| self.route_request(req, cache))).unwrap_or_else(|_| {
            let mut r = Response::new(500, "internal error");
            r.set_header("Content-Type", "text/plain; charset=utf-8");
            r
        });
        // graft-engine turns these into Server-Timing and removes them before the client sees them.
        resp.set_header("X-Graft-Handler-Us", &started.elapsed().as_micros().to_string());
        if let Some(b) = boot_us {
            resp.set_header("X-Graft-Boot-Us", &b.to_string());
        }
        resp
    }

    pub(crate) fn route_request(&self, req: Request, cache: &Cache) -> Response {
        let path = req.path().to_string();
        // A cron fire: graft-engine's own request, marked by the header. A bare
        // /__cron/ path from anywhere else is just an unknown path.
        if let (Some(key), Some(claimed)) = (path.strip_prefix("/__cron/"), req.header("X-Graft-Cron")) {
            return match self.crons.iter().find(|j| j.key == key && j.key == claimed) {
                Some(job) => run_handler(&job.handler, req, Vec::new(), cache),
                None => text(404, "not found"),
            };
        }
        let parts = split_path(&path);
        let mut best: Option<(&Route, Vec<(String, String)>, Vec<u8>)> = None;
        let mut path_exists = false;
        for r in &self.routes {
            if let Some((params, score)) = match_segs(&r.segs, &parts) {
                path_exists = true;
                if r.method == req.method && best.as_ref().map_or(true, |(_, _, s)| score > *s) {
                    best = Some((r, params, score));
                }
            }
        }
        match best {
            Some((route, params, _)) => run_handler(&route.handler, req, params, cache),
            None if path_exists => text(405, "method not allowed"),
            None => text(404, "not found"),
        }
    }
}

fn run_handler(handler: &HandlerFn, req: Request, params: Vec<(String, String)>, cache: &Cache) -> Response {
    let mut ctx = Ctx::new(req, params, cache.clone());
    handler(&mut ctx);
    ctx.into_response()
}

fn text(status: u16, msg: &str) -> Response {
    let mut r = Response::new(status, msg);
    r.set_header("Content-Type", "text/plain; charset=utf-8");
    r
}

/// Writes one answer. graft-engine's parser stops at a response bigger than its
/// limits, which would fail every answer after it, so those become a 500 here.
fn write_response<W: Write>(out: &mut W, resp: Response) -> io::Result<()> {
    let mut bytes = resp.to_bytes();
    let head_len = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(bytes.len());
    if resp.body.len() > MAX_BODY_BYTES || head_len > MAX_HEADER_BYTES {
        eprintln!("graft: response too large; answering 500 instead");
        bytes = text(500, "response too large").to_bytes();
    }
    out.write_all(&bytes)
}

/// One HTTP connection in HTTP mode: read one request, dispatch it like a pipe-mode
/// request (timing headers stripped for clients), write the answer, close.
fn handle_tcp_conn<F: FnOnce(Request) -> Response>(mut stream: TcpStream, dispatch: F) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(mut reader) = stream.try_clone().map(io::BufReader::new) else { return };
    let req = match read_message(&mut reader) {
        Ok(Some(Message::Request(r))) => r,
        _ => return,
    };
    let mut resp = dispatch(req);
    resp.remove_header("X-Graft-Handler-Us");
    resp.remove_header("X-Graft-Boot-Us");
    resp.remove_header("X-Graft-Req");
    resp.set_header("Connection", "close");
    let _ = stream.write_all(&resp.to_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}
