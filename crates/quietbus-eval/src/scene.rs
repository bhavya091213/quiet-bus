//! A voice, a noise and their mix.

use std::ops::Range;

use crate::sounds::{ac_hum, fan, keyboard, pops, room_echo, voice, white};
use crate::EvalError;

/// Noise plays alone for this long first, as it does before someone speaks.
/// The room profile learns from it, and neural models settle. Never scored.
const LEAD_IN_SECONDS: f32 = 5.0;
/// Every real mic hisses. About -80 dBFS.
const MIC_HISS: f32 = 1.7e-4;
const SHORTEST_SECONDS: f32 = 3.0;
const LONGEST_SECONDS: f32 = 600.0;

/// The kinds of trouble the tool can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseKind {
    /// Computer fan.
    Fan,
    /// Air conditioner hum.
    AcHum,
    /// Typing.
    Keyboard,
    /// Echo of the voice in the room.
    Echo,
    /// Sudden loud bumps.
    Pops,
}

impl NoiseKind {
    /// Every kind, in the order tables show them.
    pub const ALL: [Self; 5] = [
        Self::Fan,
        Self::AcHum,
        Self::Keyboard,
        Self::Echo,
        Self::Pops,
    ];

    /// Name used on the command line and in tables.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Fan => "fan",
            Self::AcHum => "ac",
            Self::Keyboard => "keyboard",
            Self::Echo => "echo",
            Self::Pops => "pops",
        }
    }
}

/// Size and character of a generated scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneOptions {
    /// Samples per second.
    pub rate: u32,
    /// Length of the part with speech, after the lead-in.
    pub seconds: f32,
    /// How long the room's echo takes to fall by 60 dB, in seconds.
    pub echo_decay: f32,
}

impl Default for SceneOptions {
    fn default() -> Self {
        Self {
            rate: 48_000,
            seconds: 12.0,
            echo_decay: 0.6,
        }
    }
}

/// The two parts of a mix, equally long.
#[derive(Clone, Debug)]
pub struct Stems {
    /// What should stay.
    pub voice: Vec<f32>,
    /// What should go.
    pub noise: Vec<f32>,
}

/// One test sound.
#[derive(Clone, Debug)]
pub struct Scene {
    /// Name for tables and file names.
    pub name: String,
    /// Samples per second.
    pub rate: u32,
    /// What the mic hears.
    pub noisy: Vec<f32>,
    /// Its parts, unless it is a recording of both at once.
    pub stems: Option<Stems>,
    /// First frame that counts. Everything before it is lead-in.
    pub scored_from: usize,
    /// Where the sudden pops are, if the scene is about them. Empty when the
    /// voice never pauses long enough for one.
    pub pops: Option<Vec<Range<usize>>>,
}

impl Scene {
    /// Builds a scene from generated noise. `speech` replaces the generated voice.
    ///
    /// # Errors
    /// Returns an error for a length or decay out of range.
    pub fn generate(
        kind: NoiseKind,
        options: SceneOptions,
        speech: Option<&[f32]>,
    ) -> Result<Self, EvalError> {
        let speech = match speech {
            Some(recorded) => recorded.to_vec(),
            None => voice(checked_len(options.seconds, options.rate)?, options.rate),
        };
        let lead_in = lead_in(options.rate);
        let len = lead_in + speech.len();
        let voice = after_silence(lead_in, &speech);
        let mut places = None;
        let noise = match kind {
            NoiseKind::Fan => fan(len, options.rate),
            NoiseKind::AcHum => ac_hum(len, options.rate),
            NoiseKind::Keyboard => keyboard(len, options.rate),
            NoiseKind::Echo if (0.05..=10.0).contains(&options.echo_decay) => {
                room_echo(&voice, options.rate, options.echo_decay)
            }
            NoiseKind::Echo => {
                let reason = "the echo decay must be 0.05 to 10 seconds";
                return Err(EvalError::Input(reason.into()));
            }
            NoiseKind::Pops => {
                let (audio, found) = pops(&speech, options.rate);
                let shifted = found.iter().map(|p| p.start + lead_in..p.end + lead_in);
                places = Some(shifted.collect());
                after_silence(lead_in, &audio)
            }
        };
        let hiss = white(len, 0x0B1A_5ED0);
        let noise = noise.iter().zip(hiss).map(|(n, h)| n + MIC_HISS * h);
        let mut scene = Self::from_stems(kind.name(), voice, noise.collect(), options.rate);
        scene.scored_from = lead_in;
        scene.pops = places;
        Ok(scene)
    }

    /// Mixes a recorded noise, repeated as needed, under a voice.
    ///
    /// # Errors
    /// Returns an error for a length out of range or an empty recording.
    pub fn with_noise(
        noise: &[f32],
        options: SceneOptions,
        speech: Option<&[f32]>,
    ) -> Result<Self, EvalError> {
        if noise.is_empty() {
            return Err(EvalError::Input("the noise recording is empty".into()));
        }
        let speech = match speech {
            Some(recorded) => recorded.to_vec(),
            None => voice(checked_len(options.seconds, options.rate)?, options.rate),
        };
        let lead_in = lead_in(options.rate);
        let voice = after_silence(lead_in, &speech);
        let noise = noise.iter().copied().cycle().take(voice.len()).collect();
        let mut scene = Self::from_stems("noise-file", voice, noise, options.rate);
        scene.scored_from = lead_in;
        Ok(scene)
    }

    /// A mix whose parts are known. Both must be equally long.
    #[must_use]
    pub fn from_stems(name: &str, voice: Vec<f32>, noise: Vec<f32>, rate: u32) -> Self {
        Self {
            name: name.into(),
            rate,
            noisy: voice.iter().zip(&noise).map(|(v, n)| v + n).collect(),
            stems: Some(Stems { voice, noise }),
            scored_from: 0,
            pops: None,
        }
    }

    /// A noisy recording as it is. Its opening seconds are the lead-in: the
    /// room profile is still learning then, so they do not count.
    ///
    /// # Errors
    /// Returns an error when too little is left after the lead-in.
    pub fn from_recording(noisy: Vec<f32>, rate: u32) -> Result<Self, EvalError> {
        let shortest = LEAD_IN_SECONDS + SHORTEST_SECONDS;
        if (noisy.len() as f32) < shortest * rate as f32 {
            let reason = format!(
                "the recording must last at least {shortest} seconds; the first \
                 {LEAD_IN_SECONDS} are for learning the room and are not scored"
            );
            return Err(EvalError::Input(reason));
        }
        Ok(Self {
            name: "recording".into(),
            rate,
            noisy,
            stems: None,
            scored_from: lead_in(rate),
            pops: None,
        })
    }
}

fn lead_in(rate: u32) -> usize {
    (LEAD_IN_SECONDS * rate as f32) as usize
}

fn checked_len(seconds: f32, rate: u32) -> Result<usize, EvalError> {
    if (SHORTEST_SECONDS..=LONGEST_SECONDS).contains(&seconds) {
        Ok((seconds * rate as f32) as usize)
    } else {
        let reason = format!("the length must be {SHORTEST_SECONDS} to {LONGEST_SECONDS} seconds");
        Err(EvalError::Input(reason))
    }
}

fn after_silence(silence: usize, audio: &[f32]) -> Vec<f32> {
    let mut all = vec![0.0; silence];
    all.extend_from_slice(audio);
    all
}
