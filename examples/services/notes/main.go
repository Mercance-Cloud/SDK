// notes is a graft-engine service that keeps notes in graft-engine's cache.
package main

import (
	"time"

	graft "github.com/Mercance-Cloud/SDK/go"
)

const noteTTL = 10 * time.Minute

func main() {
	app := graft.New()

	app.POST("/notes/:id", func(h *graft.Handler) {
		if err := h.Cache.Put("note:"+h.Param("id"), h.RawBody(), noteTTL); err != nil {
			h.String(500, err.Error())
			return
		}
		h.Status(201)
	})

	app.GET("/notes/:id", func(h *graft.Handler) {
		v, found, err := h.Cache.Get("note:" + h.Param("id"))
		switch {
		case err != nil:
			h.String(500, err.Error())
		case !found:
			h.String(404, "no such note")
		default:
			h.String(200, string(v))
		}
	})

	app.DELETE("/notes/:id", func(h *graft.Handler) {
		if err := h.Cache.Delete("note:" + h.Param("id")); err != nil {
			h.String(500, err.Error())
			return
		}
		h.Status(204)
	})

	app.Run()
}
