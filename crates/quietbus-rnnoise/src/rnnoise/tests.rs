//! Checks the port against nnnoiseless, which it must match.

use nnnoiseless::{DenoiseFeatures, DenoiseState};

use super::*;
use crate::backend::Activation;
use crate::weights::rnnoise_weights;

const HOPS: usize = 400;

/// Repeatable noise in -1.0..1.0.
fn noise(len: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// A gliding, pulsing tone with harmonics, noise, and a stretch of silence.
fn test_signal() -> Vec<f32> {
    let mut phase = 0.0_f32;
    let mut audio: Vec<f32> = noise(HOPS * HOP)
        .iter()
        .enumerate()
        .map(|(n, hiss)| {
            let t = n as f32 / 48_000.0;
            phase = (phase + (150.0 + 60.0 * (2.0 * t).sin()) / 48_000.0).fract();
            let voice: f32 = (1..30)
                .map(|h| (std::f32::consts::TAU * phase * h as f32).sin() / h as f32)
                .sum();
            let envelope = (std::f32::consts::TAU * 1.5 * t).sin().max(0.0);
            0.2 * voice * envelope + 0.02 * hiss
        })
        .collect();
    audio[100 * HOP..140 * HOP].fill(0.0);
    audio
}

fn hops(audio: &[f32]) -> impl Iterator<Item = &[f32; HOP]> {
    audio.chunks_exact(HOP).map(|hop| hop.try_into().unwrap())
}

fn scaled(hop: &[f32; HOP]) -> [f32; HOP] {
    hop.map(|x| x * FULL_SCALE)
}

/// Runs the port and nnnoiseless side by side. Returns the largest difference
/// in audio, as a share of full scale, and in voice activity.
fn difference<B: RnnBackend>(backend: B, audio: &[f32]) -> (f32, f32) {
    let mut ours = RNNoise::new(backend, 1.0);
    let mut theirs = DenoiseState::new();
    let (mut audio_gap, mut voice_gap) = (0.0_f32, 0.0_f32);
    for hop in hops(audio) {
        let (mut a, mut b) = ([0.0; HOP], [0.0; HOP]);
        ours.process_hop(hop, &mut a).unwrap();
        let voice = theirs.process_frame(&mut b, &scaled(hop));
        voice_gap = voice_gap.max((voice - ours.voice_activity()).abs());
        for (a, b) in a.iter().zip(b) {
            audio_gap = audio_gap.max((a - b / FULL_SCALE).abs());
        }
    }
    (audio_gap, voice_gap)
}

/// Far below one 16-bit step, which is 3.1e-5.
const SAME_AUDIO: f32 = 1.0e-6;

#[test]
fn features_match_nnnoiseless() {
    let mut ours = RNNoise::new(CpuBackend::new(), 1.0);
    let mut theirs = DenoiseFeatures::new();
    let mut heard = 0;
    for hop in hops(&test_signal()) {
        theirs.shift_and_filter_input(&scaled(hop));
        let silent = theirs.compute_frame_features();
        let found = ours.listen(hop);
        assert_eq!(found.is_none(), silent);
        for (a, b) in found.iter().flatten().zip(theirs.features()) {
            assert!((a - b).abs() < 1.0e-3, "hop {heard}: {a} is not {b}");
        }
        heard += usize::from(!silent);
    }
    assert!((300..HOPS).contains(&heard), "{heard}");
}

#[test]
fn audio_and_voice_activity_match_nnnoiseless() {
    let (audio, voice) = difference(CpuBackend::new(), &test_signal());
    assert!(audio < SAME_AUDIO, "{audio}");
    assert!(voice < 1.0e-4, "{voice}");
}

/// Changes one band's gain by one percent.
struct Nudged(CpuBackend, usize);

impl RnnBackend for Nudged {
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        let mut output = self.0.infer(features)?;
        output.gains[self.1] *= 0.99;
        Ok(output)
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

/// nnnoiseless does not show its gains. This proves that the audio does: an
/// error of one percent in any band fails the comparison above.
#[test]
fn the_comparison_notices_a_wrong_gain_in_every_band() {
    let audio = test_signal();
    for band in 0..BANDS {
        let (gap, _) = difference(Nudged(CpuBackend::new(), band), &audio[..100 * HOP]);
        assert!(gap > SAME_AUDIO, "band {band}: {gap}");
    }
}

#[test]
fn reset_forgets_everything() {
    let audio = test_signal();
    let run = |model: &mut RNNoise<CpuBackend>| -> Vec<f32> {
        let mut out = [0.0; HOP];
        hops(&audio[..60 * HOP])
            .flat_map(|hop| {
                model.process_hop(hop, &mut out).unwrap();
                out
            })
            .collect()
    };
    let mut model = RNNoise::new(CpuBackend::new(), 1.0);
    let first = run(&mut model);
    assert_ne!(first, run(&mut model));
    model.reset();
    assert_eq!(first, run(&mut model));
}

/// Keeps every band, and fails or returns NaN when told to.
#[derive(Default)]
struct Scripted {
    calls: usize,
    fail_at: Option<usize>,
    nan_at: Option<usize>,
    resets: usize,
}

impl RnnBackend for Scripted {
    fn infer(&mut self, _: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        self.calls += 1;
        if self.fail_at == Some(self.calls) {
            return Err(BackendError { code: 7 });
        }
        let mut gains = [1.0; BANDS];
        if self.nan_at == Some(self.calls) {
            gains[3] = f32::NAN;
        }
        Ok(RnnOutput {
            gains,
            voice_activity: 1.0,
        })
    }
    fn reset(&mut self) {
        self.resets += 1;
    }
}

/// A 1 kHz tone, well inside the bands.
fn tone(len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| 0.3 * (std::f32::consts::TAU * 1_000.0 * n as f32 / 48_000.0).sin())
        .collect()
}

/// Allows for the pitch step, which moves a steady tone by up to 0.01. A hole
/// in the 0.3 tone would be far larger.
const NO_HOLE: f32 = 0.02;

/// Largest distance from the input that this hop should sound like.
fn hole(model: &RNNoise<Scripted>, output: &[f32; HOP]) -> f32 {
    output
        .iter()
        .zip(model.analysis.uncleaned())
        .map(|(a, b)| (a - b / FULL_SCALE).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_bad_network_fails_one_hop_without_a_hole_in_the_audio() {
    let audio = tone(40 * HOP);
    let trouble = [
        (Some(20), None, BackendError { code: 7 }),
        (None, Some(20), BackendError { code: BAD_OUTPUT }),
    ];
    for (fail_at, nan_at, expected) in trouble {
        let backend = Scripted {
            fail_at,
            nan_at,
            ..Scripted::default()
        };
        let mut model = RNNoise::new(backend, 1.0);
        let mut out = [0.0; HOP];
        for (n, hop) in hops(&audio).enumerate() {
            let result = model.process_hop(hop, &mut out);
            let wanted = if n == 19 { Err(expected) } else { Ok(()) };
            assert_eq!(result, wanted, "hop {n}");
            let gap = hole(&model, &out);
            assert!(gap < NO_HOLE, "hop {n}: {gap}");
        }
        assert_eq!(model.backend.resets, 1);
    }
}

#[test]
fn a_skipped_hop_does_not_disturb_the_next_one() {
    let audio = tone(40 * HOP);
    let mut model = RNNoise::new(Scripted::default(), 1.0);
    let mut out = [0.0; HOP];
    for (n, hop) in hops(&audio).enumerate() {
        if (20..23).contains(&n) {
            model.skip_hop(hop);
            continue;
        }
        model.process_hop(hop, &mut out).unwrap();
        let gap = hole(&model, &out);
        assert!(gap < NO_HOLE, "hop {n}: {gap}");
    }
    assert_eq!(model.backend.calls, 37);
}

#[test]
fn bad_samples_do_not_stay_in_the_model() {
    let mut audio = tone(40 * HOP);
    audio[5 * HOP] = f32::NAN;
    audio[5 * HOP + 1] = f32::INFINITY;
    audio[5 * HOP + 2] = f32::MAX;
    let mut model = RNNoise::new(CpuBackend::new(), f32::NAN);
    let mut out = [0.0; HOP];
    for hop in hops(&audio) {
        assert_eq!(model.process_hop(hop, &mut out), Ok(()));
        assert!(out.iter().all(|s| s.is_finite()));
    }
}

#[test]
fn weights_have_the_documented_sizes() {
    let w = rnnoise_weights();
    for layer in [w.input_dense, w.denoise_output, w.vad_output] {
        assert_eq!(layer.weights.len(), layer.inputs * layer.neurons);
        assert_eq!(layer.bias.len(), layer.neurons);
    }
    for layer in [w.vad_gru, w.noise_gru, w.denoise_gru] {
        let gates = 3 * layer.neurons;
        assert_eq!(layer.input_weights.len(), layer.inputs * gates);
        assert_eq!(layer.recurrent_weights.len(), layer.neurons * gates);
        assert_eq!(layer.bias.len(), gates);
        assert_eq!(layer.activation, Activation::Relu);
    }
    assert_eq!(w.denoise_output.activation, Activation::Sigmoid);
}
