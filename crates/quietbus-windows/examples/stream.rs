//! Runs the mic path, the app bus or only its output without the app, to test
//! them on a PC.
//!
//! Run `cargo run --release -p quietbus-windows --example stream -- --help`.

// Elsewhere only the tests use most of the code.
#![cfg_attr(not(windows), allow(dead_code))]

#[path = "stream/args.rs"]
mod args;
#[cfg(windows)]
#[path = "stream/noise.rs"]
mod noise;
#[path = "probe/pick.rs"]
mod pick;
#[path = "stream/play_tone.rs"]
mod play_tone;
#[path = "stream/tone.rs"]
mod tone;
#[path = "stream/usage.rs"]
mod usage;
#[path = "stream/verdict.rs"]
mod verdict;

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use args::{Command, Options};
use pick::pick;
use quietbus_core::platform::{
    ActiveStream, AppBus, AppSource, Device, Direction, MicRoute, OutputTarget, Platform,
    PlatformError, ProcessorFactory, StreamState, StreamStats,
};
use quietbus_core::processor::BlockProcessor;

/// A line is printed at least this often, and at once when something changes.
const REPORT_SECONDS: u64 = 10;

fn main() -> ExitCode {
    let outcome = args::parse(std::env::args().skip(1)).and_then(|options| {
        if options.command == Command::Help {
            println!("{}", args::HELP);
            return Ok(());
        }
        start(&options)
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn start(options: &Options) -> Result<(), String> {
    run(&quietbus_windows::WindowsPlatform, options)
}

#[cfg(not(windows))]
fn start(_: &Options) -> Result<(), String> {
    Err("This example needs Windows.".into())
}

fn run(platform: &dyn Platform, options: &Options) -> Result<(), String> {
    println!("process id: {}", std::process::id());
    if options.command == Command::List {
        return list(platform);
    }
    if options.command == Command::Tone {
        return play_tone::play_tone(platform, options);
    }
    for round in 1..=options.times {
        if options.times > 1 {
            println!("start {round} of {}", options.times);
        }
        match options.command {
            Command::Mic => mic(platform, options)?,
            _ => apps(platform, options)?,
        }
    }
    Ok(())
}

fn list(platform: &dyn Platform) -> Result<(), String> {
    println!("mic permission: {:?}", platform.mic_permission());
    for device in platform.devices().map_err(text)? {
        println!(
            "{:?}: {} ({} channels{}{})",
            device.direction,
            device.name,
            device.channels,
            if device.is_default { ", default" } else { "" },
            if device.is_virtual { ", virtual" } else { "" },
        );
    }
    match platform.virtual_mic().map_err(text)? {
        Some(cable) => println!("virtual mic: {}", cable.recording.name),
        None => println!("virtual mic: not installed"),
    }
    for cable in platform.app_cables().map_err(text)? {
        println!("app cable: {}", cable.playback.name);
    }
    for app in platform.audio_apps().map_err(text)? {
        let playing = if app.is_playing { ", playing" } else { "" };
        println!("app: {} [{}]{playing}", app.name, app.id.0);
    }
    Ok(())
}

fn mic(platform: &dyn Platform, options: &Options) -> Result<(), String> {
    let mut inputs = devices(platform, Direction::Input)?;
    let input = match &options.input {
        Some(name) => pick("input", inputs, name, |device| &device.name)?,
        None => {
            inputs.retain(|device| device.is_default);
            inputs.pop().ok_or("there is no default input")?
        }
    };
    let cable = platform
        .virtual_mic()
        .map_err(text)?
        .ok_or("VB-CABLE is not installed")?;
    println!("{} -> {}", input.name, cable.recording.name);
    let route = MicRoute {
        input: input.id,
        input_channel: options.channel,
        virtual_mic: cable.playback.id,
    };
    #[cfg(windows)]
    if let Some(compute) = options.noise {
        let (processor, report) = noise::removal(compute);
        let stream = platform.start_mic(route, processor).map_err(text)?;
        let watched = watch(options, vec![("mic".into(), stream)]);
        println!("{}", report.describe());
        return watched;
    }
    let stream = platform.start_mic(route, unchanged()).map_err(text)?;
    watch(options, vec![("mic".into(), stream)])
}

fn apps(platform: &dyn Platform, options: &Options) -> Result<(), String> {
    let mut cables = platform.app_cables().map_err(text)?;
    let cable = match &options.cable {
        Some(name) => pick("app cable", cables, name, |cable| &cable.playback.name)?,
        None => {
            cables.truncate(1);
            cables
                .pop()
                .ok_or("there is no second cable for app audio")?
        }
    };
    let output = output_target(platform, options)?;
    println!("app cable: {}", cable.playback.name);
    let sources = if options.command == Command::Cable {
        let source = AppSource::Cable(cable.recording.id.clone());
        vec![("cable".to_string(), source)]
    } else {
        let mut sources = Vec::new();
        for name in &options.apps {
            let listed = platform.audio_apps().map_err(text)?;
            let app = pick("app", listed, name, |app| &app.name)?;
            let cable = cable.playback.id.clone();
            let source = AppSource::AppThroughCable { app: app.id, cable };
            sources.push((app.name, source));
        }
        sources
    };
    let mut bus = platform.open_app_bus(output, unchanged()).map_err(text)?;
    let mut streams = Vec::new();
    for (name, source) in sources {
        streams.push((name, bus.add_app(source, unchanged()).map_err(text)?));
    }
    // Last, so the apps leave the mix before the output closes.
    streams.push(("output".into(), Box::new(Output(bus))));
    watch(options, streams)
}

fn output_target(platform: &dyn Platform, options: &Options) -> Result<OutputTarget, String> {
    let Some(name) = &options.output else {
        return Ok(OutputTarget::SystemDefault);
    };
    let outputs = devices(platform, Direction::Output)?;
    let id = pick("output", outputs, name, |device| &device.name)?.id;
    Ok(OutputTarget::Device {
        id,
        first_channel: None,
    })
}

/// Prints what the streams report until the time is up or one of them ends.
fn watch(
    options: &Options,
    mut streams: Vec<(String, Box<dyn ActiveStream>)>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut seen = Vec::new();
    let mut remove_after = options.remove_after.filter(|_| streams.len() > 1);
    for second in 0.. {
        let now: Vec<_> = streams
            .iter()
            .map(|(_, stream)| (stream.state(), stream.stats().dropouts))
            .collect();
        if now != seen || second % REPORT_SECONDS == 0 {
            for (name, stream) in &streams {
                print_health(started.elapsed(), name, stream.state(), stream.stats());
            }
        }
        let ended = now.iter().find_map(|(state, _)| match state {
            StreamState::Ended(error) => Some(text(error.clone())),
            _ => None,
        });
        if let Some(why) = ended {
            return Err(why);
        }
        seen = now;
        if options.seconds.is_some_and(|limit| second >= limit) {
            break;
        }
        if remove_after.is_some_and(|limit| second >= limit) {
            remove_after = None;
            println!("removing {}", streams.remove(0).0);
        }
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn print_health(time: Duration, name: &str, state: StreamState, stats: StreamStats) {
    println!(
        "{:>5} s  {name}: {state:?}, {} dropouts, {:.1} ms",
        time.as_secs(),
        stats.dropouts,
        stats.latency_ms
    );
}

fn devices(platform: &dyn Platform, direction: Direction) -> Result<Vec<Device>, String> {
    let all = platform.devices().map_err(text)?;
    Ok(all
        .into_iter()
        .filter(|device| device.direction == direction)
        .collect())
}

/// The bus as a plain stream. Rust 1.85 cannot convert between the two traits.
struct Output(Box<dyn AppBus>);

impl ActiveStream for Output {
    fn stats(&self) -> StreamStats {
        self.0.stats()
    }

    fn state(&self) -> StreamState {
        self.0.state()
    }
}

/// Passes the sound on as it is.
struct Unchanged;

impl BlockProcessor for Unchanged {
    fn process(&mut self, _: &mut [f32]) {}

    fn latency_frames(&self) -> usize {
        0
    }
}

fn unchanged() -> ProcessorFactory {
    Box::new(|_| Ok(Box::new(Unchanged)))
}

fn text(error: PlatformError) -> String {
    error.to_string()
}
