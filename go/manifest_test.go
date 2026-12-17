package graft

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

func noop(h *Handler) { h.Status(204) }

func routesOf(a *App) []string {
	var out []string
	for _, r := range a.Manifest().Routes {
		out = append(out, r.Method+" "+r.Path)
	}
	return out
}

func TestManifestReportsPatternsAsTheEngineMatchesThem(t *testing.T) {
	a := New()
	a.GET("/", noop)
	a.GET("/health", noop)
	a.GET("/users/:id", noop)
	a.POST("/users/:id/posts", noop)
	a.GET("/users/:id/posts", noop)
	a.GET("/users/:id") // registered again, with no function: listed once
	a.GET("/files/*path", noop)
	a.DELETE("/a/:x/b/:y", noop)
	got := strings.Join(routesOf(a), ", ")
	want := "GET /, GET /health, GET /users/:id, POST /users/:id/posts, GET /users/:id/posts, GET /files/*, DELETE /a/:x/b/:y"
	if got != want {
		t.Fatalf("routes\n got: %s\nwant: %s", got, want)
	}
}

func TestManifestListsWebSocketPathsAsWSAndNotTheirInternalRoutes(t *testing.T) {
	a := New()
	a.GET("/ping", noop)
	a.WebSocket("/chat", WebSocket{Connect: func(h *Handler) ([]string, error) { return nil, nil }})
	got := strings.Join(routesOf(a), ", ")
	if got != "GET /ping, WS /chat" {
		t.Fatalf("got %q", got)
	}
}

func TestManifestCarriesTheCorsPolicyWithPathsInEnginePatterns(t *testing.T) {
	a := New()
	a.GET("/api/:id", noop)
	a.Cors(Cors{Origins: []string{"https://app.example.com", "https://*.example.com"}, Methods: []string{"GET", "POST"}, Headers: []string{"content-type"}, Credentials: true, MaxAge: 600})
	a.CorsPath("/public/*rest", Cors{Origins: []string{"*"}, Methods: []string{"GET"}})
	m := a.Manifest()
	if m.Cors == nil || m.Cors.Default == nil || len(m.Cors.Paths) != 1 {
		t.Fatalf("cors = %+v", m.Cors)
	}
	if p := m.Cors.Paths[0]; p.Path != "/public/*" || p.Origins[0] != "*" {
		t.Fatalf("path rule = %+v", p)
	}
	b, _ := json.Marshal(m)
	for _, want := range []string{`"graft_manifest":1`, `"sdk":"go"`, `"credentials":true`, `"max_age":600`, `"path":"/public/*"`} {
		if !strings.Contains(string(b), want) {
			t.Errorf("json lacks %s: %s", want, b)
		}
	}
}

func TestManifestWithoutCorsHasNoCorsKey(t *testing.T) {
	a := New()
	a.GET("/x", noop)
	b, _ := json.Marshal(a.Manifest())
	if strings.Contains(string(b), "cors") {
		t.Fatalf("unexpected cors in %s", b)
	}
}

func TestCorsRegisteredTwiceIsAProgrammingError(t *testing.T) {
	mustPanic := func(name string, f func()) {
		t.Helper()
		defer func() {
			if recover() == nil {
				t.Errorf("%s: expected a panic", name)
			}
		}()
		f()
	}
	a := New()
	a.Cors(Cors{Origins: []string{"*"}})
	mustPanic("default twice", func() { a.Cors(Cors{Origins: []string{"*"}}) })
	a.CorsPath("/a/:x", Cors{Origins: []string{"*"}})
	mustPanic("same engine path twice", func() { a.CorsPath("/a/:y", Cors{Origins: []string{"*"}}) })
}

func TestRunWithGraftManifestPrintsTheReportAndDoesNotServe(t *testing.T) {
	a := New()
	a.GET("/users/:id", noop)
	a.Cors(Cors{Origins: []string{"https://app.example.com"}})
	var out, errOut bytes.Buffer
	code := a.run([]string{"--graft-manifest"}, func(string) string { return "" }, strings.NewReader("GET / HTTP/1.1\r\nHost: x\r\n\r\n"), &out, &errOut)
	if code != 0 {
		t.Fatalf("exit %d, stderr %s", code, errOut.String())
	}
	var m Manifest
	if err := json.Unmarshal(out.Bytes(), &m); err != nil {
		t.Fatalf("stdout is not one JSON document: %v\n%s", err, out.String())
	}
	if m.GraftManifest != 1 || m.SDK != "go" || len(m.Routes) != 1 || m.Routes[0].Path != "/users/:id" || m.Cors.Default.Origins[0] != "https://app.example.com" {
		t.Fatalf("manifest = %+v", m)
	}
	if strings.Contains(out.String(), "HTTP/1.1") {
		t.Fatalf("the request on stdin was served: %s", out.String())
	}
}

func TestManifestCarriesDeclaredEgressHosts(t *testing.T) {
	a := New()
	a.Egress("api.example.com", "cdn.example.com", "api.example.com")
	m := a.Manifest()
	if len(m.Egress) != 2 || m.Egress[0] != "api.example.com" || m.Egress[1] != "cdn.example.com" {
		t.Fatalf("egress = %v", m.Egress)
	}
	b, _ := json.Marshal(m)
	if !strings.Contains(string(b), `"egress":["api.example.com","cdn.example.com"]`) {
		t.Fatalf("manifest json = %s", b)
	}
}

// A catch-all at the root is the engine's "/*", which matches every path ("//*" would match none);
// a parameter at the root is one segment.
func TestManifestRootCatchAllIsTheEnginesSlashStar(t *testing.T) {
	a := New()
	a.GET("/*path", noop)
	a.Handle("OPTIONS", "/*path", noop)
	a.PUT("/:slug", noop)
	got := strings.Join(routesOf(a), ", ")
	want := "GET /*, OPTIONS /*, PUT /:slug"
	if got != want {
		t.Fatalf("routes\n got: %s\nwant: %s", got, want)
	}
}
