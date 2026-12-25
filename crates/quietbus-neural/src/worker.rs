//! Runs a model on its own thread, behind lock-free queues.
//!
//! Hops carry a sequence number, so a late or lost one leaves a hole in time and
//! never shifts the audio after it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quietbus_core::denoise::{ComputeTarget, DenoiseFailed};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::frame::{FrameModel, ModelLoader, HOP};
use crate::{NeuralError, NeuralOptions};

/// Hops each queue holds beyond the delay itself, to ride out a stall.
const SPARE_HOPS: usize = 8;
/// The audio thread may not wake the worker, since that is a system call. The
/// worker sleeps through most of a hop and then checks this often.
const POLL: Duration = Duration::from_micros(500);
const FIRST_SLEEP: Duration = Duration::from_millis(6);

#[derive(Clone, Copy)]
struct Hop {
    seq: u64,
    /// Goes up with every reset.
    epoch: u32,
    ok: bool,
    audio: [f32; HOP],
}

impl Hop {
    const EMPTY: Self = Self {
        seq: u64::MAX,
        epoch: 0,
        ok: false,
        audio: [0.0; HOP],
    };
}

/// The audio thread's side, at 48 kHz.
pub(crate) struct Remote {
    to_worker: Producer<Hop>,
    from_worker: Consumer<Hop>,
    filling: Hop,
    playing: Hop,
    position: u64,
    silent_until: u64,
    /// Time from a full hop to the moment its result is needed.
    slack: usize,
    latency: usize,
    stop: Arc<AtomicBool>,
}

impl Remote {
    pub(crate) fn start(
        load: ModelLoader,
        slack: usize,
        options: NeuralOptions,
    ) -> Result<(Self, ComputeTarget), NeuralError> {
        let capacity = slack / HOP + SPARE_HOPS;
        let (to_worker, input) = RingBuffer::new(capacity);
        let (output, from_worker) = RingBuffer::new(capacity);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (report, loaded) = std::sync::mpsc::channel();
        let on_start = options.on_worker_start;
        std::thread::Builder::new()
            .name("quietbus-neural".into())
            .spawn(move || {
                if let Some(hook) = on_start {
                    hook();
                }
                let model = match load() {
                    Ok(model) => model,
                    Err(error) => return drop(report.send(Err(error))),
                };
                let facts = (model.delay_hops(), model.compute());
                if report.send(Ok(facts)).is_ok() {
                    let worker = Worker {
                        model,
                        input,
                        output,
                        stop: worker_stop,
                    };
                    worker.run();
                }
            })
            .map_err(NeuralError::Thread)?;
        let (delay_hops, compute) = loaded
            .recv()
            .unwrap_or_else(|_| Err("the model's thread ended early".into()))
            .map_err(NeuralError::Load)?;
        let latency = Self::latency_for(delay_hops, slack);
        let remote = Self {
            to_worker,
            from_worker,
            filling: Hop::EMPTY,
            playing: Hop::EMPTY,
            position: 0,
            silent_until: latency as u64,
            slack,
            latency,
            stop,
        };
        Ok((remote, compute))
    }

    /// One hop to collect, the model's own delay and the worker's time.
    pub(crate) fn latency_for(delay_hops: usize, slack: usize) -> usize {
        (delay_hops + 1) * HOP + slack
    }

    pub(crate) fn latency(&self) -> usize {
        self.latency
    }

    /// Real-time safe. Both slices have the same length.
    pub(crate) fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), DenoiseFailed> {
        let mut result = Ok(());
        for (x, y) in input.iter().zip(output) {
            *y = match self.next_output() {
                Some(sample) => sample,
                None => {
                    result = Err(DenoiseFailed);
                    0.0
                }
            };
            let index = (self.position % HOP as u64) as usize;
            self.filling.audio[index] = *x;
            if index == HOP - 1 {
                self.filling.seq = self.position / HOP as u64;
                // A full queue leaves a gap in the sequence for the worker to see.
                let _ = self.to_worker.push(self.filling);
            }
            self.position += 1;
        }
        result
    }

    fn next_output(&mut self) -> Option<f32> {
        // Collect results even while silent, or the queue would fill up.
        let place = self.position.checked_sub((HOP + self.slack) as u64);
        let played = place.and_then(|place| self.play(place));
        if self.position < self.silent_until {
            return Some(0.0);
        }
        played
    }

    fn play(&mut self, place: u64) -> Option<f32> {
        let (seq, index) = (place / HOP as u64, (place % HOP as u64) as usize);
        while self.playing.seq != seq {
            // A later hop stays queued until its time comes.
            if self.from_worker.peek().ok()?.seq > seq {
                return None;
            }
            self.playing = self.from_worker.pop().ok()?;
        }
        let usable = self.playing.ok && self.playing.epoch == self.filling.epoch;
        usable.then(|| self.playing.audio[index])
    }

    pub(crate) fn reset(&mut self) {
        self.filling.audio.fill(0.0);
        self.filling.epoch = self.filling.epoch.wrapping_add(1);
        self.silent_until = self.position + self.latency as u64;
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // The worker ends by itself; joining it here could block.
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Worker {
    model: Box<dyn FrameModel>,
    input: Consumer<Hop>,
    output: Producer<Hop>,
    stop: Arc<AtomicBool>,
}

impl Worker {
    fn run(mut self) {
        let (mut next_seq, mut epoch, mut warming_up) = (0, 0, 0);
        let mut picked_up = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let Ok(hop) = self.input.pop() else {
                let rest = FIRST_SLEEP.saturating_sub(picked_up.elapsed());
                std::thread::sleep(rest.max(POLL));
                continue;
            };
            picked_up = Instant::now();
            if hop.epoch != epoch || hop.seq != next_seq {
                // After a gap the model would answer with audio from before it.
                let ready = self.model.reset().is_ok();
                warming_up = if ready { self.model.delay_hops() } else { 1 };
            }
            (next_seq, epoch) = (hop.seq + 1, hop.epoch);
            let mut clean = Hop { ok: false, ..hop };
            match self.model.process(&hop.audio, &mut clean.audio) {
                Ok(()) => {
                    clean.ok = warming_up == 0;
                    warming_up = warming_up.saturating_sub(1);
                }
                // Makes the next hop look like a gap, which resets the model.
                Err(_) => next_seq = u64::MAX,
            }
            // If this is full, nobody is playing the results.
            let _ = self.output.push(clean);
        }
    }
}
