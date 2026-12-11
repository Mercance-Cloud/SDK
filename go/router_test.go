package graft

import "testing"

// tagged returns a handler that records its name in *hit when called.
func tagged(hit *string, name string) HandlerFunc {
	return func(*Handler) { *hit = name }
}

func TestStaticRoute(t *testing.T) {
	var hit string
	r := newRouter()
	r.add("GET", "/hello", tagged(&hit, "hello"))
	fn, params, pattern, status := r.lookup("GET", "/hello")
	if status != 200 || fn == nil || pattern != "/hello" || len(params) != 0 {
		t.Fatalf("got status=%d pattern=%q params=%v", status, pattern, params)
	}
	fn(nil)
	if hit != "hello" {
		t.Fatalf("wrong handler: %q", hit)
	}
}

func TestParamRoute(t *testing.T) {
	r := newRouter()
	r.add("GET", "/hello/:name", func(*Handler) {})
	_, params, pattern, status := r.lookup("GET", "/hello/Ada")
	if status != 200 || params["name"] != "Ada" || pattern != "/hello/:name" {
		t.Fatalf("got status=%d params=%v pattern=%q", status, params, pattern)
	}
}

func TestWildcardCapturesRest(t *testing.T) {
	r := newRouter()
	r.add("GET", "/files/*path", func(*Handler) {})
	_, params, _, status := r.lookup("GET", "/files/a/b/c")
	if status != 200 || params["path"] != "a/b/c" {
		t.Fatalf("got status=%d params=%v", status, params)
	}
	if _, _, _, status := r.lookup("GET", "/files"); status != 404 {
		t.Fatalf("/files should not match the wildcard, got %d", status)
	}
}

func TestLiteralBeatsParam(t *testing.T) {
	var hit string
	r := newRouter()
	r.add("GET", "/users/:id", tagged(&hit, "param"))
	r.add("GET", "/users/me", tagged(&hit, "literal"))
	fn, _, _, _ := r.lookup("GET", "/users/me")
	fn(nil)
	if hit != "literal" {
		t.Fatalf("got %q", hit)
	}
	fn, params, _, _ := r.lookup("GET", "/users/42")
	fn(nil)
	if hit != "param" || params["id"] != "42" {
		t.Fatalf("got %q %v", hit, params)
	}
}

func TestBacktracksFromLiteralToParam(t *testing.T) {
	r := newRouter()
	r.add("GET", "/a/b", func(*Handler) {})
	r.add("GET", "/a/:x/c", func(*Handler) {})
	_, params, _, status := r.lookup("GET", "/a/b/c")
	if status != 200 || params["x"] != "b" {
		t.Fatalf("got status=%d params=%v", status, params)
	}
}

func TestMethodNotAllowedWhenOtherMethodMatches(t *testing.T) {
	r := newRouter()
	r.add("GET", "/hello", func(*Handler) {})
	if _, _, _, status := r.lookup("POST", "/hello"); status != 405 {
		t.Fatalf("got %d", status)
	}
}

func TestNotFound(t *testing.T) {
	r := newRouter()
	r.add("GET", "/hello", func(*Handler) {})
	if _, _, _, status := r.lookup("GET", "/nope"); status != 404 {
		t.Fatalf("got %d", status)
	}
}

func TestTrailingSlashIgnored(t *testing.T) {
	r := newRouter()
	r.add("GET", "/hello", func(*Handler) {})
	if _, _, _, status := r.lookup("GET", "/hello/"); status != 200 {
		t.Fatalf("got %d", status)
	}
}

func TestRootRoute(t *testing.T) {
	r := newRouter()
	r.add("GET", "/", func(*Handler) {})
	if _, _, pattern, status := r.lookup("GET", "/"); status != 200 || pattern != "/" {
		t.Fatalf("got %d %q", status, pattern)
	}
}

func TestEncodedSlashStaysInOneParam(t *testing.T) {
	r := newRouter()
	r.add("GET", "/hello/:name", func(*Handler) {})
	_, params, _, status := r.lookup("GET", "/hello/a%2Fb")
	if status != 200 || params["name"] != "a/b" {
		t.Fatalf("got status=%d params=%v", status, params)
	}
}

func TestConflictingParamNamesPanic(t *testing.T) {
	defer func() {
		if recover() == nil {
			t.Fatal("expected a panic")
		}
	}()
	r := newRouter()
	r.add("GET", "/a/:id", func(*Handler) {})
	r.add("GET", "/a/:name", func(*Handler) {})
}

func TestDuplicateRegistrationPanics(t *testing.T) {
	defer func() {
		if recover() == nil {
			t.Fatal("expected a panic")
		}
	}()
	r := newRouter()
	r.add("GET", "/a", func(*Handler) {})
	r.add("GET", "/a", func(*Handler) {})
}
