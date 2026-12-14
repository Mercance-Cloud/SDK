package graft

import (
	"sort"
	"strconv"
	"strings"
	"sync"
	"testing"
)

func TestPublishLeavesAsAPublishCallAndReturnsHowManyHeardIt(t *testing.T) {
	f := &fakeTransport{status: 200, reply: "3"}
	n, err := handlerWith(f).Publish("room", []byte("news"))
	if err != nil || n != 3 {
		t.Fatalf("got %d %v", n, err)
	}
	if want := (seen{"POST", "/ws/publish/room", "news"}); f.last != want {
		t.Fatalf("got %+v, want %+v", f.last, want)
	}
}

func TestChannelNamesAreEscapedAndBinaryIsMarked(t *testing.T) {
	f := &fakeTransport{status: 200, reply: "0"}
	handlerWith(f).Publish("a b/c", []byte("x"))
	if f.last.uri != "/ws/publish/a%20b%2Fc" {
		t.Fatalf("got %q", f.last.uri)
	}
	handlerWith(f).PublishBinary("room", []byte{0xff})
	if f.last.uri != "/ws/publish/room?type=binary" {
		t.Fatalf("got %q", f.last.uri)
	}
}

func TestConnectionCallsUseTheConnectionId(t *testing.T) {
	f := &fakeTransport{status: 204}
	h := handlerWith(f)
	if err := h.WSSubscribe(7, "room"); err != nil || f.last != (seen{"PUT", "/ws/subscribe/7/room", ""}) {
		t.Fatalf("%v %+v", err, f.last)
	}
	if err := h.WSUnsubscribe(7, "room"); err != nil || f.last != (seen{"DELETE", "/ws/subscribe/7/room", ""}) {
		t.Fatalf("%v %+v", err, f.last)
	}
	if err := h.WSSend(7, []byte("psst")); err != nil || f.last != (seen{"POST", "/ws/send/7", "psst"}) {
		t.Fatalf("%v %+v", err, f.last)
	}
	if err := h.WSClose(7, 4001, "bye now"); err != nil || f.last != (seen{"DELETE", "/ws/conn/7?code=4001&reason=bye%20now", ""}) {
		t.Fatalf("%v %+v", err, f.last)
	}
}

func TestAnErrorStatusFromGraftEngineIsAnError(t *testing.T) {
	f := &fakeTransport{status: 404, reply: "no such connection"}
	if err := handlerWith(f).WSSend(9, []byte("x")); err == nil || !strings.Contains(err.Error(), "no such connection") {
		t.Fatalf("got %v", err)
	}
	if _, err := handlerWith(f).Publish("", []byte("x")); err == nil {
		t.Fatal("an empty channel name must be refused before anything is sent")
	}
}

func TestOutsideGraftEngineWebSocketCallsError(t *testing.T) {
	h := &Handler{Cache: newCache(newLink())}
	if _, err := h.Publish("room", nil); err == nil {
		t.Fatal("want an error")
	}
}

// eventLog collects what handlers saw. Handlers run concurrently, so it is locked and read sorted.
type eventLog struct {
	mu    sync.Mutex
	items []string
}

func (l *eventLog) add(s string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.items = append(l.items, s)
}

func (l *eventLog) joined() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	sort.Strings(l.items)
	return strings.Join(l.items, ",")
}

func chatApp(log *eventLog) *App {
	app := New()
	app.WebSocket("/chat", WebSocket{
		Connect: func(h *Handler) ([]string, error) {
			if h.Query("deny") != "" {
				return nil, errDenied
			}
			return []string{"room", "lobby"}, nil
		},
		Message: func(h *Handler) {
			log.add("msg:" + strconv.FormatUint(h.WSConn(), 10) + ":" + string(h.RawBody()))
			h.String(200, "echo:"+string(h.RawBody()))
		},
		Close: func(h *Handler) { log.add("close:" + strconv.FormatUint(h.WSConn(), 10)) },
	})
	return app
}

type deniedError struct{}

func (deniedError) Error() string { return "not allowed" }

var errDenied = deniedError{}

func TestTheWebSocketHelperRoutesTheThreeEvents(t *testing.T) {
	var log eventLog
	got, _ := serve(t, chatApp(&log),
		rawReq("GET", "/chat", "", "X-Graft-WS: connect")+
			rawReq("GET", "/chat?deny=1", "", "X-Graft-WS: connect")+
			rawReq("POST", "/chat", "hello", "X-Graft-WS: message", "X-Graft-WS-Conn: 5", "X-Graft-WS-Type: text")+
			rawReq("DELETE", "/chat", "", "X-Graft-WS: close", "X-Graft-WS-Conn: 5")+
			rawReq("GET", "/chat", ""))
	if got[0].status != 200 || got[0].header.Get("X-Graft-WS-Subscribe") != "room,lobby" {
		t.Fatalf("connect: %d %v", got[0].status, got[0].header)
	}
	expect(t, got[1], 403, "not allowed")
	expect(t, got[2], 200, "echo:hello")
	if got[3].status != 204 {
		t.Fatalf("close: %d", got[3].status)
	}
	expect(t, got[4], 400, "this path is for websocket clients")
	if log.joined() != "close:5,msg:5:hello" {
		t.Fatalf("got %v", log.joined())
	}
}

func TestAnEventThatDoesNotMatchTheMethodIsRefused(t *testing.T) {
	var log eventLog
	got, _ := serve(t, chatApp(&log), rawReq("POST", "/chat", "x", "X-Graft-WS: connect"))
	expect(t, got[0], 400, "this path is for websocket clients")
	if log.joined() != "" {
		t.Fatalf("handler ran: %v", log.joined())
	}
}

// A background job (no request) broadcasts through the App, over the same pipe.
func TestTheAppCanPublishAndSendOutsideAnyRequest(t *testing.T) {
	f := &fakeTransport{status: 200, reply: "2"}
	app := New()
	app.cache = newCache(f)
	n, err := app.Publish("store:1:admins", []byte("new order"))
	if err != nil || n != 2 {
		t.Fatalf("got %d %v", n, err)
	}
	if want := (seen{"POST", "/ws/publish/store:1:admins", "new order"}); f.last != want {
		t.Fatalf("got %+v, want %+v", f.last, want)
	}
	if _, err := app.PublishBinary("room", []byte{1}); err != nil || f.last.uri != "/ws/publish/room?type=binary" {
		t.Fatalf("%v %+v", err, f.last)
	}
	if err := app.WSSend(5, []byte("hi")); err != nil || f.last != (seen{"POST", "/ws/send/5", "hi"}) {
		t.Fatalf("%v %+v", err, f.last)
	}
	if _, err := New().Publish("room", nil); err == nil {
		t.Fatal("outside graft-engine it must say so")
	}
}
