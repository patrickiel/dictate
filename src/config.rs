//! The settings, and where Dictate keeps its files.
use crate::{
    hotkey::{Assign, Entry, Hotkey, Language},
    platform,
    protocol::MAX_RECORD_SECONDS,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    #[default]
    Paste,
    Copy,
    Type,
}

/// How the box of the overlay looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Skin {
    #[default]
    Graphite,
    Midnight,
    Aubergine,
    Terminal,
    Contrast,
    Paper,
    Mist,
    Sepia,
    Note,
    Blossom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub config_version: u32,
    /// Never empty, and no hotkey is there twice.
    pub languages: Vec<Entry>,
    pub microphone_id: Option<String>,
    #[serde(alias = "start_with_windows")]
    pub start_at_login: bool,
    pub keep_microphone_open: bool,
    pub mute_while_recording: bool,
    pub visual_feedback: bool,
    pub overlay_text: bool,
    /// Only on Linux so far.
    pub overlay_graph: bool,
    /// Only on Linux so far.
    pub skin: Skin,
    /// Of the box, without its text. In percent.
    pub skin_opacity: u8,
    /// In percent.
    pub recording_opacity: u8,
    /// 0xRRGGBB; black by default.
    pub overlay_color: Option<u32>,
    pub threads: usize,
    pub output: OutputMode,
    pub auto_copy: bool,
    pub max_record_seconds: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: 1,
            languages: default_languages("de-DE").unwrap(),
            microphone_id: None,
            start_at_login: true,
            keep_microphone_open: false,
            mute_while_recording: false,
            visual_feedback: true,
            overlay_text: true,
            overlay_graph: true,
            skin: Skin::Graphite,
            skin_opacity: 98,
            recording_opacity: 0,
            overlay_color: None,
            threads: 4,
            output: OutputMode::Paste,
            auto_copy: false,
            max_record_seconds: MAX_RECORD_SECONDS,
        }
    }
}

/// English and a second language, with the hotkeys that older versions always used.
fn default_languages(second: &str) -> Result<Vec<Entry>> {
    Ok(vec![
        Entry::new("en", "Ctrl+Space")?,
        Entry::new(second, "Alt+Space")?,
    ])
}

impl Config {
    pub fn load(base: &Path) -> Result<Self> {
        let path = base.join("config.json");
        let config: Self = if path.exists() {
            Self::from_json(&std::fs::read(&path)?)
                .context("Invalid config.json; check the configuration")?
        } else {
            Self::default()
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        ensure!((1..=64).contains(&self.threads), "threads must be 1..64");
        ensure!(
            (1..=MAX_RECORD_SECONDS).contains(&self.max_record_seconds),
            "max_record_seconds must be 1..{MAX_RECORD_SECONDS}"
        );
        ensure!(
            self.recording_opacity <= 100,
            "recording_opacity must be 0..100"
        );
        ensure!(self.skin_opacity <= 100, "skin_opacity must be 0..100");
        ensure!(
            self.overlay_color.is_none_or(|color| color <= 0x00ff_ffff),
            "overlay_color must be a 24-bit RGB colour"
        );
        ensure!(!self.languages.is_empty(), "languages must not be empty");
        for (index, entry) in self.languages.iter().enumerate() {
            let hotkey = entry.hotkey;
            ensure!(
                self.languages[..index]
                    .iter()
                    .all(|other| other.hotkey != hotkey),
                "The hotkey {hotkey} is there twice"
            );
        }
        Ok(())
    }

    pub fn hotkeys(&self) -> Vec<Hotkey> {
        self.languages.iter().map(|entry| entry.hotkey).collect()
    }

    /// The language that this hotkey starts.
    pub fn language(&self, hotkey: Hotkey) -> Option<Language> {
        let entry = self.languages.iter().find(|entry| entry.hotkey == hotkey);
        entry.map(|entry| entry.language)
    }

    /// Gives the hotkey to an entry or to a new one. Returns the language that has it
    /// already, if another one does.
    pub fn assign(&mut self, assign: Assign, hotkey: Hotkey) -> Result<(), Language> {
        let used = self
            .languages
            .iter()
            .position(|entry| entry.hotkey == hotkey);
        if let Some(used) = used
            && assign != Assign::Change(used)
        {
            return Err(self.languages[used].language);
        }
        match assign {
            Assign::Add(language) => self.languages.push(Entry { language, hotkey }),
            Assign::Change(index) => {
                if let Some(entry) = self.languages.get_mut(index) {
                    entry.hotkey = hotkey;
                }
            }
        }
        Ok(())
    }

    /// The last language stays.
    pub fn remove_language(&mut self, index: usize) {
        if self.languages.len() > 1 && index < self.languages.len() {
            self.languages.remove(index);
        }
    }

    /// Whether a transcript that cannot be inserted goes to the clipboard.
    pub fn may_copy(&self) -> bool {
        self.auto_copy || self.output == OutputMode::Copy
    }

    pub fn save(&self, base: &Path) -> Result<()> {
        let path = base.join("config.json");
        let temp = base.join("config.json.tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temp, path).context("Cannot save config.json")
    }

    fn from_json(bytes: &[u8]) -> Result<Self> {
        let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
        // Ignore retired settings from older portable builds; reject other typos.
        if let Some(settings) = value.as_object_mut() {
            if !settings.contains_key("config_version") {
                // Migrate the previous default once. Versioned configs may still
                // explicitly choose 120 seconds without being upgraded again.
                if settings.get("max_record_seconds").and_then(|v| v.as_u64()) == Some(120) {
                    settings.insert("max_record_seconds".into(), MAX_RECORD_SECONDS.into());
                }
                settings.insert("config_version".into(), 1.into());
            }
            ensure!(
                settings.get("config_version").and_then(|v| v.as_u64()) == Some(1),
                "Unsupported config_version"
            );
            // Before the list, there were always two languages.
            if let Some(second) = settings.remove("nemotron_language")
                && !settings.contains_key("languages")
            {
                let second = second
                    .as_str()
                    .context("nemotron_language must be a text")?;
                let languages = serde_json::to_value(default_languages(second)?)?;
                settings.insert("languages".into(), languages);
            }
            for key in [
                "model_dir",
                "nemotron_model_dir",
                "flash_opacity",
                "flash_duration_ms",
                "audio_feedback",
                "feedback_output_id",
                "feedback_volume",
                "keep_sound_output_open",
            ] {
                settings.remove(key);
            }
        }
        Ok(serde_json::from_value(value)?)
    }
}

/// Where Dictate keeps its executables, models, and settings.
pub struct Paths {
    pub app: PathBuf,
    pub data: PathBuf,
    pub config: PathBuf,
}

impl Paths {
    /// Portable when the executable folder is writable; otherwise (for example
    /// the `.deb` under /opt) use the user's data and configuration folders.
    pub fn detect() -> Result<Self> {
        let app = std::env::current_exe()
            .context("Cannot locate Dictate")?
            .parent()
            .context("Cannot locate Dictate's folder")?
            .to_path_buf();
        Ok(Self::for_app(app))
    }

    fn for_app(app: PathBuf) -> Self {
        if !writable(&app) {
            return Self::installed(app);
        }
        Self {
            data: app.clone(),
            config: app.clone(),
            app,
        }
    }

    /// With the user's own folders, for an app folder that cannot be written.
    pub fn installed(app: PathBuf) -> Self {
        let (data, config) = platform::user_folders();
        Self { app, data, config }
    }

    pub fn create(&self) -> Result<()> {
        for directory in [&self.data, &self.config] {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("Cannot create {}", directory.display()))?;
        }
        Ok(())
    }
}

/// Folder permissions, on Windows above all, are only certain after trying.
fn writable(path: &Path) -> bool {
    let probe = path.join(format!(".dictate-write-test-{}", std::process::id()));
    let written = std::fs::write(&probe, b"").is_ok();
    written && std::fs::remove_file(probe).is_ok()
}

pub fn model_path(base: &Path) -> PathBuf {
    base.join("models/nemotron-labs-unified")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_configuration_drops_model_folders_and_defaults_to_german() {
        let config: Config = Config::from_json(
            br#"{"model_dir":"custom/unified","nemotron_model_dir":"other","output":"type"}"#,
        )
        .unwrap();
        let saved = serde_json::to_value(&config).unwrap();
        assert!(saved.get("model_dir").is_none());
        assert!(saved.get("nemotron_model_dir").is_none());
        assert!(saved.get("nemotron_language").is_none());
        assert_eq!(config.languages, default_languages("de-DE").unwrap());
        assert_eq!(config.output, OutputMode::Type);
        assert!(config.start_at_login);
        assert!(!config.keep_microphone_open);
        assert!(!config.mute_while_recording);
        assert!(config.visual_feedback);
        assert!(config.overlay_text);
        assert_eq!(config.recording_opacity, 0);
        assert!(config.overlay_color.is_none());
    }

    #[test]
    fn the_second_language_of_older_versions_keeps_its_hotkey() {
        let json = br#"{"config_version":1,"nemotron_language":"fr-FR","output":"copy"}"#;
        let config = Config::from_json(json).unwrap();
        let languages = serde_json::to_value(&config.languages).unwrap();
        let expected = serde_json::json!([
            {"language": "en", "hotkey": "Ctrl+Space"},
            {"language": "fr-FR", "hotkey": "Alt+Space"},
        ]);
        assert_eq!(languages, expected);
        assert_eq!(config.output, OutputMode::Copy);
        let saved = serde_json::to_vec(&config).unwrap();
        assert_eq!(Config::from_json(&saved).unwrap(), config);
    }

    #[test]
    fn languages_can_be_added_changed_and_removed() {
        let mut config = Config::default();
        let hotkey = |text: &str| text.parse::<Hotkey>().unwrap();
        let french: Language = "fr-FR".parse().unwrap();
        let taken = config.assign(Assign::Add(french), hotkey("Alt+Space"));
        assert_eq!(taken.unwrap_err().name(), "German");
        config.assign(Assign::Add(french), hotkey("F9")).unwrap();
        assert_eq!(config.language(hotkey("F9")), Some(french));
        assert!(
            config
                .assign(Assign::Change(2), hotkey("Ctrl+Space"))
                .is_err()
        );
        // Its own one again is no conflict.
        config.assign(Assign::Change(2), hotkey("F9")).unwrap();
        config
            .assign(Assign::Change(2), hotkey("Ctrl+Alt+F"))
            .unwrap();
        assert_eq!(config.language(hotkey("F9")), None);
        assert!(config.validate().is_ok());
        for left in [2, 1, 1] {
            config.remove_language(0);
            assert_eq!(config.languages.len(), left);
        }
        assert_eq!(config.languages[0].language, french);
        config.languages.push(config.languages[0]);
        assert!(config.validate().is_err());
        config.languages.clear();
        assert!(config.validate().is_err());
    }

    #[test]
    fn retired_feedback_settings_migrate_without_losing_preferences() {
        let config = Config::from_json(
            br#"{"audio_feedback":false,
            "feedback_output_id":"old-speakers","feedback_volume":70,
            "keep_sound_output_open":true,"flash_opacity":100,"flash_duration_ms":160,
            "recording_opacity":20,"microphone_id":"my-mic",
            "keep_microphone_open":true,"mute_while_recording":true,"output":"copy"}"#,
        )
        .unwrap();
        assert!(config.visual_feedback);
        assert_eq!(config.microphone_id.as_deref(), Some("my-mic"));
        assert_eq!(config.recording_opacity, 20);
        assert!(config.keep_microphone_open && config.mute_while_recording);
        assert_eq!(config.output, OutputMode::Copy);
        let saved = serde_json::to_value(&config).unwrap();
        for key in [
            "flash_opacity",
            "flash_duration_ms",
            "audio_feedback",
            "feedback_output_id",
            "feedback_volume",
            "keep_sound_output_open",
        ] {
            assert!(saved.get(key).is_none());
        }
        let disabled = Config {
            visual_feedback: false,
            overlay_text: false,
            recording_opacity: 12,
            overlay_color: Some(0x00b4_5a20),
            ..config
        };
        let restored = Config::from_json(&serde_json::to_vec(&disabled).unwrap()).unwrap();
        assert!(!restored.visual_feedback);
        assert!(!restored.overlay_text);
        assert_eq!(restored.recording_opacity, 12);
        assert_eq!(restored.overlay_color, Some(0x00b4_5a20));
        assert!(Config::from_json(br#"{"unknown_setting":true}"#).is_err());
    }

    #[test]
    fn visual_feedback_rejects_out_of_range_values() {
        let mut config = Config {
            recording_opacity: 101,
            ..Config::default()
        };
        assert!(config.validate().is_err());
        for opacity in [0, 5, 20, 100] {
            config.recording_opacity = opacity;
            assert!(config.validate().is_ok());
        }
        config.overlay_color = Some(0x0100_0000);
        assert!(config.validate().is_err());
        for color in [0, 0x00ff_ffff, 0x00b4_5a20] {
            config.overlay_color = Some(color);
            assert!(config.validate().is_ok());
        }
    }

    #[test]
    fn text_that_cannot_be_inserted_is_copied_only_if_the_user_chose_that() {
        for output in [OutputMode::Paste, OutputMode::Type, OutputMode::Copy] {
            for auto_copy in [false, true] {
                let config = Config {
                    output,
                    auto_copy,
                    ..Config::default()
                };
                let chosen = auto_copy || output == OutputMode::Copy;
                assert_eq!(config.may_copy(), chosen);
            }
        }
    }

    #[test]
    fn writable_app_folder_is_portable_and_installed_app_uses_the_users_folders() {
        let base = std::env::temp_dir().join(format!("dictate-paths-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let portable = Paths::for_app(base.clone());
        assert_eq!(portable.data, base);
        assert_eq!(portable.config, base);
        let installed = Paths::installed(base.clone());
        let name = if cfg!(windows) { "Dictate" } else { "dictate" };
        assert!(installed.data.ends_with(name) && installed.config.ends_with(name));
        assert_eq!(installed.data == installed.config, cfg!(windows));
        std::fs::remove_dir(base).unwrap();
    }

    #[test]
    fn startup_defaults_on_and_preserves_an_explicit_opt_out() {
        assert!(Config::from_json(b"{}").unwrap().start_at_login);
        let config = Config::from_json(br#"{"start_with_windows":false}"#).unwrap();
        let restored = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(!restored.start_at_login);
    }

    #[test]
    fn spoken_text_defaults_on_and_can_be_disabled_without_disabling_tint() {
        assert!(Config::from_json(b"{}").unwrap().overlay_text);
        assert!(Config::from_json(b"{}").unwrap().overlay_graph);
        let config = Config::from_json(br#"{"overlay_text":false}"#).unwrap();
        let restored = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(!restored.overlay_text);
        assert!(restored.visual_feedback);
    }

    #[test]
    fn older_configs_keep_the_look_and_a_chosen_skin_is_saved() {
        let old = Config::from_json(br#"{"config_version":1,"overlay_text":true}"#).unwrap();
        assert_eq!((old.skin, old.skin_opacity), (Skin::Graphite, 98));
        let config = Config::from_json(br#"{"skin":"paper","skin_opacity":60}"#).unwrap();
        assert_eq!((config.skin, config.skin_opacity), (Skin::Paper, 60));
        let restored = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert_eq!(restored, config);
        assert!(Config::from_json(br#"{"skin":"unknown"}"#).is_err());
        let invalid = Config {
            skin_opacity: 101,
            ..config
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn automatic_copy_defaults_off_and_preserves_an_explicit_choice() {
        assert!(!Config::default().auto_copy);
        for json in [
            b"{}".as_slice(),
            br#"{"config_version":1,"output":"paste"}"#,
        ] {
            assert!(!Config::from_json(json).unwrap().auto_copy);
        }
        for enabled in [false, true] {
            let config = Config {
                auto_copy: enabled,
                ..Config::default()
            };
            let restored = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
            assert_eq!(restored.auto_copy, enabled);
            assert_eq!(restored.output, OutputMode::Paste);
        }
        assert_eq!(
            Config::from_json(br#"{"output":"copy"}"#).unwrap().output,
            OutputMode::Copy
        );
        assert!(Config::from_json(br#"{"auto_copy":"true"}"#).is_err());
    }

    #[test]
    fn three_minute_limit_migrates_the_old_default_once_and_preserves_custom_limits() {
        assert_eq!(Config::default().max_record_seconds, 180);
        let migrated = Config::from_json(
            br#"{"max_record_seconds":120,"output":"copy","overlay_text":false}"#,
        )
        .unwrap();
        assert_eq!(migrated.max_record_seconds, 180);
        assert_eq!(migrated.output, OutputMode::Copy);
        assert!(!migrated.overlay_text);
        for seconds in [1, 60, 119, 180] {
            let json = format!(r#"{{"max_record_seconds":{seconds}}}"#);
            assert_eq!(
                Config::from_json(json.as_bytes())
                    .unwrap()
                    .max_record_seconds,
                seconds
            );
        }
        let custom = Config {
            max_record_seconds: 120,
            ..migrated
        };
        let restored = Config::from_json(&serde_json::to_vec(&custom).unwrap()).unwrap();
        assert_eq!(restored.max_record_seconds, 120);
        assert!(Config::from_json(br#"{"config_version":2}"#).is_err());
    }

    #[test]
    fn recording_limit_load_accepts_three_minutes_and_rejects_out_of_bounds() {
        let base = std::env::temp_dir().join(format!("dictate-limits-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        for seconds in [0, 1, 120, 180, 181] {
            let config = Config {
                max_record_seconds: seconds,
                ..Config::default()
            };
            config.save(&base).unwrap();
            let loaded = Config::load(&base);
            assert_eq!(loaded.is_ok(), (1..=180).contains(&seconds));
            if let Ok(loaded) = loaded {
                assert_eq!(loaded.max_record_seconds, seconds);
            }
        }
        std::fs::remove_file(base.join("config.json")).unwrap();
        std::fs::remove_dir(base).unwrap();
    }
}
