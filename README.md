# Quietbus

A very light audio mixer for macOS and Windows. It cleans up your mic before
Discord, Zoom or a game hears it, and tames what those apps play back to you.

> **Early days.** The shared audio engine works and is tested. The macOS
> backend runs from the command line; app capture has not been tried on real
> apps yet. The Windows backend is a stub.

## Goals

| Goal | Target |
|---|---|
| Added mic delay, no neural noise removal | under 10 ms |
| CPU | 1-2% of the machine |
| GPU | none by default; optional for the strongest noise removal |
| Price | free, open source, no account |

## What works today

- Rumble filter, 3-band EQ, de-esser, compressor and pop limiter
- Lock-free settings, so the UI can never stall the audio
- Tests that fail if the audio path allocates memory

## Build

```bash
cargo test
cargo run --release -p quietbus-dsp --example bench
```

## Layout

| Crate | Job |
|---|---|
| `quietbus-dsp` | Audio effects. No OS code. |
| `quietbus-core` | The interface each OS must provide, and the mic chain. |
| `quietbus-noise` | Joins the room profile and the neural models for the mixer. |
| `quietbus-macos` | Core Audio backend. |
| `quietbus-windows` | WASAPI backend. |
| `quietbus` | The program itself. |

See [docs/DECISIONS.md](docs/DECISIONS.md) for why it is built this way.

## Licence

MIT
