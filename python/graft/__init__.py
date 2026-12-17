"""graft: write a graft-engine executable in Python.

graft-engine starts the script with a batch of HTTP requests on stdin and expects the answers on
stdout, in the same order. Handlers look like any web controller:

    import graft

    app = graft.App()

    @app.get("/hello/:name")
    def hello(c):
        c.string(200, "hello, " + c.param("name"))

    @app.init                      # once, at deployment
    def seed(cache):
        cache.put("deployed", b"yes", ttl=86400)

    @app.cron("heartbeat", "0 * * * *")
    def heartbeat(c):
        c.status(200)

    app.run()

stdout belongs to the protocol: log with print(..., file=sys.stderr) (a stray print() is redirected there).
"""
from ._link import GraftError
from ._manifest import Cors
from .app import App
from .ctx import Cache, Ctx, Refused
from .schedule import Month, Schedule, Weekday, daily, every, hourly, monthly, weekdays, weekends, weekly, yearly

__all__ = [
    "App", "Ctx", "Cache", "Cors", "GraftError", "Refused",
    "Schedule", "Weekday", "Month", "every", "hourly", "daily", "weekly", "weekdays", "weekends", "monthly", "yearly",
]
