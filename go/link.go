package graft

import (
	"bufio"
	"bytes"
	"errors"
	"io"
	"net/http"
	"strconv"
	"sync"
	"time"
)

// The executable's only way to reach graft-engine is the pair of pipes it was started with:
// no network address, no token. Calls (cache, cron) leave on stdout as HTTP requests that
// carry an X-Graft-Call id; graft-engine answers on stdin with a response repeating the id.
// Because it needs no network, the executable can be started with none.

const callTimeout = 5 * time.Second

var errNotUnderGraft = errors.New("graft: not running under graft-engine (no pipe to call it on)")

// wire serializes writes to stdout: answers to requests and calls share it, and a message
// must never be split by another.
type wire struct {
	mu sync.Mutex
	w  io.Writer
}

func (w *wire) send(b []byte) error {
	w.mu.Lock()
	defer w.mu.Unlock()
	_, err := w.w.Write(b)
	return err
}

type callReply struct {
	status int
	body   []byte
}

// link matches replies read from stdin to the calls waiting for them.
type link struct {
	mu      sync.Mutex
	out     *wire
	next    uint64
	pending map[uint64]chan callReply
	ended   bool // stdin is over: no reply will ever come
}

func newLink() *link { return &link{pending: map[uint64]chan callReply{}} }

func (l *link) attach(w *wire) {
	l.mu.Lock()
	l.out = w
	l.ended = false // a new attach is a new session
	l.mu.Unlock()
}

// call sends one request to graft-engine and waits for its reply.
func (l *link) call(method, target string, body []byte) (int, []byte, error) {
	l.mu.Lock()
	if l.out == nil {
		l.mu.Unlock()
		return 0, nil, errNotUnderGraft
	}
	if l.ended {
		l.mu.Unlock()
		return 0, nil, errors.New("graft: input closed before the call could be made")
	}
	l.next++
	id := l.next
	ch := make(chan callReply, 1)
	l.pending[id] = ch
	out := l.out
	l.mu.Unlock()

	req, err := http.NewRequest(method, "http://graft"+target, bytes.NewReader(body))
	if err == nil {
		req.Header.Set("X-Graft-Call", strconv.FormatUint(id, 10))
		var buf bytes.Buffer
		if err = req.Write(&buf); err == nil {
			err = out.send(buf.Bytes())
		}
	}
	if err != nil {
		l.forget(id)
		return 0, nil, err
	}
	select {
	case r, ok := <-ch:
		if !ok {
			return 0, nil, errors.New("graft: input closed before graft-engine replied")
		}
		return r.status, r.body, nil
	case <-time.After(callTimeout):
		l.forget(id)
		return 0, nil, errors.New("graft: graft-engine did not reply in time")
	}
}

func (l *link) forget(id uint64) {
	l.mu.Lock()
	delete(l.pending, id)
	l.mu.Unlock()
}

// deliver hands a reply to whoever is waiting for it.
func (l *link) deliver(resp *http.Response) {
	body, _ := io.ReadAll(io.LimitReader(resp.Body, maxResponseBody+1))
	resp.Body.Close()
	id, err := strconv.ParseUint(resp.Header.Get("X-Graft-Call"), 10, 64)
	if err != nil {
		return
	}
	l.mu.Lock()
	ch := l.pending[id]
	delete(l.pending, id)
	l.mu.Unlock()
	if ch != nil {
		ch <- callReply{status: resp.StatusCode, body: body}
	}
}

// end wakes every waiting call: the input is over, so none of them will be answered.
func (l *link) end() {
	l.mu.Lock()
	l.ended = true
	for id, ch := range l.pending {
		close(ch)
		delete(l.pending, id)
	}
	l.mu.Unlock()
}

// readReplies reads stdin when nothing but replies are expected (the init run).
func (l *link) readReplies(br *bufio.Reader) {
	defer l.end()
	for {
		kind, err := nextKind(br)
		if err != nil || kind != kindResponse {
			return
		}
		resp, err := http.ReadResponse(br, nil)
		if err != nil {
			return
		}
		l.deliver(resp)
	}
}

type messageKind int

const (
	kindRequest messageKind = iota
	kindResponse
)

// nextKind looks at the start of the next message: a response begins "HTTP/", anything
// else is read as a request. io.EOF means the input ended cleanly between messages.
func nextKind(br *bufio.Reader) (messageKind, error) {
	head, err := br.Peek(5)
	if len(head) == 0 && err != nil {
		return kindRequest, err
	}
	if string(head) == "HTTP/" {
		return kindResponse, nil
	}
	return kindRequest, nil
}
