package provider_test

// Tests without Terraform and without a server: they speak the protocol of Terraform to the
// provider, which calls a scripted API over HTTP.

import (
	"context"
	"encoding/json"
	"io"
	"math/big"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/provider"
)

type obj = map[string]any
type list = []any

type answer struct {
	status int
	body   string
}

func ok(body string) answer { return answer{200, body} }

func refusedWith(status int, code, message string) answer {
	body, _ := json.Marshal(obj{"error": obj{"code": code, "message": message}})
	return answer{status, string(body)}
}

var (
	notFound = refusedWith(404, "not_found", "Not here")
	broken   = refusedWith(500, "internal", "The database is gone")
	outdated = answer{409, `{"error":{"code":"conflict","message":"Changed","outdated":true}}`}
	approval = refusedWith(409, "approval_required", "Needs approval")
	done     = answer{204, ""}
)

type call struct{ line, body string }

// fake answers as it was told, and remembers what it was asked.
type fake struct {
	t       *testing.T
	mutex   sync.Mutex
	answers map[string][]answer
	calls   []call
}

// on scripts the answers of "METHOD /path?query". The last one is repeated.
func (f *fake) on(line string, answers ...answer) {
	f.mutex.Lock()
	defer f.mutex.Unlock()
	f.answers[line] = answers
}

func (f *fake) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mutex.Lock()
	defer f.mutex.Unlock()
	line := r.Method + " " + strings.TrimPrefix(r.URL.RequestURI(), "/api/v1")
	body, _ := io.ReadAll(r.Body)
	f.calls = append(f.calls, call{line, string(body)})
	scripted := f.answers[line]
	if len(scripted) == 0 {
		f.t.Errorf("unexpected request: %s %s", line, body)
		scripted = []answer{broken}
	} else if len(scripted) > 1 {
		f.answers[line] = scripted[1:]
	}
	w.WriteHeader(scripted[0].status)
	_, _ = io.WriteString(w, scripted[0].body)
}

// asked checks the requests since the last time, in their order.
func (f *fake) asked(want ...string) []call {
	f.t.Helper()
	f.mutex.Lock()
	calls := f.calls
	f.calls = nil
	f.mutex.Unlock()
	var lines []string
	for _, c := range calls {
		lines = append(lines, c.line)
	}
	if !slices.Equal(lines, want) {
		f.t.Fatalf("requests:\n got %q\nwant %q", lines, want)
	}
	return calls
}

func sameJSON(t *testing.T, got, want string) {
	t.Helper()
	var a, b any
	if err := json.Unmarshal([]byte(got), &a); err != nil {
		t.Fatalf("%q: %v", got, err)
	}
	if err := json.Unmarshal([]byte(want), &b); err != nil {
		t.Fatalf("%q: %v", want, err)
	}
	if !reflect.DeepEqual(a, b) {
		t.Errorf("body:\n got %s\nwant %s", got, want)
	}
}

// me is the answer of /auth/me for a token with these grants.
func me(grants string) answer { return ok(`{"organization":"default","grants":` + grants + `}`) }

var (
	everything = me(`[{"project":null,"environment":null,"permissions":["members_manage"]}]`)
	onlyBlog   = me(`[{"project":"blog","environment":null,"permissions":["members_manage"]}]`)
)

type session struct {
	*fake
	server  tfprotov6.ProviderServer
	schemas map[string]*tfprotov6.Schema
}

// start gives a configured provider in front of a scripted API.
func start(t *testing.T) *session {
	t.Helper()
	api := &fake{t: t, answers: map[string][]answer{}}
	web := httptest.NewServer(api)
	t.Cleanup(web.Close)
	tf := unconfigured(t)
	tf.fake = api
	if diagnostics := tf.configure(obj{"url": web.URL, "token": "secret-token"}); len(diagnostics) > 0 {
		t.Fatal(describe(diagnostics))
	}
	return tf
}

func unconfigured(t *testing.T) *session {
	t.Helper()
	server, err := providerserver.NewProtocol6WithError(provider.New("test")())()
	if err != nil {
		t.Fatal(err)
	}
	schema, err := server.GetProviderSchema(context.Background(), &tfprotov6.GetProviderSchemaRequest{})
	if err != nil || len(schema.Diagnostics) > 0 {
		t.Fatal(err, describe(schema.Diagnostics))
	}
	schemas := schema.ResourceSchemas
	schemas[""] = schema.Provider
	return &session{server: server, schemas: schemas}
}

func (tf *session) configure(config obj) []*tfprotov6.Diagnostic {
	resp, err := tf.server.ConfigureProvider(context.Background(), &tfprotov6.ConfigureProviderRequest{Config: tf.encode("", config)})
	if err != nil {
		panic(err)
	}
	return resp.Diagnostics
}

// unknown is a value that Terraform does not know yet.
var unknown = tftypes.UnknownValue

func value(typ tftypes.Type, from any) tftypes.Value {
	if from == nil || from == unknown {
		return tftypes.NewValue(typ, from)
	}
	switch kind := typ.(type) {
	case tftypes.Object:
		attributes := map[string]tftypes.Value{}
		for name, t := range kind.AttributeTypes {
			attributes[name] = value(t, from.(obj)[name])
		}
		for name := range from.(obj) {
			if _, known := attributes[name]; !known {
				panic("no attribute " + name)
			}
		}
		return tftypes.NewValue(typ, attributes)
	case tftypes.Map:
		elements := map[string]tftypes.Value{}
		for name, v := range from.(obj) {
			elements[name] = value(kind.ElementType, v)
		}
		return tftypes.NewValue(typ, elements)
	case tftypes.List:
		return tftypes.NewValue(typ, values(kind.ElementType, from.(list)))
	case tftypes.Set:
		return tftypes.NewValue(typ, values(kind.ElementType, from.(list)))
	}
	return tftypes.NewValue(typ, from)
}

func values(typ tftypes.Type, from list) []tftypes.Value {
	elements := []tftypes.Value{}
	for _, v := range from {
		elements = append(elements, value(typ, v))
	}
	return elements
}

// plain turns a value back into maps, slices and scalars. Numbers become int.
func plain(v tftypes.Value) any {
	if !v.IsKnown() {
		return unknown
	}
	if v.IsNull() {
		return nil
	}
	var err error
	switch v.Type().(type) {
	case tftypes.Object, tftypes.Map:
		var from map[string]tftypes.Value
		err = v.As(&from)
		out := obj{}
		for name, element := range from {
			if p := plain(element); p != nil {
				out[name] = p
			}
		}
		if err == nil {
			return out
		}
	case tftypes.List, tftypes.Set:
		var from []tftypes.Value
		err = v.As(&from)
		out := list{}
		for _, element := range from {
			out = append(out, plain(element))
		}
		if err == nil {
			return out
		}
	default:
		switch {
		case v.Type().Is(tftypes.String):
			var s string
			if err = v.As(&s); err == nil {
				return s
			}
		case v.Type().Is(tftypes.Bool):
			var b bool
			if err = v.As(&b); err == nil {
				return b
			}
		case v.Type().Is(tftypes.Number):
			n := new(big.Float)
			if err = v.As(&n); err == nil {
				i, _ := n.Int64()
				return int(i)
			}
		}
	}
	panic(err)
}

func (tf *session) typ(resource string) tftypes.Type { return tf.schemas[resource].ValueType() }

func (tf *session) dynamic(resource string, v tftypes.Value) *tfprotov6.DynamicValue {
	out, err := tfprotov6.NewDynamicValue(tf.typ(resource), v)
	if err != nil {
		panic(err)
	}
	return &out
}

func (tf *session) encode(resource string, from any) *tfprotov6.DynamicValue {
	return tf.dynamic(resource, value(tf.typ(resource), from))
}

func (tf *session) decode(resource string, from *tfprotov6.DynamicValue) tftypes.Value {
	if from == nil {
		return tftypes.NewValue(tf.typ(resource), nil)
	}
	v, err := from.Unmarshal(tf.typ(resource))
	if err != nil {
		panic(err)
	}
	return v
}

// state is what Terraform keeps of a resource.
type state struct {
	resource string
	value    tftypes.Value
	private  []byte
}

// attributes are nil when the resource is not in the state.
func (s state) attributes() obj {
	out, _ := plain(s.value).(obj)
	return out
}

func (s state) has(t *testing.T, want obj) {
	t.Helper()
	if got := s.attributes(); !reflect.DeepEqual(got, want) {
		t.Errorf("state:\n got %#v\nwant %#v", got, want)
	}
}

type diagnostics []*tfprotov6.Diagnostic

func describe(all []*tfprotov6.Diagnostic) string {
	var out []string
	for _, d := range all {
		out = append(out, d.Severity.String()+" "+d.Summary+": "+d.Detail)
	}
	return strings.Join(out, "\n")
}

func (d diagnostics) none(t *testing.T) {
	t.Helper()
	if len(d) > 0 {
		t.Fatal(describe(d))
	}
}

// some wants a refusal.
func (d diagnostics) some(t *testing.T) {
	t.Helper()
	if len(d) == 0 {
		t.Error("the configuration is accepted")
	}
}

// say wants exactly one diagnostic with all of these texts.
func (d diagnostics) say(t *testing.T, texts ...string) {
	t.Helper()
	if len(d) != 1 {
		t.Fatalf("want one diagnostic, got %d:\n%s", len(d), describe(d))
	}
	for _, text := range texts {
		if !strings.Contains(describe(d), text) {
			t.Errorf("%q does not say %q", describe(d), text)
		}
	}
}

func (tf *session) validate(resource string, config obj) diagnostics {
	resp, err := tf.server.ValidateResourceConfig(context.Background(), &tfprotov6.ValidateResourceConfigRequest{
		TypeName: resource, Config: tf.encode(resource, config),
	})
	if err != nil {
		panic(err)
	}
	return resp.Diagnostics
}

// change plans and applies, as `terraform apply` does. A nil config destroys.
func (tf *session) change(prior state, config obj) (state, diagnostics) {
	tf.t.Helper()
	resource := prior.resource
	proposed := value(tf.typ(resource), nil)
	configured := proposed
	if config != nil {
		configured = value(tf.typ(resource), config)
		merged := obj{}
		for name, v := range config {
			merged[name] = v
		}
		// Terraform proposes the computed values of the state for what is not configured.
		for _, a := range tf.schemas[resource].Block.Attributes {
			if _, set := config[a.Name]; !set && a.Computed {
				merged[a.Name] = prior.attributes()[a.Name]
			}
		}
		proposed = value(tf.typ(resource), merged)
	}
	plan, err := tf.server.PlanResourceChange(context.Background(), &tfprotov6.PlanResourceChangeRequest{
		TypeName: resource, PriorState: tf.dynamic(resource, prior.value), ProposedNewState: tf.dynamic(resource, proposed),
		Config: tf.dynamic(resource, configured), PriorPrivate: prior.private,
	})
	if err != nil {
		tf.t.Fatal(err)
	}
	if len(plan.Diagnostics) > 0 {
		return prior, plan.Diagnostics
	}
	if !prior.value.IsNull() && config != nil && len(plan.RequiresReplace) > 0 {
		tf.t.Fatal("the plan replaces the resource: ", plan.RequiresReplace)
	}
	applied, err := tf.server.ApplyResourceChange(context.Background(), &tfprotov6.ApplyResourceChangeRequest{
		TypeName: resource, PriorState: tf.dynamic(resource, prior.value), PlannedState: plan.PlannedState,
		Config: tf.dynamic(resource, configured), PlannedPrivate: plan.PlannedPrivate,
	})
	if err != nil {
		tf.t.Fatal(err)
	}
	return state{resource, tf.decode(resource, applied.NewState), applied.Private}, applied.Diagnostics
}

func (tf *session) create(resource string, config obj) (state, diagnostics) {
	tf.t.Helper()
	return tf.change(state{resource: resource, value: value(tf.typ(resource), nil)}, config)
}

func (tf *session) destroy(s state) (state, diagnostics) {
	tf.t.Helper()
	return tf.change(s, nil)
}

// stored is a resource that an earlier run left in the state. The version is written the way
// the framework encodes private state.
func (tf *session) stored(resource string, attributes obj, version string) state {
	s := state{resource: resource, value: value(tf.typ(resource), attributes)}
	if version != "" {
		s.private, _ = json.Marshal(map[string][]byte{"version": []byte(version)})
	}
	return s
}

func (tf *session) read(s state) (state, diagnostics) {
	tf.t.Helper()
	resp, err := tf.server.ReadResource(context.Background(), &tfprotov6.ReadResourceRequest{
		TypeName: s.resource, CurrentState: tf.dynamic(s.resource, s.value), Private: s.private,
	})
	if err != nil {
		tf.t.Fatal(err)
	}
	return state{s.resource, tf.decode(s.resource, resp.NewState), resp.Private}, resp.Diagnostics
}

func (tf *session) importing(resource, id string) (state, diagnostics) {
	tf.t.Helper()
	resp, err := tf.server.ImportResourceState(context.Background(), &tfprotov6.ImportResourceStateRequest{TypeName: resource, ID: id})
	if err != nil {
		tf.t.Fatal(err)
	}
	if len(resp.Diagnostics) > 0 {
		return state{resource: resource, value: value(tf.typ(resource), nil)}, resp.Diagnostics
	}
	found := resp.ImportedResources[0]
	return state{resource, tf.decode(resource, found.State), found.Private}, nil
}
