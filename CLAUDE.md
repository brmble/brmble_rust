# Brmble (Rust)

Rust rebuild of the Brmble voice client. Phase 1 is audio only and must be measurably at least as good as official Mumble tuned for low latency. Read [docs/PLAN.md](docs/PLAN.md) before starting: it holds the decisions, milestones and pass criteria.

## Commands

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Rules

- Code, comments, commits, PRs and issues are in English.
- `brmble-proto`, `brmble-chat` and `brmble-engine` do no I/O, read no clock and start no threads. Time, packets and samples come in as arguments.
- Platform code lives only in the backends of `brmble-device` and in marked parts of `brmble-client`. The other crates must compile for Android.
- Audio threads never allocate, lock, log or block.
- Everything received from the network is untrusted: check size and form before use, and never panic on it.
- Never change a threshold, the reference settings or the test corpus to make a test pass. That is an owner decision.
- Do not claim a measurement that was not run. Mark numbers as measured, read or inferred.
- Copied or ported code keeps its licence notice and gets a line in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
- Never commit secrets, certificates with private keys, production addresses or recordings of real conversations.
- Work on a branch and open a PR to `main`.
