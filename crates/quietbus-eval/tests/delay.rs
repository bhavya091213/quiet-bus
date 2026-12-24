//! The delay measurement, on delays known in advance.
#![allow(clippy::unwrap_used)]

use quietbus_eval::{measure_delay, white, NoiseKind, Scene, SceneOptions};

const RATE: u32 = 48_000;

fn delayed(audio: &[f32], frames: usize) -> Vec<f32> {
    let mut late = vec![0.0; frames];
    late.extend_from_slice(&audio[..audio.len() - frames]);
    late
}

fn scenes() -> Vec<Vec<f32>> {
    NoiseKind::ALL
        .iter()
        .map(|kind| Scene::generate(*kind, SceneOptions::default(), None).unwrap())
        .map(|scene| scene.noisy[scene.scored_from..].to_vec())
        .collect()
}

#[test]
fn finds_exact_delays_in_every_scene() {
    for input in scenes() {
        for frames in [0, 1, 48, 480, 1_920, 9_600] {
            let output = delayed(&input, frames);
            assert_eq!(measure_delay(&input, &output, RATE), Some(frames));
        }
    }
}

#[test]
fn a_changed_tone_and_a_moving_gain_do_not_fool_it() {
    for input in scenes() {
        let mut smooth = 0.0;
        let output: Vec<f32> = delayed(&input, 960)
            .iter()
            .enumerate()
            .map(|(n, x)| {
                smooth += 0.3 * (x - smooth);
                smooth * (0.6 + 0.4 * (n as f32 * 0.0004).sin())
            })
            .collect();
        let found = measure_delay(&input, &output, RATE).unwrap();
        assert!(found.abs_diff(960) <= 2, "{found}");
    }
}

#[test]
fn unrelated_or_silent_audio_has_no_delay() {
    let (a, b) = (white(480_000, 1), white(480_000, 99));
    assert_eq!(measure_delay(&a, &b, RATE), None);
    assert_eq!(measure_delay(&a, &vec![0.0; a.len()], RATE), None);
    assert_eq!(measure_delay(&vec![0.0; a.len()], &a, RATE), None);
    assert_eq!(measure_delay(&a[..100], &a[..100], RATE), None);
}
