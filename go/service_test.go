package graft

import (
	"strings"
	"testing"
)

func handlerWith(f *fakeTransport) *Handler {
	return &Handler{Cache: newCache(f)}
}

func TestAServiceCallLeavesAsAServicePathWithTheMethodAndBody(t *testing.T) {
	f := &fakeTransport{status: 201, reply: "made"}
	status, body, err := handlerWith(f).Service("notes", "POST", "/items?x=1", []byte("hello"))
	if err != nil || status != 201 || string(body) != "made" {
		t.Fatalf("got %d %q %v", status, body, err)
	}
	if want := (seen{"POST", "/service/notes/items?x=1", "hello"}); f.last != want {
		t.Fatalf("got %+v, want %+v", f.last, want)
	}
}

func TestAServiceCallWithoutALeadingSlashStillWorks(t *testing.T) {
	f := &fakeTransport{status: 200}
	handlerWith(f).Service("notes", "get", "items", nil)
	if f.last.method != "GET" || f.last.uri != "/service/notes/items" {
		t.Fatalf("got %+v", f.last)
	}
}

func TestAnotherAccountsServiceIsNamedAccountAtService(t *testing.T) {
	f := &fakeTransport{status: 200}
	handlerWith(f).Service("beta@notes", "GET", "/items", nil)
	if f.last.uri != "/service/beta@notes/items" {
		t.Fatalf("got %+v", f.last)
	}
	f.last = seen{}
	for _, bad := range []string{"@notes", "beta@", "Beta@notes", "a@b@c", "a/b@c", "beta@no/tes", "be ta@notes"} {
		if _, _, err := handlerWith(f).Service(bad, "GET", "/", nil); err == nil {
			t.Fatalf("%q was accepted", bad)
		}
	}
	if f.last != (seen{}) {
		t.Fatalf("something was sent: %+v", f.last)
	}
}

func TestAServiceNameThatIsNotAProcessIDIsRefusedBeforeAnythingIsSent(t *testing.T) {
	f := &fakeTransport{status: 200}
	for _, bad := range []string{"", "a/b", "a b", "../x", "a?b"} {
		if _, _, err := handlerWith(f).Service(bad, "GET", "/", nil); err == nil || !strings.Contains(err.Error(), "service name") {
			t.Fatalf("%q: got %v", bad, err)
		}
	}
	if f.last != (seen{}) {
		t.Fatalf("something was sent: %+v", f.last)
	}
}

func TestAServiceCallOutsideGraftEngineErrors(t *testing.T) {
	if _, _, err := (&Handler{Cache: newCache(newLink())}).Service("notes", "GET", "/", nil); err == nil {
		t.Fatal("want an error")
	}
}

// Code that is not inside a request (a background job, a client that only has a context) calls services through the App.
func TestTheAppCanCallAServiceOutsideAnyRequest(t *testing.T) {
	f := &fakeTransport{status: 201, reply: "made"}
	app := New()
	app.cache = newCache(f)
	status, body, err := app.Service("renderer", "post", "render", []byte("tree"))
	if err != nil || status != 201 || string(body) != "made" {
		t.Fatalf("got %d %q %v", status, body, err)
	}
	if want := (seen{"POST", "/service/renderer/render", "tree"}); f.last != want {
		t.Fatalf("got %+v, want %+v", f.last, want)
	}
	if _, _, err := app.Service("a/b", "GET", "/", nil); err == nil || !strings.Contains(err.Error(), "service name") {
		t.Fatalf("a bad name must be refused: %v", err)
	}
	if _, _, err := New().Service("renderer", "GET", "/", nil); err == nil {
		t.Fatal("outside graft-engine it must say so")
	}
}
