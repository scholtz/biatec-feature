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
