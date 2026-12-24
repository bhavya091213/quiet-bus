# Windows work: start here

You own `crates/quietbus-windows/`. Another session owns the engine, macOS and
the UI. Read [DECISIONS.md](DECISIONS.md) and `crates/quietbus-core/src/platform.rs`
first: the `Platform` trait is what you are implementing.

## Working together

1. Work on branches named `windows/<topic>` and open pull requests to `main`.
2. Touch only `crates/quietbus-windows/`, plus `Cargo.lock` for its dependencies.
3. If the `Platform` trait does not fit Windows, open a separate pull request
   that changes only `quietbus-core` and says why. Do not work around it.
4. CI must pass on both systems before a merge.

## Build order

1. **`devices` and `virtual_mic`.** List endpoints with WASAPI. Detect VB-CABLE by
   its playback endpoint. Done when `cargo run -p quietbus` lists real devices.
2. **`start_mic`.** Event-driven shared mode with `IAudioClient3`, using the
   smallest period the driver reports. Pick `input_channel`, run the processor,
   and write to the cable. Correct for clock drift between the two devices.
   Done when Discord hears the processed mic for an hour with no dropouts.
3. **`audio_apps`.** Enumerate audio sessions and resolve process names.
4. **`open_app_bus`.** Start with `AppSource::AppThroughCable`: the app plays into
   a second cable nobody listens to, and process loopback captures that app alone,
   so one cable serves many strips. Not tested yet: check it on a real PC first,
   including Discord, because calls may come through nearly silent. Keep
   `AppSource::Cable` as the fallback. `AppSource::App` returns `Unsupported`,
   because process loopback cannot mute the original.

## Measure on the real PC and write the results here

- [ ] Smallest shared-mode period the audio interface reports
- [ ] Mic-to-cable delay, by recording a click through both paths
- [ ] Delay VB-CABLE adds at 48 kHz
- [ ] CPU use of the whole path, idle and during a game
- [ ] Whether anti-cheat games you play accept VB-CABLE

## Rules

- No allocation, locks, logging or system calls in the audio callback beyond the
  WASAPI buffer calls themselves.
- `unsafe` is denied workspace-wide. Allow it per module, with a `SAFETY` comment
  on each block.
- Unplugging a device must end the stream cleanly, never panic.
