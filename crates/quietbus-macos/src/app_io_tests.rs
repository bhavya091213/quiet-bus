//! Drives the callbacks with hand-made buffers instead of devices.

use quietbus_core::bridge::{clock_bridge, BridgeConfig};

use super::*;
use crate::mic_io::tests::{call, Double, ALLOCATIONS};

const BLOCK: usize = 64;

struct App {
    input: TapInput,
    health: Arc<TapHealth>,
    open: Arc<AtomicBool>,
    seat: Option<Seat>,
}

fn join(slots: &Arc<Slots>) -> App {
    let (writer, reader) = clock_bridge(BridgeConfig {
        input_rate: 48_000.0,
        output_rate: 48_000.0,
        channels: 2,
        target_ms: 5.0,
        input_block: BLOCK,
        max_block: BLOCK,
    })
    .unwrap();
    let health = Arc::new(TapHealth::default());
    let open = Arc::new(AtomicBool::new(true));
    let strip = Strip::new(reader, Box::new(Double), BLOCK, Arc::clone(&open));
    App {
        input: TapInput::new(writer, BLOCK, Arc::clone(&health)),
        health,
        open,
        seat: Some(slots.add(strip).unwrap()),
    }
}

fn bus(pair: [usize; 2]) -> (Arc<Slots>, BusOutput) {
    let slots = Arc::<Slots>::default();
    let output = BusOutput::new(
        Arc::clone(&slots),
        Box::new(Double),
        BLOCK,
        pair,
        Arc::default(),
    );
    (slots, output)
}

/// Runs the callbacks for a while and returns the last block played on a
/// device with four channels.
fn play(apps: &mut [(&mut App, [f32; 2])], output: &mut BusOutput) -> Vec<f32> {
    let mut played = vec![9.0; BLOCK * 4];
    for _ in 0..50 {
        for (app, level) in apps.iter_mut() {
            let mut captured = level.repeat(BLOCK);
            call(&mut app.input, [(2, &mut captured), (0, &mut [])], None);
        }
        call(output, [(4, &mut played), (0, &mut [])], None);
    }
    played
}

fn assert_frame(played: &[f32], wanted: [f32; 4]) {
    let last = &played[played.len() - 4..];
    let close = last.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1.0e-3);
    assert!(close, "{last:?} instead of {wanted:?}");
}

#[test]
fn apps_are_processed_added_and_sent_to_the_chosen_pair() {
    let (slots, mut output) = bus([2, 3]);
    let (mut a, mut b) = (join(&slots), join(&slots));
    let played = play(
        &mut [(&mut a, [0.1, 0.0]), (&mut b, [0.02, 0.05])],
        &mut output,
    );
    // Doubled by the strip and again by the master.
    assert_frame(&played, [0.0, 0.0, 0.48, 0.2]);
}

#[test]
fn a_strip_is_silent_while_its_original_is_audible() {
    let (slots, mut output) = bus([0, 1]);
    let mut app = join(&slots);
    app.open.store(false, Ordering::Relaxed);
    let played = play(&mut [(&mut app, [0.1, 0.1])], &mut output);
    assert_frame(&played, [0.0; 4]);
    app.open.store(true, Ordering::Relaxed);
    let played = play(&mut [(&mut app, [0.1, 0.1])], &mut output);
    assert_frame(&played, [0.4, 0.4, 0.0, 0.0]);
}

#[test]
fn an_app_can_leave_while_the_others_play_on() {
    let (slots, mut output) = bus([0, 1]);
    let (mut a, mut b) = (join(&slots), join(&slots));
    play(
        &mut [(&mut a, [0.1, 0.1]), (&mut b, [0.1, 0.1])],
        &mut output,
    );
    let seat = a.seat.take();
    let leaving = std::thread::spawn(move || drop(seat));
    while !leaving.is_finished() {
        play(&mut [(&mut b, [0.1, 0.1])], &mut output);
    }
    leaving.join().unwrap();
    assert_eq!(slots.slots[0].state.load(Ordering::Relaxed), FREE);
    let played = play(&mut [(&mut b, [0.1, 0.1])], &mut output);
    assert_frame(&played, [0.4, 0.4, 0.0, 0.0]);
}

#[test]
fn leaving_a_stopped_output_does_not_hang() {
    let (slots, output) = bus([0, 1]);
    let app = join(&slots);
    drop(output);
    slots.close();
    let start = Instant::now();
    drop(app);
    assert!(start.elapsed() < LEAVE_TIMEOUT);
}

#[test]
fn only_sound_counts_as_signal() {
    let (slots, mut output) = bus([0, 1]);
    let mut app = join(&slots);
    play(&mut [(&mut app, [0.0, 0.0])], &mut output);
    assert_eq!(app.health.loud_blocks.load(Ordering::Relaxed), 0);
    // Silence still shows that both devices are alive.
    assert_eq!(app.health.calls.load(Ordering::Relaxed), 50);
    assert_eq!(output.health.calls.load(Ordering::Relaxed), 50);
    play(&mut [(&mut app, [0.0, 1.0e-6])], &mut output);
    assert_eq!(app.health.loud_blocks.load(Ordering::Relaxed), 50);
}

#[test]
fn the_callbacks_never_allocate() {
    let (slots, mut output) = bus([0, 1]);
    let mut app = join(&slots);
    let mut captured = vec![0.1; BLOCK * 2];
    let mut played = vec![0.0; BLOCK * 2];
    let before = ALLOCATIONS.with(std::cell::Cell::get);
    for _ in 0..100 {
        call(&mut app.input, [(2, &mut captured), (0, &mut [])], None);
        call(&mut output, [(2, &mut played), (0, &mut [])], None);
    }
    assert_eq!(ALLOCATIONS.with(std::cell::Cell::get), before);
}
