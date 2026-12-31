#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
WORK_DIR="$(mktemp -d)"
PIDS=()

cleanup() {
    local status=$?
    trap - EXIT
    if [ "${#PIDS[@]}" -gt 0 ]; then
        echo "Stopping test services..."
        for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
        for pid in "${PIDS[@]}"; do wait "$pid" 2>/dev/null || true; done
    fi
    rm -rf "$WORK_DIR"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

wait_for_http() {
    local url="$1" pid="$2"
    for ((attempt=0; attempt<60; attempt++)); do
        if ! kill -0 "$pid" 2>/dev/null; then
            echo "Test service exited before becoming healthy: $url" >&2
            return 1
        fi
        if curl --noproxy '*' --silent --fail --max-time 1 "$url" >/dev/null; then
            return 0
        fi
        sleep 1
    done
    echo "Timed out waiting for $url" >&2
    return 1
}

# Do not accidentally run the suite against an existing gateway or verifier.
for url in http://127.0.0.1:3000/healthz http://127.0.0.1:3002/health; do
    if curl --noproxy '*' --silent --max-time 1 "$url" >/dev/null 2>&1; then
        echo "Port already in use: $url. Stop the existing service first." >&2
        exit 1
    fi
done

export RECEIPT_STORE="${RECEIPT_STORE:-memory}"
export CACHE_ENABLED="${CACHE_ENABLED:-false}"
export VERIFIER_URL="${VERIFIER_URL:-http://127.0.0.1:3002}"

if [ "${PAYGATE_E2E_OFFLINE:-0}" = 1 ]; then
    # Override any local .env settings: no external provider or real secrets.
    export AI_PROVIDER=openrouter OPENROUTER_API_KEY=offline-test-key
    export OPENROUTER_MODEL=offline-test-model
    export OPENROUTER_URL=http://127.0.0.1:38080/api/v1/chat/completions
    export SERVER_WALLET_PRIVATE_KEY=0123456789012345678901234567890123456789012345678901234567890123
    export RECIPIENT_ADDRESS=0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219
    export CHAIN_ID=84532 EXPECTED_CHAIN_ID=84532 PAYMENT_AMOUNT=0.001
    export RECEIPT_STORE=memory VERIFIER_NONCE_STORE=memory CACHE_ENABLED=false
    export NANO_PAY_TO="" RATE_LIMIT_ENABLED=false
    export VERIFIER_URL=http://127.0.0.1:3002
    if curl --noproxy '*' --silent --max-time 1 http://127.0.0.1:38080/api/v1/models >/dev/null 2>&1; then
        echo "Offline upstream port 38080 already in use." >&2
        exit 1
    fi
    bun "$SCRIPT_DIR/tests/mock-upstream.ts" &
    PIDS+=("$!")
    wait_for_http http://127.0.0.1:38080/api/v1/models "$!"
fi

echo "Building Verifier..."
cd "$SCRIPT_DIR/verifier"
cargo build --quiet --locked
echo "Starting Verifier..."
PORT=3002 BIND_ADDRESS=127.0.0.1 cargo run --quiet --locked &
VERIFIER_PID=$!
PIDS+=("$VERIFIER_PID")
wait_for_http http://127.0.0.1:3002/health "$VERIFIER_PID"

echo "Building Gateway..."
cd "$SCRIPT_DIR/gateway"
go build -o "$WORK_DIR/gateway" .
echo "Starting Gateway..."
PORT=3000 "$WORK_DIR/gateway" &
GATEWAY_PID=$!
PIDS+=("$GATEWAY_PID")
wait_for_http http://127.0.0.1:3000/healthz "$GATEWAY_PID"

echo "Running E2E Tests..."
cd "$SCRIPT_DIR"
# Bun's fetch also honors inherited proxies. The suite only calls the local gateway.
NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 bun test tests/e2e.test.ts
