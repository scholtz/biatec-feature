package biatec

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io/fs"
	"math"
	"os"
	"path/filepath"
	"sync"
	"time"
)

// Saved is a copy of the flags.
type Saved struct {
	Snapshot
	// SavedAt is when the copy was written.
	SavedAt time.Time
}

// CopyStore keeps the flags between two starts of the application.
type CopyStore interface {
	// Read returns the copy, or false if there is none or it cannot be used.
	Read(ctx context.Context) (Saved, bool)
	Write(ctx context.Context, snapshot Snapshot) error
	// Clear deletes the copy. A copy that cannot be deleted now is not used until it is gone.
	Clear(ctx context.Context)
	// Close releases what the store holds. The store may be used again.
	Close() error
}

// copyID names the copy of one edge, project, key and domain.
func copyID(address, project, key, domain string) string {
	sum := sha256.Sum256([]byte(trimKey(key)))
	parts := []any{address, project, hex.EncodeToString(sum[:])}
	if domain != "" {
		parts = append(parts, domain)
	}
	// Strings and a list can always be written.
	text, _ := appendJSON(nil, parts)
	id := sha256.Sum256(text)
	return hex.EncodeToString(id[:])
}

// appendContent writes the members of a copy: id, flags, context and time.
func appendContent(b []byte, id string, snapshot Snapshot, savedAt time.Time) ([]byte, error) {
	b = appendString(append(b, `"id":`...), id)
	b = appendString(append(b, `,"flags":`...), snapshot.Flags)
	if snapshot.Context != nil {
		var err error
		if b, err = appendJSON(append(b, `,"context":`...), snapshot.Context); err != nil {
			return nil, err
		}
	}
	b = append(b, `,"savedAt":`...)
	return appendJSON(b, savedAt.UnixMilli())
}

// content is a copy as it is read.
type content struct {
	Version int             `json:"version"`
	ID      string          `json:"id"`
	Flags   *string         `json:"flags"`
	Context json.RawMessage `json:"context"`
	SavedAt *json.Number    `json:"savedAt"`
}

// saved checks a copy and returns it.
func (c content) saved(id string) (Saved, bool) {
	if c.ID != id || c.Flags == nil || c.SavedAt == nil {
		return Saved{}, false
	}
	millis, err := c.SavedAt.Float64()
	// A time that no clock shows would overflow: ECMAScript dates end here.
	if err != nil || math.Abs(millis) > 8.64e15 {
		return Saved{}, false
	}
	result := Saved{Snapshot: Snapshot{Flags: *c.Flags}, SavedAt: time.UnixMilli(int64(millis))}
	// A context that is not an object is left out.
	var context map[string]any
	if json.Unmarshal(c.Context, &context) == nil {
		result.Context = context
	}
	return result, true
}

// deletions are the copies that have to be deleted: none of them is used before it is gone. They
// are shared by all stores of the process.
type deletions struct {
	mu      sync.Mutex
	pending map[string]*int
	// Writes under way, also those that were given up. A note is not forgotten before they end.
	writing map[string]int
}

var pendingDeletions = &deletions{pending: map[string]*int{}, writing: map[string]int{}}

func (d *deletions) want(name string) *int {
	d.mu.Lock()
	defer d.mu.Unlock()
	// A pointer of its own for each request.
	request := new(int)
	d.pending[name] = request
	return request
}

func (d *deletions) of(name string) *int {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.pending[name]
}

// begin and end enclose a write that may finish after it was given up.
func (d *deletions) begin(name string) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.writing[name]++
}

func (d *deletions) end(name string) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.writing[name]--; d.writing[name] == 0 {
		delete(d.writing, name)
	}
}

// done forgets a request whose copy is gone or replaced. A request made since then stays.
func (d *deletions) done(name string, request *int) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if request != nil && d.pending[name] == request && d.writing[name] == 0 {
		delete(d.pending, name)
	}
}

// diskCopy keeps the flags in a file. The name tells the edge and the project, the content does
// not hold the key, and only the owner can read it.
type diskCopy struct {
	directory, file, id string
	clock               Clock
}

func newDiskCopy(directory, id string, clock Clock) *diskCopy {
	return &diskCopy{directory: directory, file: filepath.Join(directory, id[:24]+".json"), id: id, clock: clock}
}

func (d *diskCopy) remove() error {
	if err := os.Remove(d.file); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	return nil
}

func (d *diskCopy) Read(context.Context) (Saved, bool) {
	if wanted := pendingDeletions.of(d.file); wanted != nil {
		if d.remove() == nil {
			pendingDeletions.done(d.file, wanted)
		}
		return Saved{}, false
	}
	info, err := os.Stat(d.file)
	// A file that somebody else put there is not ours.
	if err != nil || !info.Mode().IsRegular() || !ownedByUser(info) {
		return Saved{}, false
	}
	text, err := os.ReadFile(d.file)
	var read content
	if err != nil || json.Unmarshal(text, &read) != nil || read.Version != 1 {
		return Saved{}, false
	}
	return read.saved(d.id)
}

func (d *diskCopy) Write(_ context.Context, snapshot Snapshot) (err error) {
	// A deletion that is asked for while this is written still counts.
	replaced := pendingDeletions.of(d.file)
	text, err := appendContent([]byte(`{"version":1,`), d.id, snapshot, d.clock.Now())
	if err != nil {
		return err
	}
	if err := os.MkdirAll(d.directory, 0o700); err != nil {
		return err
	}
	// Written next to the file and renamed, so that nobody reads half of it. It has mode 0600.
	temporary, err := os.CreateTemp(d.directory, "*.tmp")
	if err != nil {
		return err
	}
	defer func() {
		if err != nil {
			_ = os.Remove(temporary.Name())
		}
	}()
	_, err = temporary.Write(append(text, '}'))
	if err = errors.Join(err, temporary.Chmod(0o600), temporary.Close()); err != nil {
		return err
	}
	if err = os.Rename(temporary.Name(), d.file); err != nil {
		return err
	}
	pendingDeletions.done(d.file, replaced)
	return nil
}

func (d *diskCopy) Clear(context.Context) {
	wanted := pendingDeletions.want(d.file)
	if d.remove() == nil {
		pendingDeletions.done(d.file, wanted)
	}
}

func (*diskCopy) Close() error { return nil }

var closed = func() chan struct{} {
	c := make(chan struct{})
	close(c)
	return c
}()

// copyWriter writes and deletes the copy one after the other. What arrives while a write is under
// way replaces what was waiting: never more than one operation under way and one waiting.
type copyWriter struct {
	store  CopyStore
	failed func(error)
	// What has to be done first: the writes of the run before.
	after <-chan struct{}

	mu       sync.Mutex
	clearing bool
	next     *Snapshot
	busy     chan struct{}
}

func newCopyWriter(store CopyStore, failed func(error), after <-chan struct{}) *copyWriter {
	if after == nil {
		after = closed
	}
	return &copyWriter{store: store, failed: failed, after: after}
}

func (w *copyWriter) write(snapshot Snapshot) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.next = &snapshot
	w.schedule()
}

// clear deletes the copy after a write that is under way, so that it does not bring it back.
func (w *copyWriter) clear() {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.clearing, w.next = true, nil
	w.schedule()
}

// idle is closed when everything asked for so far is done.
func (w *copyWriter) idle() <-chan struct{} {
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.busy == nil {
		return w.after
	}
	return w.busy
}

func (w *copyWriter) schedule() {
	if w.busy != nil {
		select {
		case <-w.busy:
		default:
			return
		}
	}
	w.busy = make(chan struct{})
	go w.run(w.busy)
}

func (w *copyWriter) run(done chan struct{}) {
	<-w.after
	for {
		w.mu.Lock()
		clearing, next := w.clearing, w.next
		w.clearing, w.next = false, nil
		if !clearing && next == nil {
			// Closed under the lock, so that nothing is added to a writer that ends.
			close(done)
			w.mu.Unlock()
			return
		}
		w.mu.Unlock()
		if clearing {
			w.store.Clear(context.Background())
		}
		if next != nil {
			if err := w.store.Write(context.Background(), *next); err != nil {
				w.failed(err)
			}
		}
	}
}
