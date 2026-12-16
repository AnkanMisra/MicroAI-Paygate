#!/usr/bin/env bash
# Boot the Rust verifier, a local model stub, gateway-rs, and web-rs.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
mkdir -p rust-stack/logs

cargo build --release --manifest-path verifier/Cargo.toml
cargo build --release --manifest-path gateway-rs/Cargo.toml
cargo build --release --manifest-path web-rs/Cargo.toml

VERIFIER_PID=""
STUB_PID=""
GATEWAY_PID=""
WEB_PID=""
cleanup() {
  for pid in "$WEB_PID" "$GATEWAY_PID" "$STUB_PID" "$VERIFIER_PID"; do
    if [[ -n "${pid}" ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
}
trap cleanup EXIT

SIGNATURE_EXPIRY_SECONDS=300 VERIFIER_NONCE_STORE=memory PORT=3002 BIND_ADDRESS=127.0.0.1 \
  "$ROOT/verifier/target/release/verifier" > rust-stack/logs/verifier.log 2>&1 &
VERIFIER_PID=$!

python3 - <<'PY' > rust-stack/logs/stub.log 2>&1 &
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class H(BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        body = b'{"response":"Rust stack stub summary. Second sentence is fixed."}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *_args):
        return
ThreadingHTTPServer(("127.0.0.1", 11435), H).serve_forever()
PY
STUB_PID=$!

SERVER_WALLET_PRIVATE_KEY="0x380eb0f3d505f087e438eca80bc4df9a7faa24f868e69fc0440261a0fc0567dc" \
RECIPIENT_ADDRESS="0x1234567890123456789012345678901234567890" \
PAYMENT_AMOUNT="0.001" \
CHAIN_ID="84532" \
VERIFIER_URL="http://127.0.0.1:3002" \
AI_PROVIDER="ollama" \
OLLAMA_URL="http://127.0.0.1:11435" \
OLLAMA_MODEL="bench-stub" \
RECEIPT_STORE="memory" \
PORT="3000" \
  "$ROOT/gateway-rs/target/release/gateway-rs" > rust-stack/logs/gateway.log 2>&1 &
GATEWAY_PID=$!

GATEWAY_URL="http://127.0.0.1:3000" \
  "$ROOT/web-rs/target/release/microai-web-rs" > rust-stack/logs/web.log 2>&1 &
WEB_PID=$!

for _ in $(seq 1 50); do
  v=0; g=0; w=0
  curl -fsS -o /dev/null --max-time 1 http://127.0.0.1:3002/health && v=1 || true
  curl -fsS -o /dev/null --max-time 1 http://127.0.0.1:3000/healthz && g=1 || true
  curl -fsS -o /dev/null --max-time 1 http://127.0.0.1:3001/healthz && w=1 || true
  if [[ "$v$g$w" == "111" ]]; then
    echo "rust stack is up: verifier :3002 gateway :3000 web :3001"
    echo "$$" > rust-stack/logs/ready
    wait
    exit 0
  fi
  sleep 0.2
done
echo "stack failed to become ready" >&2
echo "--- verifier ---" >&2
tail -n 40 rust-stack/logs/verifier.log >&2 || true
echo "--- gateway ---" >&2
tail -n 40 rust-stack/logs/gateway.log >&2 || true
echo "--- web ---" >&2
tail -n 40 rust-stack/logs/web.log >&2 || true
exit 1
