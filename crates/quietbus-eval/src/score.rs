//! How much noise went, and what happened to the voice.
//!
//! Voice and noise are known separately, so every short stretch of every band
//! can be labelled by whichever clearly dominates it. Levels are compared, not
//! waveforms, so a harmless phase shift costs nothing.

use crate::scene::{Scene, Stems};
use crate::spectrum::Spectrogram;

/// One source must be this much stronger (15 dB) to own a cell.
const DOMINANT: f64 = 31.6;
/// Quieter cells (-80 dBFS voice, -100 dBFS noise) are inaudible.
const VOICE_FLOOR: f64 = 1.0e-8;
const NOISE_FLOOR: f64 = 1.0e-10;
/// Stands in for digital silence.
const SILENCE: f64 = 1.0e-13;
/// A frame this far below the loudest voice (50 dB) is a pause.
const PAUSE: f64 = 1.0e-5;
/// A dropped cell counts as this many dB, not as infinitely wrong.
const WORST_CELL_DB: f64 = 40.0;

/// What the processing did. `None` means the scene cannot show it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scores {
    /// Noise removed while nobody speaks, in dB relative to the voice.
    pub cut_in_pauses_db: Option<f64>,
    /// Noise removed while someone speaks, in dB relative to the voice.
    pub cut_under_voice_db: Option<f64>,
    /// Change of the voice's overall level, in dB.
    pub voice_change_db: Option<f64>,
    /// How unevenly the voice was changed (RMS, dB). 0 means only its volume
    /// changed, if anything.
    pub distortion_db: Option<f64>,
}

/// Highest sample level in dBFS.
#[must_use]
pub fn peak_db(audio: &[f32]) -> f64 {
    let peak = audio.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    20.0 * f64::from(peak.max(1.0e-6)).log10()
}

/// Scores `output`, which arrives `delay` frames after `scene.noisy`.
#[must_use]
pub fn score(scene: &Scene, output: &[f32], delay: usize) -> Scores {
    let from = scene.scored_from.min(scene.noisy.len());
    let output = output.get(from + delay..).unwrap_or(&[]);
    let input = &scene.noisy[from..];
    let len = input.len().min(output.len());
    match &scene.stems {
        Some(stems) => score_stems(stems, from, &input[..len], &output[..len], scene.rate),
        None => score_blind(&input[..len], &output[..len], scene.rate),
    }
}

fn score_stems(stems: &Stems, from: usize, input: &[f32], output: &[f32], rate: u32) -> Scores {
    let part = |audio: &[f32]| Spectrogram::new(&audio[from..from + input.len()], rate);
    let (voice, noise) = (part(&stems.voice), part(&stems.noise));
    let (before, after) = (
        Spectrogram::new(input, rate),
        Spectrogram::new(output, rate),
    );
    let loudest = voice.loudness().into_iter().fold(0.0, f64::max);
    let quiet: Vec<bool> = voice
        .loudness()
        .iter()
        .map(|p| *p <= loudest * PAUSE)
        .collect();

    let (mut kept, mut pauses, mut under) = (Ratio::default(), Ratio::default(), Ratio::default());
    let mut voice_cells = Vec::new();
    for (t, is_pause) in quiet.iter().enumerate() {
        for (band, weight) in voice.hearing.iter().enumerate() {
            let (s, n) = (voice.frames[t][band], noise.frames[t][band]);
            let (x, y) = (before.frames[t][band], after.frames[t][band]);
            if s > VOICE_FLOOR && s > n * DOMINANT {
                kept.add(x * weight, y * weight);
                voice_cells.push([s, x, y].map(decibels));
            } else if n > NOISE_FLOOR && n > s * DOMINANT {
                let ratio = if *is_pause { &mut pauses } else { &mut under };
                ratio.add(x * weight, y * weight);
            }
        }
    }
    let voice_change = kept.change_db();
    let relative = |ratio: Ratio| ratio.change_db().map(|db| voice_change.unwrap_or(0.0) - db);
    Scores {
        cut_in_pauses_db: relative(pauses),
        cut_under_voice_db: relative(under),
        voice_change_db: voice_change,
        distortion_db: voice_change.map(|gain| unevenness(&voice_cells, gain)),
    }
}

/// RMS distance from the voice after undoing `gain`. Anything between the pure
/// voice and the noisy input is right: removing the noise is not a fault.
fn unevenness(cells: &[[f64; 3]], gain: f64) -> f64 {
    let sum: f64 = cells
        .iter()
        .map(|[voice, before, after]| {
            let level = after - gain;
            let off = level - level.clamp(voice.min(*before), voice.max(*before));
            off.clamp(-WORST_CELL_DB, WORST_CELL_DB).powi(2)
        })
        .sum();
    (sum / cells.len().max(1) as f64).sqrt()
}

/// Scores a recording whose voice and noise are not known separately, from its
/// quietest and loudest tenth. Distortion cannot be measured this way.
#[must_use]
pub fn score_blind(input: &[f32], output: &[f32], rate: u32) -> Scores {
    let before = Spectrogram::new(input, rate).loudness();
    let after = Spectrogram::new(output, rate).loudness();
    let mut order: Vec<usize> = (0..before.len().min(after.len())).collect();
    order.sort_by(|a, b| before[*a].total_cmp(&before[*b]));
    let tenth = order.len().div_ceil(10);
    let change = |frames: &[usize]| {
        let mut ratio = Ratio::default();
        frames.iter().for_each(|t| ratio.add(before[*t], after[*t]));
        ratio.change_db()
    };
    let voice_change = change(&order[order.len() - tenth..]);
    let noise_change = change(&order[..tenth]);
    Scores {
        cut_in_pauses_db: voice_change.zip(noise_change).map(|(v, n)| v - n),
        voice_change_db: voice_change,
        ..Scores::default()
    }
}

fn decibels(power: f64) -> f64 {
    10.0 * power.max(SILENCE).log10()
}

/// Total power before and after.
#[derive(Clone, Copy, Default)]
struct Ratio {
    before: f64,
    after: f64,
}

impl Ratio {
    fn add(&mut self, before: f64, after: f64) {
        self.before += before;
        self.after += after;
    }

    /// `None` when there was nothing to compare.
    fn change_db(self) -> Option<f64> {
        (self.before > SILENCE).then(|| decibels(self.after) - decibels(self.before))
    }
}
