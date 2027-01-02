package biatec

// Failures that must not hang, lose other events or leave something behind.

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
)

// half of a surrogate pair, which the edge cannot read.
const half = "\xed\xa0\x80"

func TestATextThatCannotBeReadDoesNotStopTheOtherEvents(t *testing.T) {
	s := newSink(t)
	clock := newClock()
	p := started(t, experimentFlags, func(o *Options) { o.URL, o.Key, o.Clock = s.URL, "server-key", clock })
	c, _, err := client(t, p)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	// Bytes that are no UTF-8 are evaluated, and would not name the unit that was served.
	bad := of.NewEvaluationContext("user-\xff", nil)
	c.Boolean(ctx, "decided", false, bad)
	c.Track(ctx, "visit", bad, of.TrackingEventDetails{})
	// Half of a surrogate pair reaches track without an evaluation.
	c.Track(ctx, "visit", of.NewEvaluationContext("user-"+half, nil), of.TrackingEventDetails{})
	good := of.NewEvaluationContext("user-3", nil)
	c.Boolean(ctx, "decided", false, good)
	c.Track(ctx, "visit", good, of.TrackingEventDetails{})
	clock.advance(5 * time.Second)
	if got := s.all(); len(got.Exposures) != 1 || len(got.Metrics) != 1 {
		t.Fatal(got)
	}
	if got := p.EventLosses(); got != (EventLosses{Exposures: 1, Tracked: 2}) {
		t.Fatal(got)
	}
}

func TestAnExposureWithoutRoomIsReportedLater(t *testing.T) {
	e := newEvents(eventsOptions{url: "http://127.0.0.1:1", key: "k", clock: newClock()})
	hook := of.NewHookContext("flag", of.Boolean, false, of.NewClientMetadata(""), of.Metadata{}, of.NewEvaluationContext("user", nil))
	details := of.InterfaceEvaluationDetails{EvaluationDetails: of.EvaluationDetails{FlagKey: "flag", ResolutionDetail: of.ResolutionDetail{
		Variant: "on", FlagMetadata: of.FlagMetadata{"experiment": "exp"},
	}}}
	e.exposures = make([]event, maxQueue)
	e.Exposure(hook, details)
	if len(e.seen) != 0 {
		t.Fatal("remembered without being queued")
	}
	e.exposures = nil
	e.Exposure(hook, details)
	if len(e.exposures) != 1 {
		t.Fatal(len(e.exposures))
	}
}

type slowStore struct {
	wait    chan struct{}
	cleared atomic.Bool
}

func (s *slowStore) Read(context.Context) (Saved, bool)    { return Saved{}, false }
func (s *slowStore) Write(context.Context, Snapshot) error { return nil }
func (s *slowStore) Close() error                          { return nil }
func (s *slowStore) Clear(context.Context) {
	<-s.wait
	s.cleared.Store(true)
}

func TestARefusedStartHasDeletedTheCopy(t *testing.T) {
	store := &slowStore{wait: make(chan struct{})}
	source := newSource()
	source.fail = &Failure{Refused: true, Message: "unknown key"}
	p := build(t, Options{Source: source, Store: store})
	go func() { time.Sleep(100 * time.Millisecond); close(store.wait) }()
	if err := p.Init(of.EvaluationContext{}); err == nil || !store.cleared.Load() {
		t.Fatal(err, store.cleared.Load())
	}

	// A store that does not answer does not hold Init.
	stuck := &slowStore{wait: make(chan struct{})}
	defer close(stuck.wait)
	p = build(t, Options{Source: source, Store: stuck, CloseTimeout: 50 * time.Millisecond})
	if err := p.Init(of.EvaluationContext{}); err == nil || stuck.cleared.Load() {
		t.Fatal(err)
	}
}

func TestAStartAfterAFailedOneSaysHowItIsNow(t *testing.T) {
	source := newSource()
	source.fail = &Failure{Refused: true, Message: "the organization is blocked"}
	p := build(t, Options{Source: source})
	var failure *of.ProviderInitError
	if err := p.Init(of.EvaluationContext{}); !errors.As(err, &failure) {
		t.Fatal(err)
	}
	(<-source.opened).Snapshot(Snapshot{Flags: simpleFlags})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
}

func TestACopyFromNoTimeIsNoCopy(t *testing.T) {
	for _, savedAt := range []string{"1e300", "-1e300", "1e400", "99999999999999999999"} {
		number := json.Number(savedAt)
		flags := simpleFlags
		if _, ok := (content{ID: "id", Flags: &flags, SavedAt: &number}).saved("id"); ok {
			t.Fatal(savedAt)
		}
	}
}

func TestNestedReferencesAreWalkedOnce(t *testing.T) {
	// Each evaluator refers to the next one twice: a walk of every path would take 2^200 steps.
	var document strings.Builder
	document.WriteString(`{"flags":{"pure":{"targeting":{"$ref":"e0"}},"timed":{"targeting":{"$ref":"t"}},
	 "broken":{"targeting":{"now":[]}}},"$evaluators":{"t":{"if":[{"$ref":"e0"},{"var":"$flagd.timestamp"},null]},`)
	for i := range 200 {
		fmt.Fprintf(&document, `"e%d":{"or":[{"$ref":"e%d"},{"$ref":"e%d"}]},`, i, i+1, i+1)
	}
	document.WriteString(`"e200":{"or":[{"$ref":"e0"},true]}}}`)
	got := timeDependent([]byte(document.String()), map[string]string{"broken": "why"})
	if len(got) != 1 || !got["timed"] {
		t.Fatal(got)
	}
}

func TestTheTimeIsNotLookedAtWithoutACache(t *testing.T) {
	p := started(t, simpleFlags)
	p.BooleanEvaluation(context.Background(), "on", false, nil)
	if p.run.set.timedFlags != nil {
		t.Fatal("walked without a cache")
	}
}

func TestTheSystemCertificatesWithoutOwnRoots(t *testing.T) {
	config, err := (&TLSOptions{}).config()
	if err != nil || config.RootCAs != nil || config.InsecureSkipVerify {
		t.Fatal(config, err)
	}
}

func TestAnEngineStaysBrokenUntilItLoadsAgain(t *testing.T) {
	e := newEngine()
	defer e.close()
	set, err := e.load([]byte(simpleFlags))
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range e.slots {
		s.drop()
	}
	create := e.create
	e.create = func() (*instance, error) { return nil, errors.New("no memory") }
	request := []byte(`{"flag":"on","now":1,"context":{}}`)
	for range 2 {
		if _, err := e.evaluate(set, request); err == nil {
			t.Fatal("answered without an instance")
		}
	}
	e.create = create
	if answer, err := e.evaluate(set, request); err != nil || !strings.Contains(string(answer), `"value":true`) {
		t.Fatal(string(answer), err)
	}
}

// stalled is a Redis whose Set arrives late, whatever its context says.
type stalled struct {
	*fakeRedis
	release chan struct{}
	arrived chan struct{}
	closed  atomic.Bool
}

func (s *stalled) Set(ctx context.Context, key, value string, ttl time.Duration) error {
	<-s.release
	defer close(s.arrived)
	return s.fakeRedis.Set(ctx, key, value, ttl)
}

func (s *stalled) Del(ctx context.Context, key string) error {
	if s.closed.Load() {
		return errors.New("closed")
	}
	return s.fakeRedis.Del(ctx, key)
}

func (s *stalled) Close() error { s.closed.Store(true); return nil }

func TestAWriteThatArrivesAfterTheDeletionIsDeletedAgain(t *testing.T) {
	ctx := context.Background()
	for _, shutDown := range []bool{false, true} {
		server := &fakeRedis{}
		first := &stalled{fakeRedis: server, release: make(chan struct{}), arrived: make(chan struct{})}
		connections := 0
		options := RedisOptions{Timeout: 20 * time.Millisecond, Connect: func() (RedisClient, error) {
			if connections++; connections == 1 {
				return first, nil
			}
			return closingRedis{server}, nil
		}}
		id := strings.Repeat(fmt.Sprintf("%v-", shutDown), 20)
		store := newRedisCopy(options, id, "key", 0, systemClock{}, slogDiscard())
		if err := store.Write(ctx, Snapshot{Flags: "revoked"}); err == nil {
			t.Fatal("not given up")
		}
		store.Clear(ctx)
		if pendingDeletions.of(store.key) == nil {
			t.Fatal("forgotten while the write is under way")
		}
		if shutDown {
			_ = store.Close()
		}
		close(first.release)
		<-first.arrived
		deadline := time.Now().Add(5 * time.Second)
		for pendingDeletions.of(store.key) != nil && time.Now().Before(deadline) {
			time.Sleep(time.Millisecond)
		}
		server.mu.Lock()
		left := len(server.values)
		server.mu.Unlock()
		if left != 0 || pendingDeletions.of(store.key) != nil {
			t.Fatal(shutDown, left)
		}
		// The connection made to delete after the shutdown is closed again.
		if shutDown && (connections != 2 || server.closed != 1) {
			t.Fatal(connections, server.closed)
		}
	}
}

func TestAClosedCopyDoesNotConnectAgain(t *testing.T) {
	connections := 0
	store := newRedisCopy(RedisOptions{Connect: func() (RedisClient, error) {
		connections++
		return &fakeRedis{}, nil
	}}, strings.Repeat("closed--", 8), "key", 0, systemClock{}, slogDiscard())
	_ = store.Close()
	if _, ok := store.Read(context.Background()); ok || connections != 0 {
		t.Fatal(connections)
	}
}

func TestADeletionIsSharedByAllClientsOfACopy(t *testing.T) {
	ctx := context.Background()
	id := strings.Repeat("shared--", 8)
	broken := &fakeRedis{delErr: errors.New("del")}
	newRedisCopy(RedisOptions{Client: broken}, id, "key", 0, systemClock{}, slogDiscard()).Clear(ctx)
	other := &fakeRedis{values: map[string]string{defaultRedisPrefix + id: "old"}}
	store := newRedisCopy(RedisOptions{Client: other}, id, "key", 0, systemClock{}, slogDiscard())
	if _, ok := store.Read(ctx); ok || len(other.values) != 0 {
		t.Fatal("not deleted before it was read")
	}
}

type marshals string

func (m marshals) MarshalJSON() ([]byte, error) { return []byte(m), nil }

func TestWhatTheApplicationMarshalsIsChecked(t *testing.T) {
	for text, want := range map[string]bool{
		`"\ud83d\ude00"`: true, `"\\ud800"`: true, `"\n\u0041"`: true, `{"a":[1,"x"]}`: true,
		`"\ud800"`: false, `"\udc00"`: false, `"\ud800\u0041"`: false, `"\ud800x"`: false,
		`{"\udfff":1}`: false, "\"\xff\"": false, `1e400`: false,
	} {
		if parses([]byte(text)) != want {
			t.Error(text)
		}
	}
	s := newSink(t)
	clock := newClock()
	var lost losses
	e := newEvents(eventsOptions{url: s.URL, key: "k", clock: clock, losses: &lost})
	for i, bad := range []marshals{`"\ud800"`, `{"\udc00":1}`, `1e400`} {
		user := fmt.Sprint("user-", i)
		hook := of.NewHookContext("flag", of.Boolean, false, of.NewClientMetadata(""), of.Metadata{},
			of.NewEvaluationContext(user, map[string]any{"x": bad}))
		e.Exposure(hook, of.InterfaceEvaluationDetails{EvaluationDetails: of.EvaluationDetails{FlagKey: "flag",
			ResolutionDetail: of.ResolutionDetail{Variant: "on", FlagMetadata: of.FlagMetadata{"biatecExposure": true}}}})
		e.Track("visit", user, 1, map[string]any{"x": bad})
	}
	e.flush(context.Background())
	got := s.all()
	if len(got.Exposures) != 0 || len(got.Metrics) != 3 || lost.exposures.Load() != 3 || lost.fields.Load() != 3 {
		t.Fatal(got, lost.exposures.Load(), lost.fields.Load())
	}
	_ = e.Close(context.Background())
}

func TestEvaluationsDoNotWaitForALoad(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags}
	p := build(t, Options{Source: source})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	listener := <-source.opened
	engine := p.run.engine
	// A load that takes long: the loader is not free.
	engine.loader.mu.Lock()
	loaded := make(chan struct{})
	go func() {
		listener.Snapshot(Snapshot{Flags: otherFlags})
		close(loaded)
	}()
	time.Sleep(20 * time.Millisecond)
	answered := make(chan bool)
	go func() { answered <- p.BooleanEvaluation(context.Background(), "on", false, nil).Value }()
	select {
	case value := <-answered:
		if !value {
			t.Fatal("not the flags before")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("the evaluation waits for the load")
	}
	engine.loader.mu.Unlock()
	<-loaded
	if p.BooleanEvaluation(context.Background(), "on", true, nil).Value {
		t.Fatal("not the new flags")
	}
	// The instance that loaded them serves the evaluations.
	if engine.slots[0].loaded != engine.current.Load() {
		t.Fatal("loaded twice")
	}
}

type keptStore struct{ reads atomic.Int32 }

func (s *keptStore) Read(context.Context) (Saved, bool) {
	s.reads.Add(1)
	return Saved{Snapshot: Snapshot{Flags: simpleFlags}, SavedAt: time.Now()}, true
}
func (s *keptStore) Write(context.Context, Snapshot) error { return nil }
func (s *keptStore) Clear(context.Context)                 {}
func (s *keptStore) Close() error                          { return nil }

func TestFlagsThatCannotBeReadDoNotStartFromTheCopy(t *testing.T) {
	store := &keptStore{}
	source := newSource()
	source.first = &Snapshot{Flags: "nonsense"}
	p := build(t, Options{Source: source, Store: store, ConnectTimeout: 50 * time.Millisecond})
	err := p.Init(of.EvaluationContext{})
	if err == nil || !strings.Contains(err.Error(), "cannot be read") {
		t.Fatal(err)
	}
	if got := p.BooleanEvaluation(context.Background(), "on", false, nil); got.Value {
		t.Fatal("the flags of the copy are used")
	}

	// Once the edge cannot be reached, the copy is what there is.
	source = newSource()
	source.first = &Snapshot{Flags: "nonsense"}
	source.fail = &Failure{Message: "no route"}
	p = build(t, Options{Source: source, Store: store})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
}
