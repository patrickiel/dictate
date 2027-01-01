//! Child processes and disk space.
use crate::app::Event;
use anyhow::{Result, ensure};
use std::{
    io,
    mem::{size_of_val, zeroed},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::Path,
    process::Command,
    ptr::{null, null_mut},
    sync::mpsc,
};
use windows_sys::Win32::{
    Storage::FileSystem::GetDiskFreeSpaceExW,
    System::{
        JobObjects::*,
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, GetCurrentProcess, SetPriorityClass,
        },
    },
};

/// Child processes join this job, which Windows ends with Dictate, even after a crash.
/// The window reports when Windows itself ends.
pub fn watch_exit(_: mpsc::Sender<Event>) -> Result<()> {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // The handle stays open until the process ends.
        let supervised = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0;
        ensure!(
            supervised,
            "Cannot supervise the engine: {}",
            io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Keeps shortcuts and transcription responsive on a busy computer.
pub fn raise_priority() -> Result<()> {
    ensure!(
        unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) } != 0,
        "Cannot raise Dictate's CPU priority"
    );
    Ok(())
}

/// The job ends the process. Windows does not pass on the raised priority by itself.
pub fn end_with_app(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS);
}

pub fn free_space(folder: &Path) -> Option<u64> {
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0;
    (unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) } != 0)
        .then_some(free)
}
