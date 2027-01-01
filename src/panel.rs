//! What the user sees: a tray icon with its menu or window, and the overlay that is
//! drawn over the screen.
use crate::{
    app::Event,
    audio::Microphone,
    config::Config,
    draft::Draft,
    platform::{desktop::Desktop, overlay::Overlay},
};
use anyhow::Result;
use std::sync::mpsc;

pub type Setting = fn(&mut Config) -> &mut bool;

/// The on/off settings: name, value, and whether they can change during a recording.
/// On Linux, those of the overlay are in the panel for its look.
pub const SWITCHES: &[(&str, Setting, bool)] = &[
    ("Start at login", |config| &mut config.start_at_login, true),
    (
        "Automatically copy to clipboard",
        |config| &mut config.auto_copy,
        true,
    ),
    (
        "Keep microphone open",
        |config| &mut config.keep_microphone_open,
        false,
    ),
    (
        "Mute playback while recording",
        |config| &mut config.mute_while_recording,
        false,
    ),
    #[cfg(windows)]
    (
        "Recording overlay",
        |config| &mut config.visual_feedback,
        false,
    ),
    #[cfg(windows)]
    ("Show spoken text", |config| &mut config.overlay_text, false),
];

/// The tray icon and its menu or window show this.
#[derive(Clone, Default, PartialEq)]
pub struct State {
    pub status: String,
    pub detail: String,
    pub recording: bool,
    /// The live transcript, the last one, or an explanation.
    pub notice: String,
    pub has_transcript: bool,
    /// Most settings cannot change during a recording.
    pub settings_enabled: bool,
    #[cfg_attr(windows, allow(dead_code))] // Windows needs no permission.
    pub keyboard_access_needed: bool,
    pub microphones: Vec<Microphone>,
    pub microphone_muted: bool,
    /// The name of each language's hotkey, in the order of the configuration.
    pub hotkeys: Vec<String>,
    pub config: Config,
}

impl State {
    /// Each language with its hotkey: name, then keys.
    pub fn languages(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let names = self
            .config
            .languages
            .iter()
            .map(|entry| entry.language.name());
        names.zip(self.hotkeys.iter().map(String::as_str))
    }

    /// All hotkeys on one line.
    pub fn shortcuts(&self) -> String {
        let shortcuts = self
            .languages()
            .map(|(name, hotkey)| format!("{hotkey}: {name}"));
        shortcuts.collect::<Vec<_>>().join(" · ")
    }

    /// The index of the selected microphone.
    pub fn microphone(&self) -> usize {
        self.microphones
            .iter()
            .position(|microphone| microphone.id == self.config.microphone_id)
            .unwrap_or(0)
    }
}

pub struct Panel {
    pub state: State,
    /// What the desktop shows, or None to show the state again.
    shown: Option<State>,
    /// Also the way to other apps.
    pub desktop: Desktop,
    overlay: Option<Overlay>,
}

impl Panel {
    pub fn new(events: mpsc::Sender<Event>, config: &Config) -> Result<Self> {
        let mut state = State {
            status: "Starting...".into(),
            settings_enabled: true,
            config: config.clone(),
            ..State::default()
        };
        let desktop = Desktop::new(events, &state)?;
        let overlay = Overlay::new(config);
        if let Err(error) = &overlay {
            state.notice = format!("Recording overlay unavailable: {error:#}");
        }
        Ok(Self {
            state,
            shown: None,
            desktop,
            overlay: overlay.ok(),
        })
    }

    /// Shows the changes of the state.
    pub fn flush(&mut self) {
        if self.shown.as_ref() != Some(&self.state) {
            self.desktop.render(&self.state);
            self.shown = Some(self.state.clone());
        }
    }

    pub fn set_status(&mut self, status: &str, detail: &str) {
        self.state.status = status.into();
        self.state.detail = detail.into();
    }

    pub fn set_transcript(&mut self, text: &str) {
        self.state.has_transcript = !text.is_empty();
        self.state.notice = text.into();
    }

    /// Shows the settings in use, also after a change was refused.
    pub fn configure(&mut self, config: &Config) {
        self.state.config = config.clone();
        self.shown = None;
        if let Some(overlay) = &self.overlay {
            overlay.configure(config);
        }
    }

    /// Gets the overlay ready, so it can appear at once.
    pub fn prepare_overlay(&self) {
        if let Some(overlay) = &self.overlay {
            overlay.prepare();
        }
    }

    /// Opens the panel for the look of the overlay, which reports with these events, or
    /// closes it. Returns whether it is open.
    #[cfg(target_os = "linux")]
    pub fn show_appearance(&self, events: Option<mpsc::Sender<Event>>) -> bool {
        let open = events.is_some();
        if let Some(overlay) = &self.overlay {
            overlay.show_appearance(events);
        }
        open && self.overlay.is_some()
    }

    pub fn show_overlay(&self, visible: bool) {
        if let Some(overlay) = &self.overlay {
            overlay.set_recording(visible && self.state.config.visual_feedback);
        }
    }

    /// Shows the transcript so far, also on the overlay while that is visible.
    pub fn show_draft(&mut self, draft: &Draft) {
        self.state.notice = draft.text();
        if self.state.notice.is_empty() {
            self.state.notice = "Live transcript appears here...".into();
        }
        if let Some(overlay) = &self.overlay {
            let preview = draft.preview();
            overlay.set_text(&preview.text, &preview.typed, draft.word().is_some());
        }
    }

    /// Keeps the voice line straight for a moment, because a key press is loud.
    pub fn hide_voice(&self) {
        if let Some(overlay) = &self.overlay {
            overlay.hide_voice();
        }
    }

    /// Shows the new audio in the voice line, the recording time, and how much
    /// CPU Dictate uses together with this engine process.
    pub fn show_progress(&self, audio: &[f32], seconds: u64, engine: Option<u32>) {
        if let Some(overlay) = &self.overlay {
            overlay.set_progress(audio, seconds, engine);
        }
    }
}
