//! Names and words for the noise removal choices.

use quietbus_core::denoise::{ComputeTarget, NeuralModel};
use quietbus_core::platform::MIC_SAMPLE_RATE;

/// Models in the order they are listed, lightest first, with a short label.
pub const MODELS: [(NeuralModel, &str, &str); 5] = [
    (NeuralModel::None, "Off", "No voice model"),
    (NeuralModel::RnNoise, "RNNoise", "Light on the CPU"),
    (
        NeuralModel::DeepFilterNet3,
        "DeepFilterNet3",
        "Much cleaner",
    ),
    (NeuralModel::DpdfNet2, "DPDFNet-2", "Heavier"),
    (NeuralModel::DpdfNet8, "DPDFNet-8", "Heaviest"),
];

/// Frames at the mic rate as whole milliseconds.
#[must_use]
pub fn frames_to_ms(frames: usize) -> f32 {
    frames as f32 / MIC_SAMPLE_RATE * 1_000.0
}

/// Says what the delay of a choice means for the user.
#[must_use]
pub fn delay_in_words(ms: f32) -> String {
    if ms < 1.0 {
        return "Adds no delay. Best for fast games.".into();
    }
    let meaning = if ms <= 25.0 {
        "Fine for calls and most games."
    } else if ms <= 50.0 {
        "Fine for calls, late for fast games."
    } else {
        "Best kept for recordings and slow calls."
    };
    format!("Adds {ms:.0} ms. {meaning}")
}

/// Where a model runs, with the label for each choice.
pub const COMPUTE: [(ComputeTarget, &str); 3] = [
    (ComputeTarget::Auto, "Auto"),
    (ComputeTarget::Cpu, "CPU"),
    (ComputeTarget::Accelerator, "GPU / Neural"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_is_told_in_plain_words() {
        assert_eq!(delay_in_words(0.0), "Adds no delay. Best for fast games.");
        assert!(delay_in_words(frames_to_ms(960)).starts_with("Adds 20 ms."));
    }
}
