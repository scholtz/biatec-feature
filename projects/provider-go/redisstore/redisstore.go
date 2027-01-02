// Package redisstore keeps the copy of the flags with go-redis. Only applications that import it
// compile go-redis.
package redisstore

import (
	"context"
	"errors"
	"time"

	"github.com/redis/go-redis/v9"
	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
)

// Client runs the commands of the copy on a client of go-redis.
type Client struct{ redis redis.UniversalClient }

// New uses a client that the application made. Closing it stays with the application.
func New(client redis.UniversalClient) Client { return Client{client} }

// Get reads a key.
func (c Client) Get(ctx context.Context, key string) (string, bool, error) {
	value, err := c.redis.Get(ctx, key).Result()
	if errors.Is(err, redis.Nil) {
		return "", false, nil
	}
	return value, err == nil, err
}

// Set writes a key; ttl 0 is for ever.
func (c Client) Set(ctx context.Context, key, value string, ttl time.Duration) error {
	return c.redis.Set(ctx, key, value, ttl).Err()
}

// Del deletes a key.
func (c Client) Del(ctx context.Context, key string) error { return c.redis.Del(ctx, key).Err() }

// owned is a client that the provider closes.
type owned struct{ Client }

func (o owned) Close() error { return o.redis.Close() }

// URL connects to a redis:// or rediss:// address when the provider first needs it, and closes
// the connection on shutdown. Every connect and command is limited by timeout (1 second when 0),
// and no command is repeated.
func URL(url string, timeout time.Duration) (*biatec.RedisOptions, error) {
	if timeout <= 0 {
		timeout = time.Second
	}
	options, err := redis.ParseURL(url)
	if err != nil {
		return nil, err
	}
	options.DialTimeout, options.ReadTimeout, options.WriteTimeout = timeout, timeout, timeout
	options.ContextTimeoutEnabled = true
	options.MaxRetries = -1
	options.DialerRetries = 1
	return &biatec.RedisOptions{
		Connect: func() (biatec.RedisClient, error) {
			copied := *options
			return owned{Client{redis.NewClient(&copied)}}, nil
		},
		Server:  url,
		Timeout: timeout,
	}, nil
}
