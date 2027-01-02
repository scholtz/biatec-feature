package biatec

import (
	"context"
	"encoding/json"
	"os"
	"reflect"
	"slices"
	"testing"

	of "github.com/open-feature/go-sdk/openfeature"
)

type vectorFile struct {
	ABI    int `json:"abi"`
	Suites []struct {
		Name  string `json:"name"`
		Steps []map[string]json.RawMessage
	} `json:"suites"`
}

func read(t testing.TB, path string) []byte {
	t.Helper()
	text, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return text
}

// comparable makes an answer as the vectors describe it.
func comparable(t *testing.T, text []byte) any {
	t.Helper()
	var answer map[string]any
	if err := json.Unmarshal(text, &answer); err != nil {
		t.Fatalf("%v: %s", err, text)
	}
	delete(answer, "errorMessage")
	if failure, ok := answer["error"].(map[string]any); ok {
		return map[string]any{"error": failure["code"]}
	}
	if invalid, ok := answer["invalid"].(map[string]any); ok {
		names := []any{}
		for name := range invalid {
			names = append(names, name)
		}
		slices.SortFunc(names, func(a, b any) int { return slices.Compare([]byte(a.(string)), []byte(b.(string))) })
		answer["invalid"] = names
	}
	return answer
}

// The shared vectors of the module, byte for byte, through the instances of this host.
func TestEngineVectors(t *testing.T) {
	var file vectorFile
	if err := json.Unmarshal(read(t, "../engine-wasm/tests/vectors.json"), &file); err != nil {
		t.Fatal(err)
	}
	if file.ABI != abiVersion || len(file.Suites) == 0 {
		t.Fatalf("abi %d, %d suites", file.ABI, len(file.Suites))
	}
	steps := 0
	for _, suite := range file.Suites {
		instance, err := newInstance()
		if err != nil {
			t.Fatal(err)
		}
		for number, step := range suite.Steps {
			function, input := "", []byte(nil)
			for name, value := range step {
				switch name {
				case "load":
					function, input = "biatec_load", value
				case "evaluate":
					function, input = "biatec_evaluate", value
				case "loadText", "evaluateText":
					function = "biatec_load"
					if name == "evaluateText" {
						function = "biatec_evaluate"
					}
					var text string
					if err := json.Unmarshal(value, &text); err != nil {
						t.Fatal(err)
					}
					input = []byte(text)
				case "expect":
				default:
					t.Fatalf("%s: unknown step %s", suite.Name, name)
				}
			}
			answer, err := instance.call(function, input)
			if err != nil {
				t.Fatalf("%s step %d: %v", suite.Name, number, err)
			}
			var expected any
			if err := json.Unmarshal(step["expect"], &expected); err != nil {
				t.Fatal(err)
			}
			if got := comparable(t, answer); !reflect.DeepEqual(got, expected) {
				t.Errorf("%s step %d: got %s, want %s", suite.Name, number, answer, step["expect"])
			}
			steps++
		}
		instance.close()
	}
	t.Logf("%d suites, %d steps", len(file.Suites), steps)
}

// The cases of the reasons of the edge, through the provider.
func TestReasonVectors(t *testing.T) {
	var vectors struct {
		Definition json.RawMessage
		Cases      []struct {
			Flag    string
			Context map[string]any
			Expect  struct {
				Value   any
				Variant string
				Reason  of.Reason
			}
		}
	}
	if err := json.Unmarshal(read(t, "../engine/tests/reasons-vectors.json"), &vectors); err != nil {
		t.Fatal(err)
	}
	p := started(t, string(vectors.Definition))
	if len(vectors.Cases) == 0 {
		t.Fatal("no cases")
	}
	for _, c := range vectors.Cases {
		got := p.StringEvaluation(context.Background(), c.Flag, "fallback", of.FlattenedContext(c.Context))
		if got.Reason != c.Expect.Reason || got.Variant != c.Expect.Variant || (c.Expect.Value != nil && got.Value != c.Expect.Value) {
			t.Errorf("%s %v: got %v %q %s %v", c.Flag, c.Context, got.Value, got.Variant, got.Reason, got.Error())
		}
	}
}
