//! Windowed-sinc interpolation at any point between input frames.

use std::f64::consts::PI;

use quietbus_dsp::MAX_CHANNELS;

const BASE_TAPS: usize = 32;
const PHASES: usize = 256;
const LANES: usize = 8;
/// Share of the usable band kept. The rest is the filter's slope.
const PASSBAND: f64 = 0.92;
const KAISER_BETA: f64 = 8.0;

/// The filter table and the most recent input frames.
#[derive(Debug)]
pub(crate) struct Sinc {
    taps: usize,
    table: Vec<f32>,
    /// Each channel is stored twice, so the newest frames are always one slice.
    history: [Vec<f32>; MAX_CHANNELS],
    position: usize,
}

impl Sinc {
    /// `step` is the number of input frames per output frame.
    pub(crate) fn new(step: f64) -> Self {
        let stretch = step.max(1.0);
        let taps = ((BASE_TAPS as f64 * stretch) as usize).next_multiple_of(LANES);
        let table = (0..=PHASES)
            .flat_map(|phase| row(taps, phase as f64 / PHASES as f64, PASSBAND / stretch))
            .collect();
        Self {
            taps,
            table,
            history: std::array::from_fn(|_| vec![0.0; taps * 2]),
            position: 0,
        }
    }

    pub(crate) fn taps(&self) -> usize {
        self.taps
    }

    #[inline]
    pub(crate) fn push(&mut self, frame: [f32; MAX_CHANNELS]) {
        for (line, sample) in self.history.iter_mut().zip(frame) {
            line[self.position] = sample;
            line[self.position + self.taps] = sample;
        }
        self.position = (self.position + 1) % self.taps;
    }

    /// The value `fraction` (0.0 to 1.0) of the way past the middle frame.
    #[inline]
    pub(crate) fn read(&self, channel: usize, fraction: f64) -> f32 {
        let place = fraction * PHASES as f64;
        let phase = (place as usize).min(PHASES - 1);
        let blend = (place - phase as f64) as f32;
        let rows = &self.table[phase * self.taps..(phase + 2) * self.taps];
        let (low, high) = rows.split_at(self.taps);
        let input = &self.history[channel][self.position..self.position + self.taps];
        let mut sums = [0.0_f32; LANES];
        for ((x, a), b) in input
            .chunks_exact(LANES)
            .zip(low.chunks_exact(LANES))
            .zip(high.chunks_exact(LANES))
        {
            for lane in 0..LANES {
                sums[lane] += x[lane] * (a[lane] + blend * (b[lane] - a[lane]));
            }
        }
        sums.iter().sum()
    }
}

/// One filter, scaled so that a constant input comes out unchanged.
fn row(taps: usize, fraction: f64, cutoff: f64) -> Vec<f32> {
    let half = taps as f64 / 2.0;
    let raw: Vec<f64> = (0..taps)
        .map(|tap| {
            let x = tap as f64 - (half - 1.0) - fraction;
            let window = (1.0 - (x / half).powi(2)).max(0.0).sqrt();
            let angle = PI * cutoff * x;
            let sinc = if angle.abs() < 1.0e-9 {
                1.0
            } else {
                angle.sin() / angle
            };
            sinc * bessel_i0(KAISER_BETA * window)
        })
        .collect();
    let sum: f64 = raw.iter().sum();
    raw.iter().map(|value| (value / sum) as f32).collect()
}

fn bessel_i0(x: f64) -> f64 {
    let (mut term, mut sum) = (1.0, 1.0);
    for n in 1..40 {
        term *= (x / (2.0 * f64::from(n))).powi(2);
        sum += term;
    }
    sum
}
