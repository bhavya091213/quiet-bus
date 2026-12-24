//! Reads the process loopback levels.

/// Below this, a recording counts as silent.
const SILENT_DB: f64 = -90.0;
/// The source must stay this steady for a comparison to mean anything.
const STEADY_DB: f64 = 3.0;
/// How far below the whole device an app may be before it counts as missing.
const MISSING_DB: f64 = 30.0;

/// Levels at one volume setting, `None` for exact silence.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub label: String,
    /// Share of the user's own volume, 0 when muted, `None` when left alone.
    pub volume: Option<f32>,
    pub process_db: Option<f64>,
    /// Everything the output device played, the app included.
    pub device_db: Option<f64>,
}

/// Whether process loopback hears the app at all, from the first step.
pub fn hears(steps: &[Step]) -> &'static str {
    let Some(first) = steps.first() else {
        return "not measured";
    };
    match (heard(first.process_db), heard(first.device_db)) {
        (Some(app), Some(device)) if app < device - MISSING_DB => {
            "near silence, while the device was playing"
        }
        (Some(_), _) => "yes",
        (None, Some(_)) => "no, silence while the device was playing",
        (None, None) => "unclear, nothing was playing",
    }
}

/// Whether the copy is taken before or after the app's volume.
pub fn volume_order(steps: &[Step]) -> &'static str {
    const UNSTEADY: &str = "unclear, the app did not play steadily";
    let full = |s: &&Step| s.volume == Some(1.0);
    let (Some(first), Some(last)) = (steps.iter().find(full), steps.iter().rev().find(full)) else {
        return "not measured";
    };
    let (Some(before), Some(after)) = (heard(first.process_db), heard(last.process_db)) else {
        return UNSTEADY;
    };
    if (before - after).abs() > STEADY_DB {
        return UNSTEADY;
    }
    let lowered = steps
        .iter()
        .filter(|s| s.volume.is_some_and(|v| v > 0.0 && v < 1.0))
        .map(|s| {
            let expected = -20.0 * f64::from(s.volume.unwrap_or(1.0)).log10();
            heard(s.process_db).map_or(1.0, |db| (before - db) / expected)
        })
        .collect::<Vec<_>>();
    if lowered.is_empty() {
        "not measured"
    } else if lowered.iter().all(|share| *share > 0.75) {
        "after, the copy follows the volume"
    } else if lowered.iter().all(|share| *share < 0.25) {
        "before, the copy ignores the volume"
    } else {
        "unclear, the levels do not fit either answer"
    }
}

/// Whether a muted app can still be captured.
pub fn mute(steps: &[Step]) -> &'static str {
    match steps.iter().find(|s| s.label == MUTED) {
        None => "not measured",
        Some(step) if heard(step.process_db).is_none() => "a muted app is silent in the copy",
        Some(_) => "a muted app can still be heard in the copy",
    }
}

/// Label of the muted step.
pub const MUTED: &str = "muted";

fn heard(level: Option<f64>) -> Option<f64> {
    level.filter(|db| *db > SILENT_DB)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(process: [Option<f64>; 5]) -> Vec<Step> {
        let volumes = [
            ("100%", 1.0),
            ("50%", 0.5),
            ("25%", 0.25),
            (MUTED, 0.0),
            ("100%", 1.0),
        ];
        volumes
            .iter()
            .zip(process)
            .map(|((label, volume), process_db)| Step {
                label: (*label).into(),
                volume: Some(*volume),
                process_db,
                device_db: Some(-30.0),
            })
            .collect()
    }

    #[test]
    fn recognises_a_copy_after_the_volume() {
        let after = steps([Some(-40.0), Some(-46.0), Some(-52.1), None, Some(-40.2)]);
        assert!(volume_order(&after).starts_with("after"));
        assert!(mute(&after).contains("silent"));
        assert_eq!(hears(&after), "yes");
    }

    #[test]
    fn recognises_a_copy_before_the_volume() {
        let before = steps([Some(-40.0); 5]);
        assert!(volume_order(&before).starts_with("before"));
        assert!(mute(&before).contains("still"));
    }

    #[test]
    fn does_not_guess() {
        let fading = steps([Some(-40.0), Some(-46.0), Some(-52.0), None, Some(-60.0)]);
        assert!(volume_order(&fading).starts_with("unclear"));
        let odd = steps([Some(-40.0), Some(-43.0), Some(-46.0), None, Some(-40.0)]);
        assert!(volume_order(&odd).starts_with("unclear"));
        assert_eq!(volume_order(&odd[1..3]), "not measured");
        assert_eq!(hears(&[]), "not measured");
    }

    #[test]
    fn notices_missing_call_audio() {
        assert!(hears(&steps([Some(-75.0); 5])).starts_with("near silence"));
        assert!(hears(&steps([None; 5])).starts_with("no,"));
    }
}
