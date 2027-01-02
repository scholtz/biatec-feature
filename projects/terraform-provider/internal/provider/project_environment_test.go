package provider_test

import "testing"

const project = "biatecfeature_project"

func TestProjectLifecycle(t *testing.T) {
	tf := start(t)
	// Outside the organization of the operator, the id is not the key.
	tf.on("POST /projects", ok(`{"key":"acme.shop","name":"Shop","description":""}`))
	s, problems := tf.create(project, obj{"key": "shop", "name": "Shop"})
	problems.none(t)
	sameJSON(t, tf.asked("POST /projects")[0].body, `{"key":"shop","name":"Shop","description":""}`)
	s.has(t, obj{"id": "acme.shop", "key": "shop", "name": "Shop", "description": ""})

	tf.on("GET /projects", ok(`[{"key":"other","name":"O"},{"key":"acme.shop","name":"Renamed","description":"In the GUI"}]`))
	s, problems = tf.read(s)
	problems.none(t)
	tf.asked("GET /projects")
	s.has(t, obj{"id": "acme.shop", "key": "shop", "name": "Renamed", "description": "In the GUI"})

	tf.on("PATCH /projects/acme.shop", done)
	s, problems = tf.change(s, obj{"key": "shop", "name": "Shop 2"})
	problems.none(t)
	sameJSON(t, tf.asked("PATCH /projects/acme.shop")[0].body, `{"name":"Shop 2","description":""}`)
	s.has(t, obj{"id": "acme.shop", "key": "shop", "name": "Shop 2", "description": ""})

	tf.on("DELETE /projects/acme.shop", done)
	s, problems = tf.destroy(s)
	problems.none(t)
	tf.asked("DELETE /projects/acme.shop")
	s.has(t, nil)
}

func TestProjectImport(t *testing.T) {
	tf := start(t)
	s, problems := tf.importing(project, "shop")
	problems.none(t)
	tf.on("GET /projects", ok(`[{"key":"shop","name":"Shop","description":"d"}]`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, obj{"id": "shop", "key": "shop", "name": "Shop", "description": "d"})
}

func TestProjectThatIsNotThere(t *testing.T) {
	tf := start(t)
	s := tf.stored(project, obj{"id": "shop", "key": "shop", "name": "Shop", "description": ""}, "")
	tf.on("GET /projects", ok(`[]`))

	tf.on("GET /auth/me", everything)
	gone, problems := tf.read(s)
	problems.none(t)
	gone.has(t, nil)
	tf.asked("GET /projects", "GET /auth/me")

	tf.on("GET /auth/me", onlyBlog)
	kept, problems := tf.read(s)
	problems.say(t, "Beyond the reach of the API token", "the project shop")
	kept.has(t, s.attributes())

	tf.on("DELETE /projects/shop", notFound)
	kept, problems = tf.destroy(s)
	problems.say(t, "Beyond the reach")
	kept.has(t, s.attributes())

	tf.on("GET /auth/me", everything)
	gone, problems = tf.destroy(s)
	problems.none(t)
	gone.has(t, nil)
}

func TestProjectThatCannotBeAskedAbout(t *testing.T) {
	tf := start(t)
	s := tf.stored(project, obj{"id": "shop", "key": "shop", "name": "Shop", "description": ""}, "")
	tf.on("GET /projects", ok(`[]`))
	// Without knowing what the token covers, nothing tells that the project is gone.
	tf.on("GET /auth/me", broken)
	kept, problems := tf.read(s)
	problems.say(t, "The database is gone")
	kept.has(t, s.attributes())
}

func TestProjectRefusals(t *testing.T) {
	tf := start(t)
	config := obj{"key": "shop", "name": "Shop"}
	s := tf.stored(project, obj{"id": "shop", "key": "shop", "name": "Old", "description": ""}, "")
	for _, line := range []string{"POST /projects", "GET /projects", "PATCH /projects/shop", "DELETE /projects/shop"} {
		tf.on(line, broken)
	}
	created, problems := tf.create(project, config)
	problems.say(t, "Biatec Feature refuses the request", "Project shop: The database is gone (500)")
	created.has(t, nil)
	for name, attempt := range map[string]func() (state, diagnostics){
		"read":   func() (state, diagnostics) { return tf.read(s) },
		"update": func() (state, diagnostics) { return tf.change(s, config) },
		"delete": func() (state, diagnostics) { return tf.destroy(s) },
	} {
		t.Run(name, func(t *testing.T) {
			after, problems := attempt()
			problems.say(t, "Project shop: The database is gone")
			after.has(t, s.attributes())
		})
	}
}

const environment = "biatecfeature_environment"

func TestEnvironmentLifecycle(t *testing.T) {
	tf := start(t)
	tf.on("POST /environments", done)
	s, problems := tf.create(environment, obj{"key": "qa", "name": "QA"})
	problems.none(t)
	sameJSON(t, tf.asked("POST /environments")[0].body, `{"key":"qa","name":"QA","protected":false,"position":0}`)
	s.has(t, obj{"key": "qa", "name": "QA", "protected": false, "position": 0})

	tf.on("GET /environments", ok(`[{"key":"production","name":"P"},{"key":"qa","name":"Test","protected":true,"position":3}]`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, obj{"key": "qa", "name": "Test", "protected": true, "position": 3})
	tf.asked("GET /environments")

	tf.on("PATCH /environments/qa", done)
	s, problems = tf.change(s, obj{"key": "qa", "name": "QA", "position": 2})
	problems.none(t)
	// The key is in the address, and the protection goes back to its default.
	sameJSON(t, tf.asked("PATCH /environments/qa")[0].body, `{"name":"QA","protected":false,"position":2}`)
	s.has(t, obj{"key": "qa", "name": "QA", "protected": false, "position": 2})

	tf.on("DELETE /environments/qa", done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)

	// One that is gone already counts as destroyed, and disappears from the state.
	tf.on("DELETE /environments/qa", notFound)
	_, problems = tf.destroy(s)
	problems.none(t)
	tf.on("GET /environments", ok(`[]`))
	after, problems = tf.read(s)
	problems.none(t)
	after.has(t, nil)
}

func TestEnvironmentImportAndRefusals(t *testing.T) {
	tf := start(t)
	s, problems := tf.importing(environment, "qa")
	problems.none(t)
	tf.on("GET /environments", ok(`[{"key":"qa","name":"QA","protected":false,"position":1}]`))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, obj{"key": "qa", "name": "QA", "protected": false, "position": 1})

	tf.on("POST /environments", refusedWith(409, "conflict", "Exists"))
	created, problems := tf.create(environment, obj{"key": "qa", "name": "QA"})
	problems.say(t, "Environment qa: Exists (409)")
	created.has(t, nil)

	tf.on("GET /environments", broken)
	after, problems := tf.read(s)
	problems.say(t, "Environment qa")
	after.has(t, s.attributes())

	tf.on("PATCH /environments/qa", approval)
	after, problems = tf.change(s, obj{"key": "qa", "name": "New"})
	problems.say(t, "A protected environment needs approval", "a second person")
	after.has(t, s.attributes())

	tf.on("DELETE /environments/qa", refusedWith(409, "protected", "It is protected"))
	after, problems = tf.destroy(s)
	problems.say(t, "It is protected")
	after.has(t, s.attributes())
}
