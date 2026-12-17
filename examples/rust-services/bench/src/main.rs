//! bench-rs: the Rust twin of examples/services/bench (Go). Same routes, same
//! algorithms, so the two can be compared through graft-engine.
//!
//!   GET /rs/ping
//!   GET /rs/via-go   (calls the Go service over the pipes)
//!   GET /rs/work/spin?ms=N     busy-wait N ms, polling Instant::now
//!   GET /rs/work/sleep?ms=N    thread::sleep N ms
//!   GET /rs/work/fib?n=N       naive recursive Fibonacci (N <= 42)
//!   GET /rs/work/mix?n=N       N rounds of xorshift64 (N <= 2_000_000_000)
//!   GET /rs/work/alloc?mb=N    allocate N MB and touch every 4 KB page (N <= 512)

use graft::{App, Ctx};
use std::hint::black_box;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The first thing the process does, so "process began" lands on the timeline.
static STARTED: OnceLock<Instant> = OnceLock::new();

fn main() {
    STARTED.get_or_init(Instant::now);
    let mut app = App::new();

    app.get("/rs/ping", |c: &mut Ctx| c.string(200, "pong"));
    // A chat room over WebSockets (config: `route WS /rs/chat bench-rs`): graft-engine holds the sockets.
    app.websocket(
        "/rs/chat",
        graft::WebSocket::new()
            .on_connect(|_c: &mut Ctx| Ok(vec!["rs-lobby".to_string()]))
            .on_message(|c: &mut Ctx| {
                let msg = c.body().to_vec();
                if let Err(e) = c.publish("rs-lobby", &msg) {
                    c.string(500, &e);
                }
            }),
    );
    // Calls the Go service over graft-engine's pipes (they share the `bench` network group).
    app.get("/rs/via-go", |c: &mut Ctx| match c.service("bench-go", "GET", "/go/ping", b"") {
        Ok((status, body)) => c.string(status, &format!("rust -> go: {}", String::from_utf8_lossy(&body))),
        Err(e) => c.string(502, &e),
    });
    app.get("/rs/work/spin", timed("spin", "ms", 0, 10_000, |n| spin(Duration::from_millis(n))));
    app.get("/rs/work/sleep", timed("sleep", "ms", 0, 10_000, |n| {
        std::thread::sleep(Duration::from_millis(n));
        n
    }));
    app.get("/rs/work/fib", timed("fib", "n", 0, 42, fib));
    app.get("/rs/work/mix", timed("mix", "n", 0, 2_000_000_000, mix));
    app.get("/rs/work/alloc", timed("alloc", "mb", 0, 512, alloc));

    // Runs once, when graft-engine deploys this executable (--graft-init).
    app.init(|cache| cache.put("bench-initialised-at", unix_nanos().to_string().as_bytes(), std::time::Duration::from_secs(86_400)));
    app.get("/rs/initialised", |c: &mut Ctx| match c.cache().get("bench-initialised-at") {
        Err(e) => c.string(500, &e),
        Ok(None) => c.string(404, "init has not run"),
        Ok(Some(v)) => c.string(200, &String::from_utf8_lossy(&v)),
    });

    app.run()
}

fn unix_nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

/// Wraps a heavy function as a handler that reports what it measured itself.
fn timed(
    name: &'static str,
    param: &'static str,
    lo: u64,
    hi: u64,
    f: impl Fn(u64) -> u64 + Send + Sync + 'static,
) -> impl Fn(&mut Ctx) + Send + Sync + 'static {
    move |c: &mut Ctx| {
        let n: u64 = match c.query(param).parse() {
            Ok(n) if (lo..=hi).contains(&n) => n,
            _ => return c.string(400, &format!("{param} must be a whole number from {lo} to {hi}")),
        };
        let t = Instant::now();
        let result = black_box(f(black_box(n)));
        let took = t.elapsed();
        let since = STARTED.get().map(|s| s.elapsed()).unwrap_or_default();
        c.string(
            200,
            &format!(
                "lang=rs fn={name} {param}={n} result={result} took_us={} since_process_start_us={} pid={}\n",
                took.as_micros(),
                since.as_micros(),
                std::process::id()
            ),
        )
    }
}

/// Burns CPU for `d` by polling the clock; returns how many polls it made.
fn spin(d: Duration) -> u64 {
    let end = Instant::now() + d;
    let mut polls = 0u64;
    while Instant::now() < end {
        polls += 1;
    }
    polls
}

fn fib(n: u64) -> u64 {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

/// A xorshift64 loop: pure integer work, no allocation.
fn mix(n: u64) -> u64 {
    let mut x: u64 = 88172645463325252;
    for _ in 0..n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    x
}

/// Allocates `mb` megabytes, writes to every page so it is really resident, and
/// returns a checksum so the work cannot be optimised away.
fn alloc(mb: u64) -> u64 {
    let mut buf = vec![0u8; (mb as usize) << 20];
    let mut sum = 0u64;
    let mut i = 0;
    while i < buf.len() {
        buf[i] = (i >> 12) as u8;
        sum += buf[i] as u64;
        i += 4096;
    }
    black_box(&buf);
    sum
}
