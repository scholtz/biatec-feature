package provider_test

import (
	"fmt"
	"testing"
)

const (
	flag    = "biatecfeature_flag"
	flagURL = "/projects/shop/flags/banner"
)

const booleanFlag = `{"key":"banner","type":"boolean","kind":"release","description":"","owner":"","tags":[],
	"variants":{"on":true,"off":false},"metadata":{},"client_visible":false,"archived":false,"version":%s}`

func banner(version string) answer { return ok(fmt.Sprintf(booleanFlag, version)) }

var bannerState = obj{
	"project": "shop", "key": "banner", "type": "boolean", "kind": "release", "description": "", "owner": "",
	"tags": list{}, "variants": obj{"on": "true", "off": "false"}, "metadata": obj{}, "client_visible": false, "archived": false,
}

var bannerConfig = obj{"project": "shop", "key": "banner", "type": "boolean"}

func with(base obj, changes obj) obj {
	out := obj{}
	for name, v := range base {
		out[name] = v
	}
	for name, v := range changes {
		out[name] = v
	}
	return out
}

func TestFlagCreateAndUpdate(t *testing.T) {
	tf := start(t)
	tf.on("POST /projects/shop/flags", done)
	tf.on("GET "+flagURL, banner("1"))
	s, problems := tf.create(flag, bannerConfig)
	problems.none(t)
	calls := tf.asked("POST /projects/shop/flags", "GET "+flagURL)
	sameJSON(t, calls[0].body, `{"key":"banner","type":"boolean","kind":"release","description":"","owner":"","tags":[],"metadata":{},"client_visible":false}`)
	// The variants are those that the server has chosen.
	s.has(t, bannerState)

	// Only what differs is sent, for the version that was read.
	tf.on("PATCH "+flagURL+"?version=1", done)
	tf.on("GET "+flagURL, banner("2"))
	s, problems = tf.change(s, with(bannerConfig, obj{"description": "Top", "tags": list{"ui"}}))
	problems.none(t)
	calls = tf.asked("PATCH "+flagURL+"?version=1", "GET "+flagURL)
	sameJSON(t, calls[0].body, `{"description":"Top","tags":["ui"]}`)
	s.has(t, with(bannerState, obj{"description": "Top", "tags": list{"ui"}}))

	// Somebody else was quick after our change: the next one has to notice.
	tf.on("PATCH "+flagURL+"?version=2", done)
	tf.on("GET "+flagURL, banner("7"))
	s, problems = tf.change(s, with(bannerConfig, obj{"owner": "web", "client_visible": true}))
	problems.none(t)
	calls = tf.asked("PATCH "+flagURL+"?version=2", "GET "+flagURL)
	sameJSON(t, calls[0].body, `{"description":"","owner":"web","tags":[],"client_visible":true}`)

	tf.on("PATCH "+flagURL+"?version=3", outdated)
	kept, problems := tf.change(s, with(bannerConfig, obj{"kind": "ops"}))
	problems.say(t, "Changed by somebody else", "Run the plan again")
	kept.has(t, s.attributes())
}

func TestFlagWithOwnVariantsAndArchived(t *testing.T) {
	tf := start(t)
	tf.on("POST /projects/shop/flags", done)
	tf.on("GET "+flagURL, banner("4"))
	tf.on("PATCH "+flagURL+"?version=4", done)
	config := obj{"project": "shop", "key": "banner", "type": "string", "archived": true,
		"variants": obj{"a": `"x"`}, "metadata": obj{"team": `"web"`}}
	s, problems := tf.create(flag, config)
	problems.none(t)
	calls := tf.asked("POST /projects/shop/flags", "GET "+flagURL, "PATCH "+flagURL+"?version=4")
	// A flag cannot be created archived.
	sameJSON(t, calls[0].body, `{"key":"banner","type":"string","kind":"release","description":"","owner":"","tags":[],
		"variants":{"a":"x"},"metadata":{"team":"web"},"client_visible":false}`)
	sameJSON(t, calls[2].body, `{"archived":true}`)
	if a := s.attributes(); a["archived"] != true {
		t.Error(a)
	}

	// The archiving made version 5.
	tf.on("PATCH "+flagURL+"?version=5", done)
	tf.on("GET "+flagURL, banner("6"))
	_, problems = tf.change(s, with(config, obj{"archived": false, "variants": obj{"a": `"y"`}}))
	problems.none(t)
	sameJSON(t, tf.asked("PATCH "+flagURL+"?version=5", "GET "+flagURL)[0].body, `{"archived":false,"variants":{"a":"y"}}`)
}

func TestFlagCreateThatFailsHalfway(t *testing.T) {
	tf := start(t)
	tf.on("POST /projects/shop/flags", refusedWith(409, "conflict", "Exists"))
	s, problems := tf.create(flag, bannerConfig)
	problems.say(t, "Flag banner: Exists")
	s.has(t, nil)

	// Once it exists, the state has to know it.
	tf.on("POST /projects/shop/flags", done)
	tf.on("GET "+flagURL, broken)
	s, problems = tf.create(flag, with(bannerConfig, obj{"archived": true}))
	problems.say(t, "The database is gone")
	if a := s.attributes(); a["key"] != "banner" || a["archived"] != false || a["variants"] != nil {
		t.Error(a)
	}

	tf.on("GET "+flagURL, banner("1"))
	tf.on("PATCH "+flagURL+"?version=1", approval)
	s, problems = tf.create(flag, with(bannerConfig, obj{"archived": true}))
	problems.say(t, "needs approval")
	s.has(t, bannerState)
}

func TestFlagRead(t *testing.T) {
	tf := start(t)
	s, problems := tf.importing(flag, "shop/banner")
	problems.none(t)
	tf.on("GET "+flagURL, ok(`{"key":"banner","type":"number","kind":"ops","description":"d","owner":"o","tags":["t"],
		"variants":{"low":1,"high":10.0},"metadata":{"k":true},"client_visible":true,"archived":true,"version":9}`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, obj{"project": "shop", "key": "banner", "type": "number", "kind": "ops", "description": "d", "owner": "o",
		"tags": list{"t"}, "variants": obj{"low": "1", "high": "10.0"}, "metadata": obj{"k": "true"},
		"client_visible": true, "archived": true})

	// The version that was read is the one of the next change.
	tf.on("PATCH "+flagURL+"?version=9", broken)
	_, problems = tf.change(s, obj{"project": "shop", "key": "banner", "type": "number", "kind": "ops",
		"variants": obj{"low": "1", "high": "10.0"}})
	problems.say(t, "The database is gone")

	tf.on("GET "+flagURL, broken)
	kept, problems := tf.read(s)
	problems.say(t, "Flag banner")
	kept.has(t, s.attributes())

	tf.on("GET "+flagURL, notFound)
	tf.on("GET /auth/me", onlyBlog)
	kept, problems = tf.read(s)
	problems.say(t, "Beyond the reach")
	kept.has(t, s.attributes())

	tf.on("GET /auth/me", everything)
	gone, problems := tf.read(s)
	problems.none(t)
	gone.has(t, nil)
}

func TestFlagUpdateNeedsAVersion(t *testing.T) {
	tf := start(t)
	_, problems := tf.change(tf.stored(flag, bannerState, ""), with(bannerConfig, obj{"owner": "x"}))
	problems.say(t, "No version in the state")
	tf.asked()
}

func TestFlagUpdateThatIsNotReadAgain(t *testing.T) {
	tf := start(t)
	tf.on("PATCH "+flagURL+"?version=2", done)
	tf.on("GET "+flagURL, broken)
	s, problems := tf.change(tf.stored(flag, bannerState, "2"), with(bannerConfig, obj{"owner": "x"}))
	problems.say(t, "The database is gone")
	// The change was made.
	s.has(t, with(bannerState, obj{"owner": "x"}))
}

func TestFlagDelete(t *testing.T) {
	tf := start(t)
	s := tf.stored(flag, bannerState, "3")
	tf.on("GET "+flagURL, banner("3"))
	tf.on("PATCH "+flagURL+"?version=3", done)
	tf.on("DELETE "+flagURL, done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)
	sameJSON(t, tf.asked("GET "+flagURL, "PATCH "+flagURL+"?version=3", "DELETE "+flagURL)[1].body, `{"archived":true}`)

	// An archived one is only deleted.
	tf.on("GET "+flagURL, ok(`{"archived":true,"version":4}`))
	_, problems = tf.destroy(s)
	problems.none(t)
	tf.asked("GET "+flagURL, "DELETE "+flagURL)

	// A refused archiving does not go on to delete.
	tf.on("GET "+flagURL, banner("3"))
	tf.on("PATCH "+flagURL+"?version=3", approval)
	after, problems = tf.destroy(s)
	problems.say(t, "needs approval")
	after.has(t, bannerState)
	tf.asked("GET "+flagURL, "PATCH "+flagURL+"?version=3")

	tf.on("GET "+flagURL, notFound)
	tf.on("GET /auth/me", everything)
	after, problems = tf.destroy(s)
	problems.none(t)
	after.has(t, nil)
	tf.asked("GET "+flagURL, "GET /auth/me")
}

func TestFlagValidationAndImportId(t *testing.T) {
	tf := start(t)
	tf.validate(flag, bannerConfig).none(t)
	tf.validate(flag, obj{"project": "shop", "key": "k", "type": "string"}).say(t, "No variants", "Only boolean flags")
	tf.validate(flag, obj{"project": "shop", "key": "k", "type": "text", "variants": obj{"a": "1"}}).say(t, "object")
	tf.validate(flag, with(bannerConfig, obj{"kind": "other"})).say(t, "experiment")
	tf.validate(flag, with(bannerConfig, obj{"variants": obj{}})).say(t, "at least 1")
	for _, id := range []string{"shop", "shop/", "/banner"} {
		_, problems := tf.importing(flag, id)
		problems.say(t, "Wrong id", "project/key")
	}
}
