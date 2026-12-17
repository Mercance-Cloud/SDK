package graft

import (
	"fmt"
	"io"
	"os"
	"strconv"
	"strings"
	"time"
)

// Run is the executable's main. With --graft-init (once, at deployment) it runs
// the Init steps, declares its cron jobs to graft-engine and exits; otherwise it
// serves the batch on stdin to stdout.
func (a *App) Run() {
	out := claimStdout()
	os.Exit(a.run(os.Args[1:], os.Getenv, os.Stdin, out, os.Stderr))
}

// claimStdout returns the real stdout for the protocol and points os.Stdout at
// stderr, so a stray fmt.Println in a handler cannot land in the middle of the
// responses graft-engine is parsing.
func claimStdout() *os.File {
	protocol := os.Stdout
	os.Stdout = os.Stderr
	return protocol
}

// HandleGraftRuns is for a program that serves HTTP with its own server and router and uses this
// App only to tell graft what it serves (routes registered with no function, CORS, egress). Call
// it first in main: when graft-engine runs the program to ask (--graft-manifest) or to set it up
// (--graft-init: init steps and cron jobs), it answers and exits; otherwise it returns and the
// program goes on to serve. Cache, cron fires and service calls need the SDK's own server (RunHTTP).
func (a *App) HandleGraftRuns() {
	for _, arg := range os.Args[1:] {
		if arg == "--graft-manifest" || arg == "--graft-init" {
			out := claimStdout() // what the program prints meanwhile must not mix with the reply
			code, _ := a.graftRun(os.Args[1:], os.Stdin, out, os.Stderr)
			os.Exit(code)
		}
	}
}

// graftRun answers graft-engine's own runs of the program: --graft-manifest and --graft-init.
// ran is false for any other run.
func (a *App) graftRun(args []string, in io.Reader, out io.Writer, errOut io.Writer) (code int, ran bool) {
	for _, arg := range args {
		if arg == "--graft-manifest" {
			if err := a.printManifest(out); err != nil {
				fmt.Fprintln(errOut, err)
				return 1, true
			}
			return 0, true
		}
	}
	for _, arg := range args {
		if arg == "--graft-init" {
			if err := a.runInit(in, out); err != nil {
				fmt.Fprintln(errOut, err)
				return 1, true
			}
			return 0, true
		}
	}
	return 0, false
}

func (a *App) run(args []string, getenv func(string) string, in io.Reader, out io.Writer, errOut io.Writer) int {
	entered := time.Now()
	if code, ran := a.graftRun(args, in, out, errOut); ran {
		return code
	}
	// GRAFT_SPAWN_UNIX_NANOS is the wall-clock moment graft-engine asked the OS to
	// start this process; the gap to now is the boot cost (OS + runtime start).
	if n, err := strconv.ParseInt(getenv("GRAFT_SPAWN_UNIX_NANOS"), 10, 64); err == nil && n > 0 {
		if gap := entered.UnixNano() - n; gap >= 0 {
			a.bootMicros = gap / 1000
		}
	}
	for _, arg := range args {
		if n, ok := strings.CutPrefix(arg, "--graft-batch="); ok {
			if v, err := strconv.Atoi(n); err == nil && v > 0 {
				a.expected = v
			}
		}
	}
	serveStart := time.Now()
	err := a.Serve(in, out)
	fmt.Fprintf(errOut, "[graft-go] pid=%d boot_us=%d serve_us=%d started_at=%s\n",
		os.Getpid(), a.bootMicros, time.Since(serveStart).Microseconds(), entered.UTC().Format(time.RFC3339Nano))
	if err != nil {
		fmt.Fprintln(errOut, "graft:", strings.TrimSpace(err.Error()))
		return 1
	}
	return 0
}
