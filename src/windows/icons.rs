//! The icons, which stay loaded until the app ends.
use anyhow::{Result, ensure};
use std::{mem::size_of_val, ptr::null_mut};
use windows_sys::{
    Win32::{
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::{
            CreateIconFromResourceEx, GetSystemMetrics, HICON, SM_CXICON, SM_CXSMICON,
        },
    },
    core::w,
};

pub struct Icons {
    dark: HICON,
    white: HICON,
    pub recording: HICON,
    pub window: HICON,
}

impl Icons {
    pub fn load() -> Result<Self> {
        let [small, large] = [SM_CXSMICON, SM_CXICON].map(|size| unsafe { GetSystemMetrics(size) });
        Ok(Self {
            dark: load(include_bytes!("../../assets/icon.ico"), small)?,
            white: load(include_bytes!("../../assets/icon-white.ico"), small)?,
            recording: load(include_bytes!("../../assets/icon-recording.ico"), small)?,
            window: load(include_bytes!("../../assets/icon-window.ico"), large)?,
        })
    }

    /// Follows the theme of the taskbar, which can differ from that of the apps.
    pub fn idle(&self) -> HICON {
        let mut light = 0u32;
        let mut length = size_of_val(&light) as u32;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("SystemUsesLightTheme"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&raw mut light).cast(),
                &mut length,
            )
        };
        if light != 0 { self.dark } else { self.white }
    }
}

/// Uses the image of the .ico file whose size is closest.
fn load(file: &[u8], size: i32) -> Result<HICON> {
    let number = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
    let count = usize::from(file[4]);
    let entries = file[6..].as_chunks::<16>().0.iter().take(count);
    let entry = entries.min_by_key(|entry| {
        // 0 means 256.
        let width = i32::from(entry[0].wrapping_sub(1)) + 1;
        (width - size).abs()
    });
    let entry = entry.unwrap();
    let image = &file[number(&entry[12..])..][..number(&entry[8..12])];
    let icon = unsafe {
        CreateIconFromResourceEx(
            image.as_ptr(),
            image.len() as u32,
            1,
            0x0003_0000,
            size,
            size,
            0,
        )
    };
    ensure!(!icon.is_null(), "Cannot load the Dictate icons");
    Ok(icon)
}
