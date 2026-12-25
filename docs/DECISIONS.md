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
| Room profile (own code, called "Instant") | MIT | no look-ahead | **measure** |
| [RNNoise](https://github.com/xiph/rnnoise) | BSD-3 | about 20 ms | lowest neural cost |
| [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) | MIT or Apache-2.0 | about 40 ms | medium |
| [DPDFNet-2 48 kHz HR](https://github.com/ceva-ip/DPDFNet) | Apache-2.0 | about 60 ms | 2.42 GMAC, about 11 times DeepFilterNet3 here |
| DPDFNet-8 48 kHz HR, **left out** | Apache-2.0 | about 60 ms | 7.17 GMAC, too slow here |

`quietbus-neural` must ship every neural row behind one `Denoiser`
implementation style, so adding a model means adding one file. Finish and test
them in table order. Leave out a model that cannot run in real time on one core
of the test machine, and record the measurement here.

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

Both match the official streaming code on the same input: the largest difference
is 1.2e-6 for DPDFNet-2 and 5.2e-7 for DPDFNet-8, where full scale is 1.
`crates/quietbus-neural/reference/official.py` runs the official side.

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
shorten it. Room echo needs its own evaluation: **measure** every choice on it.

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

## Virtual mic

- **macOS:** our own small driver built on [libASPL](https://github.com/gavv/libASPL)
  (MIT). BlackHole is GPL-3.0, so its code would change our licence. Do not copy it.
- **Windows:** [VB-CABLE](https://vb-audio.com/Cable/), installed by the user,
  used unmodified. It is closed source. A custom driver needs a kernel driver,
  an EV certificate and Microsoft's hardware program, so it is a later project.
  Never ask users to turn on test signing: anti-cheat software objects to it.

## App audio

- **macOS:** Core Audio process taps can capture an app and mute the original.
  Minimum macOS 14.4.
- **Windows:** process loopback only copies the audio. The original keeps
  playing, so an app must play into a virtual cable first. One cable is already
  used for the mic, so this needs a second one.

## Prior art

[Splitwave](https://github.com/Horuse/Splitwave) (MIT, Rust) already covers much
of this feature list on both systems. Quietbus exists to be smaller and faster.
Read it before solving a platform problem from scratch, and keep its notice on
anything borrowed.
