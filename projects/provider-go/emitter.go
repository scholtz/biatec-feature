package biatec

import (
	"sync"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
)

const (
	eventBuffer = 128
	// The Go SDK records the outcome of Init after Init returned, on the goroutine that called it,
	// while the events of a provider travel through a channel. An event that has to count after
	// that outcome waits this long after Init.
	settle = 50 * time.Millisecond
)

type pending struct {
	event     of.Event
	notBefore time.Time
}

// emitter hands events to the SDK without ever blocking the provider: without a reader, such as
// when the provider is used by itself, the oldest events are dropped.
type emitter struct {
	out chan of.Event

	mu    sync.Mutex
	queue []pending
	hold  time.Time
	busy  bool
}

func newEmitter() *emitter { return &emitter{out: make(chan of.Event, eventBuffer)} }

func (e *emitter) send(event of.Event) {
	for {
		select {
		case e.out <- event:
			return
		default:
		}
		select {
		case <-e.out:
		default:
		}
	}
}

func (e *emitter) emit(event of.Event) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if !e.busy && !time.Now().Before(e.hold) {
		e.send(event)
		return
	}
	e.queue = append(e.queue, pending{event, e.hold})
	if !e.busy {
		e.busy = true
		go e.drain()
	}
}

// after holds the events that follow, until the SDK has recorded the outcome of Init.
func (e *emitter) after() {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.hold = time.Now().Add(settle)
}

func (e *emitter) drain() {
	for {
		e.mu.Lock()
		if len(e.queue) == 0 {
			e.busy = false
			e.mu.Unlock()
			return
		}
		wait := time.Until(e.queue[0].notBefore)
		if wait <= 0 {
			e.send(e.queue[0].event)
			e.queue = e.queue[1:]
			wait = 0
		}
		e.mu.Unlock()
		time.Sleep(wait)
	}
}

// reset forgets what nobody has read of a run before.
func (e *emitter) reset() {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.queue, e.hold = nil, time.Time{}
	for {
		select {
		case <-e.out:
		default:
			return
		}
	}
}
