//! Repeatable test sounds. They imitate the real ones; they do not replace them.

use std::f32::consts::TAU;
use std::ops::Range;

use realfft::RealFftPlanner;

/// Syllables run for this long, then the speaker pauses until the cycle ends.
const SPEAKING: f32 = 1.6;
const CYCLE: f32 = 2.4;
const SYLLABLE: f32 = 0.4;
/// Each syllable opens with a hiss like "s", then a vowel.
const HISS: f32 = 0.07;
/// Sound needs this long to reach a wall and return.
const FIRST_REFLECTION: f32 = 0.005;
/// Length of a pop in seconds.
const POP: f32 = 0.05;
/// A pause for a pop, in seconds. Leaves room for the voice to fade out.
pub(crate) const SHORTEST_PAUSE: f32 = 0.25;
/// Sound this far below the loudest speech (40 dB) is a pause.
const PAUSE_POWER: f32 = 1.0e-4;

/// Random numbers from -1.0 to 1.0, the same for the same seed.
pub(crate) struct Random(u32);

impl Random {
    pub(crate) fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    pub(crate) fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// White noise from -1.0 to 1.0.
#[must_use]
pub fn white(len: usize, seed: u32) -> Vec<f32> {
    let mut random = Random::new(seed);
    (0..len).map(|_| random.next()).collect()
}

/// A voice-like signal: a hiss and a gliding vowel per syllable, four
/// syllables, then a pause of 0.8 seconds. Peaks near -12 dBFS.
#[must_use]
pub fn voice(len: usize, rate: u32) -> Vec<f32> {
    let rate = rate as f32;
    let mut random = Random::new(0x51AB_1E55);
    let (mut phase, mut previous) = (0.0_f32, 0.0_f32);
    (0..len)
        .map(|n| {
            let t = n as f32 / rate;
            let pitch = 130.0 + 20.0 * (TAU * 0.7 * t).sin();
            phase = (phase + pitch / rate).fract();
            let noise = random.next();
            let hiss = noise - previous;
            previous = noise;
            let within = t % CYCLE;
            if within >= SPEAKING {
                return 0.0;
            }
            let at = within % SYLLABLE;
            if at < HISS {
                return 0.015 * hiss * (at / HISS * TAU / 2.0).sin();
            }
            let vowel = (within / SYLLABLE) as usize;
            let tone: f32 = (1..=40)
                .map(|h| formants(h as f32 * pitch, vowel) * (TAU * phase * h as f32).sin())
                .sum();
            0.05 * vowel_shape((at - HISS) / (SYLLABLE - HISS)) * tone
        })
        .collect()
}

fn vowel_shape(part: f32) -> f32 {
    match part {
        p if p < 0.08 => p / 0.08,
        p if p < 0.5 => 1.0,
        // 40 dB down by the end of the syllable.
        p => 10.0_f32.powf(-4.0 * (p - 0.5)),
    }
}

/// Resonances of the mouth for four vowels: "ah", "ee", "oh", "eh".
fn formants(hz: f32, vowel: usize) -> f32 {
    let [first, second, third] = [
        [700.0, 1_200.0, 2_600.0],
        [300.0, 2_200.0, 3_000.0],
        [500.0, 900.0, 2_500.0],
        [550.0, 1_800.0, 2_600.0],
    ][vowel % 4];
    let bump = |centre: f32, width: f32, gain: f32| gain / (1.0 + ((hz - centre) / width).powi(2));
    bump(first, 120.0, 1.0) + bump(second, 180.0, 0.5) + bump(third, 280.0, 0.25)
}

/// A fan: a deep rush, some hiss and blade hum. About -45 dBFS.
pub(crate) fn fan(len: usize, rate: u32) -> Vec<f32> {
    let step = 1.0 - (-TAU * 400.0 / rate as f32).exp();
    let mut rush = 0.0;
    white(len, 0x0FA2_0FA2)
        .iter()
        .enumerate()
        .map(|(n, w)| {
            rush += step * (w - rush);
            let blades = (TAU * 95.0 * n as f32 / rate as f32).sin();
            0.045 * rush + 0.002 * w + 0.003 * blades
        })
        .collect()
}

/// An air conditioner: mains hum with harmonics, and a little air noise.
pub(crate) fn ac_hum(len: usize, rate: u32) -> Vec<f32> {
    let hum = [
        (120.0, 0.006),
        (240.0, 0.004),
        (360.0, 0.002),
        (600.0, 0.001),
    ];
    white(len, 0x0AC0_0AC0)
        .iter()
        .enumerate()
        .map(|(n, w)| {
            let t = n as f32 / rate as f32;
            let tones: f32 = hum.iter().map(|(hz, a)| a * (TAU * hz * t).sin()).sum();
            tones + 0.001 * w
        })
        .collect()
}

/// Typing: about seven keys a second, each a click and a lower thud.
pub(crate) fn keyboard(len: usize, rate: u32) -> Vec<f32> {
    let mut random = Random::new(0x0C11_C0C1);
    let mut audio = vec![0.0; len];
    let mut at = 0.05_f32;
    loop {
        let start = (at * rate as f32) as usize;
        if start >= len {
            return audio;
        }
        let loudness = 0.07 + 0.03 * random.next();
        for (n, slot) in audio[start..].iter_mut().enumerate() {
            let t = n as f32 / rate as f32;
            if t > 0.04 {
                break;
            }
            let click = random.next() * (-t / 0.002).exp();
            let thud = (TAU * 280.0 * t).sin() * (-t / 0.008).exp();
            *slot += loudness * (click + 0.4 * thud);
        }
        at += 0.14 + 0.07 * random.next();
    }
}

/// Loud mic bumps, one in the middle of every pause of `speech`, and where they
/// are. On top of speech, their level would say more about the voice.
pub(crate) fn pops(speech: &[f32], rate: u32) -> (Vec<f32>, Vec<Range<usize>>) {
    let mut random = Random::new(0x0909_0909);
    let mut audio = vec![0.0; speech.len()];
    let mut places = Vec::new();
    for pause in pauses(speech, rate) {
        let start = (pause.start + pause.end) / 2;
        let end = (start + (POP * rate as f32) as usize).min(pause.end);
        for (n, slot) in audio[start..end].iter_mut().enumerate() {
            let t = n as f32 / rate as f32;
            let thump = (TAU * 110.0 * t).cos() * (-t / 0.012).exp();
            let edge = random.next() * (-t / 0.001).exp();
            *slot = 0.8 * thump + 0.15 * edge;
        }
        places.push(start..end);
    }
    (audio, places)
}

/// Stretches of at least [`SHORTEST_PAUSE`] in which nobody speaks.
fn pauses(speech: &[f32], rate: u32) -> Vec<Range<usize>> {
    let size = ((0.02 * rate as f32) as usize).max(1);
    let shortest = (SHORTEST_PAUSE * rate as f32) as usize;
    let power: Vec<f32> = speech
        .chunks(size)
        .map(|part| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32)
        .collect();
    let limit = power.iter().copied().fold(0.0, f32::max) * PAUSE_POWER;
    let mut found = Vec::new();
    let mut start = 0;
    // The end of the audio ends a pause, as speech does.
    let speaking = power.iter().map(|p| *p > limit).chain([true]);
    for (n, speaks) in speaking.enumerate() {
        let end = (n * size).min(speech.len());
        if speaks {
            if end.saturating_sub(start) >= shortest {
                found.push(start..end);
            }
            start = end + size;
        }
    }
    found
}

/// Only the echo of `dry` in a room where sound takes `decay` seconds to fall
/// by 60 dB (RT60). The echo carries as much energy as the direct sound.
#[must_use]
pub fn room_echo(dry: &[f32], rate: u32, decay: f32) -> Vec<f32> {
    let len = (decay.max(0.01) * rate as f32) as usize + 1;
    let first = (FIRST_REFLECTION * rate as f32) as usize;
    let fall = -(1_000.0_f32.ln()) / (decay.max(0.01) * rate as f32);
    let raw: Vec<f32> = white(len, 0x0ECD_0ECD)
        .iter()
        .enumerate()
        .map(|(n, w)| {
            if n < first {
                0.0
            } else {
                w * (fall * n as f32).exp()
            }
        })
        .collect();
    let energy = raw.iter().map(|h| h * h).sum::<f32>().sqrt();
    let response: Vec<f32> = raw.iter().map(|h| h / energy.max(1.0e-9)).collect();
    convolve(dry, &response)
}

/// `audio` through a filter, cut to the length of `audio`.
fn convolve(audio: &[f32], response: &[f32]) -> Vec<f32> {
    let size = (audio.len() + response.len()).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(size);
    let spectrum = |signal: &[f32]| {
        let mut time = forward.make_input_vec();
        time[..signal.len()].copy_from_slice(signal);
        let mut out = forward.make_output_vec();
        let done = forward.process(&mut time, &mut out);
        debug_assert!(done.is_ok(), "the plan made these buffers");
        out
    };
    let (mut a, b) = (spectrum(audio), spectrum(response));
    a.iter_mut().zip(&b).for_each(|(a, b)| *a *= b);
    a[0].im = 0.0;
    a[size / 2].im = 0.0;
    let inverse = planner.plan_fft_inverse(size);
    let mut out = inverse.make_output_vec();
    let done = inverse.process(&mut a, &mut out);
    debug_assert!(done.is_ok(), "the plan made these buffers");
    out[..audio.len()].iter().map(|s| s / size as f32).collect()
}
