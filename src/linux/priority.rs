//! Keeps dictation responsive on a busy computer. Dictate's systemd user scope gets the
//! highest CPU weight, so shortcuts, forwarded typing and transcription run ahead of
//! background jobs, and no swap, so a warm model stays in RAM. The engine inherits it.
//!
//! GNOME moves an app into a scope of its own, `app-gnome-<app>-<pid>.scope`, just after
//! launching it, so a scope that Dictate started for itself would lose that race.
//! Launched that way, Dictate raises GNOME's scope; otherwise it starts one.
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    thread,
    time::{Duration, Instant},
};
use zbus::{DynamicType, Variant};

/// systemd's maximum. Other apps have 100.
const CPU_WEIGHT: u64 = 10_000;
/// A process moves to its scope within milliseconds. Past this, it is not coming.
const SCOPE_TIME: Duration = Duration::from_secs(2);

type Properties = Vec<(&'static str, Variant<'static>)>;

pub fn raise() -> Result<()> {
    let pid = std::process::id();
    let mut properties: Properties = vec![
        ("CPUWeight", CPU_WEIGHT.into()),
        ("MemorySwapMax", 0u64.into()),
    ];
    if launched_from_desktop(pid)
        && let Some(scope) = wait_for_scope(|unit| is_launcher_scope(unit, pid))
    {
        return systemd("SetUnitProperties", &(scope, true, properties));
    }
    let scope = format!("app-dictate-{pid}.scope");
    properties.extend([
        ("Description", "Dictate".into()),
        ("Slice", "app.slice".into()),
        ("PIDs", vec![pid].into()),
    ]);
    let auxiliary: Vec<(&str, Properties)> = Vec::new();
    let unit = (&scope, "fail", properties, auxiliary);
    systemd("StartTransientUnit", &unit)?;
    // An engine that starts right after this must start inside the scope too.
    wait_for_scope(|unit| unit == scope).context("Dictate's priority scope did not start")?;
    Ok(())
}

/// Calls the systemd instance that manages the user's session.
fn systemd(method: &str, arguments: &(impl Serialize + DynamicType)) -> Result<()> {
    let (name, path) = ("org.freedesktop.systemd1", "/org/freedesktop/systemd1");
    let interface = "org.freedesktop.systemd1.Manager";
    super::call(name, path, interface, method, arguments)
        .context("Cannot raise Dictate's CPU priority")
}

/// GIO marks the apps that it launches from a desktop file, as GNOME Shell does.
fn launched_from_desktop(pid: u32) -> bool {
    std::env::var("GIO_LAUNCHED_DESKTOP_FILE_PID").is_ok_and(|value| value == pid.to_string())
}

fn is_launcher_scope(unit: &str, pid: u32) -> bool {
    unit.starts_with("app-") && unit.ends_with(&format!("-{pid}.scope"))
}

/// Waits until this process is in the wanted systemd unit, and returns its name.
fn wait_for_scope(wanted: impl Fn(&str) -> bool) -> Option<String> {
    let deadline = Instant::now() + SCOPE_TIME;
    loop {
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let unit = cgroup.trim_end().rsplit('/').next();
        if let Some(unit) = unit.filter(|unit| wanted(unit)) {
            return Some(unit.into());
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_scope_that_gnome_made_for_this_process_is_raised() {
        assert!(is_launcher_scope(
            "app-gnome-dictate-1941433.scope",
            1941433
        ));
        // Still in the launcher's own scope, or another process's.
        for unit in [
            "app-gnome-dictate-17.scope",
            "org.gnome.Shell@wayland.service",
            "vte-spawn-1-7.scope",
            "",
        ] {
            assert!(!is_launcher_scope(unit, 7), "{unit}");
        }
    }

    /// Needs a systemd user session: `cargo test -- --ignored raises_priority`.
    /// Run it inside a launcher-style `app-gnome-<name>-<pid>.scope` with
    /// `GIO_LAUNCHED_DESKTOP_FILE_PID` set to check that path too.
    #[test]
    #[ignore = "needs a systemd user session"]
    fn raises_priority_on_a_real_session() {
        let pid = std::process::id();
        raise().unwrap();
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let path = cgroup.trim().strip_prefix("0::/").unwrap();
        let (slice, scope) = path.rsplit_once('/').unwrap();
        assert!(slice.ends_with("/app.slice"), "{path}");
        if launched_from_desktop(pid) {
            assert!(is_launcher_scope(scope, pid), "{path}")
        } else {
            assert_eq!(scope, format!("app-dictate-{pid}.scope"))
        }
        let folder = std::path::Path::new("/sys/fs/cgroup").join(path);
        let read = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap();
        assert_eq!(read("cpu.weight").trim(), "10000");
        assert_eq!(read("memory.swap.max").trim(), "0");
        // Exiting at once can race systemd's watch and leave an empty scope.
        thread::sleep(Duration::from_secs(1));
    }
}
