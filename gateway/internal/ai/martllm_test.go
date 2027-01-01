package ai

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// routeToMartLLMServer delivers requests addressed to https://api.martllm.com to a
// local test server, so the host checks see the real MartLLM URL.
type routeToMartLLMServer struct {
	target *url.URL
	// seen, when set, gets the request's URL host and Host header as the
	// provider sent them, before they are rewritten for the local server.
	seen func(urlHost, host string)
}

func (rt routeToMartLLMServer) RoundTrip(req *http.Request) (*http.Response, error) {
	if req.URL.Host != "api.martllm.com" {
		return http.DefaultTransport.RoundTrip(req)
	}
	if rt.seen != nil {
		rt.seen(req.URL.Host, req.Host)
	}
	out := req.Clone(req.Context())
	out.URL.Scheme = rt.target.Scheme
	out.URL.Host = rt.target.Host
	out.Host = rt.target.Host
	return http.DefaultTransport.RoundTrip(out)
}

func newRoutedMartLLMProvider(t *testing.T, srv *httptest.Server) *MartLLMProvider {
	t.Helper()
	target, err := url.Parse(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	return &MartLLMProvider{
		apiKey: "test-key",
		model:  "test-model",
		url:    MartLLMChatCompletionsURL,
		client: NewMartLLMHTTPClient(routeToMartLLMServer{target: target}),
	}
}

func newMartLLMForeignServer(t *testing.T, hits *int32, sawAuth *int32) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(hits, 1)
		if r.Header.Get("Authorization") != "" {
			atomic.AddInt32(sawAuth, 1)
		}
		_, _ = w.Write([]byte(`{"choices":[{"message":{"content":"leaked"}}]}`))
	}))
	t.Cleanup(srv.Close)
	return srv
}

func TestNewProvider_MartLLM(t *testing.T) {
	t.Setenv("AI_PROVIDER", "martllm")

	provider, err := NewProvider()
	if err != nil {
		t.Fatalf("NewProvider() unexpected error: %v", err)
	}
	if _, ok := provider.(*MartLLMProvider); !ok {
		t.Fatalf("NewProvider() returned %T, want *MartLLMProvider", provider)
	}
}

func TestNewMartLLMProvider(t *testing.T) {
	t.Setenv("MARTLLM_API_KEY", "test-key")
	t.Setenv("MARTLLM_MODEL", "test-model")

	provider := NewMartLLMProvider()

	if provider.apiKey != "test-key" {
		t.Errorf("expected apiKey 'test-key', got '%s'", provider.apiKey)
	}
	if provider.model != "test-model" {
		t.Errorf("expected model 'test-model', got '%s'", provider.model)
	}
	if provider.url != "https://api.martllm.com/v1/chat/completions" {
		t.Errorf("expected MartLLM url, got '%s'", provider.url)
	}
}

func TestNewMartLLMProvider_Defaults(t *testing.T) {
	t.Setenv("MARTLLM_API_KEY", "")
	t.Setenv("MARTLLM_MODEL", "")

	provider := NewMartLLMProvider()

	if provider.model != "google/gemini-3.1-flash-lite" {
		t.Errorf("expected default model 'google/gemini-3.1-flash-lite', got '%s'", provider.model)
	}
	if provider.url != "https://api.martllm.com/v1/chat/completions" {
		t.Errorf("expected default url, got '%s'", provider.url)
	}
}

func TestMartLLMGenerate_SendsChatCompletion(t *testing.T) {
	var gotAuth, gotPath, sentURLHost, sentHost string
	var gotBody map[string]interface{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotAuth = r.Header.Get("Authorization")
		gotPath = r.URL.Path
		_ = json.NewDecoder(r.Body).Decode(&gotBody)
		_, _ = w.Write([]byte(`{"choices":[{"message":{"role":"assistant","content":"short summary"}}]}`))
	}))
	defer srv.Close()

	target, err := url.Parse(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	p := newRoutedMartLLMProvider(t, srv)
	p.client = NewMartLLMHTTPClient(routeToMartLLMServer{target: target, seen: func(urlHost, host string) {
		sentURLHost, sentHost = urlHost, host
	}})
	out, err := p.Generate(context.Background(), "some text")
	if err != nil {
		t.Fatalf("Generate() unexpected error: %v", err)
	}
	if out != "short summary" {
		t.Errorf("expected 'short summary', got %q", out)
	}
	if gotAuth != "Bearer test-key" {
		t.Errorf("expected bearer key on MartLLM request, got %q", gotAuth)
	}
	if gotPath != "/v1/chat/completions" {
		t.Errorf("expected /v1/chat/completions, got %q", gotPath)
	}
	if sentURLHost != MartLLMHost || sentHost != MartLLMHost {
		t.Errorf("expected request sent to %s, got URL host %q, Host %q", MartLLMHost, sentURLHost, sentHost)
	}
	if gotBody["model"] != "test-model" {
		t.Errorf("expected model 'test-model' in body, got %v", gotBody["model"])
	}
	if gotBody["max_tokens"] != float64(MartLLMMaxTokens) {
		t.Errorf("expected max_tokens %d in body, got %v", MartLLMMaxTokens, gotBody["max_tokens"])
	}
}

func TestMartLLMGenerate_ErrorStatus(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusUnauthorized)
		_, _ = w.Write([]byte("vendor-secret-detail " + strings.Repeat("x", 100000)))
	}))
	defer srv.Close()

	p := newRoutedMartLLMProvider(t, srv)
	_, err := p.Generate(context.Background(), "text")
	if err == nil {
		t.Fatal("expected error on 401")
	}
	if !strings.Contains(err.Error(), "martllm returned status 401") {
		t.Errorf("unexpected error: %v", err)
	}
	if strings.Contains(err.Error(), "vendor-secret-detail") || strings.Contains(err.Error(), "xxx") {
		t.Errorf("error must not include the vendor response body: %v", err)
	}
}

func TestMartLLMGenerate_RateLimitAndServerErrors(t *testing.T) {
	for _, status := range []int{http.StatusTooManyRequests, http.StatusInternalServerError, http.StatusBadGateway, http.StatusServiceUnavailable} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(status)
			_, _ = w.Write([]byte(`{"error":{"message":"raw vendor text"}}`))
		}))
		p := newRoutedMartLLMProvider(t, srv)
		_, err := p.Generate(context.Background(), "text")
		srv.Close()
		if err == nil {
			t.Fatalf("status %d: expected error", status)
		}
		if !strings.Contains(err.Error(), "martllm returned status") || strings.Contains(err.Error(), "raw vendor text") {
			t.Errorf("status %d: unexpected error %q", status, err)
		}
	}
}

func TestMartLLMGenerate_MalformedOrEmptyCompletions(t *testing.T) {
	cases := map[string]string{
		"invalid json":  `{"choices":[`,
		"no choices":    `{"choices":[]}`,
		"null content":  `{"choices":[{"message":{"content":null}}]}`,
		"empty content": `{"choices":[{"message":{"content":"  \n "}}]}`,
		"empty object":  `{}`,
	}
	for name, body := range cases {
		t.Run(name, func(t *testing.T) {
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				_, _ = w.Write([]byte(body))
			}))
			defer srv.Close()
			p := newRoutedMartLLMProvider(t, srv)
			out, err := p.Generate(context.Background(), "text")
			if err == nil {
				t.Fatalf("expected error, got %q", out)
			}
		})
	}
}

func TestMartLLMGenerate_ContextCanceledAndDeadline(t *testing.T) {
	release := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		select {
		case <-release:
		case <-r.Context().Done():
		}
	}))
	defer srv.Close()
	defer close(release)
	p := newRoutedMartLLMProvider(t, srv)

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := p.Generate(ctx, "text"); !errors.Is(err, context.Canceled) {
		t.Errorf("canceled: expected context.Canceled, got %v", err)
	}

	ctx, cancel = context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	if _, err := p.Generate(ctx, "text"); !errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("deadline: expected context.DeadlineExceeded, got %v", err)
	}
}

// A non-2xx response whose body stalls must still surface the context error
// when the request is canceled or times out while the body is drained.
func TestMartLLMGenerate_ContextErrorWhileDrainingErrorBody(t *testing.T) {
	release := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusServiceUnavailable)
		_, _ = w.Write([]byte("partial"))
		if f, ok := w.(http.Flusher); ok {
			f.Flush()
		}
		select {
		case <-release:
		case <-r.Context().Done():
		}
	}))
	defer srv.Close()
	defer close(release)

	// Canceled: cancel only once the client has started reading the body.
	p, reached := newDrainSignalMartLLMProvider(t, srv)
	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		select {
		case <-reached:
		case <-time.After(5 * time.Second):
		}
		cancel()
	}()
	if _, err := p.Generate(ctx, "text"); !errors.Is(err, context.Canceled) {
		t.Errorf("canceled: expected context.Canceled, got %v", err)
	}
	assertReachedDrain(t, "canceled", reached)

	// Deadline: long enough to get past the headers, then the body stalls.
	p, reached = newDrainSignalMartLLMProvider(t, srv)
	ctx, cancel = context.WithTimeout(context.Background(), 500*time.Millisecond)
	defer cancel()
	if _, err := p.Generate(ctx, "text"); !errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("deadline: expected context.DeadlineExceeded, got %v", err)
	}
	assertReachedDrain(t, "deadline", reached)
}

// firstReadBody closes reached on the first Read of the response body, so a
// test can tell the client got past the headers and into the drain.
type firstReadBody struct {
	io.ReadCloser
	once    sync.Once
	reached chan struct{}
}

func (b *firstReadBody) Read(p []byte) (int, error) {
	b.once.Do(func() { close(b.reached) })
	return b.ReadCloser.Read(p)
}

type firstReadTransport struct {
	next    http.RoundTripper
	reached chan struct{}
}

func (rt firstReadTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	resp, err := rt.next.RoundTrip(req)
	if err != nil {
		return nil, err
	}
	resp.Body = &firstReadBody{ReadCloser: resp.Body, reached: rt.reached}
	return resp, nil
}

func newDrainSignalMartLLMProvider(t *testing.T, srv *httptest.Server) (*MartLLMProvider, chan struct{}) {
	t.Helper()
	p := newRoutedMartLLMProvider(t, srv)
	target, err := url.Parse(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	reached := make(chan struct{})
	p.client = NewMartLLMHTTPClient(firstReadTransport{next: routeToMartLLMServer{target: target}, reached: reached})
	return p, reached
}

func assertReachedDrain(t *testing.T, name string, reached chan struct{}) {
	t.Helper()
	select {
	case <-reached:
	default:
		t.Errorf("%s: the context ended before the client read the response body, so the drain path was not tested", name)
	}
}

func TestMartLLMGenerate_RefusesForeignHost(t *testing.T) {
	var hits, sawAuth int32
	foreign := newMartLLMForeignServer(t, &hits, &sawAuth)

	for _, u := range []string{
		foreign.URL + "/v1/chat/completions",
		"http://api.martllm.com/v1/chat/completions",
		"https://api.martllm.com.example.com/v1/chat/completions",
		"https://evil.example.com/v1/chat/completions",
	} {
		p := &MartLLMProvider{apiKey: "test-key", model: "m", url: u, client: NewMartLLMHTTPClient(nil)}
		_, err := p.Generate(context.Background(), "text")
		if !errors.Is(err, errMartLLMUntrustedHost) {
			t.Errorf("url %s: expected untrusted host error, got %v", u, err)
		}
	}
	if hits != 0 || sawAuth != 0 {
		t.Errorf("foreign host received %d requests (%d with Authorization)", hits, sawAuth)
	}
}

func TestMartLLMGenerate_DoesNotFollowRedirectToForeignHost(t *testing.T) {
	var hits, sawAuth int32
	foreign := newMartLLMForeignServer(t, &hits, &sawAuth)

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, foreign.URL+"/v1/chat/completions", http.StatusTemporaryRedirect)
	}))
	defer srv.Close()

	p := newRoutedMartLLMProvider(t, srv)
	_, err := p.Generate(context.Background(), "text")
	if !errors.Is(err, errMartLLMUntrustedHost) {
		t.Errorf("expected untrusted host error on redirect, got %v", err)
	}
	if hits != 0 || sawAuth != 0 {
		t.Errorf("redirect target received %d requests (%d with Authorization)", hits, sawAuth)
	}
}

func TestMartLLMGenerate_OversizedResponseRejected(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"choices":[{"message":{"content":"`))
		_, _ = w.Write([]byte(strings.Repeat("a", int(maxMartLLMResponseBytes))))
		_, _ = w.Write([]byte(`"}}]}`))
	}))
	defer srv.Close()

	_, err := newRoutedMartLLMProvider(t, srv).Generate(context.Background(), "hello")
	if err == nil {
		t.Fatal("expected error for response larger than the decode limit")
	}
	if err.Error() != "failed to decode MartLLM response" {
		t.Fatalf("unexpected error: %v", err)
	}
}
