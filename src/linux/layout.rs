//! The active keyboard layout, from GNOME's settings.
use crate::{keyboard::Keyboard, platform::keymap::Layout};
use anyhow::{Context, Result, ensure};
use std::{
    process::Command,
    sync::{Arc, Mutex},
    thread,
};

const SCHEMA: &str = "org.gnome.desktop.input-sources";

/// Reads the layout in the background and tells the keyboard.
pub fn refresh(keyboard: &Arc<Mutex<Keyboard>>) {
    let keyboard = keyboard.clone();
    thread::spawn(move || match read() {
        Ok(layout) => keyboard.lock().unwrap().set_layout(layout),
        Err(error) => eprintln!("{error:#}"),
    });
}

pub fn read() -> Result<Layout> {
    let output = Command::new("gsettings")
        .args(["list-recursively", SCHEMA])
        .output()
        .context("Cannot read the keyboard layout (gsettings)")?;
    ensure!(output.status.success(), "Cannot read the keyboard layout");
    let settings = String::from_utf8_lossy(&output.stdout);
    let system = std::fs::read_to_string("/etc/default/keyboard").unwrap_or_default();
    Ok(choose(&settings, &system))
}

/// GNOME moves the source in use to the front of `mru-sources`. That list is
/// empty until the first switch; then the first of `sources` is in use.
fn choose(settings: &str, system: &str) -> Layout {
    let strings = |key: &str| {
        settings
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{SCHEMA} {key} ")))
            .map(quoted)
            .unwrap_or_default()
    };
    let sources = |key: &str| -> Vec<(String, String)> {
        let values = strings(key);
        values
            .as_chunks()
            .0
            .iter()
            .map(|[kind, id]| (kind.clone(), id.clone()))
            .collect()
    };
    let available = sources("sources");
    let used = sources("mru-sources")
        .into_iter()
        .filter(|source| available.contains(source));
    // Input methods such as Pinyin have no XKB layout of their own.
    let active = used
        .chain(available.clone())
        .find(|(kind, _)| kind == "xkb");
    let options = strings("xkb-options").join(",");
    if let Some((_, id)) = active {
        let (layout, variant) = id.split_once('+').unwrap_or((&id, ""));
        return Layout {
            layout: layout.into(),
            variant: variant.into(),
            options,
        };
    }
    let first = |key: &str| {
        system
            .lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
            .and_then(|value| value.trim_matches('"').split(',').next())
            .unwrap_or_default()
            .to_string()
    };
    let layout = first("XKBLAYOUT");
    Layout {
        layout: if layout.is_empty() {
            "us".into()
        } else {
            layout
        },
        variant: first("XKBVARIANT"),
        options,
    }
}

/// The quoted strings in GVariant text such as `[('xkb', 'at')]`.
pub fn quoted(text: &str) -> Vec<String> {
    text.split('\'')
        .skip(1)
        .step_by(2)
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(layout: &str, variant: &str, options: &str) -> Layout {
        Layout {
            layout: layout.into(),
            variant: variant.into(),
            options: options.into(),
        }
    }

    #[test]
    fn the_source_in_use_wins_over_the_configured_order() {
        let settings = "\
org.gnome.desktop.input-sources current uint32 0
org.gnome.desktop.input-sources mru-sources [('xkb', 'us+dvorak'), ('xkb', 'at')]
org.gnome.desktop.input-sources sources [('xkb', 'at'), ('xkb', 'us+dvorak')]
org.gnome.desktop.input-sources xkb-options ['compose:ralt', 'caps:swapescape']
";
        assert_eq!(
            choose(settings, ""),
            layout("us", "dvorak", "compose:ralt,caps:swapescape")
        );
        // A source that was removed from the settings is not in use.
        let removed = settings.replace(
            "('xkb', 'at'), ('xkb', 'us+dvorak')]\norg",
            "('xkb', 'at')]\norg",
        );
        assert_eq!(
            choose(&removed, ""),
            layout("at", "", "compose:ralt,caps:swapescape")
        );
    }

    #[test]
    fn unused_settings_and_input_methods_fall_back() {
        let empty = "\
org.gnome.desktop.input-sources mru-sources @a(ss) []
org.gnome.desktop.input-sources sources [('ibus', 'libpinyin'), ('xkb', 'at')]
org.gnome.desktop.input-sources xkb-options @as []
";
        assert_eq!(choose(empty, ""), layout("at", "", ""));
        let system = "XKBLAYOUT=\"de,us\"\nXKBVARIANT=\"nodeadkeys,\"\n";
        assert_eq!(choose("", system), layout("de", "nodeadkeys", ""));
        assert_eq!(choose("", ""), layout("us", "", ""));
    }
}
