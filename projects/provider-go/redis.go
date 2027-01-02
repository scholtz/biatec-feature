package biatec

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"sync"
	"time"
)

// RedisClient is the three commands that the copy needs. The package redisstore has one for
// go-redis.
type RedisClient interface {
	// Get returns false when there is no such key.
	Get(ctx context.Context, key string) (string, bool, error)
	// Set stores the value; ttl 0 is for ever.
	Set(ctx context.Context, key, value string, ttl time.Duration) error
	Del(ctx context.Context, key string) error
}

// RedisOptions keeps the copy in Redis, for containers without a disk that outlives them.
type RedisOptions struct {
	// Client that the application made. The provider does not close it.
	Client RedisClient
	// Or Connect, which the provider calls when it first needs Redis. What it returns is closed on
	// shutdown, if it is an io.Closer.
	Connect func() (RedisClient, error)
	// Prefix of the names of the keys. Default "biatec:feature:copy:".
	Prefix string
	// Timeout of one command. Default 1 second.
	Timeout time.Duration
}

const (
	defaultRedisTimeout = time.Second
	defaultRedisPrefix  = "biatec:feature:copy:"
)

// redisCopy keeps the flags in Redis, signed with the SDK key, which is not in Redis: somebody
// who can only write to Redis cannot change the flags. No failure of Redis reaches the
// application.
type redisCopy struct {
	options RedisOptions
	id, key string
	secret  []byte
	maxAge  time.Duration
	clock   Clock
	logger  *slog.Logger

	mu    sync.Mutex
	owned RedisClient
	// Closed by the shutdown: a read that is still under way does not connect again.
	closed bool
}

func newRedisCopy(options RedisOptions, id, secret string, maxAge time.Duration, clock Clock, logger *slog.Logger) *redisCopy {
	if options.Prefix == "" {
		options.Prefix = defaultRedisPrefix
	}
	if options.Timeout <= 0 {
		options.Timeout = defaultRedisTimeout
	}
	r := &redisCopy{options: options, id: id, key: options.Prefix + id, secret: []byte(trimKey(secret)), maxAge: maxAge, clock: clock, logger: logger}
	return r
}

func (r *redisCopy) client() (RedisClient, error) {
	if r.options.Client != nil {
		return r.options.Client, nil
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.closed {
		return nil, errors.New("the copy was closed")
	}
	if r.owned == nil {
		client, err := r.options.Connect()
		if err != nil {
			return nil, err
		}
		r.owned = client
	}
	return r.owned, nil
}

// command runs one command with its time limit, also when the client does not look at ctx.
func (r *redisCopy) command(ctx context.Context, run func(context.Context, RedisClient) error) error {
	client, err := r.client()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, r.options.Timeout)
	defer cancel()
	result := make(chan error, 1)
	go func() { result <- run(ctx, client) }()
	select {
	case err := <-result:
		return err
	case <-ctx.Done():
		return errors.New("Redis did not answer in time")
	}
}

func (r *redisCopy) del(ctx context.Context) error {
	return r.command(ctx, func(ctx context.Context, client RedisClient) error { return client.Del(ctx, r.key) })
}

func (r *redisCopy) sign(body string) string {
	mac := hmac.New(sha256.New, r.secret)
	mac.Write([]byte(body))
	return base64.StdEncoding.EncodeToString(mac.Sum(nil))
}

type envelope struct {
	Version int     `json:"version"`
	Body    *string `json:"body"`
	MAC     *string `json:"mac"`
}

func (r *redisCopy) Read(ctx context.Context) (Saved, bool) {
	warn := func(err error) {
		r.logger.Warn("Biatec Feature: the copy of the flags cannot be read from Redis", "error", err)
	}
	if wanted := pendingDeletions.of(r.key); wanted != nil {
		if err := r.del(ctx); err != nil {
			warn(err)
		} else {
			pendingDeletions.done(r.key, wanted)
		}
		return Saved{}, false
	}
	type reply struct {
		text  string
		found bool
	}
	replies := make(chan reply, 1)
	if err := r.command(ctx, func(ctx context.Context, client RedisClient) error {
		text, found, err := client.Get(ctx, r.key)
		replies <- reply{text, found}
		return err
	}); err != nil {
		warn(err)
		return Saved{}, false
	}
	got := <-replies
	var outer envelope
	if !got.found || json.Unmarshal([]byte(got.text), &outer) != nil || outer.Version != 1 || outer.Body == nil || outer.MAC == nil {
		return Saved{}, false
	}
	if !hmac.Equal([]byte(r.sign(*outer.Body)), []byte(*outer.MAC)) {
		r.logger.Warn("Biatec Feature: the copy of the flags in Redis was not written with this key")
		return Saved{}, false
	}
	var inner content
	if json.Unmarshal([]byte(*outer.Body), &inner) != nil {
		return Saved{}, false
	}
	return inner.saved(r.id)
}

func (r *redisCopy) Write(ctx context.Context, snapshot Snapshot) error {
	body, err := appendContent([]byte{'{'}, r.id, snapshot, r.clock.Now())
	if err != nil {
		return err
	}
	text := string(append(body, '}'))
	value := appendString([]byte(`{"version":1,"body":`), text)
	value = appendString(append(value, `,"mac":`...), r.sign(text))
	value = append(value, '}')
	replaced := pendingDeletions.of(r.key)
	ttl := max(r.maxAge, 0)
	if err := r.command(ctx, func(ctx context.Context, client RedisClient) error {
		pendingDeletions.begin(r.key)
		err := client.Set(ctx, r.key, string(value), ttl)
		pendingDeletions.end(r.key)
		// A deletion that was asked for meanwhile, maybe because this write was given up and
		// the copy deleted before it arrived, is done again.
		if wanted := pendingDeletions.of(r.key); wanted != nil && wanted != replaced {
			r.deleteAgain(client, wanted)
		}
		return err
	}); err != nil {
		return err
	}
	pendingDeletions.done(r.key, replaced)
	return nil
}

// deleteAgain deletes after a write. The client may have been closed by now: then one is made for
// this, and closed again. What fails stays noted.
func (r *redisCopy) deleteAgain(client RedisClient, wanted *int) {
	del := func(client RedisClient) error {
		ctx, cancel := context.WithTimeout(context.Background(), r.options.Timeout)
		defer cancel()
		return client.Del(ctx, r.key)
	}
	err := del(client)
	if err != nil && r.options.Client == nil {
		var fresh RedisClient
		if fresh, err = r.options.Connect(); err == nil {
			err = del(fresh)
			if closer, ok := fresh.(io.Closer); ok {
				_ = closer.Close()
			}
		}
	}
	if err != nil {
		r.logger.Warn("Biatec Feature: the copy of the flags was not deleted from Redis", "error", err)
		return
	}
	pendingDeletions.done(r.key, wanted)
}

func (r *redisCopy) Clear(ctx context.Context) {
	wanted := pendingDeletions.want(r.key)
	if err := r.del(ctx); err != nil {
		r.logger.Warn("Biatec Feature: the copy of the flags was not deleted from Redis", "error", err)
		return
	}
	pendingDeletions.done(r.key, wanted)
}

func (r *redisCopy) Close() error {
	r.mu.Lock()
	defer r.mu.Unlock()
	owned := r.owned
	r.owned, r.closed = nil, true
	if closer, ok := owned.(io.Closer); ok {
		return closer.Close()
	}
	return nil
}
