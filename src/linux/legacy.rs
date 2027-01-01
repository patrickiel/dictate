//! Removes the GNOME Shell extension that older versions installed.
use super::layout::quoted;
use std::{process::Command, time::Duration};

const UUID: &str = "dictate@patrickiel.github.io";

/// Turning the extension off in GNOME's settings unloads it at once, without a
/// new login. Dictate makes no calls into the shell's extension service: in
/// testing, one of them crashed GNOME Shell 50.
pub fn remove_extension() {
    let extensions = super::data_folder().join("gnome-shell/extensions");
    let folder = extensions.join(UUID);
    if !folder.join("metadata.json").is_file() {
        return;
    }
    for key in ["enabled-extensions", "disabled-extensions"] {
        let Ok(output) = Command::new("gsettings")
            .args(["get", "org.gnome.shell", key])
            .output()
        else {
            return;
        };
        let current = String::from_utf8_lossy(&output.stdout);
        let Some(kept) = without(&current) else {
            continue;
        };
        let done = Command::new("gsettings")
            .args(["set", "org.gnome.shell", key, &kept])
            .status();
        if !done.is_ok_and(|status| status.success()) {
            return;
        }
    }
    // Let the shell unload it before its files disappear.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        if let Err(error) = std::fs::remove_dir_all(&folder) {
            eprintln!("Cannot remove {}: {error}", folder.display());
        }
    });
}

/// The GVariant list without this extension, or None if it is not listed.
fn without(list: &str) -> Option<String> {
    let all = quoted(list);
    let others = all.iter().filter(|uuid| *uuid != UUID);
    let others: Vec<_> = others.map(|uuid| format!("'{uuid}'")).collect();
    (others.len() < all.len()).then(|| format!("@as [{}]", others.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_dictates_extension_leaves_the_list() {
        assert_eq!(
            without("['dock@ubuntu.com', 'dictate@patrickiel.github.io', 'a@b']\n").unwrap(),
            "@as ['dock@ubuntu.com', 'a@b']"
        );
        assert_eq!(
            without("['dictate@patrickiel.github.io']").unwrap(),
            "@as []"
        );
        assert!(without("['dock@ubuntu.com']").is_none());
        assert!(without("@as []").is_none());
    }
}
