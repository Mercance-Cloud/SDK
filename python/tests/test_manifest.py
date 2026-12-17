"""The manifest report: routes translated for the engine, CORS declared in code, `--graft-manifest`."""
import io
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import graft  # noqa: E402


def noop(c):
    c.status(204)


def routes(app):
    return ", ".join(f"{r['method']} {r['path']}" for r in app.manifest()["routes"])


class ManifestTest(unittest.TestCase):
    def test_patterns_are_reported_as_the_engine_matches_them(self):
        a = graft.App()
        a.get("/", noop)
        a.get("/health", noop)
        a.get("/users/:id", noop)
        a.post("/users/:id/posts", noop)
        a.get("/users/:id/posts", noop)
        a.get("/users/:id")  # registered again, with no function: listed once
        a.get("/files/*path", noop)
        a.delete("/a/:x/b/:y", noop)
        self.assertEqual(routes(a), "GET /, GET /health, GET /users/:id, POST /users/:id/posts, GET /users/:id/posts, GET /files/*, DELETE /a/:x/b/:y")

    def test_websocket_paths_are_ws_routes_and_their_internal_routes_are_not_listed(self):
        a = graft.App()
        a.get("/ping", noop)
        a.websocket("/chat", on_connect=lambda c: [])
        self.assertEqual(routes(a), "GET /ping, WS /chat")

    def test_the_cors_policy_is_in_the_report_with_paths_as_engine_patterns(self):
        a = graft.App()
        a.get("/api/:id", noop)
        a.cors(graft.Cors(["https://app.example.com", "https://*.example.com"], methods=["GET", "POST"], headers=["content-type"], credentials=True, max_age=600))
        a.cors_path("/public/*rest", graft.Cors(["*"], methods=["GET"]))
        m = a.manifest()
        self.assertEqual(m["graft_manifest"], 1)
        self.assertEqual(m["sdk"], "python")
        self.assertEqual(m["cors"]["default"], {"origins": ["https://app.example.com", "https://*.example.com"], "methods": ["GET", "POST"], "headers": ["content-type"], "credentials": True, "max_age": 600})
        self.assertEqual(m["cors"]["paths"], [{"path": "/public/*", "origins": ["*"], "methods": ["GET"]}])

    def test_without_cors_the_report_has_no_cors_key(self):
        a = graft.App()
        a.get("/x", noop)
        self.assertNotIn("cors", a.manifest())

    def test_a_cors_rule_set_twice_is_a_programming_error(self):
        a = graft.App()
        a.cors(graft.Cors(["*"]))
        with self.assertRaises(ValueError):
            a.cors(graft.Cors(["*"]))
        a.cors_path("/a/:x", graft.Cors(["*"]))
        with self.assertRaises(ValueError):
            a.cors_path("/a/:y", graft.Cors(["*"]))

    def test_run_with_graft_manifest_prints_the_report_and_does_not_serve(self):
        a = graft.App()
        a.get("/users/:id", noop)
        a.cors(graft.Cors(["https://app.example.com"]))
        out, err = io.BytesIO(), io.StringIO()
        code = a.run(["--graft-manifest"], {}, io.BytesIO(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"), out, err)
        self.assertEqual(code, 0, err.getvalue())
        text = out.getvalue().decode()
        self.assertTrue(text.endswith("}\n") and text.count("\n") == 1, text)
        m = json.loads(text)
        self.assertEqual(m["routes"], [{"method": "GET", "path": "/users/:id"}])
        self.assertEqual(m["cors"]["default"]["origins"], ["https://app.example.com"])
        self.assertNotIn("HTTP/1.1", text)


class TestManifestEgress(unittest.TestCase):
    def test_declared_egress_hosts_are_in_the_report(self):
        app = graft.App()
        app.egress(["api.example.com", "cdn.example.com", "api.example.com"])
        m = app.manifest()
        self.assertEqual(m["egress"], ["api.example.com", "cdn.example.com"])


if __name__ == "__main__":
    unittest.main()
