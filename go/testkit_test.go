package graft

import (
	"errors"
	"testing"
	"time"
)

func TestTheTestClientCallsHandlersAndSeesTheirAnswers(t *testing.T) {
	a := New()
	a.GET("/users/:id", func(h *Handler) { h.JSON(200, map[string]string{"id": h.Param("id"), "agent": h.GetHeader("X-Agent")}) })
	a.POST("/echo", func(h *Handler) { var v struct{ N int }; _ = h.Bind(&v); h.JSON(201, map[string]int{"n": v.N + 1}) })
	c := a.Test()

	r := c.Do("GET", "/users/42?x=1", WithHeader("X-Agent", "t"))
	if r.Status != 200 || r.Header.Get("Content-Type") == "" {
		t.Fatalf("status %d header %v", r.Status, r.Header)
	}
	var got map[string]string
	if err := r.JSON(&got); err != nil || got["id"] != "42" || got["agent"] != "t" {
		t.Fatalf("%v %v", got, err)
	}
	r = c.Do("POST", "/echo", WithJSON(map[string]int{"N": 4}))
	if r.Status != 201 || r.Text() != `{"n":5}` {
		t.Fatalf("%d %q", r.Status, r.Text())
	}
	if c.Do("GET", "/missing").Status != 404 || c.Do("DELETE", "/echo").Status != 405 {
		t.Fatal("unknown route is 404 and wrong method is 405, as under the engine")
	}
}

func TestTheClockIsInjectedAndAdvances(t *testing.T) {
	a := New()
	a.GET("/now", func(h *Handler) { h.String(200, h.Now().UTC().Format(time.RFC3339)) })
	c := a.Test()
	c.SetNow(time.Date(2030, 1, 2, 3, 4, 5, 0, time.UTC))
	if got := c.Do("GET", "/now").Text(); got != "2030-01-02T03:04:05Z" {
		t.Fatalf("got %q", got)
	}
	c.Advance(36 * time.Hour)
	if got := c.Do("GET", "/now").Text(); got != "2030-01-03T15:04:05Z" {
		t.Fatalf("got %q", got)
	}
}

func TestTheCacheIsInMemoryShared_WithTheTestAndExpiresWithTheInjectedClock(t *testing.T) {
	a := New()
	a.PUT("/k/:key", func(h *Handler) { _ = h.Cache.Put(h.Param("key"), h.RawBody(), time.Minute); h.Status(204) })
	a.GET("/k/:key", func(h *Handler) {
		v, ok, _ := h.Cache.Get(h.Param("key"))
		if !ok {
			h.Status(404)
			return
		}
		h.String(200, string(v))
	})
	c := a.Test()
	// Seeded by the test, read by the handler.
	if err := c.Cache().Put("seed", []byte("hello"), time.Hour); err != nil {
		t.Fatal(err)
	}
	if r := c.Do("GET", "/k/seed"); r.Status != 200 || r.Text() != "hello" {
		t.Fatalf("%d %q", r.Status, r.Text())
	}
	// Written by the handler, inspected by the test; gone after its time to live.
	c.Do("PUT", "/k/fresh", WithBody([]byte("v")))
	if v, ok, _ := c.Cache().Get("fresh"); !ok || string(v) != "v" {
		t.Fatalf("%q %v", v, ok)
	}
	c.Advance(2 * time.Minute)
	if c.Do("GET", "/k/fresh").Status != 404 {
		t.Fatal("the value outlived its ttl")
	}
}

func TestInitStepsAndCronJobsCanBeRunByTheTest(t *testing.T) {
	a := New()
	var steps []string
	a.Init(func(cache *Cache) error { steps = append(steps, "one"); return cache.Put("seeded", []byte("yes"), time.Hour) })
	a.Init(func(cache *Cache) error { steps = append(steps, "two"); return nil })
	a.CronKey("tick", "0 * * * *", func(h *Handler) {
		v, _, _ := h.Cache.Get("seeded")
		h.String(200, "ran "+string(v)+" at "+h.Now().UTC().Format("15:04"))
	})
	c := a.Test()
	c.SetNow(time.Date(2030, 1, 1, 9, 30, 0, 0, time.UTC))
	if err := c.RunInit(); err != nil || len(steps) != 2 {
		t.Fatalf("%v %v", err, steps)
	}
	if r := c.RunCron("tick"); r.Status != 200 || r.Text() != "ran yes at 09:30" {
		t.Fatalf("%d %q", r.Status, r.Text())
	}
	if c.RunCron("nope").Status != 404 {
		t.Fatal("an unknown job is 404")
	}
	a2 := New()
	a2.Init(func(*Cache) error { return errors.New("boom") })
	if err := a2.Test().RunInit(); err == nil {
		t.Fatal("a failing step is an error")
	}
}

func TestCallsToOtherServicesAreAnsweredByTheStubsTheTestGives(t *testing.T) {
	a := New()
	a.GET("/total", func(h *Handler) {
		status, body, err := h.Service("billing", "GET", "/sum?user=7", nil)
		if err != nil || status != 200 {
			h.String(502, "billing said no")
			return
		}
		h.String(200, "total="+string(body))
	})
	c := a.Test()
	if r := c.Do("GET", "/total"); r.Status != 502 {
		t.Fatalf("with no stub the call fails, got %d", r.Status)
	}
	c.StubService("billing", "GET", "/sum?user=7", 200, []byte("99"))
	if r := c.Do("GET", "/total"); r.Status != 200 || r.Text() != "total=99" {
		t.Fatalf("%d %q", r.Status, r.Text())
	}
	calls := c.ServiceCalls()
	if len(calls) != 2 || calls[1].Name != "billing" || calls[1].Path != "/sum?user=7" {
		t.Fatalf("calls = %+v", calls)
	}
}
