package graft

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"time"
)

// HandlerFunc is a controller, written the way api.Handle controllers are.
type HandlerFunc func(h *Handler)

// Handler is the request context passed to every controller. It wraps a
// standard *http.Request, so a controller cannot tell that the request arrived
// as part of a batch on stdin.
type Handler struct {
	// Cache is this process's slice of graft-engine's cache.
	Cache *Cache

	req     *http.Request
	body    []byte
	params  map[string]string
	pattern string
	query   url.Values

	status int
	header http.Header
	out    []byte
	// now is the clock handlers see (App.clock); nil means the real one.
	now func() time.Time
}

func newHandler(req *http.Request, body []byte, params map[string]string, pattern string, cache *Cache) *Handler {
	return &Handler{Cache: cache, req: req, body: body, params: params, pattern: pattern, header: http.Header{}}
}

// Now is the current time. Use it instead of time.Now() in a handler so that a test can set and advance it.
func (h *Handler) Now() time.Time {
	if h.now != nil {
		return h.now()
	}
	return time.Now()
}

func (h *Handler) Method() string       { return h.req.Method }
func (h *Handler) Path() string         { return h.req.URL.Path }
func (h *Handler) RoutePattern() string { return h.pattern }
func (h *Handler) Param(key string) string {
	return h.params[key]
}

func (h *Handler) Query(key string) string {
	if h.query == nil {
		h.query = h.req.URL.Query()
	}
	return h.query.Get(key)
}

func (h *Handler) GetHeader(key string) string { return h.req.Header.Get(key) }
func (h *Handler) SetHeader(key, value string) { h.header.Set(key, value) }

// AddHeader adds a response header without replacing one already set under the same name (several
// Set-Cookie, or Vary).
func (h *Handler) AddHeader(key, value string) { h.header.Add(key, value) }

// ClientIP is the caller's address as graft-engine saw it. graft-engine overwrites the
// header it comes from, so a client cannot choose it.
func (h *Handler) ClientIP() string { return h.req.Header.Get("X-Graft-Client-IP") }

// RawBody is the request body as sent.
func (h *Handler) RawBody() []byte { return h.body }

// Bind decodes the JSON body into obj.
func (h *Handler) Bind(obj any) error { return json.Unmarshal(h.body, obj) }

// Request is the underlying request. Its Body is already drained; use RawBody.
func (h *Handler) Request() *http.Request { return h.req }

// JSON responds with data encoded as JSON.
func (h *Handler) JSON(code int, data any) {
	b, err := json.Marshal(data)
	if err != nil {
		h.status = 500
		h.header.Set("Content-Type", "application/json")
		h.out = []byte(`{"error":"failed to serialize response"}`)
		return
	}
	h.status = code
	h.header.Set("Content-Type", "application/json")
	h.out = b
}

// String responds with plain text.
func (h *Handler) String(code int, s string) {
	h.status = code
	h.header.Set("Content-Type", "text/plain; charset=utf-8")
	h.out = []byte(s)
}

// Answered reports whether the response is set (a status chosen with JSON, String, Status...): a
// middleware that answers ends its route's chain.
func (h *Handler) Answered() bool { return h.status != 0 }

// Status responds with a status code and no body.
func (h *Handler) Status(code int) {
	h.status = code
	h.out = nil
}

// Error builds the standard error body: {"error": msg}.
func (h *Handler) Error(msg string) map[string]string { return map[string]string{"error": msg} }

func (h *Handler) result() *result {
	status := h.status
	if status == 0 {
		status = 200
	}
	return &result{status: status, header: h.header, body: h.out}
}

// Service calls another executable over graft-engine's pipes (no network is involved) and
// returns its status and body. It works only if graft-engine's config puts both executables in
// a common `network` group; otherwise the status is 403. path may carry a query string.
// Ordinary headers are not forwarded: put what the callee needs in the body or the path.
func (h *Handler) Service(name, method, path string, body []byte) (int, []byte, error) {
	return callService(h.Cache, name, method, path, body)
}

// Service is Handler.Service for code that is not inside a request: a background job, or a client that
// only has a context. It uses the same pipe, so calls from several goroutines are matched to their replies by id.
func (a *App) Service(name, method, path string, body []byte) (int, []byte, error) {
	return callService(a.cache, name, method, path, body)
}

// serviceNameOK: a service of your own is a plain name; one of another account is `account@service`.
func serviceNameOK(name string) bool {
	if i := strings.IndexByte(name, '@'); i >= 0 {
		account := name[:i]
		if account == "" || len(account) > 63 || strings.Trim(account, "abcdefghijklmnopqrstuvwxyz0123456789-") != "" {
			return false
		}
		name = name[i+1:]
	}
	return name != "" && strings.Trim(name, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_") == ""
}

func callService(c *Cache, name, method, path string, body []byte) (int, []byte, error) {
	if !serviceNameOK(name) {
		return 0, nil, fmt.Errorf("graft: bad service name %q (letters, digits, - and _; account@service for another account's)", name)
	}
	if !strings.HasPrefix(path, "/") {
		path = "/" + path
	}
	return c.t.call(strings.ToUpper(method), "/service/"+name+path, body)
}
