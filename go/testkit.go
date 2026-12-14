package graft

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"
)

// The test client lets you test an app without graft-engine: call its handlers, set the time they see, seed and
// inspect the cache, run its Init steps and cron jobs, and answer its calls to other services.
//
//	app := newApp()                     // your routes
//	c := app.Test()
//	c.SetNow(time.Date(2030, 1, 1, 9, 0, 0, 0, time.UTC))
//	c.StubService("billing", "GET", "/sum?user=7", 200, []byte("99"))
//	r := c.Do("GET", "/users/7")
//	// r.Status, r.Header, r.Text(), r.JSON(&v)
//
// It uses the same router and handlers as a real run; only what is outside the process is replaced: the cache is in
// memory (its time to live follows the injected clock), and other services answer what you stub.
// CORS is not decided here: graft-engine does that before the app is called. `app.Manifest().Cors` is what you
// declared, and `mcloud test` checks it against sample origins with the engine's own rules.

// TestClient is returned by App.Test. A second call to Test starts over with a fresh cache and clock.
type TestClient struct {
	app *App
	mem *memTransport
}

// Test turns the app into a testable one: its cache and its clock become the test's.
func (a *App) Test() *TestClient {
	mem := &memTransport{data: map[string]memEntry{}, stubs: map[string]stubbed{}, now: time.Now()}
	a.cache = newCache(mem)
	a.clock = func() time.Time { mem.mu.Lock(); defer mem.mu.Unlock(); return mem.now }
	return &TestClient{app: a, mem: mem}
}

// SetNow sets the time handlers, jobs and cache expiry see.
func (c *TestClient) SetNow(t time.Time) { c.mem.mu.Lock(); c.mem.now = t; c.mem.mu.Unlock() }

// Advance moves the clock forward.
func (c *TestClient) Advance(d time.Duration) {
	c.mem.mu.Lock()
	c.mem.now = c.mem.now.Add(d)
	c.mem.mu.Unlock()
}

func (c *TestClient) Now() time.Time { return c.app.now() }

// Cache is the app's cache, in memory: seed it before a call and inspect it after.
func (c *TestClient) Cache() *Cache { return c.app.cache }

// Manifest is what `--graft-manifest` would print.
func (c *TestClient) Manifest() Manifest { return c.app.Manifest() }

// TestOption changes the request Do sends.
type TestOption func(r *http.Request, body *[]byte)

func WithHeader(key, value string) TestOption {
	return func(r *http.Request, _ *[]byte) { r.Header.Add(key, value) }
}

func WithBody(b []byte) TestOption { return func(_ *http.Request, body *[]byte) { *body = b } }

// WithJSON sends v as a JSON body.
func WithJSON(v any) TestOption {
	return func(r *http.Request, body *[]byte) {
		b, err := json.Marshal(v)
		if err != nil {
			panic("graft: WithJSON: " + err.Error())
		}
		*body = b
		r.Header.Set("Content-Type", "application/json")
	}
}

// TestResponse is what a handler answered.
type TestResponse struct {
	Status int
	Header http.Header
	Body   []byte
}

func (r *TestResponse) Text() string { return string(r.Body) }

func (r *TestResponse) JSON(v any) error { return json.Unmarshal(r.Body, v) }

func newTestRequest(method, target string, opts []TestOption) (*http.Request, []byte) {
	u, err := url.ParseRequestURI(target)
	if err != nil {
		panic(fmt.Sprintf("graft: Do: bad path %q: %v", target, err))
	}
	req := &http.Request{Method: strings.ToUpper(method), URL: u, RequestURI: target, Header: http.Header{}, Host: "graft", Proto: "HTTP/1.1", ProtoMajor: 1, ProtoMinor: 1}
	var body []byte
	for _, o := range opts {
		o(req, &body)
	}
	req.Header.Set("Content-Length", strconv.Itoa(len(body)))
	req.ContentLength = int64(len(body))
	return req, body
}

// Do runs one request through the app's router and handler.
func (c *TestClient) Do(method, target string, opts ...TestOption) *TestResponse {
	req, body := newTestRequest(method, target, opts)
	return c.run(req, body)
}

func (c *TestClient) run(req *http.Request, body []byte) *TestResponse {
	r := c.app.dispatch(req, body)
	h := r.header
	if h == nil {
		h = http.Header{}
	}
	return &TestResponse{Status: r.status, Header: h, Body: r.body}
}

// RunInit runs the Init steps in order, as the deployment does once; the first error stops it.
func (c *TestClient) RunInit() error {
	for i, fn := range c.app.inits {
		if err := fn(c.app.cache); err != nil {
			return fmt.Errorf("graft: init step %d failed: %w", i+1, err)
		}
	}
	return nil
}

// RunCron fires the cron job registered under key, the way the engine's scheduler does. An unknown key is a 404.
func (c *TestClient) RunCron(key string) *TestResponse {
	req, body := newTestRequest("POST", "/__cron/"+key, []TestOption{WithHeader("X-Graft-Cron", key)})
	return c.run(req, body)
}

// StubService makes h.Service(name, method, path, ...) answer status and body. path includes the query string.
func (c *TestClient) StubService(name, method, path string, status int, body []byte) {
	c.mem.mu.Lock()
	defer c.mem.mu.Unlock()
	c.mem.stubs[strings.ToUpper(method)+" "+name+path] = stubbed{status: status, body: body}
}

// ServiceCall is one call the app made to another service.
type ServiceCall struct {
	Name, Method, Path string
	Body               []byte
}

// ServiceCalls lists the calls made so far, in order, stubbed or not.
func (c *TestClient) ServiceCalls() []ServiceCall {
	c.mem.mu.Lock()
	defer c.mem.mu.Unlock()
	return append([]ServiceCall(nil), c.mem.calls...)
}

type memEntry struct {
	value   []byte
	expires time.Time // zero: never
}

type stubbed struct {
	status int
	body   []byte
}

// memTransport stands in for graft-engine's pipe: an in-memory cache and canned service replies.
type memTransport struct {
	mu    sync.Mutex
	now   time.Time
	data  map[string]memEntry
	stubs map[string]stubbed
	calls []ServiceCall
}

func (m *memTransport) call(method, target string, body []byte) (int, []byte, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	switch {
	case strings.HasPrefix(target, "/cache/"):
		raw, query, _ := strings.Cut(strings.TrimPrefix(target, "/cache/"), "?")
		key, err := url.PathUnescape(raw)
		if err != nil {
			return 400, []byte("bad key"), nil
		}
		switch method {
		case "PUT":
			e := memEntry{value: append([]byte(nil), body...)}
			if secs, err := strconv.Atoi(strings.TrimPrefix(query, "ttl=")); err == nil && strings.HasPrefix(query, "ttl=") && secs > 0 {
				e.expires = m.now.Add(time.Duration(secs) * time.Second)
			}
			m.data[key] = e
			return 204, nil, nil
		case "GET":
			e, ok := m.data[key]
			if ok && !e.expires.IsZero() && !m.now.Before(e.expires) {
				delete(m.data, key)
				ok = false
			}
			if !ok {
				return 404, nil, nil
			}
			return 200, e.value, nil
		case "DELETE":
			delete(m.data, key)
			return 204, nil, nil
		}
		return 405, nil, nil
	case strings.HasPrefix(target, "/service/"):
		rest := strings.TrimPrefix(target, "/service/")
		name, path, _ := strings.Cut(rest, "/")
		path = "/" + path
		m.calls = append(m.calls, ServiceCall{Name: name, Method: method, Path: path, Body: bytes.Clone(body)})
		if s, ok := m.stubs[method+" "+name+path]; ok {
			return s.status, s.body, nil
		}
		return 0, nil, fmt.Errorf("graft test: no stub for the service call %s %s%s (use StubService)", method, name, path)
	}
	return 404, nil, nil
}
