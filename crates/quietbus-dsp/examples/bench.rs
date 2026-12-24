//! Measures how much of one CPU core a strip uses.
//! Run with `cargo run --release -p quietbus-dsp --example bench`.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripError, StripSettings};

const SAMPLE_RATE: f32 = 48_000.0;
const BLOCK_FRAMES: usize = 480;
const SECONDS: usize = 60;

fn main() -> Result<(), StripError> {
    let settings = StripSettings {
        deesser_on: 1.0,
        compressor_on: 1.0,
        ..StripSettings::default()
    };
    let shared = Arc::new(SharedSettings::new(settings));
    let mut strip = ChannelStrip::new(SAMPLE_RATE, 2, shared)?;
    let source: Vec<f32> = (0..BLOCK_FRAMES * 2)
        .map(|n| (n as f32 * 0.13).sin() * 0.7)
        .collect();
    let mut block = source.clone();

    let started = Instant::now();
    for _ in 0..SECONDS * SAMPLE_RATE as usize / BLOCK_FRAMES {
        block.copy_from_slice(&source);
        strip.process(black_box(&mut block));
    }
    let share = started.elapsed().as_secs_f64() / SECONDS as f64 * 100.0;
    println!("stereo strip, all effects on: {share:.3}% of one core");
    println!("added delay: {} frames", strip.latency_frames());
    Ok(())
}
