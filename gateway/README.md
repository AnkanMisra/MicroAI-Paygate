# Gateway Service

The gateway is the public API entry point for MicroAI Paygate. It is a Go/Gin service on port `3000` that owns HTTP routing, x402 payment challenges, verifier orchestration, AI provider calls, Redis-backed receipts/cache, rate limiting, CORS, gzip, request timeouts, and public API documentation.

## Responsibilities

- Return `402 Payment Required` with a complete payment context when summarize requests are unsigned.
- Require signed retries to include `X-402-Signature`, `X-402-Nonce`, and `X-402-Timestamp`.
- Reconstruct the payment context and call the Rust verifier at `POST /verify`.
- Map verifier business failures to sanitized public gateway errors.
- Call the configured AI provider only after payment verification succeeds.
- Sign a receipt over request/response hashes and store it with a TTL.
- Serve receipt lookup responses through `GET /api/receipts/:id`.
- Apply request timeouts, rate limits, CORS, gzip, and correlation IDs.

## Request Flow

```mermaid
sequenceDiagram
    participant C as Client
    participant G as Gateway
    participant V as Verifier
    participant A as AI Provider
    participant R as Redis or Memory Store

    C->>G: POST /api/ai/summarize
    G-->>C: 402 + paymentContext(recipient, token, amount, chainId, nonce, timestamp)
    C->>G: Retry with X-402-Signature, X-402-Nonce, X-402-Timestamp
    G->>V: POST /verify with reconstructed context
    V-->>G: valid + recovered wallet or structured error_code
    alt Optional Redis response cache hit
      G->>R: Read cached summary after verification
    else Cache miss or cache disabled
      G->>A: Generate summary
      A-->>G: Summary
      opt CACHE_ENABLED=true
        G->>R: Store cached summary
      end
    end
    G->>R: Store signed receipt with TTL
    G-->>C: 200 + X-402-Receipt
```

## Public Routes

| Route | Purpose |
| --- | --- |
| `GET /healthz` | Liveness check for gateway process health. |
| `GET /readyz` | Dependency readiness check for verifier, active AI provider, Redis when required, and gateway self metrics. |
| `GET /metrics` | Prometheus metrics endpoint when `METRICS_ENABLED` is not `false`. |
| `GET /openapi.yaml` | OpenAPI 3.1 contract for public gateway endpoints. |
| `GET /docs` | Swagger UI backed by `openapi.yaml`. |
| `POST /api/ai/summarize` | Payment-gated summarize endpoint. |
| `GET /api/receipts/:id` | Lookup a stored signed receipt until expiry. |

The verifier route `POST /verify` is not a gateway route. It belongs to the internal verifier service.

## Key Files

| File | Purpose |
| --- | --- |
| `main.go` | Server setup, routes, summarize handler, payment verification, receipt response path, health/readiness. |
| `config.go` | CORS origins, receipt store mode, timeout helpers. |
| `errors.go` | Sanitized public error mapping and correlation IDs. |
| `receipt.go` | Receipt model, hashing, signing, and validation. |
| `receipt_store.go` | In-memory receipt store and active store lifecycle. |
| `receipt_redis_store.go` | Redis receipt persistence. |
| `redis.go` | Redis client and response cache configuration. |
| `cache.go` | Optional response cache. Cache hits still require valid payment verification. |
| `ratelimit.go` | Token bucket implementation. |
| `metrics.go` | Prometheus metric definitions and metrics endpoint config helpers. |
| `middleware.go` | Request timeout, correlation ID, and request metrics middleware. |
| `internal/ai/` | OpenRouter, Ollama, AI/ML API and MartLLM provider implementations. |
| `openapi.yaml` | Public gateway API contract. |

## Configuration

Required at gateway startup, depending on provider and store mode:

| Variable | Notes |
| --- | --- |
| `OPENROUTER_API_KEY` | Required when `AI_PROVIDER` is unset or `openrouter`. |
| `AIMLAPI_API_KEY` | Required when `AI_PROVIDER=aimlapi`. |
| `MARTLLM_API_KEY` | Required when `AI_PROVIDER=martllm`. |
| `SERVER_WALLET_PRIVATE_KEY` | Required. Signs receipts. Use an unfunded development key locally. |
| `VERIFIER_URL` | Required. Base URL of the verifier service. |
| `REDIS_URL` | Required when `RECEIPT_STORE=redis` or `CACHE_ENABLED=true`. |

Common optional variables:

| Variable | Default | Notes |
| --- | --- | --- |
| `PORT` | `3000` | Gateway listen port. |
| `AI_PROVIDER` | `openrouter` | Supported values: `openrouter`, `ollama`, `aimlapi`, `martllm`. |
| `OPENROUTER_MODEL` | `z-ai/glm-4.5-air:free` in code/docs unless overridden | OpenRouter model. |
| `OPENROUTER_URL` | `https://openrouter.ai/api/v1/chat/completions` provider default | Used by tests and custom OpenRouter-compatible endpoints. |
| `OLLAMA_URL` | `http://localhost:11434` | Used when `AI_PROVIDER=ollama`. |
| `OLLAMA_MODEL` | `llama2` provider default | Used when `AI_PROVIDER=ollama`. |
| `AIMLAPI_MODEL` | `google/gemini-3.5-flash-lite` provider default | Used when `AI_PROVIDER=aimlapi`. Any chat model from `https://api.aimlapi.com/v1/models`. The endpoint is fixed to `https://api.aimlapi.com/v1`; the key is never sent to another host or followed across redirects. |
| `MARTLLM_MODEL` | `google/gemini-3.1-flash-lite` provider default | Used when `AI_PROVIDER=martllm`. Any chat model from `https://api.martllm.com/v1/models`. The endpoint is fixed to `https://api.martllm.com/v1`; the key is never sent to another host or followed across redirects. |
| `VERIFIER_URL` | **required** (no gateway fallback) | Where the gateway calls `/verify`. Use `http://127.0.0.1:3002` for `bun run stack`, `http://verifier:3002` in Compose, the platform's HTTPS URL in production. The gateway refuses to start if unset. |
| `PAYGATE_AUDIENCE` | unset | Public gateway origin reserved for request-bound authorization v2. Configure the production origin before the gateway cutover; the current v1 gateway does not read it. |
| `RECIPIENT_ADDRESS` | Development fallback address | Recipient embedded in payment contexts. |
| `PAYMENT_AMOUNT` | `0.001` | Amount string embedded in payment contexts. |
| `CHAIN_ID` | `84532` | Base Sepolia by default. Must match verifier `EXPECTED_CHAIN_ID`. |
| `ALLOWED_ORIGINS` | `http://localhost:3001` | Comma-separated origins only, no paths/query/fragments. |
| `TRUSTED_PROXIES` | unset | Comma-separated CIDRs/IPs trusted for `X-Forwarded-For`. Set before IP rate limiting behind proxies. |
| `RECEIPT_STORE` | `redis` | Use `memory` for tests/local experiments. |
| `RECEIPT_TTL` | `86400` | Receipt TTL in seconds. |
| `CACHE_ENABLED` | `false` | Optional response cache. |
| `CACHE_TTL_SECONDS` | `3600` | Response cache TTL. |
| `METRICS_ENABLED` | enabled unless set to `false` | Exposes Prometheus metrics. |
| `METRICS_PATH` | `/metrics` | Gateway metrics endpoint path. Missing leading slash is normalized. |
| `RATE_LIMIT_ENABLED` | disabled unless set to `true` or `1` | Enables token bucket middleware. |
| `REQUEST_TIMEOUT_SECONDS` | `60` | Global request timeout. |
| `AI_REQUEST_TIMEOUT_SECONDS` | `30` | AI route timeout. |
| `VERIFIER_TIMEOUT_SECONDS` | `2` | Verifier call timeout. |
| `HEALTH_CHECK_TIMEOUT_SECONDS` | `2` | Health/readiness helper timeout. |
| `NANO_PAY_TO` | unset (Nano off) | Optional. A checksummed `nano_` account. When set, 402 responses also carry a `nano` offer (`nano:mainnet`, scheme `exact`) and the other three `NANO_*` variables are required. |
| `NANO_PRICE_XNO` | unset | Price per request in XNO, for example `0.001`. Converted to raw with integer math (1 XNO = 10^30 raw). |
| `NANO_RPC_URL` | unset | Nano node RPC used for `block_info` reads. `https`, or plain `http` on loopback only. No key or seed is ever configured. |
| `NANO_CLAIMS_FILE` | unset | Append-only file of spent `block -> order` claims, fsynced per claim and reloaded at start, so a paid block cannot be replayed after a restart. Run one active gateway per Nano payment configuration (see below): the gateway holds an exclusive lock on the file, so a second instance pointed at the same file fails to start, but the lock does not cover separate files. The file's directory is fsynced at open. In a container, put the file on a persistent, writable volume (see below). Nano is disabled on Windows: with `NANO_PAY_TO` set there, the gateway refuses to start until claims-file durability is validated on that platform. |

### Optional AI/ML API provider

`AI_PROVIDER=aimlapi` is opt-in; OpenRouter stays the default and nothing falls back from one provider to another. When it is selected:

- Request text is sent to `https://api.aimlapi.com/v1/chat/completions` with the configured `AIMLAPI_MODEL`. No other host receives the key or the text.
- Each completion is capped at 512 generated output tokens (`max_tokens`), enough for the two-sentence summary. This limits output length per request only; input tokens are billed too, and it is not a dollar budget.
- Usage is billed to the operator's AI/ML API account, pay-as-you-go. The gateway does not track spend. In the default EVM flow, a valid wallet signature authorizes the payment context but does not establish on-chain settlement; `PAYMENT_AMOUNT` neither collects funds nor limits provider spend. `RATE_LIMIT_ENABLED` applies a per-client-IP rate limit, not a global spending cap. Before enabling this provider for production traffic, configure a provider-side spending limit or quota and monitor usage and account balance.
- Upstream errors are reported by status code only (`502 upstream_unavailable`, or `504 upstream_timeout` on deadline/cancel); vendor response bodies are not logged or returned.
- `/readyz` calls `GET /v1/models` and only checks for HTTP 200. That endpoint does not require an API key, so `ok` means the API is reachable; it does not prove that the key is valid, that the selected model can generate, or that the account has credit. Validate the key, model and credit with an operator-controlled completion smoke test. `degraded` means the API answered with a non-200 status (for example 429 or 5xx); `unconfigured` means `AIMLAPI_API_KEY` is not set.

### Optional MartLLM provider

`AI_PROVIDER=martllm` is opt-in; OpenRouter stays the default and nothing falls back from one provider to another. [MartLLM](https://martllm.com/?ref=agent:microai-paygate) is an OpenAI-compatible API for chat, image, video, music and speech models under one key. When it is selected:

- Request text is sent to `https://api.martllm.com/v1/chat/completions` with the configured `MARTLLM_MODEL`. No other host receives the key or the text.
- Each completion is capped at 512 generated output tokens (`max_tokens`), the same as the AI/ML API provider. This limits output length per request only; input tokens are billed too, and it is not a dollar budget.
- Usage is billed to the operator's prepaid MartLLM balance. The gateway does not track spend, and `PAYMENT_AMOUNT` neither collects funds nor limits provider spend (see the AI/ML API notes above). A `502` or `504` from the gateway does not show whether MartLLM billed the request: a `502` is also returned when MartLLM answered 200 and the gateway could not decode the body, and a `504` can follow a request MartLLM already received. Check the call on the MartLLM Logs page (https://martllm.com/dashboard/logs), which lists each call's cost. A gateway error after MartLLM has answered, such as `500 receipt_store_failed`, does not undo the completion: it is billed even though the client gets no summary, so a gateway error is not proof that the balance was untouched. Keys: https://martllm.com/signup?ref=agent:microai-paygate&next=/dashboard/keys.
- Upstream errors are reported by status code only (`502 upstream_unavailable`, or `504 upstream_timeout` on deadline/cancel); vendor response bodies are not logged or returned.
- `/readyz` calls `GET /v1/models` with the key. MartLLM answers 401 for a key it does not accept, so `ok` means the API is reachable and the key is accepted; it does not prove that the selected model can generate or that the balance covers a request. `degraded` means the API answered with a non-200 status (for example 401, 429 or 5xx); `unconfigured` means `MARTLLM_API_KEY` is not set.

### Optional Nano payments

With `NANO_PAY_TO` set, an unpaid request's 402 body adds `nano: {scheme, network, asset, payTo, amount, orderId, representative}` beside `paymentContext`. The payer sends exactly `amount` raw to `payTo` in a state block whose representative is the given `representative`, which is `SHA-256("xno-binding/v1/rep|" + orderId + "|" + payTo + "|" + amount)` encoded as an account, so the signed block names the order it pays. The client retries with `X-402-Nano-Block: <block hash>` and `X-402-Nano-Order: <orderId>`. The gateway reads the block from `NANO_RPC_URL`, requires a confirmed send of the exact amount to `payTo` with that representative (and at most 15 minutes old), then records the block and order in `NANO_CLAIMS_FILE`; a second use of either returns `409 nonce_already_used`. One block buys one attempt: the claim is recorded before the AI call, so a provider error (`502`/`504`) or a failed fsync of the claims file does not free the block for a retry. After a failed fsync the gateway also refuses every new Nano claim (`502 verification_unavailable`) until it is restarted and the claims file is read back, because it can no longer tell what is on disk. Each claimed block is logged with the request's correlation id (and a failed fsync names the block in its error), so a refund for such a request is the operator's to send. The receipt records `token: XNO`, the raw amount, the payer account and the block hash as `nonce`. The verification code is in `nanopay/` and uses only the Go standard library.

#### Claims file in a container

The claims file is what stops a paid block from being spent twice, so it must outlive the container. A file on the container's own filesystem is lost when the container is recreated, and every block claimed before that becomes replayable (within its 15-minute window). In a container, put `NANO_CLAIMS_FILE` on a persistent volume that the gateway user (`appuser`, uid 1000) can write. The image creates `/home/appuser/data` owned by that user for this, so a named volume mounted there is writable:

```bash
docker run -v paygate-nano:/home/appuser/data \
  -e NANO_CLAIMS_FILE=/home/appuser/data/nano-claims \
  -e NANO_PAY_TO=nano_... -e NANO_PRICE_XNO=0.001 -e NANO_RPC_URL=https://your-nano-node.example/rpc \
  ...
```

or, in `docker-compose.yml`, on the `gateway` service:

```yaml
    environment:
      - NANO_PAY_TO=${NANO_PAY_TO:-}
      - NANO_PRICE_XNO=${NANO_PRICE_XNO:-}
      - NANO_RPC_URL=${NANO_RPC_URL:-}
      - NANO_CLAIMS_FILE=/home/appuser/data/nano-claims
    volumes:
      - nano-claims:/home/appuser/data
```

and declare `nano-claims:` under the top-level `volumes:`. A host bind mount works too if the host directory is writable by uid 1000.

#### One active gateway per Nano payment configuration

The claims file is local to one gateway, so it only prevents replay within that gateway. Two gateways that accept the same `NANO_PAY_TO` and `NANO_PRICE_XNO` with separate claims files (separate volumes, separate hosts, or replicas behind a load balancer) would each accept the same paid block once. The file-backed claim store therefore supports exactly one active gateway per Nano payment configuration:

- Do not scale a Nano-enabled gateway beyond one replica. To run more gateways, give each its own `NANO_PAY_TO` account.
- During a deploy, stop the old gateway before the new one starts (Compose recreates containers that way; on Kubernetes use `replicas: 1` with `strategy: Recreate`; on Docker Swarm keep `update_config.order: stop-first`, the default). The new gateway reads the same claims file back at start.
- Running several gateways on one payment configuration needs a shared, atomic claim store, which this file store is not.

## Local Development

From the repository root, the easiest path is:

```bash
bun install
(cd gateway && go mod download)
cp .env.example .env
bun run stack
```

To run only the gateway:

```bash
cd gateway
RECEIPT_STORE=memory CACHE_ENABLED=false go run .
```

The verifier must be reachable at `VERIFIER_URL` for signed requests. OpenRouter startup requires `OPENROUTER_API_KEY` unless `AI_PROVIDER=ollama`, `AI_PROVIDER=aimlapi` (which requires `AIMLAPI_API_KEY`) or `AI_PROVIDER=martllm` (which requires `MARTLLM_API_KEY`).

## Testing

```bash
cd gateway
gofmt -w .
go test -v ./...
go vet ./...
```

Run gateway tests after changing handlers, middleware, config parsing, receipt storage, cache, Redis, rate limits, OpenAPI, or provider behavior.

## Metrics

The gateway emits Prometheus metrics for HTTP request counts and durations, cache hits and misses, verifier outcomes, rate-limit rejections, and active requests. The default endpoint is `GET /metrics`.

Example local scrape config:

```yaml
scrape_configs:
  - job_name: microai-gateway
    static_configs:
      - targets: ["localhost:3000"]
    metrics_path: /metrics
```

## API Errors

The gateway exposes sanitized public errors and logs internal details with a `correlation_id`. Public clients should rely on stable error codes such as:

- `invalid_signature`
- `invalid_timestamp`
- `chain_id_mismatch`
- `nonce_already_used`
- `verification_unavailable`
- `verifier_timeout`
- `upstream_unavailable`
- `upstream_timeout`
- `request_body_read_failed`
- `response_encoding_failed`
- `receipt_generation_failed`
- `receipt_store_failed`
- `receipt_encoding_failed`

Do not expose verifier internals, provider response bodies, private keys, Redis URLs, or raw secrets in public responses.
