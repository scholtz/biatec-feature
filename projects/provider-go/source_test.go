package biatec

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"math/big"
	"strings"
	"testing"
	"time"

	of "github.com/open-feature/go-sdk/openfeature"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials"
	"google.golang.org/protobuf/encoding/protowire"

	"github.com/scholtz/biatec-feature/projects/provider-go/internal/fakeedge"
)

func edge(t *testing.T, flags string, options ...grpc.ServerOption) *fakeedge.Edge {
	t.Helper()
	e, err := fakeedge.Start(flags, options...)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(e.Stop)
	return e
}

func quick(address string) Options {
	return Options{Address: address, Key: "server-key\n", Backoff: 10 * time.Millisecond, MaxBackoff: 40 * time.Millisecond}
}

func TestOverTheWire(t *testing.T) {
	e := edge(t, simpleFlags)
	e.SetContext(map[string]any{"region": "eu", "n": 1, "list": []any{true, nil}})
	options := quick(e.Address)
	options.Project = "shop"
	p := build(t, options)
	if err := p.Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	expect(t, p, of.ProviderReady)
	if e.Header("authorization") != "Bearer server-key" || e.Header("flagd-selector") != "flagSetId=shop" {
		t.Fatal(e.Header("authorization"), e.Header("flagd-selector"))
	}
	if p.syncContext()["region"] != "eu" {
		t.Fatal(p.syncContext())
	}
	// The stream ends: stale, and ready again with the next one.
	e.End()
	expect(t, p, of.ProviderStale)
	expect(t, p, of.ProviderReady)
	// The edge is lost and comes back.
	e.Stop()
	expect(t, p, of.ProviderStale)
	if err := e.Restart(); err != nil {
		t.Fatal(err)
	}
	expect(t, p, of.ProviderReady)
	e.Change(otherFlags)
	expect(t, p, of.ProviderConfigChange)
	// Refused, and accepted again later.
	e.Refuse(codes.PermissionDenied)
	e.End()
	expect(t, p, of.ProviderStale)
	expect(t, p, of.ProviderError)
	e.Refuse(codes.OK)
	expect(t, p, of.ProviderReady)
}

func TestStatusesOfTheEdge(t *testing.T) {
	for code, refused := range map[codes.Code]bool{
		codes.Unauthenticated: true, codes.PermissionDenied: true, codes.NotFound: true, codes.InvalidArgument: true,
		codes.Unavailable: false, codes.ResourceExhausted: false, codes.Internal: false,
	} {
		e := edge(t, "")
		e.Refuse(code)
		options := quick(e.Address)
		options.ConnectTimeout = 300 * time.Millisecond
		p := build(t, options)
		err := p.Init(of.EvaluationContext{})
		if codeOf(err) != of.GeneralCode || strings.Contains(err.Error(), "refuses") != refused {
			t.Error(code, err)
		}
		// It keeps asking.
		until(t, func() bool { return e.Streams() > 2 })
		p.Shutdown()
	}
	p := build(t, quick(fakeedge.Dead()))
	p.options.ConnectTimeout = 200 * time.Millisecond
	if err := p.Init(of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
		t.Fatal(err)
	}
}

func TestSettingsThatCannotBeUsed(t *testing.T) {
	for name, options := range map[string]Options{
		"no port":      {Address: "localhost", Key: "k"},
		"no host":      {Address: ":8013", Key: "k"},
		"bad port":     {Address: "localhost:http", Key: "k"},
		"large port":   {Address: "localhost:70000", Key: "k"},
		"key":          {Address: "localhost:1", Key: "a\nkey"},
		"project":      {Address: "localhost:1", Key: "k", Project: "ž"},
		"certificates": {Address: "localhost:1", Key: "k", TLS: &TLSOptions{RootCertificates: []byte("no")}},
		"target":       {Address: "%zz:1", Key: "k"},
	} {
		p := build(t, options)
		if err := p.Init(of.EvaluationContext{}); codeOf(err) != of.ProviderFatalCode {
			t.Error(name, err)
		}
		c, _, err := client(t, build(t, options))
		if err == nil || c.State() != of.FatalState {
			t.Error(name, c.State())
		}
	}
}

func certificate(t *testing.T) (tls.Certificate, []byte) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "edge"}, DNSNames: []string{"edge.test"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour),
		IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign | x509.KeyUsageDigitalSignature,
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der})
}

func TestTLS(t *testing.T) {
	pair, root := certificate(t)
	e := edge(t, simpleFlags, grpc.Creds(credentials.NewServerTLSFromCert(&pair)))
	options := quick(e.Address)
	options.TLS = &TLSOptions{RootCertificates: root, ServerName: "edge.test"}
	if err := build(t, options).Init(of.EvaluationContext{}); err != nil {
		t.Fatal(err)
	}
	// The certificates of the system do not know this edge.
	options.TLS = &TLSOptions{}
	options.ConnectTimeout = 200 * time.Millisecond
	if err := build(t, options).Init(of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
		t.Fatal(err)
	}
}

func TestMessagesThatCannotBeRead(t *testing.T) {
	good := protowire.AppendString(protowire.AppendTag(nil, 1, protowire.BytesType), "flags")
	unknown := protowire.AppendVarint(protowire.AppendTag(nil, 9, protowire.VarintType), 1)
	if s, err := decodeSnapshot(append(unknown, good...)); err != nil || s.Flags != "flags" {
		t.Fatal(s, err)
	}
	for _, bad := range [][]byte{
		{0xff},
		{0x0a, 0x05},
		protowire.AppendTag(nil, 9, protowire.VarintType),
		protowire.AppendBytes(protowire.AppendTag(nil, 2, protowire.BytesType), []byte{0xff}),
	} {
		if _, err := decodeSnapshot(bad); err == nil {
			t.Error(bad)
		}
	}
	e := edge(t, "")
	e.SetRaw([]byte{0xff})
	options := quick(e.Address)
	options.ConnectTimeout = 200 * time.Millisecond
	if err := build(t, options).Init(of.EvaluationContext{}); codeOf(err) != of.GeneralCode {
		t.Fatal(err)
	}
	var raw rawCodec
	var out []byte
	in := []byte("x")
	marshalled, _ := raw.Marshal(&in)
	if err := raw.Unmarshal(marshalled, &out); err != nil || string(out) != "x" || raw.Name() != "proto" {
		t.Fatal(err)
	}
	// A context that is done: nothing is reported.
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	(&grpcSource{address: e.Address, key: "k"}).Watch(ctx, nil)
}

func TestEngineRecovers(t *testing.T) {
	e := newEngine()
	defer e.close()
	set, err := e.load([]byte(simpleFlags))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.load([]byte("nonsense")); err == nil {
		t.Fatal("loaded")
	}
	request := []byte(`{"flag":"on","now":1,"context":{}}`)
	if _, err := e.evaluate(set, request); err != nil {
		t.Fatal(err)
	}
	// As after a trap: the instances are gone, and the next call makes new ones with the last flags.
	for _, s := range e.slots {
		if s.instance != nil {
			s.instance.close()
		}
	}
	if _, err := e.evaluate(set, request); err == nil {
		t.Fatal("a closed instance")
	}
	if answer, err := e.evaluate(set, request); err != nil || !strings.Contains(string(answer), `"value":true`) {
		t.Fatal(string(answer), err)
	}
	// The instance that says what changed is brought up to date first.
	e.loader.drop()
	next, err := e.load([]byte(otherFlags))
	if err != nil || len(next.changed) == 0 {
		t.Fatal(err)
	}
	if again, err := e.load([]byte(otherFlags)); err != nil || len(again.changed) != 0 {
		t.Fatal(again, err)
	}
	// All busy: one is waited for.
	for _, s := range e.slots {
		s.mu.Lock()
	}
	done := make(chan struct{})
	go func() { e.acquire().mu.Unlock(); close(done) }()
	time.Sleep(10 * time.Millisecond)
	for _, s := range e.slots {
		s.mu.Unlock()
	}
	<-done
	e.loader.instance.close()
	if _, err := e.load([]byte(simpleFlags)); err == nil {
		t.Fatal("a closed instance")
	}
	e.close()
	if _, err := e.load([]byte(simpleFlags)); err == nil {
		t.Fatal("closed")
	}
	if _, err := e.evaluate(set, request); err == nil {
		t.Fatal("closed")
	}
}
