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
// Every flag and every evaluator is walked once, however they refer to each other.
func timeDependent(document []byte, invalid map[string]string) map[string]bool {
	var definition struct {
		Flags      map[string]json.RawMessage `json:"flags"`
		Evaluators map[string]any             `json:"$evaluators"`
	}
	// The engine has read the document. What cannot be read here has no targeting that counts.
	_ = json.Unmarshal(document, &definition)
	// Which evaluators read the time, by themselves or through one that they refer to.
	timed := map[string]bool{}
	referredBy := map[string][]string{}
	var found []string
	for name, evaluator := range definition.Evaluators {
		direct, references := reads(evaluator, nil)
		if direct {
			timed[name] = true
			found = append(found, name)
		}
		for _, reference := range references {
			referredBy[reference] = append(referredBy[reference], name)
		}
	}
	for len(found) > 0 {
		name := found[len(found)-1]
		found = found[:len(found)-1]
		for _, other := range referredBy[name] {
			if !timed[other] {
				timed[other] = true
				found = append(found, other)
			}
		}
	}
	result := map[string]bool{}
	for key, raw := range definition.Flags {
		var flag struct {
			Targeting any `json:"targeting"`
		}
		if _, broken := invalid[key]; broken || json.Unmarshal(raw, &flag) != nil {
			continue
		}
		direct, references := reads(flag.Targeting, nil)
		for _, reference := range references {
			direct = direct || timed[reference]
		}
		if direct {
			result[key] = true
		}
	}
	return result
}

// reads tells whether this targeting reads the time by itself, and collects the evaluators that it
// refers to.
func reads(node any, references []string) (bool, []string) {
	var direct bool
	switch n := node.(type) {
	case []any:
		for _, item := range n {
			if direct, references = reads(item, references); direct {
				return true, references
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
				if !fixedName(name) {
					return true, references
				}
				if isList && len(list) > 1 {
					if direct, references = reads(list[1:], references); direct {
						return true, references
					}
				}
				continue
			}
			if reference, ok := argument.(string); ok && operator == "$ref" {
				references = append(references, reference)
				continue
			}
			if !pureOperators[operator] {
				return true, references
			}
			if direct, references = reads(argument, references); direct {
				return true, references
			}
		}
	}
	return false, references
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
