# graft SDKs

Libraries for writing a **graft service**: a short-lived executable that graft engine starts, hands a batch
of HTTP requests on its standard input, and reads the answers from its standard output. The same SDK
exists for four languages and they behave alike: routes, `init`, a cache, calls to other services,
cron jobs, WebSockets.

| Folder | Language | Package |
|---|---|---|
| `go/` | Go | `github.com/Mercance-Cloud/SDK/go` (package `graft`) |
| `rust/` | Rust | `graft` |
| `python/` | Python 3 (standard library only, single-threaded) | `graft` |
| `node/` | Node 22+ / TypeScript (no runtime dependencies) | `graft` |

## Install

- **Go:** `go get github.com/Mercance-Cloud/SDK/go@v0.3.0`, then `import graft "github.com/Mercance-Cloud/SDK/go"`.
  Versions are tags `go/vX.Y.Z` (a Go module in a subfolder).
- **Node:** in `package.json`, `"graft": "https://raw.githubusercontent.com/Mercance-Cloud/SDK/node-v0.3.0/node/release/graft-0.3.0.tgz"`
  (the built package; no git or registry needed, so it installs inside slim build images too).
  Releases are tags `node-vX.Y.Z`: `cd node && npm run build && npm pack --pack-destination release`.

A service must not point at a local copy of the SDK (`replace … => ../…`, `file:../…`): a server build only has
the uploaded project, so the SDK has to come from here.

Each language folder is self-contained: the Rust SDK carries its HTTP/1.1 parser as a module (`rust/src/http_parser.rs`),
and no SDK folder depends on a sibling repo. (The CLI vendors its own parser/CORS crates under `crates/`.)

`examples/` holds small services in Go, Rust and Python, and `examples/graft.conf`, a sample config for the
graft-engine router that runs them.

Test everything: `cargo test --workspace`, `cd go && go test ./...`, `cd node && npm install && npm test`,
`cd python && python3 -m unittest discover -s tests`.

## The contract

- **Requests in:** HTTP/1.1 requests on stdin, the process started with `--graft-serve` (it serves
  until stdin ends). graft-engine tags each with `X-Graft-Req: <id>`; the SDK echoes it on the answer, so
  answers may come back in any order. **Answers out:** HTTP/1.1 responses on stdout, each with a
  `Content-Length`. Chunked bodies are not supported. (`--graft-batch=<n>`, the older run-once form,
  is still understood by the SDKs.)
- **Warm workers, ended by graft-engine:** a process stays running between requests so the next one costs
  about 2 ms instead of about 45 ms. graft-engine alone decides when it ends, so a modified SDK cannot keep it
  alive: after `idle_ms` (default **50**) without traffic it closes the pipe, and kills the process if it
  has not exited `kill_grace_ms` (200) later. It also kills a process whose request outlives
  `request_timeout` (504), replaces one after `max_lifetime_ms` (600000) or `max_requests`, and ends
  every process when graft-engine stops. More workers start under load: a worker takes one request at a time unless its process says
  otherwise (`concurrency <process> <n>`; the Go SDK answers side by side, so give it 16), up to `max_workers` processes
  in all, draining ones included; past that a request waits on a busy worker, or gets a 503 when every worker is draining.
  A worker waiting on a service call counts as busy, since the call may come back to it. `request_timeout_ms` is also how long an
  executable may take. What graft-engine will not let one worker do: leave more than 8 MB of replies unread, wait on more than 32
  service calls at once (a 429), register more than 64 cron jobs, or keep itself alive by writing answers nobody asked
  for. On Windows every worker also dies with graft-engine, however graft-engine ends (a job object). All of these are config lines and can be overridden by environment variables:
  `GRAFT_IDLE_MS`, `GRAFT_KILL_GRACE_MS`, `GRAFT_MAX_LIFETIME_MS`, `GRAFT_MAX_REQUESTS`,
  `GRAFT_MAX_WORKERS`, `GRAFT_WORKER_CONCURRENCY`.
- **Client IP:** graft-engine sets `X-Graft-Client-IP` and discards any value the client sent.
- **Process:** each executable is a named `process` in the config. Its ID prefixes every
  cache key (`<process>:<key>`), so processes cannot see each other's entries.
- **Cache:** executables call graft-engine over the same stdin/stdout pipes as their requests (no
  network, no token). In Go: `h.Cache.Put / Get / Delete`; in Rust: `c.cache().put/get/delete`.
  Every value has a lifetime: `put` takes the ttl as a required argument (Go `time.Duration`, Rust
  `Duration`, Python and Node seconds), rounded up to whole seconds; a ttl that is not positive is refused and
  nothing is stored (Go and Rust return an error, Python raises `ValueError`, Node throws `RangeError`).
  Each process has a cache budget (set by your plan); the oldest entries are evicted to fit,
  and one value bigger than the whole budget gets 413.
- **Limits:** `request_timeout_ms` (default 10000, whole request) and `max_connections`
  (default 1024, extra connections get 503).
- **Stdout belongs to the protocol:** the Go library points `os.Stdout` at stderr, so a stray
  `fmt.Println` in a handler can't corrupt the responses. Responses over 10 MiB become a 500.
- **Init:** `app.Init(fn)` steps run once, when graft-engine deploys (starts) the executable with `--graft-init`, before its cron jobs are registered, and never while serving requests. A failing step stops the init run (logged) but the process still serves.
- **Cron:** declared in code, with a typed schedule (always UTC): Go `app.CronAt(graft.Daily(3*time.Hour), Heartbeat)`, `graft.Weekly(9*time.Hour, time.Monday, time.Friday)`, `graft.Every(6*time.Hour)`, `graft.Monthly(15, ...)`, `graft.Yearly(time.March, 5, ...)` (times of day are a `time.Duration` since midnight, days are `time.Weekday` and `time.Month`); Rust `Schedule::daily(3, 0)`, `Schedule::weekly(&[Weekday::Mon], 9, 0)`; Python `graft.daily(time(3))`, `graft.weekly(time(9), Weekday.MON)`, `graft.every(timedelta(hours=6))`. A schedule that cannot exist (hour 24, April 31st) is refused where it is written, before the service starts. The string forms remain: the schedule is 5 cron fields (`0 3 * * *`) or plain words, always UTC: `daily at 3am`, `every 6 hours`, `hourly at :30`, `every monday at 9am`, `every weekday at 8:30am`, `every monday and friday at noon`, `weekly on friday at 5pm`, `monthly on the 15th at 6:30am`, `yearly on march 5 at 9am`; with no time it means midnight. graft-engine reads the words (the SDKs pass them through) and stores the plain 5 fields. One it cannot read, or that would run more than once an hour, is refused with a 400 naming the job. A job may fire at most once an hour (graft-engine refuses a faster expression when the service registers it, with a 400 naming the job) and has no upper limit: it may run once in several years. The jobs are remembered in a small SQLite file, `graft-cron.sqlite` beside the config (`cron_db <file>` to move it, `cron_db off` to keep them in memory only): per job its schedule, when it was first registered and when it last ran (`SELECT process, job_key, schedule, registered_at, last_ran FROM cron_jobs`, Unix seconds, UTC). After a restart graft-engine carries on from it, and a job that came due while it was down runs once, not once per missed time. If the service is missing when a job is due, that run just fails and the job waits for its next time. At startup graft-engine
  runs each process once with `--graft-init` (after its Init steps) so it can send its schedules; when one is
  due, graft-engine runs the process with a `POST /__cron/<key>` request that carries
  `X-Graft-Cron`. Schedules are in memory and UTC.

Design: `docs/superpowers/specs/2026-12-11-graft-engine-design.md`.


## Python services

`python` (package `graft`, standard library only) works like the Go and Rust SDKs: routes, `init`,
`cron`, the cache and `c.service(...)`, all over the pipes. See `examples/py-services/hello.py`.

```python
import graft
app = graft.App()

@app.get("/hello/:name")
def hello(c):
    c.string(200, "hello, " + c.param("name"))

app.run()
```

- **Single-threaded by design:** one request at a time, in order, on the main thread. No threads and no
  extra processes inside the service; a call to graft-engine (a cache lookup, say) reads the pipe itself while it
  waits for its reply. Any concurrency comes from graft-engine running more workers, never from the script.
- **Its own Python, no collisions:** the config's `command` is any interpreter, so each service names its
  own (`process api /srv/venvs/api/bin/python ./app.py`, a different venv or version per service). Under
  `sandbox docker`, `image api python:3.11-slim` gives that service its own image; a bare command such
  as `python3` runs *inside* that image with the config folder mounted read-only, so install the SDK into the image.
- Test: `cd `python && python3 -m unittest discover -s tests`.

## Node.js / TypeScript services

`node` (package `graft`, no runtime dependencies) is the same SDK for Node: routes (`app.get("/x/:id", (c) => c.json(200, ...))`, async handlers),
`init`, the cache, service calls (`await c.service("name", "POST", "/path", body)`), cron with typed schedules (`app.cron("k", daily(at(3)), fn)`, `weekly(at(9), Weekday.Mon)`, `every(6)`, `hourly(30)`, `monthly`, `yearly`, `weekdays`, `weekends`, or the string forms), WebSockets (`app.websocket(path, {onConnect, onMessage, onClose})`, `c.publish`, `c.wsSend`, `c.wsClose`, ...), several headers of one name (`c.addHeader("Set-Cookie", ...)`) and the caller's address (`c.clientIp`). Requests are handled one at a time, in order, like Python (concurrency is graft-engine starting more workers). A stray `console.log` goes to stderr, never into the protocol.

It is written in TypeScript that Node 22.18+ runs directly (`node app.ts`); `npm run build` makes the plain JavaScript and `.d.ts` files in `dist/`, which is what `import "graft"` loads, so it works from `node_modules` too. A config line is `process svc node ./service.mjs`. Test: `cd `node && npm install && npm test` (build, strict type check of the source and the tests, then the tests). Checked on Node 22 only.


## Routes, middlewares, and routes that are only registered

A route is an exact path (`/health`), a pattern whose `:name` segments each match one segment
(`/sites/:id/pages/:page`), or either of those ending in `*name`, which matches whatever follows (`/files/*path`).
graft-engine matches the same patterns: it passes the program exactly the paths it registered and answers 404
for the rest. Where two routes match one path the most specific wins (a literal segment beats a `:name`).

A route takes any number of functions. Middlewares and the handler are the same kind of function; they run in
order, and the chain stops at the first one that answers (sets a status), as a middleware that refuses does:

- Go: `app.GET("/admin/:id", logRequest, requireAdmin, adminPage)`; `h.Answered()` says whether one has answered.
- Python: `app.get("/admin/:id", log_request, require_admin, admin_page)` (or `@app.get(...)` for one handler); `c.answered`.
- Node: `app.get("/admin/:id", logRequest, requireAdmin, adminPage)`; `c.answered`.
- Rust: `app.route("GET", "/admin/:id").with(log_request).with(require_admin).handle(admin_page)`; `c.answered()`.

With no function the route is only registered: `app.GET("/sites/:id")` (Go), `app.get("/sites/:id")` (Python,
Node), `app.route("GET", "/sites/:id")` (Rust). graft learns it from the manifest, and the program's own router
serves it (the SDK itself answers 404 for it). That is for a program that serves HTTP with its own server and
router (an image run in HTTP mode): it registers what it serves, and calls `app.HandleGraftRuns()` (Go),
`app.handle_graft_runs()` (Python, Rust) or `await app.handleGraftRuns()` (Node) first in its main. When
graft-engine runs it to ask (`--graft-manifest`) or to set it up (`--graft-init`), that answers and exits; any
other run goes on to serve. graft-engine asks an HTTP image by running its own entrypoint with the flag, so the
entrypoint must pass its arguments to the program (`exec ./app "$@"`). An image that does not answer is a plain
server: its routes are the ones in `mcloud.yaml`.

## Describing the app, and testing it

Every SDK registers routes and CORS rules in code and can print them: `<program> --graft-manifest` prints one JSON line
(`{"graft_manifest":1,"sdk":"go","routes":[...],"cors":{...}}`) and exits without serving. Patterns are reported as the
engine matches them (`/users/:id` as it is, `/files/*path` is `/files/*`), WebSocket paths are `WS <path>`. CORS is
written in code (`app.Cors(...)`/`CorsPath` in Go, `app.cors`/`cors_path` in Rust and Python, `app.cors`/`corsPath` in
Node); the engine enforces it before it starts the program.

Each SDK has a test client that needs no engine: it calls your handlers in process, with an injected clock
(`SetNow`/`Advance`; use `Now()` in handlers), an in-memory cache whose time to live follows that clock, init steps and
cron jobs you can run by key, stubbed service calls, and `manifest()`. Go: `app.Test()`; Rust: `app.test()`; Python:
`app.test()`; Node: `app.test()`. CORS decisions are not reimplemented in each SDK: the engine decides them
from the manifest's policy, and the CLI judges your policy locally with its own vendored copy of the engine's rules.

## Calling another account's service

A service name may be `account@service`: the call goes to that account's service, and succeeds only when both accounts
are in a group the platform put them in and the other side has made that service available to it. Anything else is
refused with the same answer, whatever the reason. The other service sees who called in `X-Graft-Caller`.

## WebSockets

The connections live in graft-engine (an executable is short-lived, a socket is not). The executable decides who may
connect, handles what clients say, and broadcasts by calling graft-engine over its pipe. Config: `route WS /chat chat`
(plus `ws_max_connections` 10000, `ws_max_per_service` 2500 so one service cannot take every slot, `ws_max_message_kb` 1024, `ws_ping_secs` 30, `ws_queue` 256, `ws_max_channels` 64).

1. **Connect.** The upgrade request goes to the process as an ordinary request marked `X-Graft-WS: connect`. A 2xx
   accepts (its `X-Graft-WS-Subscribe: room,lobby` header names the channels to join); any other status refuses
   and is sent to the client as it is. This is where a service checks a JWT or a session.
2. **Messages.** Each client message reaches the process as `POST <path>` with `X-Graft-WS: message`, `X-Graft-WS-Conn: <id>`
   and the message as the body. A 2xx with a body is sent back to that client; a status of 300 or more closes the
   connection with 1011.
3. **Close.** When a client leaves the process gets `DELETE <path>` with `X-Graft-WS: close`.
4. **Broadcast.** From any request, or a cron job, the process calls `publish(channel, data)` (Go `h.Publish`,
   Rust `c.publish`, Python `c.publish`), also `ws_subscribe`, `ws_unsubscribe`, `ws_send`, `ws_close`. Go code that is
   not inside a request (a background job, a queue listener) uses `app.Publish`, `app.PublishBinary` and `app.WSSend`. These
   travel over the pipe like cache calls. Channels and connections belong to the process that accepted them: it
   cannot hear, speak into or close another process's.

```go
app.WebSocket("/chat", graft.WebSocket{
    Connect: func(h *graft.Handler) ([]string, error) { return []string{"lobby"}, nil },
    Message: func(h *graft.Handler) { h.Publish("lobby", h.RawBody()) },
})
```

Slow clients are cut off rather than buffered (`ws_queue`), silent ones are pinged and dropped, and graft-engine removes every
`X-Graft-*` header from public requests so a client cannot pose as a WebSocket event. Each connection costs two threads in graft-engine;
it is built for thousands of connections, not hundreds of thousands. See `examples/services/hello` (Go) and `examples/rust-services/bench`.
