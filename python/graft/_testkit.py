"""A test client: call an app's handlers without graft-engine. It uses the same router and handlers as a real run; only
what is outside the process is replaced: the cache is in memory (its time to live follows the injected clock) and other
services answer what you stub.

    app = make_app()
    t = app.test()
    t.set_now(datetime(2030, 1, 1, 9, 0, tzinfo=timezone.utc))
    t.stub_service("billing", "GET", "/sum?user=7", 200, b"99")
    r = t.request("GET", "/users/7")          # r.status, r.header("X"), r.text(), r.json()

CORS is not decided here: graft-engine does that before the app is called. app.manifest()["cors"] is what you
declared, and `mcloud test` checks it against sample origins with the engine's own rules."""
import collections
import datetime as dt
import json as _json
import math
from urllib.parse import unquote

from . import _http
from ._link import GraftError
from .ctx import Cache

ServiceCall = collections.namedtuple("ServiceCall", "name method path body")


class MemLink:
    """Stands in for the pipe to graft-engine: an in-memory cache and canned service replies."""

    def __init__(self):
        self._now = dt.datetime.now(dt.timezone.utc)
        self._data = {}
        self._stubs = {}
        self.calls = []
        self.backlog = collections.deque()

    def now(self):
        return self._now

    def call(self, method, target, body=b""):
        if target.startswith("/cache/"):
            raw, _, query = target[len("/cache/"):].partition("?")
            key = unquote(raw)
            if method == "PUT":
                expires = None
                if query.startswith("ttl="):
                    try:
                        secs = int(query[4:])
                    except ValueError:
                        secs = 0
                    if secs > 0:
                        expires = self._now + dt.timedelta(seconds=secs)
                self._data[key] = (bytes(body), expires)
                return 204, b""
            if method == "GET":
                entry = self._data.get(key)
                if entry is not None and entry[1] is not None and self._now >= entry[1]:
                    del self._data[key]
                    entry = None
                return (404, b"") if entry is None else (200, entry[0])
            if method == "DELETE":
                self._data.pop(key, None)
                return 204, b""
            return 405, b""
        if target.startswith("/service/"):
            name, _, rest = target[len("/service/"):].partition("/")
            path = "/" + rest
            self.calls.append(ServiceCall(name, method, path, bytes(body)))
            stub = self._stubs.get(f"{method} {name}{path}")
            if stub is None:
                raise GraftError(f"graft test: no stub for the service call {method} {name}{path} (use stub_service)")
            return stub
        return 404, b""

    def stub(self, name, method, path, status, body):
        self._stubs[f"{method.upper()} {name}{path}"] = (status, bytes(body))


class TestResponse:
    __test__ = False  # not a test case, whatever the runner thinks of the name

    def __init__(self, status, headers, body):
        self.status, self.headers, self.body = status, list(headers), body

    def header(self, name):
        for k, v in self.headers:
            if k.lower() == name.lower():
                return v
        return None

    def text(self):
        return self.body.decode(errors="replace")

    def json(self):
        return _json.loads(self.body)


class TestClient:
    __test__ = False

    def __init__(self, app):
        self._app = app
        self._mem = MemLink()
        # The app now talks to the test's stand-in instead of the pipe.
        app._link = self._mem
        app._cache = self.cache = Cache(self._mem)

    def set_now(self, when):
        """Sets the time handlers, jobs and cache expiry see (a timezone-aware datetime)."""
        if when.tzinfo is None:
            raise ValueError("graft: set_now needs a timezone-aware datetime (use tzinfo=timezone.utc)")
        self._mem._now = when

    def advance(self, delta):
        """Moves the clock forward by a timedelta (or a number of seconds)."""
        self._mem._now += delta if isinstance(delta, dt.timedelta) else dt.timedelta(seconds=delta)

    def now(self):
        return self._mem._now

    def manifest(self):
        return self._app.manifest()

    def request(self, method, target, headers=None, body=b"", json=None):
        """Runs one request through the app's router and handler. json=obj sends obj as a JSON body."""
        if json is not None:
            body = _json.dumps(json).encode()
            headers = dict(headers or {})
            headers.setdefault("Content-Type", "application/json")
        if isinstance(body, str):
            body = body.encode()
        req = _http.Request(method.upper(), target, list((headers or {}).items()), body)
        return self._run(req)

    def _run(self, req):
        status, headers, body = self._app._handle(req, None)
        return TestResponse(status, [(k, v) for k, v in headers if not k.lower().startswith("x-graft-")], body)

    def run_init(self):
        """Runs the init steps in order, as the deployment does once; the first failure raises GraftError."""
        self._app._run_inits()

    def run_cron(self, key):
        """Fires the cron job registered under key, the way the engine's scheduler does. An unknown key is a 404."""
        return self._run(_http.Request("POST", f"/__cron/{key}", [("X-Graft-Cron", key)], b""))

    def stub_service(self, name, method, path, status, body=b""):
        """Makes c.service(name, method, path) answer (status, body). path includes the query string."""
        self._mem.stub(name, method, path, status, body)

    def service_calls(self):
        """The calls made to other services so far, in order, stubbed or not."""
        return list(self._mem.calls)
