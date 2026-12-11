"""The HTTP/1.1 subset graft-engine speaks over the pipes, as strict as graft-engine's own parser
(and Go's net/http) so a message one side accepts the other does too."""
import http
from urllib.parse import unquote

MAX_HEADER_BYTES = 16 * 1024
MAX_BODY_BYTES = 10 * 1024 * 1024
_TOKEN = frozenset("!#$%&'*+-.^_`|~0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ")


class ParseError(Exception):
    pass


class _Message:
    def header(self, name):
        name = name.lower()
        for k, v in self.headers:
            if k.lower() == name:
                return v
        return None


class Request(_Message):
    def __init__(self, method, target, headers=None, body=b""):
        self.method, self.target, self.headers, self.body = method, target, list(headers or []), body

    @property
    def path(self):
        return self.target.split("?", 1)[0]

    @property
    def query(self):
        return self.target.split("?", 1)[1] if "?" in self.target else ""

    def to_bytes(self):
        heads = [(k, v) for k, v in self.headers if k.lower() != "content-length"]
        heads.append(("Content-Length", str(len(self.body))))
        text = f"{self.method} {self.target} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in heads) + "\r\n"
        return text.encode("latin-1") + self.body


class Response(_Message):
    def __init__(self, status, headers=None, body=b""):
        self.status, self.headers, self.body = status, list(headers or []), body

    def to_bytes(self):
        try:
            reason = http.HTTPStatus(self.status).phrase
        except ValueError:
            reason = "Status"
        heads = [(k, v) for k, v in self.headers if k.lower() != "content-length"]
        heads.append(("Content-Length", str(len(self.body))))
        text = f"HTTP/1.1 {self.status} {reason}\r\n" + "".join(f"{k}: {v}\r\n" for k, v in heads) + "\r\n"
        return text.encode("latin-1") + self.body


def _line(f, used):
    line = f.readline(MAX_HEADER_BYTES + 3 - used)
    if line and not line.endswith(b"\n"):
        raise ParseError("header section too large or cut short")
    return line


def read_message(f):
    """The next message, a Request or a Response; None at a clean end of input."""
    first = f.readline(MAX_HEADER_BYTES + 3)
    if not first:
        return None
    if not first.endswith(b"\n"):
        raise ParseError("start line too long or cut short")
    used = len(first)
    start = first.rstrip(b"\r\n").decode("latin-1")
    headers = []
    while True:
        line = _line(f, used)
        used += len(line)
        if used > MAX_HEADER_BYTES + 2:
            raise ParseError("headers too large")
        if not line:
            raise ParseError("input ended inside the headers")
        line = line.rstrip(b"\r\n").decode("latin-1")
        if line == "":
            break
        if line[0] in " \t":
            raise ParseError("folded header lines are not supported")
        name, sep, value = line.partition(":")
        if not sep or not name or any(c not in _TOKEN for c in name):
            raise ParseError(f"bad header line {line[:40]!r}")
        headers.append((name, value.strip()))
    lower = [(k.lower(), v) for k, v in headers]
    if any(k == "transfer-encoding" for k, _ in lower):
        raise ParseError("chunked bodies are not supported")
    lengths = {v for k, v in lower if k == "content-length"}
    if len(lengths) > 1:
        raise ParseError("conflicting Content-Length headers")
    length = 0
    if lengths:
        (v,) = lengths
        if not v.isascii() or not v.isdigit():
            raise ParseError("bad Content-Length")
        length = int(v)
        if length > MAX_BODY_BYTES:
            raise ParseError("body too large")
    body = f.read(length) if length else b""
    if len(body) != length:
        raise ParseError("input ended inside the body")
    if start.startswith("HTTP/"):
        parts = start.split(" ", 2)
        if len(parts) < 2 or not parts[1].isdigit():
            raise ParseError("bad status line")
        return Response(int(parts[1]), headers, body)
    parts = start.split(" ")
    if len(parts) != 3 or not parts[2].startswith("HTTP/1.") or not parts[0] or any(c not in _TOKEN for c in parts[0]):
        raise ParseError("bad request line")
    return Request(parts[0], parts[1], headers, body)


def percent_decode(s):
    return unquote(s, errors="strict")
