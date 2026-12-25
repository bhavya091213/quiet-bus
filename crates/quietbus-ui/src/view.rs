//! Turns the mixer's state into what the window shows. Draws nothing itself.

use quietbus_core::denoise::NeuralModel;
use quietbus_core::platform::StreamStats;
use slint::{ModelRc, SharedString, VecModel};

use crate::generated::{ChoiceView, KnobView, StripView};
use crate::mixer::{App, Condition, Mixer};
use crate::noise::{delay_in_words, frames_to_ms, included_models, Preset, RoomSample, COMPUTE};
use crate::strip::{decibels, Effect, Strip, KNOBS};

/// Key of the mic strip. Apps follow it in the order they were first seen.
pub const MIC_KEY: i32 = 0;

/// Place in [`Mixer::apps`] for a strip key.
pub fn app_index(key: i32) -> Option<usize> {
    usize::try_from(key).ok()?.checked_sub(1)
}

fn strip_view(key: i32, name: &str, note: &str, problem: String, strip: &Strip) -> StripView {
    StripView {
        key,
        name: name.into(),
        note: note.into(),
        problem: problem.into(),
        send_to: SharedString::default(),
        volume: strip.volume(),
        volume_text: format!("{} dB", decibels(strip.settings().output_gain_db)).into(),
        muted: strip.is_muted(),
        eq: strip.is_on(Effect::Eq),
        deesser: strip.is_on(Effect::DeEsser),
        compressor: strip.is_on(Effect::Compressor),
        limiter: strip.is_on(Effect::PopLimiter),
    }
}

fn problem(condition: Condition) -> String {
    match condition {
        Condition::Problem(text) => text,
        _ => String::new(),
    }
}

pub fn mic(mixer: &Mixer) -> StripView {
    let problem = problem(mixer.mic_condition());
    strip_view(MIC_KEY, "You", "", problem, &mixer.mic.strip)
}

/// What to do next with the mic.
pub fn mic_advice(mixer: &Mixer) -> String {
    match (mixer.mic_condition(), mixer.virtual_mic_name()) {
        (Condition::Running, Some(name)) => format!("Pick {name} as the mic in your call or game."),
        (Condition::Starting, _) => "Waiting for the microphone.".into(),
        _ => "Your mic is not being sent.".into(),
    }
}

fn app(mixer: &Mixer, index: usize, app: &App) -> StripView {
    let condition = mixer.app_condition(app);
    let note = match (&condition, app.app.is_playing) {
        (Condition::Running, true) => "Mixed by Quietbus",
        (_, true) => "Playing",
        (_, false) => "Silent",
    };
    let key = i32::try_from(index + 1).unwrap_or(i32::MAX);
    StripView {
        send_to: mixer.cable_needed(app).unwrap_or_default().into(),
        ..strip_view(key, &app.app.name, note, problem(condition), &app.strip)
    }
}

/// Strips of the apps that run now.
pub fn apps(mixer: &Mixer) -> Vec<StripView> {
    let all = mixer.apps.iter().enumerate();
    all.filter(|(_, a)| a.is_present)
        .map(|(index, a)| app(mixer, index, a))
        .collect()
}

/// The strip with this key, or the mic when its app has quit.
pub fn adjusted(mixer: &Mixer, key: i32) -> (StripView, &Strip) {
    let found = app_index(key).and_then(|i| Some((i, mixer.apps.get(i)?)));
    match found.filter(|(_, a)| a.is_present) {
        Some((i, a)) => (app(mixer, i, a), &a.strip),
        None => (mic(mixer), &mixer.mic.strip),
    }
}

pub fn knobs(strip: &Strip) -> Vec<KnobView> {
    let settings = strip.settings();
    let views = KNOBS.iter().zip(0..).map(|(knob, number)| KnobView {
        number,
        effect: knob.effect as i32,
        label: knob.label.into(),
        value: knob.text(settings).into(),
        position: knob.position(settings),
        centre: knob.centre(),
    });
    views.collect()
}

pub fn presets(mixer: &Mixer) -> Vec<ChoiceView> {
    let now = mixer.mic.noise;
    let views = Preset::ALL.map(|preset| {
        let applied = preset.apply(now, mixer.noise_library());
        ChoiceView {
            label: preset.name().into(),
            selected: applied == Some(now),
            enabled: applied.is_some(),
            ..ChoiceView::default()
        }
    });
    views.into()
}

pub fn models(mixer: &Mixer) -> Vec<ChoiceView> {
    let library = mixer.noise_library();
    let rows = included_models(library).into_iter();
    rows.map(|(model, label, note)| {
        let frames = library.latency_frames(model).unwrap_or(0);
        let detail = match frames {
            0 => "No delay".into(),
            frames => format!("+{:.0} ms", frames_to_ms(frames)),
        };
        ChoiceView {
            label: label.into(),
            note: note.into(),
            detail: detail.into(),
            selected: mixer.mic.noise.model == model,
            enabled: true,
        }
    })
    .collect()
}

pub fn compute(mixer: &Mixer) -> Vec<ChoiceView> {
    let accelerator = mixer.noise_library().has_accelerator();
    let views = COMPUTE.map(|(target, label)| ChoiceView {
        label: label.into(),
        selected: mixer.mic.noise.compute == target,
        enabled: accelerator || target != quietbus_core::denoise::ComputeTarget::Accelerator,
        ..ChoiceView::default()
    });
    views.into()
}

/// What the chosen noise removal means for the delay.
pub fn noise_delay(mixer: &Mixer) -> String {
    let frames = mixer.noise_library().latency_frames(mixer.mic.noise.model);
    delay_in_words(frames_to_ms(frames.unwrap_or(0)))
}

pub fn model_on(mixer: &Mixer) -> bool {
    mixer.mic.noise.model != NeuralModel::None
}

/// Button text, whether it can be pressed, and the note beside it.
pub fn room(mixer: &Mixer) -> (&'static str, bool, String) {
    let running = mixer.mic_condition() == Condition::Running;
    let sample = mixer.noise_library().room_sample();
    match sample {
        RoomSample::Listening(done) => (
            "Listening",
            false,
            format!("Stay quiet. {:.0}% done.", done * 100.0),
        ),
        _ if !running => ("Sample my room", false, "Turn on Send my mic first.".into()),
        RoomSample::Missing => (
            "Sample my room",
            true,
            "Learns your fan and AC. Stay quiet.".into(),
        ),
        RoomSample::Ready => ("Sample again", true, "Your room is sampled.".into()),
    }
}

pub fn delay(stats: Option<StreamStats>) -> String {
    stats.map_or("Mic is off".into(), |s| {
        format!("{:.0} ms from your mic to the call", s.latency_ms)
    })
}

/// Delay of what the user hears. Empty while no app is mixed.
pub fn app_delay(stats: Option<StreamStats>) -> String {
    stats.map_or(String::new(), |s| {
        format!("You hear apps {:.0} ms late", s.latency_ms)
    })
}

/// Trouble someone would hear, most useful first. Counts the mic and the apps.
pub fn dropouts(
    mic: Option<StreamStats>,
    apps: Option<StreamStats>,
    noise_is_late: bool,
) -> String {
    if noise_is_late {
        return "Noise removal cannot keep up. Pick a lighter model.".into();
    }
    let running = [mic, apps].into_iter().flatten();
    match running.map(|s| s.dropouts).reduce(|a, b| a + b) {
        None => String::new(),
        Some(0) => "No dropouts".into(),
        Some(1) => "1 dropout".into(),
        Some(n) => format!("{n} dropouts"),
    }
}

pub fn cpu(share: Option<f32>) -> String {
    share.map_or("Measuring CPU".into(), |share| {
        format!("{share:.1}% of this computer's CPU")
    })
}

pub fn strings(values: impl Iterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from_iter(values.map(SharedString::from)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeNoise, FakePlatform};
    use std::sync::Arc;

    fn mixer() -> Mixer {
        let platform = Box::new(FakePlatform::default());
        Mixer::new(platform, Arc::new(FakeNoise::default()))
    }

    #[test]
    fn the_room_can_only_be_sampled_while_the_mic_runs() {
        let mut mixer = mixer();
        assert!(!room(&mixer).1);
        mixer.set_mic_on(true);
        assert!(room(&mixer).1);
        mixer.noise_library().sample_room();
        assert!(room(&mixer).2.starts_with("Stay quiet"));
    }

    #[test]
    fn models_missing_from_the_build_are_not_listed() {
        let models = models(&mixer());
        assert_eq!(models[1].detail, "+20 ms");
        assert!(models.iter().all(|m| m.enabled));
        assert!(models.iter().all(|m| m.label != "DPDFNet-8"));
    }

    #[test]
    fn adjusting_falls_back_to_the_mic_when_an_app_quits() {
        let mut mixer = mixer();
        assert_eq!(adjusted(&mixer, 1).0.name, "Discord");
        mixer.apps[0].is_present = false;
        assert_eq!(adjusted(&mixer, 1).0.key, MIC_KEY);
    }

    #[test]
    fn app_dropouts_count_also_while_the_mic_is_off() {
        let lossy = StreamStats {
            dropouts: 2,
            latency_ms: 12.0,
        };
        assert_eq!(dropouts(None, Some(lossy), false), "2 dropouts");
        assert_eq!(dropouts(Some(lossy), Some(lossy), false), "4 dropouts");
        assert_eq!(dropouts(None, None, false), "");
        assert_eq!(app_delay(Some(lossy)), "You hear apps 12 ms late");
    }

    #[test]
    fn slow_noise_removal_is_the_first_thing_to_report() {
        let stats = StreamStats {
            dropouts: 3,
            latency_ms: 8.4,
        };
        assert_eq!(dropouts(Some(stats), None, false), "3 dropouts");
        assert!(dropouts(Some(stats), None, true).contains("lighter model"));
        assert_eq!(delay(Some(stats)), "8 ms from your mic to the call");
    }
}
