package biatec

import (
	"container/list"
	"sync"
	"unicode/utf8"

	of "github.com/open-feature/go-sdk/openfeature"
)

const (
	defaultCacheSize = 1000
	// A longer context is rarely repeated, and would fill the memory.
	maxCacheKey   = 4096
	maxCacheDepth = 32
)

// CacheOptions turns the evaluation cache on.
type CacheOptions struct {
	// Max is how many answers are kept; the one that was not used the longest is dropped.
	// Nil is 1000, 0 keeps none.
	Max *int
}

type cacheEntry struct {
	key    string
	answer answer
}

// cache keeps answers until other flags are loaded.
type cache struct {
	mu      sync.Mutex
	max     int
	entries map[string]*list.Element
	order   *list.List
	// Counts the flushes, so that an answer of the flags before is not kept.
	generation uint64
}

func newCache(size int) *cache {
	return &cache{max: size, entries: map[string]*list.Element{}, order: list.New()}
}

// cacheKey is the text an answer is kept under, or false if the context cannot be written.
func cacheKey(kind of.Type, flag string, context map[string]any) (string, bool) {
	left := maxCacheKey
	if !fits(context, 1, &left) {
		return "", false
	}
	text, err := appendJSON(nil, context)
	if err != nil || utf8.RuneCount(text) > maxCacheKey {
		return "", false
	}
	key := appendString(appendString(nil, kind.String()), flag)
	return string(append(key, text...)), true
}

// fits walks no further than the limits, so that a large context costs little.
func fits(v any, depth int, left *int) bool {
	switch x := v.(type) {
	case string:
		*left -= len([]rune(x[:min(len(x), 4*maxCacheKey+4)])) + 2
	case map[string]any:
		if depth > maxCacheDepth {
			return false
		}
		*left -= 2
		for name, item := range x {
			*left -= len(name)/4 + 3
			if *left < 0 || !fits(item, depth+1, left) {
				return false
			}
		}
	case []any:
		if depth > maxCacheDepth {
			return false
		}
		*left -= 2
		for _, item := range x {
			if *left -= 1; *left < 0 || !fits(item, depth+1, left) {
				return false
			}
		}
	default:
		*left--
	}
	return *left >= 0
}

func (c *cache) get(key string) (answer, uint64, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	element, ok := c.entries[key]
	if !ok {
		return answer{}, c.generation, false
	}
	c.order.MoveToFront(element)
	kept := element.Value.(*cacheEntry).answer.copy()
	kept.reason = of.CachedReason
	return kept, c.generation, true
}

func (c *cache) set(key string, value answer, generation uint64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.max < 1 || generation != c.generation {
		return
	}
	if element, ok := c.entries[key]; ok {
		element.Value.(*cacheEntry).answer = value.copy()
		c.order.MoveToFront(element)
		return
	}
	if c.order.Len() >= c.max {
		oldest := c.order.Back()
		c.order.Remove(oldest)
		delete(c.entries, oldest.Value.(*cacheEntry).key)
	}
	c.entries[key] = c.order.PushFront(&cacheEntry{key, value.copy()})
}

func (c *cache) clear() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.generation++
	c.entries = map[string]*list.Element{}
	c.order.Init()
}
