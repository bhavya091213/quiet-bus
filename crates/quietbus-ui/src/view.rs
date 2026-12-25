//! Turns the mixer's state into what the window shows. Draws nothing itself.

use quietbus_core::denoise::{ComputeTarget, NeuralModel};
use quietbus_core::platform::OutputTarget;
use quietbus_mixer::{
    AppSnapshot, Condition, MicSnapshot, Preset, Room, Snapshot, StripConfig, StripId, StripLine,
    StripSnapshot,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::engine::{Levels, State};
use crate::generated::{ChoiceView, KnobView, StripView};
use crate::noise::{delay_in_words, frames_to_ms, COMPUTE, MODELS};
use crate::strip::{decibels, Controls, Effect, KNOBS};

/// Key of the mic strip. An app's key is its number plus one.
pub const MIC_KEY: i32 = 0;
/// First line of the output list.
pub const FOLLOW_SYSTEM: &str = "System output";
/// First line of the microphone list.
pub const FOLLOW_SYSTEM_MIC: &str = "System microphone";

/// Presses on a main switch the mixer has not confirmed yet. Until it does,
/// nothing may be shown as off. Mute needs no confirmation: it works at once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pending {
    /// The mic was asked to go on or off.
    pub mic: Option<bool>,
    /// App mixing was asked to go on or off.
    pub apps: Option<bool>,
}

/// What a main switch shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// Working, or not yet confirmed as off.
    pub is_lit: bool,
    /// On, but nothing comes through yet.
    pub is_armed: bool,
}

pub fn switch(is_on: bool, has_problem: bool, pending: Option<bool>) -> Switch {
    let is_lit = pending == Some(false) || (pending.is_none() && is_on && !has_problem);
    Switch {
        is_lit,
        is_armed: !is_lit && (is_on || pending == Some(true)),
    }
}

/// Where a press on a main switch leads. Whatever is on, or may be about to
/// be, goes off.
pub fn pressed(is_on: bool, pending: Option<bool>) -> bool {
    !is_on && pending.is_none()
}

pub fn app_key(number: usize) -> i32 {
    i32::try_from(number + 1).unwrap_or(i32::MAX)
}

/// The mixer's name for a strip key. `None` when that app has quit.
pub fn strip_id(snapshot: &Snapshot, key: i32) -> Option<StripId> {
    if key == MIC_KEY {
        return Some(StripId::Mic);
    }
    let app = snapshot.apps.iter().find(|a| app_key(a.number) == key)?;
    Some(StripId::App(app.id.clone()))
}

/// The settings behind a strip key, to edit the window's own copy.
pub fn config_mut(snapshot: &mut Snapshot, key: i32) -> Option<&mut StripConfig> {
    if key == MIC_KEY {
        return Some(&mut snapshot.mic.strip.config);
    }
    let mut apps = snapshot.apps.iter_mut();
    let app = apps.find(|a| app_key(a.number) == key)?;
    Some(&mut app.strip.config)
}

/// The direct line to the audio behind a strip key.
pub fn line(snapshot: &Snapshot, key: i32) -> Option<&StripLine> {
    if key == MIC_KEY {
        return Some(&snapshot.mic.strip.line);
    }
    let app = snapshot.apps.iter().find(|a| app_key(a.number) == key)?;
    Some(&app.strip.line)
}

/// Levels as the audio threads last left them, without asking the mixer.
pub fn levels(snapshot: &Snapshot) -> Levels {
    let apps = snapshot.apps.iter();
    Levels {
        mic: snapshot.mic.strip.line.level(),
        apps: apps.map(|a| (a.number, a.strip.line.level())).collect(),
    }
}

fn strip_view(key: i32, name: &str, note: &str, strip: &StripSnapshot) -> StripView {
    let config = &strip.config;
    let problem = match &strip.condition {
        Condition::Problem(text) => text.as_str(),
        _ => "",
    };
    StripView {
        key,
        name: name.into(),
        note: note.into(),
        problem: problem.into(),
        volume: config.volume(),
        volume_text: format!("{} dB", decibels(config.sound.output_gain_db)).into(),
        muted: config.is_muted(),
        eq: config.is_on(Effect::Eq),
        deesser: config.is_on(Effect::DeEsser),
        compressor: config.is_on(Effect::Compressor),
        limiter: config.is_on(Effect::PopLimiter),
        // The window adds the plugins, which the mixer thread cannot see.
        ..StripView::default()
    }
}

pub fn mic(mic: &MicSnapshot) -> StripView {
    strip_view(MIC_KEY, "You", "", &mic.strip)
}

/// What to do next with the mic.
pub fn mic_advice(mic: &MicSnapshot, pending: &Pending) -> String {
    match pending.mic {
        Some(false) => return "Turning off. Calls no longer hear you.".into(),
        Some(true) => return "Turning on.".into(),
        None => {}
    }
    match (&mic.strip.condition, &mic.virtual_mic) {
        (Condition::Running, Some(name)) => format!("Pick {name} as the mic in your call or game."),
        (Condition::Starting, _) => "Waiting for the microphone.".into(),
        (_, None) => "The Quietbus mic is not installed, so calls cannot hear you yet.".into(),
        _ => "Your mic is not being sent.".into(),
    }
}

/// Why the mic does not work. Empty while a press on its switch is pending.
pub fn mic_problem(mic: &MicSnapshot, pending: &Pending) -> String {
    match (&mic.strip.condition, pending.mic) {
        (Condition::Problem(text), None) => text.clone(),
        _ => String::new(),
    }
}

/// Names for the microphone list; the system's choice comes first.
pub fn mics(mic: &MicSnapshot) -> Vec<String> {
    let inputs = mic.inputs.iter().map(|i| i.label.clone());
    std::iter::once(FOLLOW_SYSTEM_MIC.into())
        .chain(inputs)
        .collect()
}

/// The microphone in use, and whether the system chose it.
pub fn mic_input(mic: &MicSnapshot) -> String {
    match &mic.input {
        Some(input) if mic.follows_default => format!("{FOLLOW_SYSTEM_MIC}: {}", input.label),
        Some(input) => input.label.clone(),
        None => "No microphone".into(),
    }
}

fn app(app: &AppSnapshot) -> StripView {
    let note = match (&app.strip.condition, app.is_playing) {
        (Condition::Running, true) => "Mixed by Quietbus",
        (Condition::Starting, _) => "Starting",
        (Condition::Silent, _) => "Playing silence",
        (_, true) => "Playing",
        (_, false) => "Silent",
    };
    strip_view(app_key(app.number), &app.name, note, &app.strip)
}

/// Strips of the apps that run now.
pub fn apps(snapshot: &Snapshot) -> Vec<StripView> {
    let apps = snapshot.apps.iter();
    apps.map(app).collect()
}

/// The strip with this key, or the mic when its app has quit.
pub fn adjusted(snapshot: &Snapshot, key: i32) -> (StripView, &StripConfig) {
    let mut apps = snapshot.apps.iter();
    match apps.find(|a| app_key(a.number) == key) {
        Some(found) => (app(found), &found.strip.config),
        None => (mic(&snapshot.mic), &snapshot.mic.strip.config),
    }
}

pub fn knobs(config: &StripConfig) -> Vec<KnobView> {
    let settings = &config.sound;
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

pub fn presets(state: &State) -> Vec<ChoiceView> {
    // From the settings on show, which can be newer than the mixer's answer.
    let noise = state.snapshot.mic.strip.config.noise;
    let is_chosen = |p: &Preset| state.menu.choose(*p, noise) == Some(noise);
    let chosen = Preset::ALL.into_iter().find(is_chosen);
    let rows = Preset::ALL.into_iter().zip(state.menu.presets);
    rows.map(|(preset, enabled)| ChoiceView {
        label: preset.name().into(),
        selected: chosen == Some(preset),
        enabled,
        ..ChoiceView::default()
    })
    .collect()
}

/// The models this build can run, in the order they are listed.
pub fn offered(state: &State) -> Vec<NeuralModel> {
    let models = MODELS.into_iter().map(|(model, ..)| model);
    models
        .filter(|m| state.menu.latency_frames(*m).is_some())
        .collect()
}

pub fn models(state: &State) -> Vec<ChoiceView> {
    let rows = MODELS.into_iter().filter_map(|(model, label, note)| {
        let detail = match state.menu.latency_frames(model)? {
            0 => "No delay".into(),
            frames => format!("+{:.0} ms", frames_to_ms(frames)),
        };
        Some(ChoiceView {
            label: label.into(),
            note: note.into(),
            detail: detail.into(),
            selected: state.snapshot.mic.strip.config.noise.model == model,
            enabled: true,
        })
    });
    rows.collect()
}

pub fn compute(state: &State) -> Vec<ChoiceView> {
    let chosen = state.snapshot.mic.strip.config.noise.compute;
    let views = COMPUTE.map(|(target, label)| ChoiceView {
        label: label.into(),
        selected: chosen == target,
        enabled: state.menu.has_accelerator || target != ComputeTarget::Accelerator,
        ..ChoiceView::default()
    });
    views.into()
}

/// Why noise removal does not work, or what it means for the delay.
pub fn noise_delay(state: &State) -> String {
    let strip = &state.snapshot.mic.strip;
    if let Some(problem) = &strip.noise_problem {
        return problem.clone();
    }
    let frames = state.menu.latency_frames(strip.config.noise.model);
    delay_in_words(frames_to_ms(frames.unwrap_or(0)))
}

/// Button text, whether it can be pressed, and the note beside it.
pub fn room(mic: &MicSnapshot) -> (&'static str, bool, String) {
    let running = mic.strip.condition == Condition::Running;
    match (mic.room, &mic.room_problem) {
        (Room::Listening(done), _) => (
            "Listening",
            false,
            format!("Stay quiet. {:.0}% done.", done * 100.0),
        ),
        _ if !running => ("Sample my room", false, "Turn on Send my mic first.".into()),
        _ if !mic.strip.config.noise.room_profile => {
            ("Sample my room", false, "Turn on Fan and hum first.".into())
        }
        (_, Some(problem)) => ("Sample again", true, problem.clone()),
        (Room::Missing, _) => (
            "Sample my room",
            true,
            "Learns your fan and AC. Stay quiet.".into(),
        ),
        (Room::Ready, _) => ("Sample again", true, "Your room is sampled.".into()),
    }
}

/// Names for the output list; the system's choice comes first.
pub fn outputs(snapshot: &Snapshot) -> Vec<String> {
    let devices = snapshot.outputs.iter().map(|d| d.name.clone());
    std::iter::once(FOLLOW_SYSTEM.into())
        .chain(devices)
        .collect()
}

pub fn output(snapshot: &Snapshot) -> String {
    let OutputTarget::Device { id, .. } = &snapshot.output else {
        return FOLLOW_SYSTEM.into();
    };
    let found = snapshot.outputs.iter().find(|d| d.id == *id);
    found.map_or("Unplugged output".into(), |d| d.name.clone())
}

pub fn delay(mic: &MicSnapshot, pending: &Pending) -> String {
    match (pending.mic, mic.strip.stats, &mic.strip.condition) {
        (Some(false), ..) => "Mic is turning off".into(),
        (_, Some(s), _) => format!("{:.0} ms from your mic to the call", s.latency_ms),
        (Some(true), ..) => "Mic is starting".into(),
        _ if !mic.is_on => "Mic is off".into(),
        (.., Condition::Problem(_)) => "Mic is on but not working".into(),
        _ => "Mic is starting".into(),
    }
}

/// Delay of what the user hears: the shared output plus the slowest app.
pub fn app_delay(snapshot: &Snapshot) -> String {
    let own = snapshot.apps.iter().filter_map(|a| a.strip.stats);
    let slowest = own.map(|s| s.latency_ms).reduce(f32::max);
    match (snapshot.output_stats, slowest) {
        (Some(shared), Some(own)) => {
            format!("You hear apps {:.0} ms late", shared.latency_ms + own)
        }
        _ => String::new(),
    }
}

/// Every dropout someone would hear. `None` while nothing runs.
pub fn dropout_count(snapshot: &Snapshot) -> Option<u32> {
    let apps = snapshot.apps.iter().map(|a| a.strip.stats);
    let all = apps.chain([snapshot.mic.strip.stats, snapshot.output_stats]);
    all.flatten()
        .map(|s| u32::try_from(s.dropouts).unwrap_or(u32::MAX))
        .reduce(u32::saturating_add)
}

/// Trouble someone would hear, most useful first.
/// `noise_problem` explains missed blocks better than a slow computer does.
pub fn dropouts(count: Option<u32>, misses_blocks: bool, noise_problem: Option<&str>) -> String {
    if misses_blocks && noise_problem.is_none() {
        return "Noise removal cannot keep up. Pick a lighter model.".into();
    }
    match count {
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

pub fn strings(values: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from_iter(
        values.into_iter().map(SharedString::from),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::engine::NoiseMenu;
    use crate::fake::{FakeNoise, FakePlatform};
    use quietbus_core::platform::StreamStats;
    use quietbus_mixer::Mixer;

    fn mixer() -> Mixer {
        let platform = Box::new(FakePlatform::default());
        Mixer::new(platform, Arc::new(FakeNoise::default()), None)
    }

    #[test]
    fn the_room_can_only_be_sampled_while_the_mic_runs() {
        let mut mixer = mixer();
        assert!(!room(&mixer.snapshot().mic).1);
        mixer.set_mic_on(true);
        assert!(room(&mixer.snapshot().mic).1);
        mixer.sample_room().unwrap();
        assert!(room(&mixer.snapshot().mic).2.starts_with("Stay quiet"));
    }

    #[test]
    fn models_missing_from_the_build_are_not_listed() {
        let mixer = mixer();
        let state = State::new(mixer.snapshot(), NoiseMenu::of(mixer.noise()));
        let models = models(&state);
        assert_eq!(models[1].detail, "+28 ms");
        assert!(models.iter().all(|m| m.label != "DPDFNet-8"));
        assert_eq!(models.len(), offered(&state).len());
    }

    #[test]
    fn adjusting_falls_back_to_the_mic_when_an_app_quits() {
        let mut snapshot = mixer().snapshot();
        let key = app_key(snapshot.apps[0].number);
        assert_eq!(adjusted(&snapshot, key).0.name, "Discord");
        snapshot.apps.remove(0);
        assert_eq!(adjusted(&snapshot, key).0.key, MIC_KEY);
        assert_eq!(strip_id(&snapshot, key), None);
    }

    #[test]
    fn app_dropouts_and_the_shared_output_count_while_the_mic_is_off() {
        let lossy = |dropouts, latency_ms| {
            Some(StreamStats {
                dropouts,
                latency_ms,
            })
        };
        let mut snapshot = mixer().snapshot();
        assert_eq!(dropouts(dropout_count(&snapshot), false, None), "");
        snapshot.apps[0].strip.stats = lossy(2, 5.0);
        snapshot.output_stats = lossy(1, 7.0);
        assert_eq!(
            dropouts(dropout_count(&snapshot), false, None),
            "3 dropouts"
        );
        assert!(dropouts(Some(3), true, None).contains("lighter model"));
        assert_eq!(
            dropouts(Some(3), true, Some("The model failed.")),
            "3 dropouts"
        );
        assert_eq!(app_delay(&snapshot), "You hear apps 12 ms late");
    }

    #[test]
    fn nothing_looks_off_before_the_mixer_confirms_it() {
        let mut mixer = mixer();
        mixer.set_mic_on(true);
        let snapshot = mixer.snapshot();
        let pending = Pending {
            mic: Some(false),
            ..Pending::default()
        };
        assert!(switch(true, true, pending.mic).is_lit);
        assert!(mic_advice(&snapshot.mic, &pending).starts_with("Turning off"));
        assert_eq!(delay(&snapshot.mic, &pending), "Mic is turning off");
        let done = Pending::default();
        mixer.set_mic_on(false);
        assert_eq!(delay(&mixer.snapshot().mic, &done), "Mic is off");
    }

    #[test]
    fn a_mic_with_a_problem_looks_armed_and_not_off() {
        let platform = FakePlatform::default();
        platform.remove_virtual_mic();
        let mut mixer = Mixer::new(Box::new(platform), Arc::new(FakeNoise::default()), None);
        mixer.set_mic_on(true);
        let mic = mixer.snapshot().mic;
        let done = Pending::default();
        assert!(!mic_problem(&mic, &done).is_empty());
        assert!(switch(mic.is_on, true, None).is_armed);
        assert_eq!(delay(&mic, &done), "Mic is on but not working");
    }

    #[test]
    fn a_press_turns_off_whatever_is_on_or_undecided() {
        assert!(pressed(false, None));
        for (is_on, pending) in [(true, None), (false, Some(true)), (true, Some(false))] {
            assert!(!pressed(is_on, pending));
        }
    }

    #[test]
    fn the_room_button_needs_fan_and_hum() {
        let mut mixer = mixer();
        mixer.set_mic_on(true);
        let mut mic = mixer.snapshot().mic;
        mic.strip.config.noise.room_profile = true;
        assert!(room(&mic).1);
        mic.strip.config.noise.room_profile = false;
        assert!(!room(&mic).1);
        assert_eq!(room(&mic).2, "Turn on Fan and hum first.");
    }

    #[test]
    fn a_quiet_app_keeps_its_effect_buttons() {
        let mut snapshot = mixer().snapshot();
        snapshot.apps[0].strip.condition = Condition::Silent;
        let strip = &apps(&snapshot)[0];
        assert_eq!(
            (strip.note.as_str(), strip.problem.as_str()),
            ("Playing silence", "")
        );
    }
}
