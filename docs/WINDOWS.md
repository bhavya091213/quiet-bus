# Windows handoff

For the person or Claude session working on a real Windows PC.

## Where things stand

The Windows code is being written on a Mac. There it can be compiled and linted
for Windows, but **never run**. Your job is to run it on real hardware, fix what
breaks and record the measurements below.

| Piece | File in `crates/quietbus-windows/src` | State |
|---|---|---|
| Devices and virtual cables | `devices.rs` | compiles only |
| Apps with audio | `apps.rs` | compiles only |
| Noticing changes | `watch.rs` | compiles only |
| Mic path and permission | `mic.rs`, `capture.rs`, `render.rs`, `consent.rs` | compiles only |
| App audio | `bus.rs`, `strip.rs`, `loopback.rs`, `mixer.rs` | compiles only |
| Hardware probe | `examples/probe.rs` | compiles only |
| Installer | `packaging/windows` | compiles only |

Update this table whenever a state changes. The states are: stub, compiles only,
runs on real hardware.

## Set up the PC

1. Install Git, [Rust](https://rustup.rs) and the Visual Studio Build Tools with
   the "Desktop development with C++" workload.
2. Install [VB-CABLE](https://vb-audio.com/Cable/) and restart. It becomes the
   virtual mic. Never turn on Windows test signing for this project. If Windows
   made it the default output, change that back in the Sound settings. Quietbus
   does not follow the default there, or the call would hear every app.
3. For app audio you also need a second virtual cable. Leave it until the mic
   works.
4. Get the code and check that it builds:

   ```powershell
   git clone https://github.com/bhavya091213/quiet-bus.git
   cd quiet-bus
   cargo test
   cargo run -p quietbus
   ```

## Prompt for the Windows session

```text
You are taking over the Windows half of Quietbus, a very light real-time audio
mixer in Rust. Read CLAUDE.md, docs/WINDOWS.md, docs/DECISIONS.md and
crates/quietbus-core/src/platform.rs. You are on the real Windows PC, and the
existing Windows code has only ever been compiled, never run. Work through
"Test in this order" in docs/WINDOWS.md. Fix what fails, record every
measurement in that file, and open one pull request per step. Ask me before you
use my microphone, play sound or change an audio setting.
```

## Test in this order

Do not start a step before the one above it works.

1. **Devices.** `cargo run -p quietbus` lists every input and output with the right
   defaults, and finds VB-CABLE as the virtual mic. Unplug the interface and plug
   it back in: the list follows.
2. **Mic path.** Speak into the interface, with an app recording from
   "CABLE Output". Check both input jacks. Then unplug the interface while it runs:
   the stream ends with a clear message and nothing crashes.
3. **Long run.** One hour in a Discord call with no dropouts, then again with a
   game running.
4. **Apps.** Discord, a browser and a game each appear once, with the right name.
5. **App audio.** Send one app into the second cable and capture it alone with
   process loopback. **Test Discord voice first:** Windows is reported to deliver
   near silence for some call audio
   ([issue 414](https://github.com/microsoft/Windows-classic-samples/issues/414)).
   The strip reports `NoSignal` after a few seconds of exact zeros. Sound that is
   only very quiet is not noticed, so listen as well. In both cases use the
   whole-cable fallback, `AppSource::Cable`. A call where nobody speaks may look
   the same, so check with someone talking.
6. **App audio, changes.** Restart the captured app, change the default output,
   unplug the output, and pause the app for a minute. The strip and the bus carry
   on. If pausing raises the dropout count, process loopback stops sending packets
   while an app is quiet, and `capture.rs` must fill the gap.
7. **Launchers.** Capturing a launcher such as Steam also captures the games it
   started, because loopback takes the whole process tree. Check that this is
   acceptable, and that a game added as well is not heard twice.

## Measurements to fill in

The probe fills in most of this table. Its Windows code has never run, so check
its first results by ear and eye. Start with the read-only run:

```powershell
cargo run --release -p quietbus-windows --example probe
cargo run --release -p quietbus-windows --example probe -- --help
```

Give the PC, Windows version and command with every number.

| Question | Result |
|---|---|
| Smallest shared-mode period the audio interface reports | |
| Delay from mic to cable, from a click recorded through both paths | |
| Delay VB-CABLE adds at 48 kHz | |
| CPU use of the mic path, idle and during a game | |
| Does process loopback hear Discord voice? | |
| Is loopback taken before or after the app's volume and mute? | |
| Who signed the VB-CABLE driver, and does Windows 11 load it? | |
| Do your anti-cheat games accept VB-CABLE? | |

## Working together

1. The Mac session owns everything except `crates/quietbus-windows/` and
   `packaging/windows/`.
2. Use branches named `windows/<topic>` and open pull requests to `main`.
3. If the `Platform` interface does not fit Windows, open a separate pull request
   that changes only `quietbus-core` and says why. Do not work around it.
4. CI must pass on both systems before a merge.

## Code rules

- The audio callback must not allocate, lock, log or make system calls beyond the
  WASAPI buffer calls themselves. Turn on flush-to-zero in audio threads.
- `unsafe` is denied workspace-wide. Allow it per module, with a `SAFETY` comment
  on each block.
- Keep logic that needs no OS call in modules without `#[cfg(windows)]`, so its
  tests also run on the Mac.
- Unplugging a device ends the stream cleanly and never panics.
- `AppSource::App` returns `Unsupported`: process loopback cannot mute the original.
