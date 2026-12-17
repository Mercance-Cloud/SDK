import json
import math
import re
from urllib.parse import parse_qs, quote

from ._link import GraftError

_SERVICE_NAME = re.compile(r"^([a-z0-9-]{1,63}@)?[A-Za-z0-9_-]+$")


class Refused(Exception):
    """Raised by an on_connect handler to turn a WebSocket client away (403, with this text)."""


class Cache:
    """This process's slice of graft-engine's cache. Keys belong to this process only: graft-engine adds the
    process ID in front. Calls travel over the process's own pipes, never a network."""

    def __init__(self, link):
        self._link = link

    def put(self, key, value, ttl):
        """Stores value (bytes or str) for ttl seconds (rounded up), after which it is gone. Every value has a
        lifetime: a ttl that is not a positive number raises ValueError, and nothing is stored."""
        if isinstance(ttl, bool) or not isinstance(ttl, (int, float)) or not math.isfinite(ttl) or ttl <= 0:
            raise ValueError(f"graft: cache put: a lifetime is required (ttl seconds > 0), got {ttl!r}")
        if isinstance(value, str):
            value = value.encode()
        target = "/cache/" + quote(key, safe="") + f"?ttl={math.ceil(ttl)}"
        status, body = self._link.call("PUT", target, value)
        if status // 100 != 2:
            raise GraftError(f"graft: cache put: status {status}: {body[:512].decode(errors='replace')}")

    def get(self, key):
        """The value, or None when the key is missing."""
        status, body = self._link.call("GET", "/cache/" + quote(key, safe=""), b"")
        if status == 404:
            return None
        if status // 100 != 2:
            raise GraftError(f"graft: cache get: status {status}: {body[:512].decode(errors='replace')}")
        return body

    def delete(self, key):
        status, body = self._link.call("DELETE", "/cache/" + quote(key, safe=""), b"")
        if status // 100 != 2:
            raise GraftError(f"graft: cache delete: status {status}: {body[:512].decode(errors='replace')}")


class Ctx:
    """The request context passed to every handler."""

    def __init__(self, req, params, cache, link):
        self._req, self._params, self._link = req, params, link
        self.cache = cache
        self._status, self._headers, self._out = 200, [], b""
        self._answered = False
        self._query = None

    method = property(lambda self: self._req.method)
    path = property(lambda self: self._req.path)
    body = property(lambda self: self._req.body)

    @property
    def client_ip(self):
        """The caller's address as graft-engine saw it; a client cannot choose it."""
        return self._req.header("X-Graft-Client-IP") or ""

    def now(self):
        """The current time (a timezone-aware UTC datetime). Use it instead of datetime.now() in a handler so that a
        test can set and advance it."""
        return self._link.now()

    def param(self, name):
        return self._params.get(name, "")

    def query(self, name, default=""):
        if self._query is None:
            self._query = parse_qs(self._req.query, keep_blank_values=True)
        vals = self._query.get(name)
        return vals[0] if vals else default

    def header(self, name):
        return self._req.header(name) or ""

    def json(self):
        return json.loads(self._req.body)

    # -- responses: the last one set wins ------------------------------------------------
    @property
    def answered(self):
        """Whether the response is set (status, string, send_json, send_bytes): a middleware that answers ends its
        route's chain."""
        return self._answered

    def status(self, code):
        self._answered = True
        self._status, self._out = code, b""

    def set_header(self, name, value):
        self._headers = [(k, v) for k, v in self._headers if k.lower() != name.lower()] + [(name, value)]

    def add_header(self, name, value):
        """Adds a header and keeps any of that name already set: one Set-Cookie per cookie."""
        self._headers = self._headers + [(name, value)]

    def string(self, code, text):
        self._answered = True
        self._status, self._out = code, text.encode()
        self.set_header("Content-Type", "text/plain; charset=utf-8")

    def send_json(self, code, obj):
        self._answered = True
        self._status, self._out = code, json.dumps(obj).encode()
        self.set_header("Content-Type", "application/json")

    def send_bytes(self, code, data, content_type="application/octet-stream"):
        self._answered = True
        self._status, self._out = code, bytes(data)
        self.set_header("Content-Type", content_type)

    def service(self, name, method, path, body=b""):
        """Calls another executable over graft-engine's pipes (no network is involved) and returns
        (status, body). It works only if graft-engine's config puts both in a common `network` group;
        otherwise the status is 403."""
        if not _SERVICE_NAME.match(name or ""):
            raise ValueError(f"graft: bad service name {name!r} (letters, digits, - and _; account@service for another account's)")
        if isinstance(body, str):
            body = body.encode()
        if not path.startswith("/"):
            path = "/" + path
        return self._link.call(method.upper(), f"/service/{name}{path}", body)

    # -- WebSockets: graft-engine holds the connections; these decide and push --------------------
    @property
    def ws_conn(self):
        """The connection a request is about (0 when it is not a WebSocket event). Set by graft-engine."""
        try:
            return int(self._req.header("X-Graft-WS-Conn") or 0)
        except ValueError:
            return 0

    @property
    def ws_binary(self):
        """Whether the message being handled is binary rather than text."""
        return self._req.header("X-Graft-WS-Type") == "binary"

    def ws_accept(self, *channels):
        """Lets a connecting client in, putting it in the named channels."""
        if channels:
            self.set_header("X-Graft-WS-Subscribe", ",".join(channels))
        self.status(200)

    def _ws_call(self, method, target, body=b""):
        if isinstance(body, str):
            body = body.encode()
        status, reply = self._link.call(method, target, body)
        if status // 100 != 2:
            raise GraftError(f"graft: websocket call: status {status}: {reply[:512].decode(errors='replace').strip()}")
        return reply

    def _ws_publish(self, channel, data, suffix):
        if not channel:
            raise GraftError("graft: empty channel name")
        reply = self._ws_call("POST", f"/ws/publish/{quote(channel, safe='')}{suffix}", data)
        try:
            return int(reply.strip() or 0)
        except ValueError:
            return 0

    def publish(self, channel, data):
        """Sends a text message to every client of this executable in channel; returns how many it was
        sent to. Channels belong to the executable: no other can hear them. This is the broadcast: call
        it from any request, or from a cron job."""
        return self._ws_publish(channel, data, "")

    def publish_binary(self, channel, data):
        return self._ws_publish(channel, data, "?type=binary")

    def ws_subscribe(self, conn, channel):
        """Puts a connected client in a channel."""
        self._ws_call("PUT", f"/ws/subscribe/{int(conn)}/{quote(channel, safe='')}")

    def ws_unsubscribe(self, conn, channel):
        self._ws_call("DELETE", f"/ws/subscribe/{int(conn)}/{quote(channel, safe='')}")

    def ws_send(self, conn, data):
        """Sends a text message to one client."""
        self._ws_call("POST", f"/ws/send/{int(conn)}", data)

    def ws_close(self, conn, code=1000, reason=""):
        """Ends a client's connection with a close code (1000 normal; 4000-4999 are yours) and reason."""
        self._ws_call("DELETE", f"/ws/conn/{int(conn)}?code={int(code)}&reason={quote(reason, safe='')}")

    def _result(self):
        return self._status, self._headers, self._out
