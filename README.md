# Quietbus

A very light audio mixer for macOS and Windows. It cleans up your mic before
Discord, Zoom or a game hears it, and tames what those apps play back to you.

> **Early days.** The Mac app builds and its parts pass their tests on a
> pretend computer. Nobody has yet used it with a real microphone or real apps,
> or listened to the result. Most Windows code has been checked by the
> compiler from a Mac, but the Windows program has never been built. VST3 plugins cannot be added to a strip yet.

![The mixer window](docs/window-normal.png)

*Drawn by the real window code on a pretend computer. The apps, levels and
figures along the bottom are made up.*

## Goals

| Goal | Target |
|---|---|
| Added mic delay, no neural noise removal | under 10 ms |
| CPU | 1-2% of the machine |
| GPU | none by default; optional for the strongest noise removal |
| Price | free, open source, no account |

## What works today

Checked by automated tests, not by ear:

- One strip for your mic and one for each app, with volume, mute, rumble filter,
  3-band EQ, de-esser, compressor and pop limiter
- Noise removal for the mic: a sample of your room, RNNoise or DeepFilterNet3.
  The window lists only the models in the build, with the delay each one adds
- A choice of microphone and of the output where you hear apps
- Settings that are remembered, and audio that goes on when the window closes
- Tests that fail if the audio path allocates memory

Not there yet: plugins on strips, and noise removal controls for app strips.
The scanner that opens plugin files one by one is in the app, but nothing starts
it yet.

## Build

Needs Rust 1.96 or newer.

```bash
cargo test
cargo run --release -p quietbus-ui --example fake   # pretend computer, no sound
packaging/macos/build-app.sh                        # target/macos/Quietbus.app
drivers/macos/scripts/build.sh                      # the virtual mic
```

The build scripts install nothing. To try the app with your own mic and apps,
follow [docs/MAC-TEST.md](docs/MAC-TEST.md).

## Remove the virtual mic on a Mac

Dragging Quietbus.app to the Trash leaves Quietbus Mic installed. Remove the mic
first. This asks for your password, and all sound stops for a moment:

```bash
bash /Applications/Quietbus.app/Contents/Resources/uninstall-mic/uninstall.sh
```

If you built it from source, run `drivers/macos/scripts/uninstall.sh` instead.
Both move the driver into your Library folder and delete nothing.

## Plugins and the Mac's library check

macOS normally lets a protected app load only libraries signed by Apple or by
the app's own developer. Plugins come from other developers, so a program that
opens them must switch that check off with the entitlement
`com.apple.security.cs.disable-library-validation`.

The trade-off: that program will then run any library it is pointed at, and the
code gets the program's permissions. Only the scanner has the entitlement today,
and the app itself keeps the check.

The scanner is a separate process, so a plugin that crashes does not take the
mixer down. That is not proven to protect your privacy. macOS treats a program
started by Quietbus as part of Quietbus, so a harmful plugin might be able to use
your microphone while it is only being scanned. This has to be tested before
anything starts the scanner. Hosting plugins inside the app will need the
entitlement there too, and a harmful plugin could then use the app's microphone
access.

## Layout

| Crate | Job |
|---|---|
| `quietbus-dsp` | Audio effects. No OS code. |
| `quietbus-core` | The interface each OS must provide, and the mic chain. |
| `quietbus-noise` | Joins the room profile and the neural models for the mixer. |
| `quietbus-macos` | Core Audio backend. |
| `quietbus-windows` | WASAPI backend. |
| `quietbus-mixer` | Strips, settings, saving, and keeping streams open. |
| `quietbus-ui` | The window, and the program inside Quietbus.app. |
| `quietbus-plugins` | VST3 hosting and the scanner. Not joined to the mixer yet. |
| `quietbus-neural`, `quietbus-denoise` | The voice models and the room profile. |
| `quietbus-rnnoise`, `quietbus-hip` | RNNoise for the Windows backend, on the CPU or an AMD GPU. |
| `quietbus-eval` | Compares noise removal choices on generated sound. |
| `quietbus` | A small command-line program for trying the mic path. |

See [docs/DECISIONS.md](docs/DECISIONS.md) for why it is built this way.

## Licence

MIT
