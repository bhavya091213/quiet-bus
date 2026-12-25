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
| [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) | MIT or Apache-2.0 | 48 ms | 212 to 291 M instructions |
| [DPDFNet-2 48 kHz HR](https://github.com/ceva-ip/DPDFNet) | Apache-2.0 | about 40 ms | 2.42 GMAC |
| DPDFNet-8 48 kHz HR | Apache-2.0 | **measure** | 7.17 GMAC |

`quietbus-neural` must ship every neural row behind one `Denoiser`
implementation style, so adding a model means adding one file. Finish and test
them in table order. Leave out a model that cannot run in real time on one core
of the test machine, and record the measurement here.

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
