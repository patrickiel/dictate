//! Windows 10 and 11.
pub mod audio;
mod clipboard;
pub mod desktop;
pub mod hotkeys;
mod icons;
pub mod keymap;
pub mod overlay;
pub mod process;
pub mod startup;

use crate::keyboard::Keyboard;
use keymap::{Keymap, Layout};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicPtr, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, SetWindowTextW,
    },
};

/// The window that was focused when the app or the last recording started. Text goes only
/// there.
static TARGET: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

fn target() -> HWND {
    TARGET.load(Ordering::Relaxed)
}

/// Follows the focused window, which has its own keyboard layout.
pub fn refresh_layout(keyboard: &Arc<Mutex<Keyboard>>) {
    TARGET.store(unsafe { GetForegroundWindow() }, Ordering::Relaxed);
    let layout = Layout::of(target());
    keyboard.lock().unwrap().set_layout(layout);
}

/// Dictate's folders for data and configuration.
pub fn user_folders() -> (PathBuf, PathBuf) {
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let folder = folder.join("Dictate");
    (folder.clone(), folder)
}

pub fn smoke_test() {
    let layout = Layout::of(unsafe { GetForegroundWindow() });
    let known = Keymap::new(&layout).is_some();
    eprintln!("Keyboard layout: {layout:?}, usable: {known}");
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn window_text(window: HWND) -> String {
    unsafe {
        let mut text = vec![0; GetWindowTextLengthW(window) as usize + 1];
        let length = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32);
        String::from_utf16_lossy(&text[..length as usize])
    }
}

/// Leaves the same text alone, so it does not flicker.
fn set_window_text(window: HWND, text: &str) {
    if window_text(window) != text {
        unsafe { SetWindowTextW(window, wide(text).as_ptr()) };
    }
}

/// Between 0xRRGGBB and the 0xBBGGRR of Windows.
fn swap_color(color: u32) -> u32 {
    color.swap_bytes() >> 8
}

/// Sizes are in pixels.
fn font(size: i32, weight: u32, quality: FONT_QUALITY) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            OUT_DEFAULT_PRECIS.into(),
            CLIP_DEFAULT_PRECIS.into(),
            quality.into(),
            DEFAULT_PITCH.into(),
            windows_sys::core::w!("Segoe UI"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_converted_for_windows_and_back() {
        assert_eq!(swap_color(0x00b4_5a20), 0x0020_5ab4);
        assert_eq!(swap_color(swap_color(0x0012_3456)), 0x0012_3456);
    }
}
