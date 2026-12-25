//! The audio thread's end of the worker.

use std::sync::Arc;

use quietbus_core::denoise::DenoiseFailed;
use rtrb::{Consumer, Producer};

use super::patience::Patience;
use super::{Answer, Hop, Tag};
use crate::hop::HOP;
use crate::status::Shared;

/// Hops between recording a frame and playing it: one to fill the hop, and one
/// of slack in which the worker cleans it.
const HOPS_BEHIND: u64 = 2;

/// Where the output of the current hop comes from.
#[derive(Clone, Copy, PartialEq)]
enum Playing {
    /// Nothing was recorded that long ago.
    Silence,
    /// The answer in hand.
    Clean,
    /// No usable answer came in time.
    Missing,
}

pub(super) struct AudioEnd {
    hops: Producer<Hop>,
    answers: Consumer<Answer>,
    shared: Arc<Shared>,
    patience: Patience,
    /// The hop being filled.
    hop: Hop,
    filled: usize,
    /// The answer being played.
    answer: Answer,
    playing: Playing,
    model_delay: usize,
}

impl AudioEnd {
    pub(super) fn new(
        hops: Producer<Hop>,
        answers: Consumer<Answer>,
        shared: Arc<Shared>,
        model_delay: usize,
    ) -> Self {
        Self {
            hops,
            answers,
            shared,
            patience: Patience::default(),
            hop: Hop {
                tag: Tag::default(),
                audio: [0.0; HOP],
            },
            filled: 0,
            answer: Answer {
                tag: Tag::default(),
                usable: false,
                audio: [0.0; HOP],
            },
            playing: Playing::Silence,
            model_delay,
        }
    }

    pub(super) fn latency_frames(&self) -> usize {
        HOPS_BEHIND as usize * HOP + self.model_delay
    }

    /// Fails when any frame of `output` has no clean audio. Those frames are
    /// silent, so old audio cannot be heard by accident.
    pub(super) fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), DenoiseFailed> {
        // This hop and later ones reach the worker during this call at the earliest.
        let first_new = self.hop.tag.sequence;
        let total = input.len().min(output.len());
        let mut complete = true;
        let mut done = 0;
        while done < total {
            // Looking only now gives the worker the time between two blocks.
            if self.filled == 0 {
                self.playing = self.next_answer(first_new);
            }
            let count = (HOP - self.filled).min(total - done);
            let within = self.filled..self.filled + count;
            let block = done..done + count;
            self.hop.audio[within.clone()].copy_from_slice(&input[block.clone()]);
            match self.playing {
                Playing::Clean => output[block].copy_from_slice(&self.answer.audio[within]),
                Playing::Silence => output[block].fill(0.0),
                Playing::Missing => {
                    output[block].fill(0.0);
                    complete = false;
                }
            }
            done += count;
            self.filled += count;
            if self.filled == HOP {
                self.send();
            }
        }
        if complete {
            Ok(())
        } else {
            Err(DenoiseFailed)
        }
    }

    /// Starts over with the next frame. Hops on their way are told apart by
    /// their number, so nobody has to wait for them.
    pub(super) fn reset(&mut self) {
        // Skipping a number keeps the epochs different even if no hop was sent.
        self.hop.tag.sequence += 1;
        self.hop.tag.epoch = self.hop.tag.sequence;
        self.filled = 0;
        self.playing = Playing::Silence;
        self.shared.set_first_open(self.hop.tag.epoch);
        self.patience = Patience::default();
        self.shared.set_too_slow(false);
    }

    fn send(&mut self) {
        // A full queue means the worker hangs. The hop is lost, and counted when
        // its turn to be played comes.
        let _ = self.hops.push(self.hop);
        self.hop.tag.sequence += 1;
        self.filled = 0;
    }

    /// Finds the answer to play while the hop in `self.hop` fills up. The worker
    /// had no time yet for `first_new` and later hops.
    fn next_answer(&mut self, first_new: u64) -> Playing {
        let Tag { sequence, epoch } = self.hop.tag;
        let due = sequence.saturating_sub(HOPS_BEHIND);
        let started = sequence >= epoch + HOPS_BEHIND;
        // A hop from this very call is too late to be heard, but the worker still
        // cleans it. Skipping it would spoil the next one too.
        let first_open = if started {
            (due + 1).min(first_new)
        } else {
            epoch
        };
        self.shared.set_first_open(first_open);
        let found = self.take(due.max(epoch), started);
        if !started {
            return Playing::Silence;
        }
        let playing = if found && self.answer.usable {
            self.patience.clean();
            Playing::Clean
        } else {
            self.shared.count_missed();
            if found {
                self.patience.unusable();
            } else if due < first_new {
                self.patience.late();
            }
            Playing::Missing
        };
        // Never taken back here: a busy worker may not have seen it yet.
        if self.patience.is_over() {
            self.shared.set_too_slow(true);
        }
        playing
    }

    /// Throws away answers older than `wanted`, then takes that one if it is
    /// `due` and has arrived.
    fn take(&mut self, wanted: u64, due: bool) -> bool {
        while let Ok(sequence) = self.answers.peek().map(|a| a.tag.sequence) {
            if sequence > wanted || (sequence == wanted && !due) {
                return false;
            }
            let Ok(answer) = self.answers.pop() else {
                return false;
            };
            if sequence == wanted {
                self.answer = answer;
                return answer.tag.epoch == self.hop.tag.epoch;
            }
        }
        false
    }
}
