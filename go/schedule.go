package graft

import (
	"fmt"
	"sort"
	"strings"
	"time"
)

// Schedule is when a cron job runs, built from Go's own time types instead of a string, so a
// mistake shows up where it is written. Always UTC. Times of day are a time.Duration since
// midnight (3*time.Hour is 03:00); days are time.Weekday and time.Month.
//
//	app.CronAt(graft.Daily(3*time.Hour), Cleanup)                          // every day at 03:00
//	app.CronAt(graft.Weekly(9*time.Hour, time.Monday, time.Friday), Digest) // Monday and Friday at 09:00
//	app.CronAt(graft.Every(6*time.Hour), Refresh)                           // every 6 hours
//
// A Schedule that cannot exist (25 hours, April 31st) is refused when the job is declared,
// before the service starts. graft-engine also refuses anything that would run more than once an hour.
type Schedule struct {
	expr string
	err  error
}

// String is the schedule as 5 cron fields; empty if the schedule is invalid.
func (s Schedule) String() string { return s.expr }

func bad(format string, args ...any) Schedule {
	return Schedule{err: fmt.Errorf(format, args...)}
}

// clock splits a time of day into cron's minute and hour.
func clock(at time.Duration) (minute, hour int, err error) {
	switch {
	case at < 0 || at >= 24*time.Hour:
		return 0, 0, fmt.Errorf("time of day %v is not within 0 to 24 hours", at)
	case at%time.Minute != 0:
		return 0, 0, fmt.Errorf("time of day %v must be whole minutes", at)
	}
	return int(at / time.Minute % 60), int(at / time.Hour), nil
}

// Every runs every d, which must be a whole number of hours from 1 to 23 ("every 6 hours" is at
// 00:00, 06:00, 12:00 and 18:00). Use Daily for once a day.
func Every(d time.Duration) Schedule {
	if d < time.Hour || d >= 24*time.Hour || d%time.Hour != 0 {
		return bad("Every(%v): must be a whole number of hours from 1 to 23 (use Daily for once a day)", d)
	}
	if h := int(d / time.Hour); h > 1 {
		return Schedule{expr: fmt.Sprintf("0 */%d * * *", h)}
	}
	return Schedule{expr: "0 * * * *"}
}

// Hourly runs every hour at the given minute past it.
func Hourly(minute int) Schedule {
	if minute < 0 || minute > 59 {
		return bad("Hourly(%d): minute must be 0 to 59", minute)
	}
	return Schedule{expr: fmt.Sprintf("%d * * * *", minute)}
}

// Daily runs every day at the time of day `at` (a Duration since midnight).
func Daily(at time.Duration) Schedule { return on("*", "*", "*", at) }

// Weekly runs at `at` on each of the given weekdays.
func Weekly(at time.Duration, days ...time.Weekday) Schedule {
	if len(days) == 0 {
		return bad("Weekly: give at least one weekday")
	}
	seen := map[int]bool{}
	var nums []int
	for _, d := range days {
		if d < time.Sunday || d > time.Saturday {
			return bad("Weekly: %d is not a time.Weekday", int(d))
		}
		if !seen[int(d)] {
			seen[int(d)] = true
			nums = append(nums, int(d))
		}
	}
	sort.Ints(nums)
	parts := make([]string, len(nums))
	for i, n := range nums {
		parts[i] = fmt.Sprint(n)
	}
	return on("*", "*", strings.Join(parts, ","), at)
}

// Weekdays runs Monday to Friday at `at`.
func Weekdays(at time.Duration) Schedule { return on("*", "*", "1-5", at) }

// Weekends runs Saturday and Sunday at `at`.
func Weekends(at time.Duration) Schedule { return on("*", "*", "0,6", at) }

// Monthly runs on the given day of every month (1 to 31; a month without it is skipped) at `at`.
func Monthly(day int, at time.Duration) Schedule {
	if day < 1 || day > 31 {
		return bad("Monthly(%d): day must be 1 to 31", day)
	}
	return on(fmt.Sprint(day), "*", "*", at)
}

// Yearly runs once a year on the given month and day at `at`.
func Yearly(month time.Month, day int, at time.Duration) Schedule {
	if month < time.January || month > time.December {
		return bad("Yearly: %d is not a time.Month", int(month))
	}
	longest := [...]int{31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31}[month-1]
	if day < 1 || day > longest {
		return bad("Yearly: %v has no day %d", month, day)
	}
	return on(fmt.Sprint(day), fmt.Sprint(int(month)), "*", at)
}

func on(dom, month, dow string, at time.Duration) Schedule {
	m, h, err := clock(at)
	if err != nil {
		return Schedule{err: err}
	}
	return Schedule{expr: fmt.Sprintf("%d %d %s %s %s", m, h, dom, month, dow)}
}

// CronAt schedules fn on a typed Schedule. The job key is derived from the function's name; use
// CronKeyAt for an anonymous function.
func (a *App) CronAt(s Schedule, fn HandlerFunc) {
	key, err := deriveKey(fn)
	if err != nil {
		panic("graft: CronAt: " + err.Error() + "; use CronKeyAt to give it an explicit key")
	}
	a.CronKeyAt(key, s, fn)
}

// CronKeyAt schedules fn under an explicit job key on a typed Schedule.
func (a *App) CronKeyAt(key string, s Schedule, fn HandlerFunc) {
	if s.err != nil {
		panic(fmt.Sprintf("graft: CronKeyAt %q: %v", key, s.err))
	}
	a.CronKey(key, s.expr, fn)
}
