package biatec

import "encoding/json"

// Operators whose answer depends only on their arguments. `var` is looked at for what it reads.
var pureOperators = func() map[string]bool {
	m := map[string]bool{}
	for _, name := range []string{
		"var", "missing", "missing_some", "if", "==", "===", "!=", "!==", "!", "!!", "or", "and", ">", ">=", "<", "<=", "max", "min",
		"+", "-", "*", "/", "%", "map", "filter", "reduce", "all", "none", "some", "merge", "in", "cat", "substr", "log",
		"starts_with", "ends_with", "sem_ver", "fractional", "resolve",
	} {
		m[name] = true
	}
	return m
}()

// timeDependent tells the flags whose targeting may answer differently for the same context: it
// reads the time, a name that is only known when it runs, or uses an operator that is not known.
func timeDependent(document []byte) map[string]bool {
	var definition struct {
		Flags      map[string]json.RawMessage `json:"flags"`
		Evaluators map[string]any             `json:"$evaluators"`
	}
	result := map[string]bool{}
	// The engine has read the document. What cannot be read here has no targeting that counts.
	_ = json.Unmarshal(document, &definition)
	var timed func(node any, path map[string]bool) bool
	timed = func(node any, path map[string]bool) bool {
		switch n := node.(type) {
		case []any:
			for _, item := range n {
				if timed(item, path) {
					return true
				}
			}
		case map[string]any:
			for operator, argument := range n {
				if operator == "var" {
					name := argument
					list, isList := argument.([]any)
					if isList {
						name = nil
						if len(list) > 0 {
							name = list[0]
						}
					}
					if !fixedName(name) || (isList && len(list) > 1 && timed(list[1:], path)) {
						return true
					}
					continue
				}
				if reference, ok := argument.(string); ok && operator == "$ref" {
					evaluator, known := definition.Evaluators[reference]
					// A circle reads nothing by itself.
					if !known || path[reference] {
						continue
					}
					path[reference] = true
					found := timed(evaluator, path)
					delete(path, reference)
					if found {
						return true
					}
					continue
				}
				if !pureOperators[operator] || timed(argument, path) {
					return true
				}
			}
		}
		return false
	}
	for key, raw := range definition.Flags {
		var flag struct {
			Targeting any `json:"targeting"`
		}
		if json.Unmarshal(raw, &flag) == nil && timed(flag.Targeting, map[string]bool{}) {
			result[key] = true
		}
	}
	return result
}

// fixedName tells whether a `var` with this name can only read one thing that is not the time.
func fixedName(name any) bool {
	switch n := name.(type) {
	case float64:
		return true
	case string:
		return n != "" && (len(n) < 6 || n[:6] != "$flagd" || n == "$flagd.flagKey")
	}
	return false
}
