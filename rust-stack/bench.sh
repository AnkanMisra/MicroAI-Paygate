#!/usr/bin/env bash
# One measurement pass against an already running Rust stack. Not a comparison.
# Paid traffic is one sequential request at most: nonces are single-use, so there is no paid wrk.
set -euo pipefail

if [[ $# -gt 0 ]]; then
  echo "usage: rust-stack/bench.sh" >&2
  echo "Assumes rust-stack/run-stack.sh is already up. Set OUT_DIR to an external results directory." >&2
  exit 2
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
BENCH_KEY="0x380eb0f3d505f087e438eca80bc4df9a7faa24f868e69fc0440261a0fc0567dc"
RECIPIENT="0x1234567890123456789012345678901234567890"
STATUS=0
# All benchmark HTTP targets are local; never send demo traffic to a proxy.
export NO_PROXY=127.0.0.1,localhost
export no_proxy="$NO_PROXY"

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required for benchmark path validation and request checks" >&2
  exit 1
fi

# Resolve symlinks and '..' before creating anything. For the default, validate
# the temporary parent first, then give each run its own results directory.
requested_dir="${OUT_DIR:-}"
OUT_DIR="$(python3 - "$ROOT_DIR" "${requested_dir:-${TMPDIR:-/tmp}}" <<'PYTHON'
import os
import sys

root, requested = sys.argv[1:]
path = os.path.realpath(requested)
if os.path.commonpath((root, path)) == root:
    sys.exit("refusing to write benchmark results inside the git repo")
print(path)
PYTHON
)"
if [[ -z "$requested_dir" ]]; then
  OUT_DIR="$(mktemp -d "${OUT_DIR%/}/microai-paygate-rust-bench.XXXXXXXX")"
else
  mkdir -p "$OUT_DIR"
fi

for file in counters.txt verifier-wrk.txt verifier-console.txt gateway-healthz-wrk.txt \
  gateway-healthz-counters.txt unpaid-summarize.txt paid-check.txt; do
  if [[ -L "$OUT_DIR/$file" ]]; then
    echo "refusing to write benchmark results through a symlink: $OUT_DIR/$file" >&2
    exit 1
  fi
done
: >"$OUT_DIR/counters.txt"

record() {
  printf '%s\n' "$1" | tee -a "$OUT_DIR/counters.txt"
}

counter_value() {
  local file="$1"
  local key="$2"
  if [[ ! -f "$file" ]]; then
    return 0
  fi
  sed -n "s/^${key}=\\([0-9][0-9]*\\)$/\\1/p" "$file" | tail -n 1
}

record_keys() {
  local file="$1"
  local line
  if [[ ! -f "$file" ]]; then
    return 0
  fi
  while IFS= read -r line; do
    if [[ "$line" =~ ^[a-z0-9_]+= ]]; then
      record "$line"
    fi
  done <"$file"
}

date_utc="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
record "date_utc=$date_utc"
record "output_dir=$OUT_DIR"
record "runs=1"
record "comparison=no"
record "bench_key_warning=unfunded demo key only"

if ! command -v wrk >/dev/null 2>&1; then
  echo "wrk is not installed; skipping the verifier wrk leg and the gateway /healthz wrk leg"
  record "wrk=missing"
  record "verifier_leg=skipped"
  record "verifier_skip_reason=wrk missing"
  record "gateway_healthz_leg=skipped"
  record "gateway_healthz_skip_reason=wrk missing"
else
  set +e
  wrk_version="$(wrk --version 2>&1)"
  set -e
  wrk_version="${wrk_version%%$'\n'*}"
  record "wrk=present"
  record "wrk_version=${wrk_version:-unknown}"

  if [[ ! -f "$ROOT_DIR/bench/bench.sh" ]]; then
    echo "bench/bench.sh is missing; skipping the verifier leg"
    record "verifier_leg=skipped"
    record "verifier_skip_reason=bench/bench.sh missing"
  elif ! python3 - <<'PY'
import sys
import urllib.request
try:
    with urllib.request.urlopen("http://127.0.0.1:3002/health", timeout=2) as resp:
        raise SystemExit(0 if resp.status == 200 else 1)
except Exception:
    raise SystemExit(1)
PY
  then
    echo "verifier /health did not respond; skipping the verifier wrk leg so it does not generate unused signatures"
    record "verifier_leg=skipped"
    record "verifier_skip_reason=verifier /health did not respond"
    STATUS=1
  else
    # bench/bench.sh treats RESULTS_FILE as a file path. Keep that file in the output directory.
    echo "verifier wrk: one run, threads=2 connections=16 duration=5s"
    set +e
    RESULTS_FILE="$OUT_DIR/verifier-wrk.txt" \
      VERIFIER_URL="http://127.0.0.1:3002" \
      THREADS=2 \
      CONNECTIONS=16 \
      DURATION=5s \
      PAYLOAD_COUNT=120000 \
      SIGNATURE_EXPIRY_SECONDS=300 \
      BENCH_WALLET_PRIVATE_KEY="$BENCH_KEY" \
      RECIPIENT_ADDRESS="$RECIPIENT" \
      PAYMENT_AMOUNT=0.001 \
      PAYMENT_TOKEN=USDC \
      CHAIN_ID=84532 \
      bash "$ROOT_DIR/bench/bench.sh" | tee "$OUT_DIR/verifier-console.txt"
    pipeline_status=("${PIPESTATUS[@]}")
    set -e
    record "verifier_tee_exit=${pipeline_status[1]}"
    record "verifier_leg=ran"
    record "verifier_exit=${pipeline_status[0]}"
    for key in validity_check_invalid_responses validity_check_non_200_responses validity_check_payload_exhausted_requests; do
      value="$(counter_value "$OUT_DIR/verifier-wrk.txt" "$key")"
      if [[ -z "$value" ]]; then
        value="absent"
      fi
      record "${key}=$value"
      if [[ "$value" != "0" ]]; then
        STATUS=1
      fi
    done
    if [[ "${pipeline_status[0]}" -ne 0 || "${pipeline_status[1]}" -ne 0 ]]; then
      STATUS=1
    fi
  fi

  echo "gateway /healthz wrk: one run, threads=2 connections=32 duration=5s"
  set +e
  wrk --latency -t2 -c32 -d5s "http://127.0.0.1:3000/healthz" | tee "$OUT_DIR/gateway-healthz-wrk.txt"
  pipeline_status=("${PIPESTATUS[@]}")
  set -e
  record "gateway_healthz_tee_exit=${pipeline_status[1]}"
  record "gateway_healthz_leg=ran"
  record "gateway_healthz_exit=${pipeline_status[0]}"
  if [[ "${pipeline_status[0]}" -ne 0 || "${pipeline_status[1]}" -ne 0 ]]; then
    STATUS=1
  fi
  set +e
  python3 - "$OUT_DIR/gateway-healthz-wrk.txt" >"$OUT_DIR/gateway-healthz-counters.txt" <<'PY'
import re
import sys
text = open(sys.argv[1], errors="replace").read()

def grab(pattern):
    match = re.search(pattern, text, re.M)
    return match.group(1) if match else "0"

non_2xx = grab(r"^\s*Non-2xx or 3xx responses:\s*(\d+)")
sockets = re.search(
    r"^\s*Socket errors:\s*connect\s+(\d+),\s*read\s+(\d+),\s*write\s+(\d+),\s*timeout\s+(\d+)",
    text,
    re.M,
)
if sockets:
    connect, read_errors, write_errors, timeout = sockets.groups()
else:
    connect = read_errors = write_errors = timeout = "0"
unable = "1" if re.search(r"unable to connect|connection refused", text, re.I) else "0"
print("gateway_healthz_non_2xx=%s" % non_2xx)
print("gateway_healthz_socket_connect_errors=%s" % connect)
print("gateway_healthz_socket_read_errors=%s" % read_errors)
print("gateway_healthz_socket_write_errors=%s" % write_errors)
print("gateway_healthz_socket_timeouts=%s" % timeout)
print("gateway_healthz_unable_to_connect=%s" % unable)
PY
  parser_rc=$?
  set -e
  if [[ "$parser_rc" -ne 0 ]]; then
    STATUS=1
    record "gateway_healthz_parse=failed"
  else
    record_keys "$OUT_DIR/gateway-healthz-counters.txt"
    while IFS= read -r line; do
      [[ -z "$line" ]] && continue
      value="${line#*=}"
      if [[ "$value" != "0" ]]; then
        STATUS=1
      fi
    done <"$OUT_DIR/gateway-healthz-counters.txt"
  fi
fi

echo "unpaid summarize: 50 sequential POSTs"
set +e
python3 - <<'PY' 2>&1 | tee "$OUT_DIR/unpaid-summarize.txt"
import json
import urllib.error
import urllib.request

url = "http://127.0.0.1:3000/api/ai/summarize"
payload = json.dumps(
    {"text": "Rust stack unpaid benchmark text. Count the payment challenge only."}
).encode("utf-8")
http_402 = 0
with_context = 0
transport = 0
other = {}
for _ in range(50):
    req = urllib.request.Request(
        url,
        data=payload,
        headers={"Content-Type": "application/json", "Accept-Encoding": "identity"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            code = resp.status
            body = resp.read()
    except urllib.error.HTTPError as exc:
        code = exc.code
        body = exc.read()
    except Exception:
        transport += 1
        continue
    if code == 402:
        http_402 += 1
    else:
        other[code] = other.get(code, 0) + 1
    if b"paymentContext" in body:
        with_context += 1
print("unpaid_requests=50")
print("unpaid_http_402=%s" % http_402)
print("unpaid_payment_context=%s" % with_context)
print("unpaid_transport_errors=%s" % transport)
print("unpaid_other_status=%s" % sum(other.values()))
for code in sorted(other):
    print("unpaid_status_%s=%s" % (code, other[code]))
PY
pipeline_status=("${PIPESTATUS[@]}")
set -e
record "unpaid_tee_exit=${pipeline_status[1]}"
record_keys "$OUT_DIR/unpaid-summarize.txt"
if [[ "${pipeline_status[0]}" -ne 0 || "${pipeline_status[1]}" -ne 0 ]]; then
  STATUS=1
fi
unpaid_402="$(counter_value "$OUT_DIR/unpaid-summarize.txt" "unpaid_http_402")"
unpaid_ctx="$(counter_value "$OUT_DIR/unpaid-summarize.txt" "unpaid_payment_context")"
unpaid_transport="$(counter_value "$OUT_DIR/unpaid-summarize.txt" "unpaid_transport_errors")"
if [[ "$unpaid_402" != "50" || "$unpaid_ctx" != "50" || "$unpaid_transport" != "0" ]]; then
  STATUS=1
fi

echo "paid check: one sequential request, not wrk"
set +e
BENCH_WALLET_PRIVATE_KEY="$BENCH_KEY" ROOT_DIR="$ROOT_DIR" python3 - <<'PY' 2>&1 | tee "$OUT_DIR/paid-check.txt"
import json
import os
import re
import subprocess
import urllib.error
import urllib.request

key = os.environ["BENCH_WALLET_PRIVATE_KEY"]
root = os.environ["ROOT_DIR"]
url = "http://127.0.0.1:3000/api/ai/summarize"
raw = json.dumps({"text": "Rust stack paid check. One signature, one nonce."}).encode("utf-8")

def redact(text):
    return (text or "").replace(key, "[redacted]")

def post(headers):
    req = urllib.request.Request(url, data=raw, headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=25) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()

def finish(status, code, body, reason):
    word = 1 if re.search(br"\bresult\b", body or b"") else 0
    print("paid_check=%s" % status)
    print("paid_status=%s" % code)
    print("paid_has_result=%s" % word)
    if reason:
        print("paid_reason=%s" % reason.replace("\n", " ")[:300])
    if status != "pass":
        prefix = (body or b"")[:180].decode("utf-8", "replace").replace("\n", " ")
        print("paid_body_prefix=%s" % prefix)
    raise SystemExit(0 if status in ("pass", "skipped") else 2)

headers = {"Content-Type": "application/json", "Accept-Encoding": "identity"}
try:
    code, body = post(headers)
except Exception as exc:
    finish("fail", "transport", b"", "challenge request failed: %s" % exc)

if code != 402 or b"paymentContext" not in body:
    finish("fail", code, body, "expected HTTP 402 with paymentContext")

try:
    ctx = json.loads(body.decode("utf-8"))["paymentContext"]
except Exception as exc:
    finish("fail", code, body, "paymentContext JSON unreadable: %s" % exc)

try:
    probe = subprocess.run(
        ["bun", "-e", 'import { Wallet } from "ethers"; void Wallet;'],
        cwd=root,
        capture_output=True,
        text=True,
    )
except FileNotFoundError:
    finish("skipped", code, b"", "bun is not installed; paid sequential check skipped")
if probe.returncode != 0:
    finish("skipped", code, b"", "bun cannot import ethers; paid sequential check skipped")

signer = r"""
import { Wallet } from "ethers";
const ctx = JSON.parse(process.env.PAYMENT_CONTEXT);
const wallet = new Wallet(process.env.BENCH_WALLET_PRIVATE_KEY);
const chainId = Number(ctx.chainId);
if (!Number.isInteger(chainId) || chainId <= 0) {
  throw new Error("paymentContext.chainId is not a positive integer");
}
const domainBase = {
  name: "MicroAI Paygate",
  chainId,
  verifyingContract: "0x0000000000000000000000000000000000000000",
};
let signature;
if (ctx.authorizationVersion === 2) {
  signature = await wallet.signTypedData(
    Object.assign({}, domainBase, { version: "2" }),
    {
      PaymentAuthorization: [
        { name: "payer", type: "address" },
        { name: "recipient", type: "address" },
        { name: "token", type: "string" },
        { name: "amount", type: "string" },
        { name: "nonce", type: "string" },
        { name: "timestamp", type: "uint256" },
        { name: "audience", type: "string" },
        { name: "method", type: "string" },
        { name: "resource", type: "string" },
        { name: "contentType", type: "string" },
        { name: "requestHash", type: "bytes32" },
      ],
    },
    {
      payer: wallet.address,
      recipient: ctx.recipient,
      token: ctx.token,
      amount: ctx.amount,
      nonce: ctx.nonce,
      timestamp: ctx.timestamp,
      audience: ctx.audience,
      method: ctx.method,
      resource: ctx.resource,
      contentType: ctx.contentType,
      requestHash: ctx.requestHash,
    },
  );
} else if (ctx.authorizationVersion == null) {
  signature = await wallet.signTypedData(
    Object.assign({}, domainBase, { version: "1" }),
    {
      Payment: [
        { name: "recipient", type: "address" },
        { name: "token", type: "string" },
        { name: "amount", type: "string" },
        { name: "nonce", type: "string" },
        { name: "timestamp", type: "uint256" },
      ],
    },
    {
      recipient: ctx.recipient,
      token: ctx.token,
      amount: ctx.amount,
      nonce: ctx.nonce,
      timestamp: ctx.timestamp,
    },
  );
} else {
  throw new Error("unsupported authorizationVersion");
}
process.stdout.write(JSON.stringify({ signature: signature, payer: wallet.address }));
"""
# Run the signer with the same working directory and module resolution as
# the probe above, rather than resolving ethers relative to a temp script.
env = os.environ.copy()
env["PAYMENT_CONTEXT"] = json.dumps(ctx)
signed = subprocess.run(["bun", "-e", signer], cwd=root, capture_output=True, text=True, env=env)
if signed.returncode != 0:
    finish("fail", code, body, "signer failed: %s" % redact(signed.stderr)[-300:])
try:
    signed_json = json.loads(signed.stdout)
    signature = signed_json["signature"]
    payer = signed_json["payer"]
except Exception as exc:
    finish("fail", code, body, "signer output unreadable: %s" % redact(str(exc)))

paid_headers = dict(headers)
paid_headers["X-402-Signature"] = signature
paid_headers["X-402-Nonce"] = str(ctx["nonce"])
paid_headers["X-402-Timestamp"] = str(ctx["timestamp"])
if ctx.get("authorizationVersion") == 2:
    paid_headers["X-402-Payer"] = payer
try:
    paid_code, paid_body = post(paid_headers)
except Exception as exc:
    finish("fail", "transport", b"", "paid retry failed: %s" % exc)
if paid_code == 200 and re.search(br"\bresult\b", paid_body or b""):
    finish("pass", paid_code, paid_body, "")
finish("fail", paid_code, paid_body, "paid response must be HTTP 200 and contain the word result")
PY
pipeline_status=("${PIPESTATUS[@]}")
set -e
record "paid_tee_exit=${pipeline_status[1]}"
record_keys "$OUT_DIR/paid-check.txt"
if [[ "${pipeline_status[0]}" -ne 0 || "${pipeline_status[1]}" -ne 0 ]]; then
  STATUS=1
fi

if [[ "$STATUS" -eq 0 ]]; then
  record "bench_status=ok"
else
  record "bench_status=failed"
fi
echo "counters: $OUT_DIR/counters.txt"
exit "$STATUS"
