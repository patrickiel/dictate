//! Keyboard access for the portable build; the `.deb` installs the rule itself.
use crate::app::Event;
use anyhow::{Context, Result, ensure};
use std::{process::Command, sync::mpsc, thread};

const UDEV_RULES: &str = include_str!("../../assets/70-dictate.rules");
const UDEV_RULES_PATH: &str = "/etc/udev/rules.d/70-dictate.rules";

/// Asks for administrator permission and reports with `KeyboardAccessGranted`.
pub fn grant(events: mpsc::Sender<Event>) {
    thread::spawn(move || {
        let result = (|| -> Result<()> {
            let status = Command::new("pkexec")
                .arg(std::env::current_exe()?)
                .arg("--install-permissions")
                .status()
                .context("Cannot ask for administrator permission (pkexec)")?;
            ensure!(status.success(), "Keyboard access was not granted");
            Ok(())
        })();
        let _ = events.send(Event::KeyboardAccessGranted(
            result.map_err(|error| format!("{error:#}")),
        ));
    });
}

/// Entry point of `dictate --install-permissions`.
pub fn install() -> Result<()> {
    ensure!(
        nix::unistd::geteuid().is_root(),
        "Run as root, for example: pkexec {} --install-permissions",
        std::env::current_exe()?.display()
    );
    std::fs::write(UDEV_RULES_PATH, UDEV_RULES)
        .with_context(|| format!("Cannot write {UDEV_RULES_PATH}"))?;
    let _ = Command::new("modprobe").arg("uinput").status();
    for args in [
        &["control", "--reload"][..],
        &[
            "trigger",
            "--action=change",
            "--subsystem-match=input",
            "--subsystem-match=misc",
        ][..],
        &["settle", "--timeout=10"][..],
    ] {
        let status = Command::new("udevadm")
            .args(args)
            .status()
            .context("Cannot run udevadm")?;
        ensure!(status.success(), "udevadm {} failed", args.join(" "));
    }
    Ok(())
}
