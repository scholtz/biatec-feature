package provider

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

type grants string

func (g grants) Call(_ context.Context, method, path string, _, answer any) error {
	if method != "GET" || path != "/auth/me" {
		return errors.New("unexpected call: " + method + " " + path)
	}
	return json.Unmarshal([]byte(`{"organization":"default","grants":`+string(g)+`}`), answer)
}

func TestHidden(t *testing.T) {
	limited := grants(`[{"project":"shop","environment":"staging","permissions":["members_manage"]}]`)
	everywhere := grants(`[{"project":null,"environment":null,"permissions":["members_manage"]}]`)
	reader := grants(`[{"project":null,"environment":null,"permissions":[]}]`)
	shop, staging, other := "shop", "staging", "acme.shop"
	for _, c := range []struct {
		name   string
		token  grants
		wanted reach
		says   string
	}{
		{"covered", limited, inEnvironment("shop", "staging"), ""},
		{"all environments", everywhere, inEnvironment("shop", "production"), ""},
		{"not known, all covered", everywhere, inEnvironment("shop", ""), ""},
		{"another environment", limited, inEnvironment("shop", "production"), "the environment production"},
		{"not known, limited", limited, inEnvironment("shop", ""), "every environment of the project shop"},
		{"own project", limited, inProject("shop"), ""},
		{"another project", limited, inProject("blog"), "the project blog"},
		{"role of the own scope", limited, manages(&shop, &staging), ""},
		{"role of the whole project", limited, manages(&shop, nil), "the scope of the role"},
		{"role of everything", everywhere, manages(nil, nil), ""},
		{"another organization", everywhere, inProject("acme.shop"), "the project acme.shop"},
		{"a role of another organization", everywhere, manages(&other, nil), "the scope of the role"},
		{"no right to manage members", reader, manages(&shop, &staging), "the scope of the role"},
	} {
		err := hidden(context.Background(), c.token, c.wanted)
		switch {
		case c.says == "" && err != nil:
			t.Error(c.name, err)
		case c.says != "" && (err == nil || !strings.Contains(err.Error(), c.says)):
			t.Error(c.name, err)
		}
	}
	// A deletion of what is not there succeeds only when the token could see it.
	missing := &api.Error{Status: 404}
	if err := deleted(context.Background(), everywhere, missing, inProject("shop")); err != nil {
		t.Error(err)
	}
	if err := deleted(context.Background(), limited, missing, inProject("blog")); err == nil {
		t.Error("a hidden resource counts as deleted")
	}
}

func TestWebhookReach(t *testing.T) {
	everywhere := grants(`[{"project":null,"environment":null}]`)
	for name, c := range map[string]struct {
		projects []string
		hidden   bool
	}{
		"of the own organization": {[]string{"shop"}, false},
		"of another organization": {[]string{"acme.shop"}, true},
		// Nothing tells whose it is.
		"of all projects": {nil, false},
	} {
		set, problems := types.SetValueFrom(context.Background(), types.StringType, nonNil(c.projects))
		if problems.HasError() {
			t.Fatal(problems)
		}
		wanted, problems := webhookReach(context.Background(), set)
		if problems.HasError() {
			t.Fatal(problems)
		}
		if err := hidden(context.Background(), everywhere, wanted); (err != nil) != c.hidden {
			t.Error(name, err)
		}
	}
}
