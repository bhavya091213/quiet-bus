//! The window's side of plugins: their rows, the list to add from and their
//! own windows. Everything here stays on the main thread except the scan.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use quietbus_mixer::{
    DeskEvent, Fault, PluginBoard, PluginClass, PluginCondition, PluginDesk, PluginId, PluginInfo,
    PluginLibrary, ScanResult, StripId,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::editor::EditorWindow;
use crate::generated::{FoundView, PluginView};
use crate::window::sync;

/// Longest name that fits on a key beside the other buttons.
const LABEL_LETTERS: usize = 20;

/// Where plugins come from and how they reach the mixer.
pub struct Plugins {
    board: Arc<PluginBoard>,
    library: Arc<dyn PluginLibrary>,
    marker: Option<PathBuf>,
}

impl Plugins {
    /// `marker` is the file that names plugins while they start. See
    /// [`PluginDesk::new`].
    #[must_use]
    pub fn new(library: Arc<dyn PluginLibrary>, marker: Option<PathBuf>) -> Self {
        Self {
            board: Arc::default(),
            library,
            marker,
        }
    }

    /// Give this to [`Mixer::with_plugins`](quietbus_mixer::Mixer::with_plugins).
    #[must_use]
    pub fn board(&self) -> Arc<PluginBoard> {
        Arc::clone(&self.board)
    }
}

enum ScanNews {
    Total(usize),
    File(PathBuf, ScanResult),
}

/// The plugins on this computer, as far as they were looked at.
#[derive(Default)]
struct Scan {
    inbox: Option<Receiver<ScanNews>>,
    has_run: bool,
    total: usize,
    done: usize,
    found: Vec<(PathBuf, PluginClass)>,
    unusable: Vec<FoundView>,
}

impl Scan {
    fn start(library: Arc<dyn PluginLibrary>) -> std::io::Result<Self> {
        let (sender, inbox) = mpsc::channel();
        std::thread::Builder::new()
            .name("quietbus plugin scan".into())
            .spawn(move || {
                let files = library.files();
                // A closed window no longer listens, which ends the scan.
                if sender.send(ScanNews::Total(files.len())).is_err() {
                    return;
                }
                for file in files {
                    let result = library.scan(&file);
                    if sender.send(ScanNews::File(file, result)).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self {
            inbox: Some(inbox),
            has_run: true,
            ..Self::default()
        })
    }

    /// Takes in what the thread found. False when nothing changed.
    fn pull(&mut self) -> bool {
        let mut has_news = false;
        while let Some(inbox) = &self.inbox {
            match inbox.try_recv() {
                Ok(ScanNews::Total(total)) => self.total = total,
                Ok(ScanNews::File(file, result)) => self.take(&file, result),
                Err(TryRecvError::Empty) => return has_news,
                Err(TryRecvError::Disconnected) => self.inbox = None,
            }
            has_news = true;
        }
        has_news
    }

    fn take(&mut self, file: &Path, result: ScanResult) {
        self.done += 1;
        let problem = match result {
            ScanResult::Found(classes) => {
                let effects: Vec<_> = classes.into_iter().filter(|c| c.is_effect).collect();
                if !effects.is_empty() {
                    let new = effects.into_iter().map(|c| (file.to_path_buf(), c));
                    self.found.extend(new);
                    self.found
                        .sort_by_key(|(_, class)| class.name.to_lowercase());
                    return;
                }
                "It holds no effect. Instruments cannot be used.".into()
            }
            ScanResult::Unusable(reason) => reason,
            ScanResult::Crashed => "It crashed while it was checked.".into(),
            ScanResult::TimedOut => "It took too long to open.".into(),
        };
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        self.unusable.push(FoundView {
            name: name.as_ref().into(),
            note: problem.into(),
        });
    }

    fn note(&self) -> String {
        match (self.inbox.is_some(), self.found.len()) {
            (true, _) if self.total == 0 => "Looking for plugins".into(),
            (true, _) => format!("Checking plugins: {} of {}", self.done, self.total),
            (false, 0) => "No plugins found that can be used".into(),
            (false, 1) => "1 plugin found".into(),
            (false, n) => format!("{n} plugins found"),
        }
    }
}

/// What the add panel shows.
pub(crate) struct ScanView {
    pub found: Vec<FoundView>,
    pub unusable: Vec<FoundView>,
    pub is_running: bool,
    pub note: String,
}

/// Owns the desk and the plugins' windows. Drop it before the engine, so the
/// mixer can save the last plugin settings.
pub(crate) struct PluginSide {
    // Closed after the desk has let go of the views inside.
    desk: PluginDesk,
    editors: Vec<(PluginId, EditorWindow)>,
    library: Arc<dyn PluginLibrary>,
    scan: Scan,
    /// A plugin's number in the window is its place here.
    ids: Vec<PluginId>,
    rows: HashMap<i32, (StripId, Rc<VecModel<PluginView>>)>,
    refusal: Option<String>,
}

impl PluginSide {
    pub fn new(plugins: Plugins) -> Self {
        let library = plugins.library;
        Self {
            desk: PluginDesk::new(plugins.board, Arc::clone(&library), plugins.marker),
            editors: Vec::new(),
            library,
            scan: Scan::default(),
            ids: Vec::new(),
            rows: HashMap::new(),
            refusal: None,
        }
    }

    /// Follows the plugins and their windows, and brings the rows up to date.
    pub fn tick(&mut self) {
        for event in self.desk.tick() {
            match event {
                DeskEvent::EditorResized(id, width, height) => {
                    if let Some((_, window)) = self.editors.iter().find(|(i, _)| *i == id) {
                        window.resize(width, height);
                    }
                }
                DeskEvent::EditorClosed(id) => self.editors.retain(|(i, _)| *i != id),
            }
        }
        let (closed, open) = std::mem::take(&mut self.editors)
            .into_iter()
            .partition(|(_, window)| window.is_closed());
        self.editors = open;
        let closed: Vec<(PluginId, EditorWindow)> = closed;
        for (id, _window) in &closed {
            self.desk.close_editor(*id);
        }
        self.show_rows();
    }

    fn show_rows(&mut self) {
        let Self {
            desk, ids, rows, ..
        } = self;
        for (strip, model) in rows.values() {
            let plugins = desk.plugins(strip).into_iter().enumerate();
            let views = plugins.map(|(place, info)| {
                let known = ids.iter().position(|id| *id == info.id);
                let number = known.unwrap_or_else(|| {
                    ids.push(info.id);
                    ids.len() - 1
                });
                row(number, place, &info)
            });
            sync(model, views.collect());
        }
    }

    /// The rows of one strip, and why it plays without its plugins.
    pub fn strip(&mut self, key: i32, id: StripId) -> (ModelRc<PluginView>, SharedString) {
        let problem = self.desk.strip_problem(&id).unwrap_or_default().into();
        let (_, rows) = self.rows.entry(key).or_insert_with(|| (id, Rc::default()));
        (ModelRc::from(rows.clone()), problem)
    }

    /// Something about plugins that the user should know.
    pub fn notice(&self) -> Option<String> {
        let problem = || self.desk.problem().map(String::from);
        self.refusal.clone().or_else(problem)
    }

    pub fn dismiss(&mut self) {
        self.refusal = None;
    }

    /// Looks through the plugin folders in the background.
    pub fn scan(&mut self, again: bool) {
        if self.scan.inbox.is_some() || (self.scan.has_run && !again) {
            return;
        }
        match Scan::start(Arc::clone(&self.library)) {
            Ok(scan) => self.scan = scan,
            Err(error) => {
                self.refusal = Some(format!("Quietbus cannot look for plugins: {error}."))
            }
        }
    }

    /// What the scan found, if that changed.
    pub fn scan_news(&mut self) -> Option<ScanView> {
        self.scan.pull().then(|| self.scan_view())
    }

    pub fn scan_view(&self) -> ScanView {
        let found = self.scan.found.iter().map(|(_, class)| FoundView {
            name: class.name.as_str().into(),
            note: class.vendor.as_str().into(),
        });
        ScanView {
            found: found.collect(),
            unusable: self.scan.unusable.clone(),
            is_running: self.scan.inbox.is_some(),
            note: self.scan.note(),
        }
    }

    pub fn add(&mut self, strip: &StripId, line: i32) {
        let line = usize::try_from(line).ok();
        let Some((file, class)) = line.and_then(|l| self.scan.found.get(l)) else {
            return;
        };
        let added = self.desk.add(strip, file, class);
        self.refusal = added.is_none().then(|| {
            format!(
                "{} could not be added. Turn on Send my mic or Mix apps first, then try again.",
                class.name
            )
        });
        self.show_rows();
    }

    fn id(&self, number: i32) -> Option<PluginId> {
        self.ids.get(usize::try_from(number).ok()?).copied()
    }

    fn info(&self, number: i32) -> Option<(usize, PluginInfo)> {
        let id = self.id(number)?;
        self.rows.values().find_map(|(strip, _)| {
            let plugins = self.desk.plugins(strip).into_iter().enumerate();
            plugins.into_iter().find(|(_, info)| info.id == id)
        })
    }

    pub fn toggle_bypass(&mut self, number: i32) {
        if let Some((_, info)) = self.info(number) {
            self.desk.set_bypass(info.id, !info.bypass);
        }
        self.show_rows();
    }

    pub fn raise(&mut self, number: i32) {
        if let Some((place, info)) = self.info(number) {
            self.desk.move_to(info.id, place.saturating_sub(1));
        }
        self.show_rows();
    }

    pub fn retry(&mut self, number: i32) {
        if let Some(id) = self.id(number) {
            self.desk.retry(id);
        }
        self.show_rows();
    }

    pub fn remove(&mut self, number: i32) {
        if let Some(id) = self.id(number) {
            self.desk.remove(id);
            self.editors.retain(|(i, _)| *i != id);
        }
        self.show_rows();
    }

    /// Opens a plugin's own window, or brings it to the front.
    pub fn open(&mut self, number: i32) {
        let Some((_, info)) = self.info(number) else {
            return;
        };
        if let Some((_, window)) = self.editors.iter().find(|(id, _)| *id == info.id) {
            window.raise();
            return;
        }
        self.refusal = match self.open_window(&info) {
            Ok(window) => {
                self.editors.push((info.id, window));
                None
            }
            Err(reason) => Some(format!("{} has no window to show. {reason}", info.name)),
        };
    }

    #[allow(unsafe_code)]
    fn open_window(&mut self, info: &PluginInfo) -> Result<EditorWindow, String> {
        let window = EditorWindow::new(&info.name)?;
        // SAFETY: the view belongs to `window`, made on this thread, the main
        // one. `window` is kept in `editors` until the desk closed the editor,
        // reported it closed, or was dropped.
        let (width, height) = unsafe { self.desk.open_editor(info.id, window.view()) }?;
        window.resize(width, height);
        window.raise();
        Ok(window)
    }
}

fn row(number: usize, place: usize, info: &PluginInfo) -> PluginView {
    let (note, is_broken) = in_words(&info.condition);
    let label = if info.name.chars().count() > LABEL_LETTERS {
        let start: String = info.name.chars().take(LABEL_LETTERS - 1).collect();
        format!("{}…", start.trim_end())
    } else {
        info.name.clone()
    };
    let delay = match info.delay_ms {
        ms if ms <= 0.0 => String::new(),
        ms if ms < 1.0 => "+<1 ms".into(),
        ms => format!("+{ms:.0} ms"),
    };
    PluginView {
        id: i32::try_from(number).unwrap_or(i32::MAX),
        name: info.name.as_str().into(),
        label: label.into(),
        delay: delay.into(),
        // Lamps are lit only when something is live.
        on: !info.bypass && !is_broken,
        is_first: place == 0,
        note: note.into(),
        is_broken,
        can_retry: is_broken,
        can_open: info.condition == PluginCondition::Ready,
    }
}

/// What a plugin is doing, and whether that is a fault. Empty while it works.
fn in_words(condition: &PluginCondition) -> (String, bool) {
    let fault = match condition {
        PluginCondition::Ready => return (String::new(), false),
        PluginCondition::Loading => return ("Loading".into(), false),
        PluginCondition::Faulted(Fault::BadSamples) => {
            "Switched off: it sent out broken sound. Your sound passes it by."
        }
        PluginCondition::Faulted(Fault::KeepsFailing) => {
            "Switched off: it kept failing. Your sound passes it by."
        }
        PluginCondition::KeepsRestarting => {
            "It keeps asking to restart the sound, so Quietbus stopped following it."
        }
        PluginCondition::Held => "Not loaded: Quietbus closed unexpectedly while it was starting.",
        PluginCondition::Broken(reason) => return (format!("Not in use: {reason}"), true),
    };
    (fault.into(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakePlugins;

    #[test]
    fn a_scan_lists_effects_by_name_and_says_why_a_file_failed() {
        let mut scan = Scan::start(Arc::new(FakePlugins)).unwrap();
        while scan.inbox.is_some() {
            scan.pull();
            std::thread::yield_now();
        }
        let names: Vec<_> = scan.found.iter().map(|(_, c)| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["Broken Echo", "Clear Voice Linear Phase EQ", "Warm Tape"]
        );
        assert_eq!(scan.note(), "3 plugins found");
        assert_eq!(scan.unusable[0].name, "Old Reverb");
        assert!(scan.unusable[0].note.contains("crashed"));
    }

    #[test]
    fn instruments_are_listed_as_unusable() {
        let ScanResult::Found(mut classes) = FakePlugins.scan(Path::new("/fake/Warm Tape.vst3"))
        else {
            panic!("the pretend plugin is there");
        };
        classes[0].is_effect = false;
        let mut scan = Scan::default();
        scan.take(Path::new("/fake/Piano.vst3"), ScanResult::Found(classes));
        assert!(scan.found.is_empty());
        assert!(scan.unusable[0].note.contains("Instruments"));
    }

    #[test]
    fn only_a_fault_offers_to_try_again() {
        for working in [PluginCondition::Ready, PluginCondition::Loading] {
            assert!(!in_words(&working).1);
        }
        for broken in [
            PluginCondition::Held,
            PluginCondition::KeepsRestarting,
            PluginCondition::Faulted(Fault::BadSamples),
            PluginCondition::Broken("It is gone.".into()),
        ] {
            let (words, is_broken) = in_words(&broken);
            assert!(is_broken && !words.is_empty());
        }
    }
}
