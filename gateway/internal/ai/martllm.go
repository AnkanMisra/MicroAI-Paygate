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
	// MartLLMHost is the only host the MartLLM key is ever sent to.
	MartLLMHost = "api.martllm.com"
	// MartLLMChatCompletionsURL is the OpenAI-compatible chat completions endpoint.
	MartLLMChatCompletionsURL = "https://" + MartLLMHost + "/v1/chat/completions"
	// MartLLMModelsURL lists available models. It answers without a key, but
	// a key it does not accept gets 401, so a 200 with the key shows the API is
	// reachable and the key is accepted.
	MartLLMModelsURL = "https://" + MartLLMHost + "/v1/models"
	// MartLLMDefaultModel is used when MARTLLM_MODEL is not set.
	MartLLMDefaultModel = "google/gemini-3.1-flash-lite"
	// MartLLMMaxTokens caps each completion. The gateway only asks for a
	// two-sentence summary, so this bounds per-request usage on the
	// operator's account without truncating normal answers.
	MartLLMMaxTokens = 512

	// maxMartLLMResponseBytes bounds how much of a successful response body
	// is decoded. A 512-token completion is far below this.
	maxMartLLMResponseBytes int64 = 1 << 20
)

var errMartLLMUntrustedHost = errors.New("martllm: refusing to send API key to a host other than " + MartLLMHost)

// MartLLMProvider implements the Provider interface for MartLLM
// (https://martllm.com), an OpenAI-compatible chat completions API.
//
// Unlike the OpenRouter provider, the endpoint is not configurable through
// the environment: the bearer key is only ever sent to https://api.martllm.com
// and redirects to any other host are not followed.
type MartLLMProvider struct {
	apiKey string
	model  string
	url    string
	client *http.Client
}

// NewMartLLMProvider creates a new MartLLM provider instance from
// MARTLLM_API_KEY and MARTLLM_MODEL.
func NewMartLLMProvider() *MartLLMProvider {
	model := os.Getenv("MARTLLM_MODEL")
	if model == "" {
		model = MartLLMDefaultModel
	}

	return &MartLLMProvider{
		apiKey: os.Getenv("MARTLLM_API_KEY"),
		model:  model,
		url:    MartLLMChatCompletionsURL,
		client: NewMartLLMHTTPClient(nil),
	}
}

// NewMartLLMHTTPClient returns an HTTP client that only talks HTTPS to
// api.martllm.com: requests to any other host, including redirect targets,
// fail before they are sent. A nil transport uses http.DefaultTransport.
func NewMartLLMHTTPClient(transport http.RoundTripper) *http.Client {
	if transport == nil {
		transport = http.DefaultTransport
	}
	return &http.Client{
		Transport: martllmHostGuard{next: transport},
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if !IsMartLLMURL(req) {
				return errMartLLMUntrustedHost
			}
			if len(via) >= 10 {
				return errors.New("martllm: stopped after 10 redirects")
			}
			return nil
		},
	}
}

// IsMartLLMURL reports whether req targets https://api.martllm.com exactly.
func IsMartLLMURL(req *http.Request) bool {
	return req.URL != nil && req.URL.Scheme == "https" && req.URL.Host == MartLLMHost
}

type martllmHostGuard struct {
	next http.RoundTripper
}

func (g martllmHostGuard) RoundTrip(req *http.Request) (*http.Response, error) {
	if !IsMartLLMURL(req) {
		return nil, errMartLLMUntrustedHost
	}
	return g.next.RoundTrip(req)
}

// Generate sends a prompt to MartLLM and returns the response
func (p *MartLLMProvider) Generate(ctx context.Context, text string) (string, error) {
	prompt := fmt.Sprintf("Summarize this text in 2 sentences: %s", text)

	reqBody, _ := json.Marshal(map[string]interface{}{
		"model": p.model,
		"messages": []map[string]string{
			{"role": "user", "content": prompt},
		},
		"max_tokens": MartLLMMaxTokens,
	})

	req, err := http.NewRequestWithContext(ctx, http.MethodPost, p.url, bytes.NewBuffer(reqBody))
	if err != nil {
		return "", fmt.Errorf("failed to create MartLLM request: %w", err)
	}
	if !IsMartLLMURL(req) {
		return "", errMartLLMUntrustedHost
	}
	req.Header.Set("Authorization", "Bearer "+p.apiKey)
	req.Header.Set("Content-Type", "application/json")

	client := p.client
	if client == nil {
		client = NewMartLLMHTTPClient(nil)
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
		return "", fmt.Errorf("martllm returned status %d", resp.StatusCode)
	}

	var result struct {
		Choices []struct {
			Message struct {
				Content *string `json:"content"`
			} `json:"message"`
		} `json:"choices"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, maxMartLLMResponseBytes)).Decode(&result); err != nil {
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		return "", errors.New("failed to decode MartLLM response")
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
