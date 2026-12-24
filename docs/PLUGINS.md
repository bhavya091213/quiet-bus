# Plugins

Users can add their own VST(R) 3 effects to a mic or app strip. VST is a
registered trademark of Steinberg Media Technologies GmbH. Quietbus is not
affiliated with Steinberg.

The code is in `crates/quietbus-plugins`.

## Decisions

| Topic | Decision |
|---|---|
| Formats | VST3 effects. CLAP and Audio Units can follow behind the same traits in `host.rs`. |
| VST2 | Not possible: Steinberg no longer licenses it to new projects. Say so in the UI, because many older plugins are VST2. |
| Scanning | `quietbus-plugin-scan` opens one file at a time in a child process with a time limit |
| Hosting | Inside the app, which adds no delay beyond the plugin's own |
| Order | Any number of plugins per strip, in the user's order |
| Bypass | 10 ms crossfade to a dry signal held back by the same delay |
| Loaded files | Stay loaded until the app exits, because system frameworks can keep pointers into them |

**A crashing plugin takes Quietbus down and stops the audio.** The scan only
catches plugins that crash while being opened. A plugin can also cause dropouts
by blocking inside its own processing. We cannot prevent either in this mode.

## Delay

- `PluginRack::slots` gives each plugin's reported delay;
  `PluginChain::latency_frames` gives the sum. The UI must show both.
- We show what the plugin reports. A plugin that reports a wrong delay cannot be
  detected here. More than 480,000 frames is refused.
- Bypass keeps the delay and the CPU cost. Only removing the plugin saves them.
- When a plugin changes its delay, `poll` returns `RestartNeeded`. The chain
  keeps its old number until the app restarts the stream. A delay announced
  while the plugin starts is already included and causes no restart.
- Delayed app audio lags behind the picture in games and video.

## Using it

Everything except `PluginChain` belongs on the UI thread, which on macOS must be
the main thread. The plugin's own window needs that thread's event loop.
`Vst3Plugin` cannot be moved to another thread, but `load` does not check which
thread it is called on.

1. Run `scan::scan_file` on a background thread for each result of
   `scan::find_files(&scan::standard_folders())`. Offer entries with
   `is_effect`.
2. `Vst3Plugin::load`, then `PluginRack::push`.
3. `PluginRack::prepare` with the stream format, then hand the chain to the
   backend's `ProcessorFactory`.
4. Call `poll` with every meter refresh and act on the events.
5. After adding, moving or removing a plugin, drop the stream and repeat step 3.
   Until then a removed plugin's place passes audio through.

A `ProcessorFactory` may be called again on a backend thread when the format
changes. Plugins cannot be prepared there. The factory must return an empty or
dry processor and ask the UI thread to restart the stream in the new format.

## When a plugin misbehaves

| Problem | Result |
|---|---|
| NaN or infinity | Switched off at once, `Faulted(BadSamples)` |
| One failed block | That block plays dry; its setting changes are sent again |
| 10 failed blocks in a row | Switched off, `Faulted(KeepsFailing)` |
| Stuck in processing while being removed | Left in memory after 2 seconds, never freed |

A plugin that was switched off is tried again at the next `prepare`.

## macOS signing

The Hardened Runtime only loads code signed by Apple or by us. The app and
`quietbus-plugin-scan` therefore both need
`com.apple.security.cs.disable-library-validation`. This weakens the app: plugin
code runs with Quietbus's own permissions, including the microphone. Tell the
user before the first plugin loads. Some plugins may need further entitlements;
that is **not tested**.

## Licences

| Part | Licence |
|---|---|
| [`vst3`](https://github.com/coupler-rs/vst3-rs) bindings | MIT or Apache-2.0 |
| `core-foundation-sys` (macOS) | MIT or Apache-2.0 |
| `libloading` (Windows) | ISC |

No code was copied from Splitwave or the Steinberg SDK. Never use the GPL
`vst3-sys` crate.

## Limits

- No instruments, MIDI, side chains or surround. A side chain hears silence.
- A mono strip runs a stereo-only plugin with the voice on both sides and
  averages the result. A stereo strip refuses a mono-only plugin.
- Intel-only plugins are listed as unusable on Apple silicon.
- Meters inside a plugin's window may not move, because values the plugin sends
  back are not collected yet.
- The host does not create message objects for plugins yet. Some plugins need
  them between their sound and window halves.
- `open_editor` needs a native view from the UI and is **not tested** with a
  real window. Set the scale factor on Windows before relying on it there.
- A separate-process mode fits behind `PluginInstance`. **Measure** its delay
  before offering it.
- No commercial plugin has been tried yet, and nothing has run on Windows.
