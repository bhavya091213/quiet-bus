//! Opens the two devices of a mic route and joins them.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_audio::{
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyBufferFrameSizeRange,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyLatency,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset,
    kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyStreams,
    kAudioStreamPropertyLatency, AudioObjectID,
};
use objc2_core_audio_types::AudioValueRange;
use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeMonitor};
use quietbus_core::platform::{
    DeviceId, Direction, MicRoute, PlatformError, ProcessorFactory, StreamFormat, MIC_SAMPLE_RATE,
};

use crate::io::IoProc;
use crate::mic::Event;
use crate::mic_io::{Health, MicInput, MicOutput};
use crate::recovery::Pulse;
use crate::watch::{self, Listener};
use crate::{devices, hal};

/// Device buffer we ask for, in frames at 48 kHz.
const BUFFER_FRAMES: f64 = 64.0;
/// Room for callbacks that run late, on top of a full input block.
const JITTER_MS: f64 = 1.0;
/// How long a device may take to change its sample rate.
const RATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(2);

/// What must stay the same while a session runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct End {
    pub object: AudioObjectID,
    pub rate: f64,
    pub channels: u16,
    /// Value of [`watch::restarts`]. A new audio service forgets our callbacks
    /// even when the device looks the same.
    pub service: u64,
}

impl End {
    pub fn read(id: &DeviceId, side: Direction) -> Result<Self, PlatformError> {
        // Read first, so a restart in between shows up as a change.
        let service = watch::restarts();
        let object = devices::find(id)?;
        let channels = devices::channels(object, side)?;
        if channels == 0 {
            // `devices::list` has no such entry either. It can happen for a
            // moment while the device changes its format.
            return Err(PlatformError::DeviceNotFound(id.clone()));
        }
        let rate = hal::get(object, hal::global(kAudioDevicePropertyNominalSampleRate))?;
        Ok(Self {
            object,
            rate,
            channels,
            service,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ends {
    pub input: End,
    pub output: End,
}

impl Ends {
    /// Looks both devices up again and checks that the route still fits them.
    pub fn read(route: &MicRoute) -> Result<Self, PlatformError> {
        let input = End::read(&route.input, Direction::Input)?;
        if route.input_channel >= input.channels {
            return Err(PlatformError::Unsupported(format!(
                "input {} was chosen, but the device has {}",
                u32::from(route.input_channel) + 1,
                input.channels
            )));
        }
        let output = End::read(&route.virtual_mic, Direction::Output)?;
        Ok(Self { input, output })
    }
}

/// Both callbacks running. Dropping it stops them.
pub struct Session {
    pub ends: Ends,
    pub monitor: BridgeMonitor,
    /// Delay of everything except the bridge, in milliseconds.
    pub fixed_delay_ms: f32,
    /// For the input and the output.
    pulses: [Pulse; 2],
    _listeners: Vec<Listener>,
    _input: IoProc<MicInput>,
    _output: IoProc<MicOutput>,
}

impl Session {
    pub fn open(
        route: &MicRoute,
        factory: &mut ProcessorFactory,
        health: &Arc<Health>,
        events: &Sender<Event>,
    ) -> Result<Self, PlatformError> {
        let output = Ends::read(route)?.output;
        use_mic_rate(output)?;
        let ends = Ends::read(route)?;
        let processor = factory(StreamFormat {
            sample_rate: MIC_SAMPLE_RATE,
            channels: 1,
        })?;
        let input_block = shrink_buffer(ends.input)?;
        let output_block = shrink_buffer(ends.output)?;
        let max_block = input_block.max(output_block) as usize;
        let half_input_ms = f64::from(input_block) * 500.0 / ends.input.rate;
        let (writer, reader) = clock_bridge(BridgeConfig {
            input_rate: ends.input.rate as f32,
            output_rate: ends.output.rate as f32,
            channels: 1,
            target_ms: bridge_target_ms(input_block, ends.input.rate),
            input_block: input_block as usize,
            max_block,
        })
        .map_err(|error| PlatformError::Unsupported(error.to_string()))?;
        let monitor = reader.monitor();
        // The last sample of an input block waits half a block on average, and
        // a played block starts one block after its callback.
        let processing_ms = processor.latency_frames() as f64 * 1_000.0 / ends.output.rate;
        let fixed_delay_ms = half_input_ms
            + hardware_delay_ms(ends.input, Direction::Input)
            + processing_ms
            + f64::from(output_block) * 2_000.0 / ends.output.rate
            + hardware_delay_ms(ends.output, Direction::Output);

        health.begin();
        let listeners = watch_ends(ends, events)?;
        let input = MicInput::new(route.input_channel, writer, max_block, Arc::clone(health));
        let output = MicOutput::new(reader, processor, max_block, Arc::clone(health));
        let input = IoProc::start(ends.input.object, Direction::Input, input)?;
        let output = IoProc::start(ends.output.object, Direction::Output, output)?;
        Ok(Self {
            ends,
            monitor,
            fixed_delay_ms: fixed_delay_ms as f32,
            pulses: [Pulse::new(Instant::now()), Pulse::new(Instant::now())],
            _listeners: listeners,
            _input: input,
            _output: output,
        })
    }

    /// Whether either device stopped calling us.
    pub fn stalled(&mut self, health: &Health) -> bool {
        let now = Instant::now();
        let [input, output] = &mut self.pulses;
        let input = input.stopped(now, health.input_calls.load(Ordering::Relaxed));
        let output = output.stopped(now, health.output_calls.load(Ordering::Relaxed));
        input || output
    }
}

/// Moves the virtual mic to the rate processors need. The real mic keeps the
/// rate the user chose; the bridge converts it.
fn use_mic_rate(output: End) -> Result<(), PlatformError> {
    let wanted = f64::from(MIC_SAMPLE_RATE);
    if output.rate == wanted {
        return Ok(());
    }
    let address = hal::global(kAudioDevicePropertyNominalSampleRate);
    hal::set(
        output.object,
        address,
        wanted,
        "setting the virtual mic to 48 kHz",
    )?;
    // The change happens in the background.
    let deadline = Instant::now() + RATE_CHANGE_TIMEOUT;
    while hal::get::<f64>(output.object, address)? != wanted {
        if Instant::now() > deadline {
            return Err(PlatformError::Unsupported(
                "the virtual mic does not run at 48 kHz".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Asks for a small buffer and returns the size the device settled on. The
/// setting belongs to this program; other apps keep their own.
pub fn shrink_buffer(end: End) -> Result<u32, PlatformError> {
    let size = hal::global(kAudioDevicePropertyBufferFrameSize);
    let range = hal::get(
        end.object,
        hal::global(kAudioDevicePropertyBufferFrameSizeRange),
    );
    if let Ok(range) = range {
        // The device may still refuse. What it uses is read back below.
        let _ = hal::set(
            end.object,
            size,
            buffer_frames(end.rate, range),
            "setting the buffer size",
        );
    }
    Ok(hal::get::<u32>(end.object, size)?.max(1))
}

/// Audio to keep in a bridge fed with blocks of this size. The clocks drift, so
/// a read can move from just after a write to just before it, a whole block.
pub fn bridge_target_ms(input_block: u32, rate: f64) -> f32 {
    (f64::from(input_block) * 1_000.0 / rate + JITTER_MS) as f32
}

/// The same time at every rate, within what the device allows.
fn buffer_frames(rate: f64, range: AudioValueRange) -> u32 {
    let wanted = (BUFFER_FRAMES * rate / f64::from(MIC_SAMPLE_RATE)).ceil();
    wanted.min(range.mMaximum).max(range.mMinimum).max(1.0) as u32
}

/// Delay the device reports for itself, without its buffer.
pub fn hardware_delay_ms(end: End, direction: Direction) -> f64 {
    let scope = devices::scope(direction);
    let frames = |object, selector| {
        // Many devices leave these out, which means zero.
        hal::get::<u32>(object, hal::scoped(selector, scope)).unwrap_or(0)
    };
    let streams = hal::get_ids(end.object, hal::scoped(kAudioDevicePropertyStreams, scope));
    let stream = streams.ok().and_then(|s| s.first().copied());
    let total = frames(end.object, kAudioDevicePropertyLatency)
        + frames(end.object, kAudioDevicePropertySafetyOffset)
        + stream.map_or(0, |s| {
            hal::get::<u32>(s, hal::global(kAudioStreamPropertyLatency)).unwrap_or(0)
        });
    f64::from(total) * 1_000.0 / end.rate
}

/// Reports anything that could make the session wrong.
fn watch_ends(ends: Ends, events: &Sender<Event>) -> Result<Vec<Listener>, PlatformError> {
    let mut listeners = watch_end(ends.input.object, Direction::Input, events)?;
    listeners.extend(watch_end(ends.output.object, Direction::Output, events)?);
    Ok(listeners)
}

/// Reports when one side of a device changes or disappears.
pub fn watch_end(
    object: AudioObjectID,
    direction: Direction,
    events: &Sender<Event>,
) -> Result<Vec<Listener>, PlatformError> {
    let scope = devices::scope(direction);
    [
        hal::global(kAudioDevicePropertyDeviceIsAlive),
        hal::global(kAudioDevicePropertyNominalSampleRate),
        hal::scoped(kAudioDevicePropertyStreamConfiguration, scope),
    ]
    .into_iter()
    .map(|address| {
        let events = events.clone();
        Listener::new(object, address, move || {
            // A closed channel means the stream is already stopping.
            let _ = events.send(Event::DeviceChanged);
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_the_device_lacks_is_not_found() {
        let devices = devices::list().unwrap();
        for device in &devices {
            let other = match device.direction {
                Direction::Input => Direction::Output,
                Direction::Output => Direction::Input,
            };
            if !devices
                .iter()
                .any(|d| d.id == device.id && d.direction == other)
            {
                let missing = PlatformError::DeviceNotFound(device.id.clone());
                assert_eq!(End::read(&device.id, other), Err(missing));
            }
        }
    }

    #[test]
    fn the_bridge_holds_a_full_input_block_and_the_jitter() {
        for (block, rate) in [(64, 48_000.0), (512, 48_000.0), (59, 44_100.0)] {
            let block_ms = f64::from(block) * 1_000.0 / rate;
            let target = f64::from(bridge_target_ms(block, rate));
            assert!((target - block_ms - JITTER_MS).abs() < 1.0e-5, "{target}");
        }
    }

    #[test]
    fn buffers_last_equally_long_and_respect_the_device() {
        let range = |min, max| AudioValueRange {
            mMinimum: min,
            mMaximum: max,
        };
        assert_eq!(buffer_frames(48_000.0, range(15.0, 4_096.0)), 64);
        assert_eq!(buffer_frames(96_000.0, range(15.0, 4_096.0)), 128);
        assert_eq!(buffer_frames(48_000.0, range(256.0, 4_096.0)), 256);
        assert_eq!(buffer_frames(192_000.0, range(15.0, 128.0)), 128);
    }
}
