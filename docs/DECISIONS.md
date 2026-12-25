# Decisions

Platform facts below come from a web research pass in December 2026. Anything
marked **measure** has no reliable published answer and needs a test on real
hardware before we depend on it.

## Product

| Topic | Decision |
|---|---|
| Audience | Free for everyone, MIT licence |
| Mic delay | As low as possible, under 10 ms without neural noise removal |
| CPU | 1-2% of the machine |
| Apps | Detect every app that plays audio; each gets its own strip |
| Output | A virtual mic the user selects in Zoom, Discord or a game |
| Crash | The user switches back to their real mic. No watchdog. |
| Self-monitoring | Optional, later |

## Noise removal

The user picks from a list and always sees the delay each choice adds. This
section replaces any earlier Off/Instant/Light/Strong wording in a task.

| Choice | Licence | Added delay | Cost per second of audio |
|---|---|---|---|
| Room profile (own code, called "Instant") | MIT | no look-ahead | 26 M instructions |
| [RNNoise](https://github.com/xiph/rnnoise) | BSD-3 | 28 ms | 68 M instructions |
| [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) | MIT or Apache-2.0 | 48 ms | 212 to 291 M instructions before the loud speech fix below, about 310 M after |
| [DPDFNet-2 48 kHz HR](https://github.com/ceva-ip/DPDFNet), **left out for now** | Apache-2.0 | about 60 ms | 2.42 GMAC, about 11 times DeepFilterNet3 here |
| DPDFNet-8 48 kHz HR, **left out** | Apache-2.0 | about 60 ms | 7.17 GMAC, too slow here |

`quietbus-neural` must ship every neural row behind one `Denoiser`
implementation style, so adding a model means adding one file. Finish and test
them in table order. Leave out a model that cannot run in real time on one core
of the test machine, and record the measurement here.

The Windows backend has its own RNNoise in `quietbus-rnnoise`, because
`quietbus-hip` runs that network on an AMD GPU. `quietbus-neural` cannot do that.

### Measurements

Apple M5 Max, macOS, one thread, `/usr/bin/time -l` on the release build of
`cargo run --release -p quietbus-neural --example clean_file -- <model> <in> <out>`.
Each figure is for one 10 ms frame, from 10.6 s of audio minus a one-frame run.
**The machine was busy** (load average 180 to 200), so CPU time is too high.
Instruction counts hardly change with load.

| Model | Instructions | Cycles | CPU time under load | Delay of the model |
|---|---|---|---|---|
| DeepFilterNet3 | 3.1 million | 2.0 million | 0.7 ms | 30 ms |
| DPDFNet-2 | 33 million | 15 million | 4.9 ms | 50 ms |
| DPDFNet-8 | 97 million | 46 million | 15.4 ms | 50 ms |

The delay was measured by lining up input and output. Filling a hop adds 10 ms,
which gives the 60 ms above; the block and the worker's deadline come on top.

DPDFNet-8 needs more than 10 ms per frame, so it is left out. The runtime is the
limit: onnxruntime took 5.0 ms (1.9 ms for DPDFNet-2), also on the busy machine.
Repeat this on an idle one before a final decision.

### DPDFNet-2 misses its deadlines

`build` returns `Unsupported` for DPDFNet-2. The code, weights and tests stay, and
`NeuralDenoiser::new` still runs it for measurements. A failed block plays the raw
mic, so the listener would hear the noise come and go.

Share of failed blocks, 128 frames at device pace for 10 s, two runs each, from
`cargo run --release -p quietbus-neural --example worker_cpu -- <deadline in ms>`.
Apple M5 Max on mains power, **busy machine** (load average 49 to 93):

| Model | 5 ms deadline | 20 ms deadline |
|---|---|---|
| RNNoise | 0.03%, 0% | 0.08%, 0.03% |
| DeepFilterNet3 | 0%, 1.17% | 0%, 0.03% |
| DPDFNet-2 | 95.9%, 97.0% | 91.9%, 98.6% |

- An earlier review with 20 s runs at a load average of 135 to 265 saw 58% to 75%
  at 5 ms and 86% to 99% at 20 ms.
- **No idle figure exists yet.** The likely cause here is the fight for CPU cores.
  In the same worker, a stand-in that sleeps 4.5 ms per frame failed 0% to 1.3% of
  blocks, and one that computes for 4.5 ms failed 3% to 65%.
- An idle machine may pass, but 15 million cycles are about 4.7 ms on a 3.2 GHz core,
  so a slower Mac has little margin at 5 ms.
- To offer it again: run the command above on an idle machine, record the result
  here, and choose the default deadline from it.
- The worker still processes late frames instead of skipping them. Skipping resets
  the model, which costs its whole delay again: 30 ms for DeepFilterNet3. Working
  off a full queue of 8 frames costs it about 6 ms of CPU. Look at this again
  together with a slow model.

### Silence

DeepFilterNet3 and DPDFNet-2 stop their networks after five silent frames (below
about -70 dBFS), once the last sound has left the model. DPDFNet-2 then needs about
0.13 million instructions per frame instead of 33 million (`clean_file` on 20 s of
zeros minus a one-frame run, same method as above).

The network's memory is kept, not reset, so speech after a pause sounds as if there
had been no pause. Without this, DPDFNet-2 removed most of an artificial voice after
5 s of silence: 36 dB less than at the start.

Both match the official streaming code on the same input: the largest difference
is 1.2e-6 for DPDFNet-2 and 5.2e-7 for DPDFNet-8, where full scale is 1.
`crates/quietbus-neural/reference/official.py` runs the official side.

### Core ML on Apple silicon: first measurements

**Decision: no accelerator for these models yet.** `Accelerator` and `Auto` run on the
CPU, and `NeuralDenoiser::compute` says so; the UI must show that value. The figures
below come from Python and Swift probes. Worker deadlines, fallback and load time are
untested. A Core ML backend is separate work and starts with a side-by-side
measurement against tract in Rust.

`reference/to_coreml.py` in `quietbus-neural` converts the official files, one frame
per call. Apple M5 Max, macOS 27.2, **busy machine** (load average 110 to 230), 200
frames back to back with `reference/coreml_probe.py`. Times are per 10 ms frame and
include Python's overhead. Under this load the worst times mostly show the queue for
a CPU core.

| Model | Precision | Core ML setting | Median | 99th percentile | Worst | Process CPU |
|---|---|---|---|---|---|---|
| DeepFilterNet3 | 32 bit | CPU only | 0.48 ms | 33 ms | 47 ms | 0.55 ms |
| DeepFilterNet3 | 16 bit | CPU and Neural Engine | 0.46 ms | 53 ms | 78 ms | 0.51 ms |
| DeepFilterNet3 | 16 bit | CPU and GPU | 0.77 ms | 79 ms | 103 ms | 0.79 ms |
| DPDFNet-2 | 32 bit | CPU only | 1.03 ms | 47 ms | 74 ms | 1.17 ms |
| DPDFNet-2 | 32 bit | CPU and Neural Engine | 1.00 ms | 73 ms | 103 ms | 1.05 ms |
| DPDFNet-2 | 32 bit | CPU and GPU | 1.87 ms | 74 ms | 173 ms | 1.21 ms |

- **Every row ran on the CPU, as far as Core ML tells.** `MLComputePlan` prefers the
  CPU for every operator in every setting. In 16 bit the other devices support all
  operators of DeepFilterNet3 and nearly all of DPDFNet-2, so this is Core ML's
  choice. The Neural Engine takes no 32-bit operators.
- **Metal is worse.** Forced onto the GPU with MPSGraph (`reference/metal_probe.swift`,
  500 frames, one every 10 ms, 16 bit, random input), DeepFilterNet3 took 3.3 ms in
  the median, 22 ms at the 99th percentile, 55 ms at worst and 2.3 ms of CPU.
  DPDFNet-2 took 20, 34 and 40 ms and 28 ms of CPU: it cannot keep up.
- The Neural Engine itself has no figure: no public setting found so far forces it.
- **Difference from onnxruntime on the CPU.** DeepFilterNet3: 8e-7 on the gains and
  4e-7 on the filter in 32 bit, 0.008 and 0.005 in 16 bit. DPDFNet-2: 3.4e-6 of full
  scale in 32 bit (52 dB below the signal). In 16 bit its output is wrong.
- **The gain is Core ML's CPU code.** About 1.1 ms of CPU for DPDFNet-2, against 4.9 ms
  for tract above. Those were separate runs under different loads; repeat them side
  by side before switching.

### Why DeepFilterNet3 scored 6.9 dB

The low SI-SDR on DeepFilterNet's own sample (`assets/noisy_snr0.wav` against
`assets/clean_freesound_33711.wav`) was real damage, not a measuring error, and it
came from a shortcut around the model, not from its weights.

- Alignment: the best match is at the reported delay for every model, and no shift
  by part of a sample scores higher.
- Gain: SI-SDR ignores it. The sample holds the clean voice at twice its level.
- Band limits: the voice is in phase with the clean file in every band, so no
  filter is in the way.
- The shortcut: above an estimated 20 dB of speech over noise, libDF's default
  settings skip the second stage and use the band gains alone. The gains are wrong
  for the lowest 4.8 kHz, which that stage normally replaces. It hit 7% of the
  frames, the loudest ones. libDF's own command line tool raises the limit to 35 dB,
  which switches the shortcut off.

A separate version of the model on onnxruntime, without shortcuts, scored 20.0 dB,
and 6.8 dB with this one switched on. Quietbus no longer takes it.

| Same sample | SI-SDR |
|---|---|
| Unprocessed | 6.0 dB |
| RNNoise | 15.3 dB |
| DeepFilterNet3, with the shortcut | 6.9 dB |
| DeepFilterNet3, now | 19.9 dB |
| DPDFNet-2 | 22.1 dB |
| DPDFNet-8 | 22.4 dB |

This is one recording. It explains the odd score; it does not rank the models.

What the user can change (`DenoiseSettings`):

- the room profile and a neural model separately, or both together
- how much each one removes
- CPU or accelerator for the neural model
- a different choice for each strip, so Discord's incoming audio can be cleaned
  too. App strips start with no neural model, to avoid delaying what you hear.

The UI also offers presets: Gaming (room profile only), Meeting (profile plus
DeepFilterNet3) and Maximum (the strongest model that runs well here).

Later candidates: Apple's built-in voice isolation on macOS, and NVIDIA's AFX
SDK for RTX cards once its redistribution terms are checked.

Neural delay comes from the model's window and look-ahead, so a GPU cannot
shorten it. The first three rows were measured on an Apple M5 Max with 128-frame
blocks. [NOISE.md](NOISE.md) has the commands, the room echo results and limits.

## CPU or GPU

EQ, de-essing, compression and limiting always run on the CPU. They cost little,
and each sample depends on the one before it, which suits a GPU badly.

The CPU/GPU switch applies to neural noise removal only. The CPU is the default.
We found no evidence that a GPU helps a single voice in 10 ms blocks, and a game
competes for the same GPU. **Measure** it under a real game load before
recommending it to anyone.

On Macs the accelerator is the Neural Engine or the GPU through Metal. Work on
the macOS backend, the neural models, the room profile and the UI must follow
the measured plan in [MACOS.md](MACOS.md).

## Flush-to-zero

Every backend turns on flush-to-zero in its audio threads, so fading silence
costs no more than sound. Rust does
[not formally support](https://doc.rust-lang.org/core/arch/x86_64/fn._mm_setcsr.html)
a changed floating-point setting, even through inline assembly. We accept that,
because these threads run only audio code and nothing there depends on numbers
that small. Never turn it on in a thread that does other work.

## The program

- `quietbus-ui` is the program in Quietbus.app. The mixer runs on its own thread,
  so a slow driver cannot freeze the window. The window draws copies of its state.
- A first run starts nothing. Later runs continue as they were left.
- The window offers noise removal for the mic only. `quietbus-mixer` can already
  do it for every strip.
- On Windows the window no longer tells the user which cable an app must play
  into, because `quietbus-mixer` does not report it. **Open:** add it back.
- The lowest Rust version is 1.96. Slint and two locked crates need it. tract stays
  at 0.22, because 0.21 pins a version of `half` that Slint cannot use.

## Virtual mic

- **macOS:** our own small driver built on [libASPL](https://github.com/gavv/libASPL)
  (MIT). BlackHole is GPL-3.0, so its code would change our licence. Do not copy it.
- **Windows:** [VB-CABLE](https://vb-audio.com/Cable/), installed by the user,
  used unmodified. It is closed source. A custom driver needs a kernel driver,
  an EV certificate and Microsoft's hardware program, so it is a later project.
  Never ask users to turn on test signing: anti-cheat software objects to it.

## App audio

- **macOS:** Core Audio process taps can capture an app and mute the original.
  Minimum macOS 14.4. Each app has its own tap and private device, which holds
  no real device: rebuilding one app leaves the others alone, and an interface's
  mic inputs stay closed. macOS does not report a refused capture permission, so
  a tap that gives only zeros is reported as `NoSignal` and the original is
  unmuted. After 30 seconds of zeros the tap is rebuilt, and after 30 more the
  original is unmuted, so the next sound can start unprocessed. An output that
  stops asking for audio is opened again, and the originals are heard until it
  asks again. **Measure** the
  delay, and whether muting a call app upsets its echo cancellation.
- **Windows:** process loopback only copies the audio. The original keeps
  playing, so an app must play into a virtual cable first. One cable is already
  used for the mic, so this needs a second one.

## Prior art

[Splitwave](https://github.com/Horuse/Splitwave) (MIT, Rust) already covers much
of this feature list on both systems. Quietbus exists to be smaller and faster.
Read it before solving a platform problem from scratch, and keep its notice on
anything borrowed.
