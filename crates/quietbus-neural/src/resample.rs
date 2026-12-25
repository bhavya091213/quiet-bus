//! Fixed-ratio resampling with an exact, constant delay.

use std::f64::consts::PI;

const BASE_TAPS: usize = 48;
const PASSBAND: f64 = 0.92;

/// Turns `den` input frames into `num` output frames, without allocating.
pub(crate) struct Resampler {
    num: usize,
    den: usize,
    taps: usize,
    table: Vec<f32>,
    /// Input frames not yet fully used. `start + taps` must fit to make output.
    line: Vec<f32>,
    filled: usize,
    start: usize,
    phase: usize,
}

impl Resampler {
    /// `delay` is in units of 1/`num` input frame and at least
    /// `half_taps * num`. `max_input` is the longest slice ever pushed.
    pub(crate) fn new(num: usize, den: usize, delay: usize, max_input: usize) -> Self {
        let taps = taps(num, den);
        let table = (0..num).flat_map(|p| row(taps, num, den, p)).collect();
        // Output 0 sits `delay` before input 0, so begin with silence. Rounding
        // up the lead turns a fractional delay into a starting phase.
        let lead = delay.div_ceil(num);
        let filled = lead + taps / 2 - 1;
        Self {
            num,
            den,
            taps,
            table,
            line: vec![0.0; filled + max_input + taps + den.div_ceil(num)],
            filled,
            start: 0,
            phase: lead * num - delay,
        }
    }

    /// Takes all of `input` and returns how many frames of `output` it filled.
    pub(crate) fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        self.line[self.filled..self.filled + input.len()].copy_from_slice(input);
        self.filled += input.len();
        let mut made = 0;
        for y in output {
            if self.start + self.taps > self.filled {
                break;
            }
            let row = &self.table[self.phase * self.taps..][..self.taps];
            let line = &self.line[self.start..self.start + self.taps];
            *y = row.iter().zip(line).map(|(a, b)| a * b).sum();
            self.phase += self.den;
            self.start += self.phase / self.num;
            self.phase %= self.num;
            made += 1;
        }
        let used = self.start.min(self.filled);
        self.line.copy_within(used..self.filled, 0);
        self.filled -= used;
        self.start -= used;
        made
    }
}

/// Even, and longer when the output rate is lower, to keep the same slope.
pub(crate) fn taps(num: usize, den: usize) -> usize {
    (BASE_TAPS * den.max(num)).div_ceil(num).next_multiple_of(8)
}

/// Windowed sinc for one phase, scaled so a constant comes out unchanged.
fn row(taps: usize, num: usize, den: usize, phase: usize) -> Vec<f32> {
    let half = taps as f64 / 2.0;
    let cutoff = PASSBAND * (num as f64 / den as f64).min(1.0);
    let raw: Vec<f64> = (0..taps)
        .map(|tap| {
            let x = tap as f64 - (half - 1.0) - phase as f64 / num as f64;
            let angle = PI * cutoff * x;
            let sinc = if angle.abs() < 1.0e-9 {
                1.0
            } else {
                angle.sin() / angle
            };
            // Blackman window.
            let w = PI * x / half;
            sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos()).max(0.0)
        })
        .collect();
    let sum: f64 = raw.iter().sum();
    raw.iter().map(|value| (value / sum) as f32).collect()
}
