package graft

import (
	"errors"
	"strings"
	"testing"
	"time"
)

type seen struct {
	method, uri, body string
}

// fakeTransport stands in for the link to graft-engine and records the last call.
type fakeTransport struct {
	status int
	reply  string
	err    error
	last   seen
}

func (f *fakeTransport) call(method, target string, body []byte) (int, []byte, error) {
	f.last = seen{method, target, string(body)}
	return f.status, []byte(f.reply), f.err
}

func TestCachePutSendsExpectedCall(t *testing.T) {
	f := &fakeTransport{status: 204}
	if err := newCache(f).Put("a/b c", []byte("v"), 60*time.Second); err != nil {
		t.Fatal(err)
	}
	if want := (seen{"PUT", "/cache/a%2Fb%20c?ttl=60", "v"}); f.last != want {
		t.Fatalf("got %+v, want %+v", f.last, want)
	}
}

func TestCachePutWithoutALifetimeIsRefusedAndSendsNothing(t *testing.T) {
	for _, ttl := range []time.Duration{0, -time.Second} {
		f := &fakeTransport{status: 204}
		err := newCache(f).Put("k", []byte("v"), ttl)
		if err == nil || !strings.Contains(err.Error(), "lifetime") {
			t.Fatalf("ttl %s: got %v", ttl, err)
		}
		if f.last != (seen{}) {
			t.Fatalf("ttl %s: sent %+v", ttl, f.last)
		}
	}
}

func TestCachePutRoundsAFractionOfASecondUp(t *testing.T) {
	f := &fakeTransport{status: 204}
	newCache(f).Put("k", []byte("v"), 1500*time.Millisecond)
	if f.last.uri != "/cache/k?ttl=2" {
		t.Fatalf("got %q", f.last.uri)
	}
}

func TestCacheGetHit(t *testing.T) {
	f := &fakeTransport{status: 200, reply: "stored"}
	v, found, err := newCache(f).Get("k")
	if err != nil || !found || string(v) != "stored" {
		t.Fatalf("got %q %v %v", v, found, err)
	}
	if f.last.method != "GET" || f.last.uri != "/cache/k" {
		t.Fatalf("got %+v", f.last)
	}
}

func TestCacheGetMissIsNotAnError(t *testing.T) {
	f := &fakeTransport{status: 404, reply: "not found"}
	v, found, err := newCache(f).Get("k")
	if err != nil || found || v != nil {
		t.Fatalf("got %q %v %v", v, found, err)
	}
}

func TestCacheDeleteSendsDelete(t *testing.T) {
	f := &fakeTransport{status: 204}
	if err := newCache(f).Delete("k"); err != nil {
		t.Fatal(err)
	}
	if f.last.method != "DELETE" || f.last.uri != "/cache/k" {
		t.Fatalf("got %+v", f.last)
	}
}

func TestCacheNon2xxIsAnErrorNamingTheStatus(t *testing.T) {
	f := &fakeTransport{status: 413, reply: "value is larger than this process's cache quota"}
	err := newCache(f).Put("k", []byte("v"), time.Minute)
	if err == nil || !strings.Contains(err.Error(), "413") || !strings.Contains(err.Error(), "quota") {
		t.Fatalf("got %v", err)
	}
}

func TestACacheOutsideGraftEngineErrorsOnEveryCall(t *testing.T) {
	c := newCache(newLink()) // never attached to pipes
	if err := c.Put("k", []byte("v"), time.Minute); err == nil || !strings.Contains(err.Error(), "graft-engine") {
		t.Fatalf("got %v", err)
	}
	if _, _, err := c.Get("k"); err == nil {
		t.Fatal("Get should also error")
	}
	if err := c.Delete("k"); err == nil {
		t.Fatal("Delete should also error")
	}
}

func TestATransportErrorIsPassedThrough(t *testing.T) {
	boom := errors.New("boom")
	if err := newCache(&fakeTransport{err: boom}).Delete("k"); !errors.Is(err, boom) {
		t.Fatalf("got %v", err)
	}
}
