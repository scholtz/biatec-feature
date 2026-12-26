package provider

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/diag"

	"github.com/scholtz/biatec-feature/projects/terraform-provider/internal/api"
)

func explained(err error) string {
	var diagnostics diag.Diagnostics
	refused(&diagnostics, "Flag f", err)
	return diagnostics[0].Summary() + " " + diagnostics[0].Detail()
}

func TestRefusalsAreExplained(t *testing.T) {
	for name, test := range map[string]struct {
		err  error
		want string
	}{
		"approval": {&api.Error{Status: 409, Code: "approval_required", Message: "Needs approval"}, "does not open a change request"},
		"outdated": {&api.Error{Status: 409, Code: "conflict", Message: "Changed", Outdated: true}, "Run the plan again"},
		"other":    {&api.Error{Status: 422, Code: "invalid", Message: "No such variant"}, "No such variant"},
	} {
		if got := explained(test.err); !strings.Contains(got, test.want) {
			t.Errorf("%s: %q does not say %q", name, got, test.want)
		}
	}
}

func TestAVersionThatSomebodyElseHasPassedIsNotAdopted(t *testing.T) {
	// We sent 4 and made 5. The server is at 7: two changes of others are in between.
	if got := written("?version=4", 7); got != 5 {
		t.Fatal(got)
	}
	if got := written("?version=4", 5); got != 5 {
		t.Fatal(got)
	}
	// Nothing was changed.
	if got := written("?version=4", 4); got != 4 {
		t.Fatal(got)
	}
}

func TestServeIsOneOfThree(t *testing.T) {
	for _, text := range []string{`{"variant":"on"}`, `{"variant":null}`, `{"split":[{"variant":"a","weight":100000}],"bucket_by":"x"}`} {
		var serve serveJSON
		if err := serve.UnmarshalJSON([]byte(text)); err != nil {
			t.Fatal(err)
		}
		back, err := serve.MarshalJSON()
		var a, b any
		if err != nil || json.Unmarshal([]byte(text), &a) != nil || json.Unmarshal(back, &b) != nil || !reflect.DeepEqual(a, b) {
			t.Errorf("%s becomes %s, %v", text, back, err)
		}
		if again := serveFrom(serve).json(); func() string { b, _ := again.MarshalJSON(); return string(b) }() != string(back) {
			t.Errorf("%s changes in the model", text)
		}
	}
}
