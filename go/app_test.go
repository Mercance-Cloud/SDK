package graft

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"
)

type reply struct {
	status int
	header http.Header
	body   string
}

// serve feeds raw pipelined requests to app.Serve and parses what comes back.
func serve(t *testing.T, app *App, raw string) ([]reply, error) {
	t.Helper()
	var out bytes.Buffer
	err := app.Serve(strings.NewReader(raw), &out)
	br := bufio.NewReader(&out)
	var replies []reply
	for {
		resp, e := http.ReadResponse(br, nil)
		if e != nil {
			break
		}
		b, _ := io.ReadAll(resp.Body)
		replies = append(replies, reply{resp.StatusCode, resp.Header, string(b)})
	}
	return replies, err
}

func rawReq(method, target, body string, headers ...string) string {
	s := fmt.Sprintf("%s %s HTTP/1.1\r\nHost: graft\r\nContent-Length: %d\r\n", method, target, len(body))
	for _, h := range headers {
		s += h + "\r\n"
	}
	return s + "\r\n" + body
}

func expect(t *testing.T, r reply, status int, body string) {
	t.Helper()
	if r.status != status || r.body != body {
		t.Fatalf("got %d %q, want %d %q", r.status, r.body, status, body)
	}
}

func TestPipelinedRequestsAnsweredInOrder(t *testing.T) {
	app := New()
	app.GET("/hello/:name", func(h *Handler) { h.String(200, "hello, "+h.Param("name")) })
	app.POST("/echo", func(h *Handler) { h.String(200, string(h.RawBody())) })
	raw := rawReq("GET", "/hello/Ada", "") + rawReq("POST", "/echo", "payload") + rawReq("GET", "/nope", "")
	got, err := serve(t, app, raw)
	if err != nil || len(got) != 3 {
		t.Fatalf("err=%v replies=%d", err, len(got))
	}
	expect(t, got[0], 200, "hello, Ada")
	expect(t, got[1], 200, "payload")
	if got[2].status != 404 {
		t.Fatalf("got %d", got[2].status)
	}
}

func TestQueryParamAndClientIP(t *testing.T) {
	app := New()
	app.GET("/ip", func(h *Handler) { h.JSON(200, map[string]string{"ip": h.ClientIP(), "x": h.Query("x")}) })
	got, _ := serve(t, app, rawReq("GET", "/ip?x=1", "", "X-Graft-Client-IP: 1.2.3.4"))
	expect(t, got[0], 200, `{"ip":"1.2.3.4","x":"1"}`)
}

func TestHandlerIgnoringBodyDoesNotDesync(t *testing.T) {
	app := New()
	app.POST("/ignore", func(h *Handler) { h.String(200, "ok") })
	app.GET("/hello/:name", func(h *Handler) { h.String(200, "hello, "+h.Param("name")) })
	raw := rawReq("POST", "/ignore", "unread body") + rawReq("GET", "/hello/Z", "")
	got, err := serve(t, app, raw)
	if err != nil || len(got) != 2 {
		t.Fatalf("err=%v replies=%d", err, len(got))
	}
	expect(t, got[0], 200, "ok")
	expect(t, got[1], 200, "hello, Z")
}

func TestPanicGives500OnlyForThatRequest(t *testing.T) {
	app := New()
	app.GET("/boom", func(h *Handler) { panic("kaboom") })
	app.GET("/ok", func(h *Handler) { h.String(200, "fine") })
	got, _ := serve(t, app, rawReq("GET", "/ok", "")+rawReq("GET", "/boom", "")+rawReq("GET", "/ok", ""))
	expect(t, got[0], 200, "fine")
	expect(t, got[1], 500, "internal error")
	expect(t, got[2], 200, "fine")
}

func TestSlowFirstHandlerDoesNotReorder(t *testing.T) {
	app := New()
	app.GET("/slow", func(h *Handler) { time.Sleep(50 * time.Millisecond); h.String(200, "slow") })
	app.GET("/fast", func(h *Handler) { h.String(200, "fast") })
	got, _ := serve(t, app, rawReq("GET", "/slow", "")+rawReq("GET", "/fast", ""))
	expect(t, got[0], 200, "slow")
	expect(t, got[1], 200, "fast")
}

func TestHandlersRunConcurrently(t *testing.T) {
	var barrier sync.WaitGroup
	barrier.Add(2)
	app := New()
	app.GET("/meet", func(h *Handler) { barrier.Done(); barrier.Wait(); h.String(200, "met") })
	done := make(chan []reply, 1)
	go func() {
		got, _ := serve(t, app, rawReq("GET", "/meet", "")+rawReq("GET", "/meet", ""))
		done <- got
	}()
	select {
	case got := <-done:
		expect(t, got[0], 200, "met")
		expect(t, got[1], 200, "met")
	case <-time.After(2 * time.Second):
		t.Fatal("handlers did not run concurrently")
	}
}

func TestMethodNotAllowedVersusNotFound(t *testing.T) {
	app := New()
	app.POST("/only", func(h *Handler) { h.Status(204) })
	got, _ := serve(t, app, rawReq("GET", "/only", "")+rawReq("GET", "/zzz", ""))
	expect(t, got[0], 405, "method not allowed")
	expect(t, got[1], 404, "not found")
}

func TestJSONSetsContentType(t *testing.T) {
	app := New()
	app.GET("/ok", func(h *Handler) { h.JSON(201, map[string]int{"n": 1}) })
	app.GET("/bad", func(h *Handler) { h.JSON(200, make(chan int)) })
	got, _ := serve(t, app, rawReq("GET", "/ok", "")+rawReq("GET", "/bad", ""))
	expect(t, got[0], 201, `{"n":1}`)
	if ct := got[0].header.Get("Content-Type"); ct != "application/json" {
		t.Fatalf("content-type %q", ct)
	}
	expect(t, got[1], 500, `{"error":"failed to serialize response"}`)
}

func TestBindDecodesJSONAndReportsErrors(t *testing.T) {
	app := New()
	app.POST("/hi", func(h *Handler) {
		var in struct {
			Name string `json:"name"`
		}
		if err := h.Bind(&in); err != nil {
			h.JSON(400, h.Error("bad json"))
			return
		}
		h.String(200, "hi "+in.Name)
	})
	got, _ := serve(t, app, rawReq("POST", "/hi", `{"name":"Ada"}`)+rawReq("POST", "/hi", `{nope`))
	expect(t, got[0], 200, "hi Ada")
	expect(t, got[1], 400, `{"error":"bad json"}`)
}

func TestMalformedSecondRequestStillAnswersTheFirst(t *testing.T) {
	app := New()
	app.GET("/ok", func(h *Handler) { h.String(200, "fine") })
	got, err := serve(t, app, rawReq("GET", "/ok", "")+"GARBAGE\r\n\r\n")
	if err == nil {
		t.Fatal("expected an error for the malformed request")
	}
	if len(got) != 1 {
		t.Fatalf("replies=%d", len(got))
	}
	expect(t, got[0], 200, "fine")
}

// A response may carry the same header more than once (several Set-Cookie): AddHeader appends where
// SetHeader replaces.
func TestAddHeaderKeepsEveryValueWhereSetHeaderReplaces(t *testing.T) {
	app := New()
	app.GET("/cookies", func(h *Handler) {
		h.AddHeader("Set-Cookie", "a=1; Path=/")
		h.AddHeader("Set-Cookie", "b=2; Path=/")
		h.SetHeader("X-One", "first")
		h.SetHeader("X-One", "second")
		h.AddHeader("Vary", "Origin")
		h.AddHeader("Vary", "Accept-Encoding")
		h.String(200, "ok")
	})
	got, err := serve(t, app, rawReq("GET", "/cookies", ""))
	if err != nil || len(got) != 1 {
		t.Fatalf("%v %v", got, err)
	}
	if c := got[0].header.Values("Set-Cookie"); len(c) != 2 || c[0] != "a=1; Path=/" || c[1] != "b=2; Path=/" {
		t.Fatalf("Set-Cookie: %q", c)
	}
	if v := got[0].header.Values("X-One"); len(v) != 1 || v[0] != "second" {
		t.Fatalf("SetHeader should replace: %q", v)
	}
	if v := got[0].header.Values("Vary"); len(v) != 2 {
		t.Fatalf("Vary: %q", v)
	}
}

// 204 and 304 (and HEAD answers) have no body on the wire. A handler that sets one anyway must not
// push those bytes into the next response on the pipe.
func TestAStatusThatHasNoBodyNeverSendsOne(t *testing.T) {
	app := New()
	app.GET("/nm", func(h *Handler) { h.SetHeader("ETag", `"x"`); h.String(304, "stale") })
	app.GET("/nc", func(h *Handler) { h.String(204, "ignored") })
	app.GET("/ok", func(h *Handler) { h.String(200, "fine") })
	got, err := serve(t, app, rawReq("GET", "/nm", "")+rawReq("GET", "/nc", "")+rawReq("GET", "/ok", ""))
	if err != nil || len(got) != 3 {
		t.Fatalf("%v %v", got, err)
	}
	expect(t, got[0], 304, "")
	expect(t, got[1], 204, "")
	expect(t, got[2], 200, "fine")
	if got[0].header.Get("Etag") != `"x"` {
		t.Fatalf("headers of the 304 are kept: %v", got[0].header)
	}
}
