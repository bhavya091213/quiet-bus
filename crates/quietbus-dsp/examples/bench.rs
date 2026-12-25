//! Measures how much of one CPU core a strip uses.
//!
//! `cargo run --release -p quietbus-dsp --example bench -- [scenario] [channels] [block] [seconds]`
//!
//! Wall-clock time is only useful on a quiet machine. On a busy one, build the
//! example and compare "instructions retired" from `/usr/bin/time -l` with the
//! `copy` scenario, which does everything except call the strip.

use std::hint::black_box;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripError, StripSettings};

const SAMPLE_RATE: f32 = 48_000.0;
const SCENARIOS: &str = "copy, default, all, eq, loud or drag";

fn settings_for(scenario: &str) -> Option<StripSettings> {
    let default = StripSettings::default();
    let all = StripSettings {
        deesser_on: 1.0,
        compressor_on: 1.0,
        ..default
    };
    let eq = StripSettings {
        low_gain_db: 4.0,
        mid_gain_db: -3.0,
        high_gain_db: 2.0,
        ..all
    };
    Some(match scenario {
        // Rumble filter and limiter, with a flat EQ.
        "copy" | "default" => default,
        // Every switch on, with a flat EQ.
        "all" => all,
        // Every switch on and every EQ band in use.
        "eq" | "drag" => eq,
        // The same with enough gain to keep the limiter working.
        "loud" => StripSettings {
            output_gain_db: 24.0,
            ..eq
        },
        _ => return None,
    })
}

fn run(
    scenario: &str,
    settings: StripSettings,
    channels: usize,
    block_frames: usize,
    seconds: usize,
) -> Result<(), StripError> {
    let shared = Arc::new(SharedSettings::new(settings));
    let mut strip = ChannelStrip::new(SAMPLE_RATE, channels, Arc::clone(&shared))?;
    let source: Vec<f32> = (0..block_frames * channels)
        .map(|n| (n as f32 * 0.13).sin() * 0.7)
        .collect();
    let mut block = source.clone();

    let started = Instant::now();
    for n in 0..seconds * SAMPLE_RATE as usize / block_frames {
        block.copy_from_slice(&source);
        if scenario == "drag" {
            // A knob that never rests, so every glide is always running.
            shared.store(StripSettings {
                mid_gain_db: (n % 12) as f32,
                ..settings
            });
        }
        let audio = black_box(&mut block);
        if scenario != "copy" {
            strip.process(audio);
        }
    }
    let share = started.elapsed().as_secs_f64() / seconds as f64 * 100.0;
    println!(
        "{scenario}, {channels} channel(s), {block_frames}-frame blocks: {share:.3}% of one core"
    );
    println!("added delay: {} frames", strip.latency_frames());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let scenario = args.first().map_or("all", String::as_str);
    let number = |index: usize, default: usize| {
        args.get(index)
            .map_or(Some(default), |text| text.parse().ok())
            .filter(|n| *n > 0)
    };
    let (Some(settings), Some(channels), Some(block), Some(seconds)) = (
        settings_for(scenario),
        number(1, 2),
        number(2, 480),
        number(3, 60),
    ) else {
        eprintln!("usage: bench [{SCENARIOS}] [channels] [block frames] [seconds]");
        return ExitCode::FAILURE;
    };
    match run(scenario, settings, channels, block, seconds) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
