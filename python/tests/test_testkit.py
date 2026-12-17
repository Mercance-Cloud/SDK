"""The test client: handlers called in-process with an injected clock, an in-memory cache and stubbed services."""
import datetime as dt
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import graft  # noqa: E402

UTC = dt.timezone.utc


class TestClientTest(unittest.TestCase):
    def test_handlers_are_called_and_their_answers_seen(self):
        a = graft.App()
        a.get("/users/:id", lambda c: c.send_json(200, {"id": c.param("id"), "agent": c.header("X-Agent")}))
        a.post("/echo", lambda c: c.send_json(201, {"n": c.json()["N"] + 1}))
        t = a.test()
        r = t.request("GET", "/users/42?x=1", headers={"X-Agent": "t"})
        self.assertEqual(r.status, 200)
        self.assertIn("json", r.header("Content-Type"))
        self.assertEqual(r.json(), {"id": "42", "agent": "t"})
        r = t.request("POST", "/echo", json={"N": 4})
        self.assertEqual((r.status, r.json()), (201, {"n": 5}))
        self.assertEqual(t.request("GET", "/missing").status, 404)
        self.assertEqual(t.request("DELETE", "/echo").status, 405)

    def test_the_clock_is_injected_and_advances(self):
        a = graft.App()
        a.get("/now", lambda c: c.string(200, c.now().strftime("%Y-%m-%dT%H:%M:%SZ")))
        t = a.test()
        t.set_now(dt.datetime(2030, 1, 2, 3, 4, 5, tzinfo=UTC))
        self.assertEqual(t.request("GET", "/now").text(), "2030-01-02T03:04:05Z")
        t.advance(dt.timedelta(hours=36))
        self.assertEqual(t.request("GET", "/now").text(), "2030-01-03T15:04:05Z")

    def test_the_cache_is_in_memory_shared_with_the_test_and_expires_with_the_injected_clock(self):
        a = graft.App()

        @a.put("/k/:key")
        def put(c):
            c.cache.put(c.param("key"), c.body, ttl=60)
            c.status(204)

        @a.get("/k/:key")
        def get(c):
            v = c.cache.get(c.param("key"))
            c.status(404) if v is None else c.string(200, v.decode())

        t = a.test()
        t.cache.put("seed", b"hello", ttl=3600)
        self.assertEqual(t.request("GET", "/k/seed").text(), "hello")
        t.request("PUT", "/k/fresh", body=b"v")
        self.assertEqual(t.cache.get("fresh"), b"v")
        t.advance(dt.timedelta(minutes=2))
        self.assertEqual(t.request("GET", "/k/fresh").status, 404, "the value outlived its ttl")
        self.assertEqual(t.request("GET", "/k/seed").status, 200, "a value with a longer ttl stays")

    def test_init_steps_and_cron_jobs_can_be_run_by_the_test(self):
        a = graft.App()
        steps = []

        @a.init
        def one(cache):
            steps.append("one")
            cache.put("seeded", b"yes", ttl=3600)

        @a.init
        def two(cache):
            steps.append("two")

        @a.cron("tick", "0 * * * *")
        def tick(c):
            c.string(200, f"ran {c.cache.get('seeded').decode()} at {c.now().strftime('%H:%M')}")

        t = a.test()
        t.set_now(dt.datetime(2030, 1, 1, 9, 30, tzinfo=UTC))
        t.run_init()
        self.assertEqual(steps, ["one", "two"])
        r = t.run_cron("tick")
        self.assertEqual((r.status, r.text()), (200, "ran yes at 09:30"))
        self.assertEqual(t.run_cron("nope").status, 404)
        b = graft.App()

        @b.init
        def boom(cache):
            raise RuntimeError("boom")

        with self.assertRaises(graft.GraftError):
            b.test().run_init()

    def test_calls_to_other_services_are_answered_by_the_stubs_the_test_gives(self):
        a = graft.App()

        @a.get("/total")
        def total(c):
            try:
                status, body = c.service("billing", "GET", "/sum?user=7")
            except graft.GraftError:
                return c.string(502, "billing said no")
            c.string(200 if status == 200 else 502, "total=" + body.decode())

        t = a.test()
        self.assertEqual(t.request("GET", "/total").status, 502, "with no stub the call fails")
        t.stub_service("billing", "GET", "/sum?user=7", 200, b"99")
        self.assertEqual(t.request("GET", "/total").text(), "total=99")
        calls = t.service_calls()
        self.assertEqual(len(calls), 2)
        self.assertEqual((calls[1].name, calls[1].path), ("billing", "/sum?user=7"))


if __name__ == "__main__":
    unittest.main()
