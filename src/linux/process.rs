//! Child processes, signals, and disk space.
use crate::app::Event;
use anyhow::{Context, Result};
use nix::sys::{
    prctl::set_pdeathsig,
    signal::{SigSet, Signal},
    statvfs::statvfs,
};
use std::{
    fs, os::unix::process::CommandExt, path::Path, process::Command, sync::mpsc, thread,
    time::Duration,
};

pub use super::priority::raise as raise_priority;

/// Turns SIGINT/SIGTERM/SIGHUP into a normal exit so playback mute is restored.
pub fn watch_exit(events: mpsc::Sender<Event>) -> Result<()> {
    let signals: SigSet = [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]
        .into_iter()
        .collect();
    // Block in this thread before others start, so they inherit the mask.
    signals
        .thread_block()
        .context("Cannot install signal handling")?;
    thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            if signals.wait().is_ok() {
                let _ = events.send(Event::Exit);
            }
        })
        .context("Cannot install signal handling")?;
    Ok(())
}

/// Must be called on the main thread: the process ends with the thread that starts it,
/// even after a crash.
pub fn end_with_app(command: &mut Command) {
    // SAFETY: prctl may be called between fork and exec.
    unsafe { command.pre_exec(|| Ok(set_pdeathsig(Signal::SIGKILL)?)) };
}

pub fn free_space(folder: &Path) -> Option<u64> {
    let info = statvfs(folder).ok()?;
    Some(info.blocks_available() * info.fragment_size())
}

/// How long a process has kept the CPU busy so far, with all of its threads.
pub fn cpu_time(id: u32) -> Option<Duration> {
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The name in parentheses can contain anything. Two of the numbers after it are the
    // time in the program and in the kernel, in hundredths of a second.
    let numbers = stat.rsplit_once(')')?.1.split_whitespace().skip(11).take(2);
    let hundredths: u64 = numbers
        .filter_map(|number| number.parse::<u64>().ok())
        .sum();
    Some(Duration::from_millis(hundredths * 10))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn cpu_time_grows_with_work() {
        let id = std::process::id();
        let before = cpu_time(id).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(100) {}
        assert!(cpu_time(id).unwrap() > before);
        assert_eq!(cpu_time(u32::MAX), None);
    }
}
