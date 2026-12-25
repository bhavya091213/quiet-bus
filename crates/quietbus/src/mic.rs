//! Runs the mic path from the command line.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::mic_chain::MicChain;
use quietbus_core::platform::{
    ActiveStream, DeviceId, Direction, MicRoute, Platform, PlatformError, ProcessorFactory,
    StreamState,
};
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{SharedSettings, StripSettings};

use crate::args::MicChoice;

const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// Runs until Ctrl-C or until the stream ends on its own.
pub fn run(platform: &impl Platform, choice: &MicChoice) -> Result<(), String> {
    let text = |error: PlatformError| error.to_string();
    let cable = platform
        .virtual_mic()
        .map_err(text)?
        .ok_or("no virtual mic is installed, so there is nowhere to send the voice")?;
    let devices = platform.devices().map_err(text)?;
    let input = devices
        .iter()
        .filter(|d| d.direction == Direction::Input)
        .find(|d| match &choice.input {
            Some(id) => d.id == DeviceId(id.clone()),
            None => d.is_default,
        })
        .ok_or("that microphone was not found; run quietbus to list them")?;

    let stopped = on_ctrl_c()?;
    let route = MicRoute {
        input: input.id.clone(),
        input_channel: choice.channel,
        virtual_mic: cable.playback.id.clone(),
    };
    let stream = platform.start_mic(route, mic_chain()).map_err(text)?;
    println!(
        "{} channel {} -> {}. Press Ctrl-C to stop.",
        input.name,
        u32::from(choice.channel) + 1,
        cable.recording.name
    );
    report_until_stopped(stream.as_ref(), &stopped, "is the mic muted?")
}

/// Receives a message when the user presses Ctrl-C.
pub fn on_ctrl_c() -> Result<Receiver<()>, String> {
    let (stop, stopped) = channel();
    ctrlc::set_handler(move || {
        // Fails only when the program is already leaving.
        let _ = stop.send(());
    })
    .map_err(|error| error.to_string())?;
    Ok(stopped)
}

/// Prints the stream's health until Ctrl-C or until it ends on its own.
/// `silence` says what to check when only zeros arrive.
pub fn report_until_stopped(
    stream: &dyn ActiveStream,
    stopped: &Receiver<()>,
    silence: &str,
) -> Result<(), String> {
    loop {
        let finished = match stopped.recv_timeout(REPORT_INTERVAL) {
            Err(RecvTimeoutError::Timeout) => false,
            Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
        };
        let stats = stream.stats();
        let numbers = format!(
            "delay about {:.1} ms, dropouts {}",
            stats.latency_ms, stats.dropouts
        );
        match stream.state() {
            StreamState::Ended(error) => return Err(format!("{error} ({numbers})")),
            StreamState::Starting => println!("starting"),
            StreamState::Running => println!("{numbers}"),
            StreamState::NoSignal => println!("{numbers}, only silence: {silence}"),
        }
        if finished {
            return Ok(());
        }
    }
}

/// The voice chain with its standard settings and no noise removal.
fn mic_chain() -> ProcessorFactory {
    let settings = Arc::new(SharedSettings::new(StripSettings::default()));
    Box::new(move |format| {
        MicChain::new(format.sample_rate, Arc::clone(&settings), None)
            .map(|chain| Box::new(chain) as Box<dyn BlockProcessor>)
            .map_err(|error| PlatformError::Unsupported(error.to_string()))
    })
}
