//! Every way Quietbus removes noise, behind the mixer's
//! [`NoiseFactory`](quietbus_mixer::NoiseFactory).
//!
//! A strip can use the room profile, a neural model, or the profile followed by
//! a model. [`NoiseRemoval`] builds one remover per channel.
//!
//! A model loads on a thread of its own. Until it is ready the strip plays at
//! its final delay, cleaned by the room profile if that is on, and then the
//! model fades in. A model that cannot start leaves the strip like that, and
//! [`NoiseFactory::problem`](quietbus_mixer::NoiseFactory::problem) says why.

mod factory;
mod model;
mod remover;
mod room;
mod status;

pub use factory::{NoiseOptions, NoiseRemoval};
