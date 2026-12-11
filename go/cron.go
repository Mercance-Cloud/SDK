package graft

import (
	"bytes"
	"fmt"
	"reflect"
	"regexp"
	"runtime"
	"sort"
	"strings"
)

type cronJob struct {
	key  string
	spec string
	fn   HandlerFunc
}

var (
	jobKeyChars   = regexp.MustCompile(`^[A-Za-z0-9_.-]+$`)
	anonymousFunc = regexp.MustCompile(`\.func\d+`)
	unsafeChars   = regexp.MustCompile(`[^A-Za-z0-9_.-]`)
)

// deriveKey builds a job key from a named function's name. Anonymous functions
// are refused: their compiler-generated names (main.main.func1) change when
// code moves, which would silently orphan the schedule.
func deriveKey(fn HandlerFunc) (string, error) {
	name := runtime.FuncForPC(reflect.ValueOf(fn).Pointer()).Name()
	if anonymousFunc.MatchString(name) {
		return "", fmt.Errorf("cannot derive a stable job key from anonymous function %q", name)
	}
	name = strings.TrimSuffix(name, "-fm") // method values
	if i := strings.LastIndex(name, "/"); i >= 0 {
		name = name[i+1:]
	}
	return unsafeChars.ReplaceAllString(name, "_"), nil
}

// Cron schedules fn. spec is 5 cron fields ("0 3 * * *") or words ("daily at 3am", "every monday at 9am",
// "monthly on the 15th at 6:30am"), always UTC; graft-engine reads it and refuses the registration, naming the
// job, if it cannot or if it would run more than once an hour. The job key is
// derived from the function's name; use CronKey for an anonymous function.
func (a *App) Cron(spec string, fn HandlerFunc) {
	key, err := deriveKey(fn)
	if err != nil {
		panic("graft: Cron: " + err.Error() + "; use CronKey to give it an explicit key")
	}
	a.CronKey(key, spec, fn)
}

// CronKey schedules fn under an explicit job key.
func (a *App) CronKey(key, spec string, fn HandlerFunc) {
	if !jobKeyChars.MatchString(key) {
		panic(fmt.Sprintf("graft: CronKey: bad job key %q (letters, digits, . _ - only)", key))
	}
	if len(strings.Fields(spec)) == 0 {
		panic(fmt.Sprintf("graft: CronKey %q: the schedule is empty", key))
	}
	if _, dup := a.cronByKey[key]; dup {
		panic(fmt.Sprintf("graft: CronKey: job key %q registered twice", key))
	}
	job := &cronJob{key: key, spec: strings.Join(strings.Fields(spec), " "), fn: fn}
	a.cronJobs = append(a.cronJobs, job)
	a.cronByKey[key] = job
}

// register tells graft-engine about this executable's cron jobs, replacing any it
// had before. The init run (--graft-init) calls it after the Init steps.
func (a *App) register() error {
	jobs := append([]*cronJob(nil), a.cronJobs...)
	sort.Slice(jobs, func(i, j int) bool { return jobs[i].key < jobs[j].key })
	var body bytes.Buffer
	for _, j := range jobs {
		fmt.Fprintf(&body, "%s %s\n", j.key, j.spec)
	}
	status, msg, err := a.link.call("PUT", "/cron", body.Bytes())
	if err != nil {
		return err
	}
	if status/100 != 2 {
		if len(msg) > 512 {
			msg = msg[:512]
		}
		return fmt.Errorf("graft: register: status %d: %s", status, msg)
	}
	return nil
}
