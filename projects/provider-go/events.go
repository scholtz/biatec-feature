package biatec

import (
	"bytes"
	"context"
	"encoding/json"
	"hash/fnv"
	"io"
	"math"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	of "github.com/open-feature/go-sdk/openfeature"
)

// Collector gathers experiment data and delivers it in the background. Tests replace it.
type Collector interface {
	// Exposure takes an evaluation, as the after hook sees it.
	Exposure(hook of.HookContext, details of.InterfaceEvaluationDetails)
	// Track takes something that an experiment measures.
	Track(name, targetingKey string, value float64, fields map[string]any)
	// Close delivers what is left and stops.
	Close(ctx context.Context) error
}

const (
	maxBatch          = 1000
	maxQueue          = 10_000
	maxValue          = 1e15
	maxExposureJSON   = 8192
	maxMetricName     = 100
	maxFields         = 20
	maxFieldName      = 100
	maxFieldDepth     = 5
	maxFieldBytes     = 2048
	maxRequestBytes   = 200_000
	maxChecked        = 50
	maxQueuedContexts = 1000
	maxTries          = 3
	requestTimeout    = 10 * time.Second
	defaultFlush      = 5 * time.Second
)

type event struct {
	// The order of recording, so that a metric does not overtake the exposure before it.
	sequence uint64
	text     []byte
	context  bool
}

// EventLosses counts what was left out of the events of a provider since it was made.
type EventLosses struct {
	// Exposures not sent, because the context was too large, or the targeting key, the flag key
	// or the variant is not a text that the edge can read.
	Exposures int64
	// Tracked events not sent, because the targeting key is not valid UTF-8.
	Tracked int64
	// Tracked events sent without their custom fields, which were beyond the limits.
	Fields int64
}

type losses struct{ exposures, tracked, fields atomic.Int64 }

type events struct {
	url, key string
	client   *http.Client
	clock    Clock
	interval time.Duration

	mu             sync.Mutex
	sequence       uint64
	exposures      []event
	metrics        []event
	seen           map[string]bool
	tries          map[string]int
	queuedContexts int
	stop           func()
	closed         bool
	// Counted, so that an application can see that it happens.
	losses *losses
	// One delivery at a time.
	delivering sync.Mutex
}

// eventsOptions of the collector that the provider makes when it has a url.
type eventsOptions struct {
	url, key string
	interval time.Duration
	clock    Clock
	client   *http.Client
	losses   *losses
}

func newEvents(o eventsOptions) *events {
	if o.interval <= 0 {
		o.interval = defaultFlush
	}
	if o.client == nil {
		o.client = &http.Client{Timeout: requestTimeout}
	}
	if o.losses == nil {
		o.losses = &losses{}
	}
	e := &events{
		losses: o.losses,
		url:    strings.TrimSuffix(o.url, "/") + "/v1/events", key: trimKey(o.key), client: o.client, clock: o.clock, interval: o.interval,
		seen: map[string]bool{}, tries: map[string]int{},
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	e.schedule()
	return e
}

// schedule plans the next delivery, after which the one after is planned: a server that does not
// answer cannot build a queue of them. The lock is held.
func (e *events) schedule() {
	e.stop = e.clock.AfterFunc(e.interval, func() {
		e.flush(context.Background())
		e.mu.Lock()
		defer e.mu.Unlock()
		if !e.closed {
			e.schedule()
		}
	})
}

// readable is the context as the edge can read it, or false if it is too large.
func readable(context map[string]any) ([]byte, bool) {
	n := normalizer{}
	plain, err := n.value(context, 0)
	if err != nil {
		return nil, false
	}
	text, err := appendJSON(nil, plain)
	return text, err == nil && len(text) <= maxExposureJSON && parses(text)
}

// parses tells whether the edge can read a JSON text. It refuses a whole batch for half of a
// surrogate pair, bytes that are no UTF-8 or a number that no float64 holds, and what the
// application marshals itself can have all of them.
func parses(text []byte) bool {
	var value any
	if !utf8.Valid(text) || json.Unmarshal(text, &value) != nil {
		return false
	}
	// encoding/json reads half of a pair as U+FFFD, so the escapes are looked at here.
	for i := 0; i < len(text); i++ {
		if text[i] != '\\' {
			continue
		}
		code, ok := escaped(text[i:])
		switch {
		case !ok:
			i++
		case code >= 0xdc00 && code <= 0xdfff:
			return false
		case code >= 0xd800 && code <= 0xdbff:
			low, ok := escaped(text[i+6:])
			if !ok || low < 0xdc00 || low > 0xdfff {
				return false
			}
			i += 11
		default:
			i += 5
		}
	}
	return true
}

// escaped reads a \uXXXX at the start of text.
func escaped(text []byte) (uint64, bool) {
	if len(text) < 6 || text[0] != '\\' || text[1] != 'u' {
		return 0, false
	}
	code, err := strconv.ParseUint(string(text[2:6]), 16, 32)
	return code, err == nil
}

func (e *events) Exposure(hook of.HookContext, details of.InterfaceEvaluationDetails) {
	evaluation := hook.EvaluationContext()
	attributes := evaluation.Attributes()
	targetingKey := evaluation.TargetingKey()
	if targetingKey == "" {
		targetingKey, _ = attributes[of.TargetingKey].(string)
	} else {
		attributes[of.TargetingKey] = targetingKey
	}
	if details.Variant == "" || targetingKey == "" {
		return
	}
	// The edge has decided if the flag says so. Otherwise only the edge knows who takes part.
	experiment, decided := details.FlagMetadata["experiment"]
	decided = decided && experiment != false && experiment != ""
	if !decided && details.FlagMetadata["biatecExposure"] != true {
		return
	}
	// The edge would refuse the whole batch.
	if !utf8.ValidString(targetingKey) || !utf8.ValidString(details.FlagKey) || !writable(details.Variant) {
		e.losses.exposures.Add(1)
		return
	}
	measured := experiment
	if measured == nil {
		measured = details.FlagMetadata["biatecMeasurement"]
	}
	base, err := appendJSON(nil, []any{details.FlagKey, details.Variant, targetingKey, measured})
	if err != nil {
		return
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	id := string(base)
	var text []byte
	if !decided {
		// Cheap checks first, because this runs for every evaluation.
		if e.tries[id] >= maxTries || e.queuedContexts >= maxQueuedContexts {
			return
		}
		var ok bool
		if text, ok = readable(attributes); !ok {
			e.losses.exposures.Add(1)
			return
		}
		// The edge decides on the context, so another context is another try, a few times.
		sum := fnv.New64a()
		_, _ = sum.Write(text)
		id += strconv.FormatUint(sum.Sum64(), 16)
	}
	// What finds no room is not remembered: it is reported another time.
	if e.seen[id] || len(e.exposures) >= maxQueue {
		return
	}
	if !decided {
		if len(e.tries) >= maxQueue {
			clear(e.tries)
		}
		e.tries[string(base)]++
	}
	if len(e.seen) >= maxQueue {
		clear(e.seen)
	}
	e.seen[id] = true
	body := appendString([]byte(`{"flag":`), details.FlagKey)
	body = appendString(append(body, `,"variant":`...), details.Variant)
	body = appendString(append(body, `,"targetingKey":`...), targetingKey)
	if text != nil {
		body = append(append(body, `,"context":`...), text...)
		e.queuedContexts++
	}
	e.sequence++
	e.exposures = append(e.exposures, event{sequence: e.sequence, text: append(body, '}'), context: text != nil})
}

// writable tells whether the edge can read the text.
func writable(s string) bool { return utf8.ValidString(s) && !strings.ContainsRune(s, 0) }

func withinLimits(v any, depth int) bool {
	switch x := v.(type) {
	case string:
		return writable(x)
	case map[string]any:
		if depth > maxFieldDepth {
			return false
		}
		for name, item := range x {
			if !writable(name) || len(name) > maxFieldName || !withinLimits(item, depth+1) {
				return false
			}
		}
	case []any:
		if depth > maxFieldDepth {
			return false
		}
		for _, item := range x {
			if !withinLimits(item, depth+1) {
				return false
			}
		}
	}
	return true
}

// custom is a copy of the custom fields as they are sent: nil without any, false beyond the limits.
func custom(fields map[string]any) ([]byte, bool) {
	if len(fields) == 0 {
		return nil, true
	}
	if len(fields) > maxFields {
		return nil, false
	}
	n := normalizer{}
	value, err := n.value(fields, 0)
	if err != nil {
		return nil, false
	}
	// Read again, so that structures of the application count with what they hold.
	text, err := appendJSON(nil, value)
	var copied map[string]any
	if err != nil || !parses(text) || decode(text, &copied) != nil || !withinLimits(value, 1) || !withinLimits(copied, 1) {
		return nil, false
	}
	return text, len(text) <= maxFieldBytes
}

func (e *events) Track(name, targetingKey string, value float64, fields map[string]any) {
	// The edge refuses a whole batch for one unreadable event.
	if name == "" || len(name) > maxMetricName || !writable(name) || math.IsNaN(value) || math.Abs(value) > maxValue {
		return
	}
	if !utf8.ValidString(targetingKey) {
		e.losses.tracked.Add(1)
		return
	}
	text, ok := custom(fields)
	body := appendString([]byte(`{"name":`), name)
	body = appendString(append(body, `,"targetingKey":`...), targetingKey)
	number, err := json.Marshal(value)
	if err != nil {
		return
	}
	body = append(append(body, `,"value":`...), number...)
	e.mu.Lock()
	defer e.mu.Unlock()
	if !ok {
		e.losses.fields.Add(1)
	} else if text != nil {
		body = append(append(body, `,"fields":`...), text...)
	}
	if len(e.metrics) < maxQueue {
		e.sequence++
		e.metrics = append(e.metrics, event{sequence: e.sequence, text: append(body, '}')})
	}
}

type room struct{ events, bytes, checked int }

// take removes from the front of a queue as many events as one request may have, of those
// recorded before limit.
func take(queue *[]event, space *room, limit uint64) []event {
	count := 0
	for count < len(*queue) && count < space.events && (*queue)[count].sequence < limit {
		next := (*queue)[count]
		size := len(next.text) + 1
		checked := 0
		if next.context {
			checked = 1
		}
		// One event always fits, whatever its size.
		if (space.bytes < size || space.checked < checked) && count > 0 {
			break
		}
		space.bytes -= size
		space.checked -= checked
		count++
	}
	space.events -= count
	taken := (*queue)[:count:count]
	*queue = (*queue)[count:]
	return taken
}

func appendList(b []byte, list []event) []byte {
	b = append(b, '[')
	for i, item := range list {
		if i > 0 {
			b = append(b, ',')
		}
		b = append(b, item.text...)
	}
	return append(b, ']')
}

// flush delivers what is queued, until there is nothing left or a delivery failed.
func (e *events) flush(ctx context.Context) {
	e.delivering.Lock()
	defer e.delivering.Unlock()
	for ctx.Err() == nil && e.deliver(ctx) {
	}
}

// deliver sends one request and tells whether there is more to send right after it.
func (e *events) deliver(ctx context.Context) bool {
	e.mu.Lock()
	space := &room{maxBatch, maxRequestBytes, maxChecked}
	exposures := take(&e.exposures, space, math.MaxUint64)
	// A metric waits until all exposures recorded before it are sent.
	limit := uint64(math.MaxUint64)
	if len(e.exposures) > 0 {
		limit = e.exposures[0].sequence
	}
	metrics := take(&e.metrics, space, limit)
	contexts := 0
	for _, item := range exposures {
		if item.context {
			contexts++
		}
	}
	e.queuedContexts -= contexts
	e.mu.Unlock()
	if len(exposures)+len(metrics) == 0 {
		return false
	}
	body := appendList([]byte(`{"exposures":`), exposures)
	body = appendList(append(body, `,"metrics":`...), metrics)
	if e.send(ctx, append(body, '}')) {
		e.mu.Lock()
		defer e.mu.Unlock()
		return len(e.exposures)+len(e.metrics) > 0
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	e.queuedContexts += contexts
	e.exposures = append(exposures, e.exposures...)
	e.metrics = append(metrics, e.metrics...)
	return false
}

// send tells whether the request is done with: accepted, or refused for good.
func (e *events) send(ctx context.Context, body []byte) bool {
	ctx, cancel := context.WithTimeout(ctx, requestTimeout)
	defer cancel()
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, e.url, bytes.NewReader(body))
	if err != nil {
		return true
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Authorization", "Bearer "+e.key)
	response, err := e.client.Do(request)
	if err != nil {
		return false
	}
	_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 1<<16))
	_ = response.Body.Close()
	return response.StatusCode < 500 && response.StatusCode != http.StatusTooManyRequests
}

func (e *events) Close(ctx context.Context) error {
	e.mu.Lock()
	e.closed = true
	e.stop()
	e.mu.Unlock()
	e.flush(ctx)
	return ctx.Err()
}
