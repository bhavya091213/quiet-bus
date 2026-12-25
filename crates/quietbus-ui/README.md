# quietbus-ui

The mixer window. It draws with Slint's software renderer and uses no GPU for
drawing. Closing the window keeps the audio running. The tray icon, the Dock and
starting the program again bring the window back; the tray icon and Cmd+Q quit.

```bash
# The real window on a pretend computer: no microphone, no sound
cargo run --release -p quietbus-ui --example fake
# A picture of it, without a screen
cargo run -p quietbus-ui --example screenshot -- target/mixer.png
# On a Mac: checks the Dock, a second copy, the menu bar icon and quitting
cargo run -p quietbus-ui --example shell
```

## Parts

| File | Job |
|---|---|
| `mixer/` | Streams, strips, permissions and errors. Knows nothing about drawing. |
| `strip.rs`, `noise.rs` | What the user can change |
| `meter.rs` | The level tap on the audio thread, and the ruler |
| `view.rs`, `window.rs` | Mixer state to window, and window to mixer |
| `plugins.rs`, `editor.rs` | Plugin rows, the scan, and the windows plugins draw in (macOS only so far) |
| `app.rs` | Start-up, the tray icon and quitting |
| `instance.rs` | Keeps a second copy from running beside the first |
| `macos.rs`, `windows.rs` | Whether the window can be seen, and other system calls |
| `fake.rs`, `fake/` | A pretend platform and pretend noise removal |

A program supplies a `Platform`, a `NoiseLibrary` and a `PluginLibrary`, then
calls `quietbus_ui::run`. The mixer must use the board that `run` hands over.

## Good to know

- The meters rest while the window is closed, minimised or covered. The check for
  a covered window on Windows compiles but has not been run on a PC yet.
- Where apps must play into a virtual cable first (Windows), the user routes each
  app in the system's sound settings and presses Done on its strip. Quietbus
  cannot see whether that is true, so it mixes no app before then.
- The delay under "You hear" adds the slowest strip to the shared output. A
  backend must therefore not count the output device in both.

## Cost

Apple M5 Max, macOS 27.2, release build of the `fake` example with pretend mic
and four app strips, 980 x 740 window at scale 1, 20 seconds of `ps -o cputime`
after 6 seconds of warm-up. Memory is `footprint -p <pid>`. The machine was busy
with other builds.

| State | One core | Memory |
|---|---|---|
| Window open, silent (`-- still`) | 0.15% | 33 MB |
| Window open, five meters moving | 4.95% | 34 MB |
| Window closed, silent (`-- still hidden`) | below 0.05% | 22 MB |
| Window closed, audio running (`-- hidden`) | 0.65% | 23 MB |

The rows with audio include the pretend audio thread and the effects.

Slint's Metal renderer (`renderer-femtovg-wgpu`) used 3.5-4.2% of one core and
406 MB in the same moving-meters state, against 3.5-4.8% and 34 MB for the
software renderer in the same build. So the software renderer stays.
