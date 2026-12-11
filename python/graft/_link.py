"""The executable's only way to reach graft-engine is the pair of pipes it was started with: no
network address, no token. A call (cache, cron, service) leaves on stdout as an HTTP request
carrying X-Graft-Call; graft-engine answers on stdin with a response repeating the id.

Python here is single-threaded by design (no threads, no extra processes): a call writes its request and
then reads the input itself until its reply arrives. Requests that arrive in the meantime are set aside,
in order, and handled next."""
import collections
import datetime

from . import _http


class GraftError(Exception):
    pass


class Link:
    def __init__(self):
        self._out = None  # the file the protocol is written to
        self._in = None  # the file it is read from
        self._next = 0
        self.backlog = collections.deque()  # requests read while a call waited for its reply

    def now(self):
        return datetime.datetime.now(datetime.timezone.utc)

    def attach(self, out, inp):
        self._out, self._in = out, inp
        self._next = 0
        self.backlog.clear()

    def send(self, data):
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
