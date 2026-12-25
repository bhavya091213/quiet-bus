//! The `tone` command: tests the output half without a cable or an app.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use quietbus_core::platform::{
    AppBus, Direction, OutputTarget, Platform, ProcessorFactory, StreamState, MIC_SAMPLE_RATE,
};

use crate::args::{Options, TONE_SECONDS};
use crate::tone::Tone;
use crate::usage;
use crate::verdict::Seen;
use crate::{devices, output_target, print_health, text};

/// Silence after the tone, so its end leaves the device before it closes.
const TAIL_SECONDS: f64 = 0.25;
/// How much longer than the sound a run may take before it is stopped.
const GRACE: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(10);

/// Runs every round, even after a failure, to show how often it fails.
pub fn play_tone(platform: &dyn Platform, options: &Options) -> Result<(), String> {
    let output = output_target(platform, options)?;
    println!("output: {}", name(platform, &output)?);
    let mut failed = 0;
    print_usage(options, "before");
    for round in 1..=options.times {
        if options.times > 1 {
            println!("start {round} of {}", options.times);
        }
        match play_once(platform, options, output.clone()) {
            Ok(what) => println!("passed: {what}"),
            Err(why) => {
                failed += 1;
                println!("failed: {why}");
            }
        }
        // Windows keeps some for itself after the first start.
        if round == 1 {
            print_usage(options, "after the first start");
        }
    }
    print_usage(options, "after the last start");
    if failed > 0 {
        return Err(format!("FAILED: {failed} of {} starts", options.times));
    }
    println!("PASSED: {} of {} starts", options.times, options.times);
    if !options.silent {
        println!("This only shows that Windows took the sound. Did you hear the tone?");
    }
    Ok(())
}

fn name(platform: &dyn Platform, output: &OutputTarget) -> Result<String, String> {
    let chosen = devices(platform, Direction::Output)?
        .into_iter()
        .find(|device| match output {
            OutputTarget::Device { id, .. } => device.id == *id,
            _ => device.is_default,
        });
    Ok(chosen.map_or_else(|| "unknown".into(), |device| device.name))
}

fn print_usage(options: &Options, when: &str) {
    if options.times > 1 {
        println!("{when}: {}", usage::describe());
    }
}

fn play_once(
    platform: &dyn Platform,
    options: &Options,
    output: OutputTarget,
) -> Result<String, String> {
    let seconds = options.seconds.unwrap_or(TONE_SECONDS);
    let frames = Arc::new(AtomicU64::new(0));
    let master = tone(seconds, options.silent, Arc::clone(&frames));
    let bus = platform.open_app_bus(output, master).map_err(text)?;
    watch(&*bus, &frames, seconds).verdict()
}

fn tone(seconds: u64, silent: bool, frames: Arc<AtomicU64>) -> ProcessorFactory {
    Box::new(move |format| {
        let tone = Tone::new(format, seconds, silent, Arc::clone(&frames));
        Ok(Box::new(tone))
    })
}

/// Waits until the tone and its tail were made, the stream ends or time is up.
fn watch(bus: &dyn AppBus, frames: &AtomicU64, seconds: u64) -> Seen {
    let length = seconds as f64 + TAIL_SECONDS;
    let wanted = (length * f64::from(MIC_SAMPLE_RATE)) as u64;
    let limit = Duration::from_secs_f64(length) + GRACE;
    let started = Instant::now();
    let mut next_line = Duration::ZERO;
    let mut first = None;
    let (mut dropouts, mut last_dropout) = (0, Duration::ZERO);
    loop {
        let (now, made) = (started.elapsed(), frames.load(Ordering::Relaxed));
        let (state, stats) = (bus.state(), bus.stats());
        if stats.dropouts > dropouts {
            (dropouts, last_dropout) = (stats.dropouts, now);
        }
        if state == StreamState::Running {
            first.get_or_insert((now, made));
        }
        let ended = match &state {
            StreamState::Ended(error) => Some(text(error.clone())),
            _ => None,
        };
        let finished = made >= wanted;
        let over = finished || ended.is_some() || now >= limit;
        if over || now >= next_line {
            print_health(now, "output", state, stats);
            next_line += Duration::from_secs(1);
        }
        if over {
            return Seen {
                running: first.map(|(since, _)| now - since),
                frames: first.map_or(0, |(_, before)| made - before),
                finished,
                dropouts,
                last_dropout,
                ended,
            };
        }
        thread::sleep(LOOK);
    }
}
