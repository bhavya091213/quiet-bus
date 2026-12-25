//! Finds the pitch of the voice. Ported from nnnoiseless, see `LICENSE-RNNOISE`.

const MIN_PERIOD: usize = 60;
const MAX_PERIOD: usize = 768;
const FRAME: usize = 960;
/// Frames of history the search needs.
pub(super) const HISTORY: usize = MAX_PERIOD + FRAME;

/// Longest shift tried, before any downsampling.
const SEARCH: usize = MAX_PERIOD - 3 * MIN_PERIOD;
const HALF_MAX: usize = MAX_PERIOD / 2;
const HALF_MIN: usize = MIN_PERIOD / 2;
const HALF_FRAME: usize = FRAME / 2;
/// Which multiple of a shorter period must also match, by divisor.
const SECOND_CHECK: [usize; 16] = [0, 0, 3, 2, 3, 2, 5, 2, 3, 2, 3, 2, 5, 2, 3, 2];

/// Tracks the pitch from hop to hop.
pub(super) struct PitchFinder {
    last_period: usize,
    last_gain: f32,
    /// History at half the sample rate, with its spectrum flattened.
    half: [f32; HISTORY / 2],
}

impl PitchFinder {
    pub(super) fn new() -> Self {
        Self {
            last_period: 0,
            last_gain: 0.0,
            half: [0.0; HISTORY / 2],
        }
    }

    pub(super) fn reset(&mut self) {
        self.last_period = 0;
        self.last_gain = 0.0;
    }

    /// Returns the pitch period in frames.
    pub(super) fn find(&mut self, history: &[f32; HISTORY]) -> usize {
        halve_and_flatten(history, &mut self.half);
        let coarse = MAX_PERIOD - self.search();
        let (period, gain) = self.remove_doubling(coarse);
        self.last_period = period;
        self.last_gain = gain;
        period
    }

    /// Finds the shift with the best match: roughly first, then finely.
    fn search(&self) -> usize {
        let recent = &self.half[HALF_MAX..];
        let recent_quarter: [f32; FRAME / 4] = std::array::from_fn(|i| recent[2 * i]);
        let all_quarter: [f32; (FRAME + SEARCH) / 4] = std::array::from_fn(|i| self.half[2 * i]);

        let mut rough = [0.0; SEARCH / 4];
        cross_correlate(&recent_quarter, &all_quarter, &mut rough);
        let (first, second) = best_two(&rough, &all_quarter, FRAME / 4);

        let mut fine = [0.0; SEARCH / 2];
        for (i, value) in fine.iter_mut().enumerate() {
            if i.abs_diff(2 * first) <= 2 || i.abs_diff(2 * second) <= 2 {
                *value = dot(recent, &self.half[i..], HALF_FRAME).max(-1.0);
            }
        }
        let (best, _) = best_two(&fine, &self.half, HALF_FRAME);
        if best == 0 || best >= SEARCH / 2 - 1 {
            return 2 * best;
        }
        // The sign is flipped because a larger shift means a shorter period.
        match lean([fine[best - 1], fine[best], fine[best + 1]]) {
            Lean::Later => 2 * best - 1,
            Lean::Earlier => 2 * best + 1,
            Lean::Centre => 2 * best,
        }
    }

    /// Checks whether the true period is a fraction of the one found.
    fn remove_doubling(&self, found: usize) -> (usize, f32) {
        let x = &self.half[..];
        let now = &x[HALF_MAX..];
        let start = (found / 2).min(HALF_MAX - 1);
        let previous = self.last_period / 2;

        let energy_now = dot(now, now, HALF_FRAME);
        let mut energies = [0.0; HALF_MAX + 1];
        energies[0] = energy_now;
        let mut energy = energy_now;
        for (i, slot) in energies.iter_mut().enumerate().skip(1) {
            let (enters, leaves) = (x[HALF_MAX - i], x[HALF_MAX + HALF_FRAME - i]);
            energy += enters * enters - leaves * leaves;
            *slot = energy.max(0.0);
        }
        let match_at = |period: usize| dot(now, &x[HALF_MAX - period..], HALF_FRAME);

        let mut period = start;
        let mut best_match = match_at(start);
        let mut best_energy = energies[start];
        let start_gain = normalised(best_match, energy_now, best_energy);
        let mut gain = start_gain;

        for (k, check) in SECOND_CHECK.iter().enumerate().skip(2) {
            let shorter = (2 * start + k) / (2 * k);
            if shorter < HALF_MIN {
                break;
            }
            let other = if k != 2 {
                (2 * check * start + k) / (2 * k)
            } else if shorter + start > HALF_MAX {
                start
            } else {
                start + shorter
            };
            let shared = (match_at(shorter) + match_at(other)) / 2.0;
            let energy = (energies[shorter] + energies[other]) / 2.0;
            let candidate = normalised(shared, energy_now, energy);
            let continuity = match shorter.abs_diff(previous) {
                0 | 1 => self.last_gain,
                2 if 5 * k * k < start => self.last_gain / 2.0,
                _ => 0.0,
            };
            // Very short periods can match by accident, so they must match better.
            let threshold = if shorter < 3 * HALF_MIN {
                (0.85 * start_gain - continuity).max(0.4)
            } else {
                (0.7 * start_gain - continuity).max(0.3)
            };
            if candidate > threshold {
                best_match = shared;
                best_energy = energy;
                period = shorter;
                gain = candidate;
            }
        }

        let best_match = best_match.max(0.0);
        let ratio = if best_energy <= best_match {
            1.0
        } else {
            best_match / (best_energy + 1.0)
        };
        let period = match lean([match_at(period - 1), match_at(period), match_at(period + 1)]) {
            Lean::Later => 2 * period + 1,
            Lean::Earlier => 2 * period - 1,
            Lean::Centre => 2 * period,
        };
        (period.max(MIN_PERIOD), ratio.min(gain))
    }
}

/// Which neighbour of a peak the true peak leans towards.
enum Lean {
    Earlier,
    Centre,
    Later,
}

fn lean([before, peak, after]: [f32; 3]) -> Lean {
    if after - before > 0.7 * (peak - before) {
        Lean::Later
    } else if before - after > 0.7 * (peak - after) {
        Lean::Earlier
    } else {
        Lean::Centre
    }
}

fn normalised(shared: f32, a: f32, b: f32) -> f32 {
    shared / (1.0 + a * b).sqrt()
}

/// Sum of products of the first `len` values, in four lanes the compiler can
/// turn into vector code.
fn dot(a: &[f32], b: &[f32], len: usize) -> f32 {
    let (a, b) = (&a[..len], &b[..len]);
    let mut lanes = [0.0_f32; 4];
    for (a, b) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        for ((lane, a), b) in lanes.iter_mut().zip(a).zip(b) {
            *lane += a * b;
        }
    }
    let rest = len - len % 4;
    let mut sum = lanes[0] + lanes[1] + lanes[2] + lanes[3];
    for (a, b) in a[rest..].iter().zip(&b[rest..]) {
        sum += a * b;
    }
    sum
}

/// Matches `x` against `y` at every shift that `out` has room for.
fn cross_correlate(x: &[f32], y: &[f32], out: &mut [f32]) {
    let grouped = out.len() - out.len() % 4;
    let (groups, rest) = out.split_at_mut(grouped);
    // Four shifts at once: far fewer passes over `y`.
    for (group, sums) in groups.chunks_exact_mut(4).enumerate() {
        let mut lanes = [0.0_f32; 4];
        for (x, y) in x.iter().zip(y[4 * group..].windows(4)) {
            for (lane, y) in lanes.iter_mut().zip(y) {
                *lane += x * y;
            }
        }
        sums.copy_from_slice(&lanes);
    }
    for (shift, sum) in rest.iter_mut().enumerate() {
        *sum = x
            .iter()
            .zip(&y[grouped + shift..])
            .map(|(x, y)| x * y)
            .sum();
    }
}

/// The two shifts with the best match for their loudness.
fn best_two(matches: &[f32], y: &[f32], len: usize) -> (usize, usize) {
    #[derive(Clone, Copy)]
    struct Best {
        score: f32,
        energy: f32,
        shift: usize,
    }
    let empty = |shift| Best {
        score: -1.0,
        energy: 0.0,
        shift,
    };
    let (mut first, mut second) = (empty(0), empty(1));
    let mut energy = 1.0;
    for y in &y[..len] {
        energy += y * y;
    }
    for (shift, &value) in matches.iter().enumerate() {
        let score = value * value;
        // Compares score / energy without dividing.
        let beats = |best: Best| score * best.energy > best.score * energy;
        if value > 0.0 && beats(second) {
            let found = Best {
                score,
                energy,
                shift,
            };
            if beats(first) {
                second = first;
                first = found;
            } else {
                second = found;
            }
        }
        energy += y[shift + len] * y[shift + len] - y[shift] * y[shift];
        energy = energy.max(1.0);
    }
    (first.shift, second.shift)
}

/// Halves the sample rate and evens out the spectrum, so that the pitch stands
/// out from the shape of the voice.
fn halve_and_flatten(x: &[f32; HISTORY], half: &mut [f32; HISTORY / 2]) {
    half[0] = (x[1] / 2.0 + x[0]) / 2.0;
    for i in 1..half.len() {
        half[i] = ((x[2 * i - 1] + x[2 * i + 1]) / 2.0 + x[2 * i]) / 2.0;
    }

    let mut correlation = autocorrelate(half);
    // Assumes a noise floor at -40 dB.
    correlation[0] *= 1.0001;
    for (i, value) in correlation.iter_mut().enumerate().skip(1) {
        let lag = 0.008 * i as f32;
        *value -= *value * lag * lag;
    }

    let mut a = predictor(&correlation);
    let mut fade = 1.0;
    for value in &mut a {
        fade *= 0.9;
        *value *= fade;
    }
    let filter = [
        a[0] + 0.8,
        a[1] + 0.8 * a[0],
        a[2] + 0.8 * a[1],
        a[3] + 0.8 * a[2],
        0.8 * a[3],
    ];
    let mut past = [0.0; 5];
    for value in half.iter_mut() {
        let input = *value;
        for (gain, old) in filter.iter().zip(&past) {
            *value += gain * old;
        }
        past = [input, past[0], past[1], past[2], past[3]];
    }
}

fn autocorrelate(x: &[f32]) -> [f32; 5] {
    let mut out = [0.0; 5];
    let shared = x.len() - (out.len() - 1);
    cross_correlate(&x[..shared], x, &mut out);
    for (lag, value) in out.iter_mut().enumerate() {
        let mut rest = 0.0;
        for i in lag + shared..x.len() {
            rest += x[i] * x[i - lag];
        }
        *value += rest;
    }
    out
}

/// Fits a filter that predicts each value from the four before it.
fn predictor(correlation: &[f32; 5]) -> [f32; 4] {
    let mut out = [0.0_f32; 4];
    let mut error = correlation[0];
    if error == 0.0 {
        return out;
    }
    for i in 0..out.len() {
        let mut sum = 0.0;
        for j in 0..i {
            sum += out[j] * correlation[i - j];
        }
        sum += correlation[i + 1];
        let reflection = -sum / error;
        out[i] = reflection;
        for j in 0..i.div_ceil(2) {
            let (low, high) = (out[j], out[i - 1 - j]);
            out[j] = low + reflection * high;
            out[i - 1 - j] = high + reflection * low;
        }
        error -= reflection * reflection * error;
        // 30 dB of gain is enough.
        if error < 0.001 * correlation[0] {
            break;
        }
    }
    out
}
