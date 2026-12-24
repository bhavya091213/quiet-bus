# Quietbus

Light, real-time audio mixer for macOS and Windows. Rust workspace.
Read `docs/DECISIONS.md` before proposing architecture.
For anything that runs on a Mac, also follow `docs/MACOS.md`.

## Who owns what
- Windows session: `crates/quietbus-windows/` and `packaging/windows/`. Handoff in `docs/WINDOWS.md`.
- Mac session: everything else.
- `crates/quietbus-core/src/platform.rs` is the shared contract. Change it in its
  own pull request.

## Audio thread rules
Code reachable from `BlockProcessor::process` must not allocate, lock, block, log,
panic or make system calls. `crates/quietbus-dsp/tests/realtime.rs` checks
allocation; extend it for new effects.

## Before a commit
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Other rules
- No GPL code or assets: the project is MIT.
- Never state a latency or CPU number without the machine and command behind it.
- Commit with a GitHub noreply address. This repository is public.
