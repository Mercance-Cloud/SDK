package graft

import (
	"strings"
	"testing"
	"time"
)

func TestTypedSchedulesBecomeFiveFields(t *testing.T) {
	for _, c := range []struct {
		name string
		got  Schedule
		want string
	}{
		{"daily 3am", Daily(3 * time.Hour), "0 3 * * *"},
		{"daily 3:30pm", Daily(15*time.Hour + 30*time.Minute), "30 15 * * *"},
		{"daily midnight", Daily(0), "0 0 * * *"},
		{"every 6 hours", Every(6 * time.Hour), "0 */6 * * *"},
		{"every hour", Every(time.Hour), "0 * * * *"},
		{"hourly at :30", Hourly(30), "30 * * * *"},
		{"monday 9am", Weekly(9*time.Hour, time.Monday), "0 9 * * 1"},
		{"mon and fri, given out of order and twice", Weekly(9*time.Hour, time.Friday, time.Monday, time.Friday), "0 9 * * 1,5"},
		{"sunday", Weekly(0, time.Sunday), "0 0 * * 0"},
		{"weekdays", Weekdays(8*time.Hour + 30*time.Minute), "30 8 * * 1-5"},
		{"weekends", Weekends(10 * time.Hour), "0 10 * * 0,6"},
		{"monthly 15th", Monthly(15, 6*time.Hour+30*time.Minute), "30 6 15 * *"},
		{"yearly march 5", Yearly(time.March, 5, 9*time.Hour), "0 9 5 3 *"},
		{"yearly feb 29", Yearly(time.February, 29, 0), "0 0 29 2 *"},
	} {
		if c.got.err != nil {
			t.Errorf("%s: unexpected error %v", c.name, c.got.err)
			continue
		}
		if c.got.String() != c.want {
			t.Errorf("%s: got %q want %q", c.name, c.got.String(), c.want)
		}
	}
}

func TestTypedSchedulesThatCannotExistAreRefused(t *testing.T) {
	for name, s := range map[string]Schedule{
		"24 hours is a day":      Every(24 * time.Hour),
		"90 minutes":             Every(90 * time.Minute),
		"every 0":                Every(0),
		"every 5 minutes":        Every(5 * time.Minute),
		"minute 60":              Hourly(60),
		"negative minute":        Hourly(-1),
		"24:00":                  Daily(24 * time.Hour),
		"negative time":          Daily(-time.Hour),
		"seconds":                Daily(3*time.Hour + 30*time.Second),
		"no weekday":             Weekly(time.Hour),
		"bad weekday":            Weekly(time.Hour, time.Weekday(7)),
		"day 0":                  Monthly(0, 0),
		"day 32":                 Monthly(32, 0),
		"month 0":                Yearly(time.Month(0), 1, 0),
		"month 13":               Yearly(time.Month(13), 1, 0),
		"april 31":               Yearly(time.April, 31, 0),
		"feb 30":                 Yearly(time.February, 30, 0),
		"weekdays with no hours": Weekdays(25 * time.Hour),
	} {
		if s.err == nil {
			t.Errorf("%s should be refused, got %q", name, s.String())
		}
	}
}

func TestCronKeyAtRegistersATypedScheduleAndPanicsOnABadOne(t *testing.T) {
	l, fake := attachFake(t, 204, "")
	app := New()
	app.link = l
	app.CronKeyAt("nightly", Daily(3*time.Hour), namedJob)
	app.CronKeyAt("mondays", Weekly(9*time.Hour, time.Monday), namedJob)
	if err := app.register(); err != nil {
		t.Fatal(err)
	}
	if _, body := fake.last(); body != "mondays 0 9 * * 1\nnightly 0 3 * * *\n" {
		t.Fatalf("got %q", body)
	}
	msg := panicMessage(func() { New().CronKeyAt("bad", Daily(25*time.Hour), namedJob) })
	if !strings.Contains(msg, "bad") || !strings.Contains(msg, "24") {
		t.Fatalf("panic should name the job and the problem, got %q", msg)
	}
	if panicMessage(func() { New().CronAt(Daily(3*time.Hour), namedJob) }) != "" {
		t.Fatal("CronAt with a named function should not panic")
	}
	if panicMessage(func() { New().CronAt(Hourly(99), namedJob) }) == "" {
		t.Fatal("CronAt with a bad schedule should panic")
	}
}
