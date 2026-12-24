//! Measures how much of one CPU core the room profile uses.
//! Run with `cargo run --release -p quietbus-denoise --example room_bench`.

use std::error::Error;
use std::hint::black_box;
use std::time::{Duration, Instant};

use quietbus_core::denoise::Denoiser;
use quietbus_denoise::RoomDenoiser;

const SAMPLE_RATE: f32 = 48_000.0;
const SECONDS: usize = 60;
const RUNS: usize = 7;

fn main() -> Result<(), Box<dyn Error>> {
    let source = room_with_bursts(SAMPLE_RATE as usize * SECONDS);
    println!("mono, {SAMPLE_RATE} Hz, {SECONDS} s of audio, best of {RUNS} runs");
    for block_frames in [32, 64, 128, 480] {
        let (mut control, mut denoiser) = RoomDenoiser::new(SAMPLE_RATE)?;
        control.start_learning(Duration::from_secs(2))?;
        let mut output = vec![0.0; block_frames];
        let mut best = f64::MAX;
        for _ in 0..RUNS {
            let started = Instant::now();
            for block in source.chunks_exact(block_frames) {
                denoiser
                    .process(black_box(block), black_box(&mut output))
                    .map_err(|_| "the denoiser failed")?;
            }
            best = best.min(started.elapsed().as_secs_f64());
        }
        control.take_learned().ok_or("nothing was learned")??;
        println!(
            "{block_frames:4} frames: {:.3}% of one core, added delay {} frames",
            best / SECONDS as f64 * 100.0,
            denoiser.latency_frames(),
        );
    }
    Ok(())
}

/// Three seconds of hiss, then a tone that comes and goes, so gates keep moving.
fn room_with_bursts(len: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    (0..len)
        .map(|n| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let hiss = (state as f32 / u32::MAX as f32 - 0.5) * 0.004;
            let speaking = n > 144_000 && n / 9_600 % 2 == 0;
            let tone = (n as f32 * 0.05).sin() * 0.2;
            hiss + if speaking { tone } else { 0.0 }
        })
        .collect()
}
