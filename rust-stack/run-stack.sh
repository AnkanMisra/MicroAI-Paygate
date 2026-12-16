#!/usr/bin/env bash
# Boot the Rust verifier, a local model stub, gateway-rs, and web-rs.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
mkdir -p rust-stack/logs

for crate in verifier gateway-rs web-rs; do
  if [[ ! -f "$crate/Cargo.toml" ]]; then
    echo "missing $crate/Cargo.toml" >&2
    exit 1
  fi
done

target_dir() {
  cargo metadata --format-version 1 --no-deps --manifest-path "$1/Cargo.toml" |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
}

VERIFIER_TARGET="$(target_dir verifier)"
GATEWAY_TARGET="$(target_dir gateway-rs)"
WEB_TARGET="$(target_dir web-rs)"
for crate in verifier gateway-rs web-rs; do
  cargo build --release --manifest-path "$crate/Cargo.toml"
done

# Refuse to start if another process already owns one of the fixed ports.
python3 - <<'PYPORTS'
import socket

for port in (3000, 3001, 3002, 11435):
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            listener.bind(("127.0.0.1", port))
        except OSError as exc:
            raise SystemExit(f"cannot use loopback port {port}: {exc}")
PYPORTS

rm -f rust-stack/logs/ready

VERIFIER_PID=""
STUB_PID=""
GATEWAY_PID=""
WEB_PID=""
cleanup() {
  rm -f rust-stack/logs/ready
  for pid in "$WEB_PID" "$GATEWAY_PID" "$STUB_PID" "$VERIFIER_PID"; do
    if [[ -n "${pid}" ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

SIGNATURE_EXPIRY_SECONDS=300 VERIFIER_NONCE_STORE=memory EXPECTED_CHAIN_ID=84532 PORT=3002 BIND_ADDRESS=127.0.0.1 \
  "$VERIFIER_TARGET/release/verifier" > rust-stack/logs/verifier.log 2>&1 &
VERIFIER_PID=$!

python3 - <<'PY' > rust-stack/logs/stub.log 2>&1 &
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/tags":
            self.send_json(b'{"models":[]}')
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path != "/api/generate":
            self.send_error(404)
            return
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        self.send_json(b'{"response":"Rust stack stub summary. Second sentence is fixed."}')

    def send_json(self, body):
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
  "$GATEWAY_TARGET/release/gateway-rs" > rust-stack/logs/gateway.log 2>&1 &
GATEWAY_PID=$!

GATEWAY_URL="http://127.0.0.1:3000" PORT=3001 NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 \
  "$WEB_TARGET/release/microai-web-rs" > rust-stack/logs/web.log 2>&1 &
WEB_PID=$!

children_alive() {
  local pid
  for pid in "$VERIFIER_PID" "$STUB_PID" "$GATEWAY_PID" "$WEB_PID"; do
    kill -0 "$pid" 2>/dev/null || return 1
  done
}

http_ready() {
  # Readiness must not go through any inherited proxy.
  [[ "$(curl -fs --noproxy '*' -o /dev/null -w '%{http_code}' --max-time 1 "$1")" == 200 ]]
}

for ((attempt = 0; attempt < 50; attempt++)); do
  children_alive || break
  if http_ready http://127.0.0.1:3002/health &&
     http_ready http://127.0.0.1:11435/api/tags &&
     http_ready http://127.0.0.1:3000/healthz &&
     http_ready http://127.0.0.1:3001/healthz &&
     children_alive; then
    echo "$$" > rust-stack/logs/ready
    echo "rust stack is up: verifier :3002 gateway :3000 web :3001 stub :11435"
    while children_alive; do
      sleep 0.2
    done
    echo "a stack process exited" >&2
    exit 1
  fi
  sleep 0.2
done
echo "stack failed to become ready" >&2
for service in verifier stub gateway web; do
  echo "--- $service ---" >&2
  tail -n 40 "rust-stack/logs/$service.log" >&2 || true
done
exit 1
