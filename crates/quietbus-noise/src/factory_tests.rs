//! Loading, failing and learning, with a stand-in model.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use quietbus_core::denoise::DenoiseSettings;
use quietbus_core::platform::AppId;
use quietbus_mixer::NoiseAmounts;
use quietbus_neural::{FrameModel, ModelError, NeuralDenoiser, NeuralError, HOP};

use super::*;

const RATE: usize = 48_000;
/// Long, to keep these tests steady on a busy machine.
const SLOW: NoiseOptions = NoiseOptions {
    max_block: 1_024,
    deadline_ms: 400.0,
};

/// As late as RNNoise, and turns the sound upside down so it is easy to tell.
struct Flip([f32; HOP]);

impl FrameModel for Flip {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        *output = std::mem::replace(&mut self.0, *input).map(|x| -x);
        Ok(())
    }
    fn delay_hops(&self) -> usize {
        1
    }
    fn reset(&mut self) -> Result<(), ModelError> {
        self.0 = [0.0; HOP];
        Ok(())
    }
}

/// Loads [`Flip`] once `permits` allows one more.
fn flips(options: NoiseOptions, permits: &Arc<AtomicUsize>) -> NoiseRemoval {
    let (permits, calls) = (Arc::clone(permits), AtomicUsize::new(0));
    let load = move |_, options| {
        let call = calls.fetch_add(1, Ordering::SeqCst);
        while permits.load(Ordering::SeqCst) <= call {
            std::thread::sleep(Duration::from_millis(1));
        }
        NeuralDenoiser::new(Box::new(|| Ok(Box::new(Flip([0.0; HOP])))), options)
    };
    NoiseRemoval::with_loader(options, Arc::new(load))
}

fn request(strip: StripId, room_profile: bool, model: NeuralModel) -> NoiseRequest {
    let settings = DenoiseSettings {
        room_profile,
        model,
        room_amount: 1.0,
        ..DenoiseSettings::default()
    };
    NoiseRequest {
        strip,
        channel: 0,
        sample_rate: RATE as f32,
        settings,
        amounts: Arc::new(NoiseAmounts::new(&settings)),
        room_profile: None,
    }
}

fn mic(room_profile: bool, model: NeuralModel) -> NoiseRequest {
    request(StripId::Mic, room_profile, model)
}

fn build(noise: &NoiseRemoval, request: NoiseRequest) -> Box<dyn Denoiser> {
    noise.build(request).unwrap().unwrap()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Plays `input` slowly enough for a model with the `SLOW` deadline.
fn play(denoiser: &mut dyn Denoiser, input: &[f32]) -> Vec<f32> {
    let mut output = vec![0.0; input.len()];
    for (x, y) in input.chunks(480).zip(output.chunks_mut(480)) {
        denoiser.process(x, y).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    output
}

fn tone(seconds: usize) -> Vec<f32> {
    (0..seconds * RATE)
        .map(|n| 0.3 * ((n % RATE) as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin())
        .collect()
}

/// Steady noise at about -45 dBFS.
fn hiss(seconds: usize) -> Vec<f32> {
    let mut seed = 7_u32;
    (0..seconds * RATE)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.02
        })
        .collect()
}

fn power(audio: &[f32]) -> f32 {
    audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32
}

/// The factor between the delayed input and the last half second of `output`.
fn gain(input: &[f32], output: &[f32], delay: usize) -> f32 {
    let from = output.len() - RATE / 2;
    let pairs = || output[from..].iter().zip(&input[from - delay..]);
    let same: f32 = pairs().map(|(y, x)| y * x).sum();
    let all: f32 = pairs().map(|(_, x)| x * x).sum();
    let left: f32 = pairs().map(|(y, x)| (y - same / all * x).powi(2)).sum();
    assert!(left / all < 1.0e-4, "not the input at the promised delay");
    same / all
}

#[test]
fn only_models_in_this_build_are_offered_with_their_real_delay() {
    let noise = NoiseRemoval::default();
    assert_eq!(noise.latency_frames(NeuralModel::None), Some(0));
    assert_eq!(noise.latency_frames(NeuralModel::DpdfNet2), None);
    assert_eq!(noise.latency_frames(NeuralModel::DpdfNet8), None);
    for model in [NeuralModel::RnNoise, NeuralModel::DeepFilterNet3] {
        let promised = noise.latency_frames(model).unwrap();
        let built = build(&noise, mic(true, model));
        assert_eq!(built.latency_frames(), promised);
        wait_for("loading", || !noise.is_loading(&StripId::Mic));
        assert_eq!(noise.problem(&StripId::Mic), None);
    }
    assert!(noise.build(mic(true, NeuralModel::DpdfNet8)).is_err());
}

#[test]
fn sound_plays_at_the_final_delay_until_the_model_fades_in() {
    let permits = Arc::default();
    let noise = flips(SLOW, &permits);
    let mut denoiser = build(&noise, mic(false, NeuralModel::RnNoise));
    assert!(noise.is_loading(&StripId::Mic), "build must not wait");
    let (delay, input) = (denoiser.latency_frames(), tone(2));
    let before = play(denoiser.as_mut(), &input);
    assert!((gain(&input, &before, delay) - 1.0).abs() < 0.001);

    permits.store(1, Ordering::SeqCst);
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    // The tone repeats every second, so it goes on without a jump.
    let after = play(denoiser.as_mut(), &input);
    assert!((gain(&input, &after, delay) + 1.0).abs() < 0.001);
    let all = [&before[delay..], &after].concat();
    let jump = all.windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(jump.fold(0.0, f32::max) < 0.02, "a click");
}

#[test]
fn amounts_change_while_audio_runs() {
    let noise = flips(SLOW, &Arc::new(AtomicUsize::new(1)));
    let request = mic(false, NeuralModel::RnNoise);
    let (amounts, settings) = (Arc::clone(&request.amounts), request.settings);
    let mut denoiser = build(&noise, request);
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    let (delay, input) = (denoiser.latency_frames(), tone(2));
    for (model_amount, expected) in [(1.0, -1.0), (0.25, 0.5), (0.0, 1.0), (f32::NAN, 1.0)] {
        amounts.store(&DenoiseSettings {
            model_amount,
            ..settings
        });
        let output = play(denoiser.as_mut(), &input);
        let gain = gain(&input, &output, delay);
        assert!((gain - expected).abs() < 0.001, "{gain} at {model_amount}");
    }
}

#[test]
fn a_model_that_fails_to_load_leaves_the_sound_on_and_says_why() {
    let load = |_, _| Err(NeuralError::Load("the network is damaged".into()));
    let noise = NoiseRemoval::with_loader(SLOW, Arc::new(load));
    let mut denoiser = build(&noise, mic(true, NeuralModel::RnNoise));
    wait_for("failing", || !noise.is_loading(&StripId::Mic));
    let problem = noise.problem(&StripId::Mic).unwrap();
    assert!(problem.contains("the network is damaged"), "{problem}");
    let (delay, input) = (denoiser.latency_frames(), tone(1));
    let output = play(denoiser.as_mut(), &input);
    assert!((gain(&input, &output, delay) - 1.0).abs() < 0.001);
    drop(denoiser);
    assert_eq!(noise.problem(&StripId::Mic), None, "the strip is gone");
}

#[test]
fn both_sides_of_an_app_start_together() {
    let permits = Arc::new(AtomicUsize::new(1));
    let noise = flips(SLOW, &permits);
    let discord = StripId::App(AppId("discord".into()));
    let mut sides: Vec<_> = (0..2)
        .map(|channel| {
            let request = request(discord.clone(), false, NeuralModel::RnNoise);
            build(&noise, NoiseRequest { channel, ..request })
        })
        .collect();
    let (delay, input) = (sides[0].latency_frames(), tone(2));
    for (allowed, expected) in [(1, 1.0), (2, -1.0)] {
        permits.store(allowed, Ordering::SeqCst);
        let is_partly_loaded = allowed == 1;
        wait_for("loading", || noise.is_loading(&discord) == is_partly_loaded);
        // Whichever side has its model must wait for the other.
        for turn in 0..2 {
            let gains: Vec<_> = sides
                .iter_mut()
                .map(|side| gain(&input, &play(side.as_mut(), &input), delay))
                .collect();
            let is_settled = turn == 1;
            let good = gains.iter().all(|g| (g - expected).abs() < 0.001);
            assert!(good || !is_settled, "{gains:?} with {allowed} loaded");
        }
    }
}

#[test]
fn an_app_has_no_room() {
    let noise = NoiseRemoval::default();
    let app = StripId::App(AppId("discord".into()));
    let built = noise.build(request(app, true, NeuralModel::None));
    assert!(matches!(built, Ok(None)));
    assert!(noise.start_learning().is_err(), "there is no mic");
}

#[test]
fn a_learned_room_is_used_at_once_and_can_be_saved() {
    let noise = NoiseRemoval::default();
    let mut denoiser = build(&noise, mic(true, NeuralModel::None));
    assert_eq!(denoiser.latency_frames(), 0);
    assert_eq!(noise.learning_progress(), None);
    noise.start_learning().unwrap();
    assert_eq!(noise.learning_progress(), Some(0.0));
    let hiss = hiss(6);
    let mut output = vec![0.0; hiss.len()];
    denoiser
        .process(&hiss[..RATE], &mut output[..RATE])
        .unwrap();
    let progress = noise.learning_progress().unwrap();
    assert!((0.1..0.9).contains(&progress), "{progress}");
    denoiser.process(&hiss, &mut output).unwrap();
    assert_eq!(noise.learning_progress(), None);
    let last = 5 * RATE..;
    assert!(power(&output[last.clone()]) < 0.02 * power(&hiss[last.clone()]));

    let saved = noise.take_learned().unwrap().unwrap();
    assert!(noise.take_learned().is_none(), "only once");
    // After a restart of the program, in front of a model this time.
    let noise = flips(SLOW, &Arc::new(AtomicUsize::new(1)));
    let mut request = mic(true, NeuralModel::RnNoise);
    request.room_profile = Some(saved);
    let amounts = Arc::clone(&request.amounts);
    let settings = request.settings;
    let mut denoiser = build(&noise, request);
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    let output = play(denoiser.as_mut(), &hiss);
    assert!(power(&output[last.clone()]) < 0.02 * power(&hiss[last.clone()]));
    assert_eq!(noise.problem(&StripId::Mic), None);
    amounts.store(&DenoiseSettings {
        room_amount: 0.0,
        ..settings
    });
    let output = play(denoiser.as_mut(), &hiss);
    assert!(power(&output[last.clone()]) > 0.9 * power(&hiss[last]));
}

#[test]
fn a_restart_while_listening_is_reported() {
    let noise = NoiseRemoval::default();
    let first = build(&noise, mic(true, NeuralModel::None));
    noise.start_learning().unwrap();
    drop(first);
    let mut second = build(&noise, mic(true, NeuralModel::None));
    assert_eq!(noise.learning_progress(), None);
    assert!(noise.take_learned().unwrap().is_err());
    // Trying again works, and what went wrong before is forgotten.
    noise.start_learning().unwrap();
    assert!(noise.take_learned().is_none());
    let hiss = hiss(5);
    second.process(&hiss, &mut vec![0.0; hiss.len()]).unwrap();
    // The mic restarts before the mixer collects the result.
    drop(second);
    let mut third = build(&noise, mic(true, NeuralModel::None));
    let mut output = vec![0.0; hiss.len()];
    third.process(&hiss, &mut output).unwrap();
    assert!(power(&output[4 * RATE..]) < 0.02 * power(&hiss[4 * RATE..]));
    assert!(noise.take_learned().unwrap().is_ok());
    drop(third);
    assert!(noise.start_learning().is_err(), "the mic is off");
}

#[test]
fn an_unusable_saved_room_can_be_sampled_again() {
    let noise = NoiseRemoval::default();
    let mut request = mic(true, NeuralModel::None);
    request.room_profile = Some(serde_json::json!({ "version": 99 }));
    let mut denoiser = build(&noise, request);
    assert!(noise.problem(&StripId::Mic).is_some());
    noise.start_learning().unwrap();
    let hiss = hiss(5);
    denoiser.process(&hiss, &mut vec![0.0; hiss.len()]).unwrap();
    assert!(noise.take_learned().unwrap().is_ok());
    assert_eq!(noise.problem(&StripId::Mic), None);
}

/// Works like [`Flip`] for a while. Then it only fails, or panics.
struct Failing {
    model: Flip,
    hops_left: usize,
    panics: bool,
}

impl FrameModel for Failing {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        if self.hops_left == 0 {
            assert!(!self.panics, "a test of a model that panics");
            return Err("a test of a model that fails".into());
        }
        self.hops_left -= 1;
        self.model.process(input, output)
    }
    fn delay_hops(&self) -> usize {
        1
    }
    fn reset(&mut self) -> Result<(), ModelError> {
        self.model.reset()
    }
}

fn failing(hops_left: usize, panics: bool) -> NoiseRemoval {
    let load = move |_, options| {
        let model = Failing {
            model: Flip([0.0; HOP]),
            hops_left,
            panics,
        };
        NeuralDenoiser::new(Box::new(move || Ok(Box::new(model))), options)
    };
    NoiseRemoval::with_loader(SLOW, Arc::new(load))
}

#[test]
fn a_failing_model_leaves_the_room_profile_working() {
    let noise = failing(300, false);
    let mut denoiser = build(&noise, mic(true, NeuralModel::RnNoise));
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    noise.start_learning().unwrap();
    let input = hiss(8);
    let output = play(denoiser.as_mut(), &input);
    assert!(noise.missed_blocks(&StripId::Mic) > 0);
    let removed = power(&input) / power(&output[output.len() - RATE..]);
    assert!(removed > 30.0, "only {removed} times quieter than raw");
    assert_eq!(noise.problem(&StripId::Mic), None);
}

#[test]
fn a_model_that_drops_out_does_not_click() {
    let noise = failing(200, false);
    let mut denoiser = build(&noise, mic(false, NeuralModel::RnNoise));
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    let output = play(denoiser.as_mut(), &tone(4));
    assert!(noise.missed_blocks(&StripId::Mic) > 0);
    let steps = output.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    // The tone itself moves by 0.017 for every sample.
    let largest = steps.fold(0.0, f32::max);
    assert!(largest < 0.03, "jumped by {largest}");
}

#[test]
fn a_model_that_ended_is_not_called_late() {
    let noise = failing(100, true);
    let mut denoiser = build(&noise, mic(false, NeuralModel::RnNoise));
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    assert_eq!(noise.problem(&StripId::Mic), None);
    play(denoiser.as_mut(), &tone(2));
    wait_for("the end", || noise.problem(&StripId::Mic).is_some());
    let problem = noise.problem(&StripId::Mic).unwrap();
    assert!(problem.contains("fault"), "{problem}");
}

#[test]
fn blocks_too_long_for_the_model_are_explained() {
    let short = NoiseOptions {
        max_block: 64,
        deadline_ms: 0.0,
    };
    let noise = flips(short, &Arc::new(AtomicUsize::new(1)));
    let mut denoiser = build(&noise, mic(false, NeuralModel::RnNoise));
    wait_for("loading", || !noise.is_loading(&StripId::Mic));
    let input = tone(1);
    let mut output = [0.0; 1_024];
    let results = input
        .chunks(1_024)
        .map(|x| denoiser.process(x, &mut output[..x.len()]));
    // The strip's own sound goes on, so this is no failure of the whole block.
    assert!(results.into_iter().all(|result| result.is_ok()));
    assert!(noise.missed_blocks(&StripId::Mic) > 0);
    let problem = noise.problem(&StripId::Mic).unwrap();
    assert!(problem.contains("too long"), "{problem}");
}
