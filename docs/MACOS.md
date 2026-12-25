# Apple silicon and Metal

Apple silicon is the only Mac target. macOS 28 drops Intel software, so an Intel
build would cost work and soon run nowhere new.

Rule: measure, change one thing, measure again. Keep a change only if it lowers
delay, CPU, energy or dropouts, and record the command and machine.

## Where the time goes

Measured on an Apple M5 Max, release build, 48 kHz. The figures are CPU
instructions per frame of audio (one sample on each channel). Unlike timings,
they barely change when the machine is busy.

| Work | Before | After |
|---|---|---|
| Stereo, rumble filter and limiter (`default`) | 415 | 44 |
| Stereo, every effect, flat EQ (`all`) | 820 | 169 |
| Stereo, every effect and EQ band (`eq`) | 819 | 208 |
| Stereo, the same with the limiter working (`loud`) | 819 | 285 |
| Stereo, the same with a knob always moving (`drag`) | 831 | 230 |
| Mono, 64-frame blocks, rumble filter and limiter | 330 | 37 |
| Mono, 64-frame blocks, every effect, flat EQ | 661 | 163 |

"Before" is the strip with click-free changes, as frozen in
`crates/quietbus-dsp/tests/reference`. To repeat a row, run this once with the
scenario and once with `copy`, subtract, and divide by 28,800,000 frames:

```bash
cargo build --release -p quietbus-dsp --example bench
/usr/bin/time -l target/release/examples/bench all 2 480 600   # stereo
/usr/bin/time -l target/release/examples/bench all 1 64 600    # mono
```

What made it slow, and what changed:

- Every effect ran one frame at a time and checked its glides, channel count and
  bounds each time. Effects now take up to 32 frames and check once. Glides
  still move on every sample.
- Flat EQ bands did full filter work. They are now skipped once silent.
- Dynamics called the library `log10` and `powf` for every frame. Short formulas
  within 0.0001 dB replace them, and the compiler runs four at once with NEON.
- The limiter searched its window even when nothing was loud. It now only delays
  the audio until a peak passes the ceiling.

There are no intrinsics. Fused multiply-add in the filters was tried and
dropped: it cost more in stereo, a little less in mono, and was no more accurate.

The sound is close to the old strip, not identical.
`crates/quietbus-dsp/tests/same_sound.rs` checks the settings picked by hand in
that file at 16, 48, 96 and 192 kHz. It allows this difference, as error level
against signal level:

- steady settings: -115 dB, from the short log and power formulas
- changing settings: -95 dB, but -72 dB at 96 kHz and -60 dB at 192 kHz

These are not limits for every setting. Random settings have wider limits, in
`tests/random_settings`, and none for the worst case at 192 kHz. Changes are allowed more because the old filters were
noisier there: a band moved back to 0 dB kept adding its own rounding noise for
good, and now it goes silent.

An earlier version without click-free changes took 0.11% of one core for stereo
filters and limiter, and 0.24% with every effect. **Measure** the current share
on a quiet machine on mains power. Building for the exact chip
(`-C target-cpu=native`) was no faster then, so keep the default build, which
also runs on every Apple silicon Mac.

## What to optimise, in order

1. **Delay.** Use the smallest stable device buffer (try 32, 64, 128 frames), and
   keep the clock bridge's fill as low as it can go without dropouts.
2. **Scheduling.** Worker threads that feed the audio thread, such as neural
   inference, join the device's audio workgroup
   (`kAudioDevicePropertyIOThreadOSWorkgroup`), so macOS schedules them against
   the audio deadline. Everything else runs at a low priority that suits the
   efficiency cores.
3. **Neural models on the CPU.** Compare the portable runtime with Accelerate's
   BNNS Graph, which Apple tunes for its own chips. Its real-time behaviour is
   opt-in: set `BNNSGraphCompileOptionsSetTargetSingleThread` and supply the
   workspace yourself.
4. **Neural models on an accelerator.** Compare the Neural Engine
   (`MLComputeUnitsCPUAndNeuralEngine`) with the GPU through Metal
   (`MLComputeUnitsCPUAndGPU`). Go to Metal Performance Shaders Graph directly
   only if Core ML adds overhead we can measure. Keep buffers in shared memory
   to avoid copies.
5. **Many bands at once.** Lay out the room profile's filter bank so one NEON
   instruction handles several bands. Prefer code the compiler vectorises; write
   intrinsics only where a benchmark shows a gain, and keep a portable version
   that gives the same result.
6. **The window.** Compare a Metal renderer with the software renderer for CPU,
   GPU, memory and energy, and ship the cheaper one. Draw nothing while hidden.

Metal does not process EQ, dynamics or the room profile. Handing a block of a few
milliseconds to the GPU and waiting for it costs more than doing the maths.

## Choosing the compute target

`ComputeTarget::Auto` picks from measurements, not from a fixed rule. For each
model, record these for CPU, Neural Engine and Metal, both idle and with a game
filling the GPU:

| Figure | Why |
|---|---|
| Median, 99th percentile and worst time per frame | the worst case causes dropouts |
| CPU share | the 1-2% goal |
| Energy | laptops on battery |
| Game frame rate with and without it | the reason Quietbus exists |

A target that misses its deadline falls back to the CPU on its own, and the UI
shows which one is in use.
