//! The languages to dictate in, and the hotkey that starts each of them.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

/// The languages of the model: the code that the engine takes, and the name.
/// The first choice lets the model find out.
pub const LANGUAGES: [(&str, &str); 26] = [
    ("auto", "Automatic"),
    ("bg-BG", "Bulgarian"),
    ("hr-HR", "Croatian"),
    ("cs-CZ", "Czech"),
    ("da-DK", "Danish"),
    ("nl-NL", "Dutch"),
    ("en", "English"),
    ("et-EE", "Estonian"),
    ("fi-FI", "Finnish"),
    ("fr-FR", "French"),
    ("de-DE", "German"),
    ("el-GR", "Greek"),
    ("hu-HU", "Hungarian"),
    ("it-IT", "Italian"),
    ("lv-LV", "Latvian"),
    ("lt-LT", "Lithuanian"),
    ("mt-MT", "Maltese"),
    ("pl-PL", "Polish"),
    ("pt-PT", "Portuguese"),
    ("ro-RO", "Romanian"),
    ("ru-RU", "Russian"),
    ("sk-SK", "Slovak"),
    ("sl-SI", "Slovenian"),
    ("es-ES", "Spanish"),
    ("sv-SE", "Swedish"),
    ("uk-UA", "Ukrainian"),
];

/// One of `LANGUAGES`. Other regions of a language, such as `de-AT`, count as the same.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Language(usize);

impl Language {
    pub fn code(self) -> &'static str {
        LANGUAGES[self.0].0
    }
    pub fn name(self) -> &'static str {
        LANGUAGES[self.0].1
    }
}

impl FromStr for Language {
    type Err = anyhow::Error;
    fn from_str(code: &str) -> Result<Self> {
        let base = |code: &str| code.split(['-', '_']).next().unwrap().to_lowercase();
        let index = LANGUAGES
            .iter()
            .position(|(known, _)| base(known) == base(code));
        index
            .map(Self)
            .with_context(|| format!("Unknown language “{code}”"))
    }
}

impl TryFrom<String> for Language {
    type Error = anyhow::Error;
    fn try_from(code: String) -> Result<Self> {
        code.parse()
    }
}

impl From<Language> for String {
    fn from(language: Language) -> Self {
        language.code().into()
    }
}

/// A language and how to start it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub language: Language,
    pub hotkey: Hotkey,
}

impl Entry {
    pub fn new(language: &str, hotkey: &str) -> Result<Self> {
        Ok(Self {
            language: language.parse()?,
            hotkey: hotkey.parse()?,
        })
    }
}

/// What the next pressed hotkey is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Assign {
    /// The entry with this index gets it.
    Change(usize),
    /// This language is added with it.
    Add(Language),
}

/// Modifiers that are held, whichever side they are on. Alt is always the left one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Modifiers {
    pub fn count(self) -> usize {
        [self.ctrl, self.alt, self.shift, self.meta]
            .iter()
            .filter(|held| **held)
            .count()
    }
}

/// A key, as an evdev code, with the modifiers held before it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hotkey {
    modifiers: Modifiers,
    key: u16,
}

/// Names follow the position on a US keyboard, so they mean the same on every layout.
const KEYS: &[(u16, &str)] = &[
    (57, "Space"),
    (15, "Tab"),
    (110, "Insert"),
    (111, "Delete"),
    (102, "Home"),
    (107, "End"),
    (104, "PageUp"),
    (109, "PageDown"),
    (103, "Up"),
    (108, "Down"),
    (105, "Left"),
    (106, "Right"),
    (119, "Pause"),
    (127, "Menu"),
    (41, "`"),
    (12, "-"),
    (13, "="),
    (26, "["),
    (27, "]"),
    (43, "\\"),
    (39, ";"),
    (40, "'"),
    (51, ","),
    (52, "."),
    (53, "/"),
    (86, "<"),
    (82, "Keypad0"),
    (79, "Keypad1"),
    (80, "Keypad2"),
    (81, "Keypad3"),
    (75, "Keypad4"),
    (76, "Keypad5"),
    (77, "Keypad6"),
    (71, "Keypad7"),
    (72, "Keypad8"),
    (73, "Keypad9"),
    (83, "KeypadDecimal"),
    (98, "KeypadDivide"),
    (55, "KeypadMultiply"),
    (74, "KeypadMinus"),
    (78, "KeypadPlus"),
];
/// Characters on neighbouring keys, and the code of the first one.
const ROWS: [(u16, &str); 4] = [
    (2, "1234567890"),
    (16, "QWERTYUIOP"),
    (30, "ASDFGHJKL"),
    (44, "ZXCVBNM"),
];

/// 1 to 24 for F1 to F24.
fn function_key(key: u16) -> Option<u16> {
    match key {
        59..=68 => Some(key - 58),
        87 | 88 => Some(key - 76),
        183..=194 => Some(key - 170),
        _ => None,
    }
}

fn key_name(key: u16) -> Option<String> {
    if let Some(number) = function_key(key) {
        return Some(format!("F{number}"));
    }
    if let Some((_, name)) = KEYS.iter().find(|(code, _)| *code == key) {
        return Some((*name).into());
    }
    ROWS.iter().find_map(|(first, row)| {
        let index = key.checked_sub(*first)?;
        row.chars().nth(index.into()).map(String::from)
    })
}

impl Hotkey {
    /// None for a key that cannot be a hotkey, such as Enter or a letter alone.
    pub fn new(modifiers: Modifiers, key: u16) -> Option<Self> {
        let usable =
            key_name(key).is_some() && (modifiers.count() > 0 || function_key(key).is_some());
        usable.then_some(Self { modifiers, key })
    }

    pub fn key(self) -> u16 {
        self.key
    }

    /// What the user reads. `typed` is what the key types on the active layout, which
    /// can have other letters in that place.
    pub fn label(self, typed: Option<String>) -> String {
        let typed = typed.filter(|text| !text.trim().is_empty() && !self.on_keypad());
        let key = match typed {
            // Not for letters such as ß, which would become two.
            Some(text) if text.to_uppercase().chars().count() == 1 => text.to_uppercase(),
            Some(text) => text,
            None => key_name(self.key).unwrap_or_default(),
        };
        self.with_modifiers(&key, if cfg!(windows) { "Win" } else { "Super" })
    }

    fn on_keypad(self) -> bool {
        matches!(self.key, 55 | 71..=83 | 98)
    }

    fn with_modifiers(self, key: &str, meta: &str) -> String {
        let Modifiers {
            ctrl,
            alt,
            shift,
            meta: super_held,
        } = self.modifiers;
        let held = [
            (ctrl, "Ctrl"),
            (alt, "Alt"),
            (shift, "Shift"),
            (super_held, meta),
        ];
        let held = held.iter().filter(|(held, _)| *held).map(|(_, name)| *name);
        held.chain([key]).collect::<Vec<_>>().join("+")
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        let key = key_name(self.key).unwrap_or_default();
        out.write_str(&self.with_modifiers(&key, "Super"))
    }
}

impl FromStr for Hotkey {
    type Err = anyhow::Error;
    fn from_str(text: &str) -> Result<Self> {
        let mut parts: Vec<_> = text.split('+').map(str::trim).collect();
        let name = parts.pop().unwrap_or_default();
        let mut modifiers = Modifiers::default();
        for part in parts {
            let held = match part.to_lowercase().as_str() {
                "ctrl" => &mut modifiers.ctrl,
                "alt" => &mut modifiers.alt,
                "shift" => &mut modifiers.shift,
                "super" | "win" => &mut modifiers.meta,
                _ => bail!("Unknown modifier “{part}” in the hotkey “{text}”"),
            };
            ensure!(!*held, "“{part}” is twice in the hotkey “{text}”");
            *held = true;
        }
        let named =
            |key: &u16| key_name(*key).is_some_and(|known| known.eq_ignore_ascii_case(name));
        let key = (1..0x100)
            .find(named)
            .with_context(|| format!("Unknown key in the hotkey “{text}”"))?;
        Self::new(modifiers, key)
            .with_context(|| format!("The hotkey “{text}” needs Ctrl, Alt, Shift, or Super"))
    }
}

impl TryFrom<String> for Hotkey {
    type Error = anyhow::Error;
    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Hotkey> for String {
    fn from(hotkey: Hotkey) -> Self {
        hotkey.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys_are_read_as_they_are_written() {
        for text in [
            "Ctrl+Space",
            "Alt+Space",
            "Ctrl+Alt+Shift+Super+G",
            "F1",
            "F10",
            "F11",
            "F12",
            "F13",
            "F24",
            "Shift+F5",
            "Super+1",
            "Ctrl+0",
            "Ctrl+M",
            "Ctrl+-",
            "Alt+Keypad7",
        ] {
            assert_eq!(text.parse::<Hotkey>().unwrap().to_string(), text);
        }
        let hotkey: Hotkey = " shift + CTRL + space ".parse().unwrap();
        assert_eq!(hotkey.to_string(), "Ctrl+Shift+Space");
        assert_eq!("Win+G".parse::<Hotkey>().unwrap().to_string(), "Super+G");
        for text in [
            "",
            "Space",
            "G",
            "Ctrl",
            "Ctrl+",
            "Ctrl+Enter",
            "Ctrl+Escape",
            "Ctrl+Backspace",
            "AltGr+G",
            "Ctrl+Ctrl+G",
            "Ctrl+F25",
            "Ctrl+CapsLock",
        ] {
            assert!(text.parse::<Hotkey>().is_err(), "{text}");
        }
    }

    #[test]
    fn every_key_has_one_name() {
        let names: Vec<_> = (0..0x400).filter_map(key_name).collect();
        let unique: std::collections::BTreeSet<_> = names.iter().collect();
        assert_eq!(names.len(), unique.len());
        assert_eq!(names.len(), 24 + KEYS.len() + 10 + 26);
    }

    #[test]
    fn labels_show_the_letter_of_the_active_layout() {
        let hotkey: Hotkey = "Ctrl+Y".parse().unwrap();
        assert_eq!(hotkey.label(Some("z".into())), "Ctrl+Z");
        assert_eq!(hotkey.label(None), "Ctrl+Y");
        let space: Hotkey = "Ctrl+Space".parse().unwrap();
        assert_eq!(space.label(Some(" ".into())), "Ctrl+Space");
        let sharp: Hotkey = "Alt+-".parse().unwrap();
        assert_eq!(sharp.label(Some("ß".into())), "Alt+ß");
        let keypad: Hotkey = "Alt+Keypad7".parse().unwrap();
        assert_eq!(keypad.label(Some("7".into())), "Alt+Keypad7");
    }

    #[test]
    fn languages_are_known_by_code_and_region() {
        for (index, (code, _)) in LANGUAGES.iter().enumerate() {
            assert_eq!(code.parse::<Language>().unwrap(), Language(index));
        }
        for (code, name) in [
            ("de", "German"),
            ("de-AT", "German"),
            ("en-US", "English"),
            ("pt_BR", "Portuguese"),
            ("auto", "Automatic"),
        ] {
            assert_eq!(code.parse::<Language>().unwrap().name(), name);
        }
        assert!("xx".parse::<Language>().is_err());
        assert!("".parse::<Language>().is_err());
    }
}
