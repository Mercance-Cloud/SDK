package graft

import (
	"bufio"
	"fmt"
	"io"
)

// Init declares a setup step: it runs once when graft-engine deploys the executable
// (the run started with --graft-init), in declaration order, before the cron jobs
// are registered. It never runs while serving requests. A step that returns an
// error stops the init run: later steps and the cron registration are skipped and
// the process exits 1.
func (a *App) Init(fn func(cache *Cache) error) {
	a.inits = append(a.inits, fn)
}

// runInit performs the init run: every Init step, then the cron registration. It talks to
// graft-engine over the same pipes as a serving run: calls on out, replies on in.
func (a *App) runInit(in io.Reader, out io.Writer) error {
	a.link.attach(&wire{w: out})
	go a.link.readReplies(bufio.NewReader(in))
	for i, fn := range a.inits {
		if err := fn(a.cache); err != nil {
			return fmt.Errorf("graft: init step %d failed: %w", i+1, err)
		}
	}
	return a.register()
}
