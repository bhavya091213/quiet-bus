//! The worker thread's end: runs the models, and decides which one.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::{Answer, Hop, Tag};
use crate::backend::BackendError;
use crate::hop::{HopModel, HOP};
use crate::status::Shared;

enum Trouble {
    Failed(BackendError),
    BadOutput,
    TooSlow,
    Panicked,
}

pub(super) struct Engine {
    hops: Consumer<Hop>,
    answers: Producer<Answer>,
    shared: Arc<Shared>,
    /// Kept after the CPU has taken over. Freeing a device that hangs could
    /// block, and the voice comes first.
    accelerator: Box<dyn HopModel>,
    cpu: Box<dyn HopModel>,
    on_cpu: bool,
    /// The CPU model panicked too, so no model is left.
    stopped: bool,
    last: Option<Tag>,
    /// Hops until the model's delay has filled up with audio it has cleaned.
    unsettled: usize,
    settle_hops: usize,
    output: [f32; HOP],
}

impl Engine {
    pub(super) fn new(
        hops: Consumer<Hop>,
        answers: Producer<Answer>,
        shared: Arc<Shared>,
        accelerator: Box<dyn HopModel>,
        cpu: Box<dyn HopModel>,
    ) -> Self {
        Self {
            hops,
            answers,
            shared,
            settle_hops: cpu.delay_frames().div_ceil(HOP),
            accelerator,
            cpu,
            on_cpu: false,
            stopped: false,
            last: None,
            unsettled: 0,
            output: [0.0; HOP],
        }
    }

    pub(super) fn has_stopped(&self) -> bool {
        self.stopped
    }

    /// Handles one waiting hop. Returns false when there is none or no model is
    /// left.
    pub(super) fn step(&mut self) -> bool {
        if !self.on_cpu && self.shared.is_too_slow() {
            self.recover(Trouble::TooSlow);
        }
        if self.stopped {
            return false;
        }
        let Ok(hop) = self.hops.pop() else {
            return false;
        };
        self.follow(hop.tag);
        if self.shared.is_closed(hop.tag.sequence) {
            self.unsettled = self.settle_hops;
            if let Err(trouble) = self.call(|model, _| model.skip_hop(&hop.audio)) {
                self.recover(trouble);
            }
            return true;
        }
        let usable = self.clean(&hop.audio);
        // A full queue means the audio thread has stopped listening.
        let _ = self.answers.push(Answer {
            tag: hop.tag,
            usable,
            audio: self.output,
        });
        true
    }

    /// Starts the model over after a reset or a gap in the audio.
    fn follow(&mut self, tag: Tag) {
        let expected = self.last.map(|last| Tag {
            sequence: last.sequence + 1,
            ..last
        });
        self.last = Some(tag);
        if expected == Some(tag) {
            return;
        }
        self.restart_model();
        // Right after a reset the model's delay holds silence, as it should.
        // After a gap it lacks audio that was really there.
        let after_reset = tag.sequence == tag.epoch;
        self.unsettled = if after_reset { 0 } else { self.settle_hops };
    }

    /// Fills `self.output`. Returns false when it must not be heard.
    fn clean(&mut self, input: &[f32; HOP]) -> bool {
        if let Err(trouble) = self.run_model(input) {
            let can_retry = !self.on_cpu;
            self.recover(trouble);
            if !can_retry {
                return false;
            }
            if let Err(trouble) = self.run_model(input) {
                self.recover(trouble);
                return false;
            }
        }
        let settled = self.unsettled == 0;
        self.unsettled = self.unsettled.saturating_sub(1);
        settled
    }

    fn run_model(&mut self, input: &[f32; HOP]) -> Result<(), Trouble> {
        self.call(|model, output| model.process_hop(input, output))?
            .map_err(Trouble::Failed)?;
        if self.output.iter().all(|s| s.is_finite()) {
            Ok(())
        } else {
            Err(Trouble::BadOutput)
        }
    }

    /// Makes the model usable again after trouble, or moves on to the next one.
    fn recover(&mut self, trouble: Trouble) {
        if self.on_cpu {
            if matches!(trouble, Trouble::Panicked) {
                self.stopped = true;
                self.shared.model_stopped();
                return;
            }
        } else {
            match trouble {
                Trouble::Failed(error) => self.shared.failed(error),
                Trouble::BadOutput => self.shared.bad_output(),
                Trouble::TooSlow => self.shared.too_slow(),
                Trouble::Panicked => self.shared.panicked(),
            }
            self.on_cpu = true;
        }
        self.restart_model();
    }

    fn restart_model(&mut self) {
        self.unsettled = self.settle_hops;
        if let Err(trouble) = self.call(|model, _| model.reset()) {
            self.recover(trouble);
        }
    }

    /// Every call into a model goes through here, because a panic must not end
    /// the thread. A model that panicked is never called again.
    fn call<R>(
        &mut self,
        work: impl FnOnce(&mut dyn HopModel, &mut [f32; HOP]) -> R,
    ) -> Result<R, Trouble> {
        if self.stopped {
            return Err(Trouble::Panicked);
        }
        let model = if self.on_cpu {
            &mut *self.cpu
        } else {
            &mut *self.accelerator
        };
        let output = &mut self.output;
        catch_unwind(AssertUnwindSafe(|| work(model, output))).map_err(|_| Trouble::Panicked)
    }
}
