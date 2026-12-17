import json
import os
import sys
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from . import _http
from ._link import GraftError, Link
from ._router import Router
from ._manifest import Cors, engine_pattern, route_pattern
from ._testkit import TestClient
from .ctx import Cache, Ctx, Refused

_IMPORTED_NS = time.time_ns()  # the moment the SDK was imported: the earliest the script can measure itself
_CRON_KEY = __import__("re").compile(r"^[A-Za-z0-9_.-]{1,64}$")


def _text(status, msg):
    return status, [("Content-Type", "text/plain; charset=utf-8")], msg.encode()


def _render(status, headers, body):
    """The bytes of one answer. graft-engine's parser stops at a response bigger than its limits, which would
    fail every answer after it, so those become a 500 here."""
    data = _http.Response(status, headers, body).to_bytes()
    head_len = data.find(b"\r\n\r\n")
    if len(body) > _http.MAX_BODY_BYTES or head_len > _http.MAX_HEADER_BYTES:
        print("graft: response too large; answering 500 instead", file=sys.stderr)
        data = _http.Response(*_text(500, "response too large")).to_bytes()
    return data


def _chain(fns):
    """One handler running fns in order until one of them answers."""
    if len(fns) == 1:
        return fns[0]
    fns = tuple(fns)

    def run(c):
        for f in fns:
            f(c)
            if c.answered:
                return

    return run


class App:
    """The routes, init steps and cron jobs of one executable."""

    def __init__(self):
        self._router = Router()
        self._inits = []
        self._crons = {}
        self._link = Link()
        self._cache = Cache(self._link)
        self._decls = []  # what the manifest reports: (method, engine path)
        self._cors = None
        self._cors_paths = []
        self._egress = []  # external DNS names declared in code, reported in the manifest

    # -- routes ----------------------------------------------------------------------------
    def route(self, method, pattern, *fns, fn=None):
        """Registers a route for a method and pattern (`/users/:id`, `/files/*path`).

        With functions they run in order, middlewares first and the handler last; the chain stops at the first
        one that answers (c.status, c.string, c.send_json, c.send_bytes), as a middleware that refuses the request
        does. With none the route is only registered: graft learns it (the manifest reports it) and the program's
        own router serves it (this SDK answers 404 for it). Used as a decorator, `@app.get("/x")`, the decorated
        function becomes the route's handler. A duplicate route raises ValueError, since that is a bug."""
        if fn is not None:
            fns = fns + (fn,)
        method = method.upper()
        self._declare(method, route_pattern(pattern))
        if fns:
            self._router.add(method, pattern, _chain(fns))
            return fns[-1]

        def deco(f):
            self._router.add(method, pattern, f)
            return f

        return deco

    def get(self, pattern, *fns, fn=None):
        return self.route("GET", pattern, *fns, fn=fn)

    def head(self, pattern, *fns, fn=None):
        return self.route("HEAD", pattern, *fns, fn=fn)

    def post(self, pattern, *fns, fn=None):
        return self.route("POST", pattern, *fns, fn=fn)

    def put(self, pattern, *fns, fn=None):
        return self.route("PUT", pattern, *fns, fn=fn)

    def delete(self, pattern, *fns, fn=None):
        return self.route("DELETE", pattern, *fns, fn=fn)

    def patch(self, pattern, *fns, fn=None):
        return self.route("PATCH", pattern, *fns, fn=fn)

    def options(self, pattern, *fns, fn=None):
        return self.route("OPTIONS", pattern, *fns, fn=fn)

    def websocket(self, path, on_connect=None, on_message=None, on_close=None):
        """Serves the WebSocket clients of path (add `route WS <path> <process>` to graft-engine's config).
        on_connect(c) decides whether a client may join: return the channels to put it in, or raise
        graft.Refused(text) to turn it away (403). on_message(c) handles a message (c.body, c.ws_conn): answer
        with c.string(200, reply) to reply to that client, or answer nothing. A status of 300 or more ends
        the connection. on_close(c) is told a client has gone."""

        def refuse(c):
            c.string(400, "this path is for websocket clients")

        def get(c):
            if on_connect is None or c.header("X-Graft-WS") != "connect":
                return refuse(c)
            try:
                channels = on_connect(c)
            except Refused as e:
                return c.string(403, str(e))
            c.ws_accept(*(channels or ()))

        def post(c):
            if on_message is None or c.header("X-Graft-WS") != "message":
                return refuse(c)
            on_message(c)

        def delete(c):
            if c.header("X-Graft-WS") != "close":
                return refuse(c)
            if on_close is not None:
                on_close(c)
            c.status(204)

        self._router.add("GET", path, get)
        self._router.add("POST", path, post)
        self._router.add("DELETE", path, delete)
        self._declare("WS", engine_pattern(path))

    # -- the manifest: what the program says about itself --------------------------------------
    def _declare(self, method, path):
        if (method, path) not in self._decls:
            self._decls.append((method, path))

    def cors(self, rule):
        """Sets the CORS rule for every path that has no rule of its own (a graft.Cors). Call it once."""
        if self._cors is not None:
            raise ValueError("graft: cors: the app's cors rule is set twice")
        self._cors = rule

    def cors_path(self, pattern, rule):
        """Sets the CORS rule for the paths of one route pattern (translated the way routes are: "/public/*rest"
        covers "/public/*"). A path has at most one rule."""
        path = engine_pattern(pattern)
        if any(p == path for p, _ in self._cors_paths):
            raise ValueError(f"graft: cors_path: {path!r} already has a cors rule")
        self._cors_paths.append((path, rule))

    def egress(self, hosts):
        """Declares the external DNS names this program will contact (e.g. ["api.example.com"]).
        The manifest reports them and graft-engine confines this program's DNS to exactly these
        names: anything else does not resolve. The program makes those calls itself, directly —
        graft-engine only enforces the DNS."""
        for h in hosts:
            if h not in self._egress:
                self._egress.append(h)

    def manifest(self):
        """What --graft-manifest prints: the routes in the form graft-engine can serve, and the CORS rules."""
        m = {"graft_manifest": 1, "sdk": "python", "routes": [{"method": mth, "path": p} for mth, p in self._decls]}
        if self._egress:
            m["egress"] = list(self._egress)
        if self._cors is not None or self._cors_paths:
            cors = {}
            if self._cors is not None:
                cors["default"] = self._cors._fields()
            if self._cors_paths:
                cors["paths"] = [{"path": p, **r._fields()} for p, r in self._cors_paths]
            m["cors"] = cors
        return m

    def test(self):
        """A client to test this app without graft-engine: its cache becomes in-memory and its clock the test's.
        Calling it again starts over."""
        return TestClient(self)

    # -- deployment ------------------------------------------------------------------------
    def init(self, fn):
        """A setup step: fn(cache). Runs once, when graft-engine deploys the executable (the run started with
        --graft-init), in declaration order, before the cron jobs are registered; never while serving.
        Raising stops the init run: later steps and the cron registration are skipped and the exit code is 1."""
        self._inits.append(fn)
        return fn

    def cron(self, key, spec, fn=None):
        """Declares a cron job. spec is a typed graft.Schedule (graft.daily(time(3))), 5 cron fields ("0 3 * * *") or words ("daily at 3am", "every monday at 9am"),
        always UTC, read by graft-engine (it refuses a job it cannot read or that would run more than hourly); graft-engine runs it by calling this executable with
        POST /__cron/<key>. Use as a decorator, or pass fn."""
        if not _CRON_KEY.match(key):
            raise ValueError(f"graft: cron key {key!r} must be 1-64 characters from A-Z a-z 0-9 . _ -")
        fields = str(spec).split()
        if not fields:
            raise ValueError("graft: cron spec is empty")
        if key in self._crons:
            raise ValueError(f"graft: cron key {key!r} registered twice")

        def register(f):
            self._crons[key] = (" ".join(fields), f)
            return f

        if fn is not None:
            register(fn)
            return fn
        # as a decorator: reserve the key now so a duplicate is caught at the decorator line
        self._crons[key] = (" ".join(fields), None)
        return register

    # -- running ---------------------------------------------------------------------------
    def run(self, argv=None, env=None, rfile=None, wfile=None, errfile=None):
        """The executable's main. Called with no arguments it is the process entry point and never
        returns: --graft-init runs setup and registers cron jobs, anything else serves the batch on stdin
        to stdout. Called with streams (tests) it returns the exit code."""
        process_mode = wfile is None
        if process_mode:
            argv, env = sys.argv[1:], dict(os.environ)
            rfile, wfile, errfile = sys.stdin.buffer, sys.stdout.buffer, sys.stderr
            sys.stdout = sys.stderr  # stdout belongs to the protocol: a stray print() must not corrupt it
        env = env or {}
        entered = _IMPORTED_NS if process_mode else time.time_ns()
        code = self._run(argv or [], env, rfile, wfile, errfile or sys.stderr, entered)
        if process_mode:
            wfile.flush()
            sys.stderr.flush()
            sys.exit(code)
        return code

    # -- HTTP mode: the same App serving its own HTTP server -----------------------------------
    # Routes, CORS registration, cache, cron and init are exactly the pipe mode's; only who calls
    # the handlers changes. The pipe link stays alive on a reader thread (cache/cron/service
    # calls from handlers, cron fires arriving over the pipe), and --graft-manifest/--graft-init
    # behave identically.
    def http_server(self, address):
        """A ThreadingHTTPServer serving this app's routes on `address` (not yet serving)."""
        app = self

        class Handler(BaseHTTPRequestHandler):
            def _go(self):
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length) if length else b""
                req = _http.Request(self.command, self.path, list(self.headers.items()), body)
                status, headers, rbody = app._handle(req, None)
                self.send_response(status)
                for k, v in headers:
                    if k.lower().startswith("x-graft-"):
                        continue
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(rbody)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(rbody)

            do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_HEAD = _go

            def log_message(self, *args):
                pass

        return ThreadingHTTPServer(address, Handler)

    def _pipe_reader(self, rfile):
        """HTTP mode's stdin reader: replies go to their waiting calls; requests (cron fires)
        are dispatched and answered on stdout like pipe-mode requests."""
        try:
            while True:
                m = _http.read_message(rfile)
                if m is None:
                    break
                if isinstance(m, _http.Response):
                    self._link.deliver(m)
                    continue
                status, headers, body = self._handle(m, None)
                rid = m.header("X-Graft-Req")
                if rid is not None:
                    headers = headers + [("X-Graft-Req", rid)]
                try:
                    self._link.send(_render(status, headers, body))
                except OSError:
                    break
        except Exception:  # noqa: BLE001 - a broken pipe ends the reader; waiting calls are woken below
            pass
        self._link.end_threaded()

    def handle_graft_runs(self, argv=None, rfile=None, wfile=None, errfile=None):
        """For a program that serves HTTP with its own server and router and uses this App only to tell graft what
        it serves (routes registered with no function, CORS, egress). Call it first: when graft-engine runs the
        program to ask (--graft-manifest) or to set it up (--graft-init: init steps and cron jobs), it answers and
        exits; otherwise it returns None and the program goes on to serve. Cache, cron fires and service calls need
        run_http(). Called with streams (tests) it returns the exit code instead of exiting."""
        process_mode = wfile is None
        argv = sys.argv[1:] if argv is None else argv
        if "--graft-manifest" not in argv and "--graft-init" not in argv:
            return None
        if process_mode:
            rfile, wfile, errfile = sys.stdin.buffer, sys.stdout.buffer, sys.stderr
            sys.stdout = sys.stderr  # what the program prints meanwhile must not mix with the reply
        code = self._run(argv, {}, rfile, wfile, errfile or sys.stderr, 0)
        if process_mode:
            wfile.flush()
            sys.exit(code)
        return code

    def run_http(self, argv=None, env=None, rfile=None, wfile=None, errfile=None, server_address=None):
        """The executable's main in HTTP mode. Called with no arguments it never returns:
        --graft-manifest/--graft-init behave as in run(); otherwise the pipe link runs on a
        background reader thread and the program serves HTTP on $PORT (8080 when unset).
        Called with streams and a server_address (tests) it returns the exit code."""
        process_mode = wfile is None
        if process_mode:
            argv, env = sys.argv[1:], dict(os.environ)
            rfile, wfile, errfile = sys.stdin.buffer, sys.stdout.buffer, sys.stderr
            sys.stdout = sys.stderr  # stdout belongs to the protocol, as in run()
        env = env or {}
        argv = argv or []
        err = errfile or sys.stderr
        if "--graft-manifest" in argv:
            wfile.write((json.dumps(self.manifest(), separators=(",", ":")) + "\n").encode())
            wfile.flush()
            code = 0
            if process_mode:
                sys.exit(code)
            return code
        self._link.attach_threaded(wfile, rfile)
        reader = threading.Thread(target=self._pipe_reader, args=(rfile,), daemon=True)
        reader.start()
        if "--graft-init" in argv:
            try:
                self._init_run()
                code = 0
            except Exception as e:  # noqa: BLE001
                print(e if isinstance(e, GraftError) else f"graft: init failed: {e}", file=err)
                code = 1
            if process_mode:
                wfile.flush()
                sys.exit(code)
            return code
        if server_address is None:
            try:
                port = int(env.get("PORT", "8080"))
            except ValueError:
                port = 8080
            server_address = ("0.0.0.0", port)
        server = self.http_server(server_address)
        print(f"[graft-py] serving HTTP on {server.server_address}", file=err)
        try:
            server.serve_forever()
            code = 0
        except KeyboardInterrupt:
            code = 0
        except Exception as e:  # noqa: BLE001
            print(f"graft: {e}", file=err)
            code = 1
        finally:
            server.server_close()
        if process_mode:
            wfile.flush()
            sys.exit(code)
        return code

    def _run(self, argv, env, rfile, wfile, err, entered):
        if "--graft-manifest" in argv:
            wfile.write((json.dumps(self.manifest(), separators=(",", ":")) + "\n").encode())
            wfile.flush()
            return 0
        self._link.attach(wfile, rfile)
        if "--graft-init" in argv:
            try:
                self._init_run()
                return 0
            except Exception as e:  # noqa: BLE001 - whatever an init step raises ends the run
                print(e if isinstance(e, GraftError) else f"graft: init failed: {e}", file=err)
                return 1
        boot_us = None
        try:
            spawned = int(env.get("GRAFT_SPAWN_UNIX_NANOS", ""))
            if spawned > 0 and entered >= spawned:
                boot_us = (entered - spawned) // 1000
        except ValueError:
            pass
        expected = 0
        for a in argv:
            if a.startswith("--graft-batch="):
                try:
                    expected = max(0, int(a.split("=", 1)[1]))
                except ValueError:
                    pass
        started = time.perf_counter()
        problem = self._serve(boot_us, expected)
        print(
            f"[graft-py] pid={os.getpid()} boot_us={-1 if boot_us is None else boot_us} "
            f"serve_us={int((time.perf_counter() - started) * 1e6)} started_at_unix_nanos={entered}",
            file=err,
        )
        if problem:
            print(f"graft: {problem}", file=err)
            return 1
        return 0

    def _run_inits(self):
        for i, step in enumerate(self._inits, 1):
            try:
                step(self._cache)
            except Exception as e:  # noqa: BLE001
                raise GraftError(f"graft: init step {i} failed: {e}") from e

    def _init_run(self):
        self._run_inits()
        body = "".join(f"{k} {self._crons[k][0]}\n" for k in sorted(self._crons)).encode()
        status, reply = self._link.call("PUT", "/cron", body)
        if status // 100 != 2:
            raise GraftError(f"graft: register: status {status}: {reply.decode(errors='replace').strip()}")

    def serve(self, rfile, wfile):
        """Serves requests from rfile to wfile (no graft-engine needed): returns an error string or None."""
        self._link.attach(wfile, rfile)
        return self._serve(None, 0)

    def _serve(self, boot_us, expected):
        """One request at a time, in order, each answered as soon as it is handled: the answer is written
        before the next request is even read, so the input need not end first. (One thread, no extra
        processes: concurrency, when wanted, is graft-engine starting more workers.)"""
        answered = 0
        while True:
            try:
                req = self._link.read_request()
            except (_http.ParseError, ValueError, OSError) as e:
                return str(e)  # the requests before it were already answered
            if req is None:
                return None
            try:
                status, headers, body = self._handle(req, boot_us)
                rid = req.header("X-Graft-Req")
                if rid is not None:
                    headers = headers + [("X-Graft-Req", rid)]  # graft-engine matches answers to requests by this id
                self._link.send(_render(status, headers, body))
                boot_us = None  # a process is started once: only its first answer reports the start
            except OSError as e:
                return f"cannot write an answer: {e}"
            answered += 1
            if expected and answered >= expected:
                return None  # everything this run was handed is answered; do not wait for the input to end

    def _handle(self, req, boot_us):
        started = time.perf_counter()
        try:
            status, headers, body = self._dispatch(req)
        except Exception:  # noqa: BLE001 - a handler bug is a 500 for this request only
            traceback.print_exc(file=sys.stderr)
            status, headers, body = _text(500, "internal error")
        # graft-engine turns these into Server-Timing and removes them before the client sees them.
        headers = headers + [("X-Graft-Handler-Us", str(int((time.perf_counter() - started) * 1e6)))]
        if boot_us is not None:
            headers.append(("X-Graft-Boot-Us", str(boot_us)))
        return status, headers, body

    def _dispatch(self, req):
        path = req.path
        # A cron fire is graft-engine's own request, marked by a header it adds (and strips from outsiders).
        cron_key = path[len("/__cron/"):] if path.startswith("/__cron/") else None
        claimed = req.header("X-Graft-Cron")
        if cron_key is not None and claimed is not None:
            job = self._crons.get(cron_key)
            if job is None or job[1] is None or claimed != cron_key:
                return _text(404, "not found")
            ctx = Ctx(req, {}, self._cache, self._link)
            job[1](ctx)
            return ctx._result()
        fn, params, status = self._router.lookup(req.method, path)
        if status == 404:
            return _text(404, "not found")
        if status == 405:
            return _text(405, "method not allowed")
        ctx = Ctx(req, params, self._cache, self._link)
        fn(ctx)
        return ctx._result()
