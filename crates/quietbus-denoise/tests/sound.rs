//! What the listener hears: less fan, the same voice.

mod signals;

use quietbus_core::denoise::Denoiser;
use quietbus_denoise::RoomDenoiser;
use signals::{
    band, fan, level_db, mix, run, seconds, syllable, trained, voice, white, BLOCK, RATE,
};

#[test]
fn a_learned_fan_is_turned_down_by_the_chosen_amount() {
    for (amount, expected) in [(1.0, 30.0), (0.7, 21.0), (0.3, 9.0)] {
        let (_control, mut denoiser, _) = trained(amount);
        let input = fan(seconds(6.0), 0x0bad_cafe);
        let output = run(&mut denoiser, &input);
        let settled = seconds(1.0);
        let removed = level_db(&input[settled..]) - level_db(&output[settled..]);
        println!("amount {amount}: {removed:.1} dB removed");
        assert!((removed - expected).abs() < 1.5, "{amount}: {removed} dB");
    }
}

#[test]
fn every_part_of_the_fan_goes_down() {
    let (_control, mut denoiser, _) = trained(0.7);
    let input = fan(seconds(4.0), 0x0bad_cafe);
    let output = run(&mut denoiser, &input);
    for (low, high) in [
        (20.0, 90.0),
        (90.0, 300.0),
        (300.0, 1_000.0),
        (1_000.0, 4_000.0),
        (4_000.0, 9_000.0),
        (9_000.0, 20_000.0),
    ] {
        let settled = seconds(1.0);
        let removed = level_db(&band(&input[settled..], low, high))
            - level_db(&band(&output[settled..], low, high));
        println!("{low}-{high} Hz: {removed:.1} dB removed");
        assert!(removed > 17.0, "{low}-{high} Hz: {removed} dB");
    }
}

#[test]
fn what_is_left_of_the_noise_does_not_warble() {
    // Musical noise is short bursts in single bands. If the gains stay still,
    // the loudest moments stand out no more than they did before.
    let (_control, mut denoiser, _) = trained(1.0);
    let input = fan(seconds(8.0), 0x0bad_cafe);
    let output = run(&mut denoiser, &input);
    let burstiness = |audio: &[f32], low, high| {
        let filtered = band(&audio[seconds(1.0)..], low, high);
        let mut levels: Vec<f32> = filtered.chunks_exact(960).map(level_db).collect();
        levels.sort_by(f32::total_cmp);
        levels[levels.len() - 1] - levels[levels.len() / 2]
    };
    for (low, high) in [(200.0, 300.0), (900.0, 1_200.0), (3_000.0, 4_000.0)] {
        let extra = burstiness(&output, low, high) - burstiness(&input, low, high);
        println!("{low}-{high} Hz: bursts {extra:.1} dB stronger");
        assert!(extra < 3.0, "{low}-{high} Hz: {extra} dB");
    }
}

#[test]
fn the_voice_keeps_its_level_in_every_part_of_its_range() {
    let (_control, mut denoiser, _) = trained(0.7);
    let clean = voice(seconds(9.6));
    let output = run(&mut denoiser, &mix(&clean, &fan(clean.len(), 0x0bad_cafe)));
    for (low, high) in [(100.0, 300.0), (300.0, 1_000.0), (1_000.0, 3_500.0)] {
        let change = level_db(&band(&output, low, high)) - level_db(&band(&clean, low, high));
        println!("{low}-{high} Hz: {change:+.2} dB");
        assert!(change.abs() < 0.5, "{low}-{high} Hz: {change} dB");
    }
    let error: Vec<f32> = output.iter().zip(&clean).map(|(a, b)| a - b).collect();
    let distance = level_db(&clean) - level_db(&error);
    println!("voice is {distance:.1} dB above everything that differs from it");
    assert!(distance > 20.0, "{distance} dB");
}

#[test]
fn word_endings_are_not_chewed() {
    // The fan would hide the damage, so it is learned and then left out. The
    // voice is quiet, and its endings sink below what counts as noise.
    let (_control, mut denoiser, _) = trained(0.7);
    let clean: Vec<f32> = voice(seconds(9.6)).iter().map(|s| s * 0.25).collect();
    let output = run(&mut denoiser, &clean);
    let ending = |low_db: f32, high_db: f32| {
        let loudness = 10.0_f32.powf(low_db / 20.0)..10.0_f32.powf(high_db / 20.0);
        let pick = |audio: &[f32]| -> Vec<f32> {
            let fading = |n: &usize| {
                let t = *n as f32 / RATE;
                t % 0.4 > 0.1 && loudness.contains(&syllable(t))
            };
            (0..audio.len()).filter(fading).map(|n| audio[n]).collect()
        };
        level_db(&pick(&output)) - level_db(&pick(&clean))
    };
    for (low, high, most) in [(-20.0, -10.0, 1.0), (-30.0, -20.0, 3.0)] {
        let change = ending(low, high);
        println!("endings {low} to {high} dB: {change:+.2} dB");
        assert!(change > -most, "{low} to {high} dB: {change} dB");
    }
}

#[test]
fn a_quiet_talker_is_not_cut() {
    // About 14 dB above the fan: a poor mic, or someone leaning back.
    let (_control, mut denoiser, _) = trained(0.7);
    let clean: Vec<f32> = voice(seconds(9.6)).iter().map(|s| s * 0.25).collect();
    let noise = fan(clean.len(), 0x0bad_cafe);
    let output = run(&mut denoiser, &mix(&clean, &noise));
    for (low, high) in [(300.0, 1_000.0), (1_000.0, 3_500.0)] {
        let change = level_db(&band(&output, low, high)) - level_db(&band(&clean, low, high));
        println!("quiet talker, {low}-{high} Hz: {change:+.2} dB");
        assert!(change.abs() < 0.6, "{low}-{high} Hz: {change} dB");
    }
    let first_syllable_after_a_pause = seconds(2.4)..seconds(2.42);
    let change = level_db(&output[first_syllable_after_a_pause.clone()])
        - level_db(&clean[first_syllable_after_a_pause]);
    println!("quiet talker, first 20 ms: {change:+.2} dB");
    assert!(change > -4.0, "{change} dB");
    let pause = seconds(2.0)..seconds(2.35);
    let removed = level_db(&noise[pause.clone()]) - level_db(&output[pause]);
    println!("between sentences: {removed:.1} dB removed");
    assert!(removed > 19.0, "{removed} dB");
}

#[test]
fn adds_no_delay() {
    let (_control, mut denoiser, _) = trained(1.0);
    assert_eq!(denoiser.latency_frames(), 0);
    run(&mut denoiser, &vec![0.0; seconds(1.0)]);
    // With every band turned down, a click still comes out in its own frame,
    // and nothing after it is louder.
    let mut click = vec![0.0; BLOCK];
    click[0] = 0.5;
    let output = run(&mut denoiser, &click);
    let expected = 0.5 * 10.0_f32.powf(-30.0 / 20.0);
    assert!((output[0] - expected).abs() < 1.0e-3, "{}", output[0]);
    assert!(output[1..].iter().all(|s| s.abs() < output[0].abs()));
}

#[test]
fn a_voice_lines_up_with_itself() {
    let (_control, mut denoiser, _) = trained(0.7);
    let clean = voice(seconds(2.4));
    let output = run(&mut denoiser, &clean);
    let match_at =
        |lag: usize| -> f32 { clean.iter().zip(&output[lag..]).map(|(a, b)| a * b).sum() };
    assert!((1..200).all(|lag| match_at(0) > match_at(lag)));
}

#[test]
fn without_a_profile_or_amount_the_sound_is_untouched() {
    let input = white(seconds(1.0), 7);
    let (_control, mut fresh) = RoomDenoiser::new(RATE).unwrap();
    assert_eq!(run(&mut fresh, &input), input);

    let (_control, mut off, _) = trained(0.0);
    assert_eq!(run(&mut off, &input), input);
}

#[test]
fn block_size_does_not_change_the_sound() {
    let input = mix(&voice(seconds(2.0)), &fan(seconds(2.0), 9));
    let whole = run(&mut trained(0.7).1, &input);
    let mut split = trained(0.7).1;
    let mut pieces = vec![0.0; input.len()];
    for (x, y) in input.chunks(37).zip(pieces.chunks_mut(37)) {
        split.process(x, y).unwrap();
    }
    assert_eq!(whole, pieces);
}

#[test]
fn works_at_common_sample_rates() {
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let (mut control, mut denoiser) = RoomDenoiser::new(rate).unwrap();
        control.set_amount(1.0);
        control.start_learning(signals::LEARN).unwrap();
        let noise: Vec<f32> = white((6.0 * rate) as usize, 3)
            .iter()
            .map(|s| s * 0.01)
            .collect();
        let output = run(&mut denoiser, &noise);
        assert!(control.take_learned().unwrap().is_ok(), "{rate}");
        let end = (5.0 * rate) as usize;
        let removed = level_db(&noise[end..]) - level_db(&output[end..]);
        assert!(removed > 27.0, "{rate} Hz: {removed} dB");
    }
}
