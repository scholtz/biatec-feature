// Package api calls the management API of Biatec Feature.
package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"net/url"
	"strings"
	"time"
)

// Client is what the resources need. Tests can bring their own.
type Client interface {
	// Call sends body as JSON unless it is nil, and reads the answer into answer unless that is nil.
	Call(ctx context.Context, method, path string, body, answer any) error
}

// Error is an answer that refuses a request.
type Error struct {
	Status  int
	Code    string `json:"code"`
	Message string `json:"message"`
	// Outdated: somebody else has changed the same thing.
	Outdated bool `json:"outdated"`
}

func (e *Error) Error() string {
	return fmt.Sprintf("%s (%d)", e.Message, e.Status)
}

func as(err error) *Error {
	var refused *Error
	if errors.As(err, &refused) {
		return refused
	}
	return &Error{}
}

// IsNotFound tells a missing thing from every other problem.
func IsNotFound(err error) bool { return as(err).Status == http.StatusNotFound }

// IsOutdated tells that the version of the request is not the current one.
func IsOutdated(err error) bool { return as(err).Outdated }

// NeedsApproval tells that a protected environment would change.
func NeedsApproval(err error) bool { return as(err).Code == "approval_required" }

func onThisComputer(host string) bool {
	if strings.EqualFold(strings.TrimSuffix(host, "."), "localhost") {
		return true
	}
	address, err := netip.ParseAddr(host)
	return err == nil && address.IsLoopback()
}

// Path joins the parts of an address and escapes each of them.
func Path(parts ...string) string {
	var path strings.Builder
	for _, part := range parts {
		path.WriteString("/" + url.PathEscape(part))
	}
	return path.String()
}

const (
	maxAnswer = 64 << 20
	attempts  = 4
)

type client struct {
	base  string
	token string
	agent string
	http  *http.Client
	// Wait before the second attempt. It doubles each time.
	pause time.Duration
}

// New returns a client for the installation at address, such as https://feature.example.com.
//
// The token is sent with every request, so the address has to start with https://. Plain http:// is
// accepted for this computer, and for others only with plainHTTP, for a network that you trust.
func New(address, token, agent string, plainHTTP bool) (Client, error) {
	parsed, err := url.Parse(address)
	if err != nil || parsed.Host == "" || (parsed.Scheme != "https" && parsed.Scheme != "http") {
		return nil, errors.New("the address has to start with https://")
	}
	if parsed.Scheme == "http" && !plainHTTP && !onThisComputer(parsed.Hostname()) {
		return nil, errors.New("the address has to start with https://, because the token is sent with every request. " +
			"Plain http:// is only accepted for this computer, or with allow_http for a network that you trust")
	}
	if parsed.User != nil || parsed.RawQuery != "" || parsed.Fragment != "" {
		return nil, errors.New("the address must not contain a user, a query or a fragment")
	}
	// A redirect could lead the token to another place, or from HTTPS to HTTP.
	refuse := func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	return &client{
		base:  strings.TrimRight(address, "/") + "/api/v1",
		token: token,
		agent: agent,
		http:  &http.Client{Timeout: time.Minute, CheckRedirect: refuse},
		pause: 500 * time.Millisecond,
	}, nil
}

func (c *client) Call(ctx context.Context, method, path string, body, answer any) error {
	var content []byte
	if body != nil {
		var err error
		if content, err = json.Marshal(body); err != nil {
			return err
		}
	}
	pause := c.pause
	for attempt := 1; ; attempt++ {
		again, err := c.once(ctx, method, path, content, answer)
		// Only reading can be repeated: after a lost answer, nobody knows whether a change was made.
		if err == nil || !again || method != http.MethodGet || attempt == attempts {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(pause):
			pause *= 2
		}
	}
}

// once also tells whether the problem may be gone at the next attempt.
func (c *client) once(ctx context.Context, method, path string, content []byte, answer any) (bool, error) {
	request, err := http.NewRequestWithContext(ctx, method, c.base+path, bytes.NewReader(content))
	if err != nil {
		return false, err
	}
	request.Header.Set("Authorization", "Bearer "+c.token)
	request.Header.Set("Accept-Language", "en")
	request.Header.Set("User-Agent", c.agent)
	if content != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := c.http.Do(request)
	if err != nil {
		return true, err
	}
	defer response.Body.Close()
	received, err := io.ReadAll(io.LimitReader(response.Body, maxAnswer+1))
	if err != nil {
		return true, err
	}
	if len(received) > maxAnswer {
		return false, fmt.Errorf("%s %s has an answer larger than %d MiB", method, path, maxAnswer>>20)
	}
	if response.StatusCode/100 != 2 {
		return response.StatusCode >= 502 && response.StatusCode <= 504, refusal(response, received)
	}
	if answer == nil {
		return false, nil
	}
	if err := json.Unmarshal(received, answer); err != nil {
		return false, fmt.Errorf("%s %s has an answer that is not from this API: %w", method, path, err)
	}
	return false, nil
}

func refusal(response *http.Response, received []byte) error {
	var body struct {
		Error Error `json:"error"`
	}
	// A proxy answers in its own format. What it says does not help, its status does.
	if json.Unmarshal(received, &body) != nil || body.Error.Message == "" {
		// A 404 without our format is a wrong address, not a missing flag.
		status := response.StatusCode
		if target := response.Header.Get("Location"); status/100 == 3 && target != "" {
			return fmt.Errorf("the address leads to another one, %s. Use that one", target)
		}
		return fmt.Errorf("%s answers with status %d, and not in the format of this API", response.Request.URL.Host, status)
	}
	body.Error.Status = response.StatusCode
	return &body.Error
}
