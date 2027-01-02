package biatec

import "time"

// Clock is the time as the provider sees it. Tests replace it.
type Clock interface {
	Now() time.Time
	// AfterFunc runs f once, after d, on a goroutine of its own. Stop keeps it from running.
	AfterFunc(d time.Duration, f func()) (stop func())
}

type systemClock struct{}

func (systemClock) Now() time.Time { return time.Now() }

func (systemClock) AfterFunc(d time.Duration, f func()) func() {
	timer := time.AfterFunc(d, f)
	return func() { timer.Stop() }
}
