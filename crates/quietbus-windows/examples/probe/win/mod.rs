//! Runs the measurements on Windows.

mod com;
mod play;
mod process;
mod stream;

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use quietbus_core::platform::{Device, DeviceId, Direction};

use com::{Com, Context, Endpoint, Res};
use process::{Session, VolumeGuard};
use stream::{cancelled, pause, Recorder, Source};

use crate::args::{Options, Target};
use crate::cables;
use crate::pick::pick;
use crate::report::{ClickResult, CpuUse, DeviceRow, LoopbackResult, Report};
use crate::signal::{self, spread, Spread, CLICK_GAP_MS};
use crate::system;
use crate::verdict::{Step, MUTED};

const CLICKS: usize = 20;
const CLAP_SECONDS: f64 = 12.0;
/// The strongest noise models add about 40 ms; this leaves plenty of room.
const LONGEST_MIC_DELAY_MS: f64 = 300.0;
const CPU_MS: u64 = 30_000;
/// How long one loopback level is measured, and how much of its start to skip.
const LEVEL_SECONDS: f64 = 2.0;
const LEVEL_SKIP_MS: f64 = 300.0;
const AS_IT_WAS: &str = "as it was";
const SETTLE_MS: u64 = 300;
/// Time to read a warning and press Ctrl+C.
const WARNING_MS: u64 = 4_000;

/// Runs what was asked for. A failed part is noted and the rest still runs.
pub fn run(options: &Options) -> Res<Report> {
    process::catch_ctrl_c()?;
    let _com = Com::start()?;
    let mut report = Report {
        command: command_line(options),
        ..Report::default()
    };
    eprintln!("Reading devices and drivers.");
    let endpoints = com::endpoints()?;
    report.devices = endpoints.iter().map(device_row).collect();
    let cables = find_cables(&endpoints, &report.devices, options.cable.as_deref());
    report.cables = cables
        .iter()
        .map(|(playback, recording)| (playback.name.clone(), recording.name.clone()))
        .collect();
    let facts = note(&mut report.problems, "Windows facts", system_facts());
    if let Some((facts, incomplete)) = facts {
        report.problems.extend(incomplete);
        report.system = facts.system;
        report.drivers = facts.drivers;
    }

    let cable = cables
        .first()
        .ok_or_else(|| "no virtual cable was found".to_string());
    let problems = &mut report.problems;
    if options.click {
        let result = cable.clone().and_then(measure_clicks);
        report.click = note(problems, "--click", result);
    }
    if options.mic_delay && !cancelled() {
        let result = cable.and_then(|c| measure_mic(&endpoints, c, options.mic.as_deref()));
        report.mic_delay = note(problems, "--mic-delay", result);
    }
    if let Some(target) = options.loopback.as_ref().filter(|_| !cancelled()) {
        let result = measure_loopback(&endpoints, target, options.change_volume);
        report.loopback = note(problems, "loopback", result);
    }
    if let Some(pid) = options.cpu.filter(|_| !cancelled()) {
        report.cpu = note(problems, "--cpu", measure_cpu(pid));
    }
    Ok(report)
}

fn note<T>(problems: &mut Vec<String>, part: &str, result: Res<T>) -> Option<T> {
    result
        .map_err(|why| {
            eprintln!("{part}: {why}");
            problems.push(format!("{part}: {why}"));
        })
        .ok()
}

/// The command to repeat this run. Device names stay out: they can be personal.
fn command_line(options: &Options) -> String {
    let mut text = String::from("cargo run --release -p quietbus-windows --example probe --");
    let mut add = |on: bool, flag: &str| {
        if on {
            text.push(' ');
            text.push_str(flag);
        }
    };
    add(options.click, "--click");
    add(options.mic_delay, "--mic-delay");
    match &options.loopback {
        Some(Target::App(app)) => add(true, &format!("--loopback {app}")),
        Some(Target::Tone) => add(true, "--loopback-tone"),
        None => {}
    }
    add(options.change_volume, "--change-volume");
    add(options.cpu.is_some(), "--cpu PID");
    add(options.cable.is_some(), "--cable TEXT");
    add(options.mic.is_some(), "--mic TEXT");
    text
}

fn device_row(endpoint: &Endpoint) -> DeviceRow {
    DeviceRow {
        name: endpoint.name.clone(),
        direction: if endpoint.plays { "output" } else { "input" },
        is_default: endpoint.is_default,
        details: com::details(&endpoint.id),
    }
}

/// Every cable as Quietbus pairs them, the mic's first. `wanted` keeps those
/// whose adapter name contains it.
fn find_cables(
    endpoints: &[Endpoint],
    rows: &[DeviceRow],
    wanted: Option<&str>,
) -> Vec<(Endpoint, Endpoint)> {
    let ends: Vec<cables::Endpoint> = endpoints
        .iter()
        .zip(rows)
        .filter(|(e, _)| wanted.is_none_or(|text| contains(&e.adapter, text)))
        .map(|(e, row)| cables::Endpoint {
            device: Device {
                id: DeviceId(e.id.clone()),
                name: e.name.clone(),
                direction: if e.plays {
                    Direction::Output
                } else {
                    Direction::Input
                },
                channels: row.details.as_ref().map_or(0, |details| details.channels),
                is_virtual: true,
                is_default: e.is_default,
            },
            adapter: e.adapter.clone(),
        })
        .collect();
    let find = |id: &DeviceId| endpoints.iter().find(|e| e.id == id.0).cloned();
    cables::pair(&ends)
        .iter()
        .filter_map(|cable| Some((find(&cable.playback.id)?, find(&cable.recording.id)?)))
        .collect()
}

fn contains(text: &str, part: &str) -> bool {
    text.to_lowercase().contains(&part.to_lowercase())
}

fn system_facts() -> Res<(system::Facts, Option<String>)> {
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let shell = PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", system::SCRIPT])
        .output()
        .context("starting PowerShell")?;
    let facts = system::parse(&String::from_utf8_lossy(&output.stdout));
    let incomplete = (!output.status.success()).then(|| {
        let error = String::from_utf8_lossy(&output.stderr);
        let first = error.lines().next().unwrap_or("no message");
        format!("Windows facts are incomplete: {first}")
    });
    Ok((facts, incomplete))
}

/// Says what is about to happen and leaves time to stop it.
fn warn(text: &str) -> Res<()> {
    eprintln!("\n{text}\nPress Ctrl+C now to stop.");
    pause(WARNING_MS)
}

fn measure_clicks((playback, recording): &(Endpoint, Endpoint)) -> Res<ClickResult> {
    warn(&format!(
        "PLAYING {CLICKS} quiet clicks into {} and RECORDING {}. An app that uses the \
         cable as its mic will hear them.",
        playback.name, recording.name
    ))?;
    let epoch = Instant::now();
    let seconds = (CLICKS as f64 + 5.0) * CLICK_GAP_MS / 1_000.0;
    let recorder = Recorder::start(Source::Input(recording.id.clone()), seconds, epoch)?;
    let played = play::clicks(&playback.id, CLICKS, epoch);
    let heard = recorder.finish()?;
    let played = played?;
    let delays = signal::click_delays(&played.clicks, &heard)?;
    if delays.write_to_read.is_empty() {
        return Err("no click came back; check the cable's volume and mute".into());
    }
    Ok(ClickResult {
        played: played.clicks.len(),
        device: spread(&delays.device),
        write_to_read: spread(&delays.write_to_read),
        setup: format!("{}, {}", playback.name, played.setup),
        gaps: heard.gaps,
    })
}

fn measure_mic(
    endpoints: &[Endpoint],
    (_, cable): &(Endpoint, Endpoint),
    wanted: Option<&str>,
) -> Res<Spread> {
    let mut mics: Vec<&Endpoint> = endpoints
        .iter()
        .filter(|e| !e.plays && e.id != cable.id)
        .collect();
    let mic = match wanted {
        Some(text) => pick("mic", mics, text, |mic| &mic.name)?,
        None => {
            mics.retain(|mic| mic.is_default);
            mics.pop()
                .ok_or("the default input is not a mic; choose one with --mic TEXT")?
        }
    };
    warn(&format!(
        "RECORDING {} and {} for {CLAP_SECONDS} seconds. Quietbus must already be \
         sending this mic to the cable. Clap once every two seconds.",
        mic.name, cable.name
    ))?;
    let epoch = Instant::now();
    let direct = Recorder::start(Source::Input(mic.id.clone()), CLAP_SECONDS, epoch)?;
    let through = Recorder::start(Source::Input(cable.id.clone()), CLAP_SECONDS, epoch)?;
    eprintln!("Clap now.");
    let (direct, through) = (direct.finish()?, through.finish()?);
    if cancelled() {
        return Err("stopped by Ctrl+C".into());
    }
    let delays = signal::clap_delays(&direct, &through, LONGEST_MIC_DELAY_MS);
    spread(&delays).ok_or_else(|| {
        "no clap was found in both recordings; is Quietbus running with this mic?".into()
    })
}

fn measure_loopback(
    endpoints: &[Endpoint],
    target: &Target,
    change_volume: bool,
) -> Res<LoopbackResult> {
    let mut warning = String::new();
    if *target == Target::Tone {
        warning.push_str("PLAYING a quiet tone on the default output. ");
    }
    warning.push_str("RECORDING the app and everything on its output device.");
    if change_volume {
        warning
            .push_str(" LOWERING and MUTING the app for a few seconds, then restoring its volume.");
    }
    warn(&warning)?;

    // Dropped last, after the volume is restored.
    let _tone = match target {
        Target::Tone => {
            let output = endpoints
                .iter()
                .find(|e| e.plays && e.is_default)
                .ok_or("there is no default output")?;
            let tone = play::Tone::start(&output.id)?;
            pause(SETTLE_MS)?;
            Some(tone)
        }
        Target::App(_) => None,
    };
    let sessions = process::sessions(endpoints);
    let chosen = choose(&sessions, target)?;
    let (pid, output) = (chosen.pid, chosen.endpoint.id.clone());
    let app = match target {
        Target::Tone => "this probe's own tone".into(),
        Target::App(_) => chosen.app.clone(),
    };
    let mut steps = Vec::new();
    if change_volume {
        let own = sessions.iter().filter(|s| s.pid == pid);
        let volume = VolumeGuard::remember(own)?;
        if !volume.is_audible() {
            return Err("the app is muted or nearly so; turn it up in the volume mixer".into());
        }
        for (label, share, muted) in [
            (AS_IT_WAS, 1.0, false),
            ("half of that", 0.5, false),
            ("a quarter of that", 0.25, false),
            (MUTED, 1.0, true),
            ("as it was, again", 1.0, false),
        ] {
            volume.set(share, muted)?;
            pause(SETTLE_MS)?;
            let heard = if muted { 0.0 } else { share };
            steps.push(level_step(label, Some(heard), pid, &output)?);
        }
    } else {
        steps.push(level_step(AS_IT_WAS, None, pid, &output)?);
    }
    Ok(LoopbackResult { app, steps })
}

/// Finds the one process to record. A playing one wins over a silent one.
fn choose<'a>(sessions: &'a [Session], target: &Target) -> Res<&'a Session> {
    let own = std::process::id();
    let fits = |s: &&Session| match target {
        Target::Tone => s.pid == own,
        Target::App(text) => text
            .parse::<u32>()
            .map_or_else(|_| contains(&s.app, text), |pid| s.pid == pid),
    };
    let mut found: Vec<&Session> = sessions.iter().filter(fits).collect();
    if found.iter().any(|s| s.is_active) {
        found.retain(|s| s.is_active);
    }
    match found[..] {
        [first, ref rest @ ..] if rest.iter().all(|s| s.pid == first.pid) => Ok(first),
        _ => {
            for s in sessions {
                let state = if s.is_active { "playing" } else { "silent" };
                eprintln!("  {} {} on {}, {state}", s.pid, s.app, s.endpoint.name);
            }
            Err(if found.is_empty() {
                "no such app has an audio session; choose one from the list above".into()
            } else {
                "several processes match; use a process id from the list above".into()
            })
        }
    }
}

fn level_step(label: &str, volume: Option<f32>, pid: u32, output: &str) -> Res<Step> {
    eprintln!("Recording with the volume {label}.");
    let epoch = Instant::now();
    let device = Recorder::start(Source::Output(output.into()), LEVEL_SECONDS, epoch)?;
    let process = Recorder::start(Source::Process(pid), LEVEL_SECONDS, epoch)?;
    let (device, process) = (device.finish()?, process.finish()?);
    if cancelled() {
        return Err("stopped by Ctrl+C".into());
    }
    Ok(Step {
        label: label.into(),
        volume,
        process_db: signal::level_db(process.after_ms(LEVEL_SKIP_MS)),
        device_db: signal::level_db(device.after_ms(LEVEL_SKIP_MS)),
    })
}

fn measure_cpu(pid: u32) -> Res<CpuUse> {
    eprintln!("Watching process {pid} for {} s.", CPU_MS / 1_000);
    let processors = std::thread::available_parallelism()
        .context("counting processors")?
        .get();
    let started = Instant::now();
    let before = process::cpu_seconds(pid)?;
    pause(CPU_MS)?;
    let after = process::cpu_seconds(pid)?;
    Ok(CpuUse {
        pid,
        seconds: started.elapsed().as_secs_f64(),
        busy_seconds: after - before,
        processors,
    })
}
