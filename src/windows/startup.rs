//! Starting Dictate at login.
use anyhow::{Context, Result, ensure};
use std::io;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
    },
    core::w,
};

pub fn configure(enabled: bool) -> Result<()> {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = w!("Dictate");
    let status = if enabled {
        let executable = std::env::current_exe().context("Cannot locate Dictate")?;
        let command = super::wide(&format!("\"{}\"", executable.display()));
        let bytes = 2 * command.len() as u32;
        let data = command.as_ptr().cast();
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ, data, bytes) }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) }
    };
    ensure!(
        status == ERROR_SUCCESS || (!enabled && status == ERROR_FILE_NOT_FOUND),
        "Cannot update login startup: {}",
        io::Error::from_raw_os_error(status as i32)
    );
    Ok(())
}
