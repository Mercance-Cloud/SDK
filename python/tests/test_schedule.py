"""Typed cron schedules: datetime.time, timedelta and enums instead of a string."""
import os
import sys
import unittest
from datetime import time, timedelta

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import graft  # noqa: E402
from graft import Month, Weekday  # noqa: E402


class TypedScheduleTests(unittest.TestCase):
    def test_become_five_fields(self):
        for got, want in [
            (graft.daily(time(3)), "0 3 * * *"),
            (graft.daily(time(15, 30)), "30 15 * * *"),
            (graft.daily(time(0)), "0 0 * * *"),
            (graft.every(timedelta(hours=6)), "0 */6 * * *"),
            (graft.every(timedelta(hours=1)), "0 * * * *"),
            (graft.hourly(30), "30 * * * *"),
            (graft.weekly(time(9), Weekday.MON), "0 9 * * 1"),
            (graft.weekly(time(9), Weekday.FRI, Weekday.MON, Weekday.FRI), "0 9 * * 1,5"),
            (graft.weekly(time(0), Weekday.SUN), "0 0 * * 0"),
            (graft.weekdays(time(8, 30)), "30 8 * * 1-5"),
            (graft.weekends(time(10)), "0 10 * * 0,6"),
            (graft.monthly(15, time(6, 30)), "30 6 15 * *"),
            (graft.yearly(Month.MAR, 5, time(9)), "0 9 5 3 *"),
            (graft.yearly(Month.FEB, 29, time(0)), "0 0 29 2 *"),
        ]:
            self.assertEqual(str(got), want)

    def test_that_cannot_exist_are_refused_where_they_are_written(self):
        for name, make in {
            "every 24 hours": lambda: graft.every(timedelta(hours=24)),
            "every 90 minutes": lambda: graft.every(timedelta(minutes=90)),
            "every 5 minutes": lambda: graft.every(timedelta(minutes=5)),
            "hourly minute 60": lambda: graft.hourly(60),
            "hourly minute -1": lambda: graft.hourly(-1),
            "seconds in the time": lambda: graft.daily(time(3, 0, 30)),
            "a time zone": lambda: graft.daily(time(3, tzinfo=__import__("datetime").timezone(timedelta(hours=6)))),
            "a string for the time": lambda: graft.daily("3am"),
            "no weekday": lambda: graft.weekly(time(9)),
            "weekday as a number": lambda: graft.weekly(time(9), 1),
            "day 0": lambda: graft.monthly(0, time(0)),
            "day 32": lambda: graft.monthly(32, time(0)),
            "april 31": lambda: graft.yearly(Month.APR, 31, time(0)),
            "feb 30": lambda: graft.yearly(Month.FEB, 30, time(0)),
            "month as a number": lambda: graft.yearly(3, 5, time(0)),
        }.items():
            with self.assertRaises((ValueError, TypeError), msg=name):
                make()

    def test_cron_takes_a_typed_schedule_or_a_string(self):
        app = graft.App()
        app.cron("nightly", graft.daily(time(3)), lambda c: c.status(200))
        app.cron("raw", "0 4 * * *", lambda c: c.status(200))

        @app.cron("mondays", graft.weekly(time(9), Weekday.MON))
        def mondays(c):
            c.status(200)

        self.assertEqual({k: v[0] for k, v in app._crons.items()}, {"nightly": "0 3 * * *", "raw": "0 4 * * *", "mondays": "0 9 * * 1"})


if __name__ == "__main__":
    unittest.main()
