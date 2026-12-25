//! Learning the room, from the window's side.

use std::sync::{Arc, Weak};
use std::time::Duration;

use quietbus_denoise::{NoiseProfile, RoomControl, RoomDenoiser};
use quietbus_mixer::RoomProfile;

use crate::status::{sentence, Status};

/// Long enough to notice someone speaking.
const LISTEN_FOR: Duration = Duration::from_secs(4);

const NOT_RUNNING: &str = "Turn on your mic and room noise removal first.";
const RESTARTED: &str = "The mic restarted while listening. Sample the room again.";
const UNUSABLE: &str = "The saved room sample does not fit this mic. Sample the room again.";

/// The newest mic strip and what has been learned through it.
#[derive(Default)]
pub(crate) struct MicRoom {
    line: Option<Line>,
    is_learning: bool,
    /// A result the mixer has not collected yet.
    finished: Option<Result<NoiseProfile, String>>,
}

struct Line {
    control: RoomControl,
    status: Weak<Status>,
}

impl MicRoom {
    /// Builds the profile stage for a new mic strip, which replaces the last.
    pub(crate) fn open(
        &mut self,
        sample_rate: f32,
        saved: Option<RoomProfile>,
        status: &Arc<Status>,
    ) -> Result<RoomDenoiser, String> {
        self.close();
        let (mut control, denoiser) =
            RoomDenoiser::new(sample_rate).map_err(|error| sentence(&error))?;
        // A result that is still waiting is newer than the saved room, and from
        // the same input: the mixer collects it before it opens another one.
        let profile = match (&self.finished, saved) {
            (Some(Ok(profile)), _) => Some(Ok(*profile)),
            (_, Some(saved)) => Some(serde_json::from_value(saved)),
            _ => None,
        };
        let fits = match profile {
            Some(Ok(profile)) => control.set_profile(Some(profile)).is_ok(),
            Some(Err(_)) => false,
            None => true,
        };
        // The strip still opens, or the user could not sample the room again.
        status.set_room_problem((!fits).then(|| UNUSABLE.into()));
        self.line = Some(Line {
            control,
            status: Arc::downgrade(status),
        });
        Ok(denoiser)
    }

    /// The mic strip is gone. What it had heard so far is lost.
    pub(crate) fn close(&mut self) {
        self.collect();
        if std::mem::take(&mut self.is_learning) {
            self.finished = Some(Err(RESTARTED.into()));
        }
        self.line = None;
    }

    pub(crate) fn start_learning(&mut self) -> Result<(), String> {
        self.collect();
        (self.is_learning, self.finished) = (false, None);
        let line = self.line.as_mut().filter(|l| l.control.is_connected());
        let line = line.ok_or(NOT_RUNNING)?;
        let started = line.control.start_learning(LISTEN_FOR);
        started.map_err(|error| sentence(&error))?;
        self.is_learning = true;
        Ok(())
    }

    /// Stays at 0.0 until the audio thread has taken the request.
    pub(crate) fn progress(&mut self) -> Option<f32> {
        self.collect();
        let line = self.line.as_ref().filter(|_| self.is_learning)?;
        Some(line.control.progress().unwrap_or(0.0))
    }

    pub(crate) fn take_learned(&mut self) -> Option<Result<RoomProfile, String>> {
        self.collect();
        let learned = self.finished.take()?;
        Some(learned.and_then(|p| serde_json::to_value(p).map_err(|e| sentence(&e))))
    }

    fn collect(&mut self) {
        let Some(line) = &mut self.line else {
            return;
        };
        let Some(learned) = line.control.take_learned() else {
            return;
        };
        self.is_learning = false;
        if let (Ok(_), Some(status)) = (&learned, line.status.upgrade()) {
            status.set_room_problem(None);
        }
        self.finished = Some(learned.map_err(|error| sentence(&error)));
    }
}
