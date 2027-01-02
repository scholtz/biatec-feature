package biatec

import (
	"bytes"
	"context"
	"crypto/sha256"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"runtime"
	"sync"
	"sync/atomic"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/api"
)

// The engine of the edge as a WebAssembly module, see docs/ENGINE-WASM.md.
//
//go:embed biatec_engine.wasm
var engineModule []byte

const (
	abiVersion = 1
	// 1 GiB: an instance that reaches it traps instead of taking all the memory.
	memoryPages = 16384
	maxSlots    = 4
)

type compiled struct {
	runtime wazero.Runtime
	module  wazero.CompiledModule
}

// The module is compiled once for the process.
var compile = sync.OnceValues(func() (*compiled, error) {
	ctx := context.Background()
	r := wazero.NewRuntimeWithConfig(ctx, wazero.NewRuntimeConfig().WithMemoryLimitPages(memoryPages))
	m, err := r.CompileModule(ctx, engineModule)
	if err != nil {
		return nil, fmt.Errorf("the engine module cannot be compiled: %w", err)
	}
	return &compiled{r, m}, nil
})

// instance is one instance of the module. It is used by one goroutine at a time.
type instance struct {
	module api.Module
}

func newInstance() (*instance, error) {
	c, err := compile()
	if err != nil {
		return nil, err
	}
	ctx := context.Background()
	m, err := c.runtime.InstantiateModule(ctx, c.module, wazero.NewModuleConfig().WithName(""))
	if err != nil {
		return nil, fmt.Errorf("the engine module cannot be started: %w", err)
	}
	i := &instance{m}
	version, err := m.ExportedFunction("biatec_abi_version").Call(ctx)
	if err != nil || uint32(version[0]) != abiVersion {
		i.close()
		return nil, errors.New("the engine module has another ABI than this provider")
	}
	return i, nil
}

func (i *instance) close() { _ = i.module.Close(context.Background()) }

var errTooLarge = errors.New("the input is larger than the engine takes")

// call hands input to one function of the module and returns a copy of its answer. After an error
// that is not errTooLarge the instance must not be used again.
func (i *instance) call(name string, input []byte) ([]byte, error) {
	ctx := context.Background()
	var pointer uint64
	length := uint64(len(input))
	if length > 0 {
		result, err := i.module.ExportedFunction("biatec_alloc").Call(ctx, length)
		if err != nil {
			return nil, err
		}
		if pointer = uint64(uint32(result[0])); pointer == 0 {
			return nil, errTooLarge
		}
		if !i.module.Memory().Write(uint32(pointer), input) {
			return nil, errors.New("the engine gave memory outside of its own")
		}
	}
	result, err := i.module.ExportedFunction(name).Call(ctx, pointer, length)
	if err != nil {
		return nil, err
	}
	packed := result[0]
	if length > 0 {
		if _, err := i.module.ExportedFunction("biatec_free").Call(ctx, pointer, length); err != nil {
			return nil, err
		}
	}
	answer, ok := i.module.Memory().Read(uint32(packed>>32), uint32(packed))
	if !ok {
		return nil, errors.New("the engine answered outside of its memory")
	}
	return bytes.Clone(answer), nil
}

// flagSet is one configuration that loaded. It does not change.
type flagSet struct {
	document []byte
	version  string
	// Flags whose targeting may answer differently for the same context. Found when the cache
	// first asks, outside the lock of the provider.
	timedOnce  sync.Once
	timedFlags map[string]bool
	// The changed flags compared with the set before.
	changed []string
	// The flags that cannot be used, with the reason.
	invalid map[string]string
}

// timed tells whether the answer of a flag may depend on the time.
func (s *flagSet) timed(flag string) bool {
	s.timedOnce.Do(func() { s.timedFlags = timeDependent(s.document, s.invalid) })
	return s.timedFlags[flag]
}

type slot struct {
	mu       sync.Mutex
	instance *instance
	loaded   *flagSet
}

// engine holds instances of the module for parallel evaluations, all with the same flags.
type engine struct {
	// One load at a time.
	loading sync.Mutex
	current atomic.Pointer[flagSet]
	slots   []*slot
	// Loads the documents in order, so that it can say what changed, and so that no evaluation
	// waits for a load.
	loader slot
	next   atomic.Uint64
	closed atomic.Bool
	create func() (*instance, error)
}

func newEngine() *engine {
	e := &engine{slots: make([]*slot, min(max(runtime.GOMAXPROCS(0), 1), maxSlots)), create: newInstance}
	for i := range e.slots {
		e.slots[i] = &slot{}
	}
	return e
}

type loadAnswer struct {
	Changed []string          `json:"changed"`
	Invalid map[string]string `json:"invalid"`
	Error   *struct {
		Code    string `json:"code"`
		Message string `json:"message"`
	} `json:"error"`
}

// ensure brings the instance of a slot to a flag set. The slot is locked.
func (s *slot) ensure(e *engine, set *flagSet) error {
	if s.instance == nil {
		created, err := e.create()
		if err != nil {
			return err
		}
		s.instance, s.loaded = created, nil
	}
	if s.loaded == set || set == nil {
		return nil
	}
	answer, err := s.instance.call("biatec_load", set.document)
	if err == nil {
		var result loadAnswer
		if err = json.Unmarshal(answer, &result); err == nil && result.Error != nil {
			err = errors.New(result.Error.Message)
		}
	}
	if err != nil {
		s.drop()
		return err
	}
	s.loaded = set
	return nil
}

func (s *slot) drop() {
	if s.instance != nil {
		s.instance.close()
		s.instance, s.loaded = nil, nil
	}
}

// load replaces the flags. When the document cannot be used, the flags before stay.
func (e *engine) load(document []byte) (*flagSet, error) {
	e.loading.Lock()
	defer e.loading.Unlock()
	first := &e.loader
	first.mu.Lock()
	defer first.mu.Unlock()
	if e.closed.Load() {
		return nil, errors.New("the engine is closed")
	}
	if err := first.ensure(e, e.current.Load()); err != nil {
		return nil, err
	}
	answer, err := first.instance.call("biatec_load", document)
	if err != nil {
		first.drop()
		return nil, err
	}
	var result loadAnswer
	if err := json.Unmarshal(answer, &result); err != nil {
		first.drop()
		return nil, err
	}
	if result.Error != nil {
		return nil, errors.New(result.Error.Message)
	}
	sum := sha256.Sum256(document)
	set := &flagSet{
		document: bytes.Clone(document),
		version:  hex.EncodeToString(sum[:])[:16],
		changed:  result.Changed,
		invalid:  result.Invalid,
	}
	first.loaded = set
	e.current.Store(set)
	return set, nil
}

// publish gives the instance that has loaded set to the first slot, which evaluations take first,
// and takes the one of that slot for the next load.
func (e *engine) publish(set *flagSet) {
	e.loading.Lock()
	defer e.loading.Unlock()
	e.loader.mu.Lock()
	defer e.loader.mu.Unlock()
	first := e.slots[0]
	first.mu.Lock()
	defer first.mu.Unlock()
	if !e.closed.Load() && e.loader.loaded == set && first.loaded != set {
		first.instance, e.loader.instance = e.loader.instance, first.instance
		first.loaded, e.loader.loaded = e.loader.loaded, first.loaded
	}
}

// acquire locks a free slot, or waits for one.
func (e *engine) acquire() *slot {
	for _, s := range e.slots {
		if s.mu.TryLock() {
			return s
		}
	}
	s := e.slots[e.next.Add(1)%uint64(len(e.slots))]
	s.mu.Lock()
	return s
}

// evaluate answers one request with the flags of set. The answer is JSON of the module.
func (e *engine) evaluate(set *flagSet, request []byte) ([]byte, error) {
	s := e.acquire()
	defer s.mu.Unlock()
	if e.closed.Load() {
		return nil, errors.New("the provider was shut down")
	}
	if err := s.ensure(e, set); err != nil {
		return nil, err
	}
	answer, err := s.instance.call("biatec_evaluate", request)
	if err != nil && !errors.Is(err, errTooLarge) {
		// A trap: this instance is lost. The next evaluation starts a new one.
		s.drop()
	}
	return answer, err
}

func (e *engine) close() {
	e.closed.Store(true)
	for _, s := range append([]*slot{&e.loader}, e.slots...) {
		s.mu.Lock()
		s.drop()
		s.mu.Unlock()
	}
}
