"""A Python graft-engine service. Run under graft-engine, not by hand: graft-engine starts it, sends the requests
on stdin and reads the answers on stdout. Python here is single-threaded: one request at a time."""
import os
import sys

# Development convenience: use the SDK from this repository. In production the SDK is installed in
# the service's own environment (its own venv or image), so each service can have its own Python.
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "sdk", "python"))

import graft  # noqa: E402

app = graft.App()


@app.get("/py/hello/:name")
def hello(c):
    c.string(200, "hello, " + c.param("name") + " (python " + sys.version.split()[0] + ")")


@app.get("/py/count")
def count(c):
    n = int((c.cache.get("count") or b"0")) + 1
    c.cache.put("count", str(n), ttl=86400)
    c.send_json(200, {"count": n})


@app.get("/py/via-go")
def via_go(c):
    status, body = c.service("bench-go", "GET", "/go/ping")
    c.string(status, "python -> go: " + body.decode())


@app.init
def seed(cache):
    cache.put("count", "0", ttl=86400)


if __name__ == "__main__":
    app.run()
