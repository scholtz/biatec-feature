package provider_test

import (
	"fmt"
	"strings"
	"testing"
)

const (
	flagEnv    = "biatecfeature_flag_environment"
	flagEnvURL = flagURL + "/environments/qa"
)

// inQA is the flag with this configuration in qa.
func inQA(version, config, variants string) answer {
	return ok(fmt.Sprintf(`{"key":"banner","variants":%s,"environments":{"qa":{"version":%s,"config":%s}}}`, variants, version, config))
}

const (
	onOff       = `{"on":true,"off":false}`
	plainConfig = `{"enabled":true,"off_variant":null,"rules":[],"fallthrough":{"variant":"on"},"custom":null}`
)

var plainState = obj{"project": "shop", "flag": "banner", "environment": "qa", "enabled": true, "fallthrough": obj{"variant": "on"}}

const richConfig = `{"enabled":true,"off_variant":"off","rules":[
	{"name":"staff","match":"any","conditions":[{"attribute":"email","operator":"ends_with","values":["@x.io"]}],"serve":{"variant":null}},
	{"name":"","match":"all","conditions":[{"attribute":"","operator":"in_segment","values":["beta"]}],
	 "serve":{"split":[{"variant":"on","weight":25000},{"variant":"off","weight":75000}],"bucket_by":"company"}}],
	"fallthrough":{"variant":"off"}}`

var richModel = obj{"project": "shop", "flag": "banner", "environment": "qa", "enabled": true, "off_variant": "off",
	"rules": list{
		obj{"name": "staff", "match": "any", "serve": obj{"use_default": true},
			"conditions": list{obj{"attribute": "email", "operator": "ends_with", "values": `["@x.io"]`}}},
		obj{"name": "", "match": "all", "serve": obj{"bucket_by": "company",
			"split": list{obj{"variant": "on", "weight": 25000}, obj{"variant": "off", "weight": 75000}}},
			"conditions": list{obj{"attribute": "", "operator": "in_segment", "values": `["beta"]`}}},
	},
	"fallthrough": obj{"variant": "off"},
}

func TestFlagEnvironmentCreateAndUpdate(t *testing.T) {
	tf := start(t)
	tf.on("GET "+flagURL, inQA("5", plainConfig, onOff), inQA("6", richConfig, onOff))
	tf.on("PUT "+flagEnvURL+"?version=5", done)
	s, problems := tf.create(flagEnv, richModel)
	problems.none(t)
	calls := tf.asked("GET "+flagURL, "PUT "+flagEnvURL+"?version=5", "GET "+flagURL)
	sameJSON(t, calls[1].body, replaced(richConfig, `"fallthrough":{"variant":"off"}`, `"fallthrough":{"variant":"off"},"custom":null`))
	s.has(t, richModel)

	// Reading what was written does not make a difference.
	again, problems := tf.read(s)
	problems.none(t)
	again.has(t, richModel)
	tf.asked("GET " + flagURL)

	custom := `{"if":[true,"on","off"]}`
	tf.on("PUT "+flagEnvURL+"?version=6", done)
	tf.on("GET "+flagURL, inQA("7", plainConfig, onOff))
	s, problems = tf.change(again, with(plainState, obj{"custom": custom}))
	problems.none(t)
	calls = tf.asked("PUT "+flagEnvURL+"?version=6", "GET "+flagURL)
	sameJSON(t, calls[0].body, `{"enabled":true,"off_variant":null,"rules":[],"fallthrough":{"variant":"on"},"custom":`+custom+`}`)
	s.has(t, with(plainState, obj{"custom": custom}))

	tf.on("PUT "+flagEnvURL+"?version=7", approval)
	kept, problems := tf.change(s, plainState)
	problems.say(t, "needs approval", "Flag banner in qa")
	kept.has(t, s.attributes())
}

func TestFlagEnvironmentRead(t *testing.T) {
	tf := start(t)
	s, problems := tf.importing(flagEnv, "shop/banner/qa")
	problems.none(t)
	tf.on("GET "+flagURL, inQA("2", replaced(plainConfig, `"custom":null`, `"custom":{"var":"a"}`), onOff))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, with(plainState, obj{"custom": `{"var":"a"}`}))

	// `rules = []` stays, although the server does not tell it from no rules.
	tf.on("GET "+flagURL, inQA("3", plainConfig, onOff))
	empty, problems := tf.read(tf.stored(flagEnv, with(plainState, obj{"rules": list{}}), "2"))
	problems.none(t)
	empty.has(t, with(plainState, obj{"rules": list{}}))

	tf.on("GET "+flagURL, broken)
	kept, problems := tf.read(s)
	problems.say(t, "Flag banner")
	kept.has(t, s.attributes())
}

func TestFlagEnvironmentThatIsNotThere(t *testing.T) {
	for name, found := range map[string]answer{"no flag": notFound, "no environment": ok(`{"environments":{}}`)} {
		t.Run(name, func(t *testing.T) {
			tf := start(t)
			s := tf.stored(flagEnv, plainState, "1")
			tf.on("GET "+flagURL, found)

			tf.on("GET /auth/me", everything)
			gone, problems := tf.read(s)
			problems.none(t)
			gone.has(t, nil)
			gone, problems = tf.destroy(s)
			problems.none(t)
			gone.has(t, nil)
			created, problems := tf.create(flagEnv, plainState)
			problems.say(t, "(404)")
			created.has(t, nil)

			tf.on("GET /auth/me", onlyBlog)
			kept, problems := tf.read(s)
			problems.say(t, "Beyond the reach")
			kept.has(t, s.attributes())
			kept, problems = tf.destroy(s)
			problems.say(t, "Beyond the reach")
			kept.has(t, s.attributes())
		})
	}
}

func TestFlagEnvironmentDestroyResets(t *testing.T) {
	for name, c := range map[string]struct{ variants, served string }{
		"on":                {`{"a":1,"on":2}`, `{"variant":"on"}`},
		"the first by name": {`{"c":1,"b":2}`, `{"variant":"b"}`},
		"no variants":       {`{}`, `{"variant":null}`},
	} {
		t.Run(name, func(t *testing.T) {
			tf := start(t)
			tf.on("GET "+flagURL, inQA("8", richConfig, c.variants))
			tf.on("PUT "+flagEnvURL+"?version=8", done)
			after, problems := tf.destroy(tf.stored(flagEnv, richModel, "8"))
			problems.none(t)
			after.has(t, nil)
			calls := tf.asked("GET "+flagURL, "PUT "+flagEnvURL+"?version=8")
			sameJSON(t, calls[1].body, `{"enabled":false,"off_variant":null,"rules":[],"fallthrough":`+c.served+`,"custom":null}`)
		})
	}
}

func TestFlagEnvironmentDestroyRefused(t *testing.T) {
	tf := start(t)
	tf.on("GET "+flagURL, inQA("8", plainConfig, onOff))
	tf.on("PUT "+flagEnvURL+"?version=8", outdated)
	s := tf.stored(flagEnv, plainState, "8")
	kept, problems := tf.destroy(s)
	problems.say(t, "Changed by somebody else", "Flag banner in qa")
	kept.has(t, plainState)

	tf.on("GET "+flagURL, broken)
	kept, problems = tf.destroy(s)
	problems.say(t, "The database is gone")
	kept.has(t, plainState)
}

func TestFlagEnvironmentWriteProblems(t *testing.T) {
	tf := start(t)
	tf.on("GET "+flagURL, broken)
	s, problems := tf.create(flagEnv, plainState)
	problems.say(t, "The database is gone")
	s.has(t, nil)

	// Saved, but not read again: the state keeps what was written.
	tf.on("GET "+flagURL, inQA("1", plainConfig, onOff), broken)
	tf.on("PUT "+flagEnvURL+"?version=1", done)
	s, problems = tf.create(flagEnv, plainState)
	problems.say(t, "The database is gone")
	s.has(t, plainState)

	_, problems = tf.change(tf.stored(flagEnv, plainState, ""), plainState)
	problems.say(t, "No version in the state")
}

func TestFlagEnvironmentValidation(t *testing.T) {
	tf := start(t)
	tf.validate(flagEnv, richModel).none(t)
	tf.validate(flagEnv, with(plainState, obj{"fallthrough": obj{"variant": "on", "use_default": true}})).some(t)
	tf.validate(flagEnv, with(plainState, obj{"fallthrough": obj{"use_default": false}})).some(t)
	tf.validate(flagEnv, with(plainState, obj{"fallthrough": obj{"variant": "on", "bucket_by": "x"}})).some(t)
	_, problems := tf.importing(flagEnv, "shop/banner")
	problems.say(t, "project/flag/environment")
}

func replaced(text, old, with string) string { return strings.Replace(text, old, with, 1) }
