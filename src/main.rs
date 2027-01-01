#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod app;
mod audio;
mod config;
mod convert;
mod draft;
mod engine;
mod hotkey;
mod keyboard;
mod panel;
#[cfg_attr(target_os = "linux", path = "linux/mod.rs")]
#[cfg_attr(windows, path = "windows/mod.rs")]
mod platform;
mod protocol;
mod resample;
mod resources;

use anyhow::Result;
use config::{Config, Paths};
use std::{path::Path, sync::mpsc};

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["--version"] => {
            println!("Dictate {}", env!("DICTATE_BUILD_VERSION"));
            return Ok(());
        }
        [resources::INSTALL_ARGUMENT, folder] => {
            return resources::run_installer(Path::new(folder));
        }
        #[cfg(target_os = "linux")]
        ["--install-permissions"] => return platform::permissions::install(),
        _ => {}
    }
    let paths = Paths::detect()?;
    paths.create()?;
    let config = Config::load(&paths.config)?;
    if args == ["--smoke-test"] {
        return smoke_test(&paths, &config);
    }
    let (events, incoming) = mpsc::channel();
    platform::process::watch_exit(events.clone())?;
    app::App::new(events, paths, config)?.run(incoming);
    Ok(())
}

/// Prints what works on this computer.
fn smoke_test(paths: &Paths, config: &Config) -> Result<()> {
    let microphones = audio::microphones(&config.microphone_id)?;
    eprintln!("Microphone choices: {}", microphones.len());
    for microphone in &microphones {
        let id = microphone.id.as_deref().unwrap_or("default");
        eprintln!("  {} ({id})", microphone.name);
    }
    match audio::playback_muted() {
        Ok(muted) => eprintln!("Playback mute API: accessible (read-only check, muted: {muted})"),
        Err(error) => eprintln!("Playback mute API unavailable in this session: {error:#}"),
    }
    platform::smoke_test();
    eprintln!("Resources ready: {}", resources::ready(&paths.data));
    eprintln!(
        "Data: {}; configuration: {}",
        paths.data.display(),
        paths.config.display()
    );
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if let Err(error) = run(&args) {
        if args.is_empty() {
            platform::desktop::show_error(&format!("{error:#}"));
        } else {
            eprintln!("{error:#}");
        }
        std::process::exit(1);
    }
}
