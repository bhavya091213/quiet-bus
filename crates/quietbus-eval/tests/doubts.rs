//! Results that look like a score but are not one must say so.
#![allow(clippy::unwrap_used)]

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use quietbus_eval::{
    compare_table, evaluate, scene_report, white, Choice, Evaluation, NoiseKind, Pace, Scene,
    SceneOptions, Setup, Started, Subject,
};

const SETUP: Setup = Setup {
    sample_rate: 48_000,
    max_block: 128,
};

/// Passes audio through `late` frames after it came in, promising no delay.
/// From frame `opens` on, quiet blocks drop by 10 dB.
struct Gate {
    line: Vec<f32>,
    position: usize,
    seen: usize,
    opens: usize,
}

fn gate(late: usize, opens: usize) -> Started {
    Started::new(Gate {
        line: vec![0.0; late],
        position: 0,
        seen: 0,
        opens,
    })
}

impl Denoiser for Gate {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        let power = input.iter().map(|s| s * s).sum::<f32>() / input.len() as f32;
        let quiet = self.seen >= self.opens && power < 0.015 * 0.015;
        self.seen += input.len();
        for (x, y) in input.iter().zip(output) {
            *y = if quiet { x * 0.316_23 } else { *x };
            if !self.line.is_empty() {
                std::mem::swap(y, &mut self.line[self.position]);
                self.position = (self.position + 1) % self.line.len();
            }
        }
        Ok(())
    }
    fn latency_frames(&self) -> usize {
        0
    }
    fn sample_rate(&self) -> f32 {
        48_000.0
    }
    fn reset(&mut self) {}
}

const LEARNS: Choice = Choice::new("learns", Pace::Fast, |_| Ok(gate(0, 192_000)));
const VERY_LATE: Choice = Choice::new("late", Pace::Fast, |_| Ok(gate(19_200, usize::MAX)));
const REFUSES: Choice = Choice::new("refuses", Pace::Fast, |_| {
    Ok(gate(0, usize::MAX).with_status(|| Some("room not learned: unsteady".into())))
});

fn measure(scene: &Scene, choice: Choice) -> Evaluation {
    evaluate(scene, Subject::denoiser(choice, SETUP).unwrap())
}

fn scene(kind: NoiseKind) -> Scene {
    Scene::generate(kind, SceneOptions::default(), None).unwrap()
}

#[test]
fn the_seconds_spent_learning_do_not_count_in_a_recording() {
    // The opening is the quietest part, as it often is before someone speaks.
    let mut noisy = scene(NoiseKind::Fan).noisy;
    noisy[..240_000].iter_mut().for_each(|s| *s *= 0.5);
    let recording = Scene::from_recording(noisy, 48_000).unwrap();
    let cut = measure(&recording, LEARNS).scores.cut_in_pauses_db.unwrap();
    assert!((cut - 10.0).abs() < 0.5, "{cut}");
}

#[test]
fn an_unknown_delay_casts_doubt_on_the_scores() {
    let result = measure(&scene(NoiseKind::Fan), VERY_LATE);
    assert_eq!(result.measured_delay, None);
    let report = scene_report(&result);
    assert!(report.contains("? / 0.0 !"), "{report}");
    assert!(report.contains("No delay was found"), "{report}");
    let cut = format!("{:.1}?", result.scores.cut_in_pauses_db.unwrap());

    // A later scene with a matching delay must not hide it.
    let mut fine = result.clone();
    fine.measured_delay = Some(0);
    let table = compare_table(&[("late".into(), Ok(vec![result, fine]))]);
    let row = table.lines().nth(1).unwrap();
    assert!(row.contains("? / 0.0 !") && row.contains(&cut), "{row}");
}

#[test]
fn a_denoiser_that_gave_up_says_why() {
    let result = measure(&scene(NoiseKind::Keyboard), REFUSES);
    assert!(scene_report(&result).contains("room not learned: unsteady"));
    let table = compare_table(&[("refuses".into(), Ok(vec![result]))]);
    assert!(table.lines().nth(1).unwrap().contains(" 0.0*"), "{table}");
    assert!(table.contains("* refuses on keyboard: room not learned: unsteady"));

    let strip = Subject::strip(REFUSES, SETUP, quietbus_dsp::StripSettings::default());
    let result = evaluate(&scene(NoiseKind::Fan), strip.unwrap());
    assert!(result.note.is_some());
}

#[test]
fn a_voice_without_pauses_has_no_pop_level() {
    let endless: Vec<f32> = white(240_000, 3).iter().map(|s| s * 0.3).collect();
    let options = SceneOptions::default();
    let scene = Scene::generate(NoiseKind::Pops, options, Some(&endless)).unwrap();
    let result = measure(&scene, LEARNS);
    assert_eq!(result.peak_db, None);
    let report = scene_report(&result);
    assert!(report.contains("no room for pops"), "{report}");
    let table = compare_table(&[("learns".into(), Ok(vec![result]))]);
    assert!(table.lines().nth(1).unwrap().contains("n/a"), "{table}");
    assert!(table.contains("no room for pops") && !table.contains("Pops went in"));
}
