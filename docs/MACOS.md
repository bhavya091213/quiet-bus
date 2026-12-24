# Apple silicon and Metal

Apple silicon is the only Mac target. macOS 28 drops Intel software, so an Intel
build would cost work and soon run nowhere new.

Rule: measure, change one thing, measure again. Keep a change only if it lowers
delay, CPU, energy or dropouts, and record the command and machine.

## Where the time goes

Measured on an Apple M5 Max, release build, 48 kHz, best of 7 runs:

| Work | Share of one core |
|---|---|
| Stereo filters and limiter | 0.11% |
| Stereo, every effect | 0.24% |
| Mono, every effect, 64-frame blocks | 0.20% |

Building for the exact chip (`-C target-cpu=native`) was no faster: 0.27% for
stereo with every effect. The effects are not the bottleneck, so keep the
default build, which also runs on every Apple silicon Mac.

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
