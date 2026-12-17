package graft

import (
	"fmt"
	"net/url"
	"strconv"
	"time"
)

// transport carries a call to graft-engine and returns its status and body. In production it is
// the link over stdin/stdout; tests substitute their own.
type transport interface {
	call(method, target string, body []byte) (int, []byte, error)
}

// Cache is the executable's view of graft-engine's in-memory cache. Keys belong to
// this process only: graft-engine adds the process ID in front, so authors never
// see it and cannot reach another process's keys.
type Cache struct {
	t transport
}

func newCache(t transport) *Cache { return &Cache{t: t} }

func statusError(op string, status int, body []byte) error {
	if len(body) > 512 {
		body = body[:512]
	}
	return fmt.Errorf("graft: cache %s: status %d: %s", op, status, body)
}

// Put stores value under key for ttl (rounded up to whole seconds), after which it is gone. Every value has a
// lifetime: a ttl that is not positive is refused, and nothing is stored.
func (c *Cache) Put(key string, value []byte, ttl time.Duration) error {
	if ttl <= 0 {
		return fmt.Errorf("graft: cache put: a lifetime is required (ttl > 0), got %s", ttl)
	}
	secs := int64((ttl + time.Second - 1) / time.Second) // round up: never 0
	target := "/cache/" + url.PathEscape(key) + "?ttl=" + strconv.FormatInt(secs, 10)
	status, body, err := c.t.call("PUT", target, value)
	if err != nil {
		return err
	}
	if status/100 != 2 {
		return statusError("put", status, body)
	}
	return nil
}

// Get returns the value for key. A missing key is (nil, false, nil).
func (c *Cache) Get(key string) ([]byte, bool, error) {
	status, body, err := c.t.call("GET", "/cache/"+url.PathEscape(key), nil)
	switch {
	case err != nil:
		return nil, false, err
	case status == 404:
		return nil, false, nil
	case status/100 != 2:
		return nil, false, statusError("get", status, body)
	}
	return body, true, nil
}

// Delete removes key. Deleting a missing key is not an error.
func (c *Cache) Delete(key string) error {
	status, body, err := c.t.call("DELETE", "/cache/"+url.PathEscape(key), nil)
	if err != nil {
		return err
	}
	if status/100 != 2 {
		return statusError("delete", status, body)
	}
	return nil
}
