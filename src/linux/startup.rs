//! Starting Dictate at login.
use anyhow::{Context, Result};
use std::{fs, io, path::Path};

fn entry(executable: &Path) -> String {
    // Desktop-entry Exec quoting: wrap in quotes and escape the reserved characters.
    let mut quoted = String::from('"');
    for character in executable.display().to_string().chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    format!(
        "[Desktop Entry]\nType=Application\nName=Dictate\nComment=Local dictation\nExec={quoted}\nIcon=dictate\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    )
}

pub fn configure(enabled: bool) -> Result<()> {
    let file = super::config_folder().join("autostart/dictate.desktop");
    let update = || -> io::Result<()> {
        if !enabled {
            return match fs::remove_file(&file) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
        }
        let contents = entry(&std::env::current_exe()?);
        if fs::read_to_string(&file).is_ok_and(|existing| existing == contents) {
            return Ok(());
        }
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&file, contents)
    };
    update().context("Cannot update login startup")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn autostart_entry_quotes_the_executable_path() {
        let entry = entry(Path::new("/home/me/My \"Apps\"/dictate"));
        assert!(entry.contains("Exec=\"/home/me/My \\\"Apps\\\"/dictate\"\n"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }
}
