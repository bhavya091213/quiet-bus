//! Learning what a room sounds like, one input at a time.

use std::sync::PoisonError;

use super::Mixer;
use crate::snapshot::Room;
use crate::words::{MIC_CHANGED, MIC_IS_OFF, ROOM_IS_OFF};

impl Mixer {
    /// Learns what the room sounds like through the mic in use. The user should
    /// stay quiet until [`MicSnapshot::room`](crate::MicSnapshot::room) is ready.
    /// Every input needs its own sample.
    ///
    /// # Errors
    /// Says in plain words why it cannot listen now.
    pub fn sample_room(&mut self) -> Result<(), String> {
        if self.mic.strip.runner.stream().is_none() {
            return Err(MIC_IS_OFF.into());
        }
        if !self.mic.strip.config().noise.room_profile {
            return Err(ROOM_IS_OFF.into());
        }
        // An older result must not pass for the new one.
        self.collect_learned();
        self.mic.room_problem = None;
        self.noise.start_learning()?;
        self.mic.sampling = self.mic_input().cloned();
        Ok(())
    }

    pub(super) fn collect_learned(&mut self) {
        let Some(learned) = self.noise.take_learned() else {
            return;
        };
        let Some(input) = self.mic.sampling.take() else {
            // Given up when the input changed, and the user was told.
            return;
        };
        match learned {
            Ok(profile) => {
                // The open stream still belongs to this input. If the backend
                // rebuilds it, it starts with the new room.
                let mut room = self.mic.room.lock().unwrap_or_else(PoisonError::into_inner);
                *room = Some(profile.clone());
                drop(room);
                self.config.keep_room(input, profile);
                self.mic.room_problem = None;
                self.has_unsaved = true;
            }
            Err(problem) => self.mic.room_problem = Some(problem),
        }
    }

    /// Another input is open now, so what was heard so far fits neither.
    pub(super) fn give_up_sampling(&mut self) {
        let was_sampling = self.mic.sampling.take().is_some();
        self.mic.room_problem = was_sampling.then(|| MIC_CHANGED.into());
    }

    pub(super) fn room(&self) -> Room {
        let is_open = self.mic.strip.runner.stream().is_some();
        let is_listening = is_open && self.mic.sampling.is_some();
        if let Some(progress) = self.noise.learning_progress().filter(|_| is_listening) {
            return Room::Listening(progress);
        }
        let input = self.mic_input();
        match input.and_then(|i| self.config.room_of(&i.device, i.channel)) {
            Some(_) => Room::Ready,
            None => Room::Missing,
        }
    }
}
