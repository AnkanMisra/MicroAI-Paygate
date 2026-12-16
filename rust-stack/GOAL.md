# Loop goal

Done only when all of these are true on this worktree:

1. `gateway-rs` cargo test passes and the binary serves healthz, a 402 summarize challenge, and a paid summarize against the existing Rust verifier plus a local model stub.
2. `web-rs` cargo test passes and GET /healthz plus the summarize page work on port 3001.
3. The existing verifier still passes `cargo test`.
4. `rust-stack/run-stack.sh` boots verifier :3002, gateway :3000, and web :3001, and a curl of the paid path returns HTTP 200 with a result string.
5. A benchmark report exists at `/Users/ankan-macbook/Desktop/Code/MicroAI-Paygate-benchmarks/2026-12-16-rust/REPORT.md` with error counts and the commands that produced them.

Language is Rust. The Go gateway and Next.js app stay in the tree until this goal passes. Do not stop after a partial crate.
