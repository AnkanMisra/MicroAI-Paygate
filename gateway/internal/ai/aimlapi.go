package ai

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"strings"
)

const (
	// AIMLAPIHost is the only host the AI/ML API key is ever sent to.
	AIMLAPIHost = "api.aimlapi.com"
	// AIMLAPIChatCompletionsURL is the OpenAI-compatible chat completions endpoint.
	AIMLAPIChatCompletionsURL = "https://" + AIMLAPIHost + "/v1/chat/completions"
	// AIMLAPIModelsURL lists available models. It does not require a key, so
	// a 200 from it only shows the API is reachable.
	AIMLAPIModelsURL = "https://" + AIMLAPIHost + "/v1/models"
	// AIMLAPIDefaultModel is used when AIMLAPI_MODEL is not set.
	AIMLAPIDefaultModel = "google/gemini-3.5-flash-lite"
	// AIMLAPIMaxTokens caps each completion. The gateway only asks for a
	// two-sentence summary, so this bounds per-request usage on the
	// operator's account without truncating normal answers.
	AIMLAPIMaxTokens = 512

	// maxAIMLAPIResponseBytes bounds how much of a successful response body
	// is decoded. A 512-token completion is far below this.
	maxAIMLAPIResponseBytes int64 = 1 << 20
)

var errAIMLAPIUntrustedHost = errors.New("aimlapi: refusing to send API key to a host other than " + AIMLAPIHost)

// AIMLAPIProvider implements the Provider interface for AI/ML API
// (https://aimlapi.com), an OpenAI-compatible chat completions API.
//
// Unlike the OpenRouter provider, the endpoint is not configurable through
// the environment: the bearer key is only ever sent to https://api.aimlapi.com
// and redirects to any other host are not followed.
type AIMLAPIProvider struct {
	apiKey string
	model  string
	url    string
	client *http.Client
}

// NewAIMLAPIProvider creates a new AI/ML API provider instance from
// AIMLAPI_API_KEY and AIMLAPI_MODEL.
func NewAIMLAPIProvider() *AIMLAPIProvider {
	model := os.Getenv("AIMLAPI_MODEL")
	if model == "" {
		model = AIMLAPIDefaultModel
	}

	return &AIMLAPIProvider{
		apiKey: os.Getenv("AIMLAPI_API_KEY"),
		model:  model,
		url:    AIMLAPIChatCompletionsURL,
		client: NewAIMLAPIHTTPClient(nil),
	}
}

// NewAIMLAPIHTTPClient returns an HTTP client that only talks HTTPS to
// api.aimlapi.com: requests to any other host, including redirect targets,
// fail before they are sent. A nil transport uses http.DefaultTransport.
func NewAIMLAPIHTTPClient(transport http.RoundTripper) *http.Client {
	if transport == nil {
		transport = http.DefaultTransport
	}
	return &http.Client{
		Transport: aimlapiHostGuard{next: transport},
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if !IsAIMLAPIURL(req) {
				return errAIMLAPIUntrustedHost
			}
			if len(via) >= 10 {
				return errors.New("aimlapi: stopped after 10 redirects")
			}
			return nil
		},
	}
}

// IsAIMLAPIURL reports whether req targets https://api.aimlapi.com exactly.
func IsAIMLAPIURL(req *http.Request) bool {
	return req.URL != nil && req.URL.Scheme == "https" && req.URL.Host == AIMLAPIHost
}

type aimlapiHostGuard struct {
	next http.RoundTripper
}

func (g aimlapiHostGuard) RoundTrip(req *http.Request) (*http.Response, error) {
	if !IsAIMLAPIURL(req) {
		return nil, errAIMLAPIUntrustedHost
	}
	return g.next.RoundTrip(req)
}

// Generate sends a prompt to AI/ML API and returns the response
func (p *AIMLAPIProvider) Generate(ctx context.Context, text string) (string, error) {
	prompt := fmt.Sprintf("Summarize this text in 2 sentences: %s", text)

	reqBody, _ := json.Marshal(map[string]interface{}{
		"model": p.model,
		"messages": []map[string]string{
			{"role": "user", "content": prompt},
		},
		"max_tokens": AIMLAPIMaxTokens,
	})

	req, err := http.NewRequestWithContext(ctx, http.MethodPost, p.url, bytes.NewBuffer(reqBody))
	if err != nil {
		return "", fmt.Errorf("failed to create AI/ML API request: %w", err)
	}
	if !IsAIMLAPIURL(req) {
		return "", errAIMLAPIUntrustedHost
	}
	req.Header.Set("Authorization", "Bearer "+p.apiKey)
	req.Header.Set("Content-Type", "application/json")

	client := p.client
	if client == nil {
		client = NewAIMLAPIHTTPClient(nil)
	}
	resp, err := client.Do(req)
	if err != nil {
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		return "", err
	}
	defer resp.Body.Close()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		// Drain a bounded amount so the connection can be reused, but never
		// surface the vendor body: it may echo request data or account details.
		_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, maxErrorResponseBytes))
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		return "", fmt.Errorf("aimlapi returned status %d", resp.StatusCode)
	}

	var result struct {
		Choices []struct {
			Message struct {
				Content *string `json:"content"`
			} `json:"message"`
		} `json:"choices"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, maxAIMLAPIResponseBytes)).Decode(&result); err != nil {
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		return "", errors.New("failed to decode AI/ML API response")
	}
	if len(result.Choices) == 0 {
		return "", fmt.Errorf("invalid response from AI provider: no choices")
	}
	content := result.Choices[0].Message.Content
	if content == nil {
		return "", fmt.Errorf("invalid response from AI provider: missing content")
	}
	if strings.TrimSpace(*content) == "" {
		return "", fmt.Errorf("invalid response from AI provider: empty content")
	}

	return *content, nil
}
