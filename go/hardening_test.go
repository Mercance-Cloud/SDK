package graft

import (
	"bufio"
	"bytes"
	"io"
	"net/http"
	"os"
	"strings"
	"sync"
	"testing"
	"time"
)

// The same requests the Rust parser (crates/http-parser) refuses. If Go let one
// through, graft-engine would not need to refuse it; if Rust let one through that Go
// refuses, Serve would stop reading and fail every request after it.
var rejectedByRust = []string{
	"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
	"GET / HTTP/1.1\r\nX: a\x01b\r\n\r\n",
	"GET / HTTP/1.1\r\nX: a\rb\r\n\r\n",
	"GET / HTTP/1.1\r\nX(A): 1\r\n\r\n",
	"GET / HTTP/1.1\r\n: empty-name\r\n\r\n",
	"GET /hello/%zz HTTP/1.1\r\n\r\n",
	"GET /a%2 HTTP/1.1\r\n\r\n",
	"GET /a\x01b HTTP/1.1\r\n\r\n",
	"G(T / HTTP/1.1\r\n\r\n",
	"GET / HTTP/1.x\r\n\r\n",
	"POST / HTTP/1.1\r\nContent-Length: +1\r\n\r\na",
	"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
	"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
	"POST / HTTP/1.1\r\nTransfer-Encoding: identity\r\n\r\n",
}

// Rust is stricter than Go on purpose for these; Go would accept them.
var stricterThanGo = []string{
	"GET / HTTP/2.0\r\n\r\n",
	"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na",
}

func TestGoRejectsTheSameMalformedRequests(t *testing.T) {
	for _, raw := range rejectedByRust {
		if _, err := http.ReadRequest(bufio.NewReader(strings.NewReader(raw))); err == nil {
			t.Errorf("Go accepted %q, so the Rust parser does not need to refuse it", raw)
		}
	}
	for _, raw := range stricterThanGo {
		if _, err := http.ReadRequest(bufio.NewReader(strings.NewReader(raw))); err != nil {
			t.Errorf("Go refused %q, so it belongs in rejectedByRust: %v", raw, err)
		}
	}
}

// signalWriter records output and announces the first write.
type signalWriter struct {
	mu    sync.Mutex
	buf   bytes.Buffer
	first chan struct{}
	once  sync.Once
}

func (w *signalWriter) Write(p []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.once.Do(func() { close(w.first) })
	return w.buf.Write(p)
}

func TestFastAnswerIsWrittenBeforeASlowNeighbourFinishes(t *testing.T) {
	release := make(chan struct{})
	app := New()
	app.GET("/fast", func(h *Handler) { h.String(200, "fast") })
	app.GET("/slow", func(h *Handler) { <-release; h.String(200, "slow") })
	w := &signalWriter{first: make(chan struct{})}
	done := make(chan error, 1)
	go func() {
		done <- app.Serve(strings.NewReader(rawReq("GET", "/fast", "")+rawReq("GET", "/slow", "")), w)
	}()
	select {
	case <-w.first:
	case <-time.After(2 * time.Second):
		close(release)
		t.Fatal("the fast answer was held back until the slow handler finished")
	}
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	br := bufio.NewReader(&w.buf)
	for _, want := range []string{"fast", "slow"} {
		resp, err := http.ReadResponse(br, nil)
		if err != nil {
			t.Fatal(err)
		}
		b, _ := io.ReadAll(resp.Body)
		if string(b) != want {
			t.Fatalf("got %q, want %q", b, want)
		}
	}
}

func TestOversizeResponseBecomes500AndKeepsTheStreamInSync(t *testing.T) {
	app := New()
	app.GET("/ok", func(h *Handler) { h.String(200, "fine") })
	app.GET("/huge", func(h *Handler) { h.String(200, strings.Repeat("x", maxResponseBody+1)) })
	app.GET("/fat-headers", func(h *Handler) {
		h.SetHeader("X-Big", strings.Repeat("h", maxResponseHeaders+1))
		h.String(200, "small body")
	})
	got, err := serve(t, app, rawReq("GET", "/ok", "")+rawReq("GET", "/huge", "")+rawReq("GET", "/fat-headers", "")+rawReq("GET", "/ok", ""))
	if err != nil || len(got) != 4 {
		t.Fatalf("err=%v replies=%d", err, len(got))
	}
	expect(t, got[0], 200, "fine")
	expect(t, got[1], 500, "response too large")
	expect(t, got[2], 500, "response too large")
	expect(t, got[3], 200, "fine")
}

func TestClaimStdoutSendsStrayPrintsToStderr(t *testing.T) {
	orig := os.Stdout
	tmp, err := os.CreateTemp(t.TempDir(), "protocol")
	if err != nil {
		t.Fatal(err)
	}
	os.Stdout = tmp
	defer func() { os.Stdout = orig; tmp.Close() }()

	protocol := claimStdout()
	if protocol != tmp {
		t.Fatal("claimStdout must return the real stdout for the protocol")
	}
	if os.Stdout != os.Stderr {
		t.Fatal("after claimStdout, fmt.Println must go to stderr, not into the response stream")
	}
}

func TestAnAnswerIsWrittenBeforeTheInputHasEvenEnded(t *testing.T) {
	app := New()
	app.GET("/fast", func(h *Handler) { h.String(200, "fast") })
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	done := make(chan error, 1)
	go func() { done <- app.Serve(inR, outW); outW.Close() }()

	go inW.Write([]byte(rawReq("GET", "/fast", ""))) // note: stdin stays open
	got := make(chan string, 1)
	go func() {
		resp, err := http.ReadResponse(bufio.NewReader(outR), nil)
		if err != nil {
			got <- "error: " + err.Error()
			return
		}
		b, _ := io.ReadAll(resp.Body)
		got <- string(b)
	}()
	select {
	case body := <-got:
		if body != "fast" {
			t.Fatalf("got %q", body)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("the first request was not handled until the input ended: the SDK is not listening")
	}
	inW.Close()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

func TestAnswerOfTenMiBGoesThroughAsGraftEngineAccepts(t *testing.T) {
	const tenMiB = 10 * 1024 * 1024
	app := New()
	app.GET("/ten", func(h *Handler) { h.String(200, strings.Repeat("x", tenMiB)) })
	got, err := serve(t, app, rawReq("GET", "/ten", ""))
	if err != nil || len(got) != 1 {
		t.Fatalf("err=%v replies=%d", err, len(got))
	}
	if got[0].status != 200 || len(got[0].body) != tenMiB {
		t.Fatalf("status %d, %d bytes: a 10 MiB answer must pass (graft-engine accepts up to 10 MiB)", got[0].status, len(got[0].body))
	}
}
