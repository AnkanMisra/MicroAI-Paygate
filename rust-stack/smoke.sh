#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bash rust-stack/run-stack.sh &
runner=$!
trap 'kill -TERM "$runner" 2>/dev/null || true; wait "$runner" 2>/dev/null || true' EXIT

ready=false
for ((attempt = 0; attempt < 720; attempt++)); do
  kill -0 "$runner"
  if [[ "$(cat rust-stack/logs/ready 2>/dev/null || true)" == "$runner" ]]; then
    ready=true
    break
  fi
  sleep 1
done
if [[ "$ready" != true ]]; then
  echo "Rust stack did not become ready" >&2
  exit 1
fi

cargo test --locked --manifest-path web-rs/Cargo.toml \
  tests::local_stack_signed_retry_returns_receipt -- --ignored --exact
html="$(curl -fsS --noproxy '*' --max-time 15 --data-urlencode 'text=Local smoke test' \
  http://127.0.0.1:3001/summarize)"
[[ "$html" == *'Rust stack stub summary. Second sentence is fixed.'* ]]

kill -TERM "$runner"
status=0
wait "$runner" || status=$?
[[ "$status" == 143 ]]
trap - EXIT
[[ ! -e rust-stack/logs/ready ]]
python3 - <<'PY'
import socket

for port in (3000, 3001, 3002, 11435):
    with socket.socket() as sock:
        sock.settimeout(1)
        if sock.connect_ex(("127.0.0.1", port)) == 0:
            raise SystemExit(f"runner left a listener on {port}")
PY
