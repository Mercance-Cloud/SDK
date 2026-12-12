package graft

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"net/http"
	"os"
	"strings"
)

// HTTP mode: the same App object serves regular HTTP itself, instead of graft-engine
// handing it batches over the pipes. Routes, CORS registration, cache, cron and init
// are exactly the pipe mode's; only who calls the handlers changes. A program chooses
// at its main:
//
//	app.Run()        // graft-engine drives requests over stdin/stdout (default)
//	app.RunHTTP()    // the program listens on $PORT (default 8080) and serves HTTP itself
//
// In HTTP mode the pipe link still runs in the background while the server is up:
// cache and service calls made from handlers travel over stdout to graft-engine
// (attached to the container) and replies come back on stdin, and cron fires arrive
// on stdin the same way. The manifest (--graft-manifest) works identically in both
// modes, so the platform reads routes, CORS and declared egress hosts either way.

// HTTPHandler adapts the app's routes to an http.Handler, for embedding in the
// program's own server (or a test server).
func (a *App) HTTPHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			http.Error(w, "cannot read the request body", http.StatusBadRequest)
			return
		}
		if err := r.Body.Close(); err != nil {
			// Nothing to do: the body was already read.
			_ = err
		}
		res := a.handle(r, body)
		for k, vs := range res.header {
			if strings.HasPrefix(strings.ToLower(k), "x-graft-") {
				continue // engine bookkeeping, not for clients
			}
			for _, v := range vs {
				w.Header().Add(k, v)
			}
		}
		w.WriteHeader(res.status)
		_, _ = w.Write(res.body)
	})
}

// ListenAndServe runs the HTTP server on addr with this app's routes, keeping the
// graft-engine link (cache, cron, service calls) alive in the background.
func (a *App) ListenAndServe(addr string) error {
	// The link's reader is started by RunHTTP; a bare ListenAndServe (tests, embedding)
	// still gets the handler, with cache calls failing cleanly as not-under-graft.
	return http.ListenAndServe(addr, a.HTTPHandler())
}

// RunHTTP is the executable's main for HTTP mode: --graft-manifest and --graft-init
// behave exactly as in Run; otherwise the link's background reader starts and the
// program serves HTTP on $PORT (8080 when unset), which graft-engine proxies to.
func (a *App) RunHTTP() int {
	out := claimStdout()
	for _, arg := range os.Args[1:] {
		if arg == "--graft-manifest" {
			if err := a.printManifest(out); err != nil {
				fmt.Fprintln(os.Stderr, err)
				return 1
			}
			return 0
		}
	}
	for _, arg := range os.Args[1:] {
		if arg == "--graft-init" {
			if err := a.runInit(os.Stdin, out); err != nil {
				fmt.Fprintln(os.Stderr, err)
				return 1
			}
			return 0
		}
	}
	w := &wire{w: out}
	a.link.attach(w)
	go a.readPipeLoop(bufio.NewReader(os.Stdin), w)
	addr := os.Getenv("PORT")
	if addr == "" {
		addr = "8080"
	}
	if !strings.Contains(addr, ":") {
		addr = ":" + addr
	}
	fmt.Fprintf(os.Stderr, "[graft-go] serving HTTP on %s\n", addr)
	if err := http.ListenAndServe(addr, a.HTTPHandler()); err != nil {
		fmt.Fprintln(os.Stderr, "graft:", err)
		return 1
	}
	return 0
}

// readPipeLoop is the HTTP mode's stdin reader: replies to our own calls are delivered
// to their waiters, and requests graft-engine sends here (cron fires, service calls)
// are dispatched like pipe-mode requests and answered on stdout.
func (a *App) readPipeLoop(br *bufio.Reader, w *wire) {
	defer a.link.end()
	for {
		kind, err := nextKind(br)
		if err != nil {
			return
		}
		if kind == kindResponse {
			resp, err := http.ReadResponse(br, nil)
			if err != nil {
				return
			}
			a.link.deliver(resp)
			continue
		}
		req, err := http.ReadRequest(br)
		if err != nil {
			return
		}
		body, err := io.ReadAll(req.Body)
		_ = req.Body.Close()
		if err != nil {
			return
		}
		go func(req *http.Request, body []byte) {
			r := a.handle(req, body)
			if id := req.Header.Get("X-Graft-Req"); id != "" {
				r.header.Set("X-Graft-Req", id)
			}
			var buf bytes.Buffer
			if writeResult(&buf, r) == nil {
				_ = w.send(buf.Bytes())
			}
		}(req, body)
	}
}
