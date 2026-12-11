package graft

import (
	"bytes"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestResponsesCarryBootAndHandlerTimings(t *testing.T) {
	app := New()
	app.GET("/nap", func(h *Handler) { time.Sleep(25 * time.Millisecond); h.String(200, "ok") })
	// graft-engine says it asked for the process 80 ms ago.
	spawned := time.Now().Add(-80 * time.Millisecond).UnixNano()
	env := envOf(map[string]string{"GRAFT_SPAWN_UNIX_NANOS": strconv.FormatInt(spawned, 10)})

	var out, errOut bytes.Buffer
	if code := app.run([]string{"--graft-batch=1"}, env, strings.NewReader(rawReq("GET", "/nap", "")), &out, &errOut); code != 0 {
		t.Fatalf("exit %d: %s", code, errOut.String())
	}
	boot := headerMicros(t, out.String(), "X-Graft-Boot-Us")
	handler := headerMicros(t, out.String(), "X-Graft-Handler-Us")
	if boot < 80_000 || boot > 5_000_000 {
		t.Errorf("boot %d us, want >= 80000 (spawned 80 ms before main)", boot)
	}
	if handler < 25_000 || handler > 2_000_000 {
		t.Errorf("handler %d us, want >= 25000 for a 25 ms nap", handler)
	}
	if !strings.Contains(errOut.String(), "[graft-go]") || !strings.Contains(errOut.String(), "boot_us=") {
		t.Errorf("the executable should log its own timings, stderr: %q", errOut.String())
	}
}

func TestWithoutASpawnTimestampOnlyHandlerTimeIsReported(t *testing.T) {
	app := New()
	app.GET("/x", func(h *Handler) { h.String(200, "ok") })
	var out, errOut bytes.Buffer
	app.run([]string{"--graft-batch=1"}, envOf(nil), strings.NewReader(rawReq("GET", "/x", "")), &out, &errOut)
	if strings.Contains(out.String(), "X-Graft-Boot-Us") {
		t.Error("boot time cannot be known without GRAFT_SPAWN_UNIX_NANOS")
	}
	headerMicros(t, out.String(), "X-Graft-Handler-Us")
}

func headerMicros(t *testing.T, raw, name string) int64 {
	t.Helper()
	for _, line := range strings.Split(raw, "\r\n") {
		if v, ok := strings.CutPrefix(line, name+": "); ok {
			n, err := strconv.ParseInt(v, 10, 64)
			if err != nil {
				t.Fatalf("%s is not a number: %q", name, v)
			}
			return n
		}
	}
	t.Fatalf("no %s header in %q", name, raw)
	return 0
}
