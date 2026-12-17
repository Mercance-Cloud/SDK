use graft::http_parser;
use graft::{App, Ctx};
use http_parser::{read_response, Request, Response};
use std::io::{BufReader, Cursor, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn req(method: &str, target: &str, body: &str) -> Vec<u8> {
    let mut r = Request::new(method, target);
    r.set_header("Host", "t");
    r.body = body.as_bytes().to_vec();
    r.to_bytes()
}

fn batch(reqs: &[Vec<u8>]) -> Vec<u8> {
    reqs.concat()
}

fn serve(app: &App, input: Vec<u8>) -> Vec<Response> {
    let mut out = Vec::new();
    app.serve(Cursor::new(input), &mut out).unwrap();
    let mut r = BufReader::new(Cursor::new(out));
    let mut all = Vec::new();
    while let Some(resp) = read_response(&mut r).unwrap() {
        all.push(resp);
    }
    all
}

fn body(r: &Response) -> String {
    String::from_utf8_lossy(&r.body).to_string()
}

fn hello_app() -> App {
    let mut app = App::new();
    app.get("/hello", |c: &mut Ctx| c.string(200, "hello, world"));
    app.get("/hello/:name", |c: &mut Ctx| {
        let s = format!("hello, {}", c.param("name"));
        c.string(200, &s)
    });
    app.get("/files/*path", |c: &mut Ctx| {
        let s = c.param("path").to_string();
        c.string(200, &s)
    });
    app.get("/users/me", |c: &mut Ctx| c.string(200, "me"));
    app.get("/users/:id", |c: &mut Ctx| {
        let s = format!("user {}", c.param("id"));
        c.string(200, &s)
    });
    app.post("/echo", |c: &mut Ctx| {
        let b = String::from_utf8_lossy(c.body()).to_string();
        c.string(200, &b)
    });
    app
}

// ---- routing -------------------------------------------------------------

#[test]
fn static_param_and_wildcard_routes() {
    let got = serve(
        &hello_app(),
        batch(&[req("GET", "/hello", ""), req("GET", "/hello/Ada", ""), req("GET", "/files/a/b/c", "")]),
    );
    assert_eq!(got.iter().map(body).collect::<Vec<_>>(), ["hello, world", "hello, Ada", "a/b/c"]);
}

#[test]
fn literal_beats_param_and_trailing_slash_is_ignored() {
    let got = serve(&hello_app(), batch(&[req("GET", "/users/me", ""), req("GET", "/users/42/", "")]));
    assert_eq!(body(&got[0]), "me");
    assert_eq!(body(&got[1]), "user 42");
}

#[test]
fn encoded_slash_stays_in_one_param_and_is_decoded() {
    let got = serve(&hello_app(), req("GET", "/hello/a%2Fb%20c", ""));
    assert_eq!(body(&got[0]), "hello, a/b c");
}

#[test]
fn unknown_path_is_404_and_wrong_method_is_405() {
    let got = serve(&hello_app(), batch(&[req("GET", "/nope", ""), req("DELETE", "/hello", "")]));
    assert_eq!((got[0].status, got[1].status), (404, 405));
}

#[test]
fn query_header_body_and_client_ip() {
    let mut app = App::new();
    app.post("/q", |c: &mut Ctx| {
        let s = format!(
            "{}|{}|{}|{}",
            c.query("a"),
            c.query("name"),
            c.client_ip(),
            String::from_utf8_lossy(c.body())
        );
        c.set_header("X-Mine", "yes");
        c.string(201, &s)
    });
    let mut r = Request::new("POST", "/q?a=1&name=Ada%20L");
    r.set_header("Host", "t");
    r.set_header("X-Graft-Client-IP", "9.9.9.9");
    r.body = b"payload".to_vec();
    let got = serve(&app, r.to_bytes());
    assert_eq!(got[0].status, 201);
    assert_eq!(body(&got[0]), "1|Ada L|9.9.9.9|payload");
    assert_eq!(got[0].header("X-Mine"), Some("yes"));
}

#[test]
#[should_panic(expected = "twice")]
fn duplicate_route_panics() {
    let mut app = App::new();
    app.get("/a", |c: &mut Ctx| c.status(200));
    app.get("/a", |c: &mut Ctx| c.status(200));
}

// ---- serving a batch ------------------------------------------------------

#[test]
fn answers_come_back_in_request_order_even_when_handlers_finish_out_of_order() {
    let mut app = App::new();
    app.get("/slow", |c: &mut Ctx| {
        std::thread::sleep(Duration::from_millis(150));
        c.string(200, "slow")
    });
    app.get("/fast", |c: &mut Ctx| c.string(200, "fast"));
    let got = serve(&app, batch(&[req("GET", "/slow", ""), req("GET", "/fast", "")]));
    assert_eq!(got.iter().map(body).collect::<Vec<_>>(), ["slow", "fast"]);
}

#[test]
fn a_panicking_handler_is_a_500_and_its_neighbours_are_fine() {
    let mut app = App::new();
    app.get("/boom", |_c: &mut Ctx| panic!("handler exploded"));
    app.get("/ok", |c: &mut Ctx| c.string(200, "fine"));
    let got = serve(&app, batch(&[req("GET", "/ok", ""), req("GET", "/boom", ""), req("GET", "/ok", "")]));
    assert_eq!((got[0].status, got[1].status, got[2].status), (200, 500, 200));
}

struct FirstWrite {
    buf: Vec<u8>,
    first: std::sync::mpsc::Sender<Instant>,
    sent: bool,
}
impl Write for FirstWrite {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if !self.sent {
            self.sent = true;
            let _ = self.first.send(Instant::now());
        }
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_fast_answer_is_written_before_a_slow_neighbour_finishes() {
    let mut app = App::new();
    app.get("/fast", |c: &mut Ctx| c.string(200, "fast"));
    app.get("/slow", |c: &mut Ctx| {
        std::thread::sleep(Duration::from_millis(400));
        c.string(200, "slow")
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let mut out = FirstWrite { buf: Vec::new(), first: tx, sent: false };
    let started = Instant::now();
    app.serve(Cursor::new(batch(&[req("GET", "/fast", ""), req("GET", "/slow", "")])), &mut out).unwrap();
    let first = rx.recv().unwrap().duration_since(started);
    assert!(first < Duration::from_millis(300), "first answer written after {first:?}");
}

#[test]
fn an_oversize_response_becomes_500_and_keeps_the_stream_in_sync() {
    let mut app = App::new();
    app.get("/ok", |c: &mut Ctx| c.string(200, "fine"));
    app.get("/huge", |c: &mut Ctx| {
        let s = "x".repeat(http_parser::MAX_BODY_BYTES + 1);
        c.string(200, &s)
    });
    app.get("/fat", |c: &mut Ctx| {
        let h = "h".repeat(http_parser::MAX_HEADER_BYTES + 1);
        c.set_header("X-Big", &h);
        c.string(200, "small")
    });
    let got = serve(
        &app,
        batch(&[req("GET", "/ok", ""), req("GET", "/huge", ""), req("GET", "/fat", ""), req("GET", "/ok", "")]),
    );
    assert_eq!(got.len(), 4);
    assert_eq!(got.iter().map(|r| r.status).collect::<Vec<_>>(), [200, 500, 500, 200]);
    assert_eq!(body(&got[1]), "response too large");
}

#[test]
fn every_response_carries_handler_time_and_boot_time_only_when_known() {
    let app = hello_app();
    let got = serve(&app, req("GET", "/hello", ""));
    assert!(got[0].header("X-Graft-Handler-Us").unwrap().parse::<u64>().is_ok());
    assert!(got[0].header("X-Graft-Boot-Us").is_none());
}

// ---- cron ------------------------------------------------------------------

#[test]
fn cron_job_runs_only_with_the_header_and_matching_key() {
    let ran = Arc::new(Mutex::new(0));
    let r2 = ran.clone();
    let mut app = App::new();
    app.cron("cleanup", "*/5 * * * *", move |c: &mut Ctx| {
        *r2.lock().unwrap() += 1;
        c.status(200)
    });
    let mut with = Request::new("POST", "/__cron/cleanup");
    with.set_header("Host", "t");
    with.set_header("X-Graft-Cron", "cleanup");
    let without = req("POST", "/__cron/cleanup", "");
    let mut unknown = Request::new("POST", "/__cron/other");
    unknown.set_header("Host", "t");
    unknown.set_header("X-Graft-Cron", "other");
    let got = serve(&app, batch(&[with.to_bytes(), without, unknown.to_bytes()]));
    assert_eq!(got.iter().map(|r| r.status).collect::<Vec<_>>(), [200, 404, 404]);
    assert_eq!(*ran.lock().unwrap(), 1);
}

#[test]
fn cron_rejects_bad_key_and_bad_spec() {
    let bad_spec = std::panic::catch_unwind(|| {
        App::new().cron("job", "   ", |c: &mut Ctx| c.status(200));
    });
    let bad_key = std::panic::catch_unwind(|| {
        App::new().cron("has space", "* * * * *", |c: &mut Ctx| c.status(200));
    });
    assert!(bad_spec.is_err() && bad_key.is_err());
}

// ---- run(): init, normal mode, cache, timings ------------------------------

#[derive(Debug, Clone, Default)]
struct Seen {
    method: String,
    uri: String,
    body: String,
}

/// Writes into a channel, so the fake graft-engine can read what the executable puts on stdout.
struct ChanWriter(std::sync::mpsc::Sender<Vec<u8>>);
impl Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.send(b.to_vec()).map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Outcome {
    code: i32,
    err: String,
    answers: Vec<Response>,
    calls: Vec<Seen>,
}

/// Plays graft-engine on the other side of the executable's pipes: sends the requests, answers
/// every call the executable makes with `status`/`reply`, collects the answers, and closes
/// stdin after `close_after` answers (never, when 0, as in an init run).
fn under_graft_engine(app: &App, args: &[&str], requests: Vec<u8>, status: u16, reply: &'static str, close_after: usize) -> Outcome {
    let (in_tx, in_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let fake = std::thread::spawn(move || {
        let mut in_tx = Some(in_tx);
        if !requests.is_empty() {
            in_tx.as_ref().unwrap().send(requests).unwrap();
        }
        let mut r = BufReader::new(ChanReader { rx: out_rx, buf: Vec::new(), pos: 0 });
        let (mut answers, mut calls) = (Vec::new(), Vec::new());
        while let Ok(Some(msg)) = http_parser::read_message(&mut r) {
            match msg {
                http_parser::Message::Response(resp) => {
                    answers.push(resp);
                    if close_after > 0 && answers.len() >= close_after {
                        in_tx = None; // stdin ends
                    }
                }
                http_parser::Message::Request(call) => {
                    calls.push(Seen { method: call.method.clone(), uri: call.target.clone(), body: String::from_utf8_lossy(&call.body).to_string() });
                    let mut resp = Response::new(status, reply);
                    resp.set_header("X-Graft-Call", call.header("X-Graft-Call").unwrap_or(""));
                    if let Some(tx) = &in_tx {
                        let _ = tx.send(resp.to_bytes());
                    }
                }
            }
        }
        (answers, calls)
    });
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut err = Vec::new();
    let code = {
        let mut out = ChanWriter(out_tx);
        app.run_with(&args, &|_| None, BufReader::new(ChanReader { rx: in_rx, buf: Vec::new(), pos: 0 }), &mut out, &mut err)
    };
    let (answers, calls) = fake.join().unwrap();
    Outcome { code, err: String::from_utf8_lossy(&err).to_string(), answers, calls }
}

fn env(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

fn run(app: &App, args: &[&str], env: &dyn Fn(&str) -> Option<String>, input: Vec<u8>) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = app.run_with(&args, env, Cursor::new(input), &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).to_string(), String::from_utf8_lossy(&err).to_string())
}

#[test]
fn init_steps_run_only_in_init_mode_and_before_cron_registration() {
    let runs = Arc::new(Mutex::new(0));
    let r2 = runs.clone();
    let mut app = App::new();
    app.get("/hello", |c: &mut Ctx| c.string(200, "hi"));
    app.init(move |cache| {
        *r2.lock().unwrap() += 1;
        cache.put("seeded", b"yes", std::time::Duration::from_secs(3600))
    });
    app.cron("job", "* * * * *", |c: &mut Ctx| c.status(200));

    for _ in 0..3 {
        let o = under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/hello", ""), 204, "", 1);
        assert!(o.code == 0 && o.answers[0].status == 200, "{}", o.err);
    }
    assert_eq!(*runs.lock().unwrap(), 0, "init must never run while serving");

    let o = under_graft_engine(&app, &["--graft-init"], Vec::new(), 204, "", 0);
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.answers.is_empty(), "init mode writes no answers");
    assert_eq!(*runs.lock().unwrap(), 1);
    assert_eq!((o.calls[0].method.as_str(), o.calls[0].uri.as_str()), ("PUT", "/cache/seeded?ttl=3600"));
    assert_eq!((o.calls[1].method.as_str(), o.calls[1].uri.as_str(), o.calls[1].body.as_str()), ("PUT", "/cron", "job * * * * *\n"));
}

#[test]
fn a_failing_init_step_stops_everything_and_exits_1() {
    let second = Arc::new(Mutex::new(false));
    let s2 = second.clone();
    let mut app = App::new();
    app.init(|_| Err("migration broke".to_string()));
    app.init(move |_| {
        *s2.lock().unwrap() = true;
        Ok(())
    });
    app.cron("job", "* * * * *", |c: &mut Ctx| c.status(200));
    let o = under_graft_engine(&app, &["--graft-init"], Vec::new(), 204, "", 0);
    assert_eq!(o.code, 1);
    assert!(o.err.contains("migration broke"), "{}", o.err);
    assert!(!*second.lock().unwrap() && o.calls.is_empty());
}

#[test]
fn init_with_no_graft_engine_on_the_pipe_exits_1_instead_of_hanging() {
    let (code, _, err) = run(&App::new(), &["--graft-init"], &env(&[]), Vec::new());
    assert_eq!(code, 1);
    assert!(err.contains("graft"), "{err}");
}

#[test]
fn a_rejected_cron_registration_exits_1() {
    let mut app = App::new();
    app.cron("job", "* * * * *", |c: &mut Ctx| c.status(200));
    let o = under_graft_engine(&app, &["--graft-init"], Vec::new(), 400, "nope", 0);
    assert_eq!(o.code, 1);
    assert!(o.err.contains("400"), "{}", o.err);
}

#[test]
fn handlers_reach_the_cache_through_graft_engine_on_the_pipe() {
    let mut app = App::new();
    app.get("/read/:key", |c: &mut Ctx| match c.cache().get(c.param("key")) {
        Ok(Some(v)) => c.string(200, &String::from_utf8_lossy(&v)),
        Ok(None) => c.status(404),
        Err(e) => c.string(500, &e),
    });
    let o = under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/read/a%20b", ""), 200, "stored-value", 1);
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(body(&o.answers[0]), "stored-value");
    assert_eq!((o.calls[0].method.as_str(), o.calls[0].uri.as_str()), ("GET", "/cache/a%20b"));
}

#[test]
fn a_whole_batch_of_cache_users_gets_each_its_own_reply() {
    let mut app = App::new();
    app.get("/read/:key", |c: &mut Ctx| match c.cache().get(c.param("key")) {
        Ok(Some(v)) => c.string(200, &String::from_utf8_lossy(&v)),
        _ => c.status(500),
    });
    let reqs: Vec<Vec<u8>> = (0..40).map(|i| req("GET", &format!("/read/k{i}"), "")).collect();
    let o = under_graft_engine(&app, &["--graft-batch=40"], batch(&reqs), 200, "v", 40);
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(o.answers.len(), 40);
    assert!(o.answers.iter().all(|a| a.status == 200));
    assert_eq!(o.calls.len(), 40);
}

#[test]
fn cache_with_no_graft_engine_on_the_pipe_reports_it_instead_of_hanging() {
    let mut app = App::new();
    app.get("/read", |c: &mut Ctx| match c.cache().get("k") {
        Err(e) => c.string(500, &e),
        _ => c.status(200),
    });
    let got = serve(&app, req("GET", "/read", ""));
    assert_eq!(got[0].status, 500);
    assert!(body(&got[0]).contains("graft"), "{}", body(&got[0]));
}

#[test]
fn boot_time_is_measured_from_the_spawn_timestamp_graft_engine_hands_over() {
    let mut app = App::new();
    app.get("/nap", |c: &mut Ctx| {
        std::thread::sleep(Duration::from_millis(25));
        c.string(200, "ok")
    });
    // graft-engine says it asked for the process 80 ms ago.
    let spawned = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() - 80_000_000;
    let e = env(&[("GRAFT_SPAWN_UNIX_NANOS", spawned.to_string())]);
    let (code, out, err) = run(&app, &["--graft-batch=1"], &e, req("GET", "/nap", ""));
    assert_eq!(code, 0);
    let num = |name: &str| -> u64 {
        out.split("\r\n")
            .find_map(|l| l.strip_prefix(&format!("{name}: ")))
            .unwrap_or_else(|| panic!("no {name} in {out:?}"))
            .parse()
            .unwrap()
    };
    assert!(num("X-Graft-Boot-Us") >= 80_000);
    assert!(num("X-Graft-Handler-Us") >= 25_000);
    assert!(err.contains("[graft-rs]") && err.contains("boot_us="), "{err}");
}

/// Reads from a channel: bytes arrive when the test sends them, EOF when it hangs up.
struct ChanReader {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}
impl std::io::Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[test]
fn an_answer_is_written_before_the_input_has_even_ended() {
    let mut app = App::new();
    app.get("/fast", |c: &mut Ctx| c.string(200, "fast"));
    let (in_tx, in_rx) = std::sync::mpsc::channel();
    let (first_tx, first_rx) = std::sync::mpsc::channel();
    let input = BufReader::new(ChanReader { rx: in_rx, buf: Vec::new(), pos: 0 });
    let mut out = FirstWrite { buf: Vec::new(), first: first_tx, sent: false };
    std::thread::scope(|s| {
        let server = s.spawn(|| app.serve(input, &mut out));
        in_tx.send(req("GET", "/fast", "")).unwrap(); // stdin stays open
        let heard = first_rx.recv_timeout(Duration::from_secs(2));
        drop(in_tx);
        server.join().unwrap().unwrap();
        assert!(heard.is_ok(), "the first request was not handled until the input ended: the SDK is not listening");
    });
}

#[test]
fn a_handler_calls_another_service_over_the_pipe() {
    let mut app = App::new();
    app.post("/relay", |c: &mut Ctx| {
        let body = c.body().to_vec();
        match c.service("notes", "post", "items?x=1", &body) {
            Ok((status, reply)) => c.string(status, &String::from_utf8_lossy(&reply)),
            Err(e) => c.string(500, &e),
        }
    });
    let o = under_graft_engine(&app, &["--graft-batch=1"], req("POST", "/relay", "hello"), 201, "made", 1);
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!((o.answers[0].status, body(&o.answers[0])), (201, "made".to_string()));
    assert_eq!((o.calls[0].method.as_str(), o.calls[0].uri.as_str(), o.calls[0].body.as_str()), ("POST", "/service/notes/items?x=1", "hello"));
}

#[test]
fn another_accounts_service_is_named_account_at_service_and_malformed_names_are_refused() {
    let mut app = App::new();
    app.get("/x", |c: &mut Ctx| match c.service("beta@notes", "GET", "/items", b"") {
        Ok((s, _)) => c.status(s),
        Err(e) => c.string(500, &e),
    });
    let o = under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/x", ""), 204, "", 1);
    assert_eq!(o.calls[0].uri.as_str(), "/service/beta@notes/items");
    for bad in ["@notes", "beta@", "Beta@notes", "a@b@c", "a/b@c", "beta@no/tes"] {
        let mut app = App::new();
        let name = bad.to_string();
        app.get("/bad", move |c: &mut Ctx| match c.service(&name, "GET", "/", b"") {
            Err(e) => c.string(400, &e),
            Ok(_) => c.status(200),
        });
        let o = under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/bad", ""), 200, "", 1);
        assert_eq!(o.answers[0].status, 400, "{bad}");
        assert!(o.calls.is_empty(), "{bad}");
    }
}

#[test]
fn a_service_name_that_is_not_a_process_id_is_refused_before_anything_is_sent() {
    let mut app = App::new();
    app.get("/bad", |c: &mut Ctx| match c.service("a/b", "GET", "/", b"") {
        Err(e) => c.string(400, &e),
        Ok(_) => c.status(200),
    });
    let o = under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/bad", ""), 200, "", 1);
    assert_eq!(o.answers[0].status, 400);
    assert!(o.calls.is_empty());
}

fn tagged(target: &str, id: &str) -> Vec<u8> {
    let mut r = Request::new("GET", target);
    r.set_header("Host", "t");
    r.set_header("X-Graft-Req", id);
    r.to_bytes()
}

#[test]
fn a_request_graft_engine_tagged_is_answered_as_soon_as_it_is_ready_and_carries_its_id() {
    let mut app = App::new();
    app.get("/slow", |c: &mut Ctx| {
        std::thread::sleep(Duration::from_millis(250));
        c.string(200, "slow")
    });
    app.get("/fast", |c: &mut Ctx| c.string(200, "fast"));
    let got = serve(&app, batch(&[tagged("/slow", "7"), tagged("/fast", "8")]));
    let ids: Vec<&str> = got.iter().map(|r| r.header("X-Graft-Req").unwrap()).collect();
    assert_eq!(ids, ["8", "7"], "graft-engine matches answers by id, so the fast one does not wait");
    assert_eq!(body(&got[0]), "fast");
    assert_eq!(body(&got[1]), "slow");
}

#[test]
fn untagged_requests_are_still_answered_in_order() {
    let mut app = App::new();
    app.get("/slow", |c: &mut Ctx| {
        std::thread::sleep(Duration::from_millis(100));
        c.string(200, "slow")
    });
    app.get("/fast", |c: &mut Ctx| c.string(200, "fast"));
    let got = serve(&app, batch(&[req("GET", "/slow", ""), req("GET", "/fast", ""), tagged("/fast", "9")]));
    let plain: Vec<String> = got.iter().filter(|r| r.header("X-Graft-Req").is_none()).map(body).collect();
    assert_eq!(plain, ["slow", "fast"], "requests without an id keep their order among themselves");
    assert_eq!(got.iter().filter(|r| r.header("X-Graft-Req") == Some("9")).count(), 1);
}

// ---- WebSockets ----

/// An app whose one handler runs `f`, and what it called.
fn ws_call(status: u16, reply: &'static str, f: impl Fn(&mut Ctx) + Send + Sync + 'static) -> Outcome {
    let mut app = App::new();
    app.get("/go", f);
    under_graft_engine(&app, &["--graft-batch=1"], req("GET", "/go", ""), status, reply, 1)
}

fn first_call(o: &Outcome) -> (String, String, String) {
    (o.calls[0].method.clone(), o.calls[0].uri.clone(), o.calls[0].body.clone())
}

#[test]
fn publish_leaves_as_a_publish_call_and_returns_how_many_heard_it() {
    let o = ws_call(200, "3", |c: &mut Ctx| {
        let n = c.publish("room", b"news").unwrap();
        c.string(200, &n.to_string());
    });
    assert_eq!(first_call(&o), ("POST".into(), "/ws/publish/room".into(), "news".into()));
    assert_eq!(body(&o.answers[0]), "3");
}

#[test]
fn channel_names_are_escaped_and_binary_is_marked() {
    let o = ws_call(200, "0", |c: &mut Ctx| {
        c.publish("a b/c", b"x").unwrap();
        c.publish_binary("room", &[0xff]).unwrap();
        c.status(204);
    });
    assert_eq!(o.calls[0].uri, "/ws/publish/a%20b%2Fc");
    assert_eq!(o.calls[1].uri, "/ws/publish/room?type=binary");
}

#[test]
fn connection_calls_use_the_connection_id() {
    let o = ws_call(204, "", |c: &mut Ctx| {
        c.ws_subscribe(7, "room").unwrap();
        c.ws_unsubscribe(7, "room").unwrap();
        c.ws_send(7, b"psst").unwrap();
        c.ws_close(7, 4001, "bye now").unwrap();
        c.status(204);
    });
    let seen: Vec<(String, String, String)> = o.calls.iter().map(|c| (c.method.clone(), c.uri.clone(), c.body.clone())).collect();
    assert_eq!(
        seen,
        vec![
            ("PUT".into(), "/ws/subscribe/7/room".into(), "".into()),
            ("DELETE".into(), "/ws/subscribe/7/room".into(), "".into()),
            ("POST".into(), "/ws/send/7".into(), "psst".into()),
            ("DELETE".into(), "/ws/conn/7?code=4001&reason=bye%20now".into(), "".into()),
        ]
    );
}

#[test]
fn an_error_status_from_graft_engine_is_an_error_and_an_empty_channel_is_refused_unsent() {
    let o = ws_call(404, "no such connection", |c: &mut Ctx| {
        let e = c.ws_send(9, b"x").unwrap_err();
        let empty = c.publish("", b"x").is_err();
        c.string(200, &format!("{e}|{empty}"));
    });
    assert!(body(&o.answers[0]).contains("no such connection"), "{}", body(&o.answers[0]));
    assert!(body(&o.answers[0]).ends_with("|true"));
    assert_eq!(o.calls.len(), 1, "the empty channel was refused before anything was sent");
}

fn event(method: &str, target: &str, text: &str, headers: &[(&str, &str)]) -> Vec<u8> {
    let mut r = Request::new(method, target);
    r.set_header("Host", "t");
    for (k, v) in headers {
        r.set_header(k, v);
    }
    r.body = text.as_bytes().to_vec();
    r.to_bytes()
}

#[test]
fn the_websocket_helper_routes_the_three_events() {
    use graft::WebSocket;
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let (s1, s2) = (seen.clone(), seen.clone());
    let mut app = App::new();
    app.websocket(
        "/chat",
        WebSocket::new()
            .on_connect(|c: &mut Ctx| {
                if c.query("deny") == "1" {
                    return Err("not allowed".to_string());
                }
                Ok(vec!["room".to_string(), "lobby".to_string()])
            })
            .on_message(move |c: &mut Ctx| {
                s1.lock().unwrap().push(format!("msg:{}:{}", c.ws_conn(), String::from_utf8_lossy(c.body())));
                let reply = format!("echo:{}", String::from_utf8_lossy(c.body()));
                c.string(200, &reply);
            })
            .on_close(move |c: &mut Ctx| s2.lock().unwrap().push(format!("close:{}", c.ws_conn()))),
    );
    let got = serve(
        &app,
        batch(&[
            event("GET", "/chat", "", &[("X-Graft-WS", "connect")]),
            event("GET", "/chat?deny=1", "", &[("X-Graft-WS", "connect")]),
            event("POST", "/chat", "hello", &[("X-Graft-WS", "message"), ("X-Graft-WS-Conn", "5")]),
            event("DELETE", "/chat", "", &[("X-Graft-WS", "close"), ("X-Graft-WS-Conn", "5")]),
            event("GET", "/chat", "", &[]),
            event("POST", "/chat", "x", &[("X-Graft-WS", "connect")]),
        ]),
    );
    assert_eq!((got[0].status, got[0].header("X-Graft-WS-Subscribe")), (200, Some("room,lobby")));
    assert_eq!((got[1].status, body(&got[1])), (403, "not allowed".to_string()));
    assert_eq!((got[2].status, body(&got[2])), (200, "echo:hello".to_string()));
    assert_eq!(got[3].status, 204);
    assert_eq!(got[4].status, 400, "a plain request to a websocket path");
    assert_eq!(got[5].status, 400, "an event that does not match its method");
    // Handlers run on their own threads, so only the set of events is certain, not their order.
    let mut events = seen.lock().unwrap().clone();
    events.sort();
    assert_eq!(events.join(","), "close:5,msg:5:hello");
}

#[test]
fn a_schedule_written_in_words_is_sent_to_graft_engine_as_is() {
    let mut app = App::new();
    app.cron("nightly", "  every   day at 3am ", |c: &mut Ctx| c.status(200));
    let o = under_graft_engine(&app, &["--graft-init"], Vec::new(), 204, "", 0);
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(o.calls[0].body.as_str(), "nightly every day at 3am\n");
}

// ---- typed schedules --------------------------------------------------------

mod typed_schedules {
    use super::*;
    use graft::{Month, Schedule, Weekday};
    use std::time::Duration;

    #[test]
    fn become_five_fields() {
        for (got, want) in [
            (Schedule::daily(3, 0), "0 3 * * *"),
            (Schedule::daily(15, 30), "30 15 * * *"),
            (Schedule::every(Duration::from_secs(6 * 3600)), "0 */6 * * *"),
            (Schedule::every(Duration::from_secs(3600)), "0 * * * *"),
            (Schedule::hourly(30), "30 * * * *"),
            (Schedule::weekly(&[Weekday::Mon], 9, 0), "0 9 * * 1"),
            (Schedule::weekly(&[Weekday::Fri, Weekday::Mon, Weekday::Fri], 9, 0), "0 9 * * 1,5"),
            (Schedule::weekdays(8, 30), "30 8 * * 1-5"),
            (Schedule::weekends(10, 0), "0 10 * * 0,6"),
            (Schedule::monthly(15, 6, 30), "30 6 15 * *"),
            (Schedule::yearly(Month::Mar, 5, 9, 0), "0 9 5 3 *"),
            (Schedule::yearly(Month::Feb, 29, 0, 0), "0 0 29 2 *"),
        ] {
            assert_eq!(got.as_ref() as &str, want);
        }
    }

    #[test]
    fn that_cannot_exist_panic_where_they_are_written() {
        let bad: Vec<(&str, Box<dyn Fn()>)> = vec![
            ("25:00", Box::new(|| { Schedule::daily(24, 0); })),
            ("minute 60", Box::new(|| { Schedule::daily(3, 60); })),
            ("hourly 60", Box::new(|| { Schedule::hourly(60); })),
            ("every 90 minutes", Box::new(|| { Schedule::every(Duration::from_secs(90 * 60)); })),
            ("every 24 hours", Box::new(|| { Schedule::every(Duration::from_secs(24 * 3600)); })),
            ("every 5 minutes", Box::new(|| { Schedule::every(Duration::from_secs(300)); })),
            ("no weekday", Box::new(|| { Schedule::weekly(&[], 9, 0); })),
            ("day 0", Box::new(|| { Schedule::monthly(0, 0, 0); })),
            ("day 32", Box::new(|| { Schedule::monthly(32, 0, 0); })),
            ("april 31", Box::new(|| { Schedule::yearly(Month::Apr, 31, 0, 0); })),
            ("feb 30", Box::new(|| { Schedule::yearly(Month::Feb, 30, 0, 0); })),
        ];
        for (name, f) in bad {
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err(), "{name} should panic");
        }
    }

    #[test]
    fn cron_takes_a_typed_schedule_or_a_string() {
        let mut app = App::new();
        app.cron("nightly", Schedule::daily(3, 0), |c: &mut Ctx| c.status(200));
        app.cron("raw", "0 4 * * *", |c: &mut Ctx| c.status(200));
        let o = under_graft_engine(&app, &["--graft-init"], Vec::new(), 204, "", 0);
        assert_eq!(o.code, 0, "{}", o.err);
        assert_eq!(o.calls[0].body.as_str(), "nightly 0 3 * * *\nraw 0 4 * * *\n");
    }
}

#[test]
fn http_mode_serves_registered_routes_and_manifest_still_prints() {
    use std::io::Read as _;
    let mut app = App::new();
    app.get("/hello/:name", |c: &mut Ctx| {
        let n = c.param("name").to_string();
        c.string(200, &format!("hello {n}"));
    });
    app.egress(&["api.example.com"]);
    let app = Arc::new(app);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (read_half, write_half) = std::io::pipe().unwrap();
    let out = Arc::new(Mutex::new(Vec::new()));
    let out2 = out.clone();
    let app2 = app.clone();
    let handle = std::thread::spawn(move || {
        let mut w = out2.lock().unwrap();
        app2.run_http_with(&[], &|_| None, BufReader::new(read_half), &mut *w, &mut std::io::sink(), listener)
    });
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.write_all(b"GET /hello/world HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    assert!(text.contains("200") && text.contains("hello world"), "{text}");
    assert!(!text.contains("X-Graft-"), "engine bookkeeping stays off the wire: {text}");
    drop(write_half);
    assert_eq!(handle.join().unwrap(), 0);
    // The manifest still prints (and still carries the declared egress).
    let mut outv: Vec<u8> = Vec::new();
    let code = app.run_with(&["--graft-manifest".to_string()], &|_| None, Cursor::new(Vec::new()), &mut outv, &mut std::io::sink());
    assert_eq!(code, 0);
    let text = String::from_utf8_lossy(&outv).to_string();
    assert!(text.contains(r#""egress":["api.example.com"]"#), "{text}");
}
