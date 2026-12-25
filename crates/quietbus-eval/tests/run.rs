//! Whole evaluations of denoisers with known faults.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use quietbus_dsp::StripSettings;
use quietbus_eval::{
    choices, compare_table, evaluate, find_choice, scene_report, Choice, NoiseKind, Pace, Scene,
    SceneOptions, Setup, Started, Subject, LISTEN,
};

const SETUP: Setup = Setup {
    sample_rate: 48_000,
    max_block: 128,
};
const DELAY: usize = 480;

/// Halves the level after 480 frames, but may promise something else or fail.
struct Known {
    line: VecDeque<f32>,
    promised: usize,
    fails: bool,
    rate: f32,
}

fn known(promised: usize, fails: bool, rate: f32) -> Started {
    Started::new(Known {
        line: vec![0.0; DELAY].into(),
        promised,
        fails,
        rate,
    })
}

impl Denoiser for Known {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        for (x, y) in input.iter().zip(output) {
            self.line.push_back(x * 0.5);
            *y = self.line.pop_front().unwrap();
        }
        if self.fails {
            Err(DenoiseFailed)
        } else {
            Ok(())
        }
    }
    fn latency_frames(&self) -> usize {
        self.promised
    }
    fn sample_rate(&self) -> f32 {
        self.rate
    }
    fn reset(&mut self) {}
}

const HONEST: Choice = Choice::new("honest", Pace::Fast, |_| Ok(known(480, false, 48_000.0)));
const LIAR: Choice = Choice::new("liar", Pace::Fast, |_| Ok(known(0, false, 48_000.0)));
const FAILING: Choice = Choice::new("failing", Pace::Fast, |_| Ok(known(480, true, 48_000.0)));
const OTHER_RATE: Choice = Choice::new("other", Pace::Fast, |_| Ok(known(480, false, 16_000.0)));
const BROKEN: Choice = Choice::new("broken", Pace::Fast, |_| Err("no model file".into()));

fn scene(kind: NoiseKind) -> Scene {
    Scene::generate(kind, SceneOptions::default(), None).unwrap()
}

fn half_a_second() -> Scene {
    Scene::from_stems("short", vec![0.1; 24_000], vec![0.0; 24_000], 48_000)
}

#[test]
fn measures_a_known_denoiser() {
    let scene = scene(NoiseKind::Pops);
    let result = evaluate(&scene, Subject::denoiser(HONEST, SETUP).unwrap());
    assert_eq!(result.measured_delay, Some(480));
    assert_eq!(result.reported_delay, 480);
    assert_eq!(result.failures, 0);
    let (before, after) = result.peak_db.unwrap();
    assert!((before - after - 6.02).abs() < 0.01);
    assert!((result.scores.voice_change_db.unwrap() + 6.02).abs() < 0.01);
    assert!(!scene_report(&result).contains('!'));
}

#[test]
fn a_wrong_promise_is_flagged_but_not_called_distortion() {
    let scene = scene(NoiseKind::Fan);
    let result = evaluate(&scene, Subject::denoiser(LIAR, SETUP).unwrap());
    assert_eq!(
        (result.measured_delay, result.reported_delay),
        (Some(480), 0)
    );
    assert!(result.scores.distortion_db.unwrap() < 0.01);
    assert!(scene_report(&result).contains("10.0 / 0.0 !"));
}

#[test]
fn failed_blocks_are_counted_and_play_the_raw_mic_on_time() {
    let scene = scene(NoiseKind::Fan);
    let result = evaluate(&scene, Subject::denoiser(FAILING, SETUP).unwrap());
    assert_eq!(result.failures as usize, scene.noisy.len().div_ceil(128));
    assert_eq!(result.output[480..], scene.noisy[..scene.noisy.len() - 480]);
}

#[test]
fn the_strip_adds_its_delay_and_holds_the_ceiling() {
    let scene = scene(NoiseKind::Pops);
    let ceiling = StripSettings {
        limiter_ceiling_db: -12.0,
        ..StripSettings::default()
    };
    let result = evaluate(&scene, Subject::strip(HONEST, SETUP, ceiling).unwrap());
    let alone = Subject::strip(find_choice("none").unwrap(), SETUP, ceiling).unwrap();
    let alone = evaluate(&scene, alone);
    assert_eq!(result.reported_delay, alone.reported_delay + 480);
    let found = result.measured_delay.unwrap();
    assert!(found.abs_diff(result.reported_delay) <= 2, "{found}");
    let (_, highest) = alone.peak_db.unwrap();
    assert!(highest <= -11.9, "{highest}");
}

#[test]
fn real_time_pace_takes_real_time() {
    let choice = Choice {
        pace: Pace::RealTime,
        ..HONEST
    };
    let scene = half_a_second();
    let started = Instant::now();
    let _ = evaluate(&scene, Subject::denoiser(choice, SETUP).unwrap());
    assert!(started.elapsed().as_secs_f32() > 0.49);
}

#[test]
fn says_why_a_choice_cannot_run() {
    let error = Subject::denoiser(OTHER_RATE, SETUP).err().unwrap();
    assert!(error.to_string().contains("16000 Hz"));
    let error = Subject::strip(OTHER_RATE, SETUP, StripSettings::default());
    assert!(error.err().unwrap().to_string().contains("16000 Hz"));
    let error = Subject::denoiser(BROKEN, SETUP).err().unwrap();
    assert!(error.to_string().contains("no model file"));
}

#[test]
fn the_table_has_a_line_per_choice_and_asks_people_to_listen() {
    let scenes = [scene(NoiseKind::Fan), scene(NoiseKind::Pops)];
    let results = scenes
        .iter()
        .map(|s| evaluate(s, Subject::denoiser(LIAR, SETUP).unwrap()))
        .collect();
    let table = compare_table(&[
        ("broken".into(), Err("no model file".into())),
        ("liar".into(), Ok(results)),
    ]);
    let header = table.lines().next().unwrap();
    assert!(header.contains("fan cut") && header.contains("Pops dBFS"));
    assert!(table.contains("broken: not measured, no model file"));
    assert!(table.contains("10.0 / 0.0 !"));
    assert!(table.contains(LISTEN) && LISTEN.contains("do not replace"));
}

#[test]
fn every_registered_choice_has_its_own_name() {
    for choice in choices() {
        assert_eq!(choices().iter().filter(|c| c.id == choice.id).count(), 1);
    }
}

/// Stalls once, then fails whenever blocks arrive faster than a device sends them.
struct Hurried {
    last: Option<Instant>,
    calls: usize,
}

impl Denoiser for Hurried {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        output.copy_from_slice(input);
        self.calls += 1;
        let gap = self.last.replace(Instant::now()).map(|last| last.elapsed());
        if self.calls == 20 {
            std::thread::sleep(Duration::from_millis(30));
        }
        // A block lasts 2.7 ms.
        match gap {
            Some(gap) if gap < Duration::from_millis(1) => Err(DenoiseFailed),
            _ => Ok(()),
        }
    }
    fn latency_frames(&self) -> usize {
        0
    }
    fn sample_rate(&self) -> f32 {
        48_000.0
    }
    fn reset(&mut self) {}
}

#[test]
fn a_stall_is_not_followed_by_a_burst() {
    let choice = Choice::new("hurried", Pace::RealTime, |_| {
        Ok(Started::new(Hurried {
            last: None,
            calls: 0,
        }))
    });
    let scene = half_a_second();
    let result = evaluate(&scene, Subject::denoiser(choice, SETUP).unwrap());
    assert_eq!(result.failures, 0);
}
