package biatec

import (
	"context"
	"errors"
	"log/slog"
	"strings"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/isolated"
)

const simpleFlags = `{"flags":{
 "on":{"state":"ENABLED","variants":{"yes":true,"no":false},"defaultVariant":"yes"},
 "text":{"state":"ENABLED","variants":{"a":"A","b":"B"},"defaultVariant":"a","targeting":{"if":[{"==":[{"var":"region"},"eu"]},"b",null]}},
 "int":{"state":"ENABLED","variants":{"a":2.0,"big":9007199254740993},"defaultVariant":"a"},
 "fraction":{"state":"ENABLED","variants":{"a":1.5},"defaultVariant":"a"},
 "object":{"state":"ENABLED","variants":{"a":{"n":1,"list":[1.5,"x"]},"l":[1]},"defaultVariant":"a"},
 "list":{"state":"ENABLED","variants":{"l":[1]},"defaultVariant":"l"},
 "off":{"state":"DISABLED","variants":{"a":true},"defaultVariant":"a"},
 "none":{"state":"ENABLED","variants":{"a":true},"targeting":{"if":[false,"a",null]}},
 "broken":{"state":"ENABLED","variants":{"a":true},"defaultVariant":"a","targeting":{"nonsense":[1]}},
 "time":{"state":"ENABLED","variants":{"a":true,"b":false},"defaultVariant":"a","targeting":{"if":[{">":[{"var":"$flagd.timestamp"},0]},"a","b"]}},
 "date":{"state":"ENABLED","variants":{"a":"then","b":"other"},"defaultVariant":"b","targeting":{"if":[{"==":[{"var":"at.when"},"2027-01-02T15:04:05.000Z"]},"a","b"]}}
},"metadata":{"flagSetId":"shop","owner":"me"}}`

const otherFlags = `{"flags":{"on":{"state":"ENABLED","variants":{"yes":true,"no":false},"defaultVariant":"no"}}}`

// fakeSource hands the listener to the test.
type fakeSource struct {
	mu        sync.Mutex
	listeners []SourceListener
	opened    chan SourceListener
	// Sent at once to every listener.
	first *Snapshot
	fail  *Failure
}

func newSource() *fakeSource { return &fakeSource{opened: make(chan SourceListener, 100)} }

func (s *fakeSource) Watch(ctx context.Context, listener SourceListener) {
	if s.first != nil {
		listener.Snapshot(*s.first)
	}
	if s.fail != nil {
		listener.Failure(*s.fail)
	}
	s.opened <- listener
	<-ctx.Done()
}

type fakeTimer struct {
	at   time.Time
	run  func()
	done bool
}

type fakeClock struct {
	mu     sync.Mutex
	now    time.Time
	timers []*fakeTimer
}

func newClock() *fakeClock { return &fakeClock{now: time.UnixMilli(1798900000000)} }

func (c *fakeClock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.now
}

func (c *fakeClock) AfterFunc(d time.Duration, f func()) func() {
	c.mu.Lock()
	defer c.mu.Unlock()
	timer := &fakeTimer{at: c.now.Add(d), run: f}
	c.timers = append(c.timers, timer)
	return func() {
		c.mu.Lock()
		defer c.mu.Unlock()
		timer.done = true
	}
}

// advance moves the time and runs the timers that are due, on the calling goroutine.
func (c *fakeClock) advance(d time.Duration) {
	c.mu.Lock()
	c.now = c.now.Add(d)
	var due []*fakeTimer
	for _, timer := range c.timers {
		if !timer.done && !timer.at.After(c.now) {
			timer.done = true
			due = append(due, timer)
		}
	}
	c.mu.Unlock()
	for _, timer := range due {
		timer.run()
	}
}

type fakeStore struct {
	mu      sync.Mutex
	saved   *Saved
	writes  []Snapshot
	cleared int
	closes  int
	reads   int
	failure error
	block   chan struct{}
}

func (s *fakeStore) Read(context.Context) (Saved, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.reads++
	if s.saved == nil {
		return Saved{}, false
	}
	return *s.saved, true
}

func (s *fakeStore) Write(_ context.Context, snapshot Snapshot) error {
	if s.block != nil {
		<-s.block
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.failure != nil {
		return s.failure
	}
	s.writes = append(s.writes, snapshot)
	return nil
}

func (s *fakeStore) Clear(context.Context) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.cleared++
	s.saved = nil
}

func (s *fakeStore) Close() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.closes++
	return nil
}

func (s *fakeStore) count() (writes, cleared int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.writes), s.cleared
}

// records collects what is logged.
type records struct {
	mu   sync.Mutex
	text strings.Builder
}

func (r *records) Write(p []byte) (int, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.text.Write(p)
}

func (r *records) String() string {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.text.String()
}

func logger() (*slog.Logger, *records) {
	r := &records{}
	return slog.New(slog.NewTextHandler(r, &slog.HandlerOptions{Level: slog.LevelDebug})), r
}

func build(t testing.TB, options Options) *Provider {
	t.Helper()
	if options.Address == "" {
		options.Address = "127.0.0.1:1"
	}
	if options.Key == "" {
		options.Key = "server-key"
	}
	p, err := New(options)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(p.Shutdown)
	return p
}

// started is a provider with flags from a fake source.
func started(t testing.TB, flags string, change ...func(*Options)) *Provider {
	t.Helper()
	source := newSource()
	source.first = &Snapshot{Flags: flags}
	options := Options{Source: source}
	for _, c := range change {
		c(&options)
	}
	p := build(t, options)
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	expect(t, p, of.ProviderReady)
	return p
}

// expect reads the next event of the provider.
func expect(t testing.TB, p *Provider, kind of.EventType) of.Event {
	t.Helper()
	select {
	case event := <-p.EventChannel():
		if event.EventType != kind {
			t.Fatalf("got %s %v, want %s", event.EventType, event.ProviderEventDetails, kind)
		}
		return event
	case <-time.After(10 * time.Second):
		t.Fatalf("no %s", kind)
		return of.Event{}
	}
}

func quiet(t testing.TB, p *Provider) {
	t.Helper()
	select {
	case event := <-p.EventChannel():
		t.Fatalf("got %s %v, want nothing", event.EventType, event.ProviderEventDetails)
	case <-time.After(150 * time.Millisecond):
	}
}

func until(t testing.TB, check func() bool) {
	t.Helper()
	for end := time.Now().Add(15 * time.Second); time.Now().Before(end); time.Sleep(5 * time.Millisecond) {
		if check() {
			return
		}
	}
	t.Fatal("nothing happened")
}

func codeOf(err error) of.ErrorCode {
	var failure *of.ProviderInitError
	if errors.As(err, &failure) {
		return failure.ErrorCode
	}
	return ""
}

// client sets the provider in an API of its own.
func client(t testing.TB, p *Provider) (*of.Client, *of.EvaluationAPI, error) {
	t.Helper()
	api := isolated.NewAPI()
	t.Cleanup(func() { _ = api.Shutdown(context.Background()) })
	err := api.SetProviderAndWait(context.Background(), p)
	return api.NewClient(), api, err
}

func slogDiscard() *slog.Logger { return slog.New(slog.DiscardHandler) }
