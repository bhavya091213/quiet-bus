//! Runs the clock bridge between two simulated devices.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::PI;
use std::ops::Range;
use std::thread;

use quietbus_core::bridge::{clock_bridge, BridgeConfig};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller keeps the promises `System.alloc` needs.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const TONE_HZ: f64 = 997.0;
const LEVEL: f64 = 0.5;
const TARGET_MS: f32 = 3.0;
const WRITE_BLOCK: usize = 128;
const READ_BLOCK: usize = 144;
/// Lateness of callbacks in the tests of the target rule.
const LATE_MS: f64 = 0.5;

struct Sim {
    config: BridgeConfig,
    /// How fast the writer's clock runs compared with the reader's.
    ppm: f64,
    seconds: f64,
    write_block: usize,
    read_block: usize,
    /// How long after the read clock starts the write clock does, in seconds.
    write_offset: f64,
    /// Every callback runs up to this much late, in milliseconds.
    late_ms: f64,
    writer_stall: Range<f64>,
    reader_stall: Range<f64>,
}

struct Heard {
    dropouts: u64,
    /// Sharpest bend in the waveform after the first second.
    bend: f64,
    peak: f64,
    /// Lowest and highest delay in ms once a minute has passed.
    delay: (f32, f32),
}

fn sim(input_rate: f32, channels: usize, ppm: f64, seconds: f64) -> Sim {
    Sim {
        config: BridgeConfig {
            input_rate,
            output_rate: 48_000.0,
            channels,
            target_ms: TARGET_MS,
            input_block: WRITE_BLOCK,
            max_block: 256,
        },
        ppm,
        seconds,
        write_block: WRITE_BLOCK,
        read_block: READ_BLOCK,
        write_offset: 0.0,
        late_ms: 0.0,
        writer_stall: 0.0..0.0,
        reader_stall: 0.0..0.0,
    }
}

/// Repeatable numbers from 0.0 to 1.0, so that every run is the same.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }
}

impl Sim {
    fn run(&self) -> Heard {
        let channels = self.config.channels;
        let (mut writer, mut reader) = clock_bridge(self.config).unwrap();
        let monitor = reader.monitor();
        let write_rate = f64::from(self.config.input_rate) * (1.0 + self.ppm * 1.0e-6);
        let mut input = vec![0.0_f32; self.write_block * channels];
        let mut output = vec![0.0_f32; self.read_block * channels];
        let (mut written, mut read) = (0, 0);
        let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
        let mut late = || noise.next() * self.late_ms * 0.001;
        let (mut write_late, mut read_late) = (late(), late());
        let (mut bend, mut peak, mut last) = (0.0_f64, 0.0_f64, [0.0_f64; 2]);
        let mut delay = (f32::MAX, 0.0_f32);
        let allocations = ALLOCATIONS.with(Cell::get);
        loop {
            let write_at =
                self.write_offset + (written + self.write_block) as f64 / write_rate + write_late;
            let read_at = read as f64 / 48_000.0 + read_late;
            if read_at >= self.seconds {
                break;
            }
            if write_at <= read_at {
                for (n, frame) in input.chunks_exact_mut(channels).enumerate() {
                    let phase = 2.0 * PI * TONE_HZ * (written + n) as f64 / write_rate;
                    frame.fill((LEVEL * phase.sin()) as f32);
                    frame.iter_mut().skip(1).for_each(|s| *s *= -0.5);
                }
                if !self.writer_stall.contains(&write_at) {
                    writer.write(&input);
                }
                written += self.write_block;
                write_late = late();
                continue;
            }
            read += self.read_block;
            read_late = late();
            if self.reader_stall.contains(&read_at) {
                continue;
            }
            reader.read(&mut output);
            for frame in output.chunks_exact(channels) {
                let value = f64::from(frame[0]);
                assert!(frame
                    .iter()
                    .skip(1)
                    .all(|r| (f64::from(*r) + 0.5 * value).abs() < 1.0e-5));
                if read_at > 1.0 {
                    bend = bend.max((value - 2.0 * last[0] + last[1]).abs());
                    peak = peak.max(value.abs());
                }
                last = [value, last[0]];
            }
            if read_at > 60.0 {
                delay = (
                    delay.0.min(monitor.delay_ms()),
                    delay.1.max(monitor.delay_ms()),
                );
            }
        }
        assert_eq!(
            ALLOCATIONS.with(Cell::get),
            allocations,
            "allocated while running"
        );
        Heard {
            dropouts: monitor.dropouts(),
            bend,
            peak,
            delay,
        }
    }
}

fn assert_ten_clean_minutes(input_rate: f32, channels: usize, ppm: f64) {
    let heard = sim(input_rate, channels, ppm, 600.0).run();
    println!(
        "delay {:?} ms, peak {}, bend {}",
        heard.delay, heard.peak, heard.bend
    );
    assert_eq!(heard.dropouts, 0);
    // A perfect tone bends this much. Any click or gap is far sharper.
    let clean = LEVEL * (2.0 * PI * TONE_HZ / 48_000.0).powi(2);
    assert!(heard.bend < clean * 1.05, "bend {} of {clean}", heard.bend);
    assert!((heard.peak - LEVEL).abs() < 0.005, "peak {}", heard.peak);
    let (low, high) = heard.delay;
    assert!(
        low > TARGET_MS - 1.5 && high < TARGET_MS + 2.0,
        "{low}-{high} ms"
    );
}

#[test]
fn ten_minutes_with_a_fast_writer() {
    assert_ten_clean_minutes(48_000.0, 1, 200.0);
}

#[test]
fn ten_minutes_with_a_slow_writer_in_stereo() {
    assert_ten_clean_minutes(48_000.0, 2, -200.0);
}

#[test]
fn ten_minutes_from_44100_to_48000() {
    assert_ten_clean_minutes(44_100.0, 1, 200.0);
    assert_ten_clean_minutes(44_100.0, 1, -200.0);
}

/// Runs one block plus lateness, without the slack that the documentation adds.
fn assert_smallest_target_is_clean(ppm: f64) {
    const LATENESS_MS: f64 = 0.3;
    for (write_block, read_block) in [(128, 128), (256, 256), (480, 480), (480, 128), (512, 128)] {
        // Long enough for the drift to carry a read across a write.
        let mut sim = sim(48_000.0, 1, ppm, 120.0);
        sim.write_block = write_block;
        sim.read_block = read_block;
        sim.late_ms = LATENESS_MS;
        sim.config.input_block = write_block;
        sim.config.max_block = write_block.max(read_block);
        sim.config.target_ms = (write_block as f64 / 48.0 + LATENESS_MS) as f32;
        let heard = sim.run();
        assert_eq!(heard.dropouts, 0, "{write_block}/{read_block} at {ppm} ppm");
    }
}

#[test]
fn one_block_plus_lateness_is_enough_with_a_fast_writer() {
    assert_smallest_target_is_clean(200.0);
}

#[test]
fn one_block_plus_lateness_is_enough_with_a_slow_writer() {
    assert_smallest_target_is_clean(-200.0);
}

#[test]
fn a_target_below_one_block_is_raised_to_it() {
    for (input_rate, ppm) in [(48_000.0, 200.0), (48_000.0, -200.0), (44_100.0, 200.0)] {
        for block in [64, 128, 480] {
            let mut sim = sim(input_rate, 1, ppm, 120.0);
            sim.write_block = block;
            sim.read_block = block;
            sim.config.input_block = block;
            sim.config.max_block = block;
            let block_ms = block as f32 * 1_000.0 / input_rate;
            sim.config.target_ms = 0.5 * block_ms;
            let raised = sim.run();
            assert_eq!(raised.dropouts, 0, "{block} at {input_rate} Hz, {ppm} ppm");

            sim.config.target_ms = block_ms;
            let (asked, raised) = (sim.run().delay, raised.delay);
            // Milliseconds round up to whole frames, so allow two of them.
            assert!((asked.0 - raised.0).abs() < 0.05, "{asked:?} {raised:?}");
            assert!((asked.1 - raised.1).abs() < 0.05, "{asked:?} {raised:?}");
        }
    }
}

#[test]
fn a_target_above_one_block_is_kept() {
    let mut sim = sim(48_000.0, 1, 100.0, 90.0);
    sim.config.target_ms = 10.0;
    let (low, high) = sim.run().delay;
    assert!(low > 8.5 && high < 12.0, "{low}-{high} ms");
}

#[test]
fn a_stall_costs_one_dropout_and_no_lasting_delay() {
    let base = || sim(48_000.0, 1, 100.0, 90.0);
    let stalls = [
        Sim {
            writer_stall: 30.0..30.5,
            ..base()
        },
        Sim {
            reader_stall: 30.0..30.5,
            ..base()
        },
    ];
    for sim in stalls {
        let heard = sim.run();
        assert_eq!(heard.dropouts, 1, "{:?}", sim.writer_stall);
        assert!(heard.delay.1 < TARGET_MS + 2.0, "{} ms", heard.delay.1);
        assert!(heard.bend < 0.15, "bend {}", heard.bend);
    }
}

/// Most dropouts in one run at -50, 0 and +50 ppm, from five starting points.
/// Together the runs pass through every timing between the two callbacks.
/// `input_block` is what the bridge is told, which sets its lowest target.
fn worst_dropouts(
    (write_block, input_block): (usize, usize),
    read_block: usize,
    target_ms: f64,
) -> u64 {
    let from_every_start = |ppm: f64| {
        let dropouts = (0..5).map(|start| {
            let base = sim(48_000.0, 1, ppm, 40.0);
            let sim = Sim {
                config: BridgeConfig {
                    target_ms: target_ms as f32,
                    input_block,
                    max_block: write_block.max(read_block),
                    ..base.config
                },
                write_block,
                read_block,
                write_offset: (write_block * start) as f64 / 5.0 / 48_000.0,
                late_ms: LATE_MS,
                ..base
            };
            sim.run().dropouts
        });
        dropouts.max().unwrap()
    };
    thread::scope(|scope| {
        let runs = [-50.0, 0.0, 50.0].map(|ppm| scope.spawn(move || from_every_start(ppm)));
        runs.map(|run| run.join().unwrap()).into_iter().max()
    })
    .unwrap()
}

/// The rule in the docs of `BridgeConfig::target_ms`.
#[test]
fn a_whole_write_block_waiting_is_enough() {
    for write_block in [128, 480] {
        let target_ms = write_block as f64 / 48.0 + LATE_MS + 0.25;
        for read_block in [128, 160, 480] {
            let dropouts = worst_dropouts((write_block, write_block), read_block, target_ms);
            assert_eq!(dropouts, 0, "writes {write_block}, reads {read_block}");
        }
    }
}

/// Why the rule asks for a whole block. The bridge starts right after a write,
/// and equal blocks drift past each other, so either can use up a whole one. The
/// bridge is told a block of one frame here, or it would raise the target itself.
#[test]
fn half_a_write_block_waiting_runs_dry() {
    for write_block in [128, 480] {
        let target_ms = write_block as f64 / 96.0 + LATE_MS;
        for read_block in [128, 160, 480] {
            let dropouts = worst_dropouts((write_block, 1), read_block, target_ms);
            assert!(dropouts > 0, "writes {write_block}, reads {read_block}");
        }
    }
}

#[test]
fn refuses_settings_it_cannot_honour() {
    let good = sim(48_000.0, 1, 0.0, 0.0).config;
    for bad in [
        BridgeConfig {
            input_rate: f32::NAN,
            ..good
        },
        BridgeConfig {
            channels: 3,
            ..good
        },
        BridgeConfig {
            target_ms: -1.0,
            ..good
        },
        BridgeConfig {
            max_block: 0,
            ..good
        },
        BridgeConfig {
            input_block: 0,
            ..good
        },
        BridgeConfig {
            input_block: 16_385,
            ..good
        },
    ] {
        assert!(clock_bridge(bad).is_err());
    }
}

#[test]
fn a_bad_sample_does_not_stay_in_the_bridge() {
    let (mut writer, mut reader) = clock_bridge(sim(48_000.0, 1, 0.0, 0.0).config).unwrap();
    let mut output = [0.0_f32; 128];
    for round in 0..200 {
        // The bad block is the last one before the audio runs out.
        if round != 21 {
            writer.write(&[if round == 20 { f32::NAN } else { 0.1 }; 128]);
        }
        reader.read(&mut output);
    }
    for _ in 0..20 {
        reader.read(&mut output);
    }
    assert!(output.iter().all(|s| s.is_finite()));
}
