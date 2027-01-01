package main

import (
	"crypto/sha256"
	"encoding/hex"
	"strings"
	"testing"
)

func TestCacheKey(t *testing.T) {
	tests := []struct {
		name string
		text string
	}{
		{"Simple Text", "Hello World"},
		{"Long Text", strings.Repeat("a", 1000)},
		{"Special Chars", "!@#$%^&*()"},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			model := "z-ai/glm-4.5-air:free"
			key1 := getCacheKey(tt.text, "openrouter", model)
			key2 := getCacheKey(tt.text, "openrouter", model)

			// 1. Deterministic
			if key1 != key2 {
				t.Errorf("getCacheKey not deterministic: %s != %s", key1, key2)
			}

			// 2. Format
			if !strings.HasPrefix(key1, "ai:summary:") {
				t.Errorf("Key missing prefix: %s", key1)
			}

			// 3. Length (prefix + 64 hex chars)
			expectedLen := len("ai:summary:") + 64
			if len(key1) != expectedLen {
				t.Errorf("Key length wrong: got %d, want %d", len(key1), expectedLen)
			}
		})
	}
}

func TestCacheKeyUniqueForDifferentInputs(t *testing.T) {
	// Verify that different inputs produce different cache keys
	model := "z-ai/glm-4.5-air:free"
	k1 := getCacheKey("abc", "openrouter", model)
	k2 := getCacheKey("abd", "openrouter", model)
	if k1 == k2 {
		t.Error("Different inputs produced same cache key")
	}
}

// Manual helper to verify SHA logic matches spec
func TestCacheKeySpec(t *testing.T) {
	text := "test"
	model := "z-ai/glm-4.5-air:free"
	provider := "openrouter"
	combined := `["v2","openrouter","z-ai/glm-4.5-air:free","test"]`
	hash := sha256.Sum256([]byte(combined))
	expected := "ai:summary:" + hex.EncodeToString(hash[:])
	actual := getCacheKey(text, provider, model)
	if actual != expected {
		t.Errorf("Spec mismatch: got %s want %s", actual, expected)
	}
}

// The same model ID served by different providers must never share a cache
// entry, and v2 field encoding must not let values shift between fields.
func TestCacheKeySeparatesProvidersWithSameModel(t *testing.T) {
	const text = "same text"
	const model = "shared/model-id"
	keys := map[string]string{}
	for _, provider := range []string{"openrouter", "ollama", "aimlapi", "martllm"} {
		key := getCacheKey(text, provider, model)
		if other, dup := keys[key]; dup {
			t.Fatalf("providers %q and %q share cache key %s", other, provider, key)
		}
		keys[key] = provider
	}

	// Under v1-style "a:b:c" joining these would collide.
	if getCacheKey("x", "openrouter", "a:b") == getCacheKey("x", "openrouter:a", "b") {
		t.Error("provider/model boundary is ambiguous")
	}
	if getCacheKey("t:m", "p", "") == getCacheKey("t", "p", "m") {
		t.Error("text/model boundary is ambiguous")
	}
}

func TestActiveCacheProviderDefaultsToOpenRouter(t *testing.T) {
	t.Setenv("AI_PROVIDER", "")
	if got := activeCacheProvider(); got != "openrouter" {
		t.Errorf("default provider = %q, want openrouter", got)
	}
	t.Setenv("AI_PROVIDER", "aimlapi")
	if got := activeCacheProvider(); got != "aimlapi" {
		t.Errorf("provider = %q, want aimlapi", got)
	}
}
