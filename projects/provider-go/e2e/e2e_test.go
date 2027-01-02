package e2e_test

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/cookiejar"
	"net/http/httptest"
	"net/http/httputil"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/isolated"

	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
)

type session struct {
	t      *testing.T
	client *http.Client
	api    string
}

func (s session) call(method, path string, body any) map[string]any {
	s.t.Helper()
	var reader io.Reader
	if body != nil {
		text, err := json.Marshal(body)
		if err != nil {
			s.t.Fatal(err)
		}
		reader = bytes.NewReader(text)
	}
	request, err := http.NewRequest(method, s.api+"/api/v1"+path, reader)
	if err != nil {
		s.t.Fatal(err)
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("X-Biatec-Client", "e2e")
	response, err := s.client.Do(request)
	if err != nil {
		s.t.Fatal(err)
	}
	defer response.Body.Close()
	text, _ := io.ReadAll(response.Body)
	if response.StatusCode >= 300 {
		s.t.Fatalf("%s %s: %d %s", method, path, response.StatusCode, text)
	}
	result := map[string]any{}
	_ = json.Unmarshal(text, &result)
	return result
}

func until(t *testing.T, what string, check func() bool) {
	t.Helper()
	for end := time.Now().Add(30 * time.Second); time.Now().Before(end); time.Sleep(50 * time.Millisecond) {
		if check() {
			return
		}
	}
	t.Fatal("no " + what)
}

type object = map[string]any

func TestAgainstTheEdge(t *testing.T) {
	api, syncAddress, edge := os.Getenv("BIATEC_E2E_API"), os.Getenv("BIATEC_E2E_SYNC"), os.Getenv("BIATEC_E2E_HTTP")
	if api == "" {
		t.Skip("BIATEC_E2E_API is not set: run bash e2e/run.sh")
	}
	jar, err := cookiejar.New(nil)
	if err != nil {
		t.Fatal(err)
	}
	admin := session{t, &http.Client{Jar: jar, Timeout: 10 * time.Second}, api}
	admin.call("POST", "/auth/login", object{"username": "admin", "password": os.Getenv("BIATEC_E2E_PASSWORD"), "method": "local"})
	project := fmt.Sprintf("go-%d", time.Now().Unix())
	admin.call("POST", "/projects", object{"key": project, "name": project})
	admin.call("POST", "/projects/"+project+"/flags", object{"key": "plan", "type": "boolean"})
	admin.call("POST", "/projects/"+project+"/flags", object{"key": "ab", "type": "string", "variants": object{"a": "A", "b": "B"}})
	key := admin.call("POST", "/projects/"+project+"/sdk-keys", object{"environment": "development", "kind": "server", "name": "e2e"})["key"].(string)
	configure := func(flag string, config object) {
		path := "/projects/" + project + "/flags/" + flag
		version := admin.call("GET", path, nil)["environments"].(object)["development"].(object)["version"]
		admin.call("PUT", fmt.Sprintf("%s/environments/development?version=%v", path, version), config)
	}
	pro := object{"attribute": "plan", "operator": "one_of", "values": []string{"pro"}}
	configure("plan", object{"enabled": true, "fallthrough": object{"variant": "off"},
		"rules": []object{{"conditions": []object{pro}, "serve": object{"variant": "on"}}}})
	configure("ab", object{"enabled": true, "fallthrough": object{"split": []object{{"variant": "a", "weight": 50000}, {"variant": "b", "weight": 50000}}}})

	// What the edge answers to the events of the provider.
	target, err := url.Parse(edge)
	if err != nil {
		t.Fatal(err)
	}
	var mu sync.Mutex
	var statuses []int
	proxy := httputil.NewSingleHostReverseProxy(target)
	proxy.ModifyResponse = func(r *http.Response) error {
		mu.Lock()
		defer mu.Unlock()
		statuses = append(statuses, r.StatusCode)
		return nil
	}
	recorder := httptest.NewServer(proxy)
	defer recorder.Close()

	directory := t.TempDir()
	provider := func(options biatec.Options) (*of.Client, *of.EvaluationAPI, error) {
		p, err := biatec.New(options)
		if err != nil {
			t.Fatal(err)
		}
		a := isolated.NewAPI()
		t.Cleanup(func() { _ = a.Shutdown(context.Background()) })
		err = a.SetProviderAndWait(context.Background(), p)
		return a.NewClient(), a, err
	}
	// The edge learns of the project a moment after it was made.
	options := biatec.Options{Address: syncAddress, Key: key, Project: project, URL: recorder.URL, Copy: &biatec.CopyOptions{Directory: directory}}
	var client *of.Client
	var first *of.EvaluationAPI
	until(t, "start", func() bool {
		var err error
		client, first, err = provider(options)
		return err == nil
	})
	ctx := context.Background()
	user := func(id, plan string) of.EvaluationContext {
		return of.NewEvaluationContext(id, map[string]any{"plan": plan})
	}
	until(t, "the rules", func() bool { return client.Boolean(ctx, "plan", false, user("u1", "pro")) })
	if client.Boolean(ctx, "plan", true, user("u1", "free")) {
		t.Fatal("free")
	}
	// The same variant and reason as the edge, which evaluates over OFREP.
	until(t, "the split", func() bool {
		d, _ := client.StringValueDetails(ctx, "ab", "", user("u1", "free"))
		return d.Reason == of.SplitReason
	})
	for i := range 20 {
		id := fmt.Sprintf("u%d", i)
		d, err := client.StringValueDetails(ctx, "ab", "", user(id, "free"))
		if err != nil {
			t.Fatal(err)
		}
		request, _ := http.NewRequest("POST", edge+"/ofrep/v1/evaluate/flags/ab", strings.NewReader(`{"context":{"targetingKey":"`+id+`","plan":"free"}}`))
		request.Header.Set("Authorization", "Bearer "+key)
		request.Header.Set("Content-Type", "application/json")
		response, err := http.DefaultClient.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		var remote struct{ Value, Variant, Reason string }
		_ = json.NewDecoder(response.Body).Decode(&remote)
		_ = response.Body.Close()
		if remote.Variant != d.Variant || remote.Reason != string(d.Reason) {
			t.Fatalf("%s: the edge says %+v, the provider %s %s", id, remote, d.Variant, d.Reason)
		}
	}

	// A change arrives with an event.
	changed := make(chan []string, 10)
	callback := func(d of.EventDetails) { changed <- d.FlagChanges }
	client.AddHandler(of.ProviderConfigChange, &callback)
	configure("plan", object{"enabled": true, "fallthrough": object{"variant": "on"}, "rules": []object{}})
	select {
	case flags := <-changed:
		if !strings.Contains(strings.Join(flags, " "), "plan") {
			t.Fatal(flags)
		}
	case <-time.After(30 * time.Second):
		t.Fatal("no change")
	}

	client.Track(ctx, "purchase", user("u1", "pro"), of.NewTrackingEventDetails(9.5).Add("currency", "EUR"))
	if err := first.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
	mu.Lock()
	if len(statuses) == 0 || statuses[len(statuses)-1] != http.StatusAccepted {
		t.Fatal("the edge did not accept the events", statuses)
	}
	mu.Unlock()

	// The edge cannot be reached: the copy.
	// Only the copies: a write that is going on has a temporary file next to them.
	entries, _ := filepath.Glob(filepath.Join(directory, "*.json"))
	if len(entries) != 1 {
		t.Fatal(entries)
	}
	// The same address as far as the copy goes, with nothing that answers there.
	options.URL = ""
	options.Source = gone{}
	client, _, err = provider(options)
	if err != nil || !client.Boolean(ctx, "plan", false, user("u1", "free")) {
		t.Fatal("no start from the copy", err)
	}

	// A key that the edge does not know.
	_, _, err = provider(biatec.Options{Address: syncAddress, Key: "not-a-key", Project: project})
	if err == nil || !strings.Contains(err.Error(), "refuses") {
		t.Fatal(err)
	}
}

type gone struct{}

func (gone) Watch(ctx context.Context, listener biatec.SourceListener) {
	listener.Failure(biatec.Failure{Message: "no route"})
	<-ctx.Done()
}
