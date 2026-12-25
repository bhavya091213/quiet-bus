//! DPDFNet-2 at 48 kHz: DeepFilterNet2 with extra recurrent layers.
//!
//! [`build`](crate::build) offers neither this nor DPDFNet-8, which has the same
//! interface: both are too slow on this runtime. See `docs/DECISIONS.md`.
//!
//! The official file takes one frame at a time. It contains the features, the
//! gains and the filter, so only the Fourier transform is left to do here. See
//! `THIRD_PARTY.md`.

use std::io::Cursor;

use quietbus_core::denoise::ComputeTarget;
use realfft::num_complex::Complex32;
use tract_onnx::pb::ModelProto;
use tract_onnx::prelude::*;

use crate::frame::{FrameModel, ModelError, HOP};
use crate::silence::SilenceGate;
use crate::stft::{Spectrum, BINS, WINDOW};

/// Two frames of look-ahead in the encoder and two in the filter.
const LOOKAHEAD: usize = 4;

type Plan = TypedRunnableModel<TypedModel>;

/// The strongest model here, with the longest delay.
pub struct DpdfNet {
    plan: Plan,
    /// Everything the network remembers, as it starts and as it is now.
    fresh: TValue,
    memory: TValue,
    spectrum: Spectrum,
    bins: Vec<Complex32>,
    silence: SilenceGate,
}

impl DpdfNet {
    /// Loads the built-in DPDFNet-2 weights. Only the CPU exists so far, so every
    /// target runs there.
    ///
    /// # Errors
    /// Returns an error when the runtime rejects the network.
    pub fn two_blocks(_target: ComputeTarget) -> Result<Self, ModelError> {
        Self::from_onnx(include_bytes!("../models/dpdfnet/dpdfnet2_48khz_hr.onnx"))
    }

    /// Loads another official 48 kHz export, to measure or compare it.
    ///
    /// # Errors
    /// Returns an error when the runtime rejects the network.
    pub fn from_onnx(onnx: &[u8]) -> Result<Self, ModelError> {
        let onnx_runtime = tract_onnx::onnx();
        let proto = onnx_runtime.proto_model_for_read(&mut Cursor::new(onnx))?;
        let fresh = first_memory(&proto)?.into_tvalue();
        let model = onnx_runtime.model_for_proto_model(&proto)?;
        let plan = model.into_optimized()?.into_runnable()?;
        Ok(Self {
            plan,
            memory: fresh.clone(),
            fresh,
            spectrum: Spectrum::new(),
            bins: vec![Complex32::default(); BINS],
            silence: SilenceGate::new(LOOKAHEAD + 1),
        })
    }
}

/// The running averages start at values stored in the file, the rest at zero.
fn first_memory(proto: &ModelProto) -> Result<Tensor, ModelError> {
    let text = |key: &str| {
        let entry = proto.metadata_props.iter().find(|entry| entry.key == key);
        let missing = || format!("the model file has no {key}");
        entry.map(|entry| entry.value.as_str()).ok_or_else(missing)
    };
    let mut memory = vec![0.0_f32; text("state_size")?.parse()?];
    let averages = [text("erb_norm_init")?, text("spec_norm_init")?];
    let averages = averages.into_iter().flat_map(|list| list.split(','));
    for (slot, value) in memory.iter_mut().zip(averages) {
        *slot = value.trim().parse()?;
    }
    Ok(Tensor::from_shape(&[memory.len()], &memory)?)
}

impl FrameModel for DpdfNet {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        self.spectrum.analyse(input, &mut self.bins)?;
        if self.silence.may_rest(input) {
            // The memory stays as it is. If the network kept listening, its running
            // averages would sink and it would take the next speech for noise.
            self.bins.fill(Complex32::default());
            return self.spectrum.synthesise(&mut self.bins, output);
        }
        let parts: Vec<f32> = self.bins.iter().flat_map(|bin| [bin.re, bin.im]).collect();
        let noisy = Tensor::from_shape(&[1, 1, BINS, 2], &parts)?;
        // Not through a kept state: tract would carry the memory of the layers
        // that scan across frequency over to the next frame.
        let result = self.plan.run(tvec!(noisy.into(), self.memory.clone()))?;
        let [clean, memory] = result.as_slice() else {
            return Err("the network has the wrong outputs".into());
        };
        let clean = clean.as_slice::<f32>()?.chunks_exact(2);
        for (bin, part) in self.bins.iter_mut().zip(clean) {
            *bin = Complex32::new(part[0], part[1]) / WINDOW as f32;
        }
        self.memory = memory.clone();
        self.spectrum.synthesise(&mut self.bins, output)
    }

    fn delay_hops(&self) -> usize {
        LOOKAHEAD + 1
    }

    fn reset(&mut self) -> Result<(), ModelError> {
        self.memory = self.fresh.clone();
        self.spectrum = Spectrum::new();
        self.silence = SilenceGate::new(LOOKAHEAD + 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_silence_stops_the_network_and_keeps_its_memory() {
        let mut model = DpdfNet::two_blocks(ComputeTarget::Cpu).unwrap();
        let mut output = [0.0; HOP];
        let loud = std::array::from_fn(|n| (n as f32 * 0.1).sin() * 0.1);
        for _ in 0..20 {
            model.process(&loud, &mut output).unwrap();
        }
        // The look-ahead still holds sound, so the network has to finish it.
        let memory = |model: &DpdfNet| model.memory.as_slice::<f32>().unwrap().to_vec();
        for hop in 0..model.delay_hops() {
            let before = memory(&model);
            model.process(&[0.0; HOP], &mut output).unwrap();
            assert!(memory(&model) != before, "stopped too early, at hop {hop}");
        }
        let kept = memory(&model);
        for _ in 0..20 {
            model.process(&[0.0; HOP], &mut output).unwrap();
        }
        assert!(memory(&model) == kept, "the network ran on silence");
        assert_eq!(output, [0.0; HOP]);
        model.process(&loud, &mut output).unwrap();
        assert!(memory(&model) != kept, "the network stayed off");
    }
}
