// bench is a graft-engine service full of deliberately heavy functions, to see what
// latency to expect from a short-lived Go executable. Its Rust twin
// (examples/rust-services/bench) implements the same routes with the same
// algorithms, so the two can be compared through graft-engine.
//
//	GET /go/ping
//	GET /go/via-rs   (calls the Rust service over the pipes)
//	GET /go/work/spin?ms=N     busy-wait N ms, polling time.Now
//	GET /go/work/sleep?ms=N    time.Sleep N ms
//	GET /go/work/fib?n=N       naive recursive Fibonacci (N <= 42)
//	GET /go/work/mix?n=N       N rounds of xorshift64 (N <= 2_000_000_000)
//	GET /go/work/alloc?mb=N    allocate N MB and touch every 4 KB page (N <= 512)
package main

import (
	"fmt"
	"os"
	"strconv"
	"time"

	graft "github.com/Mercance-Cloud/SDK/go"
)

// startedAt is the first thing the process does: with the SDK's boot_us and
// graft-engine's Server-Timing it places "process began" on the timeline.
var startedAt = time.Now()

func main() {
	app := graft.New()

	app.GET("/go/ping", func(h *graft.Handler) { h.String(200, "pong") })
	// Calls the Rust service over graft-engine's pipes (they share the `bench` network group).
	app.GET("/go/via-rs", func(h *graft.Handler) {
		status, body, err := h.Service("bench-rs", "GET", "/rs/ping", nil)
		if err != nil {
			h.String(502, err.Error())
			return
		}
		h.String(status, "go -> rust: "+string(body))
	})
	app.GET("/go/work/spin", timed("spin", "ms", 0, 10_000, func(n uint64) uint64 { return spin(time.Duration(n) * time.Millisecond) }))
	app.GET("/go/work/sleep", timed("sleep", "ms", 0, 10_000, func(n uint64) uint64 { time.Sleep(time.Duration(n) * time.Millisecond); return n }))
	app.GET("/go/work/fib", timed("fib", "n", 0, 42, fib))
	app.GET("/go/work/mix", timed("mix", "n", 0, 2_000_000_000, mix))
	app.GET("/go/work/alloc", timed("alloc", "mb", 0, 512, alloc))

	// Runs once, when graft-engine deploys this executable (--graft-init).
	app.Init(func(c *graft.Cache) error {
		return c.Put("bench-initialised-at", []byte(time.Now().UTC().Format(time.RFC3339Nano)), 24*time.Hour)
	})
	app.GET("/go/initialised", func(h *graft.Handler) {
		v, found, err := h.Cache.Get("bench-initialised-at")
		switch {
		case err != nil:
			h.String(500, err.Error())
		case !found:
			h.String(404, "init has not run")
		default:
			h.String(200, string(v))
		}
	})

	app.Run()
}

// timed wraps a heavy function as a handler that reports what it measured itself.
func timed(name, param string, lo, hi uint64, fn func(uint64) uint64) graft.HandlerFunc {
	return func(h *graft.Handler) {
		n, err := strconv.ParseUint(h.Query(param), 10, 64)
		if err != nil || n < lo || n > hi {
			h.String(400, fmt.Sprintf("%s must be a whole number from %d to %d", param, lo, hi))
			return
		}
		t := time.Now()
		result := fn(n)
		took := time.Since(t)
		h.String(200, fmt.Sprintf("lang=go fn=%s %s=%d result=%d took_us=%d since_process_start_us=%d pid=%d\n",
			name, param, n, result, took.Microseconds(), time.Since(startedAt).Microseconds(), os.Getpid()))
	}
}

// spin burns CPU for d by polling the clock; it returns how many polls it made.
func spin(d time.Duration) uint64 {
	end := time.Now().Add(d)
	var polls uint64
	for time.Now().Before(end) {
		polls++
	}
	return polls
}

func fib(n uint64) uint64 {
	if n < 2 {
		return n
	}
	return fib(n-1) + fib(n-2)
}

// mix is a xorshift64 loop: pure integer work, no allocation.
func mix(n uint64) uint64 {
	x := uint64(88172645463325252)
	for i := uint64(0); i < n; i++ {
		x ^= x << 13
		x ^= x >> 7
		x ^= x << 17
	}
	return x
}

// alloc allocates mb megabytes, writes to every page so it is really resident,
// and returns a checksum so the work cannot be optimised away.
func alloc(mb uint64) uint64 {
	buf := make([]byte, mb<<20)
	var sum uint64
	for i := 0; i < len(buf); i += 4096 {
		buf[i] = byte(i >> 12)
		sum += uint64(buf[i])
	}
	return sum
}
