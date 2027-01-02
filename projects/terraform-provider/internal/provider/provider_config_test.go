package provider_test

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestProviderConfiguration(t *testing.T) {
	for name, c := range map[string]struct {
		config      obj
		environment map[string]string
		says        []string
	}{
		"nothing":           {obj{}, nil, []string{"No url: ", "BIATEC_FEATURE_URL", "No token: ", "BIATEC_FEATURE_TOKEN"}},
		"only spaces":       {obj{"url": "  ", "token": "t"}, nil, []string{"No url: "}},
		"unknown url":       {obj{"url": unknown, "token": "t"}, nil, []string{"Unknown url"}},
		"unknown token":     {obj{"url": "https://f.example.com", "token": unknown}, nil, []string{"Unknown token"}},
		"not an address":    {obj{"url": "f.example.com", "token": "t"}, nil, []string{"Wrong address", "https://"}},
		"plain http":        {obj{"url": "http://f.example.com", "token": "t"}, nil, []string{"Wrong address", "allow_http"}},
		"plain http wanted": {obj{"url": "http://f.example.com", "token": "t", "allow_http": true}, nil, nil},
		"variables": {obj{}, map[string]string{
			"BIATEC_FEATURE_URL": "http://f.example.com", "BIATEC_FEATURE_TOKEN": "t", "BIATEC_FEATURE_ALLOW_HTTP": "true"}, nil},
		"the configuration wins over the variable": {obj{"allow_http": false}, map[string]string{
			"BIATEC_FEATURE_URL": "http://f.example.com", "BIATEC_FEATURE_TOKEN": "t", "BIATEC_FEATURE_ALLOW_HTTP": "true"},
			[]string{"Wrong address"}},
	} {
		t.Run(name, func(t *testing.T) {
			for _, variable := range []string{"BIATEC_FEATURE_URL", "BIATEC_FEATURE_TOKEN", "BIATEC_FEATURE_ALLOW_HTTP"} {
				t.Setenv(variable, c.environment[variable])
			}
			got := describe(unconfigured(t).configure(c.config))
			if c.says == nil && got != "" {
				t.Fatal(got)
			}
			for _, text := range c.says {
				if !strings.Contains(got, text) {
					t.Errorf("%q does not say %q", got, text)
				}
			}
		})
	}
}

func TestTheConfiguredTokenAndVersionAreSent(t *testing.T) {
	var authorization, agent string
	web := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		authorization, agent = r.Header.Get("Authorization"), r.Header.Get("User-Agent")
		_, _ = w.Write([]byte(`[{"key":"shop","name":"Shop","description":""}]`))
	}))
	t.Cleanup(web.Close)
	t.Setenv("BIATEC_FEATURE_TOKEN", "from-the-variable")
	tf := unconfigured(t)
	tf.fake = &fake{t: t}
	diagnostics(tf.configure(obj{"url": web.URL})).none(t)
	_, problems := tf.read(tf.stored("biatecfeature_project", obj{"id": "shop"}, ""))
	problems.none(t)
	if authorization != "Bearer from-the-variable" || agent != "terraform-provider-biatecfeature/test" {
		t.Error(authorization, agent)
	}
}
