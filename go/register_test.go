package graft

import (
	"bytes"
	"net/http/httptest"
	"strings"
	"testing"
)

func call(a *App, method, path string) (int, string) {
	rec := httptest.NewRecorder()
	a.HTTPHandler().ServeHTTP(rec, httptest.NewRequest(method, path, nil))
	return rec.Code, rec.Body.String()
}

// A route with no function is only registered: graft learns it, the program's own router serves it.
func TestARouteWithNoFunctionIsOnlyRegistered(t *testing.T) {
	a := New()
	a.GET("/sites/:id/pages/:page")
	a.POST("/sites/:id")
	a.GET("/health", func(h *Handler) { h.String(200, "ok") })
	if got, want := strings.Join(routesOf(a), ", "), "GET /sites/:id/pages/:page, POST /sites/:id, GET /health"; got != want {
		t.Fatalf("routes\n got: %s\nwant: %s", got, want)
	}
	if code, _ := call(a, "GET", "/sites/1/pages/2"); code != 404 {
		t.Fatalf("a registered-only route served by the SDK: %d, want 404", code)
	}
	if code, body := call(a, "GET", "/health"); code != 200 || body != "ok" {
		t.Fatalf("handled route: %d %q", code, body)
	}
}

// Middlewares and the handler are the same kind of function; the chain stops at the first that answers.
func TestFunctionsOfARouteRunInOrderUntilOneAnswers(t *testing.T) {
	var ran []string
	step := func(name string) HandlerFunc {
		return func(h *Handler) { ran = append(ran, name) }
	}
	auth := func(h *Handler) {
		ran = append(ran, "auth")
		if h.GetHeader("Authorization") == "" {
			h.JSON(401, h.Error("sign in first"))
		}
	}
	handler := func(h *Handler) {
		ran = append(ran, "handler")
		h.String(200, "secret "+h.Param("id"))
	}
	a := New()
	a.GET("/admin/:id", step("log"), auth, handler)

	if code, _ := call(a, "GET", "/admin/7"); code != 401 || strings.Join(ran, ",") != "log,auth" {
		t.Fatalf("refused: %d, ran %v", code, ran)
	}
	ran = nil
	rec := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/admin/7", nil)
	req.Header.Set("Authorization", "Bearer x")
	a.HTTPHandler().ServeHTTP(rec, req)
	if rec.Code != 200 || rec.Body.String() != "secret 7" || strings.Join(ran, ",") != "log,auth,handler" {
		t.Fatalf("allowed: %d %q, ran %v", rec.Code, rec.Body.String(), ran)
	}
}

func TestAnsweredSaysWhetherTheResponseIsSet(t *testing.T) {
	h := newHandler(httptest.NewRequest("GET", "/", nil), nil, nil, "/", nil)
	h.SetHeader("X-A", "1")
	if h.Answered() {
		t.Fatal("a header alone is not an answer")
	}
	h.Status(204)
	if !h.Answered() {
		t.Fatal("a status is")
	}
}

// A program with its own server answers graft's runs and otherwise goes on.
func TestGraftRunAnswersOnlyGraftsOwnRuns(t *testing.T) {
	a := New()
	a.GET("/x")
	var out, errOut bytes.Buffer
	if _, ran := a.graftRun([]string{"--port", "8080"}, strings.NewReader(""), &out, &errOut); ran || out.Len() != 0 {
		t.Fatalf("an ordinary run was taken: %q", out.String())
	}
	code, ran := a.graftRun([]string{"--graft-manifest"}, strings.NewReader(""), &out, &errOut)
	if !ran || code != 0 || !strings.Contains(out.String(), `"path":"/x"`) {
		t.Fatalf("manifest run: ran=%v code=%d out=%q err=%q", ran, code, out.String(), errOut.String())
	}
}
