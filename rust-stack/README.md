# Rust stack

Boot the Rust verifier, gateway, and web, then benchmark them once. The runner stays in the foreground. Results are written outside this repo.

```bash
bash rust-stack/run-stack.sh
```

```bash
bash rust-stack/bench.sh
```

Run the benchmark from a second shell after the runner prints that the stack is up. Ctrl-C stops the stack. Ports, the 402 header contract, and the unfunded demo key warning are in `CONTRACT.md`.
