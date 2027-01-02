package provider_test

import "testing"

const (
	webhook = "biatecfeature_webhook"
	hookURL = "https://receiver.example.com/hook"
)

var hookConfig = obj{"name": "ci", "url": hookURL, "events": list{"flag"}, "projects": list{"shop"}}

var hookState = with(hookConfig, obj{"id": "w1", "enabled": true, "secret": "whsec_1"})

func TestWebhookCreate(t *testing.T) {
	tf := start(t)
	tf.on("POST /webhooks", ok(`{"id":"w1","secret":"whsec_1"}`))
	s, problems := tf.create(webhook, hookConfig)
	problems.none(t)
	sameJSON(t, tf.asked("POST /webhooks")[0].body, `{"name":"ci","url":"`+hookURL+`","events":["flag"],"projects":["shop"]}`)
	s.has(t, hookState)

	// A webhook is made turned on, and then turned off.
	tf.on("PATCH /webhooks/w1", done)
	s, problems = tf.create(webhook, obj{"name": "ci", "url": hookURL, "enabled": false})
	problems.none(t)
	calls := tf.asked("POST /webhooks", "PATCH /webhooks/w1")
	sameJSON(t, calls[0].body, `{"name":"ci","url":"`+hookURL+`","events":[],"projects":[]}`)
	sameJSON(t, calls[1].body, `{"enabled":false}`)
	s.has(t, obj{"id": "w1", "name": "ci", "url": hookURL, "events": list{}, "projects": list{}, "enabled": false, "secret": "whsec_1"})

	// The secret must not be lost when turning off fails.
	tf.on("PATCH /webhooks/w1", broken)
	s, problems = tf.create(webhook, with(hookConfig, obj{"enabled": false}))
	problems.say(t, "Webhook ci")
	if s.attributes()["secret"] != "whsec_1" {
		t.Error(s.attributes())
	}

	tf.on("POST /webhooks", refusedWith(422, "invalid", "Only https"))
	s, problems = tf.create(webhook, hookConfig)
	problems.say(t, "Only https")
	s.has(t, nil)
}

func TestWebhookReadAndImport(t *testing.T) {
	tf := start(t)
	s := tf.stored(webhook, hookState, "")
	found := ok(`[{"id":"w0"},{"id":"w1","name":"new","url":"https://other.example.com","events":null,"projects":["shop","blog"],"enabled":false}]`)
	tf.on("GET /webhooks", found)
	after, problems := tf.read(s)
	problems.none(t)
	after.has(t, obj{"id": "w1", "name": "new", "url": "https://other.example.com", "events": list{},
		"projects": list{"shop", "blog"}, "enabled": false, "secret": "whsec_1"})

	imported, problems := tf.importing(webhook, "w1")
	problems.none(t)
	imported, problems = tf.read(imported)
	problems.none(t)
	if a := imported.attributes(); a["secret"] != nil || a["name"] != "new" {
		t.Error(a)
	}

	// An imported one can be changed, and still has no secret.
	tf.on("PATCH /webhooks/w1", done)
	changed, problems := tf.change(imported, obj{"name": "ci", "url": hookURL, "enabled": true})
	problems.none(t)
	if a := changed.attributes(); a["secret"] != nil || a["name"] != "ci" {
		t.Error(a)
	}

	tf.on("GET /webhooks", broken)
	kept, problems := tf.read(s)
	problems.say(t, "Webhook ci")
	kept.has(t, hookState)
}

func TestWebhookThatIsNotThere(t *testing.T) {
	tf := start(t)
	s := tf.stored(webhook, hookState, "")
	tf.on("GET /webhooks", ok(`[]`))
	tf.on("DELETE /webhooks/w1", notFound)
	tf.on("GET /auth/me", everything)
	gone, problems := tf.read(s)
	problems.none(t)
	gone.has(t, nil)
	gone, problems = tf.destroy(s)
	problems.none(t)
	gone.has(t, nil)

	// One of a project of another organization than the one of the token.
	other := tf.stored(webhook, with(hookState, obj{"projects": list{"acme.shop"}}), "")
	kept, problems := tf.read(other)
	problems.say(t, "Beyond the reach", "the webhook")
	kept.has(t, other.attributes())
	kept, problems = tf.destroy(other)
	problems.say(t, "Beyond the reach")
	kept.has(t, other.attributes())
}

func TestWebhookUpdateAndDelete(t *testing.T) {
	tf := start(t)
	s := tf.stored(webhook, hookState, "")
	tf.on("PATCH /webhooks/w1", done)
	// Only turning off is a cheaper action on the server.
	off, problems := tf.change(s, with(hookConfig, obj{"enabled": false}))
	problems.none(t)
	sameJSON(t, tf.asked("PATCH /webhooks/w1")[0].body, `{"enabled":false}`)
	off.has(t, with(hookState, obj{"enabled": false}))

	changed, problems := tf.change(off, with(hookConfig, obj{"events": list{"change_request"}}))
	problems.none(t)
	sameJSON(t, tf.asked("PATCH /webhooks/w1")[0].body,
		`{"name":"ci","url":"`+hookURL+`","events":["change_request"],"projects":["shop"],"enabled":true}`)
	changed.has(t, with(hookState, obj{"events": list{"change_request"}}))

	tf.on("PATCH /webhooks/w1", broken)
	kept, problems := tf.change(s, with(hookConfig, obj{"name": "x"}))
	problems.say(t, "Webhook x")
	kept.has(t, hookState)

	tf.on("DELETE /webhooks/w1", broken)
	kept, problems = tf.destroy(s)
	problems.say(t, "Webhook ci")
	kept.has(t, hookState)

	tf.on("DELETE /webhooks/w1", done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)

	tf.validate(webhook, hookConfig).none(t)
	tf.validate(webhook, with(hookConfig, obj{"name": " ci"})).some(t)
	tf.validate(webhook, with(hookConfig, obj{"url": hookURL + " "})).some(t)
}
