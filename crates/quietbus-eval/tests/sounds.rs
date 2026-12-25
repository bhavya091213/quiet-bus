//! The test sounds have the properties the tool claims.
#![allow(clippy::unwrap_used)]

use quietbus_eval::{
    peak_db, read_mono, room_echo, voice, white, write_mono, NoiseKind, Scene, SceneOptions,
};

const RATE: u32 = 48_000;

/// Decay time from the energy that is still to come (Schroeder's method), read
/// between -5 and -35 dB.
fn measured_decay(response: &[f32]) -> f32 {
    let mut left: Vec<f64> = response
        .iter()
        .rev()
        .scan(0.0, |sum, h| {
            *sum += f64::from(*h).powi(2);
            Some(*sum)
        })
        .collect();
    left.reverse();
    let when = |db: f64| {
        left.iter()
            .position(|e| e / left[0] < 10.0_f64.powf(db / 10.0))
    };
    let span = when(-35.0).unwrap() - when(-5.0).unwrap();
    2.0 * span as f32 / RATE as f32
}

#[test]
fn the_echo_fades_in_the_chosen_time() {
    for decay in [0.3, 0.6, 1.5] {
        let mut click = vec![0.0; 2 * RATE as usize];
        click[0] = 1.0;
        let found = measured_decay(&room_echo(&click, RATE, decay));
        assert!((found / decay - 1.0).abs() < 0.05, "{found} != {decay}");
    }
}

#[test]
fn the_echo_carries_as_much_energy_as_the_voice() {
    let dry = voice(5 * RATE as usize, RATE);
    let energy = |a: &[f32]| a.iter().map(|s| s * s).sum::<f32>();
    let ratio = energy(&room_echo(&dry, RATE, 0.5)) / energy(&dry);
    assert!((0.5..2.0).contains(&ratio), "{ratio}");
}

#[test]
fn scenes_open_without_voice_and_repeat_exactly() {
    for kind in NoiseKind::ALL {
        let make = || Scene::generate(kind, SceneOptions::default(), None).unwrap();
        let scene = make();
        let stems = scene.stems.as_ref().unwrap();
        assert!(stems.voice[..scene.scored_from].iter().all(|s| *s == 0.0));
        assert!((-16.0..-6.0).contains(&peak_db(&stems.voice)));
        assert_eq!(scene.noisy, make().noisy);
    }
}

#[test]
fn pops_are_loud_and_where_the_scene_says() {
    let scene = Scene::generate(NoiseKind::Pops, SceneOptions::default(), None).unwrap();
    let pops = scene.pops.as_ref().unwrap();
    assert_eq!(pops.len(), 5);
    let stems = scene.stems.as_ref().unwrap();
    for place in pops {
        assert!(peak_db(&stems.noise[place.clone()]) > -3.0);
        assert!(stems.voice[place.clone()].iter().all(|s| *s == 0.0));
    }
}

#[test]
fn pops_avoid_a_recorded_voice() {
    // One second of speech, half a second of near silence, and so on, opening
    // with speech where the generated voice would pause.
    let hiss = white(6 * RATE as usize, 7);
    let speech: Vec<f32> = hiss
        .iter()
        .enumerate()
        .map(|(n, s)| s * if n % 72_000 < 48_000 { 0.4 } else { 0.0004 })
        .collect();
    let options = SceneOptions::default();
    let scene = Scene::generate(NoiseKind::Pops, options, Some(&speech)).unwrap();
    let pops = scene.pops.as_ref().unwrap();
    assert_eq!(pops.len(), 4);
    let voice = &scene.stems.as_ref().unwrap().voice;
    assert!(pops.iter().all(|p| peak_db(&voice[p.clone()]) < -60.0));

    let endless = Scene::generate(NoiseKind::Pops, options, Some(&hiss)).unwrap();
    assert_eq!(endless.pops, Some(Vec::new()));
    assert!(peak_db(&endless.stems.unwrap().noise) < -70.0);
}

#[test]
fn refuses_impossible_scenes() {
    let short = SceneOptions {
        seconds: 0.5,
        ..SceneOptions::default()
    };
    assert!(Scene::generate(NoiseKind::Fan, short, None).is_err());
    let endless = SceneOptions {
        echo_decay: f32::NAN,
        ..SceneOptions::default()
    };
    assert!(Scene::generate(NoiseKind::Echo, endless, None).is_err());
    assert!(Scene::with_noise(&[], SceneOptions::default(), None).is_err());
    let error = Scene::from_recording(vec![0.1; 7 * RATE as usize], RATE).unwrap_err();
    assert!(error.to_string().contains("at least 8 seconds"), "{error}");
}

#[test]
fn wav_files_survive_a_round_trip_and_stereo_becomes_mono() {
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let audio = vec![0.0, 0.25, -1.5, 0.75];
    let file = folder.join("round-trip.wav");
    write_mono(&file, &audio, 44_100).unwrap();
    assert_eq!(read_mono(&file).unwrap(), (audio, 44_100));

    let stereo = folder.join("stereo.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&stereo, spec).unwrap();
    for sample in [16_384_i16, 0, -16_384, -16_384] {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    assert_eq!(read_mono(&stereo).unwrap().0, [0.25, -0.5]);
    assert!(read_mono(&folder.join("missing.wav")).is_err());
}
