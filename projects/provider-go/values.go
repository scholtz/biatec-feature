package biatec

import (
	"bytes"
	"encoding/json"
	"errors"
	"math"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"
)

const (
	// The time format of date conditions, as ECMAScript writes it.
	isoTime = "2006-01-02T15:04:05.000Z"
	// A context deeper or larger than this cannot be evaluated; a circle reaches it.
	maxContextDepth = 64
	maxContextNodes = 1_000_000
)

var errContext = errors.New("the evaluation context is too deep or too large, or holds itself")

// normalizer makes a context into plain data: dates as ISO 8601 text, numbers that are not finite
// as null.
type normalizer struct {
	nodes int
	// Whether the result says everything that an evaluation could see, so that it can name a
	// cached answer.
	faithful bool
}

func (n *normalizer) value(v any, depth int) (any, error) {
	if n.nodes++; n.nodes > maxContextNodes || depth > maxContextDepth {
		return nil, errContext
	}
	switch x := v.(type) {
	case nil, bool, string, int, int8, int16, int32, int64, uint, uint8, uint16, uint32, uint64, json.Number:
		return x, nil
	case float64:
		return n.float(x), nil
	case float32:
		return n.float(float64(x)), nil
	case time.Time:
		return x.UTC().Format(isoTime), nil
	case *time.Time:
		if x == nil {
			return nil, nil
		}
		return x.UTC().Format(isoTime), nil
	case map[string]any:
		result := make(map[string]any, len(x))
		for name, item := range x {
			converted, err := n.value(item, depth+1)
			if err != nil {
				return nil, err
			}
			result[name] = converted
		}
		return result, nil
	case []any:
		result := make([]any, len(x))
		for i, item := range x {
			converted, err := n.value(item, depth+1)
			if err != nil {
				return nil, err
			}
			result[i] = converted
		}
		return result, nil
	}
	return n.other(reflect.ValueOf(v), depth)
}

func (n *normalizer) float(x float64) any {
	if math.IsNaN(x) || math.IsInf(x, 0) {
		n.faithful = false
		return nil
	}
	return x
}

// other handles types of the application: typed maps and lists, and what only encoding/json knows.
func (n *normalizer) other(v reflect.Value, depth int) (any, error) {
	if _, ok := v.Interface().(json.Marshaler); !ok {
		switch {
		case v.Kind() == reflect.Map && v.Type().Key().Kind() == reflect.String:
			result := make(map[string]any, v.Len())
			for i := v.MapRange(); i.Next(); {
				converted, err := n.value(i.Value().Interface(), depth+1)
				if err != nil {
					return nil, err
				}
				result[i.Key().String()] = converted
			}
			return result, nil
		case (v.Kind() == reflect.Slice || v.Kind() == reflect.Array) && v.Type().Elem().Kind() != reflect.Uint8:
			result := make([]any, v.Len())
			for i := range result {
				converted, err := n.value(v.Index(i).Interface(), depth+1)
				if err != nil {
					return nil, err
				}
				result[i] = converted
			}
			return result, nil
		}
	}
	n.faithful = false
	switch v.Kind() {
	case reflect.Func, reflect.Chan, reflect.UnsafePointer, reflect.Complex64, reflect.Complex128:
		return nil, nil
	}
	text, err := json.Marshal(v.Interface())
	if err != nil {
		return nil, err
	}
	return json.RawMessage(text), nil
}

// appendString writes a string as ECMAScript JSON.stringify does: encoding/json escapes more.
func appendString(b []byte, s string) []byte {
	const hex = "0123456789abcdef"
	b = append(b, '"')
	for i := 0; i < len(s); {
		c := s[i]
		if c < utf8.RuneSelf {
			switch c {
			case '"', '\\':
				b = append(b, '\\', c)
			case '\b':
				b = append(b, '\\', 'b')
			case '\t':
				b = append(b, '\\', 't')
			case '\n':
				b = append(b, '\\', 'n')
			case '\f':
				b = append(b, '\\', 'f')
			case '\r':
				b = append(b, '\\', 'r')
			default:
				if c < 0x20 {
					b = append(b, '\\', 'u', '0', '0', hex[c>>4], hex[c&15])
				} else {
					b = append(b, c)
				}
			}
			i++
			continue
		}
		// Half of a surrogate pair, as a string from UTF-16 may hold it.
		if c == 0xed && i+2 < len(s) && s[i+1] >= 0xa0 && s[i+1] <= 0xbf && s[i+2]&0xc0 == 0x80 {
			r := 0xd000 | int(s[i+1]&0x3f)<<6 | int(s[i+2]&0x3f)
			b = append(b, '\\', 'u', hex[r>>12], hex[r>>8&15], hex[r>>4&15], hex[r&15])
			i += 3
			continue
		}
		r, size := utf8.DecodeRuneInString(s[i:])
		b = utf8.AppendRune(b, r)
		i += size
	}
	return append(b, '"')
}

// appendJSON writes plain data as compact JSON with the names of maps sorted.
func appendJSON(b []byte, v any) ([]byte, error) {
	switch x := v.(type) {
	case nil:
		return append(b, "null"...), nil
	case bool:
		return strconv.AppendBool(b, x), nil
	case string:
		return appendString(b, x), nil
	case int64:
		return strconv.AppendInt(b, x, 10), nil
	case map[string]any:
		names := make([]string, 0, len(x))
		for name := range x {
			names = append(names, name)
		}
		slices.Sort(names)
		b = append(b, '{')
		for i, name := range names {
			if i > 0 {
				b = append(b, ',')
			}
			b = append(appendString(b, name), ':')
			var err error
			if b, err = appendJSON(b, x[name]); err != nil {
				return nil, err
			}
		}
		return append(b, '}'), nil
	case []any:
		b = append(b, '[')
		for i, item := range x {
			if i > 0 {
				b = append(b, ',')
			}
			var err error
			if b, err = appendJSON(b, item); err != nil {
				return nil, err
			}
		}
		return append(b, ']'), nil
	}
	text, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	return append(b, text...), nil
}

// trimKey removes what ECMAScript String.prototype.trim removes, and nothing else.
func trimKey(s string) string {
	return strings.TrimFunc(s, func(r rune) bool {
		switch {
		case r >= 0x9 && r <= 0xd, r >= 0x2000 && r <= 0x200a:
			return true
		}
		switch r {
		case 0x20, 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff:
			return true
		}
		return false
	})
}

// decode reads JSON with numbers kept as they are written.
func decode(text []byte, into any) error {
	d := json.NewDecoder(bytes.NewReader(text))
	d.UseNumber()
	return d.Decode(into)
}

// plain turns the numbers of a decoded value into Go numbers. Numbers of a structure are float64,
// as encoding/json gives them, except for whole numbers that a float64 cannot hold.
func plain(v any, integers bool) any {
	switch x := v.(type) {
	case json.Number:
		if i, err := strconv.ParseInt(string(x), 10, 64); err == nil && (integers || i > 1<<53 || i < -(1<<53)) {
			return i
		}
		f, _ := strconv.ParseFloat(string(x), 64)
		return f
	case map[string]any:
		for name, item := range x {
			x[name] = plain(item, integers)
		}
	case []any:
		for i, item := range x {
			x[i] = plain(item, integers)
		}
	}
	return v
}

// clone copies the maps and lists of a value, so that the application cannot change what is kept.
func clone(v any) any {
	switch x := v.(type) {
	case map[string]any:
		result := make(map[string]any, len(x))
		for name, item := range x {
			result[name] = clone(item)
		}
		return result
	case []any:
		result := make([]any, len(x))
		for i, item := range x {
			result[i] = clone(item)
		}
		return result
	}
	return v
}
