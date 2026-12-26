package api

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func serve(t *testing.T, handler http.HandlerFunc) *client {
	t.Helper()
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	created, err := New(server.URL+"/", "secret", "test", false)
	if err != nil {
		t.Fatal(err)
	}
	opened := created.(*client)
	opened.pause = time.Millisecond
	return opened
}

func TestAnswers(t *testing.T) {
	c := serve(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer secret" {
			t.Error("no token")
		}
		switch r.URL.EscapedPath() {
		case "/api/v1/projects/a%2Fb":
			_, _ = w.Write([]byte(`{"name":"A"}`))
		case "/api/v1/missing":
			w.WriteHeader(404)
			_, _ = w.Write([]byte(`{"error":{"code":"not_found","message":"Not here"}}`))
		case "/api/v1/old":
			w.WriteHeader(409)
			_, _ = w.Write([]byte(`{"error":{"code":"conflict","message":"Changed","outdated":true}}`))
		case "/api/v1/protected":
			w.WriteHeader(409)
			_, _ = w.Write([]byte(`{"error":{"code":"approval_required","message":"Ask"}}`))
		case "/api/v1/moved":
			http.Redirect(w, r, "https://other.example.com/", http.StatusFound)
		default:
			http.NotFound(w, r)
		}
	})
	ctx := context.Background()
	var project struct{ Name string }
	if err := c.Call(ctx, "GET", Path("projects", "a/b"), nil, &project); err != nil || project.Name != "A" {
		t.Fatal(err, project)
	}
	if err := c.Call(ctx, "GET", "/missing", nil, nil); !IsNotFound(err) || err.Error() != "Not here (404)" {
		t.Fatal(err)
	}
	// Otherwise a wrong address would look as if everything had been deleted.
	if err := c.Call(ctx, "GET", "/proxy", nil, nil); err == nil || IsNotFound(err) {
		t.Fatal(err)
	}
	if err := c.Call(ctx, "PUT", "/old", nil, nil); !IsOutdated(err) || NeedsApproval(err) {
		t.Fatal(err)
	}
	if err := c.Call(ctx, "PUT", "/protected", nil, nil); IsOutdated(err) || !NeedsApproval(err) {
		t.Fatal(err)
	}
	if err := c.Call(ctx, "GET", "/moved", nil, nil); err == nil || !strings.Contains(err.Error(), "other.example.com") {
		t.Fatal(err)
	}
}

func TestOnlyReadingIsRepeated(t *testing.T) {
	calls := 0
	c := serve(t, func(w http.ResponseWriter, _ *http.Request) {
		if calls++; calls < 3 {
			w.WriteHeader(503)
			return
		}
		_, _ = w.Write([]byte("{}"))
	})
	if err := c.Call(context.Background(), "POST", "/projects", struct{}{}, nil); err == nil || calls != 1 {
		t.Fatal(err, calls)
	}
	if err := c.Call(context.Background(), "GET", "/projects", nil, nil); err != nil || calls != 3 {
		t.Fatal(err, calls)
	}
}

func TestAddresses(t *testing.T) {
	for _, address := range []string{"", "feature.example.com", "ftp://x", "https://", "https://u:p@x", "https://x?a=b"} {
		if _, err := New(address, "t", "a", false); err == nil {
			t.Errorf("%q is accepted", address)
		}
	}
	// The token must not cross a network in the open, unless somebody says that it may.
	if _, err := New("http://feature.example.com", "t", "a", false); err == nil || !strings.Contains(err.Error(), "allow_http") {
		t.Error(err)
	}
	for _, address := range []string{"http://127.0.0.1:8080", "http://localhost", "http://[::1]:1", "https://feature.example.com"} {
		if _, err := New(address, "t", "a", false); err != nil {
			t.Errorf("%q: %v", address, err)
		}
	}
	if _, err := New("http://feature.example.com", "t", "a", true); err != nil {
		t.Error(err)
	}
}
