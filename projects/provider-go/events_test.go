package biatec

import (
	"context"
	"encoding/json"
	"io"
	"math"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/telemetry"
)

type batch struct {
	Exposures []map[string]any
	Metrics   []map[string]any
}

type sink struct {
	*httptest.Server
	mu      sync.Mutex
	batches []batch
	status  int
	auth    string
}

func newSink(t *testing.T) *sink {
	s := &sink{status: 202}
	s.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		s.mu.Lock()
		defer s.mu.Unlock()
		var got batch
		if err := json.Unmarshal(body, &got); err != nil || r.URL.Path != "/v1/events" || len(body) > 256<<10 {
			t.Error(err, r.URL.Path, len(body))
		}
		s.auth = r.Header.Get("Authorization")
		if s.status == 202 {
			s.batches = append(s.batches, got)
		}
		w.WriteHeader(s.status)
	}))
	t.Cleanup(s.Close)
	return s
}

func (s *sink) set(status int) { s.mu.Lock(); s.status = status; s.mu.Unlock() }

func (s *sink) all() (all batch) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, b := range s.batches {
		all.Exposures = append(all.Exposures, b.Exposures...)
		all.Metrics = append(all.Metrics, b.Metrics...)
	}
	return all
}

const experimentFlags = `{"flags":{
 "inprocess":{"state":"ENABLED","variants":{"on":true},"defaultVariant":"on","metadata":{"biatecExposure":true,"biatecMeasurement":"step-1"}},
 "decided":{"state":"ENABLED","variants":{"on":true},"defaultVariant":"on","metadata":{"experiment":"exp-1"}},
 "plain":{"state":"ENABLED","variants":{"on":true},"defaultVariant":"on"}}}`

func TestExposuresAndTracking(t *testing.T) {
	s := newSink(t)
	clock := newClock()
	p := started(t, experimentFlags, func(o *Options) { o.URL, o.Key, o.Clock = s.URL+"/", " server-key\n", clock })
	c, _, err := client(t, p)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	user := of.NewEvaluationContext("user-1", map[string]any{"plan": "pro", "at": time.UnixMilli(0)})
	for range 2 {
		for _, flag := range []string{"inprocess", "decided", "plain"} {
			c.Boolean(ctx, flag, false, user)
		}
	}
	// Without a targeting key nobody was served; as an attribute it is one.
	c.Boolean(ctx, "decided", false, of.NewTargetlessEvaluationContext(nil))
	c.Boolean(ctx, "decided", false, of.NewTargetlessEvaluationContext(map[string]any{of.TargetingKey: "user-2"}))
	// Another context is another try, at most three times.
	for i := range 6 {
		c.Boolean(ctx, "inprocess", false, of.NewEvaluationContext("user-3", map[string]any{"n": i}))
	}
	// A context that is too large is counted and not sent.
	c.Boolean(ctx, "inprocess", false, of.NewEvaluationContext("user-4", map[string]any{"x": strings.Repeat("x", 9000)}))

	c.Track(ctx, "purchase", user, of.NewTrackingEventDetails(49.9).Add("currency", "EUR").Add("items", 3).Add("list", []any{map[string]any{"a": nil}}))
	c.Track(ctx, "visit", user, of.TrackingEventDetails{})
	c.Track(ctx, "zero", user, of.NewTrackingEventDetails(0))
	c.Track(ctx, "nobody", of.NewTargetlessEvaluationContext(nil), of.TrackingEventDetails{})
	c.Track(ctx, "", user, of.TrackingEventDetails{})
	c.Track(ctx, strings.Repeat("n", 101), user, of.TrackingEventDetails{})
	c.Track(ctx, "nul\x00", user, of.TrackingEventDetails{})
	c.Track(ctx, "huge", user, of.NewTrackingEventDetails(2e15))
	c.Track(ctx, "nan", user, of.NewTrackingEventDetails(math.NaN()))
	deep := map[string]any{"a": map[string]any{"b": map[string]any{"c": map[string]any{"d": map[string]any{"e": 1}}}}}
	many := of.NewTrackingEventDetails(1)
	for i := range 21 {
		many = many.Add(strings.Repeat("f", i+1), 1)
	}
	for _, details := range []of.TrackingEventDetails{
		many,
		of.NewTrackingEventDetails(1).Add("deep", deep),
		of.NewTrackingEventDetails(1).Add("list", []any{[]any{[]any{[]any{[]any{1}}}}}),
		of.NewTrackingEventDetails(1).Add(strings.Repeat("ž", 51), 1),
		of.NewTrackingEventDetails(1).Add("big", strings.Repeat("x", 2040)),
		of.NewTrackingEventDetails(1).Add("nul", "\x00"),
		of.NewTrackingEventDetails(1).Add("half", "\xed\xa0\x80"),
		of.NewTrackingEventDetails(1).Add("in", map[string]any{"\x00": 1}),
		of.NewTrackingEventDetails(1).Add("struct", struct{ A string }{"\x00"}),
		of.NewTrackingEventDetails(1).Add("bad", failing{}),
	} {
		c.Track(ctx, "beyond", user, details)
	}
	collector := p.run.collector.(*events)
	if collector.dropped != 1 || collector.droppedFields != 10 {
		t.Fatal(collector.dropped, collector.droppedFields)
	}
	clock.advance(5 * time.Second)
	got := s.all()
	if len(got.Exposures) != 6 || len(got.Metrics) != 13 || s.auth != "Bearer server-key" {
		t.Fatal(len(got.Exposures), len(got.Metrics), s.auth, got.Exposures)
	}
	first := got.Exposures[0]
	if first["flag"] != "inprocess" || first["variant"] != "on" || first["targetingKey"] != "user-1" ||
		first["context"].(map[string]any)["plan"] != "pro" || first["context"].(map[string]any)["at"] != "1970-01-01T00:00:00.000Z" {
		t.Fatal(first)
	}
	if _, has := got.Exposures[1]["context"]; has {
		t.Fatal("the edge has decided")
	}
	purchase := got.Metrics[0]
	if purchase["value"] != 49.9 || purchase["fields"].(map[string]any)["items"] != 3.0 || got.Metrics[1]["value"] != 1.0 || got.Metrics[2]["value"] != 0.0 {
		t.Fatal(got.Metrics[:3])
	}
	if _, has := got.Metrics[3]["fields"]; has {
		t.Fatal("beyond the limits")
	}
	// Delivered on shutdown, by the timer no more.
	c.Track(ctx, "last", user, of.TrackingEventDetails{})
	p.Shutdown()
	clock.advance(time.Hour)
	if len(s.all().Metrics) != 14 {
		t.Fatal("not delivered on close")
	}
}

func TestDeliveryIsRetriedAndOrdered(t *testing.T) {
	s := newSink(t)
	clock := newClock()
	e := newEvents(eventsOptions{url: s.URL, key: "k", clock: clock})
	exposure := func(i int, flags of.FlagMetadata) {
		hook := of.NewHookContext("f", of.Boolean, false, of.NewClientMetadata(""), of.Metadata{}, of.NewEvaluationContext("u"+strings.Repeat("x", i), nil))
		e.Exposure(hook, of.InterfaceEvaluationDetails{EvaluationDetails: of.EvaluationDetails{FlagKey: "f", ResolutionDetail: of.ResolutionDetail{Variant: "v", FlagMetadata: flags}}})
	}
	for i := range 120 {
		exposure(i, of.FlagMetadata{"biatecExposure": true})
		e.Track("m", "u", 1, nil)
	}
	for _, status := range []int{500, 429} {
		s.set(status)
		e.flush(context.Background())
		if len(e.exposures) != 120 || len(e.metrics) != 120 || e.queuedContexts != 120 {
			t.Fatal(status, len(e.exposures), len(e.metrics), e.queuedContexts)
		}
	}
	s.set(202)
	clock.advance(5 * time.Second)
	// At most 50 with a context in a request, and a metric not before the exposure before it.
	exposed, measured := 0, 0
	for _, b := range s.batches {
		if len(b.Exposures) > 50 {
			t.Fatal(len(b.Exposures))
		}
		exposed += len(b.Exposures)
		measured += len(b.Metrics)
		if measured > exposed {
			t.Fatal("a metric overtook an exposure", exposed, measured)
		}
	}
	if exposed != 120 || measured != 120 || e.queuedContexts != 0 {
		t.Fatal(exposed, measured)
	}
	// Any other status: dropped.
	s.set(400)
	e.Track("m", "u", 1, nil)
	e.flush(context.Background())
	if len(e.metrics) != 0 {
		t.Fatal("kept")
	}
	e.url = "http://127.0.0.1:1"
	e.Track("m", "u", 1, nil)
	e.flush(context.Background())
	if len(e.metrics) != 1 {
		t.Fatal("a network error keeps them")
	}
	e.url = "::"
	e.flush(context.Background())
	cancelled, cancel := context.WithCancel(context.Background())
	cancel()
	if e.Close(cancelled) == nil {
		t.Fatal("cancelled")
	}
}

func TestQueuesAreBounded(t *testing.T) {
	e := newEvents(eventsOptions{url: "http://127.0.0.1:1", key: "k", clock: newClock(), interval: time.Hour})
	hook := func(i int) of.HookContext {
		return of.NewHookContext("f", of.Boolean, false, of.NewClientMetadata(""), of.Metadata{}, of.NewEvaluationContext(strings.Repeat("u", 1+i%100)+string(rune(0x100+i)), nil))
	}
	details := func(flags of.FlagMetadata) of.InterfaceEvaluationDetails {
		return of.InterfaceEvaluationDetails{EvaluationDetails: of.EvaluationDetails{FlagKey: "f", ResolutionDetail: of.ResolutionDetail{Variant: "v", FlagMetadata: flags}}}
	}
	for i := range maxQueue + 10 {
		e.Exposure(hook(i), details(of.FlagMetadata{"experiment": "x"}))
		e.Track("m", "u", 1, nil)
	}
	if len(e.exposures) != maxQueue || len(e.metrics) != maxQueue || len(e.seen) > maxQueue {
		t.Fatal(len(e.exposures), len(e.metrics), len(e.seen))
	}
	e.exposures = nil
	for i := range maxQueuedContexts + 10 {
		e.Exposure(hook(20_000+i), details(of.FlagMetadata{"biatecExposure": true}))
	}
	if e.queuedContexts != maxQueuedContexts {
		t.Fatal(e.queuedContexts)
	}
	e.queuedContexts = 0
	e.tries = map[string]int{}
	for i := range maxQueue {
		e.tries[string(rune(0x100+i))] = 1
	}
	e.Exposure(hook(50_000), details(of.FlagMetadata{"biatecExposure": true}))
	if len(e.tries) != 1 {
		t.Fatal(len(e.tries))
	}
	e.Exposure(of.NewHookContext("f", of.Boolean, false, of.NewClientMetadata(""), of.Metadata{}, of.NewEvaluationContext("u", map[string]any{"f": failing{}})), details(of.FlagMetadata{"biatecExposure": true}))
	if e.dropped != 1 {
		t.Fatal(e.dropped)
	}
}

func TestEventsWithoutURL(t *testing.T) {
	log, text := logger()
	p := started(t, experimentFlags, func(o *Options) { o.Logger = log })
	c, _, err := client(t, p)
	if err != nil {
		t.Fatal(err)
	}
	c.Boolean(context.Background(), "inprocess", false, of.NewEvaluationContext("u", nil))
	c.Track(context.Background(), "m", of.NewEvaluationContext("u", nil), of.TrackingEventDetails{})
	if strings.Count(text.String(), "option URL is not set") != 1 {
		t.Fatal(text)
	}
}

type panicking struct{ Collector }

func TestTrackDoesNotPanic(t *testing.T) {
	p := started(t, experimentFlags, func(o *Options) { o.Collector = func() Collector { return panicking{} } })
	p.Track(context.Background(), "m", of.NewEvaluationContext("u", nil), of.TrackingEventDetails{})
	p.run.collector = nil
}

func TestTelemetryHook(t *testing.T) {
	var got []telemetry.EvaluationEvent
	emit := func(_ context.Context, e telemetry.EvaluationEvent) { got = append(got, e) }
	p := started(t, simpleFlags)
	c, _, err := client(t, p)
	if err != nil {
		t.Fatal(err)
	}
	c.AddHooks(TelemetryHook(emit, TelemetryOptions{}), TelemetryHook(emit, TelemetryOptions{ExcludeValue: true, ExcludeContextID: true}))
	c.Boolean(context.Background(), "none", false, of.NewEvaluationContext("u", nil))
	// Finally runs backwards.
	without, with := got[0].Attributes, got[1].Attributes
	if with[telemetry.ResultValueKey] != false || with[telemetry.ContextIDKey] != "u" || with[telemetry.VersionKey] == nil || with[telemetry.FlagSetIDKey] != "shop" {
		t.Fatal(with)
	}
	if _, ok := without[telemetry.ResultValueKey]; ok || without[telemetry.ContextIDKey] != nil {
		t.Fatal(without)
	}
}

func TestForMultiProvider(t *testing.T) {
	s := newSink(t)
	source := newSource()
	source.first = &Snapshot{Flags: strings.Replace(simpleFlags, `"metadata":{"flagSetId"`, `"metadata":{"biatecExposure":true,"flagSetId"`, 1), Context: map[string]any{"region": "eu"}}
	p := build(t, Options{Source: source, URL: s.URL})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	m := ForMultiProvider(p)
	if len(m.Hooks()) != 0 || m.Metadata().Name != Name {
		t.Fatal(m.Hooks())
	}
	ctx := context.Background()
	flat := of.FlattenedContext{of.TargetingKey: "u", "region": "us"}
	m.BooleanEvaluation(ctx, "on", false, flat)
	if got := m.StringEvaluation(ctx, "text", "", flat); got.Value != "B" || flat["region"] != "us" {
		t.Fatal(got.Value, flat)
	}
	m.IntEvaluation(ctx, "int", 0, flat)
	m.FloatEvaluation(ctx, "fraction", 0, flat)
	m.ObjectEvaluation(ctx, "object", nil, flat)
	// An error is not an exposure.
	m.BooleanEvaluation(ctx, "missing", false, flat)
	p.Shutdown()
	got := s.all().Exposures
	if len(got) != 5 || got[0]["context"].(map[string]any)["region"] != "eu" {
		t.Fatal(got)
	}
}
