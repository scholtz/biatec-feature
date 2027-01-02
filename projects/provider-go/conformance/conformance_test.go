package conformance_test

// The Gherkin suites of Appendix B and of the provider conformance suite, through the Go SDK and
// the Biatec provider, against an edge that serves the flags over the sync protocol. The numbers
// below are what must happen: a scenario that is lost or skipped fails the run.

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cucumber/godog"
	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/isolated"
	"google.golang.org/grpc/codes"

	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
	"github.com/scholtz/biatec-feature/projects/provider-go/internal/fakeedge"
)

const assets = "../../../.conformance/openfeature/assets"

func asset(t *testing.T, name string) []byte {
	t.Helper()
	text, err := os.ReadFile(filepath.Join(assets, name))
	if err != nil {
		if os.Getenv("CI") != "" {
			t.Fatalf("the specification is missing, run: node scripts/fetch-conformance.mjs: %v", err)
		}
		t.Skip("the specification is missing, run: node scripts/fetch-conformance.mjs")
	}
	return text
}

// The flags of Appendix B say targeting in CEL. These are the same rules in the language of flagd.
func appendixBFlags(t *testing.T) string {
	const macrosoft = `{"==":[{"var":"email"},"ballmer@macrosoft.com"]}`
	cel := map[string]string{
		"email == 'ballmer@macrosoft.com' ? 'zero' : ''":                              `{"if":[` + macrosoft + `,"zero",null]}`,
		"!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''": `{"if":[{"and":[{"!":[{"var":"customer"}]},` + macrosoft + `,{">":[{"var":"age"},10]}]},"internal",null]}`,
	}
	var source map[string]struct {
		Disabled         bool
		Variants         map[string]json.RawMessage
		DefaultVariant   *string
		ContextEvaluator string
		FlagMetadata     json.RawMessage
	}
	if err := json.Unmarshal(asset(t, "gherkin/test-flags.json"), &source); err != nil {
		t.Fatal(err)
	}
	flags := map[string]any{}
	for key, flag := range source {
		definition := map[string]any{"state": "ENABLED", "variants": flag.Variants}
		if flag.Disabled {
			definition["state"] = "DISABLED"
		}
		if flag.DefaultVariant != nil {
			definition["defaultVariant"] = *flag.DefaultVariant
		}
		if flag.ContextEvaluator != "" {
			rule, ok := cel[flag.ContextEvaluator]
			if !ok {
				t.Fatalf("no translation for the rule of %s: %s", key, flag.ContextEvaluator)
			}
			definition["targeting"] = json.RawMessage(rule)
		}
		if flag.FlagMetadata != nil && string(flag.FlagMetadata) != "null" {
			definition["metadata"] = flag.FlagMetadata
		}
		flags[key] = definition
	}
	// Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
	flags["context-aware"] = json.RawMessage(`{"state":"ENABLED","variants":{"internal":"INTERNAL","external":"EXTERNAL"},"defaultVariant":"external",
		"targeting":{"if":[{"and":[{"==":[{"var":"fn"},"Sulisław"]},{"==":[{"var":"ln"},"Świętopełk"]},{"==":[{"var":"age"},29]},{"==":[{"var":"customer"},"false"]}]},"internal",null]}}`)
	text, err := json.Marshal(map[string]any{"flags": flags})
	if err != nil {
		t.Fatal(err)
	}
	return string(text)
}

// recording keeps the context that reaches the provider, which context merging reads.
type recording struct {
	*biatec.Provider
	mu   sync.Mutex
	seen of.FlattenedContext
}

func (r *recording) BooleanEvaluation(ctx context.Context, flag string, fallback bool, flat of.FlattenedContext) of.BoolResolutionDetail {
	r.mu.Lock()
	r.seen = flat
	r.mu.Unlock()
	return r.Provider.BooleanEvaluation(ctx, flag, fallback, flat)
}

type evaluation struct {
	value   any
	details of.EvaluationDetails
}

type stage struct {
	details of.InterfaceEvaluationDetails
}

type recorder struct {
	name  string
	order *[]string
	calls map[string]stage
}

func (r recorder) note(name string, details of.InterfaceEvaluationDetails) {
	if r.order != nil {
		*r.order = append(*r.order, r.name+":"+name)
	}
	r.calls[name] = stage{details}
}

func (r recorder) Before(context.Context, of.HookContext, of.HookHints) (*of.EvaluationContext, error) {
	r.note("before", of.InterfaceEvaluationDetails{})
	return nil, nil
}

func (r recorder) After(_ context.Context, _ of.HookContext, d of.InterfaceEvaluationDetails, _ of.HookHints) error {
	r.note("after", d)
	return nil
}

func (r recorder) Error(context.Context, of.HookContext, error, of.HookHints) {
	r.note("error", of.InterfaceEvaluationDetails{})
}

func (r recorder) Finally(_ context.Context, _ of.HookContext, d of.InterfaceEvaluationDetails, _ of.HookHints) {
	r.note("finally", d)
}

type beforeHook struct {
	of.UnimplementedHook
	context of.EvaluationContext
}

func (h beforeHook) Before(context.Context, of.HookContext, of.HookHints) (*of.EvaluationContext, error) {
	return &h.context, nil
}

// world is what one scenario has.
type world struct {
	api      *of.EvaluationAPI
	client   *of.Client
	provider *biatec.Provider
	recorded *recording
	edges    []*fakeedge.Edge
	cached   bool

	flagType, key string
	fallback      any
	attributes    map[string]any
	original      map[string]any
	result        evaluation
	again         func() evaluation
	value         any
	options       []of.Option
	order         []string
	calls         map[string]stage
	levels        map[string]map[string]any
	precedence    []string
	remembered    any
	shutdown      time.Duration
	thrown        []error

	mu     sync.Mutex
	events map[string][]of.EventDetails
}

// backend is what the providers of a suite connect to.
type backend struct {
	edge, refusing, silent *fakeedge.Edge
	flags                  string
	gone                   string
}

func start(t *testing.T, flags string) *fakeedge.Edge {
	edge, err := fakeedge.Start(flags)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(edge.Stop)
	return edge
}

func until(timeout time.Duration, check func() bool) error {
	for end := time.Now().Add(timeout); time.Now().Before(end); time.Sleep(5 * time.Millisecond) {
		if check() {
			return nil
		}
	}
	return fmt.Errorf("nothing happened within %s", timeout)
}

func (w *world) use(options biatec.Options, wait bool) error {
	if options.Key == "" {
		options.Key = "server-key"
	}
	options.Backoff, options.MaxBackoff = 20*time.Millisecond, 100*time.Millisecond
	if w.cached {
		options.Cache = &biatec.CacheOptions{}
	}
	p, err := biatec.New(options)
	if err != nil {
		return err
	}
	w.provider = p
	w.recorded = &recording{Provider: p}
	w.api = isolated.NewAPI()
	w.client = w.api.NewClient()
	if !wait {
		return w.api.SetProvider(context.Background(), w.recorded)
	}
	// A provider that cannot start says so in its state.
	_ = w.api.SetProviderAndWait(context.Background(), w.recorded)
	return nil
}

func plainText(text string) string { return strings.ReplaceAll(text, `\"`, `"`) }

func typedValue(kind, text string) (any, error) {
	text = plainText(text)
	switch strings.ToLower(kind) {
	case "boolean":
		return strconv.ParseBool(text)
	case "integer":
		return strconv.ParseInt(text, 10, 64)
	case "float":
		return strconv.ParseFloat(text, 64)
	case "object":
		var value any
		err := json.Unmarshal([]byte(text), &value)
		return value, err
	}
	return text, nil
}

func equal(got, want any) error {
	if !reflect.DeepEqual(got, want) {
		return fmt.Errorf("got %#v, want %#v", got, want)
	}
	return nil
}

func (w *world) context() of.EvaluationContext {
	attributes := map[string]any{}
	key := ""
	for name, value := range w.attributes {
		if name == of.TargetingKey {
			key, _ = value.(string)
			continue
		}
		attributes[name] = value
	}
	return of.NewEvaluationContext(key, attributes)
}

func evaluate(ctx context.Context, client *of.Client, kind, key string, fallback any, evalCtx of.EvaluationContext, options ...of.Option) (evaluation, error) {
	switch strings.ToLower(kind) {
	case "boolean":
		d, err := client.BooleanValueDetails(ctx, key, fallback.(bool), evalCtx, options...)
		return evaluation{d.Value, d.EvaluationDetails}, err
	case "string":
		d, err := client.StringValueDetails(ctx, key, fallback.(string), evalCtx, options...)
		return evaluation{d.Value, d.EvaluationDetails}, err
	case "integer":
		d, err := client.IntValueDetails(ctx, key, fallback.(int64), evalCtx, options...)
		return evaluation{d.Value, d.EvaluationDetails}, err
	case "float":
		d, err := client.FloatValueDetails(ctx, key, fallback.(float64), evalCtx, options...)
		return evaluation{d.Value, d.EvaluationDetails}, err
	}
	d, err := client.ObjectValueDetails(ctx, key, fallback, evalCtx, options...)
	return evaluation{d.Value, d.EvaluationDetails}, err
}

func (w *world) evaluateNow(options ...of.Option) {
	// An error of the SDK is in the details; that it is returned is not an exception.
	w.result, _ = evaluate(context.Background(), w.client, w.flagType, w.key, w.fallback, w.context(), options...)
}

func (w *world) flag(kind, key, fallback string) error {
	value, err := typedValue(kind, fallback)
	w.flagType, w.key, w.fallback = kind, key, value
	return err
}

func (w *world) expectValue(text string) error {
	want, err := typedValue(w.flagType, text)
	if err != nil {
		return err
	}
	return equal(w.result.value, want)
}

func (w *world) metadata(table *godog.Table) error {
	for _, row := range table.Rows[1:] {
		name, kind, text := row.Cells[0].Value, row.Cells[1].Value, row.Cells[2].Value
		want, err := typedValue(kind, text)
		if err != nil {
			return err
		}
		if err := equal(w.result.details.FlagMetadata[name], want); err != nil {
			return fmt.Errorf("%s: %w", name, err)
		}
	}
	return nil
}

func (w *world) contextMerged(key, value string) error {
	w.recorded.mu.Lock()
	defer w.recorded.mu.Unlock()
	return equal(w.recorded.seen[key], value)
}

func (w *world) someFlag() error {
	ctx := context.Background()
	at := func(level string) of.EvaluationContext { return of.NewTargetlessEvaluationContext(w.levels[level]) }
	w.api.SetEvaluationContext(at("API"))
	w.client.SetEvaluationContext(at("Client"))
	if w.levels["Before Hooks"] != nil {
		w.client.AddHooks(beforeHook{context: at("Before Hooks")})
	}
	if w.levels["Transaction"] != nil {
		ctx = of.ContextWithEvaluationContext(ctx, at("Transaction"))
	}
	_, err := w.client.BooleanValue(ctx, "boolean-flag", false, at("Invocation"))
	return err
}

func (w *world) handler(kind string) error {
	types := map[string]of.EventType{"ready": of.ProviderReady, "stale": of.ProviderStale, "error": of.ProviderError, "change": of.ProviderConfigChange}
	callback := func(details of.EventDetails) {
		w.mu.Lock()
		defer w.mu.Unlock()
		w.events[kind] = append(w.events[kind], details)
	}
	w.client.AddHandler(types[kind], &callback)
	return nil
}

func (w *world) handled(kind string, timeout time.Duration) error {
	return until(timeout, func() bool {
		w.mu.Lock()
		defer w.mu.Unlock()
		return len(w.events[kind]) > 0
	})
}

func (w *world) forget(kind string) {
	w.mu.Lock()
	defer w.mu.Unlock()
	delete(w.events, kind)
}

type suite struct {
	t       *testing.T
	backend backend
}

func (s *suite) steps(sc *godog.ScenarioContext) {
	w := &world{}
	b := &s.backend
	sc.Before(func(ctx context.Context, scenario *godog.Scenario) (context.Context, error) {
		*w = world{attributes: map[string]any{}, calls: map[string]stage{}, levels: map[string]map[string]any{}, events: map[string][]of.EventDetails{}}
		for _, tag := range scenario.Tags {
			// The cache is an option, off by default: only the scenarios that ask for it have it.
			w.cached = w.cached || tag.Name == "@reason-codes-cached"
		}
		b.edge.Change(b.flags)
		return ctx, nil
	})
	sc.After(func(ctx context.Context, _ *godog.Scenario, _ error) (context.Context, error) {
		if w.api != nil {
			_ = w.api.Shutdown(context.Background())
		}
		for _, edge := range w.edges {
			edge.Stop()
		}
		return ctx, nil
	})

	// ---- providers
	sc.Step(`^a stable provider(?: with retrievable context is registered)?$`, func() error {
		return w.use(biatec.Options{Address: b.edge.Address}, true)
	})
	sc.Step(`^a not ready provider$`, func() error {
		return w.use(biatec.Options{Address: b.silent.Address, ConnectTimeout: time.Minute}, false)
	})
	sc.Step(`^a error provider$`, func() error { return w.use(biatec.Options{Address: b.refusing.Address}, true) })
	sc.Step(`^a fatal provider$`, func() error {
		// A key that no header can hold: the settings can never work.
		return w.use(biatec.Options{Address: b.edge.Address, Key: "a\nkey"}, true)
	})
	sc.Step(`^a stale provider$`, func() error {
		own := start(s.t, b.flags)
		w.edges = append(w.edges, own)
		if err := w.use(biatec.Options{Address: own.Address}, true); err != nil {
			return err
		}
		own.Stop()
		return until(5*time.Second, func() bool { return w.client.State() == of.StaleState })
	})
	sc.Step(`^a unavailable provider$`, func() error {
		return w.use(biatec.Options{Address: b.gone, ConnectTimeout: 500 * time.Millisecond}, true)
	})
	sc.Step(`^the provider status should be "([^"]*)"$`, func(state string) error { return equal(string(w.client.State()), state) })

	// ---- flags and evaluations
	sc.Step(`^an? (\w+)-flag with key "([^"]*)" and an? (?:fallback|default) value "(.*)"$`, w.flag)
	sc.Step(`^a context containing a key "([^"]*)", with type "([^"]*)" and with value "([^"]*)"$`, func(key, kind, text string) error {
		value, err := typedValue(kind, text)
		w.attributes[key] = value
		return err
	})
	sc.Step(`^a context containing a key "([^"]*)" with null value$`, func(key string) { w.attributes[key] = nil })
	sc.Step(`^a context containing a targeting key with value "([^"]*)"$`, func(value string) { w.attributes[of.TargetingKey] = value })
	sc.Step(`^an evaluation context with modifiable data$`, func() {
		w.attributes = map[string]any{"email": "someone@example.com", "nested": map[string]any{"a": 1}}
		w.original = map[string]any{"email": "someone@example.com", "nested": map[string]any{"a": 1}}
	})
	sc.Step(`^the flag was evaluated with details$`, func() { w.evaluateNow() })
	done := make(chan struct{}, 1)
	sc.Step(`^the flag was evaluated with details asynchronously$`, func() {
		go func() { w.evaluateNow(); done <- struct{}{} }()
	})
	sc.Step(`^the evaluation should complete without blocking$`, func() error {
		select {
		case <-done:
			return nil
		case <-time.After(5 * time.Second):
			return errors.New("blocked")
		}
	})
	sc.Step(`^the resolved details value should be "(.*)"$`, w.expectValue)
	sc.Step(`^the reason should be "([^"]*)"$`, func(reason string) error { return equal(string(w.result.details.Reason), reason) })
	sc.Step(`^the error-code should be "([^"]*)"$`, func(code string) error { return equal(string(w.result.details.ErrorCode), code) })
	sc.Step(`^the error message should be empty$`, func() error { return equal(w.result.details.ErrorMessage, "") })
	sc.Step(`^the variant should be "([^"]*)"$`, func(variant string) error { return equal(w.result.details.Variant, variant) })
	sc.Step(`^the flag key should be "([^"]*)"$`, func(key string) error { return equal(w.result.details.FlagKey, key) })
	sc.Step(`^no exception should have been thrown$`, func() error { return errors.Join(w.thrown...) })
	sc.Step(`^the resolved metadata is empty$`, func() error { return equal(len(w.result.details.FlagMetadata), 0) })
	sc.Step(`^the resolved metadata should contain$`, w.metadata)
	sc.Step(`^the original evaluation context should remain unmodified$`, func() error { return equal(w.attributes, w.original) })
	sc.Step(`^the evaluation details should be immutable$`, func() error {
		// Go has no frozen maps: a change of what was returned must not reach anybody else.
		w.result.details.FlagMetadata["changed"] = true
		w.evaluateNow()
		if _, ok := w.result.details.FlagMetadata["changed"]; ok {
			return errors.New("the metadata is shared")
		}
		return nil
	})
	sc.Step(`^the resolved object value should contain$`, func(table *godog.Table) error {
		object, ok := w.result.value.(map[string]any)
		if !ok {
			return fmt.Errorf("no object: %#v", w.result.value)
		}
		for _, row := range table.Rows[1:] {
			want, err := typedValue(row.Cells[1].Value, row.Cells[2].Value)
			if err != nil {
				return err
			}
			// Numbers of a structure are float64 in Go.
			if number, ok := want.(int64); ok {
				want = float64(number)
			}
			if err := equal(object[row.Cells[0].Value], want); err != nil {
				return err
			}
		}
		return nil
	})

	// ---- hooks
	sc.Step(`^evaluation options containing specific hooks$`, func() {
		w.options = []of.Option{of.WithHooks(recorder{"first", &w.order, w.calls}, recorder{"second", &w.order, map[string]stage{}})}
	})
	sc.Step(`^the flag was evaluated with details using the evaluation options$`, func() { w.evaluateNow(w.options...) })
	sc.Step(`^the specified hooks should execute during evaluation$`, func() error {
		return equal(strings.Contains(strings.Join(w.order, " "), "first:before second:before"), true)
	})
	sc.Step(`^the hook order should be maintained$`, func() error {
		return equal(w.order, []string{"first:before", "second:before", "second:after", "first:after", "second:finally", "first:finally"})
	})
	sc.Step(`^a client with added hook$`, func() { w.client.AddHooks(recorder{"client", nil, w.calls}) })
	sc.Step(`^the "([^"]*)" hook should have been executed$`, func(name string) error {
		if _, ok := w.calls[name]; !ok {
			return errors.New(name + " did not run")
		}
		return nil
	})
	sc.Step(`^the "([^"]*)" hooks should be called with evaluation details$`, func(names string, table *godog.Table) error {
		for name := range strings.SplitSeq(names, ", ") {
			call, ok := w.calls[name]
			if !ok {
				return errors.New(name + " did not run")
			}
			d := call.details
			got := map[string]any{"flag_key": d.FlagKey, "value": d.Value, "variant": d.Variant, "reason": string(d.Reason), "error_code": string(d.ErrorCode)}
			for _, row := range table.Rows[1:] {
				kind, key, text := row.Cells[0].Value, row.Cells[1].Value, row.Cells[2].Value
				var want any = ""
				if text != "null" {
					var err error
					if want, err = typedValue(kind, text); err != nil {
						return err
					}
				}
				if err := equal(got[key], want); err != nil {
					return fmt.Errorf("%s: %s: %w", name, key, err)
				}
			}
		}
		return nil
	})

	// ---- context merging
	sc.Step(`^A table with levels of increasing precedence$`, func(table *godog.Table) {
		w.precedence = nil
		for _, row := range table.Rows {
			w.precedence = append(w.precedence, row.Cells[0].Value)
		}
	})
	add := func(level, key, value string) {
		if w.levels[level] == nil {
			w.levels[level] = map[string]any{}
		}
		w.levels[level][key] = value
	}
	sc.Step(`^A context entry with key "([^"]*)" and value "([^"]*)" is added to the "([^"]*)" level$`, func(key, value, level string) { add(level, key, value) })
	sc.Step(`^Context entries for each level from API level down to the "([^"]*)" level, with key "([^"]*)" and value "([^"]*)"$`, func(level, key, _ string) {
		// The value of each level is its name.
		for _, each := range w.precedence {
			add(each, key, each)
			if each == level {
				break
			}
		}
	})
	sc.Step(`^Some flag was evaluated$`, w.someFlag)
	sc.Step(`^The merged context contains an entry with key "([^"]*)" and value "([^"]*)"$`, w.contextMerged)

	// ---- events and lifecycle
	sc.Step(`^an? (ready|stale|error|change) event handler$`, w.handler)
	sc.Step(`^the (ready|stale|error|change) event handler should have been executed$`, func(kind string) error { return w.handled(kind, 5*time.Second) })
	sc.Step(`^the (ready|stale|error|change) event handler should have been executed within (\d+)ms$`, func(kind string, ms int) error {
		return w.handled(kind, time.Duration(ms)*time.Millisecond)
	})
	sc.Step(`^a ready event was fired$`, func() error {
		err := w.handled("ready", 5*time.Second)
		w.forget("ready")
		return err
	})
	sc.Step(`^the connection is lost$`, func() { b.edge.Stop() })
	sc.Step(`^the connection is restored$`, func() error {
		w.forget("ready")
		return b.edge.Restart()
	})
	sc.Step(`^the client should be in (\w+) state$`, func(state string) error {
		return until(5*time.Second, func() bool { return string(w.client.State()) == strings.ToUpper(state) })
	})
	sc.Step(`^the flag was modified$`, func() error {
		var document struct {
			Flags map[string]map[string]any `json:"flags"`
		}
		if err := json.Unmarshal([]byte(b.flags), &document); err != nil {
			return err
		}
		flag := document.Flags["changing-flag"]
		for variant := range flag["variants"].(map[string]any) {
			if variant != flag["defaultVariant"] {
				flag["defaultVariant"] = variant
				break
			}
		}
		text, err := json.Marshal(document)
		b.edge.Change(string(text))
		return err
	})
	sc.Step(`^the flag should be part of the event payload$`, func() error {
		w.mu.Lock()
		defer w.mu.Unlock()
		changes := w.events["change"][len(w.events["change"])-1].FlagChanges
		return equal(strings.Contains(" "+strings.Join(changes, " ")+" ", " "+w.key+" "), true)
	})
	sc.Step(`^the resolved value is remembered$`, func() { w.remembered = w.result.value })
	sc.Step(`^the resolved details value should have changed$`, func() error {
		return equal(reflect.DeepEqual(w.result.value, w.remembered), false)
	})
	sc.Step(`^the provider is shut down$`, func() {
		started := time.Now()
		if err := w.provider.ShutdownWithContext(context.Background()); err != nil {
			w.thrown = append(w.thrown, err)
		}
		w.shutdown = time.Since(started)
	})
	sc.Step(`^the provider is initialized again$`, func() error { return w.provider.Init(of.EvaluationContext{}) })
	sc.Step(`^the shutdown should have completed within (\d+)ms$`, func(ms int) error {
		return equal(w.shutdown <= time.Duration(ms)*time.Millisecond, true)
	})
	sc.Step(`^the provider metadata name should not be empty$`, func() error { return equal(w.provider.Metadata().Name, "Biatec Feature") })

	s.deprecated(sc, w)
}

// deprecated has the steps of evaluation.feature, which the specification has replaced.
func (s *suite) deprecated(sc *godog.ScenarioContext, w *world) {
	ctx := context.Background()
	kind := func(name string) string { return strings.ToUpper(name[:1]) + name[1:] }
	run := func(name, key, fallback string) error {
		value, err := typedValue(name, fallback)
		if err != nil {
			return err
		}
		w.flagType = kind(name)
		w.result, _ = evaluate(ctx, w.client, name, key, value, w.context())
		return nil
	}
	sc.Step(`^an? (boolean|string|integer|float) flag with key "([^"]*)" is evaluated with default value "?([^"]*)"?$`, run)
	sc.Step(`^an? (boolean|string|integer|float) flag with key "([^"]*)" is evaluated with details and default value "?([^"]*)"?$`, run)
	sc.Step(`^the resolved (?:boolean|string|integer|float) value should be "?([^"]*)"?$`, w.expectValue)
	sc.Step(`^the resolved (?:boolean|string|integer|float) details value should be "?([^"]*)"?, the variant should be "([^"]*)", and the reason should be "([^"]*)"$`, func(value, variant, reason string) error {
		return errors.Join(w.expectValue(value), equal(w.result.details.Variant, variant), equal(string(w.result.details.Reason), reason))
	})
	object := func(key string) {
		w.flagType = "Object"
		w.result, _ = evaluate(ctx, w.client, "object", key, nil, w.context())
	}
	sc.Step(`^an object flag with key "([^"]*)" is evaluated with a null default value$`, object)
	sc.Step(`^an object flag with key "([^"]*)" is evaluated with details and a null default value$`, object)
	fields := func(a, b, c, show, title string, page int) error {
		flag, err := strconv.ParseBool(show)
		return errors.Join(err, equal(w.result.value, any(map[string]any{a: flag, b: title, c: float64(page)})))
	}
	sc.Step(`^the resolved object value should be contain fields "(\w+)", "(\w+)", and "(\w+)", with values "([^"]*)", "([^"]*)" and (\d+), respectively$`, fields)
	sc.Step(`^the resolved object details value should be contain fields "(\w+)", "(\w+)", and "(\w+)", with values "([^"]*)", "([^"]*)" and (\d+), respectively$`, fields)
	sc.Step(`^the variant should be "([^"]*)", and the reason should be "([^"]*)"$`, func(variant, reason string) error {
		return errors.Join(equal(w.result.details.Variant, variant), equal(string(w.result.details.Reason), reason))
	})
	sc.Step(`^context contains keys "fn", "ln", "age", "customer" with values "([^"]*)", "([^"]*)", (\d+), "([^"]*)"$`, func(fn, ln string, age int, customer string) {
		w.attributes = map[string]any{"fn": fn, "ln": ln, "age": age, "customer": customer}
	})
	sc.Step(`^a flag with key "([^"]*)" is evaluated with default value "([^"]*)"$`, func(key, fallback string) {
		w.key, w.fallback = key, fallback
		w.value, _ = w.client.StringValue(ctx, key, fallback, w.context())
	})
	sc.Step(`^the resolved string response should be "([^"]*)"$`, func(value string) error { return equal(w.value, any(value)) })
	sc.Step(`^the resolved flag value is "([^"]*)" when the context is empty$`, func(value string) error {
		got, err := w.client.StringValue(ctx, w.key, w.fallback.(string), of.EvaluationContext{})
		return errors.Join(err, equal(got, value))
	})
	sc.Step(`^a non-existent string flag with key "([^"]*)" is evaluated with details and a fallback value "([^"]*)"$`, func(key, fallback string) {
		w.fallback = fallback
		w.result, _ = evaluate(ctx, w.client, "string", key, fallback, w.context())
	})
	sc.Step(`^a string flag with key "([^"]*)" is evaluated as an integer, with details and a fallback value (\d+)$`, func(key string, fallback int) {
		w.fallback = int64(fallback)
		w.result, _ = evaluate(ctx, w.client, "integer", key, w.fallback, w.context())
	})
	sc.Step(`^the default (?:string|integer) value should be returned$`, func() error { return equal(w.result.value, w.fallback) })
	sc.Step(`^the reason should indicate an error and the error code should indicate .* with "([^"]*)"$`, func(code string) error {
		return errors.Join(equal(w.result.details.Reason, of.ErrorReason), equal(string(w.result.details.ErrorCode), code))
	})
}

func run(t *testing.T, name, flags string, paths []string, scenarios int) {
	s := &suite{t: t, backend: backend{edge: start(t, flags), flags: flags, silent: start(t, ""), refusing: start(t, ""), gone: fakeedge.Dead()}}
	s.backend.refusing.Refuse(codes.Unauthenticated)
	passed := 0
	status := godog.TestSuite{
		Name: name,
		ScenarioInitializer: func(sc *godog.ScenarioContext) {
			s.steps(sc)
			sc.After(func(ctx context.Context, _ *godog.Scenario, err error) (context.Context, error) {
				if err == nil {
					passed++
				}
				return ctx, nil
			})
		},
		Options: &godog.Options{Format: "progress", Paths: paths, Strict: true, TestingT: t},
	}.Run()
	if status != 0 || passed != scenarios {
		t.Fatalf("%s: status %d, %d scenarios passed, want %d", name, status, passed, scenarios)
	}
}

func TestAppendixB(t *testing.T) {
	flags := appendixBFlags(t)
	run(t, "Appendix B", flags, []string{assets + "/gherkin"}, 132)
}

func TestProviderConformance(t *testing.T) {
	flags := string(asset(t, "provider-tck/flags/canonical-flags.json"))
	run(t, "Provider conformance", flags, []string{assets + "/provider-tck/gherkin"}, 65)
}
