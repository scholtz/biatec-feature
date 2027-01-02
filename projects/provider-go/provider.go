package biatec

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"reflect"
	"strconv"
	"sync"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
)

// Name is the name of the provider, as hooks and telemetry see it.
const Name = "Biatec Feature"

const (
	defaultConnectTimeout = 2 * time.Second
	defaultCloseTimeout   = 5 * time.Second
	defaultRefresh        = 5 * time.Minute
	minRefresh            = time.Second
	futureTolerance       = time.Minute
)

// Options of the provider. Address and Key are required; zero durations mean the defaults.
type Options struct {
	// Address is host:port of the flagd sync port of the edge, usually 8013.
	Address string
	// Key is a server SDK key.
	Key string
	// Project is the name of the project, not needed when the key belongs to one.
	Project string
	// TLS turns TLS on.
	TLS *TLSOptions
	// URL is the base address of the HTTP port of the edge, usually http://…:8080, for exposures
	// and tracking. Without it nothing is sent.
	URL string
	// FlushInterval is between deliveries of events. Default 5 s.
	FlushInterval time.Duration
	// CloseTimeout is the longest wait for the last events and writes on shutdown. Default 5 s.
	CloseTimeout time.Duration
	// ConnectTimeout is how long Init waits for the edge before it turns to the saved copy, or
	// fails. Default 2 s.
	ConnectTimeout time.Duration
	// Backoff and MaxBackoff are the pauses between connection attempts. Default 500 ms and 30 s.
	Backoff, MaxBackoff time.Duration
	// Copy keeps the last flags, so that an application can start while the edge is unreachable.
	Copy *CopyOptions
	// Cache keeps answers in memory until the flags change. Off by default.
	Cache *CacheOptions
	// Domain declares the provider domain-scoped, for this domain: it becomes part of the
	// identity of the saved copy.
	Domain string
	// Logger: nothing is logged without one.
	Logger *slog.Logger

	// Source, Store, Clock and Collector replace parts of the provider, for tests.
	Source FlagSource
	Store  CopyStore
	Clock  Clock
	// Collector makes what takes exposures and tracked events, for each run.
	Collector func() Collector
}

// CopyOptions of the saved copy: one of Directory or Redis.
type CopyOptions struct {
	Directory string
	Redis     *RedisOptions
	// MaxAge: older copies are not used. 0 keeps a copy for ever.
	MaxAge time.Duration
	// Refresh: while the edge can be reached, the copy is written again this often. Default: the
	// smaller of 5 minutes and MaxAge / 4, at least 1 s.
	Refresh time.Duration
}

type phase int

const (
	// Not initialized, or nothing from the edge or from a copy yet.
	starting phase = iota
	ready
	// The flags are from a copy, or the edge cannot be reached for now.
	stale
	// The edge refused, or there was nothing to start from.
	failed
	// The settings can never work.
	fatal
)

// run is what lives from Init to Shutdown. A new run shares nothing with the one before.
type run struct {
	cancel context.CancelFunc
	// Closed when the start has an outcome, which is err.
	done    chan struct{}
	err     error
	settled bool
	// The edge refused the start, so the copy is being deleted.
	refused bool
	// One application of flags at a time. Taken before the lock of the provider.
	loading sync.Mutex
	// The edge answered with flags that cannot be read, so the copy is not what to start from.
	unreadable bool
	// Events of the source that came before Init said READY or ERROR, which go after it.
	announced bool
	held      []of.Event

	phase       phase
	engine      *engine
	set         *flagSet
	context     map[string]any
	current     *Snapshot
	lastSaved   string
	copyRead    chan struct{}
	store       CopyStore
	writer      *copyWriter
	collector   Collector
	stopConnect func()
	stopRefresh func()
	watching    chan struct{}
}

// Provider is the OpenFeature provider of Biatec Feature. It is safe for concurrent use.
type Provider struct {
	options Options
	logger  *slog.Logger
	clock   Clock
	source  FlagSource
	cache   *cache
	emitter *emitter
	hooks   []of.Hook

	mu  sync.Mutex
	run *run
	// The writes of the run before, which come first.
	written      <-chan struct{}
	warnedEvents bool
	losses       losses
}

var (
	_ of.FeatureProvider          = (*Provider)(nil)
	_ of.ContextAwareStateHandler = (*Provider)(nil)
	_ of.EventHandler             = (*Provider)(nil)
	_ of.Tracker                  = (*Provider)(nil)
)

// New makes a provider. It connects when it is initialized, which the SDK does when it is set.
func New(options Options) (*Provider, error) {
	if c := options.Copy; c != nil {
		if (c.Directory == "") == (c.Redis == nil) {
			return nil, errors.New("biatec: Copy needs either Directory or Redis")
		}
		if c.Redis != nil && (c.Redis.Client == nil) == (c.Redis.Connect == nil) {
			return nil, errors.New("biatec: Redis needs either Client or Connect")
		}
	}
	p := &Provider{options: options, logger: options.Logger, clock: options.Clock, source: options.Source, emitter: newEmitter()}
	if c := options.Cache; c != nil {
		size := defaultCacheSize
		if c.Max != nil {
			size = *c.Max
		}
		if size < 0 {
			return nil, errors.New("biatec: Cache.Max must be 0 or more")
		}
		p.cache = newCache(size)
	}
	if p.logger == nil {
		p.logger = slog.New(slog.DiscardHandler)
	}
	if p.clock == nil {
		p.clock = systemClock{}
	}
	positive := func(value, fallback time.Duration) time.Duration {
		if value > 0 {
			return value
		}
		return fallback
	}
	p.options.ConnectTimeout = positive(options.ConnectTimeout, defaultConnectTimeout)
	p.options.CloseTimeout = positive(options.CloseTimeout, defaultCloseTimeout)
	if p.source == nil {
		p.source = &grpcSource{
			address: options.Address, key: options.Key, project: options.Project, tls: options.TLS,
			backoff: positive(options.Backoff, defaultBackoff), maxBackoff: positive(options.MaxBackoff, maxBackoff),
		}
	}
	if p.options.Collector == nil && options.URL != "" {
		p.options.Collector = func() Collector {
			return newEvents(eventsOptions{url: options.URL, key: options.Key, interval: options.FlushInterval, clock: p.clock, losses: &p.losses})
		}
	}
	p.hooks = []of.Hook{contextHook{provider: p}, exposureHook{provider: p}}
	return p, nil
}

// Metadata of the provider.
func (p *Provider) Metadata() of.Metadata { return of.Metadata{Name: Name} }

// Hooks of the provider: the values of the edge, and exposures.
func (p *Provider) Hooks() []of.Hook { return p.hooks }

// EventChannel delivers PROVIDER_READY, ERROR, STALE and CONFIGURATION_CHANGED.
func (p *Provider) EventChannel() <-chan of.Event { return p.emitter.out }

func (p *Provider) event(kind of.EventType, details of.ProviderEventDetails) of.Event {
	return of.Event{ProviderName: Name, EventType: kind, ProviderEventDetails: details}
}

// say emits an event of a run, or holds it until the start has been announced. The lock is held.
func (p *Provider) say(r *run, kind of.EventType, details of.ProviderEventDetails) {
	event := p.event(kind, details)
	if !r.announced {
		r.held = append(r.held, event)
		return
	}
	p.emitter.emit(event)
}

// settle gives the start its outcome. The lock is held.
func (r *run) settle(err error) {
	if !r.settled {
		r.settled, r.err = true, err
		close(r.done)
	}
}

func initError(code of.ErrorCode, message string) error {
	return &of.ProviderInitError{ErrorCode: code, Message: message}
}

// Init connects to the edge. See InitWithContext.
func (p *Provider) Init(evaluation of.EvaluationContext) error {
	return p.InitWithContext(context.Background(), evaluation)
}

// InitWithContext connects to the edge and returns when the flags are there, from the edge or
// from the saved copy, or with a *openfeature.ProviderInitError. A provider that failed to start
// keeps trying until it is shut down; ctx limits only the wait.
func (p *Provider) InitWithContext(ctx context.Context, _ of.EvaluationContext) error {
	p.mu.Lock()
	if r := p.run; r != nil {
		p.mu.Unlock()
		return p.again(ctx, r)
	}
	r := p.begin()
	p.mu.Unlock()

	select {
	case <-r.done:
	case <-ctx.Done():
		p.mu.Lock()
		if p.run == r && !r.settled {
			r.phase = failed
			r.settle(initError(of.GeneralCode, "the start was given up: "+ctx.Err().Error()))
		}
		p.mu.Unlock()
		<-r.done
	}
	p.deleted(ctx, r)

	p.mu.Lock()
	defer p.mu.Unlock()
	r.stopConnect()
	if p.run != r && p.run != nil {
		// Another run has begun meanwhile: its listeners would take an event for its own.
		return r.err
	}
	// The event comes before Init returns, and what the source said meanwhile after it.
	held := r.held
	r.held, r.announced = nil, true
	var failure *of.ProviderInitError
	switch {
	case errors.As(r.err, &failure):
		p.emitter.emit(p.event(of.ProviderError, of.ProviderEventDetails{Message: failure.Message, ErrorCode: failure.ErrorCode}))
	default:
		p.emitter.emit(p.event(of.ProviderReady, of.ProviderEventDetails{}))
	}
	p.emitter.after()
	for _, event := range held {
		p.emitter.emit(event)
	}
	return r.err
}

// deleted waits, after a refusal at the start, until the copy of the flags is deleted: an
// application that stops on the error of Init must not leave it behind. At most CloseTimeout.
func (p *Provider) deleted(ctx context.Context, r *run) {
	p.mu.Lock()
	var done <-chan struct{}
	if r.refused && r.writer != nil {
		done = r.writer.idle()
	}
	p.mu.Unlock()
	if done == nil {
		return
	}
	ctx, cancel := context.WithTimeout(ctx, p.options.CloseTimeout)
	defer cancel()
	select {
	case <-done:
	case <-ctx.Done():
		p.logger.Warn("Biatec Feature: the copy of the flags is not deleted yet")
	}
}

// again answers an Init of a provider that is initialized, which the SDK calls when a provider is
// set for a second domain.
func (p *Provider) again(ctx context.Context, r *run) error {
	select {
	case <-r.done:
	case <-ctx.Done():
		return initError(of.GeneralCode, ctx.Err().Error())
	}
	p.deleted(ctx, r)
	p.mu.Lock()
	defer p.mu.Unlock()
	switch r.phase {
	case ready:
		return nil
	case stale:
		p.emitter.after()
		p.say(r, of.ProviderStale, of.ProviderEventDetails{Message: "the edge cannot be reached"})
		return nil
	case fatal:
		return initError(of.ProviderFatalCode, "the settings of the provider cannot be used")
	}
	return initError(of.GeneralCode, "the provider has no flags")
}

// begin starts a run. The lock is held.
func (p *Provider) begin() *run {
	ctx, cancel := context.WithCancel(context.Background())
	r := &run{cancel: cancel, done: make(chan struct{}), engine: newEngine(), watching: make(chan struct{}), stopRefresh: func() {}}
	p.run = r
	p.emitter.reset()
	if p.cache != nil {
		p.cache.clear()
	}
	if p.options.Collector != nil {
		r.collector = p.options.Collector()
	}
	if r.store = p.newStore(); r.store != nil {
		r.writer = newCopyWriter(r.store, func(err error) {
			p.mu.Lock()
			r.lastSaved = ""
			p.mu.Unlock()
			p.logger.Warn("Biatec Feature: the copy of the flags was not saved", "error", err)
		}, p.written)
		p.scheduleRefresh(r)
	}
	r.stopConnect = p.clock.AfterFunc(p.options.ConnectTimeout, func() { p.giveUp(r) })
	go func() {
		defer close(r.watching)
		p.source.Watch(ctx, listener{p, r})
	}()
	return r
}

func (p *Provider) newStore() CopyStore {
	c := p.options.Copy
	if p.options.Store != nil || c == nil {
		return p.options.Store
	}
	// The key is part of the name, so that two keys without a project do not share a copy.
	id := copyID(p.options.Address, p.options.Project, p.options.Key, p.options.Domain)
	if c.Redis != nil {
		return newRedisCopy(*c.Redis, id, p.options.Key, c.MaxAge, p.clock, p.logger)
	}
	return newDiskCopy(c.Directory, id, p.clock)
}

// scheduleRefresh writes the copy again while ready, because the stream sends nothing when the
// flags do not change. The lock is held.
func (p *Provider) scheduleRefresh(r *run) {
	var maxAge, every time.Duration
	if c := p.options.Copy; c != nil {
		maxAge, every = c.MaxAge, c.Refresh
	}
	if every <= 0 {
		every = defaultRefresh
		if maxAge > 0 {
			every = min(every, maxAge/4)
		}
	}
	r.stopRefresh = p.clock.AfterFunc(max(every, minRefresh), func() {
		p.mu.Lock()
		defer p.mu.Unlock()
		if p.run != r {
			return
		}
		if r.phase == ready && r.current != nil {
			p.save(r, *r.current, true)
		}
		p.scheduleRefresh(r)
	})
}

type listener struct {
	provider *Provider
	run      *run
}

func (l listener) Snapshot(s Snapshot) { l.provider.received(l.run, s) }

func (l listener) Failure(f Failure) { l.provider.failure(l.run, f) }

func fingerprint(s Snapshot) string {
	// A context of the edge is plain data.
	text, _ := appendJSON(appendString(nil, s.Flags), s.Context)
	return string(text)
}

// save writes the copy if the flags are not those written. The lock is held.
func (p *Provider) save(r *run, s Snapshot, always bool) {
	if r.writer == nil {
		return
	}
	print := fingerprint(s)
	if print == r.lastSaved && !always {
		return
	}
	r.lastSaved = print
	r.writer.write(s)
}

// apply takes flags that the engine has loaded into use and empties the cache. The lock is held.
func (p *Provider) apply(r *run, set *flagSet, s Snapshot) {
	for flag, why := range set.invalid {
		p.logger.Warn("Biatec Feature: a flag cannot be used", "flag", flag, "error", why)
	}
	r.set, r.context = set, s.Context
	if p.cache != nil {
		p.cache.clear()
	}
}

// engineOf is the engine that new flags of a run go into, or nil if they are not wanted.
func (p *Provider) engineOf(r *run) *engine {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.run != r || r.phase == fatal {
		return nil
	}
	return r.engine
}

// received loads outside the lock, which evaluations take, and swaps under it.
func (p *Provider) received(r *run, s Snapshot) {
	r.loading.Lock()
	defer r.loading.Unlock()
	engine := p.engineOf(r)
	if engine == nil {
		return
	}
	set, err := engine.load([]byte(s.Flags))
	p.mu.Lock()
	// Shut down or refused meanwhile: the flags are not wanted any more.
	if p.run != r || r.engine != engine || r.phase == fatal {
		p.mu.Unlock()
		return
	}
	if err != nil {
		r.unreadable = r.unreadable || r.phase == starting
		p.mu.Unlock()
		// The flags before stay in use.
		p.logger.Error("Biatec Feature: the flags that the edge sent cannot be read", "error", err)
		return
	}
	p.apply(r, set, s)
	r.current, r.unreadable = &s, false
	before := r.phase
	// After a start from the copy or an outage, the copy says again that the edge confirmed it.
	p.save(r, s, before != ready)
	r.phase = ready
	if before == starting {
		r.settle(nil)
	} else {
		if before != ready {
			p.say(r, of.ProviderReady, of.ProviderEventDetails{Message: "the edge can be reached again"})
		}
		if len(set.changed) > 0 {
			p.say(r, of.ProviderConfigChange, of.ProviderEventDetails{FlagChanges: set.changed})
		}
	}
	p.mu.Unlock()
	engine.publish(set)
}

func (p *Provider) failure(r *run, f Failure) {
	var old *engine
	// Closed after the lock is released: a load may be under way.
	defer func() {
		if old != nil {
			old.close()
		}
	}()
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.run != r || r.phase == fatal {
		return
	}
	if !f.Refused {
		r.unreadable = false
		p.logger.Warn("Biatec Feature: the edge cannot be reached", "error", f.Message)
		switch r.phase {
		case starting:
			p.useCopy(r)
		case ready:
			r.phase = stale
			p.say(r, of.ProviderStale, of.ProviderEventDetails{Message: f.Message})
		}
		return
	}
	p.logger.Warn("Biatec Feature: the edge refuses", "error", f.Message)
	// The key or the project is not valid, so the flags are not trusted. A refusal may end, so the
	// source keeps asking; settings that cannot be used never change.
	before := r.phase
	code := of.GeneralCode
	r.phase = failed
	if f.Fatal {
		r.phase, code = fatal, of.ProviderFatalCode
		r.cancel()
	}
	old = r.engine
	r.engine, r.set, r.context, r.current, r.lastSaved = newEngine(), nil, nil, nil, ""
	if p.cache != nil {
		p.cache.clear()
	}
	if r.writer != nil {
		r.writer.clear()
	}
	if before == starting {
		r.refused = true
		message := "the edge refuses this key: " + f.Message
		if f.Fatal {
			message = f.Message
		}
		r.settle(initError(code, message))
	} else if before != r.phase {
		p.say(r, of.ProviderError, of.ProviderEventDetails{Message: f.Message, ErrorCode: code})
	}
}

// useCopy starts reading the saved copy, once until it is asked again. The lock is held.
func (p *Provider) useCopy(r *run) <-chan struct{} {
	if r.store == nil {
		return closed
	}
	if r.copyRead == nil {
		r.copyRead = make(chan struct{})
		go p.startFromCopy(r, r.store, r.copyRead)
	}
	return r.copyRead
}

// startFromCopy starts from the saved flags. The edge may still answer, and then replaces them.
func (p *Provider) startFromCopy(r *run, store CopyStore, done chan struct{}) {
	defer close(done)
	p.mu.Lock()
	first := p.written
	p.mu.Unlock()
	// After the writes of a run that closed: it may have had to delete the copy.
	if first != nil {
		<-first
	}
	if p.engineOf(r) == nil {
		return
	}
	saved, found := store.Read(context.Background())
	r.loading.Lock()
	defer r.loading.Unlock()
	p.mu.Lock()
	// The copy is for an edge that cannot be reached, not for one whose flags cannot be read.
	wanted := p.run == r && r.phase == starting && !r.settled && !r.unreadable
	engine := r.engine
	p.mu.Unlock()
	if !wanted {
		return
	}
	if !found {
		p.logger.Warn("Biatec Feature: there is no copy of the flags to start from")
		return
	}
	if maxAge := p.options.maxAge(); maxAge > 0 {
		// A time in the future is a clock that went wrong, or a file that somebody made.
		if age := p.clock.Now().Sub(saved.SavedAt); age > maxAge || age < -futureTolerance {
			p.logger.Warn("Biatec Feature: the copy of the flags is too old to use")
			return
		}
	}
	set, err := engine.load([]byte(saved.Flags))
	if err != nil {
		p.logger.Warn("Biatec Feature: the copy of the flags cannot be read", "error", err)
		return
	}
	p.mu.Lock()
	if p.run != r || r.engine != engine || r.phase != starting || r.settled {
		p.mu.Unlock()
		return
	}
	p.apply(r, set, saved.Snapshot)
	r.lastSaved = fingerprint(saved.Snapshot)
	r.phase = stale
	p.logger.Warn("Biatec Feature: starting with the copy of the flags")
	// Goes out after the READY of Init.
	p.say(r, of.ProviderStale, of.ProviderEventDetails{Message: "the flags are from a copy"})
	r.settle(nil)
	p.mu.Unlock()
	engine.publish(set)
}

func (o Options) maxAge() time.Duration {
	if o.Copy == nil {
		return 0
	}
	return o.Copy.MaxAge
}

// giveUp runs when the start has waited long enough.
func (p *Provider) giveUp(r *run) {
	p.mu.Lock()
	if p.run != r || r.settled {
		p.mu.Unlock()
		return
	}
	// A read that began when the connection failed, and found nothing, is tried once more: the
	// store may have been away for a moment.
	early := r.copyRead != nil
	read := p.useCopy(r)
	p.mu.Unlock()
	<-read
	if early {
		p.mu.Lock()
		if p.run != r || r.settled {
			p.mu.Unlock()
			return
		}
		r.copyRead = nil
		read = p.useCopy(r)
		p.mu.Unlock()
		<-read
	}
	// Flags that the edge just sent may still be loading.
	r.loading.Lock()
	defer r.loading.Unlock()
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.run != r || r.settled {
		return
	}
	r.phase = failed
	message := fmt.Sprintf("the edge cannot be reached within %s", p.options.ConnectTimeout)
	switch {
	case r.unreadable:
		message = "the flags that the edge sent cannot be read"
	case r.store != nil:
		message += ", and there is no usable copy of the flags"
	}
	r.settle(initError(of.GeneralCode, message))
}

// Shutdown stops the provider. It can be initialized again.
func (p *Provider) Shutdown() { _ = p.ShutdownWithContext(context.Background()) }

// ShutdownWithContext stops the stream, delivers what is left of the events and waits for the
// writes of the copy, at most CloseTimeout or until ctx is done.
func (p *Provider) ShutdownWithContext(ctx context.Context) error {
	// Everything of the run is taken and reset before anything is waited for: the SDK may
	// initialize the provider again while it is still closing.
	p.mu.Lock()
	r := p.run
	if r == nil {
		p.mu.Unlock()
		return nil
	}
	p.run = nil
	r.cancel()
	r.stopConnect()
	r.stopRefresh()
	// Somebody who still waits for the start is told.
	r.settle(initError(of.GeneralCode, "the provider was shut down"))
	if p.cache != nil {
		p.cache.clear()
	}
	written := closed
	if r.writer != nil {
		written = make(chan struct{})
		pending, store, own := r.writer.idle(), r.store, r.store != p.options.Store
		done := written
		// The store is closed once its writes are done, also when nobody waits for that any more.
		go func() {
			<-pending
			if own {
				_ = store.Close()
			}
			close(done)
		}()
		p.written = written
	}
	p.mu.Unlock()
	r.engine.close()

	// A server or a store that does not answer must not keep the application from stopping.
	ctx, cancel := context.WithTimeout(ctx, p.options.CloseTimeout)
	defer cancel()
	delivered := make(chan struct{})
	go func() {
		defer close(delivered)
		if r.collector != nil {
			_ = r.collector.Close(ctx)
		}
	}()
	for _, done := range []<-chan struct{}{written, delivered, r.watching} {
		select {
		case <-done:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	return nil
}

// syncContext is what the edge adds to every evaluation.
func (p *Provider) syncContext() map[string]any {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.run == nil {
		return nil
	}
	return p.run.context
}

// EventLosses tells what the events of this provider left out, so that an application can see
// that it happens. It stays 0 with a Collector of your own.
func (p *Provider) EventLosses() EventLosses {
	return EventLosses{Exposures: p.losses.exposures.Load(), Tracked: p.losses.tracked.Load(), Fields: p.losses.fields.Load()}
}

// events is the collector of the run. Experiment data that goes nowhere is a mistake that
// nothing else would show, so it is said once.
func (p *Provider) events(wanted bool) Collector {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.run != nil && p.run.collector != nil {
		return p.run.collector
	}
	if wanted && p.options.Collector == nil && !p.warnedEvents {
		p.warnedEvents = true
		p.logger.Warn("Biatec Feature: exposures and tracked events are not sent, because the option URL is not set")
	}
	return nil
}

// Track records something that an experiment measures. Events without a targeting key belong to
// nobody and are left out. The value is 1 when the details are the zero value, which is how
// no value is said in Go; NewTrackingEventDetails(0) sends 0.
func (p *Provider) Track(_ context.Context, name string, evaluation of.EvaluationContext, details of.TrackingEventDetails) {
	defer func() {
		if failure := recover(); failure != nil {
			p.logger.Warn("Biatec Feature: an event was not recorded", "error", failure)
		}
	}()
	collector := p.events(true)
	if collector == nil || evaluation.TargetingKey() == "" {
		return
	}
	value := details.Value()
	if reflect.ValueOf(details).IsZero() {
		value = 1
	}
	collector.Track(name, evaluation.TargetingKey(), value, details.Attributes())
}

// answer is what an evaluation gave.
type answer struct {
	// Nil with hasValue false: the application uses its own default.
	value    any
	hasValue bool
	variant  string
	reason   of.Reason
	metadata of.FlagMetadata
	code     of.ErrorCode
	message  string
}

func (a answer) copy() answer {
	a.value = clone(a.value)
	metadata := of.FlagMetadata{}
	for name, value := range a.metadata {
		metadata[name] = value
	}
	a.metadata = metadata
	return a
}

func errorAnswer(code of.ErrorCode, message string) answer {
	return answer{reason: of.ErrorReason, code: code, message: message, metadata: of.FlagMetadata{}}
}

func (a answer) detail() of.ProviderResolutionDetail {
	detail := of.ProviderResolutionDetail{Reason: a.reason, Variant: a.variant, FlagMetadata: a.metadata}
	if a.code != "" {
		detail.ResolutionError = of.NewResolutionError(a.code, a.message)
	}
	return detail
}

var engineTypes = map[of.Type]string{of.Boolean: "boolean", of.String: "string", of.Int: "integer", of.Float: "float", of.Object: "object"}

// resolve evaluates one flag. It never panics.
func (p *Provider) resolve(kind of.Type, flag string, flat of.FlattenedContext) (result answer) {
	defer func() {
		if failure := recover(); failure != nil {
			result = errorAnswer(of.GeneralCode, fmt.Sprintf("the evaluation failed: %v", failure))
		}
	}()
	p.mu.Lock()
	r := p.run
	var current phase
	var set *flagSet
	var engine *engine
	if r != nil {
		current, set, engine = r.phase, r.set, r.engine
	}
	p.mu.Unlock()
	switch {
	case current == fatal:
		return errorAnswer(of.ProviderFatalCode, "the settings of the provider cannot be used")
	case current == starting:
		return errorAnswer(of.ProviderNotReadyCode, "the provider is not initialized")
	case set == nil:
		return errorAnswer(of.FlagNotFoundCode, "there are no flags")
	}
	n := normalizer{faithful: true}
	var values any = map[string]any{}
	if flat != nil {
		var err error
		if values, err = n.value(map[string]any(flat), 0); err != nil {
			return errorAnswer(of.GeneralCode, "the context cannot be written: "+err.Error())
		}
	}
	var key string
	var generation uint64
	if p.cache != nil && n.faithful && !set.timed(flag) {
		if id, ok := cacheKey(kind, flag, values.(map[string]any)); ok {
			kept, current, found := p.cache.get(id)
			if found {
				return kept
			}
			key, generation = id, current
			// The flags may have changed since set was taken; the answer is then not kept.
			p.mu.Lock()
			if r.set != set {
				key = ""
			}
			p.mu.Unlock()
		}
	}
	result = p.evaluate(engine, set, kind, flag, values)
	// Only an answer that the flag gave: an error, or the default of the caller, is asked again.
	if key != "" && result.code == "" && result.variant != "" && result.reason != of.DisabledReason {
		p.cache.set(key, result, generation)
	}
	return result
}

func (p *Provider) evaluate(engine *engine, set *flagSet, kind of.Type, flag string, values any) answer {
	request := appendString([]byte(`{"flag":`), flag)
	request = appendString(append(request, `,"type":`...), engineTypes[kind])
	request = strconv.AppendInt(append(request, `,"now":`...), p.clock.Now().Unix(), 10)
	request, err := appendJSON(append(request, `,"context":`...), values)
	if err != nil {
		return errorAnswer(of.GeneralCode, "the context cannot be written: "+err.Error())
	}
	text, err := engine.evaluate(set, append(request, '}'))
	if err != nil {
		return errorAnswer(of.GeneralCode, "the evaluation failed: "+err.Error())
	}
	var read struct {
		Value        json.RawMessage `json:"value"`
		Variant      string          `json:"variant"`
		Reason       string          `json:"reason"`
		ErrorCode    string          `json:"errorCode"`
		ErrorMessage string          `json:"errorMessage"`
		FlagMetadata map[string]any  `json:"flagMetadata"`
	}
	if err := decode(text, &read); err != nil {
		return errorAnswer(of.GeneralCode, "the engine answered something that cannot be read")
	}
	result := answer{variant: read.Variant, reason: of.Reason(read.Reason), code: of.ErrorCode(read.ErrorCode), message: read.ErrorMessage, metadata: of.FlagMetadata{}}
	for name, value := range read.FlagMetadata {
		result.metadata[name] = plain(value, true)
	}
	// A flag set that names itself also says which version of it answered (Appendix D).
	if result.metadata["flagSetId"] != nil && result.metadata["version"] == nil {
		result.metadata["version"] = set.version
	}
	if result.code != "" {
		result.reason = of.ErrorReason
		return result
	}
	if read.Value != nil {
		var value any
		if err := decode(read.Value, &value); err != nil {
			return errorAnswer(of.GeneralCode, "the engine answered something that cannot be read")
		}
		result.value, result.hasValue = value, true
	}
	return result
}

// typed converts the value of an answer to the type that was asked for.
func typed[T any](a answer, fallback T, convert func(any) (T, bool)) of.GenericResolutionDetail[T] {
	result := of.GenericResolutionDetail[T]{Value: fallback}
	if a.code == "" && a.hasValue {
		if value, ok := convert(a.value); ok {
			result.Value = value
		} else {
			a = errorAnswer(of.TypeMismatchCode, "the value of the flag is not of the type asked for")
		}
	}
	result.ProviderResolutionDetail = a.detail()
	return result
}

// BooleanEvaluation resolves a boolean flag.
func (p *Provider) BooleanEvaluation(_ context.Context, flag string, fallback bool, flat of.FlattenedContext) of.BoolResolutionDetail {
	return typed(p.resolve(of.Boolean, flag, flat), fallback, func(v any) (bool, bool) { b, ok := v.(bool); return b, ok })
}

// StringEvaluation resolves a string flag.
func (p *Provider) StringEvaluation(_ context.Context, flag string, fallback string, flat of.FlattenedContext) of.StringResolutionDetail {
	return typed(p.resolve(of.String, flag, flat), fallback, func(v any) (string, bool) { s, ok := v.(string); return s, ok })
}

func toInt(v any) (int64, bool) {
	number, ok := v.(json.Number)
	if !ok {
		return 0, false
	}
	if i, err := strconv.ParseInt(string(number), 10, 64); err == nil {
		return i, true
	}
	// A number with no fraction, such as 2.0. A fraction is not cut.
	f, err := number.Float64()
	if err != nil || f != math.Trunc(f) || f < math.MinInt64 || f >= math.MaxInt64 {
		return 0, false
	}
	return int64(f), true
}

// IntEvaluation resolves an integer flag.
func (p *Provider) IntEvaluation(_ context.Context, flag string, fallback int64, flat of.FlattenedContext) of.IntResolutionDetail {
	return typed(p.resolve(of.Int, flag, flat), fallback, toInt)
}

// FloatEvaluation resolves a float flag.
func (p *Provider) FloatEvaluation(_ context.Context, flag string, fallback float64, flat of.FlattenedContext) of.FloatResolutionDetail {
	return typed(p.resolve(of.Float, flag, flat), fallback, func(v any) (float64, bool) {
		number, ok := v.(json.Number)
		if !ok {
			return 0, false
		}
		f, err := number.Float64()
		return f, err == nil
	})
}

// ObjectEvaluation resolves a structure flag: a map, with float64 for its numbers.
func (p *Provider) ObjectEvaluation(_ context.Context, flag string, fallback any, flat of.FlattenedContext) of.InterfaceResolutionDetail {
	return typed(p.resolve(of.Object, flag, flat), fallback, func(v any) (any, bool) {
		object, ok := v.(map[string]any)
		if !ok {
			return nil, false
		}
		return plain(clone(object), false), true
	})
}
