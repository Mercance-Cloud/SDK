"""Routes registered with no function, chains of middlewares and a handler, and graft's own runs of a program
that serves HTTP with its own server."""
import io
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import graft  # noqa: E402


def routes(app):
    return ", ".join(f"{r['method']} {r['path']}" for r in app.manifest()["routes"])


class RegisterTest(unittest.TestCase):
    def test_a_route_with_no_function_is_only_registered(self):
        a = graft.App()
        a.get("/sites/:id/pages/:page")
        a.post("/sites/:id")
        a.get("/health", lambda c: c.string(200, "ok"))
        self.assertEqual(routes(a), "GET /sites/:id/pages/:page, POST /sites/:id, GET /health")
        t = a.test()
        self.assertEqual(t.request("GET", "/sites/1/pages/2").status, 404, "the program's own router serves it")
        self.assertEqual(t.request("GET", "/health").text(), "ok")

    def test_a_decorator_gives_a_registered_route_its_handler(self):
        a = graft.App()

        @a.get("/users/:id")
        def user(c):
            c.string(200, "user " + c.param("id"))

        self.assertEqual(routes(a), "GET /users/:id")
        self.assertEqual(a.test().request("GET", "/users/7").text(), "user 7")

    def test_functions_of_a_route_run_in_order_until_one_answers(self):
        ran = []

        def log(c):
            ran.append("log")

        def auth(c):
            ran.append("auth")
            if not c.header("Authorization"):
                c.send_json(401, {"error": "sign in first"})

        def handler(c):
            ran.append("handler")
            c.string(200, "secret " + c.param("id"))

        a = graft.App()
        a.get("/admin/:id", log, auth, handler)
        t = a.test()
        self.assertEqual(t.request("GET", "/admin/7").status, 401)
        self.assertEqual(ran, ["log", "auth"])
        ran.clear()
        r = t.request("GET", "/admin/7", headers={"Authorization": "Bearer x"})
        self.assertEqual((r.status, r.text()), (200, "secret 7"))
        self.assertEqual(ran, ["log", "auth", "handler"])

    def test_handle_graft_runs_answers_only_grafts_own_runs(self):
        a = graft.App()
        a.get("/x")
        out = io.BytesIO()
        self.assertIsNone(a.handle_graft_runs(["--port", "8080"], io.BytesIO(), out, io.StringIO()))
        self.assertEqual(out.getvalue(), b"")
        self.assertEqual(a.handle_graft_runs(["--graft-manifest"], io.BytesIO(), out, io.StringIO()), 0)
        self.assertEqual(json.loads(out.getvalue())["routes"], [{"method": "GET", "path": "/x"}])

    def test_add_header_keeps_every_cookie(self):
        a = graft.App()

        @a.post("/login")
        def login(c):
            c.add_header("Set-Cookie", "access=a; Path=/")
            c.add_header("Set-Cookie", "refresh=r; Path=/api/auth")
            c.set_header("X-One", "1")
            c.set_header("X-One", "2")
            c.string(200, "ok")

        r = a.test().request("POST", "/login")
        self.assertEqual([v for k, v in r.headers if k == "Set-Cookie"], ["access=a; Path=/", "refresh=r; Path=/api/auth"])
        self.assertEqual([v for k, v in r.headers if k == "X-One"], ["2"])


if __name__ == "__main__":
    unittest.main()
