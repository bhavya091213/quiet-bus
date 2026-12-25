//! The worker thread's end: runs the models, and decides which one.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::{Answer, Hop, Tag};
use crate::backend::BackendError;
use crate::hop::{HopModel, HOP};
use crate::status::Shared;

/// Late hops in a row after which the CPU takes over: 50 ms.
pub(super) const MAX_LATE: u32 = 5;

enum Trouble {
    Failed(BackendError),
    BadOutput,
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
            last: None,
            unsettled: 0,
            output: [0.0; HOP],
        }
    }

    /// Handles one waiting hop. Returns false when there is none.
    pub(super) fn step(&mut self) -> bool {
        if !self.on_cpu && self.shared.late_in_a_row() >= MAX_LATE {
            self.shared.too_slow();
            self.use_cpu();
        }
        let Ok(hop) = self.hops.pop() else {
            return false;
        };
        self.follow(hop.tag);
        if self.shared.is_closed(hop.tag.sequence) {
            self.model().skip_hop(&hop.audio);
            self.unsettled = self.settle_hops;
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
        self.model().reset();
        // Right after a reset the model's delay holds silence, as it should.
        // After a gap it lacks audio that was really there.
        let after_reset = tag.sequence == tag.epoch;
        self.unsettled = if after_reset { 0 } else { self.settle_hops };
    }

    /// Fills `self.output`. Returns false when it must not be heard.
    fn clean(&mut self, input: &[f32; HOP]) -> bool {
        if let Err(trouble) = self.run_model(input) {
            if self.on_cpu {
                self.restart_model();
                return false;
            }
            match trouble {
                Trouble::Failed(error) => self.shared.failed(error),
                Trouble::BadOutput => self.shared.bad_output(),
            }
            self.use_cpu();
            if self.run_model(input).is_err() {
                self.restart_model();
                return false;
            }
        }
        let settled = self.unsettled == 0;
        self.unsettled = self.unsettled.saturating_sub(1);
        settled
    }

    fn run_model(&mut self, input: &[f32; HOP]) -> Result<(), Trouble> {
        let model = if self.on_cpu {
            &mut self.cpu
        } else {
            &mut self.accelerator
        };
        model
            .process_hop(input, &mut self.output)
            .map_err(Trouble::Failed)?;
        if self.output.iter().all(|s| s.is_finite()) {
            Ok(())
        } else {
            Err(Trouble::BadOutput)
        }
    }

    fn use_cpu(&mut self) {
        self.on_cpu = true;
        self.restart_model();
    }

    fn restart_model(&mut self) {
        self.model().reset();
        self.unsettled = self.settle_hops;
    }

    fn model(&mut self) -> &mut dyn HopModel {
        if self.on_cpu {
            &mut *self.cpu
        } else {
            &mut *self.accelerator
        }
    }
}
