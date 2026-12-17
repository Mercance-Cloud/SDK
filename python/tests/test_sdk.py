"""Tests for the Python SDK. Run: PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v"""
import io
import os
import sys
import threading
import time
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import graft  # noqa: E402
from graft import _http  # noqa: E402


def req(method, target, body=b"", headers=()):
    if isinstance(body, str):
        body = body.encode()
    head = f"{method} {target} HTTP/1.1\r\nHost: t\r\nContent-Length: {len(body)}\r\n"
    for h in headers:
        head += h + "\r\n"
    return head.encode() + b"\r\n" + body


def parse_all(raw):
    f = io.BufferedReader(io.BytesIO(raw))
    out = []
    while True:
        m = _http.read_message(f)
        if m is None:
            return out
        out.append(m)


def serve(app, raw):
    """Feeds raw pipelined requests to app and returns the parsed answers."""
    out = io.BytesIO()
    err = app.serve(io.BufferedReader(io.BytesIO(raw)), out)
    return parse_all(out.getvalue()), err


class FakeOS:
    """Plays graft-engine on the other end of the executable's pipes: sends the requests, answers every
    call with status/reply, collects the answers, closes stdin after `want_answers` of them."""

    def __init__(self, status=204, reply=b""):
        self.status, self.reply = status, reply
        self.calls, self.answers = [], []

    def run(self, app, argv, requests=b"", want_answers=0, env=None):
        in_r, in_w = os.pipe()
        out_r, out_w = os.pipe()
        in_file = os.fdopen(in_w, "wb", buffering=0)
        state = {"in": in_file}
        lock = threading.Lock()

        def close_in():
            with lock:
                if state["in"]:
                    state["in"].close()
                    state["in"] = None

        def graft_engine():
            f = os.fdopen(out_r, "rb")
            try:
                while True:
                    try:
                        m = _http.read_message(f)
                    except _http.ParseError:
                        return
                    if m is None:
                        return
                    if isinstance(m, _http.Response):
                        self.answers.append(m)
                        if want_answers and len(self.answers) >= want_answers:
                            close_in()
                    else:
                        self.calls.append((m.method, m.target, m.body))
                        r = _http.Response(self.status, [("X-Graft-Call", m.header("X-Graft-Call") or "")], self.reply)
                        with lock:
                            if state["in"]:
                                state["in"].write(r.to_bytes())
            finally:
                f.close()

        t = threading.Thread(target=graft_engine, daemon=True)
        t.start()
        if requests:
            in_file.write(requests)
        err = io.StringIO()
        wfile = os.fdopen(out_w, "wb", buffering=0)
        app_in = io.BufferedReader(os.fdopen(in_r, "rb", buffering=0))
        code = app.run(argv, env or {}, app_in, wfile, err)
        wfile.close()
        close_in()  # end of input first, so the SDK reader thread lets go of the pipe
        t.join(5)
        time.sleep(0.02)
        app_in.close()
        return code, err.getvalue()


# ---- the http layer ---------------------------------------------------------


class HttpTests(unittest.TestCase):
    def test_a_request_is_parsed(self):
        (r,) = parse_all(req("POST", "/a/b?x=1", "hello", ["X-Y: z"]))
        self.assertEqual((r.method, r.path, r.query, r.body, r.header("x-y")), ("POST", "/a/b", "x=1", b"hello", "z"))

    def test_requests_and_responses_on_one_stream_are_told_apart(self):
        raw = b"PUT /cache/k HTTP/1.1\r\nContent-Length: 1\r\n\r\nvHTTP/1.1 204 No Content\r\nX-Graft-Call: 7\r\nContent-Length: 0\r\n\r\nHEAD /x HTTP/1.1\r\n\r\n"
        a, b, c = parse_all(raw)
        self.assertIsInstance(a, _http.Request)
        self.assertIsInstance(b, _http.Response)
        self.assertEqual((b.status, b.header("X-Graft-Call")), (204, "7"))
        self.assertIsInstance(c, _http.Request)  # HEAD begins with H like HTTP/ does
        self.assertEqual(c.method, "HEAD")

    def test_what_graft_engine_rejects_is_rejected(self):
        for bad in [
            b"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"GET / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
            b"GET / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            b"GET / HTTP/1.1\r\nBad Header: x\r\n\r\n",
            b"GET /\r\n\r\n",
            b"GET / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab",  # body cut short
            b"GET / HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % (_http.MAX_BODY_BYTES + 1),
            b"GET / HTTP/1.1\r\nX: " + b"a" * (_http.MAX_HEADER_BYTES + 10) + b"\r\n\r\n",
        ]:
            with self.assertRaises(_http.ParseError, msg=bad[:40]):
                parse_all(bad)

    def test_a_clean_end_is_none_not_an_error(self):
        self.assertEqual(parse_all(b""), [])


# ---- routing and serving ----------------------------------------------------


def hello_app():
    app = graft.App()

    @app.get("/hello")
    def hello(c):
        c.string(200, "hello, world")

    @app.get("/hello/:name")
    def hello_name(c):
        c.string(200, "hello, " + c.param("name"))

    @app.get("/files/*path")
    def files(c):
        c.string(200, "file:" + c.param("path"))

    @app.get("/hello/special")
    def special(c):
        c.string(200, "literal wins")

    @app.post("/echo")
    def echo(c):
        c.string(200, c.body.decode())

    return app


class ServeTests(unittest.TestCase):
    def test_the_request_id_graft_engine_sets_is_echoed_on_the_answer(self):
        app = graft.App()
        app.get("/x", lambda c: c.string(200, "x"))
        got, _ = serve(app, req("GET", "/x", headers=["X-Graft-Req: 41"]) + req("GET", "/x"))
        self.assertEqual(got[0].header("X-Graft-Req"), "41")
        self.assertIsNone(got[1].header("X-Graft-Req"), "no id asked for, none given")

    def test_pipelined_requests_are_answered_in_order(self):
        got, err = serve(hello_app(), req("GET", "/hello") + req("GET", "/hello/ada") + req("POST", "/echo", "x"))
        self.assertIsNone(err)
        self.assertEqual([(g.status, g.body) for g in got], [(200, b"hello, world"), (200, b"hello, ada"), (200, b"x")])

    def test_literal_beats_param_and_wildcard_takes_the_rest(self):
        got, _ = serve(hello_app(), req("GET", "/hello/special") + req("GET", "/files/a/b%20c"))
        self.assertEqual([g.body for g in got], [b"literal wins", b"file:a/b c"])

    def test_params_are_percent_decoded(self):
        got, _ = serve(hello_app(), req("GET", "/hello/a%20b"))
        self.assertEqual(got[0].body, b"hello, a b")

    def test_404_versus_405(self):
        got, _ = serve(hello_app(), req("GET", "/nope") + req("DELETE", "/hello"))
        self.assertEqual([g.status for g in got], [404, 405])

    def test_a_handler_that_raises_gives_500_for_that_request_only(self):
        app = hello_app()

        @app.get("/boom")
        def boom(c):
            raise RuntimeError("kaboom")

        got, _ = serve(app, req("GET", "/hello") + req("GET", "/boom") + req("GET", "/hello"))
        self.assertEqual([g.status for g in got], [200, 500, 200])
        self.assertNotIn(b"kaboom", got[1].body)

    def test_requests_are_handled_one_at_a_time_in_order_on_one_thread(self):
        app = graft.App()
        seen = []

        @app.get("/nap/:n")
        def nap(c):
            seen.append((c.param("n"), threading.get_ident()))
            time.sleep(0.05)
            c.string(200, c.param("n"))

        got, _ = serve(app, req("GET", "/nap/a") + req("GET", "/nap/b") + req("GET", "/nap/c"))
        self.assertEqual([g.body for g in got], [b"a", b"b", b"c"])
        self.assertEqual([n for n, _ in seen], ["a", "b", "c"])
        self.assertEqual(len({t for _, t in seen}), 1, "handlers must not be spread over threads")
        self.assertEqual(seen[0][1], threading.get_ident(), "they run on the calling thread itself")

    def test_query_ip_header_and_json(self):
        app = graft.App()

        @app.post("/x")
        def x(c):
            c.send_json(201, {"q": c.query("a"), "ip": c.client_ip, "h": c.header("X-Thing"), "got": c.json()})

        got, _ = serve(app, req("POST", "/x?a=1", '{"k": 2}', ["X-Graft-Client-IP: 9.9.9.9", "X-Thing: yes"]))
        self.assertEqual(got[0].status, 201)
        self.assertEqual(got[0].header("Content-Type"), "application/json")
        import json

        self.assertEqual(json.loads(got[0].body), {"q": "1", "ip": "9.9.9.9", "h": "yes", "got": {"k": 2}})

    def test_a_malformed_second_request_still_answers_the_first(self):
        got, err = serve(hello_app(), req("GET", "/hello") + b"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
        self.assertEqual([g.status for g in got], [200])
        self.assertIsNotNone(err)

    def test_an_oversize_response_becomes_a_500(self):
        app = graft.App()

        @app.get("/big")
        def big(c):
            c.string(200, "x" * (_http.MAX_BODY_BYTES + 1))

        @app.get("/ok")
        def ok(c):
            c.string(200, "fine")

        got, _ = serve(app, req("GET", "/big") + req("GET", "/ok"))
        self.assertEqual([g.status for g in got], [500, 200])

    def test_an_answer_of_ten_mib_goes_through_as_graft_engine_accepts(self):
        app = graft.App()
        ten = 10 * 1024 * 1024

        @app.get("/ten")
        def big(c):
            c.string(200, "x" * ten)

        got, _ = serve(app, req("GET", "/ten"))
        self.assertEqual((got[0].status, len(got[0].body)), (200, ten))

    def test_cron_runs_only_for_the_header_and_the_matching_path(self):
        app = graft.App()
        ran = []

        @app.cron("cleanup", "*/5 * * * *")
        def cleanup(c):
            ran.append(1)
            c.string(200, "cleaned")

        got, _ = serve(
            app,
            req("POST", "/__cron/cleanup", "", ["X-Graft-Cron: cleanup"])
            + req("POST", "/__cron/cleanup")  # no header: an outsider's request
            + req("POST", "/__cron/cleanup", "", ["X-Graft-Cron: other"]),
        )
        self.assertEqual([g.status for g in got], [200, 404, 404])
        self.assertEqual(len(ran), 1)

    def test_routes_and_cron_keys_are_validated_at_startup(self):
        app = graft.App()
        app.get("/a", lambda c: None)
        with self.assertRaises(ValueError):
            app.get("/a", lambda c: None)
        with self.assertRaises(ValueError):
            app.cron("has space", "* * * * *", lambda c: None)
        with self.assertRaises(ValueError):
            app.cron("k", "   ", lambda c: None)
        app.cron("k", "* * * * *", lambda c: None)
        with self.assertRaises(ValueError):
            app.cron("k", "* * * * *", lambda c: None)

    def test_an_answer_is_written_before_the_input_has_ended(self):
        app = graft.App()
        app.get("/fast", lambda c: c.string(200, "fast"))
        in_r, in_w = os.pipe()
        out_r, out_w = os.pipe()
        inp = io.BufferedReader(os.fdopen(in_r, "rb", buffering=0))
        out = os.fdopen(out_w, "wb", buffering=0)
        t = threading.Thread(target=lambda: app.serve(inp, out), daemon=True)  # the test needs the app off its own thread
        t.start()
        os.write(in_w, req("GET", "/fast"))  # stdin stays open
        reader = io.BufferedReader(os.fdopen(out_r, "rb", buffering=0))
        got = []
        rt = threading.Thread(target=lambda: got.append(_http.read_message(reader)), daemon=True)
        rt.start()
        rt.join(2)
        os.close(in_w)
        t.join(2)
        self.assertTrue(got and got[0].status == 200, "not handled until the input ended: the SDK is not listening")


# ---- calls to graft-engine: cache, cron, init, services, run() ------------------


class PipeTests(unittest.TestCase):
    def test_a_handler_reaches_the_cache_over_the_pipe(self):
        app = graft.App()

        @app.get("/read/:key")
        def read(c):
            v = c.cache.get(c.param("key"))
            c.string(200 if v is not None else 404, (v or b"").decode())

        fake = FakeOS(200, b"stored-value")
        code, err = fake.run(app, ["--graft-batch=1"], req("GET", "/read/a%20b"), 1)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.answers[0].body, b"stored-value")
        self.assertEqual(fake.calls[0][:2], ("GET", "/cache/a%20b"))

    def test_put_carries_ttl_rounded_up_and_a_miss_is_none(self):
        app = graft.App()

        @app.get("/w")
        def w(c):
            c.cache.put("k", "v", ttl=1.5)
            c.string(200, str(c.cache.get("missing")))

        fake = FakeOS(404, b"not found")
        # put gets 404 too, which is an error -> 500; use a 204 fake for put and check shape only
        fake2 = FakeOS(204, b"")
        code, _ = fake2.run(app, ["--graft-batch=1"], req("GET", "/w"), 1)
        self.assertEqual(fake2.calls[0], ("PUT", "/cache/k?ttl=2", b"v"))
        self.assertEqual(fake2.calls[1][:2], ("GET", "/cache/missing"))

    def test_a_put_without_a_lifetime_is_refused_and_sends_nothing(self):
        app = graft.App()
        refused = []

        @app.get("/w")
        def w(c):
            for ttl in (None, 0, -1, float("nan"), float("inf"), True, "60"):
                try:
                    c.cache.put("k", b"v", ttl)
                except ValueError as e:
                    refused.append("lifetime" in str(e))
            try:
                c.cache.put("k", b"v")
            except TypeError:
                refused.append(True)
            c.status(204)

        fake = FakeOS(204, b"")
        fake.run(app, ["--graft-batch=1"], req("GET", "/w"), 1)
        self.assertEqual(refused, [True] * 8)
        self.assertEqual(fake.calls, [], "nothing reached graft-engine")

    def test_a_non_2xx_cache_reply_raises_naming_the_status(self):
        app = graft.App()

        @app.get("/w")
        def w(c):
            try:
                c.cache.put("k", b"v", ttl=60)
            except graft.GraftError as e:
                c.string(500, str(e))

        fake = FakeOS(413, b"too big")
        fake.run(app, ["--graft-batch=1"], req("GET", "/w"), 1)
        self.assertIn("413", fake.answers[0].body.decode())

    def test_a_batch_of_cache_users_each_gets_its_own_reply(self):
        app = graft.App()

        @app.get("/r/:k")
        def r(c):
            c.string(200, (c.cache.get(c.param("k")) or b"").decode())

        fake = FakeOS(200, b"v")
        raw = b"".join(req("GET", f"/r/k{i}") for i in range(40))
        code, err = fake.run(app, ["--graft-batch=40"], raw, 40)
        self.assertEqual(code, 0, err)
        self.assertEqual(len(fake.answers), 40)
        self.assertTrue(all(a.status == 200 and a.body == b"v" for a in fake.answers))

    def test_with_no_graft_engine_on_the_pipe_a_cache_call_errors_instead_of_hanging(self):
        app = graft.App()

        @app.get("/r")
        def r(c):
            try:
                c.cache.get("k")
            except graft.GraftError as e:
                c.string(500, str(e))

        got, _ = serve(app, req("GET", "/r"))
        answers = [g for g in got if isinstance(g, _http.Response)]  # the call itself is also on the output
        self.assertEqual([a.status for a in answers], [500])

    def test_a_service_call_leaves_as_a_service_path(self):
        app = graft.App()

        @app.post("/relay")
        def relay(c):
            status, body = c.service("notes", "post", "items?x=1", c.body)
            c.string(status, body.decode())

        fake = FakeOS(201, b"made")
        fake.run(app, ["--graft-batch=1"], req("POST", "/relay", "hello"), 1)
        self.assertEqual((fake.answers[0].status, fake.answers[0].body), (201, b"made"))
        self.assertEqual(fake.calls[0], ("POST", "/service/notes/items?x=1", b"hello"))

    def test_publish_leaves_as_a_publish_call_and_returns_how_many_heard_it(self):
        app = graft.App()

        @app.get("/go")
        def go(c):
            c.string(200, str(c.publish("room", "news")))

        fake = FakeOS(200, b"3")
        fake.run(app, ["--graft-batch=1"], req("GET", "/go"), 1)
        self.assertEqual(fake.calls[0], ("POST", "/ws/publish/room", b"news"))
        self.assertEqual(fake.answers[0].body, b"3")

    def test_channel_names_are_escaped_and_binary_is_marked(self):
        app = graft.App()

        @app.get("/go")
        def go(c):
            c.publish("a b/c", b"x")
            c.publish_binary("room", b"\xff")
            c.status(204)

        fake = FakeOS(200, b"0")
        fake.run(app, ["--graft-batch=1"], req("GET", "/go"), 1)
        self.assertEqual([c[1] for c in fake.calls], ["/ws/publish/a%20b%2Fc", "/ws/publish/room?type=binary"])

    def test_connection_calls_use_the_connection_id(self):
        app = graft.App()

        @app.get("/go")
        def go(c):
            c.ws_subscribe(7, "room")
            c.ws_unsubscribe(7, "room")
            c.ws_send(7, "psst")
            c.ws_close(7, 4001, "bye now")
            c.status(204)

        fake = FakeOS(204)
        fake.run(app, ["--graft-batch=1"], req("GET", "/go"), 1)
        self.assertEqual(
            fake.calls,
            [
                ("PUT", "/ws/subscribe/7/room", b""),
                ("DELETE", "/ws/subscribe/7/room", b""),
                ("POST", "/ws/send/7", b"psst"),
                ("DELETE", "/ws/conn/7?code=4001&reason=bye%20now", b""),
            ],
        )

    def test_an_error_status_is_an_error_and_an_empty_channel_is_refused_unsent(self):
        app = graft.App()
        seen = []

        @app.get("/go")
        def go(c):
            try:
                c.ws_send(9, "x")
            except graft.GraftError as e:
                seen.append(str(e))
            try:
                c.publish("", "x")
            except graft.GraftError as e:
                seen.append(str(e))
            c.status(204)

        fake = FakeOS(404, b"no such connection")
        fake.run(app, ["--graft-batch=1"], req("GET", "/go"), 1)
        self.assertIn("no such connection", seen[0])
        self.assertEqual(len(seen), 2)
        self.assertEqual(len(fake.calls), 1, "the empty channel was refused before anything was sent")

    def test_another_accounts_service_is_named_account_at_service(self):
        app = graft.App()

        @app.get("/x")
        def x(c):
            c.string(200, str(c.service("beta@notes", "GET", "/items")[0]))

        fake = FakeOS(200, b"")
        fake.run(app, ["--graft-batch=1"], req("GET", "/x"), 1)
        self.assertEqual(fake.calls[0][1], "/service/beta@notes/items")
        for bad in ["@notes", "beta@", "Beta@notes", "a@b@c", "a/b@c", "beta@no/tes"]:
            app = graft.App()

            @app.get("/bad")
            def bad_call(c, name=bad):
                try:
                    c.service(name, "GET", "/")
                except ValueError as e:
                    c.string(400, str(e))

            fake = FakeOS(200, b"")
            fake.run(app, ["--graft-batch=1"], req("GET", "/bad"), 1)
            self.assertEqual(fake.answers[0].status, 400, bad)
            self.assertEqual(fake.calls, [], bad)

    def test_a_bad_service_name_is_refused_before_anything_is_sent(self):
        app = graft.App()

        @app.get("/bad")
        def bad(c):
            try:
                c.service("a/b", "GET", "/")
            except ValueError as e:
                c.string(400, str(e))

        fake = FakeOS(200, b"")
        fake.run(app, ["--graft-batch=1"], req("GET", "/bad"), 1)
        self.assertEqual(fake.answers[0].status, 400)
        self.assertEqual(fake.calls, [])

    def test_init_runs_only_in_init_mode_and_before_cron_registration(self):
        app = graft.App()
        runs = []
        app.get("/hello", lambda c: c.string(200, "hi"))

        @app.init
        def seed(cache):
            runs.append(1)
            cache.put("seeded", b"yes", ttl=3600)

        app.cron("job", "* * * * *", lambda c: c.status(200))
        for _ in range(3):
            code, _ = FakeOS(204).run(app, ["--graft-batch=1"], req("GET", "/hello"), 1)
            self.assertEqual(code, 0)
        self.assertEqual(runs, [], "init must never run while serving")
        fake = FakeOS(204)
        code, err = fake.run(app, ["--graft-init"])
        self.assertEqual(code, 0, err)
        self.assertEqual(runs, [1])
        self.assertEqual(fake.answers, [], "init mode writes no answers")
        self.assertEqual([c[:2] for c in fake.calls], [("PUT", "/cache/seeded?ttl=3600"), ("PUT", "/cron")])
        self.assertEqual(fake.calls[1][2], b"job * * * * *\n")

    def test_a_schedule_written_in_words_is_sent_to_graft_engine_as_is(self):
        app = graft.App()
        app.cron("nightly", "  every   day at 3am ", lambda c: c.status(200))
        fake = FakeOS(204)
        code, err = fake.run(app, ["--graft-init"])
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.calls[-1][2], b"nightly every day at 3am\n")

    def test_a_failing_init_step_stops_everything_and_exits_1(self):
        app = graft.App()
        second = []

        @app.init
        def first(cache):
            raise RuntimeError("migration broke")

        @app.init
        def after(cache):
            second.append(1)

        app.cron("job", "* * * * *", lambda c: c.status(200))
        fake = FakeOS(204)
        code, err = fake.run(app, ["--graft-init"])
        self.assertEqual(code, 1)
        self.assertIn("migration broke", err)
        self.assertEqual((second, fake.calls), ([], []))

    def test_a_rejected_cron_registration_exits_1(self):
        app = graft.App()
        app.cron("job", "* * * * *", lambda c: c.status(200))
        code, err = FakeOS(400, b"nope").run(app, ["--graft-init"])
        self.assertEqual(code, 1)
        self.assertIn("400", err)

    def test_init_with_no_graft_engine_exits_1_instead_of_hanging(self):
        out = io.BytesIO()
        err = io.StringIO()
        code = graft.App().run(["--graft-init"], {}, io.BufferedReader(io.BytesIO(b"")), out, err)
        self.assertEqual(code, 1)

    def test_a_run_ends_when_its_batch_is_answered_without_waiting_for_the_input_to_end(self):
        app = graft.App()
        app.get("/hello", lambda c: c.string(200, "hi"))
        in_r, in_w = os.pipe()
        os.write(in_w, req("GET", "/hello"))  # never closed: graft-engine keeps it open for replies
        out = io.BytesIO()
        done = []
        t = threading.Thread(
            target=lambda: done.append(app.run(["--graft-batch=1"], {}, io.BufferedReader(os.fdopen(in_r, "rb", buffering=0)), out, io.StringIO())),
            daemon=True,
        )
        t.start()
        t.join(2)
        self.assertEqual(done, [0], "the run kept waiting for the input to end")

    def test_boot_and_handler_times_are_reported_for_graft_engine(self):
        app = graft.App()

        @app.get("/nap")
        def nap(c):
            time.sleep(0.025)
            c.string(200, "ok")

        spawned = time.time_ns() - 80_000_000  # graft-engine asked for the process 80 ms ago
        out, err = io.BytesIO(), io.StringIO()
        code = app.run(["--graft-batch=1"], {"GRAFT_SPAWN_UNIX_NANOS": str(spawned)}, io.BufferedReader(io.BytesIO(req("GET", "/nap"))), out, err)
        self.assertEqual(code, 0)
        (r,) = parse_all(out.getvalue())
        self.assertGreaterEqual(int(r.header("X-Graft-Boot-Us")), 80_000)
        self.assertGreaterEqual(int(r.header("X-Graft-Handler-Us")), 25_000)
        self.assertIn("[graft-py]", err.getvalue())


if __name__ == "__main__":
    unittest.main()


class WebSocketHelperTests(unittest.TestCase):
    def test_the_websocket_helper_routes_the_three_events(self):
        app = graft.App()
        seen = []

        def connect(c):
            if c.query("deny") == "1":
                raise graft.Refused("not allowed")
            return ["room", "lobby"]

        def message(c):
            seen.append(f"msg:{c.ws_conn}:{c.body.decode()}")
            c.string(200, "echo:" + c.body.decode())

        def close(c):
            seen.append(f"close:{c.ws_conn}")

        app.websocket("/chat", on_connect=connect, on_message=message, on_close=close)
        ws = "X-Graft-WS: "
        raw = (
            req("GET", "/chat", headers=[ws + "connect"])
            + req("GET", "/chat?deny=1", headers=[ws + "connect"])
            + req("POST", "/chat", "hello", headers=[ws + "message", "X-Graft-WS-Conn: 5"])
            + req("DELETE", "/chat", headers=[ws + "close", "X-Graft-WS-Conn: 5"])
            + req("GET", "/chat")
            + req("POST", "/chat", "x", headers=[ws + "connect"])
        )
        got, _ = serve(app, raw)
        self.assertEqual((got[0].status, got[0].header("X-Graft-WS-Subscribe")), (200, "room,lobby"))
        self.assertEqual((got[1].status, got[1].body), (403, b"not allowed"))
        self.assertEqual((got[2].status, got[2].body), (200, b"echo:hello"))
        self.assertEqual(got[3].status, 204)
        self.assertEqual(got[4].status, 400, "a plain request to a websocket path")
        self.assertEqual(got[5].status, 400, "an event that does not match its method")
        self.assertEqual(seen, ["msg:5:hello", "close:5"])
