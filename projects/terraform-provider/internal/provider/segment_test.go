package provider_test

import "testing"

const (
	segment     = "biatecfeature_segment"
	segmentsURL = "/projects/shop/segments"
	segmentURL  = segmentsURL + "/beta"
)

var betaState = obj{"project": "shop", "key": "beta", "name": "Beta", "description": "", "match": "all",
	"conditions": list{obj{"attribute": "plan", "operator": "one_of", "values": `["pro"]`}}}

var betaConfig = obj{"project": "shop", "key": "beta", "name": "Beta",
	"conditions": list{obj{"attribute": "plan", "operator": "one_of", "values": `["pro"]`}}}

const betaBody = `{"key":"beta","name":"Beta","description":"","rule":{"match":"all",
	"conditions":[{"attribute":"plan","operator":"one_of","values":["pro"]}]}}`

func betaAt(version string) answer {
	return ok(`[{"key":"other"},{"key":"beta","name":"Beta","description":"","version":` + version + `,"rule":{"match":"all",
		"conditions":[{"attribute":"plan","operator":"one_of","values":["pro"]}]}}]`)
}

func TestSegmentLifecycle(t *testing.T) {
	tf := start(t)
	tf.on("PUT "+segmentURL+"?version=0", done)
	tf.on("GET "+segmentsURL, betaAt("1"))
	s, problems := tf.create(segment, betaConfig)
	problems.none(t)
	sameJSON(t, tf.asked("PUT "+segmentURL+"?version=0", "GET "+segmentsURL)[0].body, betaBody)
	s.has(t, betaState)

	tf.on("PUT "+segmentURL+"?version=1", done)
	tf.on("GET "+segmentsURL, betaAt("5"))
	s, problems = tf.change(s, with(betaConfig, obj{"description": "Early", "match": "any"}))
	problems.none(t)
	calls := tf.asked("PUT "+segmentURL+"?version=1", "GET "+segmentsURL)
	sameJSON(t, calls[0].body, replaced(replaced(betaBody, `"description":""`, `"description":"Early"`), `"all"`, `"any"`))
	s.has(t, with(betaState, obj{"description": "Early", "match": "any"}))

	// Somebody else made 5, so the next change has to be refused: it sends 2.
	tf.on("PUT "+segmentURL+"?version=2", outdated)
	kept, problems := tf.change(s, betaConfig)
	problems.say(t, "Changed by somebody else")
	kept.has(t, s.attributes())

	tf.on("DELETE "+segmentURL, done)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)
}

func TestSegmentImportAndRead(t *testing.T) {
	tf := start(t)
	s, problems := tf.importing(segment, "shop/beta")
	problems.none(t)
	tf.on("GET "+segmentsURL, betaAt("3"))
	s, problems = tf.read(s)
	problems.none(t)
	s.has(t, betaState)

	tf.on("GET "+segmentsURL, broken)
	kept, problems := tf.read(s)
	problems.say(t, "Segment beta")
	kept.has(t, betaState)

	// Neither the segment nor its project is there.
	for name, found := range map[string]answer{"no segment": ok(`[]`), "no project": notFound} {
		t.Run(name, func(t *testing.T) {
			tf.on("GET "+segmentsURL, found)
			tf.on("GET /auth/me", everything)
			gone, problems := tf.read(s)
			problems.none(t)
			gone.has(t, nil)

			tf.on("GET /auth/me", onlyBlog)
			kept, problems := tf.read(s)
			problems.say(t, "Beyond the reach")
			kept.has(t, betaState)
		})
	}
}

func TestSegmentCreateRefusals(t *testing.T) {
	tf := start(t)
	tf.on("PUT "+segmentURL+"?version=0", outdated)
	tf.on("GET "+segmentsURL, betaAt("3"))
	s, problems := tf.create(segment, betaConfig)
	problems.say(t, "The segment exists", "terraform import")
	s.has(t, nil)

	// Outdated for another reason.
	tf.on("GET "+segmentsURL, ok(`[]`))
	_, problems = tf.create(segment, betaConfig)
	problems.say(t, "Changed by somebody else")

	tf.on("PUT "+segmentURL+"?version=0", approval)
	_, problems = tf.create(segment, betaConfig)
	problems.say(t, "needs approval")
}

func TestSegmentSavedButNotReadAgain(t *testing.T) {
	tf := start(t)
	tf.on("PUT "+segmentURL+"?version=0", done)
	tf.on("PUT "+segmentURL+"?version=4", done)
	tf.on("GET "+segmentsURL, broken)
	s, problems := tf.create(segment, betaConfig)
	problems.say(t, "WARNING", "The version of the segment is not known")
	s.has(t, betaState)

	s, problems = tf.change(tf.stored(segment, betaState, "4"), with(betaConfig, obj{"name": "B"}))
	problems.say(t, "WARNING", "The version of the segment is not known")
	s.has(t, with(betaState, obj{"name": "B"}))
}

func TestSegmentDeleteRefusals(t *testing.T) {
	tf := start(t)
	s := tf.stored(segment, betaState, "1")
	tf.on("DELETE "+segmentURL, refusedWith(409, "in_use", "A flag uses it"))
	kept, problems := tf.destroy(s)
	problems.say(t, "Segment beta: A flag uses it")
	kept.has(t, betaState)

	tf.on("DELETE "+segmentURL, notFound)
	tf.on("GET /auth/me", everything)
	after, problems := tf.destroy(s)
	problems.none(t)
	after.has(t, nil)
}

func TestSegmentValidation(t *testing.T) {
	tf := start(t)
	tf.validate(segment, betaConfig).none(t)
	tf.validate(segment, with(betaConfig, obj{"conditions": list{}})).some(t)
	tf.validate(segment, with(betaConfig, obj{"match": "one"})).some(t)
	tf.validate(segment, with(betaConfig, obj{"conditions": list{obj{"operator": "is", "values": `[]`}}})).some(t)
}
