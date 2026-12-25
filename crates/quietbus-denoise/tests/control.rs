//! Learning, saving and swapping profiles, and the audio thread's promises.
#![allow(unsafe_code)] // Needed only to count allocations.

mod signals;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use quietbus_core::mic_chain::MicChain;
use quietbus_core::processor::BlockProcessor;
use quietbus_denoise::{ControlError, LearnError, NoiseProfile, RoomDenoiser};
use quietbus_dsp::{SharedSettings, StripSettings};
use signals::{
    chatter, fan, level_db, mix, run, seconds, trained, voice, white, BLOCK, LEARN, RATE,
};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: `ptr` came from `alloc` above with the same layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn processing_never_allocates_while_learning_or_swapping() {
    let (mut control, mut denoiser, profile) = trained(0.7);
    let input = fan(seconds(3.0), 5);
    let mut output = vec![0.0; BLOCK];
    control.set_profile(Some(profile)).unwrap();
    control.start_learning(Duration::from_secs(2)).unwrap();
    control.set_amount(0.2);
    let before = ALLOCATIONS.with(Cell::get);
    for block in input.chunks_exact(BLOCK) {
        denoiser.process(block, &mut output).unwrap();
    }
    denoiser.reset();
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
    assert!(control.take_learned().unwrap().is_ok());
}

#[test]
fn cleans_the_mic_chain_without_making_it_later() {
    let chain = |denoiser| {
        let settings = Arc::new(SharedSettings::new(StripSettings::default()));
        MicChain::new(RATE, settings, denoiser).unwrap()
    };
    let (_control, denoiser, _) = trained(0.7);
    let (mut plain, mut clean) = (chain(None), chain(Some(Box::new(denoiser))));
    assert_eq!(clean.latency_frames(), plain.latency_frames());
    let (mut before, mut after) = (fan(seconds(3.0), 5), fan(seconds(3.0), 5));
    before.chunks_mut(BLOCK).for_each(|b| plain.process(b));
    after.chunks_mut(BLOCK).for_each(|b| clean.process(b));
    let removed = level_db(&before[seconds(1.0)..]) - level_db(&after[seconds(1.0)..]);
    assert!((19.0..23.0).contains(&removed), "{removed}");
    assert_eq!(clean.failure_counter().load(Ordering::Relaxed), 0);
}

#[test]
fn learning_does_not_interrupt_the_sound() {
    let input = mix(&voice(seconds(3.0)), &fan(seconds(3.0), 5));
    let quiet = run(&mut trained(0.7).1, &input);
    let (mut control, mut denoiser, _) = trained(0.7);
    control.start_learning(LEARN).unwrap();
    assert_eq!(run(&mut denoiser, &input), quiet);
}

#[test]
fn reports_progress_and_can_be_cancelled() {
    let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
    assert_eq!(control.progress(), None);
    control.start_learning(LEARN).unwrap();
    run(&mut denoiser, &fan(seconds(2.0), 5));
    let halfway = control.progress().unwrap();
    assert!((0.4..0.6).contains(&halfway), "{halfway}");
    control.cancel_learning().unwrap();
    run(&mut denoiser, &fan(seconds(5.0), 5));
    assert_eq!(control.progress(), None);
    assert!(control.take_learned().is_none());
}

#[test]
fn choosing_a_profile_ends_learning_and_stays_in_force() {
    let (_, _, fan_profile) = trained(1.0);
    // Learning would pick up white noise, which is nothing like the fan.
    let noise: Vec<f32> = white(seconds(6.0), 3).iter().map(|s| s * 0.01).collect();
    let (start, rest) = noise.split_at(seconds(1.0));
    for choice in [None, Some(fan_profile)] {
        let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
        control.set_amount(1.0);
        control.start_learning(LEARN).unwrap();
        run(&mut denoiser, start);
        control.set_profile(choice).unwrap();
        let output = run(&mut denoiser, rest);
        assert_eq!(control.progress(), None);
        assert_eq!(control.take_learned(), None);
        let last = seconds(4.0);
        let removed = level_db(&rest[last..]) - level_db(&output[last..]);
        assert!(removed < 3.0, "{choice:?}: {removed} dB removed");
    }
}

#[test]
fn a_short_bump_does_not_spoil_the_profile() {
    let (_, _, expected) = trained(0.7);
    let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
    control.start_learning(LEARN).unwrap();
    let mut room = fan(seconds(5.0), 0x1234_5678);
    let bump = white(seconds(0.08), 11);
    for (sample, bump) in room[seconds(2.0)..].iter_mut().zip(bump) {
        *sample += 0.5 * bump;
    }
    run(&mut denoiser, &room);
    let profile = control.take_learned().unwrap().unwrap();
    for (a, b) in profile.bands().zip(expected.bands()) {
        assert!((a.level_db - b.level_db).abs() < 1.5, "{a:?} {b:?}");
    }
}

#[test]
fn refuses_to_learn_speech_or_silence_and_keeps_the_old_profile() {
    let (mut control, mut denoiser, _) = trained(1.0);
    control.start_learning(LEARN).unwrap();
    run(
        &mut denoiser,
        &mix(&voice(seconds(5.0)), &fan(seconds(5.0), 5)),
    );
    assert_eq!(control.take_learned(), Some(Err(LearnError::Unsteady)));
    control.start_learning(LEARN).unwrap();
    run(&mut denoiser, &vec![0.0; seconds(5.0)]);
    assert_eq!(control.take_learned(), Some(Err(LearnError::TooQuiet)));

    let room = fan(seconds(2.0), 5);
    let output = run(&mut denoiser, &room);
    assert!(level_db(&output[seconds(1.0)..]) < level_db(&room) - 25.0);
}

#[test]
fn refuses_to_learn_someone_who_never_pauses() {
    // Most of the time is speech, so the usual level is speech too. Only the
    // dips between syllables tell it apart from a fan.
    let talk = chatter(seconds(5.0));
    for gain_db in [5.0_f32, -5.0, -15.0] {
        let gain = 10.0_f32.powf(gain_db / 20.0);
        let talk: Vec<f32> = talk.iter().map(|s| s * gain).collect();
        let heard = mix(&talk, &fan(talk.len(), 5));
        // The shortest time that can be asked for, and a usual one.
        for wanted in [Duration::ZERO, LEARN] {
            let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
            control.start_learning(wanted).unwrap();
            run(&mut denoiser, &heard);
            let learned = control.take_learned();
            let level = level_db(&talk);
            assert_eq!(
                learned,
                Some(Err(LearnError::Unsteady)),
                "talk at {level:.0} dBFS, {wanted:?}"
            );
        }
    }
}

#[test]
fn learns_a_fan_that_speeds_up_and_slows_down() {
    // 6 dB between its quietest and its loudest.
    let room: Vec<f32> = fan(seconds(5.0), 5)
        .iter()
        .enumerate()
        .map(|(n, s)| s * 10.0_f32.powf(0.15 * (n as f32 / RATE * 4.0).sin()))
        .collect();
    for wanted in [Duration::ZERO, LEARN] {
        let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
        control.start_learning(wanted).unwrap();
        run(&mut denoiser, &room);
        assert!(control.take_learned().unwrap().is_ok(), "{wanted:?}");
    }
}

#[test]
fn a_saved_profile_works_like_the_learned_one() {
    let (_, _, learned) = trained(0.7);
    let text = serde_json::to_string(&learned).unwrap();
    let loaded: NoiseProfile = serde_json::from_str(&text).unwrap();
    assert_eq!(loaded, learned);

    let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
    control.set_amount(0.7);
    control.set_profile(Some(loaded)).unwrap();
    let room = fan(seconds(3.0), 5);
    let output = run(&mut denoiser, &room);
    let removed = level_db(&room[seconds(1.0)..]) - level_db(&output[seconds(1.0)..]);
    assert!(removed > 19.0, "{removed}");
}

#[test]
fn refuses_damaged_or_foreign_profiles() {
    let (_, _, learned) = trained(0.7);
    let good = serde_json::to_value(learned).unwrap();
    let parse = |value| serde_json::from_value::<NoiseProfile>(value);
    assert!(parse(good.clone()).is_ok());

    let mut level = good.clone();
    level["bands"][3]["level_db"] = 1.0e30.into();
    assert!(parse(level).is_err());
    let mut layout = good.clone();
    layout["bands"][3]["hz"] = 1_234.0.into();
    assert!(parse(layout).is_err());
    let mut short = good.clone();
    short["bands"].as_array_mut().unwrap().pop();
    assert!(parse(short).is_err());
    let mut version = good;
    version["version"] = 99.into();
    assert!(parse(version).is_err());

    let (mut other_rate, _denoiser) = RoomDenoiser::new(96_000.0).unwrap();
    assert!(matches!(
        other_rate.set_profile(Some(learned)),
        Err(ControlError::ProfileRate { .. })
    ));
}

#[test]
fn a_new_profile_or_amount_does_not_click() {
    let (mut control, mut denoiser, profile) = trained(1.0);
    let tone: Vec<f32> = (0..seconds(4.0))
        .map(|n| 0.002 * (n as f32 * 0.013).sin())
        .collect();
    let (first, second) = tone.split_at(seconds(1.0));
    let mut output = run(&mut denoiser, first);
    control.set_profile(None).unwrap();
    output.extend(run(&mut denoiser, &second[..seconds(1.0)]));
    control.set_profile(Some(profile)).unwrap();
    output.extend(run(&mut denoiser, &second[seconds(1.0)..seconds(2.0)]));
    control.set_amount(0.0);
    output.extend(run(&mut denoiser, &second[seconds(2.0)..]));
    let steepest = 0.002 * 0.013;
    let jump = output
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(jump < 1.5 * steepest, "{jump} against {steepest}");
}

#[test]
fn an_impatient_user_gets_an_error_not_a_wait() {
    let (mut control, _denoiser) = RoomDenoiser::new(RATE).unwrap();
    let busy = (0..100).any(|_| control.set_profile(None) == Err(ControlError::Busy));
    assert!(
        busy,
        "the audio thread is not running, so the queue must fill"
    );
}

#[test]
fn reset_forgets_past_audio_but_keeps_the_profile() {
    let room = fan(seconds(2.0), 5);
    let (mut control, mut fresh) = RoomDenoiser::new(RATE).unwrap();
    let (_other, mut used, profile) = trained(0.7);
    control.set_amount(0.7);
    control.set_profile(Some(profile)).unwrap();
    run(&mut fresh, &[]);
    fresh.reset();
    run(&mut used, &white(seconds(1.0), 3));
    used.reset();
    assert_eq!(run(&mut used, &room), run(&mut fresh, &room));
}

#[test]
fn bad_input_is_survived() {
    let (_control, mut denoiser, _) = trained(0.7);
    run(
        &mut denoiser,
        &[
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
        ],
    );
    let output = run(&mut denoiser, &white(seconds(1.0), 3));
    assert!(output.iter().all(|s| s.is_finite()));
    assert!(level_db(&output) > -10.0);
    assert_eq!(
        denoiser.process(&[0.0; 4], &mut [0.0; 3]),
        Err(DenoiseFailed)
    );
    for rate in [0.0, 8_000.0, f32::NAN, f32::INFINITY, 1.0e9] {
        assert!(RoomDenoiser::new(rate).is_err(), "{rate}");
    }
}
