//! Finds clicks and delays in recordings.

use crate::recording::Recording;

/// About -34 dBFS: easy to find in a digital cable, quiet if anyone hears it.
pub const CLICK_LEVEL: f32 = 0.02;
pub const CLICK_MS: f64 = 1.0;
pub const CLICK_GAP_MS: f64 = 250.0;
const SEARCH_RATE: f64 = 48_000.0;
const TEMPLATE_MS: f64 = 20.0;
const LEAD_MS: f64 = 5.0;
const CLAP_WINDOW_MS: f64 = 1_500.0;
/// A clap must stand this far above the average level.
const CLAP_CREST: f32 = 6.0;
/// Effects change the sound, so the match does not have to be perfect.
const MIN_LIKENESS: f64 = 0.5;

/// Root mean square level in dBFS, `None` for no audio or exact silence.
pub fn level_db(samples: &[f32]) -> Option<f64> {
    let power = samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
    (power > 0.0).then(|| 10.0 * (power / samples.len() as f64).log10())
}

pub fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |top, s| top.max(s.abs()))
}

/// Smallest, middle and largest of several results.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    pub min: f64,
    pub median: f64,
    pub max: f64,
    pub count: usize,
}

pub fn spread(values: &[f64]) -> Option<Spread> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(Spread {
        min: *sorted.first()?,
        median: *sorted.get(sorted.len() / 2)?,
        max: *sorted.last()?,
        count: sorted.len(),
    })
}

/// A click that was played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Click {
    /// When it was handed to Windows, on the program's own clock.
    pub written_ms: f64,
    /// When the device played it, on the system's counter.
    pub played_ms: Option<f64>,
}

/// Delays of the clicks that came back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClickDelays {
    /// From handing it to Windows to getting it back.
    pub write_to_read: Vec<f64>,
    /// From the device playing it to the device recording it.
    pub device: Vec<f64>,
}

/// Matches clicks with what the cable delivered. Each click must come back before
/// the next one is played, or nobody could tell which click a sound belongs to.
pub fn click_delays(clicks: &[Click], cable: &Recording) -> Result<ClickDelays, String> {
    let first = clicks.first().ok_or("no click was played")?.written_ms;
    let quiet = (0..cable.samples.len())
        .take_while(|&frame| cable.arrived_at_ms(frame).is_some_and(|t| t < first))
        .count();
    let floor = peak(&cable.samples[..quiet]);
    if floor > CLICK_LEVEL / 4.0 {
        return Err("something else is playing into the cable; stop it and try again".into());
    }
    let threshold = (floor * 4.0).max(CLICK_LEVEL / 20.0);
    let arrivals: Vec<(usize, f64)> = onsets(cable, quiet, threshold)
        .into_iter()
        .filter_map(|frame| Some((frame, cable.arrived_at_ms(frame)?)))
        .collect();
    let mut matched = 0;
    let mut delays = ClickDelays::default();
    for click in clicks {
        let window = click.written_ms..click.written_ms + CLICK_GAP_MS;
        let found = arrivals.iter().find(|(_, at)| window.contains(at));
        let Some(&(frame, arrived)) = found else {
            continue;
        };
        matched += 1;
        delays.write_to_read.push(arrived - click.written_ms);
        if let (Some(played), Some(recorded)) = (click.played_ms, cable.recorded_at_ms(frame)) {
            delays.device.push(recorded - played);
        }
    }
    // With a longer delay, at least one click comes back after the last window.
    if matched != arrivals.len() {
        return Err(format!(
            "the sounds do not match the clicks; the cable delays them by {CLICK_GAP_MS} ms \
             or more, or something else is playing into it"
        ));
    }
    Ok(delays)
}

fn onsets(recording: &Recording, from: usize, threshold: f32) -> Vec<usize> {
    let pause = (CLICK_GAP_MS / 2.0 * recording.rate / 1_000.0) as usize;
    let mut found: Vec<usize> = Vec::new();
    for (frame, sample) in recording.samples.iter().enumerate().skip(from) {
        let rested = found.last().is_none_or(|last| frame - last > pause);
        if rested && sample.abs() >= threshold {
            found.push(frame);
        }
    }
    found
}

/// Finds claps in `source` and how much later each one is in `delayed`.
pub fn clap_delays(source: &Recording, delayed: &Recording, longest_ms: f64) -> Vec<f64> {
    let window = (CLAP_WINDOW_MS * source.rate / 1_000.0) as usize;
    source
        .samples
        .chunks(window.max(1))
        .enumerate()
        .filter_map(|(index, chunk)| {
            let top = peak(chunk);
            let average = level_db(chunk).map(|db| 10_f32.powf(db as f32 / 20.0))?;
            if top < average * CLAP_CREST {
                return None;
            }
            let offset = chunk.iter().position(|s| s.abs() >= top / 2.0)?;
            let start = source.recorded_at_ms(index * window + offset)? - LEAD_MS;
            best_lag(source, delayed, start, longest_ms)
        })
        .collect()
}

fn best_lag(source: &Recording, delayed: &Recording, start: f64, longest_ms: f64) -> Option<f64> {
    let step = 1_000.0 / SEARCH_RATE;
    let read = |from: &Recording, count: usize| -> Vec<f64> {
        (0..count)
            .map(|i| f64::from(from.at(start + i as f64 * step)))
            .collect()
    };
    let length = (TEMPLATE_MS / step) as usize;
    let template = read(source, length);
    let search = read(delayed, length + (longest_ms / step) as usize);
    let energy = |x: &[f64]| x.iter().map(|v| v * v).sum::<f64>();
    let own = energy(&template);
    let (lag, likeness) = search
        .windows(length)
        .map(|part| {
            let product: f64 = part.iter().zip(&template).map(|(a, b)| a * b).sum();
            product.abs() / (own * energy(part)).sqrt().max(f64::MIN_POSITIVE)
        })
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (likeness >= MIN_LIKENESS).then_some(lag as f64 * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    /// Packets of 10 ms that arrive 10 ms after their first frame.
    fn record(samples: &[f32], recorded_offset_ms: f64) -> Recording {
        let mut recording = Recording::with_room(RATE, samples.len() as f64 / RATE + 1.0);
        for (i, part) in samples.chunks(480).enumerate() {
            let time = i as f64 * 10.0;
            assert!(recording.push(
                Some(recorded_offset_ms + time),
                time + 10.0,
                part.iter().copied()
            ));
        }
        recording
    }

    fn noise(count: usize, level: f32) -> Vec<f32> {
        let mut state = 1_u32;
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as f32 / u32::MAX as f32 - 0.5) * 2.0 * level
            })
            .collect()
    }

    #[test]
    fn measures_levels() {
        let half = level_db(&[0.5, -0.5]).unwrap_or(0.0);
        assert!((half + 6.02).abs() < 0.01);
        assert_eq!(level_db(&[0.0; 4]), None);
        assert_eq!(level_db(&[]), None);
    }

    #[test]
    fn finds_the_middle_result() {
        let result = spread(&[9.0, 1.0, 5.0]).map(|s| (s.min, s.median, s.max));
        assert_eq!(result, Some((1.0, 5.0, 9.0)));
        assert_eq!(spread(&[]), None);
    }

    #[test]
    fn measures_a_click_on_both_clocks() {
        let mut samples = vec![0.0; 48_000];
        // Recorded 520 ms in, so it arrives with the packet read at 530 ms.
        samples[24_960..25_008].fill(CLICK_LEVEL);
        let cable = record(&samples, 7_000.0);
        let clicks = [Click {
            written_ms: 512.0,
            played_ms: Some(7_515.0),
        }];
        let delays = click_delays(&clicks, &cable).unwrap_or_default();
        assert_eq!(delays.write_to_read, [18.0]);
        assert!((delays.device[0] - 5.0).abs() < 0.001);
    }

    #[test]
    fn reports_a_cable_that_is_in_use() {
        let cable = record(&noise(48_000, 0.1), 0.0);
        let click = Click {
            written_ms: 500.0,
            played_ms: None,
        };
        assert!(click_delays(&[click], &cable).is_err());
        assert!(click_delays(&[], &cable).is_err());
    }

    #[test]
    fn a_lost_click_is_not_a_result() {
        let click = Click {
            written_ms: 500.0,
            played_ms: Some(1.0),
        };
        let cable = record(&vec![0.0; 48_000], 0.0);
        assert_eq!(click_delays(&[click], &cable), Ok(ClickDelays::default()));
    }

    /// Five clicks at the usual distance, heard after `delay_ms`.
    fn five_clicks(delay_ms: f64) -> Result<ClickDelays, String> {
        let written = |n: usize| 505.0 + n as f64 * CLICK_GAP_MS;
        let mut samples = vec![0.0; 144_000];
        for n in 0..5 {
            // Half a packet of 10 ms passes before the frame arrives.
            let frame = ((written(n) + delay_ms - 5.0) * RATE / 1_000.0) as usize;
            samples[frame..frame + 48].fill(CLICK_LEVEL);
        }
        let clicks: Vec<Click> = (0..5)
            .map(|n| Click {
                written_ms: written(n),
                played_ms: None,
            })
            .collect();
        click_delays(&clicks, &record(&samples, 0.0))
    }

    #[test]
    fn never_credits_a_late_click_to_the_next_one() {
        for delay in [20.0, 200.0] {
            let found = five_clicks(delay).unwrap_or_default().write_to_read;
            assert_eq!(found.len(), 5, "{delay}");
            assert!(found.iter().all(|ms| (ms - delay).abs() <= 10.0));
        }
        for delay in [260.0, 400.0, 750.0, 1_100.0] {
            assert!(five_clicks(delay).is_err(), "{delay}");
        }
    }

    #[test]
    fn finds_the_delay_of_a_clap_after_processing() {
        let mut mic = noise(96_000, 0.001);
        for (sample, burst) in mic[30_000..30_480].iter_mut().zip(noise(480, 0.5)) {
            *sample = burst;
        }
        // 12.5 ms later, inverted and quieter.
        let mut cable = vec![0.0; 600];
        cable.extend(mic.iter().map(|s| s * -0.3));
        let delays = clap_delays(&record(&mic, 50.0), &record(&cable, 50.0), 100.0);
        assert_eq!(delays.len(), 1, "{delays:?}");
        assert!((delays[0] - 12.5).abs() < 0.05, "{delays:?}");
    }

    #[test]
    fn steady_noise_is_not_a_clap() {
        let hum = record(&noise(96_000, 0.1), 0.0);
        assert!(clap_delays(&hum, &hum, 100.0).is_empty());
    }
}
