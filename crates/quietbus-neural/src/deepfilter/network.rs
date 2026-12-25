//! The trained part. Another backend is another [`Network`].

use quietbus_core::denoise::ComputeTarget;
use realfft::num_complex::Complex32;
use tract_onnx::prelude::*;
use tract_pulse::model::{PulsedModel, PulsedModelExt};

use super::features::{Features, BANDS};
use crate::frame::ModelError;

pub(super) const DF_BINS: usize = 96;
pub(super) const DF_ORDER: usize = 5;
const CHANNELS: usize = 64;
const EMBEDDING: usize = CHANNELS * BANDS / 4;

/// Below this estimated speech-to-noise ratio (dB) there is only noise.
const NOISE_ONLY_DB: f32 = -10.0;
/// Above this the audio is clean already.
const CLEAN_DB: f32 = 30.0;

/// What to do to one frame. `None` means leave it alone.
#[derive(Default)]
pub(super) struct Prediction {
    pub(super) gains: Option<[f32; BANDS]>,
    /// `DF_ORDER` taps for each of the lowest `DF_BINS` bins.
    pub(super) filter: Option<Vec<Complex32>>,
}

/// Runs the trained network and keeps its memory between frames.
pub(super) trait Network {
    fn run(&mut self, features: &Features, out: &mut Prediction) -> Result<(), ModelError>;
    /// Treats every frame as speech in moderate noise, which needs all stages.
    fn run_every_stage(&mut self);
    fn reset(&mut self) -> Result<(), ModelError>;
    fn compute(&self) -> ComputeTarget;
}

type Plan = TypedRunnableModel<TypedModel>;
type State = TypedSimpleState<TypedModel, Arc<Plan>>;

struct Stage {
    plan: Arc<Plan>,
    state: State,
}

/// The CPU version, on tract.
pub(super) struct TractNetwork {
    encoder: Stage,
    gains: Stage,
    filter: Stage,
    every_stage: bool,
}

impl TractNetwork {
    pub(super) fn new() -> Result<Self, ModelError> {
        let wide = |bins| vec![CHANNELS, bins];
        let emb = || vec![EMBEDDING];
        Ok(Self {
            encoder: load(
                include_bytes!("../../models/deepfilternet3/enc.onnx"),
                &[
                    ("feat_erb", vec![1, BANDS]),
                    ("feat_spec", vec![2, DF_BINS]),
                ],
                &["e0", "e1", "e2", "e3", "emb", "c0", "lsnr"],
            )?,
            gains: load(
                include_bytes!("../../models/deepfilternet3/erb_dec.onnx"),
                &[
                    ("emb", emb()),
                    ("e3", wide(BANDS / 4)),
                    ("e2", wide(BANDS / 4)),
                    ("e1", wide(BANDS / 2)),
                    ("e0", wide(BANDS)),
                ],
                &["m"],
            )?,
            filter: load(
                include_bytes!("../../models/deepfilternet3/df_dec.onnx"),
                &[("emb", emb()), ("c0", wide(DF_BINS))],
                &["coefs"],
            )?,
            every_stage: false,
        })
    }
}

/// Prepares a network that takes one frame at a time. Each input shape leaves
/// out the batch and, before the last dimension, the time.
fn load(onnx: &[u8], inputs: &[(&str, Vec<usize>)], outputs: &[&str]) -> TractResult<Stage> {
    let mut model = tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut std::io::Cursor::new(onnx))?;
    let time = model.symbols.sym("S");
    for (index, (_, shape)) in inputs.iter().enumerate() {
        let mut dims: TVec<TDim> = tvec!(1.to_dim());
        dims.extend(shape.iter().map(|d| d.to_dim()));
        dims.insert(dims.len() - 1, time.clone().into());
        model.set_input_fact(index, f32::fact(dims).into())?;
    }
    let model = model
        .with_input_names(inputs.iter().map(|(name, _)| *name))?
        .with_output_names(outputs)?;
    let typed = model.into_typed()?.into_decluttered()?;
    let pulsed = PulsedModel::new(&typed, time, &1.to_dim())?;
    let plan = Arc::new(pulsed.into_typed()?.into_optimized()?.into_runnable()?);
    let state = State::new(Arc::clone(&plan))?;
    Ok(Stage { plan, state })
}

impl Network for TractNetwork {
    fn run(&mut self, features: &Features, out: &mut Prediction) -> Result<(), ModelError> {
        let bands = Tensor::from_shape(&[1, 1, 1, BANDS], &features.bands)?;
        let low = Tensor::from_shape(&[1, 2, 1, DF_BINS], &features.low_bins)?;
        let encoded = self.encoder.state.run(tvec!(bands.into(), low.into()))?;
        let [e0, e1, e2, e3, emb, c0, snr] = encoded.as_slice() else {
            return Err("the encoder has the wrong outputs".into());
        };
        let snr = if self.every_stage {
            CLEAN_DB
        } else {
            *snr.to_scalar::<f32>()?
        };
        *out = Prediction::default();
        if snr < NOISE_ONLY_DB {
            out.gains = Some([0.0; BANDS]);
        } else if snr <= CLEAN_DB {
            let input = [emb, e3, e2, e1, e0].into_iter().cloned().collect();
            let gains = self.gains.state.run(input)?;
            out.gains = Some(gains[0].as_slice::<f32>()?.try_into()?);
            // libDF can skip this above 20 dB, but the gains alone are wrong for
            // the lowest bins and damage loud speech; see `docs/DECISIONS.md`.
            let taps = self.filter.state.run(tvec!(emb.clone(), c0.clone()))?;
            let taps = taps[0].as_slice::<f32>()?.chunks_exact(2);
            out.filter = Some(taps.map(|c| Complex32::new(c[0], c[1])).collect());
        }
        Ok(())
    }

    fn run_every_stage(&mut self) {
        self.every_stage = true;
    }

    fn reset(&mut self) -> Result<(), ModelError> {
        for stage in [&mut self.encoder, &mut self.gains, &mut self.filter] {
            stage.state = State::new(Arc::clone(&stage.plan))?;
        }
        Ok(())
    }

    fn compute(&self) -> ComputeTarget {
        ComputeTarget::Cpu
    }
}
