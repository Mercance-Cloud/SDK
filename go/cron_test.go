package graft

import (
	"strings"
	"testing"
)

func namedJob(h *Handler) { h.String(200, "ran") }

func TestDeriveKeyFromNamedFunction(t *testing.T) {
	key, err := deriveKey(namedJob)
	if err != nil || !strings.HasSuffix(key, ".namedJob") {
		t.Fatalf("got %q %v", key, err)
	}
}

func panicMessage(f func()) (msg string) {
	defer func() {
		if r := recover(); r != nil {
			msg, _ = r.(string)
			if msg == "" {
				msg = "non-string panic"
			}
		}
	}()
	f()
	return ""
}

func TestAnonymousFunctionWithoutKeyPanics(t *testing.T) {
	msg := panicMessage(func() {
		New().Cron("* * * * *", func(h *Handler) {})
	})
	if !strings.Contains(msg, "explicit key") {
		t.Fatalf("got %q", msg)
	}
}

func TestNamedFunctionCronNeedsNoKey(t *testing.T) {
	if msg := panicMessage(func() { New().Cron("* * * * *", namedJob) }); msg != "" {
		t.Fatalf("unexpected panic: %s", msg)
	}
}

func TestCronKeyRejectsBadKeyAndBadSpec(t *testing.T) {
	for _, c := range []struct{ key, spec string }{
		{"bad/key", "* * * * *"},
		{"has space", "* * * * *"},
		{"", "* * * * *"},
		{"ok", ""},
		{"ok", "   "},
	} {
		if panicMessage(func() { New().CronKey(c.key, c.spec, namedJob) }) == "" {
			t.Fatalf("CronKey(%q, %q) should panic", c.key, c.spec)
		}
	}
	app := New()
	app.CronKey("dup", "* * * * *", namedJob)
	if panicMessage(func() { app.CronKey("dup", "* * * * *", namedJob) }) == "" {
		t.Fatal("duplicate key should panic")
	}
}

func TestRegisterSendsSortedLines(t *testing.T) {
	l, fake := attachFake(t, 204, "")
	app := New()
	app.link = l
	app.CronKey("zeta", "0 0 * * *", namedJob)
	app.CronKey("alpha", "*/5 * * * *", namedJob)
	if err := app.register(); err != nil {
		t.Fatal(err)
	}
	req, body := fake.last()
	if req.Method != "PUT" || req.RequestURI != "/cron" || body != "alpha */5 * * * *\nzeta 0 0 * * *\n" {
		t.Fatalf("got %s %s %q", req.Method, req.RequestURI, body)
	}
}

func TestRegisterReportsRejection(t *testing.T) {
	l, _ := attachFake(t, 400, "line 1: bad")
	app := New()
	app.link = l
	err := app.register()
	if err == nil || !strings.Contains(err.Error(), "400") || !strings.Contains(err.Error(), "line 1: bad") {
		t.Fatalf("got %v", err)
	}
}

func cronApp(ran *bool) *App {
	app := New()
	app.CronKey("cleanup", "* * * * *", func(h *Handler) {
		*ran = true
		h.String(200, "cleaned")
	})
	return app
}

func TestCronHeaderRunsTheJob(t *testing.T) {
	var ran bool
	got, _ := serve(t, cronApp(&ran), rawReq("POST", "/__cron/cleanup", "", "X-Graft-Cron: cleanup"))
	expect(t, got[0], 200, "cleaned")
	if !ran {
		t.Fatal("job did not run")
	}
}

func TestUnknownCronKeyIs404(t *testing.T) {
	var ran bool
	got, _ := serve(t, cronApp(&ran), rawReq("POST", "/__cron/nope", "", "X-Graft-Cron: nope"))
	if got[0].status != 404 || ran {
		t.Fatalf("got %d ran=%v", got[0].status, ran)
	}
}

func TestPathWithoutHeaderDoesNotRunTheJob(t *testing.T) {
	var ran bool
	got, _ := serve(t, cronApp(&ran), rawReq("POST", "/__cron/cleanup", ""))
	if got[0].status != 404 || ran {
		t.Fatalf("got %d ran=%v", got[0].status, ran)
	}
}

func TestCronHeaderAndPathMustAgree(t *testing.T) {
	var ran bool
	got, _ := serve(t, cronApp(&ran), rawReq("POST", "/somewhere/else", "", "X-Graft-Cron: cleanup"))
	if got[0].status != 404 || ran {
		t.Fatalf("got %d ran=%v", got[0].status, ran)
	}
}

// A schedule in words is graft-engine's to read (it answers a 400 naming the job if it cannot), so
// the SDK passes it through with its spaces tidied.
func TestRegisterSendsAScheduleWrittenInWordsAsIs(t *testing.T) {
	l, fake := attachFake(t, 204, "")
	app := New()
	app.link = l
	app.CronKey("nightly", "  every   day at 3am ", namedJob)
	app.CronKey("rent", "monthly on the 1st at 6:30am", namedJob)
	if err := app.register(); err != nil {
		t.Fatal(err)
	}
	if _, body := fake.last(); body != "nightly every day at 3am\nrent monthly on the 1st at 6:30am\n" {
		t.Fatalf("got %q", body)
	}
}
