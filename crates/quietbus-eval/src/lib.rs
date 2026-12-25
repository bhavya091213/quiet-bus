//! Offline measurements of noise removal and the channel strip.
//!
//! A [`Scene`] keeps the voice and the noise apart, so the scores know what
//! should have stayed and what should have gone. To measure another denoiser,
//! add one line to [`choices`].

mod cost;
mod delay;
mod error;
mod registry;
mod report;
mod run;
mod scene;
mod score;
mod sounds;
mod spectrum;
mod wav;

pub use cost::{Cost, Meter};
pub use delay::measure_delay;
pub use error::EvalError;
pub use registry::{choices, find_choice, Choice, Pace, Setup, Started, Status};
pub use report::{compare_table, scene_report, Row, LISTEN};
pub use run::{evaluate, Evaluation, Subject};
pub use scene::{NoiseKind, Scene, SceneOptions, Stems};
pub use score::{peak_db, score, score_blind, Scores};
pub use sounds::{room_echo, voice, white};
pub use wav::{read_mono, write_mono};
