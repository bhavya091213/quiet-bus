//! The microphone half of the mixer.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use quietbus_core::platform::{Device, Direction, MicPermission, MicRoute, VirtualCable};

use super::{Mic, Mixer};
use crate::chain::{Recipe, SharedRoom};
use crate::config::MicInput;
use crate::runner::Failure;
use crate::snapshot::Condition;
use crate::strip::StripId;
use crate::words::{not_connected, MIC_REFUSED, MIC_SILENT, NO_MIC, NO_VIRTUAL_MIC};

impl Mic {
    /// Works out which inputs can be used. The virtual mic never can: the call
    /// would hear its own output.
    ///
    /// The virtual mic may be the system's default, for games that only read
    /// that one. Then `last_default`, the newest real default, stays in use, and
    /// is waited for while unplugged. Returns the real default if there is one.
    pub(super) fn list_inputs(
        &mut self,
        devices: &[Device],
        cable: Option<VirtualCable>,
        last_default: Option<&MicInput>,
    ) -> Option<MicInput> {
        let is_usable = |id| {
            cable
                .as_ref()
                .is_none_or(|c| c.reject_as_source(id).is_ok())
        };
        let usable: Vec<&Device> = devices
            .iter()
            .filter(|d| d.direction == Direction::Input)
            .filter(|d| is_usable(&d.id))
            .collect();
        let real_default = usable.iter().find(|d| d.is_default).map(|d| input(d, 0));
        let last_default = last_default.filter(|last| is_usable(&last.device));
        // Without any known default the first real mic is a guess. It is kept
        // while listed, so that plugging in another mic does not change it.
        let guess = self.default_input.take();
        let guess = guess.filter(|g| usable.iter().any(|d| d.id == g.device));
        let first = usable.iter().find(|d| !d.is_virtual);
        self.default_input = real_default
            .clone()
            .or_else(|| last_default.cloned())
            .or(guess)
            .or_else(|| first.map(|d| input(d, 0)));
        self.inputs = usable
            .iter()
            .flat_map(|d| (0..d.channels.max(1)).map(|channel| input(d, channel)))
            .collect();
        self.cable = cable;
        real_default
    }
}

fn input(device: &Device, channel: u16) -> MicInput {
    MicInput {
        device: device.id.clone(),
        channel,
        label: if device.channels > 1 {
            format!("{}, input {}", device.name, channel + 1)
        } else {
            device.name.clone()
        },
    }
}

impl Mixer {
    /// Turns the mic path on or off. Asks for permission when the system needs
    /// it. Turning it on again retries after a problem.
    pub fn set_mic_on(&mut self, on: bool) {
        self.has_unsaved |= self.config.mic_on != on;
        self.config.mic_on = on;
        self.mic.has_asked = false;
        // Before the driver gets a chance to hang.
        self.save();
        self.mic.strip.runner.stop();
        self.keep_mic_running(Instant::now());
    }

    /// Picks an input from [`MicSnapshot::inputs`](crate::MicSnapshot::inputs).
    /// `None` follows the system's default. While that is the virtual mic, the
    /// last real default stays in use.
    ///
    /// An unplugged input stays chosen: Quietbus waits for it instead of
    /// sending a mic the user did not pick.
    pub fn choose_mic(&mut self, input: Option<MicInput>) {
        self.has_unsaved |= self.config.mic_input != input;
        self.config.mic_input = input;
        self.save();
        // A new choice deserves an attempt, whatever went wrong before.
        self.mic.strip.runner.retry_now(Instant::now());
        self.keep_mic_running(Instant::now());
    }

    pub(super) fn mic_input(&self) -> Option<&MicInput> {
        let chosen = self.config.mic_input.as_ref();
        chosen.or(self.mic.default_input.as_ref())
    }

    pub(super) fn keep_mic_running(&mut self, now: Instant) {
        if !self.config.mic_on {
            return;
        }
        let route = self.wanted_route();
        if self.mic.strip.runner.stream().is_some() {
            if route.as_ref().ok() == self.mic.route.as_ref() {
                return;
            }
            // The default moved, the user chose another or the device is gone.
            self.mic.strip.runner.stop();
        }
        // Without a virtual mic, permission to listen would be of no use yet.
        if self.mic.cable.is_none() && self.devices_problem.is_none() {
            if self.mic.strip.runner.is_due(now) {
                let missing = Failure::lasting(NO_VIRTUAL_MIC);
                self.mic.strip.runner.failed(missing, now);
            }
            return;
        }
        if !self.may_open_mic(now) || !self.mic.strip.runner.is_due(now) {
            return;
        }
        if let Err(failure) = route.and_then(|route| self.open_mic(route, now)) {
            self.mic.strip.runner.failed(failure, now);
        }
    }

    fn open_mic(&mut self, route: MicRoute, now: Instant) -> Result<(), Failure> {
        let last = self.mic.route.as_ref();
        let is_other_input = last.is_some_and(|last| {
            (&last.input, last.input_channel) != (&route.input, route.input_channel)
        });
        if is_other_input {
            // A sample that is already finished belongs to the last input.
            self.collect_learned();
        }
        let room = self.config.room_of(&route.input, route.input_channel);
        let room = SharedRoom::new(Mutex::new(room.cloned()));
        let noise = Arc::clone(&self.noise);
        let recipe = Recipe::new(StripId::Mic, &self.mic.strip, noise, Some(room.clone()));
        let stream = self
            .platform
            .start_mic(route.clone(), recipe.into_factory())
            .map_err(|error| Failure::from_platform(&error, MIC_REFUSED))?;
        if is_other_input {
            self.give_up_sampling();
        }
        self.mic.room = room;
        self.mic.route = Some(route);
        self.mic.strip.runner.opened(stream, now);
        Ok(())
    }

    /// Checks the permission and asks for it once.
    fn may_open_mic(&mut self, now: Instant) -> bool {
        match self.platform.mic_permission() {
            MicPermission::Granted | MicPermission::Unknown => {
                if std::mem::take(&mut self.mic.is_refused) {
                    self.mic.strip.runner.retry_now(now);
                }
                return true;
            }
            MicPermission::Denied => {
                if !self.mic.is_refused || self.mic.strip.runner.problem().is_none() {
                    let refused = Failure::lasting(MIC_REFUSED);
                    self.mic.strip.runner.failed(refused, now);
                }
                self.mic.is_refused = true;
            }
            MicPermission::NotDetermined => {
                if !std::mem::replace(&mut self.mic.has_asked, true) {
                    if let Err(error) = self.platform.request_mic_permission() {
                        let failure = Failure::from_platform(&error, MIC_REFUSED);
                        self.mic.strip.runner.failed(failure, now);
                    }
                }
            }
        }
        false
    }

    fn wanted_route(&self) -> Result<MicRoute, Failure> {
        let listed = |chosen: &MicInput| self.mic.inputs.iter().any(|i| i.is_same_input(chosen));
        if let (true, Some(failure)) = (self.mic.inputs.is_empty(), &self.devices_problem) {
            return Err(failure.clone());
        }
        let input = self.mic_input().ok_or_else(|| Failure::lasting(NO_MIC))?;
        if !listed(input) {
            return Err(Failure::lasting(not_connected(&input.label)));
        }
        let cable = self.mic.cable.as_ref();
        let cable = cable.ok_or_else(|| Failure::lasting(NO_VIRTUAL_MIC))?;
        Ok(MicRoute {
            input: input.device.clone(),
            input_channel: input.channel,
            virtual_mic: cable.playback.id.clone(),
        })
    }

    pub(super) fn mic_condition(&self) -> Condition {
        let runner = &self.mic.strip.runner;
        runner.condition(self.config.mic_on, MIC_REFUSED, MIC_SILENT)
    }
}
