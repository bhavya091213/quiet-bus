//! Runs one model over a file of raw 48 kHz mono samples (32-bit float, little
//! endian) and writes the same number of samples, without correcting the delay.
//! Used to compare a model with its official version; see `docs/DECISIONS.md`.
//! Run with `cargo run --release -p quietbus-neural --example clean_file --
//! <rnnoise|dfn3|dpdfnet2|another DPDFNet .onnx file> <input> <output>`.

use quietbus_core::denoise::ComputeTarget;
use quietbus_neural::{DeepFilterNet3, DpdfNet, FrameModel, ModelError, RnNoise, HOP};

fn main() -> Result<(), ModelError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [name, from, to] = args.as_slice() else {
        return Err("expected a model, an input file and an output file".into());
    };
    let cpu = ComputeTarget::Cpu;
    let mut model: Box<dyn FrameModel> = match name.as_str() {
        "rnnoise" => Box::new(RnNoise::new()),
        "dfn3" => Box::new(DeepFilterNet3::new(cpu)?),
        "dpdfnet2" => Box::new(DpdfNet::two_blocks(cpu)?),
        file if file.ends_with(".onnx") => Box::new(DpdfNet::from_onnx(&std::fs::read(file)?)?),
        other => return Err(format!("unknown model {other}").into()),
    };
    let bytes = std::fs::read(from)?;
    let samples = bytes.chunks_exact(4);
    let samples: Vec<f32> = samples
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    let mut cleaned = Vec::with_capacity(bytes.len());
    for hop in samples.chunks_exact(HOP) {
        let mut output = [0.0; HOP];
        model.process(hop.try_into()?, &mut output)?;
        cleaned.extend(output.iter().flat_map(|sample| sample.to_le_bytes()));
    }
    std::fs::write(to, cleaned)?;
    Ok(())
}
