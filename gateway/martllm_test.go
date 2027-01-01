package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"

	"gateway/internal/ai"

	"github.com/gin-gonic/gin"
	"github.com/stretchr/testify/require"
)

// routeToMartLLMServer delivers requests addressed to https://api.martllm.com to a
// local test server, so the host checks see the real MartLLM URL.
type routeToMartLLMServer struct {
	target *url.URL
}

func (rt routeToMartLLMServer) RoundTrip(req *http.Request) (*http.Response, error) {
	if req.URL.Host != "api.martllm.com" {
		return http.DefaultTransport.RoundTrip(req)
	}
	out := req.Clone(req.Context())
	out.URL.Scheme = rt.target.Scheme
	out.URL.Host = rt.target.Host
	out.Host = rt.target.Host
	return http.DefaultTransport.RoundTrip(out)
}

func TestValidateConfig_MartLLMRequiresKey(t *testing.T) {
	t.Setenv("AI_PROVIDER", "martllm")
	t.Setenv("MARTLLM_API_KEY", "")
	t.Setenv("OPENROUTER_API_KEY", "")
	t.Setenv("SERVER_WALLET_PRIVATE_KEY", "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
	t.Setenv("VERIFIER_URL", "http://127.0.0.1:3002")
	t.Setenv("CACHE_ENABLED", "false")
	t.Setenv("RECEIPT_STORE", "memory")

	err := validateConfig()
	require.Error(t, err)
	require.Contains(t, err.Error(), "MARTLLM_API_KEY")
	require.NotContains(t, err.Error(), "OPENROUTER_API_KEY")

	t.Setenv("MARTLLM_API_KEY", "test-key")
	require.NoError(t, validateConfig())
}

func TestHandleReadyz_MartLLMProviderUsesMartLLMHealth(t *testing.T) {
	gin.SetMode(gin.TestMode)
	t.Setenv("AI_PROVIDER", "martllm")
	t.Setenv("MARTLLM_API_KEY", "test-key")
	t.Setenv("RECEIPT_STORE", "memory")
	t.Setenv("CACHE_ENABLED", "false")

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/models" || r.Header.Get("Authorization") != "Bearer test-key" {
			http.NotFound(w, r)
			return
		}
		_, _ = w.Write([]byte(`{"data":[]}`))
	}))
	defer srv.Close()
	target, _ := url.Parse(srv.URL)

	origVerifier := checkVerifierHealth
	origOpenRouter := checkOpenRouterHealth
	origClient := martllmHealthClient
	defer func() {
		checkVerifierHealth = origVerifier
		checkOpenRouterHealth = origOpenRouter
		martllmHealthClient = origClient
	}()
	checkVerifierHealth = func() string { return "ok" }
	checkOpenRouterHealth = func() string { return "unconfigured" }
	martllmHealthClient = ai.NewMartLLMHTTPClient(routeToMartLLMServer{target: target})

	r := gin.Default()
	r.GET("/readyz", handleReadyz)
	w := httptest.NewRecorder()
	req, _ := http.NewRequest(http.MethodGet, "/readyz", nil)
	r.ServeHTTP(w, req)

	require.Equal(t, http.StatusOK, w.Code)
	var response map[string]interface{}
	require.NoError(t, json.Unmarshal(w.Body.Bytes(), &response))
	checks := response["checks"].(map[string]interface{})
	require.Equal(t, "ok", checks["martllm"])
	require.NotContains(t, checks, "openrouter")
	aiProvider := checks["ai_provider"].(map[string]interface{})
	require.Equal(t, "martllm", aiProvider["provider"])
}

func TestCheckMartLLMHealth_DoesNotFollowRedirectToForeignHost(t *testing.T) {
	t.Setenv("MARTLLM_API_KEY", "test-key")

	var foreignAuth []string
	foreign := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		foreignAuth = append(foreignAuth, r.Header.Get("Authorization"))
		_, _ = w.Write([]byte(`{"data":[]}`))
	}))
	defer foreign.Close()

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, foreign.URL+"/v1/models", http.StatusFound)
	}))
	defer srv.Close()
	target, _ := url.Parse(srv.URL)

	origClient := martllmHealthClient
	defer func() { martllmHealthClient = origClient }()
	martllmHealthClient = ai.NewMartLLMHTTPClient(routeToMartLLMServer{target: target})

	require.Equal(t, "unreachable", checkMartLLMHealth())
	require.Empty(t, foreignAuth, "redirect target must not be contacted")
}

func TestCheckMartLLMHealth_Unconfigured(t *testing.T) {
	t.Setenv("MARTLLM_API_KEY", "")
	require.Equal(t, "unconfigured", checkMartLLMHealth())
}

func TestActiveCacheModel_MartLLM(t *testing.T) {
	t.Setenv("OPENROUTER_MODEL", "openrouter-model")

	t.Setenv("AI_PROVIDER", "martllm")
	t.Setenv("MARTLLM_MODEL", "")
	require.Equal(t, ai.MartLLMDefaultModel, activeCacheModel())

	t.Setenv("MARTLLM_MODEL", "custom/model")
	require.Equal(t, "custom/model", activeCacheModel())

	// Other providers are unchanged.
	t.Setenv("AI_PROVIDER", "")
	require.Equal(t, "openrouter-model", activeCacheModel())
}

func TestHandleReadyz_MartLLMDegraded(t *testing.T) {
	gin.SetMode(gin.TestMode)
	t.Setenv("AI_PROVIDER", "martllm")
	t.Setenv("MARTLLM_API_KEY", "test-key")
	t.Setenv("RECEIPT_STORE", "memory")
	t.Setenv("CACHE_ENABLED", "false")

	for _, status := range []int{http.StatusUnauthorized, http.StatusTooManyRequests, http.StatusServiceUnavailable} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(status)
		}))
		target, _ := url.Parse(srv.URL)

		origVerifier := checkVerifierHealth
		origClient := martllmHealthClient
		checkVerifierHealth = func() string { return "ok" }
		martllmHealthClient = ai.NewMartLLMHTTPClient(routeToMartLLMServer{target: target})

		r := gin.New()
		r.GET("/readyz", handleReadyz)
		w := httptest.NewRecorder()
		req, _ := http.NewRequest(http.MethodGet, "/readyz", nil)
		r.ServeHTTP(w, req)

		checkVerifierHealth = origVerifier
		martllmHealthClient = origClient
		srv.Close()

		require.Equal(t, http.StatusServiceUnavailable, w.Code, "upstream status %d", status)
		var response map[string]interface{}
		require.NoError(t, json.Unmarshal(w.Body.Bytes(), &response))
		checks := response["checks"].(map[string]interface{})
		require.Equal(t, "degraded", checks["martllm"], "upstream status %d", status)
	}
}
