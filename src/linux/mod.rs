//! Ubuntu (GNOME on Wayland).
mod appearance;
pub mod audio;
mod clipboard;
pub mod desktop;
pub mod hotkeys;
pub mod keymap;
pub mod layout;
pub mod legacy;
pub mod overlay;
pub mod permissions;
mod priority;
pub mod process;
mod pulse;
pub mod startup;

pub use layout::refresh as refresh_layout;
use serde::Serialize;
use std::path::PathBuf;
use zbus::{Connection, DynamicType, block_on};

/// Dictate's folders for data and configuration.
pub fn user_folders() -> (PathBuf, PathBuf) {
    (
        data_folder().join("dictate"),
        config_folder().join("dictate"),
    )
}

fn data_folder() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}

fn config_folder() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

fn xdg(name: &str, fallback: &str) -> PathBuf {
    let folder = std::env::var_os(name).map(PathBuf::from);
    folder
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(fallback)
        })
}

/// Calls another program of the user's session over D-Bus.
fn call(
    program: &str,
    path: &str,
    interface: &str,
    method: &str,
    arguments: &(impl Serialize + DynamicType),
) -> zbus::Result<()> {
    block_on(async {
        let connection = Connection::session().await?;
        connection
            .call_method(Some(program), path, Some(interface), method, arguments)
            .await?;
        Ok(())
    })
}

pub fn smoke_test() {
    let readable = std::fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
        .filter(|entry| std::fs::File::open(entry.path()).is_ok())
        .count();
    let uinput = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok();
    eprintln!("Readable input devices: {readable}; /dev/uinput writable: {uinput}");
    match layout::read() {
        Ok(layout) => eprintln!("Keyboard layout: {layout:?}"),
        Err(error) => eprintln!("Keyboard layout unavailable: {error:#}"),
    }
    match x11rb::connect(None) {
        Ok(_) => eprintln!("X11 (Xwayland): available for the overlay and clipboard"),
        Err(error) => eprintln!("X11 (Xwayland) unavailable: {error}"),
    }
}
