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
5. After adding, moving or removing a plugin, repeat step 3. Offer the chain to
   the running stream's feed and drop the stream only if that is refused.
   Until then a removed plugin's place passes audio through.

A `ProcessorFactory` may be called again on a backend thread when the format
changes. Plugins cannot be prepared there. The factory must return an empty or
dry processor and ask the UI thread to restart the stream in the new format.

## Replacing plugins while audio runs

`LiveChain` plays a chain and `ChainFeed` replaces it without a restart, as long
as the total delay and the format stay the same. The audio thread only swaps
pointers; the old chain goes back to the feed to be freed. A new chain whose
plugins have a delay starts with that much silence. When the delay differs,
`offer` gives the chain back and the stream must be restarted with it. A dropped
stream leaves its newest chain for the next one (`reclaim`), so a restart for
another reason needs no new preparation. On a mic, `MicChain::with_insert` puts
the plugins after noise removal and before the strip with its limiter.

## In the Mac app

Quietbus.app holds the scanner in `Contents/Helpers` and starts it when the user
presses "Add a plugin". The app and the scanner may both load libraries from
other developers; `packaging/macos/README.md` explains the cost.

## Plugins on mixer strips

| Part | State |
|---|---|
| `PluginLibrary`, with `InstalledPlugins` as the real one | Built |
| Saved lists: `mic_plugins` and `app_plugins` in the settings file | Built |
| `PluginBoard`, one `StripPlugins` mailbox per strip, `Mixer::with_plugins` | Built |
| A `LiveChain` before the `ChannelStrip` of every mic and app stream | Built |
| `PluginDesk` on the main thread, with the crash marker and loop guard | Built |
| Restarting a strip for a new delay, on the mixer's next tick | Built |
| `plugin_delay_frames` in `StripSnapshot` | Built |
| Controls in the window, and `Mixer::with_plugins` in the app | Built |
| Plugin windows | Built for macOS (`editor.rs` in `quietbus-ui`), not for Windows |

The limiter sits after the plugins, so a loud plugin is held at its ceiling. If
the user switches the limiter off, nothing holds a plugin back.

Dropping a `LiveChain` takes a short lock. Checked by reading, not by running:

| Backend | Where a processor is dropped |
|---|---|
| macOS mic | By the owner of the stream, after the device callback was removed |
| macOS app | By the owner of the stream, after the audio thread gave up the slot |
| Windows app | On a control thread: the audio thread hands it back through a queue |
| Windows mic | **On the playing thread**, after its last block. No sound is left to disturb, but `mic.rs` should lend the source to that thread and drop it after the join |

### The design

`Mixer` runs on its own thread and plugins must stay on the main thread, so the
work is split. No plugin object ever crosses.

| Main thread: a desk that is not `Send` | Mixer thread: `Mixer` |
|---|---|
| Owns one `PluginRack` per strip | Owns streams and the settings file |
| Loads, prepares, polls, opens and closes editors | Opens and restarts streams |
| Edits the list, captures plugin state | Copies changed lists into the settings on `tick` |

They share one locked mailbox per strip, which no audio thread touches:

1. The mixer publishes the saved lists and which strips exist. It opens streams
   at once and never waits for a plugin.
2. The `ProcessorFactory` takes the waiting chain, or reclaims the last
   stream's. If neither fits the format it plays dry and notes the format.
3. The desk sees the note, prepares the rack for that format and offers the
   chain to the feed. Only if the delay differs does it leave the chain in the
   mailbox and ask the mixer to restart that strip. If the format has moved on
   meanwhile, it prepares again instead.
4. The desk loads one plugin per tick, so the window stays usable.

Loop guard, for each plugin's own requests and for each strip's format changes:
wait until requests stop for half a second, then double the wait after every
restart. After the sixth, stop following and say so. A request after a calm
minute, or any change by the user to that strip, starts afresh.

A saved entry holds file, class, name, vendor, version, bypass and state. An entry that
cannot be found, loaded, restored or prepared stays in the list with the reason
and its last state until the user retries or removes it.

The crash marker is a small file that names every plugin on trial: from just
before it is loaded, first plays or its window opens until 10 seconds after that
worked. Plugins are only prepared while their strip has a stream, so a trial always
covers the first sound. A crash leaves the file behind, and those plugins are held at every start until the user retries, adds or
removes them. Two plugins on trial together are both held. A crash after the
trial blames nobody. Quitting by force during a trial looks like a crash.

The window does this (`plugins.rs` in `quietbus-ui`):

1. Creates the desk on the main thread and calls `tick` with every meter refresh,
   or once a second while the window is closed.
2. Gives `open_editor` a native view, and acts on `DeskEvent`.
3. Drops the desk before the mixer. That saves the plugins' last settings, which
   are otherwise saved when an editor closes or `capture` is called.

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
