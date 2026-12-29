package provider

import (
	"context"
	"encoding/json"
	"strings"
	"testing"
)

type grants string

func (g grants) Call(_ context.Context, _, _ string, _, answer any) error {
	return json.Unmarshal([]byte(`{"grants":`+string(g)+`}`), answer)
}

func TestHidden(t *testing.T) {
	limited := grants(`[{"project":"shop","environment":"staging"}]`)
	everywhere := grants(`[{"project":null,"environment":null}]`)
	for _, c := range []struct {
		name        string
		token       grants
		environment string
		says        string
	}{
		{"covered", limited, "staging", ""},
		{"all environments", everywhere, "production", ""},
		{"not known, all covered", everywhere, "", ""},
		{"another environment", limited, "production", "the environment production"},
		{"not known, limited", limited, "", "every environment of the project shop"},
	} {
		err := hidden(context.Background(), c.token, "shop", c.environment)
		switch {
		case c.says == "" && err != nil:
			t.Error(c.name, err)
		case c.says != "" && (err == nil || !strings.Contains(err.Error(), c.says)):
			t.Error(c.name, err)
		}
	}
}
