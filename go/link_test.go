package graft

import (
	"bufio"
	"bytes"
	"io"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"
)

// A fake graft-engine on the other end of the pipes: it reads each call the executable
// writes and answers with the status and body it is told to.
type fakeOS struct {
	mu    sync.Mutex
	calls []*http.Request
	bodys []string
}

func (f *fakeOS) last() (*http.Request, string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if len(f.calls) == 0 {
		return nil, ""
	}
	return f.calls[len(f.calls)-1], f.bodys[len(f.bodys)-1]
}

// attachFake connects a link to a goroutine that answers its calls.
func attachFake(t *testing.T, status int, reply string) (*link, *fakeOS) {
	t.Helper()
	toOS, fromExe := io.Pipe() // what the executable writes (calls)
	toExe, fromOS := io.Pipe() // what graft-engine writes (replies)
	l := newLink()
	l.attach(&wire{w: fromExe})
	fake := &fakeOS{}
	go func() { // graft-engine
		br := bufio.NewReader(toOS)
		for {
			req, err := http.ReadRequest(br)
			if err != nil {
				return
			}
			b, _ := io.ReadAll(req.Body)
			fake.mu.Lock()
			fake.calls = append(fake.calls, req)
			fake.bodys = append(fake.bodys, string(b))
			fake.mu.Unlock()
			resp := &http.Response{StatusCode: status, ProtoMajor: 1, ProtoMinor: 1, Header: http.Header{"X-Graft-Call": {req.Header.Get("X-Graft-Call")}},
				Body: io.NopCloser(strings.NewReader(reply)), ContentLength: int64(len(reply))}
			var buf bytes.Buffer
			resp.Write(&buf)
			fromOS.Write(buf.Bytes())
		}
	}()
	go l.readReplies(bufio.NewReader(toExe)) // the executable's stdin reader
	t.Cleanup(func() { fromExe.Close(); fromOS.Close() })
	return l, fake
}

func TestACallLeavesOnTheWireAndItsReplyComesBack(t *testing.T) {
	l, fake := attachFake(t, 200, "stored")
	status, body, err := l.call("GET", "/cache/k", nil)
	if err != nil || status != 200 || string(body) != "stored" {
		t.Fatalf("got %d %q %v", status, body, err)
	}
	req, _ := fake.last()
	if req.Method != "GET" || req.RequestURI != "/cache/k" || req.Header.Get("X-Graft-Call") == "" {
		t.Fatalf("got %s %s id=%q", req.Method, req.RequestURI, req.Header.Get("X-Graft-Call"))
	}
}

func TestConcurrentCallsGetTheirOwnReplies(t *testing.T) {
	l, _ := attachFake(t, 200, "x")
	var wg sync.WaitGroup
	for i := 0; i < 50; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if s, _, err := l.call("GET", "/cache/k", nil); err != nil || s != 200 {
				t.Errorf("got %d %v", s, err)
			}
		}()
	}
	wg.Wait()
}

func TestACallWithNoGraftEngineOnTheOtherEndFailsInsteadOfHanging(t *testing.T) {
	l := newLink() // never attached: not running under graft-engine
	if _, _, err := l.call("GET", "/cache/k", nil); err == nil {
		t.Fatal("want an error")
	}
}

func TestACallFailsWhenTheInputEndsBeforeItsReply(t *testing.T) {
	toOS, fromExe := io.Pipe()
	toExe, fromOS := io.Pipe()
	go io.Copy(io.Discard, toOS) // graft-engine reads the call and never answers
	l := newLink()
	l.attach(&wire{w: fromExe})
	go l.readReplies(bufio.NewReader(toExe))
	go func() { time.Sleep(50 * time.Millisecond); fromOS.Close() }()
	if _, _, err := l.call("GET", "/cache/k", nil); err == nil {
		t.Fatal("want an error when stdin ends")
	}
}
