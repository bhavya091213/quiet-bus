# quietbus-ui

The mixer window. It draws with Slint's software renderer and uses no GPU for
drawing. Closing the window keeps the audio running; the tray icon brings the
window back and quits the program.

```bash
# The real window on a pretend computer: no microphone, no sound
cargo run --release -p quietbus-ui --example fake
# A picture of it, without a screen
cargo run -p quietbus-ui --example screenshot -- target/mixer.png
```

## Parts

| File | Job |
|---|---|
| `mixer/` | Streams, strips, permissions and errors. Knows nothing about drawing. |
| `strip.rs`, `noise.rs` | What the user can change |
| `meter.rs` | The level tap on the audio thread, and the ruler |
| `view.rs`, `window.rs` | Mixer state to window, and window to mixer |
| `app.rs` | Start-up and the tray icon |
| `fake.rs` | A pretend platform |

A program supplies a `Platform` and a `NoiseLibrary`, then calls
`quietbus_ui::run`.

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
