//! The scores, on processing whose effect is known in advance.
#![allow(clippy::unwrap_used)]

use quietbus_eval::{peak_db, score, NoiseKind, Scene, SceneOptions, Scores};

const RATE: u32 = 48_000;

fn scene(kind: NoiseKind) -> Scene {
    Scene::generate(kind, SceneOptions::default(), None).unwrap()
}

/// Rebuilds the scene with its own gain for voice and noise.
fn remix(scene: &Scene, voice: impl Fn(usize) -> f32, noise: f32) -> Vec<f32> {
    let stems = scene.stems.as_ref().unwrap();
    (0..scene.noisy.len())
        .map(|n| voice(n) * stems.voice[n] + noise * stems.noise[n])
        .collect()
}

fn near(value: Option<f64>, expected: f64, tolerance: f64) {
    let value = value.unwrap();
    assert!(
        (value - expected).abs() < tolerance,
        "{value} != {expected}"
    );
}

fn all(scores: Scores) -> [Option<f64>; 4] {
    [
        scores.cut_in_pauses_db,
        scores.cut_under_voice_db,
        scores.voice_change_db,
        scores.distortion_db,
    ]
}

#[test]
fn untouched_audio_scores_zero() {
    for kind in NoiseKind::ALL {
        let scene = scene(kind);
        for value in all(score(&scene, &scene.noisy, 0)) {
            near(value, 0.0, 1.0e-6);
        }
    }
}

#[test]
fn ten_db_less_noise_reads_as_ten_db() {
    for kind in NoiseKind::ALL {
        let scene = scene(kind);
        let output = remix(&scene, |_| 1.0, 0.316_23);
        let scores = score(&scene, &output, 0);
        near(scores.cut_in_pauses_db, 10.0, 0.3);
        near(scores.cut_under_voice_db, 10.0, 0.7);
        near(scores.voice_change_db, 0.0, 0.2);
        near(scores.distortion_db, 0.0, 0.3);
    }
}

#[test]
fn perfect_removal_leaves_the_voice_undistorted() {
    let scene = scene(NoiseKind::Fan);
    let scores = score(&scene, &remix(&scene, |_| 1.0, 0.0), 0);
    assert!(scores.cut_in_pauses_db.unwrap() > 40.0);
    near(scores.distortion_db, 0.0, 0.3);
}

#[test]
fn turning_everything_down_is_not_noise_removal() {
    let scene = scene(NoiseKind::Fan);
    let half: Vec<f32> = scene.noisy.iter().map(|s| s * 0.5).collect();
    let scores = score(&scene, &half, 0);
    near(scores.cut_in_pauses_db, 0.0, 0.01);
    near(scores.voice_change_db, -6.02, 0.01);
    near(scores.distortion_db, 0.0, 0.01);
}

#[test]
fn an_uneven_voice_is_distorted() {
    // Half the time at -6 dB. Relative to the mean power that is +2 or -4 dB,
    // so 3.2 dB RMS. The syllables do not split exactly evenly.
    let scene = scene(NoiseKind::Fan);
    let wobble = |n: usize| {
        if (n / 9_600).is_multiple_of(2) {
            1.0
        } else {
            0.5
        }
    };
    let scores = score(&scene, &remix(&scene, wobble, 1.0), 0);
    near(scores.distortion_db, 3.2, 0.7);
}

#[test]
fn a_known_delay_does_not_change_the_scores() {
    let scene = scene(NoiseKind::Keyboard);
    let clean = remix(&scene, |_| 1.0, 0.316_23);
    let mut late = vec![0.0; 1_920];
    late.extend_from_slice(&clean);
    late.truncate(clean.len());
    near(score(&scene, &late, 1_920).cut_in_pauses_db, 10.0, 0.4);
    near(score(&scene, &late, 1_920).distortion_db, 0.0, 0.3);
}

#[test]
fn a_silent_output_looks_bad_not_clean() {
    let scene = scene(NoiseKind::Fan);
    let scores = score(&scene, &vec![0.0; scene.noisy.len()], 0);
    assert!(scores.voice_change_db.unwrap() < -80.0);
    assert!(scores.cut_in_pauses_db.unwrap() < 1.0);
}

#[test]
fn a_recording_without_parts_is_scored_by_its_quiet_moments() {
    let known = scene(NoiseKind::Fan);
    let recording = Scene::from_recording(known.noisy.clone(), RATE).unwrap();
    let scores = score(&recording, &remix(&known, |_| 1.0, 0.316_23), 0);
    near(scores.cut_in_pauses_db, 10.0, 0.5);
    assert_eq!(scores.distortion_db, None);
}

#[test]
fn too_little_audio_gives_no_scores() {
    let scene = Scene::from_stems("short", vec![0.1; 100], vec![0.1; 100], RATE);
    assert_eq!(score(&scene, &scene.noisy, 0), Scores::default());
    assert_eq!(score(&scene, &scene.noisy, 500), Scores::default());
}

#[test]
fn peak_is_in_dbfs() {
    assert!((peak_db(&[0.1, -0.5, 0.2]) + 6.02).abs() < 0.01);
    assert!(peak_db(&[]) <= -119.0);
}
