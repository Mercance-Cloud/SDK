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

func envOf(m map[string]string) func(string) string {
	return func(k string) string { return m[k] }
}

// graftEngine plays graft-engine on the other side of the executable's pipes: it feeds the batch's
// requests to stdin, answers every call the executable makes with the configured status,
// and collects the answers to the requests.
type graftEngine struct {
	status  int
	reply   string
	mu      sync.Mutex
	calls   []seen
	answers []reply
}

func (g *graftEngine) last() seen {
	g.mu.Lock()
	defer g.mu.Unlock()
	if len(g.calls) == 0 {
		return seen{}
	}
	return g.calls[len(g.calls)-1]
}

// run executes the app as graft-engine would: requests in, and `wantAnswers` answers expected
// before the input is closed.
func (g *graftEngine) run(app *App, args []string, requests string, wantAnswers int) (code int, errOut string) {
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	var wg sync.WaitGroup
	wg.Add(1)
	closed := false
	closeIn := func() {
		g.mu.Lock()
		defer g.mu.Unlock()
		if !closed {
			closed = true
			inW.Close()
		}
	}
	if wantAnswers == 0 {
		defer closeIn()
	}
	go func() { // what graft-engine reads from the executable's stdout
		defer wg.Done()
		br := bufio.NewReader(outR)
		for {
			kind, err := nextKind(br)
			if err != nil {
				return
			}
			if kind == kindResponse {
				resp, err := http.ReadResponse(br, nil)
				if err != nil {
					return
				}
				b, _ := io.ReadAll(resp.Body)
				g.mu.Lock()
				g.answers = append(g.answers, reply{resp.StatusCode, resp.Header, string(b)})
				done := len(g.answers) >= wantAnswers && wantAnswers > 0
				g.mu.Unlock()
				if done {
					closeIn()
				}
				continue
			}
			req, err := http.ReadRequest(br)
			if err != nil {
				return
			}
			body, _ := io.ReadAll(req.Body)
			g.mu.Lock()
			g.calls = append(g.calls, seen{req.Method, req.RequestURI, string(body)})
			g.mu.Unlock()
			resp := &http.Response{StatusCode: g.status, ProtoMajor: 1, ProtoMinor: 1,
				Header: http.Header{"X-Graft-Call": {req.Header.Get("X-Graft-Call")}},
				Body:   io.NopCloser(strings.NewReader(g.reply)), ContentLength: int64(len(g.reply))}
			var buf bytes.Buffer
			resp.Write(&buf)
			inW.Write(buf.Bytes())
		}
	}()
	if requests != "" { // a zero-length pipe write reads as "no progress" and ends the input
		go func() { inW.Write([]byte(requests)) }()
	}
	var errBuf bytes.Buffer
	code = app.run(args, envOf(nil), inR, outW, &errBuf)
	outW.Close()
	wg.Wait()
	closeIn()
	return code, errBuf.String()
}

func TestInitFlagExitCodes(t *testing.T) {
	app := New()
	app.CronKey("job", "* * * * *", namedJob)

	ok := &graftEngine{status: 204}
	if code, errOut := ok.run(app, []string{"--graft-init"}, "", 0); code != 0 {
		t.Fatalf("success path exited %d: %s", code, errOut)
	}
	app2 := New()
	app2.CronKey("job", "* * * * *", namedJob)
	if code, _ := (&graftEngine{status: 400, reply: "nope"}).run(app2, []string{"--graft-init"}, "", 0); code != 1 {
		t.Fatalf("rejected registration exited %d", code)
	}
	if len(ok.answers) != 0 {
		t.Fatal("init mode must not write responses to stdout")
	}
}

func TestNormalModeServesStdinToStdout(t *testing.T) {
	app := New()
	app.GET("/hello", func(h *Handler) { h.String(200, "hi") })
	var out, errOut bytes.Buffer
	code := app.run([]string{"--graft-batch=1"}, envOf(nil), strings.NewReader(rawReq("GET", "/hello", "")), &out, &errOut)
	if code != 0 || !strings.HasPrefix(out.String(), "HTTP/1.1 200 OK") || !strings.HasSuffix(out.String(), "hi") {
		t.Fatalf("code=%d out=%q err=%q", code, out.String(), errOut.String())
	}
}

func TestARunEndsWhenItsBatchIsAnsweredWithoutWaitingForTheInputToEnd(t *testing.T) {
	// graft-engine keeps stdin open after the requests, to send replies; the run must not wait for it.
	app := New()
	app.GET("/hello", func(h *Handler) { h.String(200, "hi") })
	var out, errOut bytes.Buffer
	pr, pw := io.Pipe()
	go func() { pw.Write([]byte(rawReq("GET", "/hello", ""))) }() // and never closed
	done := make(chan int, 1)
	go func() { done <- app.run([]string{"--graft-batch=1"}, envOf(nil), pr, &out, &errOut) }()
	select {
	case code := <-done:
		if code != 0 {
			t.Fatalf("code=%d err=%s", code, errOut.String())
		}
	case <-time.After(2 * time.Second):
		t.Fatal("the run kept waiting for the input to end")
	}
}

func TestCacheCallsInAHandlerGoOutOnStdoutAndAreAnsweredOnStdin(t *testing.T) {
	g := &graftEngine{status: 204}
	app := New()
	app.GET("/save", func(h *Handler) {
		if err := h.Cache.Put("k", []byte("v"), time.Minute); err != nil {
			h.String(500, err.Error())
			return
		}
		h.Status(204)
	})
	code, errOut := g.run(app, []string{"--graft-batch=1"}, rawReq("GET", "/save", ""), 1)
	if code != 0 {
		t.Fatalf("exit %d: %s", code, errOut)
	}
	if want := (seen{"PUT", "/cache/k?ttl=60", "v"}); g.last() != want {
		t.Fatalf("got %+v, want %+v", g.last(), want)
	}
	if len(g.answers) != 1 || g.answers[0].status != 204 {
		t.Fatalf("answers: %+v", g.answers)
	}
}

func TestACacheCallOutsideGraftEngineReportsAnErrorNotAHang(t *testing.T) {
	app := New()
	app.GET("/save", func(h *Handler) {
		if err := h.Cache.Put("k", []byte("v"), time.Minute); err != nil {
			h.String(500, err.Error())
			return
		}
		h.Status(204)
	})
	// The input is a finished file, as when someone pipes requests in by hand.
	var out, errOut bytes.Buffer
	app.run(nil, envOf(nil), strings.NewReader(rawReq("GET", "/save", "")), &out, &errOut)
	if !strings.Contains(out.String(), "500") {
		t.Fatalf("out: %q", out.String())
	}
}

func TestInitFunctionsRunOnlyInInitMode(t *testing.T) {
	runs := 0
	app := New()
	app.GET("/hello", func(h *Handler) { h.String(200, "hi") })
	app.Init(func(c *Cache) error { runs++; return nil })

	var out, errOut bytes.Buffer
	for i := 0; i < 3; i++ { // ordinary request runs: init must stay out of the way
		app.run([]string{"--graft-batch=1"}, envOf(nil), strings.NewReader(rawReq("GET", "/hello", "")), &out, &errOut)
	}
	if runs != 0 {
		t.Fatalf("init ran %d times during request runs", runs)
	}
	g := &graftEngine{status: 204}
	if code, errs := g.run(app, []string{"--graft-init"}, "", 0); code != 0 || runs != 1 {
		t.Fatalf("init mode: code=%d runs=%d err=%s", code, runs, errs)
	}
}

func TestInitCanUseTheCacheAndRunsBeforeCronRegistration(t *testing.T) {
	g := &graftEngine{status: 204}
	app := New()
	app.Init(func(c *Cache) error { return c.Put("seeded", []byte("yes"), time.Hour) })
	app.CronKey("job", "* * * * *", namedJob)
	if code, errOut := g.run(app, []string{"--graft-init"}, "", 0); code != 0 {
		t.Fatalf("exit %d: %s", code, errOut)
	}
	if len(g.calls) != 2 || g.calls[0] != (seen{"PUT", "/cache/seeded?ttl=3600", "yes"}) || g.calls[1].uri != "/cron" {
		t.Fatalf("calls in order: %+v", g.calls)
	}
}

func TestFailedInitStopsBeforeCronAndExits1(t *testing.T) {
	g := &graftEngine{status: 204}
	app := New()
	second := false
	app.Init(func(c *Cache) error { return fmt.Errorf("migration broke") })
	app.Init(func(c *Cache) error { second = true; return nil })
	app.CronKey("job", "* * * * *", namedJob)

	code, errOut := g.run(app, []string{"--graft-init"}, "", 0)
	if code != 1 {
		t.Fatalf("exit %d, want 1", code)
	}
	if !strings.Contains(errOut, "migration broke") {
		t.Fatalf("error not reported: %q", errOut)
	}
	if second || len(g.calls) != 0 {
		t.Fatalf("after a failure nothing else may run: second=%v calls=%+v", second, g.calls)
	}
}
