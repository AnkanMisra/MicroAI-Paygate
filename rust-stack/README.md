# Local Rust demo

Run `bash rust-stack/run-stack.sh` from the repository root (Rust, Python 3, and curl required). Open <http://127.0.0.1:3001> and submit text to exercise the local 402 challenge, signed retry, and stub summary. Ctrl-C stops all four services. Logs go to `rust-stack/logs/`.

The runner uses a loopback-only gateway on port 3000, the existing verifier on 3002, and a model stub on 11435. The demo uses legacy EIP-712 challenges on Base Sepolia and an unfunded test key. Never fund this key or use this stack in production. Successful requests return the signed receipt in `X-402-Receipt`.
