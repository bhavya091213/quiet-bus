# Windows handoff

For the person or Claude session working on a real Windows PC.

Quietbus is a light audio mixer. On Windows it does two jobs:

- **Mic path:** it records your microphone, cleans it and plays it into
  VB-CABLE, a virtual cable. Discord or a game then uses "CABLE Output" as its
  microphone.
- **App audio:** apps play into a second cable that nobody hears. Quietbus
  captures each app there, processes it and plays the result on your speakers.
  This part is called the app bus, and each app in it is a strip.

## Where things stand

The code links and runs on a real Windows 11 PC. The output half works on real
devices. **No microphone and no virtual cable have been tried yet**, so the mic
path and app capture are still unproven. Your job is to finish that, fix what
breaks and record the measurements below.

| Piece | File in `crates/quietbus-windows/src` | State |
|---|---|---|
| Devices | `devices.rs` | runs on real hardware |
| Virtual cables | `cables.rs` | compiles only: no cable was installed |
| Apps with audio | `apps.rs`, `processes.rs`, `sessions.rs`, `app_identity.rs` | runs, but the names it finds were not checked |
| Noticing changes | `watch.rs` | runs, but no change was tried |
| Opening devices and trying again | `wasapi.rs`, `control.rs`, `threads.rs`, `com.rs` | runs on real outputs; no replug was tried |
| Buffer sizes, delay and health | `timing.rs`, `fill.rs`, `health.rs`, `wire.rs` | runs on real outputs |
| Mic path | `mic.rs`, `capture.rs` | compiles only |
| Permission | `consent.rs` | reads the right answer when allowed |
| App audio, output half | `bus.rs`, `render.rs`, `mixer.rs` | runs on real hardware |
| App audio, capture half | `strip.rs`, `loopback.rs`, `routing.rs`, `strip_health.rs` | compiles only |
| Noise removal on CPU or GPU | `noise.rs`, `quietbus-rnnoise`, `quietbus-hip` | runs on real hardware with generated sound, never with a mic |
| Hardware probe | `examples/probe.rs` | the part that only reads runs |
| Test runner | `examples/stream.rs` | `list` and `tone` run; the rest compiles only |
| Installer | `packaging/windows` | CI builds, installs, updates and removes it; no person has used it |

Update this table whenever a state changes. The states are: stub, compiles only,
runs on real hardware.

Not built yet: a mixer window that uses this backend. It should call
`quietbus_windows::noise_removal` in its `ProcessorFactory`, as
`examples/stream/noise.rs` does.

After a change to the dependencies, run `packaging\windows\notices.ps1` and commit
the result. CI fails if you forget.

## Waiting for you

Found by reading the code on the Mac. Both are in your folders, so the Mac session
left them alone. Fix them before anyone gets an installer or measures a delay.

1. **The installer leaves out two licences.** It now packages `quietbus-ui`, which
   contains the DeepFilterNet3 model (MIT) and the Barlow font (OFL 1.1).
   `notices.ps1` only collects Rust crates, so `THIRD-PARTY-NOTICES.txt` names
   neither, and `notices.ps1 -Check` still passes. Install `THIRD_PARTY.md` and
   `crates/quietbus-ui/ui/fonts/OFL.txt` as well: pass both paths from
   `build-installer.ps1`, add `File` and `Delete` lines in `quietbus.nsi`, and add
   both names to the list in `test-installer.ps1`.
2. **App delay counts the output twice.** `StripHealth::stats` in
   `strip_health.rs` adds the output's delay to the strip. The contract in
   `platform.rs` says that a strip leaves it out, and the window and the command
   line both add it again. With 10 ms of capture and 15 ms of output they show
   40 ms, not 25 ms. Remove that addition, and the `output` field if nothing else
   needs it, and add a test that a strip's delay leaves out the shared output.

The window program now embeds `Quietbus.ico` in its own `build.rs`, as
`quietbus.exe` does. That was not run on Windows: check that
`test-installer.ps1` finds the icon.

## Set up the PC

1. Install Git, [Rust](https://rustup.rs) and the Visual Studio Build Tools with
   the "Desktop development with C++" workload.
2. Install [VB-CABLE](https://vb-audio.com/Cable/) and restart. It becomes the
   virtual mic. Never turn on Windows test signing for this project. If Windows
   made it the default output, change that back in the Sound settings. Quietbus
   does not follow the default there, or the call would hear every app.
3. In the Sound settings, set both ends of VB-CABLE to 48000 Hz. At another rate
   Windows converts, and the delay grows.
4. For app audio you also need a second virtual cable, such as VB-Audio's
   CABLE-A or CABLE-B. Leave it until the mic works.
5. Get the code and check that it builds:

   ```powershell
   git clone https://github.com/bhavya091213/quiet-bus.git
   cd quiet-bus
   cargo test
   cargo run -p quietbus
   ```

   On a drive without file owners, such as exFAT, Git refuses to work until you
   follow the advice it prints.

## Prompt for the Windows session

```text
You are taking over the Windows half of Quietbus, a very light real-time audio
mixer in Rust. Read CLAUDE.md, docs/WINDOWS.md, docs/DECISIONS.md and
crates/quietbus-core/src/platform.rs. You are on the real Windows PC. The output
half is tested, the mic path and app capture have never run. Work through
"Test in this order" in docs/WINDOWS.md. Fix what fails, record every
measurement in that file, and open one pull request per step. Read "Known risks"
there before you change code. Ask me before you use my microphone, play sound or
change an audio setting.
```

## Test in this order

Do not start a step before the one above it works.

There is no mixer window yet, so a small test runner starts each part. It passes
the sound on unchanged and prints the state, the dropouts and the calculated
delay. Commands that record or play say so in the help. Stop them with Ctrl+C.

```powershell
cargo run --release -p quietbus-windows --example stream -- --help
```

Replace names such as `Scarlett` with part of a name that `list` prints.

### 1. Devices

```powershell
cargo run --release -p quietbus-windows --example stream -- list
```

- Every input and output is there, with the right channels and defaults. The
  virtual mic is VB-CABLE, and your interface is not marked virtual.
- If VB-CABLE is not found, compare the adapter name, printed in brackets after
  "CABLE Input", with the names in `cables.rs`.
- Unplug the interface, run it again, plug it back in and run it again.
- Play a quiet tone on each output. It must say `PASSED`, and you must hear it. With
  `--silent --times 50`, the handles and threads it prints must not keep growing:

  ```powershell
  cargo run --release -p quietbus-windows --example stream -- tone --output Speakers
  ```

- Rename "CABLE Input" in the Sound settings. The cable is still found.

### 2. Mic path

Start this, then record from "CABLE Output" in another app and speak:

```powershell
cargo run --release -p quietbus-windows --example stream -- mic --input Scarlett --jack 1
```

- The state becomes `Running` and the voice is clean. Repeat with `--jack 2`. A
  jack that does not exist gives a clear error, and so does
  `--input "CABLE Output"`.
- Unplug the interface while it runs. The state shows `Starting` for a second or
  more, then the program ends and says that the device was not found. No crash,
  no hang.
- Unplug it and plug it back in at once: the sound returns and the dropout count
  went up.
- Change the sample rate of the mic, then of the cable, while it runs. The sound
  returns by itself.
- Turn off microphone access for desktop apps in the Windows privacy settings,
  before starting and then while running. Note what `list` prints as the
  permission, and which error or state appears.
- Let another app take the mic in exclusive mode and read the message.
- Start and stop it 50 times. Threads and handles in Task Manager must not grow:

  ```powershell
  cargo run --release -p quietbus-windows --example stream -- mic --input Scarlett --seconds 2 --times 50
  ```

- Add `--noise cpu`, then `--noise gpu`. The voice is clean and the delay grows by
  about 20 ms, or 30 ms on the GPU. The last line says where it ran.

### 3. Long run

One hour in a Discord call, then again with a game running:

```powershell
cargo run --release -p quietbus-windows --example stream -- mic --input Scarlett --seconds 3600
```

- The last line shows 0 dropouts, and the delay did not grow.
- The voice level in "CABLE Output" does not drop when the call starts.
- If dropouts appear, raise `WAKE_MARGIN_MS` in `timing.rs` and note the change.
- Meanwhile measure the CPU with the process id it printed, as shown below.

### 4. Apps

Play sound in Discord, a browser, Steam and a game, then run `list` again.

- Each app appears once, with a readable name. A game started from Steam is
  separate from Steam. Windows' own sounds are not listed.
- Known gaps: Java games may show Java's name, and a game with anti-cheat may be
  listed by its file name only.

### 5. App audio

Install the second cable and run `list`: the mic must still use VB-CABLE. In
Settings > System > Sound > Volume mixer, set the app's output to the second
cable. Then start one of these:

```powershell
cargo run --release -p quietbus-windows --example stream -- app Discord
cargo run --release -p quietbus-windows --example stream -- cable
```

- You hear only the copy from Quietbus. If you hear the app twice, it is not
  playing into the cable.
- **Test Discord voice first**, with someone talking. Windows is reported to
  deliver near silence for some call audio
  ([issue 414](https://github.com/microsoft/Windows-classic-samples/issues/414)).
  A few seconds of exact zeros show as `NoSignal`. Sound that is only very quiet
  is not noticed, so listen as well. In both cases use `cable`, which captures the
  whole cable. A call where nobody speaks can also show `NoSignal`.
- Two apps at once, with the first one removed after 20 seconds. Listen for clicks:

  ```powershell
  cargo run --release -p quietbus-windows --example stream -- app Discord Chrome --remove-after 20
  ```

- Start and stop it 50 times with `--seconds 2 --times 50`, as for the mic.

### 6. App audio, changes

Keep `app` running for all of these:

- Close and restart the captured app. The strip carries on by itself.
- Change the default output, then unplug the output. The bus moves. Each change
  counts as at least one dropout, because there is a short gap.
- Make "CABLE Input", and then the app cable, the default output. The bus stays on
  the device it was using. If you then start a new bus, it gives a clear error.
- Pause the app for a minute. If the dropout count rises, process loopback stops
  sending packets while an app is quiet, and `capture.rs` must fill the gap.
- Leave it idle for ten minutes. The `quietbus-watch` thread uses no measurable
  CPU, and the handle count does not grow.
- Restart the "Windows Audio" service. `list` works again within a few seconds.

### 7. Launchers

Capturing a launcher such as Steam also captures the games it started, because
loopback takes the whole process tree. Check that this is acceptable, and that a
game added as well is not heard twice.

### 8. Installer

CI builds the installer, installs it, updates it and removes it on every pull
request. To do it by hand, install [NSIS 3](https://nsis.sourceforge.io/Download), then:

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\test-build.ps1
powershell -ExecutionPolicy Bypass -File packaging\windows\build-installer.ps1
```

Run `packaging\windows\test-installer.ps1` with the installer's path, but only on
a spare Windows account. Then work through "Not tested yet" in
[its README](../packaging/windows/README.md).

### Not covered by a command

These need the mixer window or a small addition to the test runner:

- `changes()` grows once for each device or app change, and stays still otherwise.
- `devices()` called from a UI thread does not break drag and drop or file dialogs.
- `AppSource::App`, and the mic cable as an app source, are refused.
- `request_mic_permission()` opens the right page of the Windows settings.

## Measurements to fill in

The probe fills in most of this table. Only the part that reads has run, so check
the first results of the others by ear and eye. It shares only the cable rules with
the backend, so a good probe result does not prove that the backend works.

```powershell
# Reads only: Windows build, devices, periods, cables, driver signer.
cargo run --release -p quietbus-windows --example probe
# Delay of VB-CABLE. PLAYS quiet clicks. No other app may record from the cable.
cargo run --release -p quietbus-windows --example probe -- --click
# Delay of the mic path. RECORDS the mic and the cable while you clap about every
# two seconds. Add --mic and part of a name to pick the input.
# Start the mic path from step 2 in another window first.
cargo run --release -p quietbus-windows --example probe -- --mic-delay
# Volume and mute. PLAYS a quiet tone, RECORDS it from the output and changes the
# probe's own volume.
cargo run --release -p quietbus-windows --example probe -- --loopback-tone --change-volume
# Discord voice. RECORDS while someone else talks in the call.
cargo run --release -p quietbus-windows --example probe -- --loopback discord
# CPU use over 30 seconds, with the process id that the test runner printed.
cargo run --release -p quietbus-windows --example probe -- --cpu 1234
```

- `--click` should return about 20 clicks and 0 gaps. A delay of 250 ms or more, or
  other sound in the cable, gives an error.
- After `--change-volume`, check in the volume mixer that the volume came back.
  Repeat it once and press Ctrl+C halfway: it must come back then too.
- The goals are under 10 ms added by the mic path and 1-2% CPU. An interface that
  only offers 10 ms periods cannot meet the first one in shared mode.
- Remove personal device names before you commit the results.

Give the PC, Windows version and command with every number.

| Question | Result |
|---|---|
| Smallest shared-mode period the audio interface reports | 10 ms, on a Focusrite USB interface and on a monitor. The PC's own digital output: 2.7 ms (PC A, `probe`) |
| Delay that Quietbus adds in the output, calculated | 13.8 ms on the Focusrite, 4.6 ms on the digital output (PC A, `stream tone`) |
| Delay from mic to cable, from a click recorded through both paths | |
| Delay VB-CABLE adds at 48 kHz | |
| CPU use of the mic path, idle and during a game | |
| Does process loopback hear Discord voice? | |
| Is loopback taken before or after the app's volume and mute? | |
| Who signed the VB-CABLE driver, and does Windows 11 load it? | |
| Do your anti-cheat games accept VB-CABLE? | |

PC A: i5-10600K, 32 GB, RX 6900 XT, driver 32.0.21045, Windows 11 Pro build 26300.
It was not idle during any measurement.

### Output

- A Focusrite USB interface takes two 10 ms blocks at once when it starts and wakes
  up to 24 ms later. That made a gap in 15 of 15 starts. The output now plays silence
  for its first five wakes, and 50 of 50 starts had no gap
  (`stream tone --silent --seconds 1 --times 50`). Handles went from 167 to 172 and
  threads stayed at 8.
- The bridge between two clocks used to hold too little for a device with 10 ms
  blocks: 465 dropouts in 10 simulated seconds, now none (`cargo test`).

### Noise removal on the CPU or an AMD GPU

`quietbus-hip` uses only the HIP runtime that AMD's display driver installs. No
ROCm SDK is needed. Without a GPU, or when it is late too often, the CPU takes over.

RNNoise on PC A, one 10 ms hop at a time for 2,000 hops, with
`cargo run --release -p quietbus-hip --example hip_bench`:

| | Median | p99 | Worst | Processor time |
|---|---|---|---|---|
| GPU, whole round trip | 1.53 ms | 2.31 ms | 2.62 ms | 7.8% of one core, with the CPU check in the same program |
| CPU, network only | 0.11 ms | 0.16 ms | 0.23 ms | not measured by itself |

- Both give exactly the same result. **The CPU stays the default**: this model is so
  small that starting work on the GPU costs more than the work. The GPU path is for
  larger models later, and experimental until then.
- The GPU also adds 10 ms of delay, because it runs on a thread of its own.
- One earlier run, with other builds running, had 1 late hop in 3,000. A late hop is
  done again on the CPU.
- Not tested: a game on the same GPU, several GPUs, a driver that hangs or is updated
  while in use, and drivers older than HIP 6.4.

## Known risks

Start here when something fails. Most likely first:

1. **Cable names.** Pairing needs the adapter names "VB-Audio Virtual Cable" and
   "VB-Audio Cable A" to "D". They come from memory, not from a source.
2. **Process loopback.** Microsoft asks for Windows build 20348 or newer. Its
   sample records 16-bit at 44.1 kHz. Quietbus asks for 32-bit float at 48 kHz and
   assumes a 10 ms period. Neither is tested.
3. **Delay.** If the interface or the cable only offers 10 ms periods, the 10 ms
   goal cannot be met. The printed delay is calculated from buffer sizes.
   It leaves out converters, drivers and the cable's own delay.
4. **Slow outputs.** An output that plays nothing for about a second is opened
   again. A Bluetooth headset that needs longer to start could be reopened over
   and over. If so, raise `STUCK_CHECKS` in `fill.rs`.
5. **Growing and shrinking delay.** After a gap the output keeps more audio
   waiting. It gives that up in steps, each after 30 seconds of playing, unless
   late wakes still use it. These values in `fill.rs` are guesses.
6. **Margins and retries.** In `timing.rs`, the 1.5 ms margin and the rule that a
   capture period over 3 ms waits in full are not measured. A mic that sends nothing
   for about two seconds is opened again. A strip gives up after about nine seconds
   of failed attempts.
7. **Dropout counts.** One long stall can count more than once, because the
   microphone, the bridge between the clocks and the output each notice it.
8. **Privacy settings.** Windows may send plain silence instead of an error when
   the microphone is blocked. The permission it reports to a desktop app may also
   be wrong.
9. **Sound effects of the PC maker** may still apply to the mic, because raw
   capture mode is not used.
10. **A device you pick yourself is respected**, even the mic's cable. Then the call
   hears every app. Decide whether the UI should refuse it.
11. **Allocation on audio threads** was checked by reading, not by a test. The
    Windows loops have no allocation test yet.

A cable of our own could replace VB-CABLE one day. See
[WINDOWS-DRIVER.md](WINDOWS-DRIVER.md), which is research only.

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
