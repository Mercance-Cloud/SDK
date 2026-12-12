package graft

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestHTTPHandlerServesRegisteredRoutes(t *testing.T) {
	app := New()
	app.Handle("GET", "/users/:id", func(h *Handler) {
		h.JSON(200, map[string]string{"id": h.Param("id")})
	})
	app.Egress("api.example.com")
	rec := httptest.NewRecorder()
	app.HTTPHandler().ServeHTTP(rec, httptest.NewRequest("GET", "/users/42", nil))
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), `"id":"42"`) {
		t.Fatalf("got %d %s", rec.Code, rec.Body.String())
	}
	if rec.Header().Get("X-Graft-Handler-Us") != "" {
		t.Fatalf("engine bookkeeping header leaked to the client: %v", rec.Header())
	}
	m := app.Manifest()
	if len(m.Egress) != 1 || m.Egress[0] != "api.example.com" {
		t.Fatalf("manifest egress = %v", m.Egress)
	}
}

func TestHTTPHandler404And405(t *testing.T) {
	app := New()
	app.Handle("GET", "/hi", func(h *Handler) { h.String(200, "hi") })
	rec := httptest.NewRecorder()
	app.HTTPHandler().ServeHTTP(rec, httptest.NewRequest("GET", "/nope", nil))
	if rec.Code != http.StatusNotFound {
		t.Fatalf("unknown path: got %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	app.HTTPHandler().ServeHTTP(rec, httptest.NewRequest("POST", "/hi", nil))
	if rec.Code != http.StatusMethodNotAllowed {
		t.Fatalf("wrong method: got %d", rec.Code)
	}
}
