package biatec

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
)

const address = "edge.example.com:8013"

var savedAt = time.UnixMilli(1798900000000)

type fakeRedis struct {
	mu                     sync.Mutex
	values                 map[string]string
	ttl                    time.Duration
	getErr, setErr, delErr error
	hang                   chan struct{}
	closed                 int
}

func (r *fakeRedis) Get(_ context.Context, key string) (string, bool, error) {
	if r.hang != nil {
		<-r.hang
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	value, ok := r.values[key]
	return value, ok, r.getErr
}

func (r *fakeRedis) Set(_ context.Context, key, value string, ttl time.Duration) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.setErr == nil {
		if r.values == nil {
			r.values = map[string]string{}
		}
		r.values[key], r.ttl = value, ttl
	}
	return r.setErr
}

func (r *fakeRedis) Del(_ context.Context, key string) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.delErr == nil {
		delete(r.values, key)
	}
	return r.delErr
}

type closingRedis struct{ *fakeRedis }

func (r closingRedis) Close() error { r.closed++; return nil }

type golden struct {
	project, domain, key, flags string
	context                     map[string]any
	id, body, mac               string
}

// The examples of docs/PROVIDERS.md, section 6.
var examples = []golden{
	{
		"shop", "", "server-key\n", `{"flags":{}}`, map[string]any{"region": "eu"},
		"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7",
		`{"id":"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7","flags":"{\"flags\":{}}","context":{"region":"eu"},"savedAt":1798900000000}`,
		"pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ=",
	},
	{
		"shop", "ž obchod <&>", "\t server-<&>-key\u00a0\n", `{"flags":{},"metadata":{"owner":"Žofia <&> /"}}`, map[string]any{"city": "Košice"},
		"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd",
		`{"id":"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd","flags":"{\"flags\":{},\"metadata\":{\"owner\":\"Žofia <&> /\"}}","context":{"city":"Košice"},"savedAt":1798900000000}`,
		"aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII=",
	},
}

func TestGoldenVectors(t *testing.T) {
	clock := &fakeClock{now: savedAt}
	for _, g := range examples {
		id := copyID(address, g.project, g.key, g.domain)
		if id != g.id {
			t.Fatal(id)
		}
		redis := &fakeRedis{}
		store := newRedisCopy(RedisOptions{Client: redis}, id, g.key, 0, clock, slogDiscard())
		snapshot := Snapshot{Flags: g.flags, Context: g.context}
		if err := store.Write(context.Background(), snapshot); err != nil {
			t.Fatal(err)
		}
		var value struct {
			Version   int
			Body, MAC string
		}
		if err := json.Unmarshal([]byte(redis.values["biatec:feature:copy:"+g.id]), &value); err != nil {
			t.Fatal(err)
		}
		if value.Version != 1 || value.Body != g.body || value.MAC != g.mac {
			t.Fatalf("%s\n%s", value.Body, value.MAC)
		}
		read, ok := store.Read(context.Background())
		if !ok || read.Flags != g.flags || !read.SavedAt.Equal(savedAt) {
			t.Fatal(read, ok)
		}
		directory := t.TempDir()
		disk := newDiskCopy(directory, id, clock)
		if err := disk.Write(context.Background(), snapshot); err != nil {
			t.Fatal(err)
		}
		file, err := os.ReadFile(filepath.Join(directory, g.id[:24]+".json"))
		if err != nil || string(file) != `{"version":1,`+g.body[1:] {
			t.Fatal(string(file), err)
		}
	}
}

func TestStringsAreWrittenAsECMAScriptDoes(t *testing.T) {
	for input, want := range map[string]string{
		"a\"\\\b\t\n\f\r\x01\x1f":   "\"a\\\"\\\\\\b\\t\\n\\f\\r\\u0001\\u001f\"",
		"/<>&\u2028\u2029\u007f€":   "\"/<>&\u2028\u2029\u007f€\"",
		"\xed\xa0\x80x\xed\xbf\xbf": `"\ud800x\udfff"`,
		"\xff":                      "\"\ufffd\"",
	} {
		if got := string(appendString(nil, input)); got != want {
			t.Errorf("%q: %s", input, got)
		}
	}
	// U+0085 stays, U+FEFF goes: the other way round than strings.TrimSpace.
	if got := trimKey("\ufeff\u2000\u3000 \u0085key\u0085\u2028\u202f"); got != "\u0085key\u0085" {
		t.Errorf("%q", got)
	}
	if _, err := appendJSON(nil, []any{func() {}}); err == nil {
		t.Fatal("a function")
	}
	if _, err := appendJSON(nil, map[string]any{"a": func() {}}); err == nil {
		t.Fatal("a function")
	}
}

func TestDiskCopy(t *testing.T) {
	ctx := context.Background()
	directory := filepath.Join(t.TempDir(), "copies")
	id := strings.Repeat("ab", 32)
	store := newDiskCopy(directory, id, &fakeClock{now: savedAt})
	if _, ok := store.Read(ctx); ok {
		t.Fatal("no file")
	}
	if err := store.Write(ctx, Snapshot{Flags: "f"}); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(store.file)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatal(info.Mode(), err)
	}
	if info, _ := os.Stat(directory); info.Mode().Perm() != 0o700 {
		t.Fatal(info.Mode())
	}
	if read, ok := store.Read(ctx); !ok || read.Flags != "f" || read.Context != nil {
		t.Fatal(read)
	}
	for _, text := range []string{
		"nonsense",
		`{"version":2,"id":"` + id + `","flags":"f","savedAt":1}`,
		`{"version":1,"id":"other","flags":"f","savedAt":1}`,
		`{"version":1,"id":"` + id + `","savedAt":1}`,
		`{"version":1,"id":"` + id + `","flags":"f"}`,
		`{"version":1,"id":"` + id + `","flags":"f","savedAt":1e999}`,
	} {
		if err := os.WriteFile(store.file, []byte(text), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, ok := store.Read(ctx); ok {
			t.Error(text)
		}
	}
	if err := os.WriteFile(store.file, []byte(`{"version":1,"id":"`+id+`","flags":"f","context":[1],"savedAt":1}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if read, ok := store.Read(ctx); !ok || read.Context != nil {
		t.Fatal("a context that is no object is left out")
	}
	if os.Getuid() == 0 {
		if err := os.Chown(store.file, 1234, 1234); err != nil {
			t.Fatal(err)
		}
		if _, ok := store.Read(ctx); ok {
			t.Fatal("the file of another user")
		}
	}
	store.Clear(ctx)
	store.Clear(ctx)
	if _, ok := store.Read(ctx); ok || store.Close() != nil {
		t.Fatal("cleared")
	}

	// A deletion that fails is done again before the next read, also by another store.
	if err := os.MkdirAll(filepath.Join(store.file, "inside"), 0o700); err != nil {
		t.Fatal(err)
	}
	store.Clear(ctx)
	other := newDiskCopy(directory, id, systemClock{})
	if _, ok := other.Read(ctx); ok || pendingDeletions.of(store.file) == nil {
		t.Fatal("not pending")
	}
	// A write that fails leaves no temporary file.
	if err := other.Write(ctx, Snapshot{Flags: "f"}); err == nil {
		t.Fatal("the name is a directory")
	}
	if entries, _ := os.ReadDir(directory); len(entries) != 1 {
		t.Fatal(entries)
	}
	if err := os.Remove(filepath.Join(store.file, "inside")); err != nil {
		t.Fatal(err)
	}
	if _, ok := other.Read(ctx); ok || pendingDeletions.of(store.file) != nil {
		t.Fatal("still pending")
	}
	// A write replaces a copy that was to be deleted.
	pendingDeletions.want(store.file)
	if err := other.Write(ctx, Snapshot{Flags: "g"}); err != nil || pendingDeletions.of(store.file) != nil {
		t.Fatal(err)
	}

	blocked := filepath.Join(directory, "a-file")
	if err := os.WriteFile(blocked, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := newDiskCopy(blocked, id, systemClock{}).Write(ctx, Snapshot{Flags: "f"}); err == nil {
		t.Fatal("no directory")
	}
	if err := newDiskCopy(directory, id, systemClock{}).Write(ctx, Snapshot{Context: map[string]any{"f": func() {}}}); err == nil {
		t.Fatal("cannot be written")
	}
}

func TestRedisCopy(t *testing.T) {
	ctx := context.Background()
	redis := &fakeRedis{}
	id := strings.Repeat("cd", 32)
	log, text := logger()
	store := newRedisCopy(RedisOptions{Client: redis, Prefix: "p:", Timeout: 30 * time.Millisecond}, id, "key", time.Minute, &fakeClock{now: savedAt}, log)
	if _, ok := store.Read(ctx); ok {
		t.Fatal("empty")
	}
	if err := store.Write(ctx, Snapshot{Flags: "f"}); err != nil || redis.ttl != time.Minute {
		t.Fatal(err, redis.ttl)
	}
	// Somebody who can write to Redis and does not have the key cannot change the flags.
	name := "p:" + id
	written := redis.values[name]
	for _, value := range []string{
		"nonsense", `{"version":2}`, strings.Replace(written, `\"f\"`, `\"g\"`, 1),
		`{"version":1,"body":"nonsense","mac":"` + store.sign("nonsense") + `"}`,
		`{"version":1,"body":"{}","mac":"` + store.sign("{}") + `"}`,
	} {
		redis.values[name] = value
		if _, ok := store.Read(ctx); ok {
			t.Error(value)
		}
	}
	if !strings.Contains(text.String(), "not written with this key") {
		t.Fatal(text)
	}
	if err := store.Write(ctx, Snapshot{Context: map[string]any{"f": func() {}}}); err == nil {
		t.Fatal("cannot be written")
	}
	redis.setErr, redis.getErr = errors.New("set"), errors.New("get")
	if err := store.Write(ctx, Snapshot{Flags: "f"}); err == nil {
		t.Fatal("set")
	}
	if _, ok := store.Read(ctx); ok {
		t.Fatal("get")
	}
	redis.setErr, redis.getErr = nil, nil

	redis.values[name] = written
	redis.delErr = errors.New("del")
	store.Clear(ctx)
	// The note is shared by stores of the same client, and the copy is not used until it is gone.
	other := newRedisCopy(RedisOptions{Client: redis, Prefix: "p:"}, id, "key", 0, systemClock{}, log)
	if _, ok := other.Read(ctx); ok {
		t.Fatal("used although it has to be deleted")
	}
	redis.delErr = nil
	if _, ok := other.Read(ctx); ok || len(redis.values) != 0 {
		t.Fatal("not deleted")
	}
	store.Clear(ctx)
	// A command that does not answer is given up.
	redis.hang = make(chan struct{})
	defer close(redis.hang)
	if _, ok := store.Read(ctx); ok || !strings.Contains(text.String(), "did not answer") {
		t.Fatal("hang")
	}
	if store.Close() != nil || redis.closed != 0 {
		t.Fatal("the client of the application is not closed")
	}
}

func TestRedisCopyConnects(t *testing.T) {
	ctx := context.Background()
	redis := &fakeRedis{}
	attempts := 0
	store := newRedisCopy(RedisOptions{Server: t.Name(), Connect: func() (RedisClient, error) {
		if attempts++; attempts == 1 {
			return nil, errors.New("no")
		}
		return closingRedis{redis}, nil
	}}, strings.Repeat("ef", 32), "key", 0, systemClock{}, slogDiscard())
	if err := store.Write(ctx, Snapshot{Flags: "f"}); err == nil {
		t.Fatal("no connection")
	}
	if err := store.Write(ctx, Snapshot{Flags: "f"}); err != nil || redis.ttl != 0 {
		t.Fatal(err)
	}
	if store.Close() != nil || store.Close() != nil || redis.closed != 1 {
		t.Fatal(redis.closed)
	}
	plain := newRedisCopy(RedisOptions{Connect: func() (RedisClient, error) { return redis, nil }}, strings.Repeat("ef", 32), "key", 0, systemClock{}, slogDiscard())
	if _, ok := plain.Read(ctx); !ok || plain.Close() != nil {
		t.Fatal("read")
	}
}

func TestProviderOpensItsStore(t *testing.T) {
	redis := &fakeRedis{}
	directory := t.TempDir()
	for name, copies := range map[string]*CopyOptions{"directory": {Directory: directory}, "redis": {Redis: &RedisOptions{Client: redis}}} {
		t.Run(name, func(t *testing.T) {
			source := newSource()
			source.first = &Snapshot{Flags: simpleFlags}
			options := Options{Source: source, Copy: copies, Domain: "shop"}
			p := build(t, options)
			if err := p.Init(of.EvaluationContext{}); err != nil {
				t.Fatal(err)
			}
			p.Shutdown()
			// The edge is gone, and the next provider starts from what was written.
			gone := newSource()
			gone.fail = &Failure{Message: "no route"}
			options.Source = gone
			next := build(t, options)
			if err := next.Init(of.EvaluationContext{}); err != nil {
				t.Fatal(err)
			}
			if !next.BooleanEvaluation(context.Background(), "on", false, nil).Value {
				t.Fatal("no flags")
			}
		})
	}
	id := copyID("127.0.0.1:1", "", "server-key", "shop")
	if _, err := os.Stat(filepath.Join(directory, id[:24]+".json")); err != nil {
		t.Fatal(err)
	}

}
