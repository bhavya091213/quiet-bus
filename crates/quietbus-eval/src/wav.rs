//! WAV files in and out.

use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

use crate::EvalError;

/// Reads a WAV file as mono samples and its sample rate. Channels are averaged.
///
/// # Errors
/// Returns an error when the file is missing, damaged, empty or not finite.
pub fn read_mono(path: &Path) -> Result<(Vec<f32>, u32), EvalError> {
    let wrap = |error| EvalError::Wav(path.to_path_buf(), error);
    let mut reader = WavReader::open(path).map_err(wrap)?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>(),
        SampleFormat::Int => {
            let scale = 1.0 / 2.0_f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .map(|s| s.map(|s| s as f32 * scale))
                .collect()
        }
    }
    .map_err(wrap)?;
    let channels = usize::from(spec.channels.max(1));
    let mono: Vec<f32> = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    if mono.is_empty() || mono.iter().any(|s| !s.is_finite()) {
        let reason = format!("{}: no usable audio in this file", path.display());
        return Err(EvalError::Input(reason));
    }
    Ok((mono, spec.sample_rate))
}

/// Writes mono 32-bit float audio, so levels above full scale survive.
///
/// # Errors
/// Returns an error when the file cannot be written.
pub fn write_mono(path: &Path, audio: &[f32], sample_rate: u32) -> Result<(), EvalError> {
    let wrap = |error| EvalError::Wav(path.to_path_buf(), error);
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = WavWriter::create(path, spec).map_err(wrap)?;
    for sample in audio {
        writer.write_sample(*sample).map_err(wrap)?;
    }
    writer.finalize().map_err(wrap)
}
