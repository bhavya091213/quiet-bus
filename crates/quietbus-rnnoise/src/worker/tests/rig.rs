//! Scripted models, and both ends of a worker without its thread.

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::super::*;
use crate::backend::BackendError;

pub(super) const DELAY: usize = 480;
/// Stands for audio that must never be heard, such as half a result.
const POISON: f32 = 1.0e9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    Clean,
    Fail,
    Nan,
    Panic,
    /// Cleans this hop, but panics when it is next skipped or reset.
    PanicNext,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Call {
    Process,
    Skip,
    Reset,
}

/// Delays the audio and multiplies it by `sign`, which tells who made it.
pub(super) struct Fake {
    sign: f32,
    delay: usize,
    line: VecDeque<f32>,
    /// What each hop does. Clean once it has run out.
    script: VecDeque<Act>,
    panic_next: bool,
    calls: Sender<Call>,
}

impl Fake {
    pub(super) fn boxed(
        sign: f32,
        delay: usize,
        script: &[Act],
    ) -> (Box<dyn HopModel>, Receiver<Call>) {
        let (calls, log) = channel();
        let fake = Self {
            sign,
            delay,
            line: vec![0.0; delay].into(),
            script: script.iter().copied().collect(),
            panic_next: false,
            calls,
        };
        (Box::new(fake), log)
    }

    fn note(&self, call: Call) {
        // Some tests do not keep the log.
        let _ = self.calls.send(call);
        assert!(!self.panic_next, "a panic on purpose");
    }
}

impl HopModel for Fake {
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError> {
        self.note(Call::Process);
        let act = self.script.pop_front().unwrap_or(Act::Clean);
        for (x, y) in input.iter().zip(output.iter_mut()) {
            let kept = if matches!(act, Act::Clean | Act::PanicNext) {
                x * self.sign
            } else {
                POISON
            };
            self.line.push_back(kept);
            *y = self.line.pop_front().unwrap();
        }
        match act {
            Act::Clean => Ok(()),
            Act::PanicNext => {
                self.panic_next = true;
                Ok(())
            }
            Act::Panic => panic!("a panic on purpose"),
            Act::Fail => Err(BackendError { code: -7 }),
            Act::Nan => {
                output[HOP / 2] = f32::NAN;
                Ok(())
            }
        }
    }

    fn skip_hop(&mut self, _: &[f32; HOP]) {
        self.note(Call::Skip);
        self.line.extend([POISON; HOP]);
        self.line.drain(..HOP);
    }

    fn delay_frames(&self) -> usize {
        self.delay
    }

    fn reset(&mut self) {
        self.note(Call::Reset);
        self.line = vec![0.0; self.delay].into();
    }
}

/// Feeds a ramp, so every frame of output tells which input it came from.
pub(super) struct Rig {
    pub(super) audio: AudioEnd,
    pub(super) engine: Engine,
    pub(super) shared: Arc<Shared>,
    pub(super) status: DenoiserStatus,
    pub(super) accelerator: Receiver<Call>,
    pub(super) cpu: Receiver<Call>,
    pub(super) sent: usize,
    /// Frames that carried the voice, not the silence before it.
    pub(super) clean_frames: usize,
    /// Frame at which the last reset happened.
    origin: usize,
}

impl Rig {
    pub(super) fn new(script: &[Act]) -> Self {
        Self::with(DELAY, script, &[])
    }

    pub(super) fn with(delay: usize, accelerator: &[Act], cpu: &[Act]) -> Self {
        let (accelerator, accelerator_log) = Fake::boxed(1.0, delay, accelerator);
        let (cpu, cpu_log) = Fake::boxed(-1.0, delay, cpu);
        let (audio, engine, shared) = connect(accelerator, cpu).unwrap();
        Self {
            audio,
            engine,
            status: DenoiserStatus::worker(Arc::clone(&shared)),
            shared,
            accelerator: accelerator_log,
            cpu: cpu_log,
            sent: 0,
            clean_frames: 0,
            origin: 0,
        }
    }

    /// One block on the audio thread. Returns false if it failed. In a good
    /// block every frame must be exactly the right one. In a failed block it may
    /// also be silent, but never wrong.
    pub(super) fn play(&mut self, frames: usize) -> bool {
        let input: Vec<f32> = (0..frames).map(|n| (self.sent + n + 1) as f32).collect();
        let mut output = vec![POISON; frames];
        let ok = self.audio.process(&input, &mut output).is_ok();
        for (n, heard) in output.iter().enumerate() {
            let expected = (self.sent + n)
                .checked_sub(self.audio.latency_frames())
                .filter(|source| *source >= self.origin)
                .map_or(0.0, |source| (source + 1) as f32);
            let right = heard.abs() == expected || (!ok && *heard == 0.0);
            assert!(right, "frame {}: {heard}, not {expected}", self.sent + n);
            self.clean_frames += usize::from(ok && expected != 0.0);
        }
        self.sent += frames;
        ok
    }

    /// Lets the worker handle at most this many hops.
    pub(super) fn step(&mut self, hops: usize) {
        for _ in 0..hops {
            self.engine.step();
        }
    }

    /// Lets the worker catch up.
    pub(super) fn work(&mut self) {
        while self.engine.step() {}
    }

    /// Plays hop-sized blocks with a worker that keeps up. Returns how many
    /// failed.
    pub(super) fn run(&mut self, hops: usize) -> usize {
        let mut failed = 0;
        for _ in 0..hops {
            failed += usize::from(!self.play(HOP));
            self.work();
        }
        failed
    }

    /// The same while the worker is stuck.
    pub(super) fn stall(&mut self, hops: usize) -> usize {
        (0..hops).filter(|_| !self.play(HOP)).count()
    }

    pub(super) fn reset(&mut self) {
        self.audio.reset();
        self.origin = self.sent;
    }
}
