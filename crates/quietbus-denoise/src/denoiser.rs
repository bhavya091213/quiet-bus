//! The audio thread's side.

use std::fmt;

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use quietbus_dsp::sanitise;

use crate::bank::{sum, Bands, Bank};
use crate::control::{Command, Learned, Link, RoomControl};
use crate::gate::Gates;
use crate::learn::Learner;
use crate::BANDS;

const MIN_SAMPLE_RATE: f32 = 44_100.0;
const MAX_SAMPLE_RATE: f32 = 192_000.0;
/// Gains get new targets this often, and glide in between.
const TICKS_PER_SECOND: f32 = 1_500.0;
/// The most a band can be turned down, at amount 1.0.
const MAX_REDUCTION_DB: f32 = 30.0;

/// The sample rate is outside 44.1 to 192 kHz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnsupportedRate(pub f32);

impl fmt::Display for UnsupportedRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the room profile does not work at {} Hz", self.0)
    }
}

impl std::error::Error for UnsupportedRate {}

/// Turns down the noise it has learned. Until then, sound passes untouched.
#[derive(Debug)]
pub struct RoomDenoiser {
    sample_rate: f32,
    bank: Bank,
    gates: Gates,
    learner: Learner,
    link: Link,
    /// A result the user's side had no room for yet.
    unsent: Option<Learned>,
    /// Share of each band to take away, and its change per frame.
    cut: Bands,
    cut_target: Bands,
    cut_step: Bands,
    /// Squares added up since the last tick.
    energy: Bands,
    tick_frames: usize,
    frames_left: usize,
}

impl RoomDenoiser {
    /// Builds the denoiser and the handle that controls it.
    ///
    /// # Errors
    /// Returns an error when the sample rate is outside 44.1 to 192 kHz.
    pub fn new(sample_rate: f32) -> Result<(RoomControl, Self), UnsupportedRate> {
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(UnsupportedRate(sample_rate));
        }
        let (control, link) = RoomControl::new(sample_rate);
        let tick_frames = (sample_rate / TICKS_PER_SECOND).round() as usize;
        let ticks_per_second = sample_rate / tick_frames as f32;
        let range_db = link.shared.amount() * MAX_REDUCTION_DB;
        let denoiser = Self {
            sample_rate,
            bank: Bank::new(sample_rate),
            gates: Gates::new(ticks_per_second, range_db),
            learner: Learner::new(),
            link,
            unsent: None,
            cut: [0.0; BANDS],
            cut_target: [0.0; BANDS],
            cut_step: [0.0; BANDS],
            energy: [0.0; BANDS],
            tick_frames,
            frames_left: tick_frames,
        };
        Ok((control, denoiser))
    }

    /// Same as [`RoomControl::set_amount`], for a caller that already reads the
    /// amount on the audio thread.
    pub fn set_amount(&self, amount: f32) {
        self.link.shared.set_amount(amount);
    }

    fn range_db(&self) -> f32 {
        self.link.shared.amount() * MAX_REDUCTION_DB
    }

    fn obey_commands(&mut self) {
        while let Ok(command) = self.link.commands.pop() {
            match command {
                Command::Learn { seconds } => self
                    .learner
                    .start(seconds, self.sample_rate / self.tick_frames as f32),
                Command::CancelLearning => self.learner.cancel(),
                Command::Use(profile) => {
                    // Or the result would replace what the user just chose.
                    self.learner.cancel();
                    self.gates.set_profile(profile.as_ref());
                }
            }
        }
    }

    /// `input` and `output` are equally long and end no later than the tick.
    fn filter(&mut self, input: &[f32], output: &mut [f32]) {
        let mut bands = [0.0; BANDS];
        for (x, y) in input.iter().zip(output) {
            let x = sanitise(*x);
            self.bank.split(x, &mut bands);
            let mut removed = [0.0; BANDS];
            for k in 0..BANDS {
                self.cut[k] += self.cut_step[k];
                removed[k] = self.cut[k] * bands[k];
                self.energy[k] += bands[k] * bands[k];
            }
            *y = x - sum(&removed);
        }
    }

    fn tick(&mut self) {
        self.frames_left = self.tick_frames;
        self.bank.flush();
        let frames = self.tick_frames as f32;
        let mean_power = self.energy.map(|e| e / frames);
        self.energy = [0.0; BANDS];

        // Land exactly, so rounding cannot build up.
        self.cut = self.cut_target;
        self.cut_target = self.gates.tick(&mean_power, self.range_db());
        self.cut_step = std::array::from_fn(|k| (self.cut_target[k] - self.cut[k]) / frames);

        if let Some(learned) = self.learner.tick(self.gates.levels_db(), self.sample_rate) {
            if let Ok(profile) = &learned {
                self.gates.set_profile(Some(profile));
            }
            self.unsent = Some(learned);
        }
    }

    fn report(&mut self) {
        self.link.shared.set_progress(self.learner.progress());
        if let Some(learned) = self.unsent.take() {
            // The next block tries again if the queue is full.
            self.unsent = self.link.learned.push(learned).err().map(|full| {
                let rtrb::PushError::Full(learned) = full;
                learned
            });
        }
    }
}

impl Denoiser for RoomDenoiser {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        if input.len() != output.len() {
            return Err(DenoiseFailed);
        }
        self.obey_commands();
        let (mut input, mut output) = (input, output);
        while !input.is_empty() {
            let frames = input.len().min(self.frames_left);
            let (now, later) = input.split_at(frames);
            let (now_out, later_out) = output.split_at_mut(frames);
            self.filter(now, now_out);
            self.frames_left -= frames;
            if self.frames_left == 0 {
                self.tick();
            }
            (input, output) = (later, later_out);
        }
        self.report();
        Ok(())
    }

    fn latency_frames(&self) -> usize {
        0
    }

    fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Keeps the profile. A recording of the room in progress starts over.
    fn reset(&mut self) {
        self.bank.reset();
        self.gates.reset(self.range_db());
        self.learner.restart();
        self.cut = [0.0; BANDS];
        self.cut_target = [0.0; BANDS];
        self.cut_step = [0.0; BANDS];
        self.energy = [0.0; BANDS];
        self.frames_left = self.tick_frames;
    }
}
