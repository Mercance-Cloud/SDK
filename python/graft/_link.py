"""The executable's only way to reach graft-engine is the pair of pipes it was started with: no
network address, no token. A call (cache, cron, service) leaves on stdout as an HTTP request
carrying X-Graft-Call; graft-engine answers on stdin with a response repeating the id.

Python here is single-threaded by design (no threads, no extra processes): a call writes its request and
then reads the input itself until its reply arrives. Requests that arrive in the meantime are set aside,
in order, and handled next."""
import collections
import datetime
import threading

from . import _http


class GraftError(Exception):
    pass


class Link:
    def __init__(self):
        self._out = None  # the file the protocol is written to
        self._in = None  # the file it is read from
        self._next = 0
        self.backlog = collections.deque()  # requests read while a call waited for its reply
        self._threaded = False  # HTTP mode: a reader thread delivers replies to waiting calls
        self._pending = {}
        self._cond = threading.Condition()
        self._send_lock = threading.Lock()
        self._ended = False

    def now(self):
        return datetime.datetime.now(datetime.timezone.utc)

    def attach(self, out, inp):
        self._out, self._in = out, inp
        self._next = 0
        self.backlog.clear()

    def attach_threaded(self, out, inp):
        """HTTP mode: replies arrive on a reader thread (see App.run_http) instead of being read
        inline by each call, so handlers on server threads can call cache/cron/service."""
        self.attach(out, inp)
        self._threaded = True
        self._ended = False
        with self._cond:
            self._pending.clear()

    def deliver(self, resp):
        """Hands a reply read by the reader thread to whoever is waiting for it."""
        cid = resp.header("X-Graft-Call")
        if cid is None:
            return
        with self._cond:
            slot = self._pending.pop(cid, None)
            if slot is not None:
                slot[0] = (resp.status, resp.body)
                self._cond.notify_all()

    def end_threaded(self):
        with self._cond:
            self._ended = True
            self._cond.notify_all()

    def send(self, data):
        with self._send_lock:
            self._out.write(data)
            self._out.flush()

    def read_request(self):
        """The next request of the batch, or None when the input has ended. Stray replies are ignored."""
        if self.backlog:
            return self.backlog.popleft()
        while True:
            m = _http.read_message(self._in)
            if m is None or isinstance(m, _http.Request):
                return m

    def call(self, method, target, body=b""):
        """One call to graft-engine and its reply (status, body)."""
        if self._out is None:
            raise GraftError("graft: not running under graft-engine (no pipe to call it on)")
        if self._threaded:
            with self._cond:
                if self._ended:
                    raise GraftError("graft: input closed before the call could be made")
                self._next += 1
                cid = str(self._next)
                slot = [None]
                self._pending[cid] = slot
            msg = _http.Request(method, target, [("Host", "graft-engine"), ("X-Graft-Call", cid)], body)
            try:
                self.send(msg.to_bytes())
            except (OSError, ValueError) as e:
                with self._cond:
                    self._pending.pop(cid, None)
                raise GraftError(f"graft: the pipe to graft-engine failed: {e}") from e
            with self._cond:
                while slot[0] is None and not self._ended:
                    self._cond.wait()
                if slot[0] is None:
                    raise GraftError("graft: input closed before graft-engine replied")
                return slot[0]
        self._next += 1
        cid = str(self._next)
        msg = _http.Request(method, target, [("Host", "graft-engine"), ("X-Graft-Call", cid)], body)
        try:
            self.send(msg.to_bytes())
            while True:
                m = _http.read_message(self._in)
                if m is None:
                    raise GraftError("graft: input closed before graft-engine replied")
                if isinstance(m, _http.Request):
                    self.backlog.append(m)
                elif m.header("X-Graft-Call") == cid:
                    return m.status, m.body
        except (OSError, _http.ParseError, ValueError) as e:
            raise GraftError(f"graft: the pipe to graft-engine failed: {e}") from e
