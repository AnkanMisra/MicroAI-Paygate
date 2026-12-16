# Rust stack contract

Local boot and benchmark contract for the Rust verifier, gateway, and web. Ports match the Go stack. This is not a production deployment.

## Ports

| Service | Bind | Ready check |
| --- | --- | --- |
| Gateway | `127.0.0.1:3000` | `GET /healthz` returns HTTP 200 |
| Web | `127.0.0.1:3001` | `GET /healthz` returns HTTP 200 |
| Verifier | `127.0.0.1:3002` | `GET /health` returns HTTP 200 |
| Ollama stub | `127.0.0.1:11435` | `GET /api/tags` returns HTTP 200 |

The runner checks that all three crate manifests are present before compiling or starting. It builds the verifier, gateway-rs, and web-rs in release mode, then boots them. It uses Cargo's resolved target directories (including `CARGO_TARGET_DIR`), checks that all four loopback ports are available, and only writes `rust-stack/logs/ready` once every child is running and all four health checks pass. If a service exits, the runner stops the others and removes the ready marker.

The verifier listens with `VERIFIER_NONCE_STORE=memory`, `PORT=3002`, `BIND_ADDRESS=127.0.0.1`, and `EXPECTED_CHAIN_ID=84532`.

The gateway accepts `RECEIPT_STORE=memory` for compatibility and uses `AI_PROVIDER=ollama`, `OLLAMA_URL=http://127.0.0.1:11435`, `OLLAMA_MODEL=bench-stub`, `VERIFIER_URL=http://127.0.0.1:3002`, `PORT=3000`, `PAYMENT_AMOUNT=0.001`, `CHAIN_ID=84532`, and `RECIPIENT_ADDRESS=0x1234567890123456789012345678901234567890`.

Web uses `PORT=3001` and `GATEWAY_URL=http://127.0.0.1:3000`.

Verifier liveness body:

```json
{"status":"healthy","service":"verifier","version":"0.1.0"}
```

Gateway liveness body:

```json
{"status":"ok","service":"gateway","timestamp":1700000000}
```

The stub is not a model. `POST /api/generate` returns exactly:

```json
{"response":"Rust stack stub summary. Second sentence is fixed."}
```

`GET /api/tags` returns HTTP 200 with `{"models":[]}` for the readiness check. Do not point this boot at a funded wallet or a real model.

## 402 challenge

`POST /api/ai/summarize` with `Content-Type: application/json` and a body such as `{"text":"..."}`.

An unsigned request (missing `X-402-Signature` or `X-402-Nonce`) returns HTTP 402:

```json
{
  "error": "Payment Required",
  "message": "Please sign the payment context",
  "paymentContext": {
    "recipient": "0x1234567890123456789012345678901234567890",
    "token": "USDC",
    "amount": "0.001",
    "nonce": "one-time-nonce",
    "chainId": 84532,
    "timestamp": 1700000000
  }
}
```

`amount` is a string. `timestamp` is a Unix second. `nonce` is unique per challenge. Chain `84532` is Base Sepolia. Sign the `paymentContext` object from that response. Do not rebuild it from the shell environment; a gateway may return the recipient in EIP-55 checksum form. The current gateway challenge is EIP-712 version 1:

- Domain `name` `MicroAI Paygate`, `version` `1`, `chainId` from the challenge, `verifyingContract` `0x0000000000000000000000000000000000000000`.
- Primary type `Payment`: `recipient` address, `token` string, `amount` string, `nonce` string, `timestamp` uint256.

If `paymentContext.authorizationVersion` is `2`, sign primary type `PaymentAuthorization` with domain `version` `2` and the extra fields `payer`, `audience`, `method`, `resource`, `contentType`, and `requestHash`. Send `X-402-Payer` as well. The benchmark may do that once. It does not load-test it.

## Paid retry

Send the same JSON body with:

| Header | Required |
| --- | --- |
| `X-402-Signature` | EIP-712 signature of that challenge |
| `X-402-Nonce` | `paymentContext.nonce` |
| `X-402-Timestamp` | `paymentContext.timestamp` in decimal seconds |
| `X-402-Payer` | Only for authorization version 2 |

Success is HTTP 200. The body is `{"result":"..."}`. The gateway-signed receipt is only in the `X-402-Receipt` header (standard base64 of the receipt JSON), not in the body. The gateway does not retain the receipt.

The nonce is one-time. Reuse is rejected (`nonce_already_used`). A bad signature is rejected. A missing or zero timestamp on a signed retry is `invalid_timestamp`. Do not put paid requests through `wrk` unless every request has its own signature. `bench.sh` never does a paid `wrk`. It may send one sequential paid request and check the HTTP status and the word `result`.

## Bench key warning

The gateway receipt key and the benchmark signer are the same unfunded demo key, already used by `bench/bench.sh`:

`0x380eb0f3d505f087e438eca80bc4df9a7faa24f868e69fc0440261a0fc0567dc`

Unfunded demo key only. Do not send funds to it. Do not replace it with a wallet that holds assets. It exists so local EIP-712 signing and receipt signing are reproducible. It is not a production server key, and using one key for both roles is a bench shortcut.
