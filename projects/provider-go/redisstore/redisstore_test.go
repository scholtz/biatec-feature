package redisstore_test

// Tests against a real Redis server: BIATEC_TEST_REDIS_URL, such as redis://localhost:6379.
// Without it they are skipped.

import (
	"context"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/redis/go-redis/v9"

	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
	"github.com/scholtz/biatec-feature/projects/provider-go/redisstore"
)

const flags = `{"flags":{"on":{"state":"ENABLED","variants":{"yes":true},"defaultVariant":"yes"}}}`

type source struct{ reachable bool }

func (s source) Watch(ctx context.Context, listener biatec.SourceListener) {
	if s.reachable {
		listener.Snapshot(biatec.Snapshot{Flags: flags})
	} else {
		listener.Failure(biatec.Failure{Message: "no route"})
	}
	<-ctx.Done()
}

func server(t *testing.T) string {
	url := os.Getenv("BIATEC_TEST_REDIS_URL")
	if url == "" {
		if os.Getenv("CI") != "" {
			t.Fatal("BIATEC_TEST_REDIS_URL is not set")
		}
		t.Skip("BIATEC_TEST_REDIS_URL is not set")
	}
	return url
}

// roundTrip writes the copy with one provider and starts another one from it.
func roundTrip(t *testing.T, options *biatec.RedisOptions) {
	t.Helper()
	make := func(reachable bool) *biatec.Provider {
		p, err := biatec.New(biatec.Options{
			Address: "127.0.0.1:1", Key: "server-key", Source: source{reachable},
			Copy: &biatec.CopyOptions{Redis: options, MaxAge: time.Minute},
		})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(p.Shutdown)
		return p
	}
	first := make(true)
	if err := first.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	// Shutdown waits for the write.
	first.Shutdown()
	second := make(false)
	if err := second.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	if !second.BooleanEvaluation(context.Background(), "on", false, nil).Value {
		t.Fatal("no flags from the copy")
	}
}

func TestURL(t *testing.T) {
	url := server(t)
	options, err := redisstore.URL(url, 0)
	if err != nil {
		t.Fatal(err)
	}
	options.Prefix = "test:" + t.Name() + ":"
	roundTrip(t, options)
}

func TestClient(t *testing.T) {
	parsed, err := redis.ParseURL(server(t))
	if err != nil {
		t.Fatal(err)
	}
	client := redis.NewClient(parsed)
	defer client.Close()
	prefix := "test:" + t.Name() + ":"
	roundTrip(t, &biatec.RedisOptions{Client: redisstore.New(client), Prefix: prefix})
	ctx := context.Background()
	keys, err := client.Keys(ctx, prefix+"*").Result()
	if err != nil || len(keys) != 1 {
		t.Fatal(keys, err)
	}
	if ttl := client.PTTL(ctx, keys[0]).Val(); ttl <= 0 || ttl > time.Minute {
		t.Fatal("expires after MaxAge", ttl)
	}
	// What the server holds is the envelope of the contract, and a changed one is not used.
	raw := client.Get(ctx, keys[0]).Val()
	var envelope struct {
		Version   int
		Body, MAC string
	}
	if err := json.Unmarshal([]byte(raw), &envelope); err != nil || envelope.Version != 1 || envelope.Body == "" || envelope.MAC == "" {
		t.Fatal(raw, err)
	}
	client.Set(ctx, keys[0], strings.Replace(raw, "yes", "YES", 1), time.Minute)
	tampered, err := biatec.New(biatec.Options{
		Address: "127.0.0.1:1", Key: "server-key", Source: source{}, ConnectTimeout: 500 * time.Millisecond,
		Copy: &biatec.CopyOptions{Redis: &biatec.RedisOptions{Client: redisstore.New(client), Prefix: prefix}},
	})
	if err != nil {
		t.Fatal(err)
	}
	defer tampered.Shutdown()
	if err := tampered.Init(of.EvaluationContext{}); err == nil {
		t.Fatal("started from a copy that was changed")
	}
	// The client of the application stays open.
	store := redisstore.New(client)
	if err := store.Del(ctx, keys[0]); err != nil {
		t.Fatal(err)
	}
	if _, found, err := store.Get(ctx, keys[0]); found || err != nil {
		t.Fatal(found, err)
	}
	if err := store.Set(ctx, keys[0], "v", 0); err != nil {
		t.Fatal(err)
	}
	if value, found, err := store.Get(ctx, keys[0]); value != "v" || !found || err != nil {
		t.Fatal(value, err)
	}
	_ = store.Del(ctx, keys[0])
}

func TestAServerThatIsNotThere(t *testing.T) {
	if _, err := redisstore.URL("http://nonsense", time.Second); err == nil {
		t.Fatal("no address of Redis")
	}
	options, err := redisstore.URL("redis://127.0.0.1:1", 100*time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	p, err := biatec.New(biatec.Options{Address: "127.0.0.1:1", Key: "k", Source: source{true}, Copy: &biatec.CopyOptions{Redis: options}})
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal("no failure of Redis stops the provider", err)
	}
	started := time.Now()
	p.Shutdown()
	if time.Since(started) > 3*time.Second {
		t.Fatal("slow")
	}
	client, err := options.Connect()
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := client.Get(context.Background(), "k"); err == nil || strings.Contains(err.Error(), "nil") {
		t.Fatal(err)
	}
}
