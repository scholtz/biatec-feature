package biatec

import (
	"context"
	"errors"
	"math"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
)

func eval(region string) of.EvaluationContext {
	return of.NewEvaluationContext("user-1", map[string]any{"region": region})
}

func TestOptions(t *testing.T) {
	negative := -1
	for name, options := range map[string]Options{
		"neither":     {Copy: &CopyOptions{}},
		"both":        {Copy: &CopyOptions{Directory: "d", Redis: &RedisOptions{}}},
		"no client":   {Copy: &CopyOptions{Redis: &RedisOptions{}}},
		"two clients": {Copy: &CopyOptions{Redis: &RedisOptions{Client: &fakeRedis{}, Connect: func() (RedisClient, error) { return nil, nil }}}},
		"cache size":  {Cache: &CacheOptions{Max: &negative}},
	} {
		if _, err := New(options); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
	p := build(t, Options{})
	if p.Metadata().Name != "Biatec Feature" || len(p.Hooks()) != 2 {
		t.Fatal(p.Metadata())
	}
}

func TestTypedEvaluations(t *testing.T) {
	p := started(t, simpleFlags)
	ctx := context.Background()
	flat := of.FlattenedContext{of.TargetingKey: "u"}

	boolean := p.BooleanEvaluation(ctx, "on", false, flat)
	if !boolean.Value || boolean.Reason != of.StaticReason || boolean.Variant != "yes" || boolean.Error() != nil {
		t.Fatalf("%+v", boolean)
	}
	if v, _ := boolean.FlagMetadata.GetString("version"); len(v) != 16 || boolean.FlagMetadata["flagSetId"] != "shop" || boolean.FlagMetadata["owner"] != "me" {
		t.Fatal(boolean.FlagMetadata)
	}
	if got := p.IntEvaluation(ctx, "int", 0, flat); got.Value != 2 {
		t.Fatalf("a number without a fraction is an integer: %+v", got)
	}
	if got := p.FloatEvaluation(ctx, "int", 0, flat); got.Value != 2 {
		t.Fatalf("%+v", got)
	}
	if got := p.IntEvaluation(ctx, "fraction", 7, flat); got.Value != 7 || got.ResolutionDetail().ErrorCode != of.TypeMismatchCode {
		t.Fatalf("a fraction is not cut: %+v", got)
	}
	if got := p.FloatEvaluation(ctx, "fraction", 0, flat); got.Value != 1.5 {
		t.Fatalf("%+v", got)
	}
	object := p.ObjectEvaluation(ctx, "object", nil, flat)
	if !reflect.DeepEqual(object.Value, map[string]any{"n": float64(1), "list": []any{1.5, "x"}}) {
		t.Fatalf("%#v", object.Value)
	}
	for name, detail := range map[string]of.ProviderResolutionDetail{
		"list":    p.ObjectEvaluation(ctx, "list", nil, flat).ProviderResolutionDetail,
		"boolean": p.StringEvaluation(ctx, "on", "", flat).ProviderResolutionDetail,
		"float":   p.FloatEvaluation(ctx, "text", 0, flat).ProviderResolutionDetail,
	} {
		if detail.ResolutionDetail().ErrorCode != of.TypeMismatchCode || detail.Reason != of.ErrorReason {
			t.Errorf("%s: %+v", name, detail)
		}
	}
	if got := p.BooleanEvaluation(ctx, "missing", true, flat); !got.Value || got.ResolutionDetail().ErrorCode != of.FlagNotFoundCode {
		t.Fatalf("%+v", got)
	}
	if got := p.BooleanEvaluation(ctx, "off", false, flat); got.Value || got.Reason != of.DisabledReason || got.Variant != "" || got.Error() != nil {
		t.Fatalf("%+v", got)
	}
	if got := p.BooleanEvaluation(ctx, "none", true, flat); !got.Value || got.Reason != of.DefaultReason {
		t.Fatalf("%+v", got)
	}
	if got := p.BooleanEvaluation(ctx, "broken", false, nil); got.ResolutionDetail().ErrorCode != of.ParseErrorCode {
		t.Fatalf("%+v", got)
	}
	// Integers of 64 bits stay exact.
	big := started(t, strings.Replace(simpleFlags, `"defaultVariant":"a"},
 "fraction"`, `"defaultVariant":"big"},
 "fraction"`, 1))
	if got := big.IntEvaluation(ctx, "int", 0, flat); got.Value != 9007199254740993 {
		t.Fatalf("%+v", got)
	}
}

func TestContextIsWritten(t *testing.T) {
	p := started(t, simpleFlags)
	ctx := context.Background()
	at := time.Date(2027, 1, 2, 16, 4, 5, 0, time.FixedZone("cet", 3600))
	for name, when := range map[string]any{"value": at, "pointer": &at} {
		flat := of.FlattenedContext{"at": map[string]any{"when": when}, "nan": math.NaN(), "inf": float32(math.Inf(1)), "f": func() {}}
		if got := p.StringEvaluation(ctx, "date", "", flat); got.Value != "then" {
			t.Fatalf("%s: %+v", name, got)
		}
	}
	type typedMap map[string]any
	if got := p.StringEvaluation(ctx, "date", "", of.FlattenedContext{"at": typedMap{"when": at}, "list": []string{"a"}, "struct": struct{ A int }{1}, "nil": (*time.Time)(nil)}); got.Value != "then" {
		t.Fatalf("%+v", got)
	}
	circle := map[string]any{}
	circle["self"] = circle
	list := []any{nil}
	list[0] = list
	for name, value := range map[string]any{"map": circle, "list": list, "typed": typedMap(circle), "marshal": failing{}} {
		got := p.StringEvaluation(ctx, "date", "fallback", of.FlattenedContext{"x": value})
		if got.Value != "fallback" || got.ResolutionDetail().ErrorCode != of.GeneralCode {
			t.Errorf("%s: %+v", name, got)
		}
	}
	// Larger than the engine takes: an error, and the next evaluation works.
	large := p.StringEvaluation(ctx, "date", "fallback", of.FlattenedContext{"x": strings.Repeat("x", 5<<20)})
	if large.ResolutionDetail().ErrorCode != of.GeneralCode || p.StringEvaluation(ctx, "text", "", nil).Value != "A" {
		t.Fatalf("%+v", large)
	}
}

type failing struct{}

func (failing) MarshalJSON() ([]byte, error) { return nil, errors.New("no") }

func TestStartFromEdge(t *testing.T) {
	source := newSource()
	p := build(t, Options{Source: source})
	// Not initialized.
	if got := p.BooleanEvaluation(context.Background(), "on", false, nil); got.ResolutionDetail().ErrorCode != of.ProviderNotReadyCode {
		t.Fatalf("%+v", got)
	}
	result := make(chan error)
	go func() { result <- p.Init(of.EvaluationContext{}) }()
	listener := <-source.opened
	if got := p.BooleanEvaluation(context.Background(), "on", false, nil); got.ResolutionDetail().ErrorCode != of.ProviderNotReadyCode {
		t.Fatalf("under way: %+v", got)
	}
	listener.Snapshot(Snapshot{Flags: simpleFlags, Context: map[string]any{"region": "eu", of.TargetingKey: "edge"}})
	// A second snapshot before Init has returned: its event comes after READY.
	listener.Snapshot(Snapshot{Flags: otherFlags})
	if err := <-result; err != nil {
		t.Fatal(err)
	}
	expect(t, p, of.ProviderReady)
	changed := expect(t, p, of.ProviderConfigChange)
	if len(changed.FlagChanges) < 5 {
		t.Fatal(changed.FlagChanges)
	}
	// The same flags again change nothing.
	listener.Snapshot(Snapshot{Flags: otherFlags})
	quiet(t, p)
	// What cannot be read leaves the flags before.
	listener.Snapshot(Snapshot{Flags: "not json"})
	listener.Snapshot(Snapshot{Flags: "{}"})
	if got := p.BooleanEvaluation(context.Background(), "on", true, nil); got.Value || got.Error() != nil {
		t.Fatalf("%+v", got)
	}
	// Initialized already.
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}

	listener.Failure(Failure{Message: "gone"})
	expect(t, p, of.ProviderStale)
	listener.Failure(Failure{Message: "still gone"})
	quiet(t, p)
	if got := p.BooleanEvaluation(context.Background(), "on", true, nil); got.Value {
		t.Fatal("the flags loaded are used while stale")
	}
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	expect(t, p, of.ProviderStale)
	listener.Snapshot(Snapshot{Flags: otherFlags})
	expect(t, p, of.ProviderReady)

	listener.Failure(Failure{Refused: true, Message: "blocked"})
	failed := expect(t, p, of.ProviderError)
	if failed.ErrorCode != of.GeneralCode || failed.Message != "blocked" {
		t.Fatal(failed)
	}
	listener.Failure(Failure{Refused: true, Message: "blocked"})
	quiet(t, p)
	if got := p.BooleanEvaluation(context.Background(), "on", true, nil); !got.Value || got.ResolutionDetail().ErrorCode != of.FlagNotFoundCode {
		t.Fatalf("refused drops the flags: %+v", got)
	}
	if err := p.Init(of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
		t.Fatal(err)
	}
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	expect(t, p, of.ProviderReady)
	expect(t, p, of.ProviderConfigChange)

	listener.Failure(Failure{Refused: true, Fatal: true, Message: "never"})
	if expect(t, p, of.ProviderError).ErrorCode != of.ProviderFatalCode {
		t.Fatal("fatal")
	}
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	listener.Failure(Failure{Message: "gone"})
	quiet(t, p)
	if got := p.BooleanEvaluation(context.Background(), "on", true, nil); got.ResolutionDetail().ErrorCode != of.ProviderFatalCode {
		t.Fatalf("%+v", got)
	}
	if err := p.Init(of.EvaluationContext{}); codeOf(err) != of.ProviderFatalCode {
		t.Fatal(err)
	}
	p.Shutdown()
	p.Shutdown()
	// What a closed run says changes nothing.
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	listener.Failure(Failure{Message: "gone"})
	quiet(t, p)
}

func TestStartFails(t *testing.T) {
	t.Run("unreachable", func(t *testing.T) {
		source, clock := newSource(), newClock()
		source.fail = &Failure{Message: "no route"}
		p := build(t, Options{Source: source, Clock: clock})
		result := make(chan error)
		go func() { result <- p.Init(of.EvaluationContext{}) }()
		listener := <-source.opened
		clock.advance(2 * time.Second)
		err := <-result
		if codeOf(err) != of.GeneralCode || !strings.Contains(err.Error(), "within 2s") {
			t.Fatal(err)
		}
		if expect(t, p, of.ProviderError).ErrorCode != of.GeneralCode {
			t.Fatal("code")
		}
		if got := p.BooleanEvaluation(context.Background(), "on", true, nil); got.ResolutionDetail().ErrorCode != of.FlagNotFoundCode {
			t.Fatalf("%+v", got)
		}
		listener.Snapshot(Snapshot{Flags: simpleFlags})
		expect(t, p, of.ProviderReady)
		expect(t, p, of.ProviderConfigChange)
	})
	for name, failure := range map[string]Failure{"refused": {Refused: true, Message: "no"}, "fatal": {Refused: true, Fatal: true, Message: "never"}} {
		t.Run(name, func(t *testing.T) {
			source := newSource()
			source.fail = &failure
			p := build(t, Options{Source: source})
			want := of.GeneralCode
			if failure.Fatal {
				want = of.ProviderFatalCode
			}
			if err := p.Init(of.EvaluationContext{}); codeOf(err) != want {
				t.Fatal(err)
			}
			if expect(t, p, of.ProviderError).ErrorCode != want {
				t.Fatal("code")
			}
		})
	}
	t.Run("given up", func(t *testing.T) {
		p := build(t, Options{Source: newSource(), ConnectTimeout: time.Hour})
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
		defer cancel()
		if err := p.InitWithContext(ctx, of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
			t.Fatal(err)
		}
		expect(t, p, of.ProviderError)
	})
	t.Run("shut down while starting", func(t *testing.T) {
		source := newSource()
		p := build(t, Options{Source: source, ConnectTimeout: time.Hour})
		result := make(chan error, 2)
		go func() { result <- p.Init(of.EvaluationContext{}) }()
		<-source.opened
		ctx, cancel := context.WithTimeout(context.Background(), time.Millisecond)
		defer cancel()
		// A second caller that gives up leaves the start as it is.
		if err := p.InitWithContext(ctx, of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
			t.Fatal(err)
		}
		p.Shutdown()
		if err := <-result; codeOf(err) != of.GeneralCode {
			t.Fatal(err)
		}
		expect(t, p, of.ProviderError)
	})
}

func TestStartFromCopy(t *testing.T) {
	saved := func(clock *fakeClock, age time.Duration, flags string) *Saved {
		return &Saved{Snapshot: Snapshot{Flags: flags, Context: map[string]any{"region": "eu"}}, SavedAt: clock.Now().Add(-age)}
	}
	t.Run("at once on a failed connection", func(t *testing.T) {
		source, clock := newSource(), newClock()
		source.fail = &Failure{Message: "no route"}
		store := &fakeStore{}
		store.saved = saved(clock, time.Hour, simpleFlags)
		p := build(t, Options{Source: source, Clock: clock, Store: store})
		if err := p.Init(of.EvaluationContext{}); err != nil {
			t.Fatal(err)
		}
		listener := <-source.opened
		expect(t, p, of.ProviderReady)
		expect(t, p, of.ProviderStale)
		client := p.StringEvaluation(context.Background(), "text", "", of.FlattenedContext{"region": "eu"})
		if client.Value != "B" || p.syncContext()["region"] != "eu" {
			t.Fatalf("%+v", client)
		}
		listener.Snapshot(Snapshot{Flags: otherFlags})
		expect(t, p, of.ProviderReady)
		expect(t, p, of.ProviderConfigChange)
		until(t, func() bool { writes, _ := store.count(); return writes == 1 })
		// A refusal deletes the copy.
		listener.Failure(Failure{Refused: true, Message: "no"})
		until(t, func() bool { _, cleared := store.count(); return cleared == 1 })
		p.Shutdown()
		if store.closes != 0 {
			t.Fatal("a store that was given is left open")
		}
	})
	for name, test := range map[string]struct {
		age    time.Duration
		flags  string
		usable bool
	}{
		"fresh":      {time.Minute, simpleFlags, true},
		"too old":    {2 * time.Hour, simpleFlags, false},
		"future":     {-2 * time.Minute, simpleFlags, false},
		"unreadable": {time.Minute, "nonsense", false},
	} {
		t.Run(name, func(t *testing.T) {
			source, clock := newSource(), newClock()
			store := &fakeStore{}
			store.saved = saved(clock, test.age, test.flags)
			p := build(t, Options{Source: source, Clock: clock, Store: store, Copy: &CopyOptions{Directory: t.TempDir(), MaxAge: time.Hour}})
			result := make(chan error)
			go func() { result <- p.Init(of.EvaluationContext{}) }()
			<-source.opened
			clock.advance(2 * time.Second)
			if err := <-result; (err == nil) != test.usable {
				t.Fatal(err)
			}
		})
	}
	t.Run("a read that found nothing is tried again", func(t *testing.T) {
		source, clock := newSource(), newClock()
		source.fail = &Failure{Message: "no route"}
		store := &fakeStore{}
		p := build(t, Options{Source: source, Clock: clock, Store: store})
		result := make(chan error)
		go func() { result <- p.Init(of.EvaluationContext{}) }()
		<-source.opened
		until(t, func() bool { store.mu.Lock(); defer store.mu.Unlock(); return store.reads == 1 })
		clock.advance(2 * time.Second)
		err := <-result
		if err == nil || store.reads != 2 || !strings.Contains(err.Error(), "no usable copy") {
			t.Fatal(err, store.reads)
		}
	})
}

func TestCopyIsWrittenWhenItChangesAndIsRefreshed(t *testing.T) {
	source, clock := newSource(), newClock()
	source.first = &Snapshot{Flags: simpleFlags}
	store := &fakeStore{}
	log, text := logger()
	p := build(t, Options{Source: source, Clock: clock, Store: store, Logger: log, Copy: &CopyOptions{Directory: "unused", MaxAge: 2 * time.Second}})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	listener := <-source.opened
	written := func(n int) {
		t.Helper()
		until(t, func() bool { writes, _ := store.count(); return writes == n })
	}
	written(1)
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	written(1)
	// At least a second between two writes, whatever maxAge says.
	clock.advance(time.Second)
	written(2)
	store.mu.Lock()
	store.failure = errors.New("disk full")
	store.mu.Unlock()
	listener.Snapshot(Snapshot{Flags: otherFlags})
	until(t, func() bool { return strings.Contains(text.String(), "disk full") })
	store.mu.Lock()
	store.failure = nil
	store.mu.Unlock()
	// Tried again at the next snapshot, although it is the same.
	listener.Snapshot(Snapshot{Flags: otherFlags})
	written(3)
}

func TestShutdownDoesNotWaitForAStoreThatHangs(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags}
	store := &fakeStore{block: make(chan struct{})}
	p := build(t, Options{Source: source, Store: store, CloseTimeout: 30 * time.Millisecond})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	if err := p.ShutdownWithContext(context.Background()); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatal(err)
	}
	// The next run reads and writes after the writes of this one.
	source.first = nil
	source.fail = &Failure{Message: "gone"}
	result := make(chan error)
	go func() { result <- p.Init(of.EvaluationContext{}) }()
	close(store.block)
	<-result
}

func TestCache(t *testing.T) {
	one := 2
	p := started(t, simpleFlags, func(o *Options) { o.Cache = &CacheOptions{Max: &one} })
	ctx := context.Background()
	reason := func(flag string, flat of.FlattenedContext) of.Reason {
		return p.ObjectEvaluation(ctx, flag, nil, flat).Reason
	}
	text := func(flat of.FlattenedContext) of.Reason { return p.StringEvaluation(ctx, "text", "", flat).Reason }
	if text(of.FlattenedContext{"region": "eu", "b": []any{1, "x"}}) != of.TargetingMatchReason || text(of.FlattenedContext{"b": []any{1, "x"}, "region": "eu"}) != of.CachedReason {
		t.Fatal("not cached")
	}
	// The value is a copy.
	first := p.ObjectEvaluation(ctx, "object", nil, nil)
	first.Value.(map[string]any)["n"] = 99.0
	again := p.ObjectEvaluation(ctx, "object", nil, nil)
	if again.Reason != of.CachedReason || again.Value.(map[string]any)["n"] != 1.0 || again.Variant != "a" {
		t.Fatalf("%+v", again)
	}
	again.FlagMetadata["owner"] = "you"
	if p.ObjectEvaluation(ctx, "object", nil, nil).FlagMetadata["owner"] != "me" {
		t.Fatal("metadata shared")
	}
	// The least recently used is dropped.
	text(of.FlattenedContext{"region": "us"})
	text(of.FlattenedContext{"region": "cn"})
	if reason("object", nil) == of.CachedReason {
		t.Fatal("not dropped")
	}
	// Not cached: errors, no variant, disabled, time, and what cannot be written.
	for _, flag := range []string{"missing", "none", "off"} {
		p.BooleanEvaluation(ctx, flag, false, nil)
		if p.BooleanEvaluation(ctx, flag, false, nil).Reason == of.CachedReason {
			t.Error(flag)
		}
	}
	p.BooleanEvaluation(ctx, "time", false, nil)
	if p.BooleanEvaluation(ctx, "time", false, nil).Reason == of.CachedReason {
		t.Error("time")
	}
	deep := any("x")
	for range 32 {
		deep = []any{deep}
	}
	long := strings.Repeat("\"", 2100)
	many := make([]any, 5000)
	maps := map[string]any{}
	for i := range 2000 {
		maps[strings.Repeat("k", 1+i%7)+string(rune('a'+i%26))+string(rune(0x100+i))] = nil
	}
	for name, value := range map[string]any{"function": func() {}, "struct": struct{}{}, "nan": math.NaN(), "deep": deep, "long": long, "string": strings.Repeat("x", 5000), "many": many, "maps": maps} {
		flat := of.FlattenedContext{"x": value}
		text(flat)
		if text(flat) == of.CachedReason {
			t.Error(name)
		}
	}
	p.run.engine.current.Load()
}

func TestCacheIsEmptiedByFlags(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags}
	p := build(t, Options{Source: source, Cache: &CacheOptions{}})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	listener := <-source.opened
	ctx := context.Background()
	p.BooleanEvaluation(ctx, "on", false, nil)
	listener.Snapshot(Snapshot{Flags: otherFlags})
	if got := p.BooleanEvaluation(ctx, "on", true, nil); got.Value || got.Reason == of.CachedReason {
		t.Fatalf("%+v", got)
	}
	none := 0
	off := started(t, simpleFlags, func(o *Options) { o.Cache = &CacheOptions{Max: &none} })
	off.BooleanEvaluation(ctx, "on", false, nil)
	if off.BooleanEvaluation(ctx, "on", false, nil).Reason == of.CachedReason {
		t.Fatal("max 0 keeps none")
	}
}

func TestTimeDependent(t *testing.T) {
	flags := `{"$evaluators":{"now":{"var":"$flagd.timestamp"},"loop":{"$ref":"loop"},"fine":{"==":[{"var":"a"},1]}},"flags":{
 "ref":{"targeting":{"$ref":"now"}},
 "loop":{"targeting":{"$ref":"loop"}},
 "missing":{"targeting":{"$ref":"gone"}},
 "fine":{"targeting":{"if":[{"$ref":"fine"},"a",{"var":["b",{"var":"c"}]}]}},
 "key":{"targeting":{"var":"$flagd.flagKey"}},
 "index":{"targeting":{"var":1}},
 "all":{"targeting":{"var":""}},
 "empty":{"targeting":{"var":[]}},
 "computed":{"targeting":{"var":{"cat":["a"]}}},
 "default":{"targeting":{"var":["a",{"var":"$flagd.timestamp"}]}},
 "unknown":{"targeting":{"now":[]}},
 "plain":{}}}`
	got := timeDependent([]byte(flags), nil)
	want := map[string]bool{"ref": true, "all": true, "empty": true, "computed": true, "default": true, "unknown": true}
	if !reflect.DeepEqual(got, want) {
		t.Fatal(got)
	}
}

func TestConcurrentUse(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags}
	p := build(t, Options{Source: source, Cache: &CacheOptions{}, URL: "http://127.0.0.1:1"})
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	listener := <-source.opened
	var wait sync.WaitGroup
	for worker := range 16 {
		wait.Add(1)
		go func() {
			defer wait.Done()
			for i := range 100 {
				flat := of.FlattenedContext{of.TargetingKey: "u", "region": []string{"eu", "us"}[i%2]}
				got := p.StringEvaluation(context.Background(), "text", "x", flat)
				if code := got.ResolutionDetail().ErrorCode; code != "" && code != of.FlagNotFoundCode && code != of.GeneralCode && code != of.ProviderNotReadyCode {
					t.Error(worker, got.Error())
				}
				p.Track(context.Background(), "bought", of.NewEvaluationContext("u", nil), of.TrackingEventDetails{})
			}
		}()
	}
	for i := range 20 {
		listener.Snapshot(Snapshot{Flags: []string{simpleFlags, otherFlags}[i%2]})
	}
	listener.Failure(Failure{Refused: true, Message: "no"})
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	p.Shutdown()
	wait.Wait()
}

func TestInitAgainStartsAfresh(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags, Context: map[string]any{"region": "eu"}}
	p := build(t, Options{Source: source})
	for range 3 {
		if err := p.Init(of.EvaluationContext{}); err != nil {
			t.Fatal(err)
		}
		expect(t, p, of.ProviderReady)
		p.Shutdown()
		if p.syncContext() != nil {
			t.Fatal("context kept")
		}
		if got := p.BooleanEvaluation(context.Background(), "on", false, nil); got.ResolutionDetail().ErrorCode != of.ProviderNotReadyCode {
			t.Fatalf("%+v", got)
		}
	}
}

func TestSDK(t *testing.T) {
	source := newSource()
	source.first = &Snapshot{Flags: simpleFlags, Context: map[string]any{"region": "eu"}}
	p := build(t, Options{Source: source})
	c, _, err := client(t, p)
	if err != nil || c.State() != of.ReadyState {
		t.Fatal(err, c.State())
	}
	// The values of the edge win over those of the application.
	got, err := c.StringValueDetails(context.Background(), "text", "x", eval("us"))
	if err != nil || got.Value != "B" || got.Reason != of.TargetingMatchReason {
		t.Fatalf("%+v %v", got, err)
	}
	listener := <-source.opened
	listener.Failure(Failure{Message: "gone"})
	until(t, func() bool { return c.State() == of.StaleState })
	listener.Snapshot(Snapshot{Flags: simpleFlags})
	until(t, func() bool { return c.State() == of.ReadyState })
}

// The state the SDK keeps is the last thing that happened, also right after the start.
func TestSDKStateAfterAStartFromCopy(t *testing.T) {
	for range 20 {
		source := newSource()
		source.fail = &Failure{Message: "no route"}
		store := &fakeStore{saved: &Saved{Snapshot: Snapshot{Flags: simpleFlags}, SavedAt: time.Now()}}
		p := build(t, Options{Source: source, Store: store})
		c, api, err := client(t, p)
		if err != nil {
			t.Fatal(err)
		}
		until(t, func() bool { return c.State() == of.StaleState })
		_ = api.Shutdown(context.Background())
	}
}
