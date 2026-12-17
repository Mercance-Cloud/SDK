// Package graft lets a short-lived executable serve the batch of HTTP requests
// graft-engine hands it: requests arrive pipelined on stdin, handlers are written
// like any web controller, and responses leave on stdout in the same order.
package graft

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"net/http"
	"os"
	"runtime/debug"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// App holds the routes of one executable.
type App struct {
	router *router
	cache  *Cache
	link   *link
	// expected is how many requests this run was handed (--graft-batch=n), or 0 when unknown.
	// Once that many have been answered Serve returns without waiting for the input to end.
	expected  int
	bootSent  int32
	cronJobs  []*cronJob
	cronByKey map[string]*cronJob
	inits     []func(cache *Cache) error
	// bootMicros is how long it took from graft-engine asking for this process to the
	// start of Run (-1 when graft-engine did not say when it asked).
	// routeDecls is what the manifest reports: the routes in the form graft-engine can serve.
	routeDecls []ManifestRoute
	declared   map[string]bool
	cors       *Cors
	corsPaths  []CorsPathRule
	// egressHosts is what the manifest reports as declared external DNS names this program contacts.
	egressHosts []string
	// clock is the time handlers see (Handler.Now); tests replace it.
	clock      func() time.Time
	bootMicros int64
}

func New() *App {
	l := newLink()
	return &App{router: newRouter(), cache: newCache(l), link: l, cronByKey: map[string]*cronJob{}, bootMicros: -1}
}

// Handle registers a route for method and pattern ("/users/:id", "/files/*path").
//
// With no function the route is only registered: graft learns it (the manifest reports it, so
// graft-engine passes it to this program and answers 404 for what is not registered), and the
// program's own router serves it. When this SDK serves the request itself it answers 404.
//
// With functions they run in order, middlewares first and the handler last; the chain stops at
// the first one that answers (sets a status with JSON, String, Status...), as a middleware that
// refuses the request does.
func (a *App) Handle(method, pattern string, fns ...HandlerFunc) {
	method = strings.ToUpper(method)
	if len(fns) > 0 {
		a.router.add(method, pattern, chain(fns))
	}
	a.declare(method, routePattern(pattern))
}

// chain runs fns in order until one of them answers.
func chain(fns []HandlerFunc) HandlerFunc {
	if len(fns) == 1 {
		return fns[0]
	}
	list := append([]HandlerFunc(nil), fns...)
	return func(h *Handler) {
		for _, fn := range list {
			fn(h)
			if h.Answered() {
				return
			}
		}
	}
}

func (a *App) now() time.Time {
	if a.clock != nil {
		return a.clock()
	}
	return time.Now()
}

func (a *App) GET(pattern string, fns ...HandlerFunc)     { a.Handle("GET", pattern, fns...) }
func (a *App) HEAD(pattern string, fns ...HandlerFunc)    { a.Handle("HEAD", pattern, fns...) }
func (a *App) POST(pattern string, fns ...HandlerFunc)    { a.Handle("POST", pattern, fns...) }
func (a *App) PUT(pattern string, fns ...HandlerFunc)     { a.Handle("PUT", pattern, fns...) }
func (a *App) DELETE(pattern string, fns ...HandlerFunc)  { a.Handle("DELETE", pattern, fns...) }
func (a *App) PATCH(pattern string, fns ...HandlerFunc)   { a.Handle("PATCH", pattern, fns...) }
func (a *App) OPTIONS(pattern string, fns ...HandlerFunc) { a.Handle("OPTIONS", pattern, fns...) }

type result struct {
	status int
	header http.Header
	body   []byte
}

func textResult(status int, msg string) *result {
	return &result{status: status, header: http.Header{"Content-Type": {"text/plain; charset=utf-8"}}, body: []byte(msg)}
}

// slot is one request in flight: done closes when its answer is ready.
type slot struct {
	done chan struct{}
	r    *result
}

// Serve keeps listening on in: each request is handed to its own goroutine the
// moment it has been read (the input does not have to end first), and the
// responses are written to out in request order, each as soon as it and every
// answer before it is ready. If a request cannot be read, the ones already read
// are still answered and the error is returned.
func (a *App) Serve(in io.Reader, out io.Writer) error {
	br := bufio.NewReader(in)
	w := &wire{w: out}
	a.link.attach(w)
	slots := make(chan *slot, 1024)
	// Requests graft-engine tagged with an id are answered the moment they are ready (it matches
	// answers by id); untagged ones keep to request order.
	var tagged sync.WaitGroup
	var sendErr error
	var sendMu sync.Mutex
	var readErr error // written by the reader before it closes slots, read after the range ends
	go func() {
		defer close(slots)
		defer a.link.end()
		for {
			// The input carries requests, and after them the replies to this executable's own calls.
			kind, err := nextKind(br)
			if err == io.EOF {
				return
			}
			if err != nil {
				readErr = err
				return
			}
			if kind == kindResponse {
				resp, err := http.ReadResponse(br, nil)
				if err != nil {
					readErr = err
					return
				}
				a.link.deliver(resp)
				continue
			}
			req, err := http.ReadRequest(br)
			if err != nil {
				readErr = err
				return
			}
			// The body must be consumed before the next request can be read.
			body, err := io.ReadAll(req.Body)
			req.Body.Close()
			if err != nil {
				readErr = err
				return
			}
			if id := req.Header.Get("X-Graft-Req"); id != "" {
				tagged.Add(1)
				go func() {
					defer tagged.Done()
					r := a.handle(req, body)
					r.header.Set("X-Graft-Req", id)
					var buf bytes.Buffer
					err := writeResult(&buf, r)
					if err == nil {
						err = w.send(buf.Bytes())
					}
					if err != nil {
						sendMu.Lock()
						if sendErr == nil {
							sendErr = err
						}
						sendMu.Unlock()
					}
				}()
				continue
			}
			s := &slot{done: make(chan struct{})}
			slots <- s
			go func() {
				defer close(s.done)
				s.r = a.handle(req, body)
			}()
		}
	}()

	written := 0
	for s := range slots {
		<-s.done
		var buf bytes.Buffer
		err := writeResult(&buf, s.r)
		if err == nil {
			err = w.send(buf.Bytes())
		}
		if err != nil {
			go func() { // let the reader finish instead of blocking on a full channel
				for range slots {
				}
			}()
			return err
		}
		written++
		if a.expected > 0 && written >= a.expected {
			return nil // everything this run was handed is answered; do not wait for the input to end
		}
	}
	tagged.Wait() // the answers still being written
	sendMu.Lock()
	defer sendMu.Unlock()
	if sendErr != nil {
		return sendErr
	}
	return readErr
}

// handle runs one request and attaches the timings graft-engine turns into Server-Timing.
func (a *App) handle(req *http.Request, body []byte) *result {
	started := time.Now()
	r := a.dispatch(req, body)
	if r.header == nil {
		r.header = http.Header{}
	}
	r.header.Set("X-Graft-Handler-Us", strconv.FormatInt(time.Since(started).Microseconds(), 10))
	if a.bootMicros >= 0 && atomic.CompareAndSwapInt32(&a.bootSent, 0, 1) { // a process starts once: only its first answer says how long it took
		r.header.Set("X-Graft-Boot-Us", strconv.FormatInt(a.bootMicros, 10))
	}
	return r
}

func (a *App) dispatch(req *http.Request, body []byte) (res *result) {
	defer func() {
		if rec := recover(); rec != nil {
			fmt.Fprintf(os.Stderr, "graft: panic serving %s %s: %v\n%s", req.Method, req.URL.Path, rec, debug.Stack())
			res = textResult(500, "internal error")
		}
	}()
	// A cron fire is recognised by the header graft-engine adds (it strips the header
	// from outside requests); the path alone is never enough.
	if key := req.Header.Get("X-Graft-Cron"); key != "" {
		job := a.cronByKey[key]
		if job == nil || req.URL.Path != "/__cron/"+key {
			return textResult(404, "not found")
		}
		h := newHandler(req, body, nil, "/__cron/"+key, a.cache)
		h.now = a.now
		job.fn(h)
		return h.result()
	}
	fn, params, pattern, status := a.router.lookup(req.Method, req.URL.EscapedPath())
	switch status {
	case 404:
		return textResult(404, "not found")
	case 405:
		return textResult(405, "method not allowed")
	}
	h := newHandler(req, body, params, pattern, a.cache)
	h.now = a.now
	fn(h)
	return h.result()
}

// What graft-engine's parser will accept from an executable (see http-parser's
// MAX_BODY_BYTES and MAX_HEADER_BYTES). A bigger response would make it stop
// reading, failing every answer after it, so it is replaced by a 500 here.
const (
	maxResponseBody    = 10 << 20
	maxResponseHeaders = 16 << 10
)

func render(r *result) ([]byte, error) {
	header := r.header
	if header == nil {
		header = http.Header{}
	}
	body := r.body
	if r.status < 200 || r.status == 204 || r.status == 304 {
		body = nil // these statuses have no body on the wire; bytes sent anyway would be read as the next answer
	}
	resp := &http.Response{
		StatusCode:    r.status,
		ProtoMajor:    1,
		ProtoMinor:    1,
		Header:        header,
		Body:          io.NopCloser(bytes.NewReader(body)),
		ContentLength: int64(len(body)),
	}
	var buf bytes.Buffer
	err := resp.Write(&buf)
	return buf.Bytes(), err
}

func writeResult(w io.Writer, r *result) error {
	b, err := render(r)
	if err == nil && (len(r.body) > maxResponseBody || bytes.Index(b, []byte("\r\n\r\n")) > maxResponseHeaders) {
		err = fmt.Errorf("response too large")
	}
	if err != nil {
		fmt.Fprintf(os.Stderr, "graft: %v; answering 500 instead\n", err)
		b, err = render(textResult(500, "response too large"))
		if err != nil {
			return err
		}
	}
	_, err = w.Write(b)
	return err
}
