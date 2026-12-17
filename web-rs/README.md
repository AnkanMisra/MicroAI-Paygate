# web-rs

Local Rust replacement for the Next.js app. It serves the summarize form on `127.0.0.1:3001` and talks to the gateway.

```bash
cargo run
```

`GATEWAY_URL` defaults to `http://127.0.0.1:3000`. Unsigned summarize calls that receive HTTP 402 are signed with the local unfunded bench key and retried. `GET /healthz` returns `ok`.

```bash
cargo test
```
