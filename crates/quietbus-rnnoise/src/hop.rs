//! One hop of audio through a model.

use crate::backend::BackendError;

/// Frames in one hop: 10 ms at 48 kHz.
pub const HOP: usize = 480;

/// A model that turns one hop of 48 kHz mono audio into one cleaned hop.
pub trait HopModel: Send {
    /// Cleans one hop. The output is [`HopModel::delay_frames`] behind the input.
    ///
    /// # Errors
    /// Fails when the network failed. The audio history has still moved on.
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError>;

    /// Takes in a hop whose result nobody needs, without running the network.
    fn skip_hop(&mut self, input: &[f32; HOP]);

    /// Delay inside the model, in frames, without the queue in front of it.
    fn delay_frames(&self) -> usize;

    /// Forgets all past audio, without allocating.
    fn reset(&mut self);
}
