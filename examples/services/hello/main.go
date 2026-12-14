// hello is a graft-engine service: it starts, answers one batch of requests, and exits.
package main

import (
	"time"

	graft "github.com/Mercance-Cloud/SDK/go"
)

func main() {
	app := graft.New()

	app.GET("/hello", func(h *graft.Handler) { h.String(200, "hello, world") })
	app.GET("/hello/:name", func(h *graft.Handler) { h.String(200, "hello, "+h.Param("name")) })
	app.GET("/ip", func(h *graft.Handler) { h.String(200, h.ClientIP()) })

	// The last time the Heartbeat job ran, read back from the cache.
	app.GET("/heartbeat", func(h *graft.Handler) {
		v, found, err := h.Cache.Get("heartbeat")
		switch {
		case err != nil:
			h.String(500, err.Error())
		case !found:
			h.String(404, "no heartbeat yet")
		default:
			h.String(200, string(v))
		}
	})

	// A chat room. graft-engine holds the sockets (config: `route WS /chat hello`); this process only
	// decides who joins and what to do with a message, and runs only while there is something to do.
	app.WebSocket("/chat", graft.WebSocket{
		Connect: func(h *graft.Handler) ([]string, error) { return []string{"lobby"}, nil },
		Message: func(h *graft.Handler) {
			// Broadcast: everyone in the lobby hears it, whoever sent it.
			if _, err := h.Publish("lobby", h.RawBody()); err != nil {
				h.String(500, err.Error())
			}
		},
	})

	// Every minute graft-engine starts this process and calls Heartbeat.
	app.CronAt(graft.Daily(3*time.Hour), Heartbeat)

	app.Run()
}

// Heartbeat records the current time in the cache.
func Heartbeat(h *graft.Handler) {
	now := time.Now().UTC().Format(time.RFC3339)
	// The same job also broadcasts to the chat room.
	h.Publish("lobby", []byte("heartbeat "+now))
	if err := h.Cache.Put("heartbeat", []byte(now), 36*time.Hour); err != nil {
		h.String(500, err.Error())
		return
	}
	h.String(200, "ok")
}
