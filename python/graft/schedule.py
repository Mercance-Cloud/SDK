"""When a cron job runs, as typed values instead of a string. Always UTC.

    app.cron("cleanup", graft.daily(time(3)), cleanup)                       # every day at 03:00
    app.cron("digest", graft.weekly(time(9), Weekday.MON, Weekday.FRI), d)   # Monday and Friday
    app.cron("refresh", graft.every(timedelta(hours=6)), refresh)            # every 6 hours

Times of day are `datetime.time` (whole minutes, no tzinfo: the schedule is UTC); an interval is a
`datetime.timedelta`; days are `Weekday` and `Month`. A schedule that cannot exist raises where it
is written, before the service starts. graft-engine also refuses anything that would run more than
once an hour.
"""
import datetime
import enum


class Weekday(enum.IntEnum):
    SUN = 0
    MON = 1
    TUE = 2
    WED = 3
    THU = 4
    FRI = 5
    SAT = 6


class Month(enum.IntEnum):
    JAN = 1
    FEB = 2
    MAR = 3
    APR = 4
    MAY = 5
    JUN = 6
    JUL = 7
    AUG = 8
    SEP = 9
    OCT = 10
    NOV = 11
    DEC = 12


_LONGEST = {1: 31, 2: 29, 3: 31, 4: 30, 5: 31, 6: 30, 7: 31, 8: 31, 9: 30, 10: 31, 11: 30, 12: 31}


class Schedule:
    """A cron schedule as 5 fields. Build one with the functions below; pass it to `App.cron`."""

    __slots__ = ("_expr",)

    def __init__(self, expr):
        self._expr = expr

    def __str__(self):
        return self._expr

    def __repr__(self):
        return f"Schedule({self._expr!r})"

    def __eq__(self, other):
        return isinstance(other, Schedule) and other._expr == self._expr

    def __hash__(self):
        return hash(self._expr)


def _clock(at):
    if not isinstance(at, datetime.time):
        raise TypeError(f"graft: the time of day must be a datetime.time, not {type(at).__name__}")
    if at.tzinfo is not None:
        raise ValueError("graft: schedules are UTC; give a time without a time zone")
    if at.second or at.microsecond:
        raise ValueError(f"graft: the time of day {at} must be whole minutes")
    return at.minute, at.hour


def _on(dom, month, dow, at):
    minute, hour = _clock(at)
    return Schedule(f"{minute} {hour} {dom} {month} {dow}")


def _enum(kind, value, what):
    if not isinstance(value, kind):
        raise TypeError(f"graft: {what} must be a graft.{kind.__name__}, not {value!r}")
    return int(value)


def every(interval):
    """Every `interval`: a timedelta of a whole number of hours from 1 to 23 (every 6 hours is at
    00:00, 06:00, 12:00 and 18:00). Use `daily` for once a day."""
    if not isinstance(interval, datetime.timedelta):
        raise TypeError(f"graft: every() takes a datetime.timedelta, not {type(interval).__name__}")
    hours, rest = divmod(interval, datetime.timedelta(hours=1))
    if rest or not 1 <= hours <= 23:
        raise ValueError(f"graft: every({interval}) must be a whole number of hours from 1 to 23 (use daily for once a day)")
    return Schedule("0 * * * *" if hours == 1 else f"0 */{hours} * * *")


def hourly(minute):
    """Every hour, `minute` past it."""
    if isinstance(minute, bool) or not isinstance(minute, int):
        raise TypeError("graft: hourly() takes the minute as an int")
    if not 0 <= minute <= 59:
        raise ValueError(f"graft: hourly({minute}): minute must be 0 to 59")
    return Schedule(f"{minute} * * * *")


def daily(at):
    """Every day at `at` (a datetime.time)."""
    return _on("*", "*", "*", at)


def weekly(at, *days):
    """On each of the given `Weekday`s, at `at`."""
    if not days:
        raise ValueError("graft: weekly() needs at least one Weekday")
    nums = sorted({_enum(Weekday, d, "a weekday") for d in days})
    return _on("*", "*", ",".join(map(str, nums)), at)


def weekdays(at):
    """Monday to Friday at `at`."""
    return _on("*", "*", "1-5", at)


def weekends(at):
    """Saturday and Sunday at `at`."""
    return _on("*", "*", "0,6", at)


def monthly(day, at):
    """On `day` (1 to 31; a month without it is skipped) of every month, at `at`."""
    if isinstance(day, bool) or not isinstance(day, int):
        raise TypeError("graft: monthly() takes the day as an int")
    if not 1 <= day <= 31:
        raise ValueError(f"graft: monthly({day}): day must be 1 to 31")
    return _on(day, "*", "*", at)


def yearly(month, day, at):
    """Once a year, on `month` (a `Month`) and `day`, at `at`."""
    m = _enum(Month, month, "the month")
    if isinstance(day, bool) or not isinstance(day, int) or not 1 <= day <= _LONGEST[m]:
        raise ValueError(f"graft: yearly: {Month(m).name} has no day {day!r}")
    return _on(day, m, "*", at)
