package provider_test

import "testing"

const (
	sdkKey  = "biatecfeature_sdk_key"
	keysURL = "/projects/shop/sdk-keys"
)

var keyConfig = obj{"project": "shop", "environment": "qa", "kind": "server", "name": "api"}

var keyState = with(keyConfig, obj{"id": "k1", "key": "s3cret"})

func TestSDKKey(t *testing.T) {
	tf := start(t)
	tf.on("POST "+keysURL, ok(`{"id":"k1","key":"s3cret"}`))
	s, problems := tf.create(sdkKey, keyConfig)
	problems.none(t)
	sameJSON(t, tf.asked("POST " + keysURL)[0].body, `{"environment":"qa","kind":"server","name":"api"}`)
	s.has(t, keyState)

	// The secret is returned once, so a read has to keep it.
	tf.on("GET "+keysURL, ok(`[{"id":"k0"},{"id":"k1","environment":"qa","kind":"server","name":"renamed"}]`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, with(keyState, obj{"name": "renamed"}))

	tf.on("DELETE "+keysURL+"/k1", done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)

	imported, problems := tf.importing(sdkKey, "shop/k1")
	problems.none(t)
	imported, problems = tf.read(imported)
	problems.none(t)
	imported.has(t, obj{"project": "shop", "id": "k1", "environment": "qa", "kind": "server", "name": "renamed"})

	tf.validate(sdkKey, with(keyConfig, obj{"kind": "admin"})).some(t)
}

func TestSDKKeyThatIsNotThere(t *testing.T) {
	// A token for another environment of the project does not show the key.
	staging := me(`[{"project":"shop","environment":"staging"}]`)
	for name, found := range map[string]answer{"no key": ok(`[]`), "no project": notFound} {
		t.Run(name, func(t *testing.T) {
			tf := start(t)
			s := tf.stored(sdkKey, keyState, "")
			tf.on("GET "+keysURL, found)
			tf.on("GET /auth/me", everything)
			gone, problems := tf.read(s)
			problems.none(t)
			gone.has(t, nil)

			tf.on("GET /auth/me", onlyBlog)
			kept, problems := tf.read(s)
			problems.say(t, "Beyond the reach")
			kept.has(t, keyState)
		})
	}
	tf := start(t)
	s := tf.stored(sdkKey, keyState, "")
	tf.on("GET "+keysURL, ok(`[]`))
	tf.on("GET /auth/me", staging)
	_, problems := tf.read(s)
	problems.say(t, "the environment qa of the project shop")

	tf.on("DELETE "+keysURL+"/k1", notFound)
	kept, problems := tf.destroy(s)
	problems.say(t, "Beyond the reach")
	kept.has(t, keyState)

	tf.on("GET /auth/me", everything)
	gone, problems := tf.destroy(s)
	problems.none(t)
	gone.has(t, nil)
}

func TestSDKKeyRefusals(t *testing.T) {
	tf := start(t)
	tf.on("POST "+keysURL, broken)
	tf.on("GET "+keysURL, broken)
	tf.on("DELETE "+keysURL+"/k1", broken)
	s, problems := tf.create(sdkKey, keyConfig)
	problems.say(t, "SDK key api: The database is gone")
	s.has(t, nil)
	s = tf.stored(sdkKey, keyState, "")
	kept, problems := tf.read(s)
	problems.say(t, "SDK key api")
	kept.has(t, keyState)
	kept, problems = tf.destroy(s)
	problems.say(t, "SDK key api")
	kept.has(t, keyState)
}

const binding = "biatecfeature_role_binding"

var groupRole = obj{"group_name": "devs", "role": "editor", "project": "shop", "environment": "qa"}

const userID = "0b7c1a52-9f0e-4d6a-8c3b-2a1e5f4d9c10"

func TestRoleBinding(t *testing.T) {
	tf := start(t)
	tf.on("POST /role-bindings", ok(`{"id":"r1"}`))
	s, problems := tf.create(binding, groupRole)
	problems.none(t)
	sameJSON(t, tf.asked("POST /role-bindings")[0].body,
		`{"group_name":"devs","user_id":null,"role":"editor","project":"shop","environment":"qa"}`)
	s.has(t, with(groupRole, obj{"id": "r1"}))

	// A person everywhere: what is not limited is null.
	_, problems = tf.create(binding, obj{"user_id": userID, "role": "viewer"})
	problems.none(t)
	sameJSON(t, tf.asked("POST /role-bindings")[0].body,
		`{"group_name":null,"user_id":"`+userID+`","role":"viewer","project":null,"environment":null}`)

	tf.on("GET /role-bindings", ok(`[{"id":"r0"},{"id":"r1","group_name":"devs","role":"admin","project":"shop"}]`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, obj{"id": "r1", "group_name": "devs", "role": "admin", "project": "shop"})

	tf.on("DELETE /role-bindings/r1", done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)

	imported, problems := tf.importing(binding, "r1")
	problems.none(t)
	imported, problems = tf.read(imported)
	problems.none(t)
	imported.has(t, obj{"id": "r1", "group_name": "devs", "role": "admin", "project": "shop"})
}

func TestRoleBindingThatIsNotThere(t *testing.T) {
	tf := start(t)
	s := tf.stored(binding, with(groupRole, obj{"id": "r1"}), "")
	tf.on("GET /role-bindings", ok(`[]`))
	tf.on("DELETE /role-bindings/r1", notFound)

	tf.on("GET /auth/me", onlyBlog)
	kept, problems := tf.read(s)
	problems.say(t, "Role binding r1", "the scope of the role")
	kept.has(t, s.attributes())
	kept, problems = tf.destroy(s)
	problems.say(t, "Beyond the reach")
	kept.has(t, s.attributes())

	tf.on("GET /auth/me", everything)
	gone, problems := tf.read(s)
	problems.none(t)
	gone.has(t, nil)
	gone, problems = tf.destroy(s)
	problems.none(t)
	gone.has(t, nil)
}

func TestRoleBindingRefusalsAndValidation(t *testing.T) {
	tf := start(t)
	tf.on("POST /role-bindings", broken)
	tf.on("GET /role-bindings", broken)
	tf.on("DELETE /role-bindings/r1", broken)
	s, problems := tf.create(binding, groupRole)
	problems.say(t, "Role editor: The database is gone")
	s.has(t, nil)
	s = tf.stored(binding, with(groupRole, obj{"id": "r1"}), "")
	kept, problems := tf.read(s)
	problems.say(t, "Role editor")
	kept.has(t, s.attributes())
	kept, problems = tf.destroy(s)
	problems.say(t, "The database is gone")
	kept.has(t, s.attributes())

	tf.validate(binding, groupRole).none(t)
	for name, config := range map[string]obj{
		"nobody":            {"role": "viewer"},
		"both":              {"role": "viewer", "group_name": "devs", "user_id": userID},
		"capital letter":    {"role": "viewer", "group_name": "Devs"},
		"space":             {"role": "viewer", "group_name": "devs "},
		"uppercase uuid":    {"role": "viewer", "user_id": "0B7C1A52-9F0E-4D6A-8C3B-2A1E5F4D9C10"},
		"a role of its own": {"role": "owner", "group_name": "devs"},
	} {
		t.Run(name, func(t *testing.T) { tf.validate(binding, config).some(t) })
	}
}
