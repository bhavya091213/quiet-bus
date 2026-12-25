# Noise removal

`crates/quietbus-noise` joins the room profile (`quietbus-denoise`) and the
neural models (`quietbus-neural`) behind the mixer's `NoiseFactory`.

## How it behaves

| Topic | Behaviour |
|---|---|
| Choices | The profile, a model, or the profile followed by a model |
| Loading | On its own thread. The strip plays at its final delay meanwhile, with the profile already working. The model then fades in over 20 ms. |
| Unknown model or no thread | `build` returns the reason; the mixer runs the strip without noise removal |
| Model fails while loading | The strip keeps playing, with the profile if it is on. `NoiseFactory::problem` gives the reason and the mixer shows it. |
| Late model | That block plays the raw sound at the same delay and is counted |
| Models not in this build | `latency_frames` gives `None`; the window does not list them |
| Stereo apps | One model per channel. Both sides start together. |
| Learning a room | Takes 4 seconds of quiet. The mic uses the result at once. |
| Mic restarts while learning | The attempt ends and the user is asked to try again |
| Saved room that does not fit | The mic runs without it and asks for a new sample |
| Apps | No room profile, since an app has no room to learn |

## Delay

The delay is fixed when a strip is built: 10 ms to collect a frame, the model's
own delay, the largest device block and 5 ms for the worker thread.

| Choice | 128-frame blocks (macOS default) | 480-frame blocks (Windows default) |
|---|---|---|
| Room profile | 0 ms | 0 ms |
| RNNoise | 27.7 ms | 35.0 ms |
| DeepFilterNet3 | 47.7 ms | 55.0 ms |

These are the noise removal only. Device buffers come on top. The left column was
found in the audio; the right one is calculated. A device with longer blocks makes
a model late, and the strip then says so. `NoiseOptions::max_block` changes the
limit.

## Results

Apple M5 Max, macOS 27.2, release build, 128-frame blocks at 48 kHz, default
amounts (profile 0.7, model 1.0). One run of each command, on a machine that was
very busy (load average 170 to 230 on 18 cores).

"Cut" is noise removed while nobody speaks, in dB; higher is better. "Voice" is
the largest change of the voice's level in dB and "Distort" how unevenly it
changed; 0 is best. "Late" counts blocks that played raw, out of about 6,400 per
scene. "Cost" is million CPU instructions per second of audio, including the
tool's own work (0.6).

### Generated voice

```bash
cargo run --release -p quietbus-eval -- compare
```

| Choice | Fan | AC | Keyboard | Echo | Pops left | Voice | Distort | Cost | Late |
|---|---|---|---|---|---|---|---|---|---|
| `none` | 0.0 | 0.0 | 0.0 | 0.0 | -0.6 dBFS | 0.0 | 0.0 | 0.6 | 0 |
| `room` | 17.0 | 14.8 | not learned | 0.0 | -6.3 dBFS | -0.3 | 1.4 | 25.8 | 0 |
| `rnnoise` | 23.9 | 3.2 | 3.0 | 0.7 | -2.4 dBFS | -0.1 | 15.9 | 68.3 | 0 |
| `room+rnnoise` | 29.3 | 16.9 | 3.0, room not learned | 1.1 | -7.6 dBFS | -0.3 | 13.6 | 92.4 | 0 |
| `dfn3` | 50.1 | 8.4 | 38.4 | 20.2 | -27.7 dBFS | -10.6 | 29.2 | 211.9 | 7 |
| `room+dfn3` | 35.1 | 15.8 | 38.4, room not learned | 20.1 | -16.1 dBFS | -7.9 | 24.4 | 246.1 | 14 |

"Not learned" is correct: typing is not a steady room, so the sample was refused.

### Computer speech

The generated voice is only a buzz, and DeepFilterNet3 partly removes it as noise.
Synthesised speech is a fairer test. The file is not in the repository.

```bash
say -v Samantha -o voice.wav --data-format=LEF32@48000 "Good evening everyone. \
Can you hear me clearly? I moved the desk to the other side of the room, so there \
may be some echo. Let us start with the plan for this week, and then I will \
answer your questions one by one."
cargo run --release -p quietbus-eval -- compare --voice voice.wav --scene fan,echo
cargo run --release -p quietbus-eval -- compare --voice voice.wav --scene echo --decay 1.2
```

Voice, distortion, cost and late blocks are from the first `compare`.

| Choice | Fan | Echo, 0.6 s | Echo, 1.2 s | Voice | Distort | Cost | Late |
|---|---|---|---|---|---|---|---|
| `room` | 4.7 | 0.0 | 0.0 | 0.0 | 0.4 | 26.0 | 0 |
| `rnnoise` | 18.8 | 2.9 | 5.0 | -0.3 | 1.8 | 67.8 | 0 |
| `room+rnnoise` | 14.6 | 2.8 | 5.0 | -0.3 | 1.6 | 93.4 | 0 |
| `dfn3` | 29.4 | 11.1 | 13.4 | -3.6 | 6.0 | 271.2 | 1 |
| `room+dfn3` | 15.5 | 11.0 | 13.4 | -3.6 | 3.5 | 277.4 | 14 |

### What this shows

- **Room echo:** only DeepFilterNet3 removes much of it, and it lowers the voice
  too. The room profile does nothing against echo.
- **Profile before a model:** it helped a lot with hum (AC), but made the model
  worse against the fan with speech, by 14 dB for DeepFilterNet3. We have not
  found out why. The profile's changing gain may hide the steady noise from the
  model. Compare both by ear before relying on the Meeting or Maximum preset,
  which use the pair.
- **CPU:** RNNoise took about 1.4% and DeepFilterNet3 6.5 to 8.7% of one core on
  this busy machine. Compare choices by the instruction counts instead.
- **Strip effects:** the tool also prints a `+strip` row for every choice, with
  every effect on. The compressor raises quiet noise again, so the cut is smaller.

## Limits

- No person's voice and no real room, fan or keyboard was used, and nobody has
  listened to the results. Scores do not replace listening.
- Late blocks came from the busy machine at least in part. **Measure** again on a
  quiet one. The worker thread has no raised priority and does not join the
  device's audio workgroup yet; `NeuralOptions::on_worker_start` is the place.
- Nothing here was run with a real microphone, a real app or on Windows.
- All models run on the CPU, so the window offers no accelerator.
- Whether a model keeps up on a slower computer is not checked before it is
  offered. Late blocks are counted and shown.
