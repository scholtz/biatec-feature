package conformance_test

// What the Gherkin suites do not reach, checked against the SDK in use. A test named Gap asserts
// what is missing: when an update of the SDK closes the gap, the test fails, and the README has
// to change with it.

import (
	"context"
	"sync"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"github.com/open-feature/go-sdk/openfeature/isolated"
	"github.com/open-feature/go-sdk/openfeature/multi"

	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
)

const oneFlag = `{"flags":{"on":{"state":"ENABLED","variants":{"yes":true},"defaultVariant":"yes"}}}`

func provider(t *testing.T, options biatec.Options) *biatec.Provider {
	t.Helper()
	options.Address, options.Key = start(t, oneFlag).Address, "server-key"
	p, err := biatec.New(options)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(p.Shutdown)
	return p
}

// Specification 1.1.8.1: a domain-scoped provider is bound to one domain only. The SDK has no
// way for a provider to say that it is one.
func TestGapDomainScopedProvidersAreNotRefused(t *testing.T) {
	api := isolated.NewAPI()
	defer func() { _ = api.Shutdown(context.Background()) }()
	p := provider(t, biatec.Options{Domain: "one"})
	for _, domain := range []string{"one", "two"} {
		if err := api.SetProviderAndWait(context.Background(), p, of.WithDomain(domain)); err != nil {
			t.Fatal("the gap is closed:", err)
		}
	}
}

// Requirements 2.8.1 to 2.8.3: the provider emits its events itself, and the SDK, which has no
// marker for that, emits those of the start as well.
func TestGapHandlersRunTwiceForTheStart(t *testing.T) {
	api := isolated.NewAPI()
	defer func() { _ = api.Shutdown(context.Background()) }()
	var mu sync.Mutex
	count := 0
	callback := func(of.EventDetails) { mu.Lock(); count++; mu.Unlock() }
	api.AddHandler(of.ProviderReady, &callback)
	if err := api.SetProviderAndWait(context.Background(), provider(t, biatec.Options{})); err != nil {
		t.Fatal(err)
	}
	if err := until(5*time.Second, func() bool { mu.Lock(); defer mu.Unlock(); return count == 2 }); err != nil {
		t.Fatal(count, err)
	}
}

// Requirements 1.6.2 and 1.7.6: after a shutdown a client made before still says READY, and an
// isolated instance keeps its context. Evaluations then answer PROVIDER_NOT_READY all the same.
func TestGapShutdownKeepsStateOfClients(t *testing.T) {
	api := isolated.NewAPI()
	if err := api.SetProviderAndWait(context.Background(), provider(t, biatec.Options{})); err != nil {
		t.Fatal(err)
	}
	client := api.NewClient()
	if err := api.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
	if client.State() != of.ReadyState {
		t.Fatal("the gap is closed:", client.State())
	}
	d, err := client.BooleanValueDetails(context.Background(), "on", false, of.EvaluationContext{})
	if err == nil || d.ErrorCode != of.ProviderNotReadyCode || d.Value {
		t.Fatal(d, err)
	}
}

func inside(t *testing.T, one of.FeatureProvider) (*of.Client, error) {
	t.Helper()
	many, err := multi.NewProvider(multi.StrategyFirstMatch, multi.WithProvider("biatec", one))
	if err != nil {
		t.Fatal(err)
	}
	api := isolated.NewAPI()
	t.Cleanup(func() { _ = api.Shutdown(context.Background()) })
	if err := api.SetProviderAndWait(context.Background(), many); err != nil {
		t.Fatal(err)
	}
	client := api.NewClient()
	_, err = client.BooleanValue(context.Background(), "on", false, of.EvaluationContext{})
	return client, err
}

// The multi-provider of SDK 1.21.0 does not initialize a provider that has hooks.
func TestGapTheMultiProviderDoesNotInitializeAProviderWithHooks(t *testing.T) {
	if _, err := inside(t, provider(t, biatec.Options{})); err == nil {
		t.Fatal("the gap is closed: ForMultiProvider is not needed any more")
	}
}

func TestInsideTheMultiProvider(t *testing.T) {
	p := provider(t, biatec.Options{})
	client, err := inside(t, biatec.ForMultiProvider(p))
	if err != nil {
		t.Fatal(err)
	}
	d, err := client.BooleanValueDetails(context.Background(), "on", false, of.EvaluationContext{})
	if err != nil || !d.Value || d.Variant != "yes" {
		t.Fatal(d, err)
	}
	client.Track(context.Background(), "bought", of.NewEvaluationContext("u", nil), of.TrackingEventDetails{})
}
