package graft

import (
	"bufio"
	"io"
	"net/http"
	"testing"
	"time"
)

// In serve mode graft-engine tags each request with X-Graft-Req and matches answers by that id,
// so an answer is written the moment it is ready instead of waiting behind slower neighbours.
func TestAnswersToTaggedRequestsComeBackAsSoonAsTheyAreReadyWithTheirId(t *testing.T) {
	app := New()
	app.GET("/slow", func(h *Handler) { time.Sleep(300 * time.Millisecond); h.String(200, "slow") })
	app.GET("/fast", func(h *Handler) { h.String(200, "fast") })
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	done := make(chan error, 1)
	go func() { done <- app.Serve(inR, outW); outW.Close() }()
	go func() {
		io.WriteString(inW, rawReq("GET", "/slow", "", "X-Graft-Req: 7")+rawReq("GET", "/fast", "", "X-Graft-Req: 8"))
	}()
	br := bufio.NewReader(outR)
	first, err := http.ReadResponse(br, nil)
	if err != nil {
		t.Fatal(err)
	}
	io.Copy(io.Discard, first.Body)
	if got := first.Header.Get("X-Graft-Req"); got != "8" {
		t.Fatalf("the fast answer should come first with its own id, got id %q", got)
	}
	second, err := http.ReadResponse(br, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := second.Header.Get("X-Graft-Req"); got != "7" {
		t.Fatalf("second answer id = %q, want 7", got)
	}
	inW.Close() // end of input: a serving process ends
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Serve must return at end of input")
	}
}

func TestUntaggedRequestsStillAnswerInOrder(t *testing.T) {
	app := New()
	app.GET("/slow", func(h *Handler) { time.Sleep(100 * time.Millisecond); h.String(200, "slow") })
	app.GET("/fast", func(h *Handler) { h.String(200, "fast") })
	got, _ := serve(t, app, rawReq("GET", "/slow", "")+rawReq("GET", "/fast", ""))
	expect(t, got[0], 200, "slow")
	expect(t, got[1], 200, "fast")
}
