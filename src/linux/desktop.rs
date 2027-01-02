//! The tray icon and its menu, pasting text, and the single running instance.
use super::{call, clipboard::Clipboard, hotkeys::Hotkeys};
use crate::{
    app::Event,
    config::{Config, OutputMode},
    hotkey::{Assign, LANGUAGES},
    panel::{SWITCHES, State},
};
use anyhow::{Context, Result, bail, ensure};
use ksni::{
    ToolTip, Tray,
    blocking::{Handle, TrayMethods},
    menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem, Submenu},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use zbus::{
    Connection, Variant, block_on, connection,
    fdo::{RequestNameFlags, RequestNameReply},
    interface,
};

const NAME: &str = "io.github.patrickiel.Dictate";
const PATH: &str = "/io/github/patrickiel/Dictate";
const IDLE_ICON: &str = "dictate-symbolic";
const RECORDING_ICON: &str = "dictate-recording";
const OUTPUTS: [(&str, OutputMode); 3] = [
    ("Paste", OutputMode::Paste),
    ("Copy", OutputMode::Copy),
    ("Type", OutputMode::Type),
];

struct Service(mpsc::Sender<Event>);

/// Other programs, such as the build script, can ask Dictate to quit.
#[interface(name = "io.github.patrickiel.Dictate1")]
impl Service {
    fn quit(&self) {
        let _ = self.0.send(Event::Exit);
    }
}

pub struct Desktop {
    tray: Handle<Menu>,
    /// Connected when it is needed.
    clipboard: Option<Clipboard>,
    _instance: Connection,
}

impl Desktop {
    pub fn new(events: mpsc::Sender<Event>, state: &State) -> Result<Self> {
        let instance = single_instance(events.clone())?;
        exit_with_session(&instance, events.clone())?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let icons = runtime
            .unwrap_or_else(std::env::temp_dir)
            .join("dictate-icons");
        if let Err(error) = write_icons(&icons) {
            eprintln!("Cannot write the tray icons: {error}");
        }
        let menu = Menu {
            events,
            state: state.clone(),
            icons,
        };
        // At login, Dictate can start before the panel does.
        let tray = menu
            .assume_sni_available(true)
            .spawn()
            .context("Cannot show the tray icon")?;
        Ok(Self {
            tray,
            clipboard: None,
            _instance: instance,
        })
    }

    pub fn render(&mut self, state: &State) {
        let state = state.clone();
        self.tray.update(|menu| menu.state = state);
    }

    pub fn copy(&mut self, text: &str) -> Result<()> {
        self.clipboard()?.copy(text)
    }

    /// Pastes into the focused app. `keep` leaves the text on the clipboard.
    pub fn paste(&mut self, text: &str, keep: bool, hotkeys: &Hotkeys) -> Result<()> {
        let clipboard = self.clipboard()?;
        let taken = clipboard
            .offer(text, keep)
            .context("Could not preserve clipboard; transcript retained (Copy last)")?;
        hotkeys.paste()?;
        let result = if keep {
            "copied to clipboard"
        } else {
            "transcript retained (Copy last)"
        };
        ensure!(
            taken.recv().is_ok(),
            "The active app did not take the text (Shift+Insert); {result}"
        );
        Ok(())
    }

    fn clipboard(&mut self) -> Result<&Clipboard> {
        // The connection ends when Xwayland does.
        if !self.clipboard.as_ref().is_some_and(Clipboard::running) {
            self.clipboard = Some(Clipboard::new()?);
        }
        Ok(self.clipboard.as_ref().unwrap())
    }

    /// Whether the app that the recording was started for is still focused. GNOME does
    /// not tell.
    pub fn focused(&self) -> bool {
        true
    }
}

fn single_instance(events: mpsc::Sender<Event>) -> Result<Connection> {
    let builder = connection::Builder::session().serve_at(PATH, Service(events));
    let connection =
        block_on(builder.build()).context("Cannot connect to the desktop session bus")?;
    let request = connection.request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE);
    match block_on(request) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(connection),
        Ok(_) | Err(zbus::Error::NameTaken) => bail!(
            "Dictate is already running. Quit it from its tray menu before starting another instance."
        ),
        Err(error) => Err(error).context("Cannot register Dictate on the session bus"),
    }
}

/// Quits when the session bus ends. After a crash of GNOME, Dictate could otherwise stay
/// behind without tray and overlay, hold the keyboard, and not be seen by the instance
/// that the next session starts.
fn exit_with_session(connection: &Connection, events: mpsc::Sender<Event>) -> Result<()> {
    let connection = connection.clone();
    thread::Builder::new()
        .name("session".into())
        .spawn(move || {
            block_on(connection.closed());
            let _ = events.send(Event::Exit);
        })
        .context("Cannot watch the desktop session")?;
    Ok(())
}

/// The panel loads icons from files.
fn write_icons(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    for (name, contents) in [
        (
            IDLE_ICON,
            include_str!("../../assets/linux/dictate-symbolic.svg"),
        ),
        (
            RECORDING_ICON,
            include_str!("../../assets/linux/dictate-recording.svg"),
        ),
    ] {
        std::fs::write(folder.join(format!("{name}.svg")), contents)?;
    }
    Ok(())
}

struct Menu {
    events: mpsc::Sender<Event>,
    state: State,
    icons: PathBuf,
}

impl Menu {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn set(&self, change: impl FnOnce(&mut Config) + Send + 'static) {
        self.send(Event::Configure(Box::new(change)));
    }

    fn microphones(&self) -> MenuItem<Self> {
        let microphones = self.state.microphones.clone();
        let names: Vec<_> = microphones
            .iter()
            .map(|choice| choice.name.clone())
            .collect();
        let selected = self.state.microphone();
        let name = names.get(selected).cloned().unwrap_or_default();
        let choices = radio(selected, names, move |menu, index| {
            let id = microphones[index].id.clone();
            menu.set(|config| config.microphone_id = id);
        });
        let refresh = action("Refresh", |menu| menu.send(Event::RefreshMicrophones));
        let label = format!("Microphone: {name}");
        submenu(&label, self.state.settings_enabled, vec![choices, refresh])
    }

    /// A submenu for each language, and one to add another.
    fn languages(&self) -> MenuItem<Self> {
        let count = self.state.config.languages.len();
        let mut items = Vec::new();
        for (index, (name, hotkey)) in self.state.languages().enumerate() {
            let code = self.state.config.languages[index].language.code();
            let selected = LANGUAGES.iter().position(|(known, _)| *known == code);
            let selected = selected.unwrap_or(0);
            let names = LANGUAGES.iter().map(|(_, name)| (*name).into());
            let choices = radio(selected, names, move |menu, choice| {
                let language = LANGUAGES[choice].0.parse();
                menu.set(move |config| {
                    if let (Some(entry), Ok(language)) = (config.languages.get_mut(index), language)
                    {
                        entry.language = language;
                    }
                });
            });
            let change = action("Change hotkey…", move |menu| {
                menu.send(Event::AssignHotkey(Assign::Change(index)));
            });
            let remove = if count > 1 {
                action("Remove", move |menu| {
                    menu.set(move |config| config.remove_language(index));
                })
            } else {
                info("Remove")
            };
            let entry = vec![change, remove, MenuItem::Separator, choices];
            items.push(submenu(&format!("{name}: {hotkey}"), true, entry));
        }
        let add = LANGUAGES.iter().map(|(code, name)| {
            action(name, |menu| {
                if let Ok(language) = code.parse() {
                    menu.send(Event::AssignHotkey(Assign::Add(language)));
                }
            })
        });
        items.extend([
            MenuItem::Separator,
            submenu("Add language", true, add.collect()),
        ]);
        submenu("Languages and hotkeys", self.state.settings_enabled, items)
    }

    fn outputs(&self) -> MenuItem<Self> {
        let output = self.state.config.output;
        let selected = OUTPUTS.iter().position(|(_, mode)| *mode == output);
        let selected = selected.unwrap_or(0);
        let names = OUTPUTS.map(|(name, _)| name.into());
        let choices = radio(selected, names, |menu, index| {
            menu.set(move |config| config.output = OUTPUTS[index].1);
        });
        let label = format!("Text output: {}", OUTPUTS[selected].0);
        submenu(&label, true, vec![choices])
    }

    /// Rarely changed settings, kept out of the main menu.
    fn settings(&self) -> MenuItem<Self> {
        let mut config = self.state.config.clone();
        let mut items = Vec::new();
        for &(label, setting, always) in SWITCHES {
            let checked = *setting(&mut config);
            let item = CheckmarkItem {
                label: label.into(),
                checked,
                enabled: always || self.state.settings_enabled,
                activate: Box::new(move |menu: &mut Self, _| {
                    menu.set(move |config| *setting(config) = !checked);
                }),
                ..Default::default()
            };
            items.push(item.into());
        }
        items.push(MenuItem::Separator);
        items.push(info(concat!("Version ", env!("DICTATE_BUILD_VERSION"))));
        submenu("Settings", true, items)
    }
}

impl Tray for Menu {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "dictate".into()
    }
    fn title(&self) -> String {
        "Dictate".into()
    }
    fn icon_theme_path(&self) -> String {
        self.icons.display().to_string()
    }
    fn icon_name(&self) -> String {
        if self.state.recording {
            RECORDING_ICON.into()
        } else {
            IDLE_ICON.into()
        }
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: format!("Dictate: {}", self.state.status),
            description: self.state.detail.clone(),
            ..Default::default()
        }
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let state = &self.state;
        let mut items = vec![info(&state.status)];
        if !state.detail.is_empty() {
            items.push(message(&state.detail));
        }
        if !state.notice.is_empty() && state.notice != state.detail {
            // Transcripts, also unfinished ones, stay out of the notification list.
            let transcript = state.has_transcript || !state.settings_enabled;
            items.push(if transcript {
                info(&single_line(&state.notice, state.recording))
            } else {
                message(&state.notice)
            });
        }
        if state.keyboard_access_needed {
            items.push(action("Grant keyboard access…", |menu| {
                menu.send(Event::GrantKeyboardAccess);
            }));
        }
        if state.microphone_muted {
            items.push(action("Unmute microphone", |menu| {
                menu.send(Event::UnmuteMicrophone);
            }));
        }
        items.push(if state.has_transcript {
            action("Copy last transcript", |menu| menu.send(Event::CopyLast))
        } else {
            info("Copy last transcript")
        });
        let appearance = "Appearance…";
        let appearance = if state.settings_enabled {
            action(appearance, |menu| menu.send(Event::Appearance(true)))
        } else {
            info(appearance)
        };
        items.extend([
            MenuItem::Separator,
            self.languages(),
            self.microphones(),
            self.outputs(),
            appearance,
            self.settings(),
            MenuItem::Separator,
            action("Quit Dictate", |menu| menu.send(Event::Exit)),
        ]);
        items
    }
}

/// A single underscore in a menu label marks an access key.
fn escape(text: &str) -> String {
    text.replace('_', "__")
}

fn action(label: &str, run: impl Fn(&mut Menu) + Send + 'static) -> MenuItem<Menu> {
    let item = StandardItem {
        label: escape(label),
        activate: Box::new(move |menu: &mut Menu, _| run(menu)),
        ..Default::default()
    };
    item.into()
}

fn info(label: &str) -> MenuItem<Menu> {
    let item = StandardItem {
        label: escape(label),
        enabled: false,
        ..Default::default()
    };
    item.into()
}

/// One line of text. If it is cut off, a click shows all of it.
fn message(text: &str) -> MenuItem<Menu> {
    let line = single_line(text, false);
    if !line.ends_with('…') {
        return info(&line);
    }
    let text = text.to_string();
    action(&line, move |_| {
        let text = text.clone();
        thread::spawn(move || show_error(&text));
    })
}

fn submenu(label: &str, enabled: bool, submenu: Vec<MenuItem<Menu>>) -> MenuItem<Menu> {
    let item = Submenu {
        label: escape(label),
        enabled,
        submenu,
        ..Default::default()
    };
    item.into()
}

fn radio(
    selected: usize,
    names: impl IntoIterator<Item = String>,
    select: impl Fn(&mut Menu, usize) + Send + 'static,
) -> MenuItem<Menu> {
    let option = |name: String| RadioItem {
        label: escape(&name),
        ..Default::default()
    };
    let group = RadioGroup {
        selected,
        select: Box::new(move |menu: &mut Menu, index, _| select(menu, index)),
        options: names.into_iter().map(option).collect(),
    };
    group.into()
}

/// Fits a text on one menu line, keeping its start or its latest words.
fn single_line(text: &str, latest: bool) -> String {
    const WIDTH: usize = 48;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = text.chars().count();
    if count <= WIDTH {
        return text;
    }
    if latest {
        let end: String = text.chars().skip(count + 1 - WIDTH).collect();
        return format!("…{}", end.trim_start());
    }
    let start: String = text.chars().take(WIDTH - 1).collect();
    format!("{}…", start.trim_end())
}

/// Shows a desktop notification, without waiting for it.
pub fn notify(message: String) {
    thread::spawn(move || show_notification(&message));
}

/// Shows an error as a desktop notification.
pub fn show_error(message: &str) {
    eprintln!("{message}");
    show_notification(message);
}

fn show_notification(message: &str) {
    let name = "org.freedesktop.Notifications";
    let path = "/org/freedesktop/Notifications";
    let (replaces, icon, title, timeout) = (0u32, "dictate", "Dictate", -1i32);
    let (actions, hints) = ([""; 0], HashMap::<&str, Variant>::new());
    let notification = (
        "Dictate",
        replaces,
        icon,
        title,
        message,
        &actions[..],
        hints,
        timeout,
    );
    if let Err(error) = call(name, path, name, "Notify", &notification) {
        eprintln!("Cannot show a notification: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_text_stays_on_one_line() {
        assert_eq!(single_line("Hello\nworld ", false), "Hello world");
        let long = format!("start {}end", "word ".repeat(200));
        let start = single_line(&long, false);
        let latest = single_line(&long, true);
        assert!(start.starts_with("start") && start.ends_with('…'));
        assert!(latest.starts_with('…') && latest.ends_with("end"));
        assert!(start.chars().count() <= 48 && latest.chars().count() <= 48);
        assert_eq!(escape("alsa_input"), "alsa__input");
    }

    #[test]
    fn dictate_exits_when_the_session_bus_ends() {
        use std::{
            io::{BufRead, BufReader},
            process::{Command, Stdio},
            time::Duration,
        };
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        let mut output = BufReader::new(bus.stdout.take().unwrap());
        output.read_line(&mut address).unwrap();
        let builder = connection::Builder::address(address.trim());
        let connection = block_on(builder.build()).unwrap();
        let (events, incoming) = mpsc::channel();
        exit_with_session(&connection, events).unwrap();
        let early = incoming.recv_timeout(Duration::from_millis(300));
        bus.kill().unwrap();
        bus.wait().unwrap();
        assert!(early.is_err(), "quit while the session was running");
        let event = incoming.recv_timeout(Duration::from_secs(5));
        assert!(matches!(event, Ok(Event::Exit)));
    }

    #[test]
    fn every_menu_setting_is_offered_with_its_saved_value() {
        let (events, incoming) = mpsc::channel();
        let mut menu = Menu {
            events,
            state: State {
                settings_enabled: true,
                ..State::default()
            },
            icons: PathBuf::new(),
        };
        menu.state.hotkeys = vec!["Ctrl+Space".into(), "Alt+Space".into()];
        let mut submenus = HashMap::new();
        for item in menu.menu() {
            if let MenuItem::Submenu(item) = item {
                submenus.insert(item.label, item.submenu);
            }
        }
        // Clicking a choice or switch changes that setting and nothing else.
        let mut change = |item: MenuItem<Menu>, index| {
            match item {
                MenuItem::RadioGroup(item) => (item.select)(&mut menu, index, None),
                MenuItem::Checkmark(item) => (item.activate)(&mut menu, None),
                _ => panic!("not a setting"),
            }
            let mut config = Config::default();
            match incoming.try_recv() {
                Ok(Event::Configure(change)) => change(&mut config),
                _ => panic!("no change"),
            }
            config
        };
        let output = submenus.remove("Text output: Paste").unwrap().remove(0);
        let copying = Config {
            output: OutputMode::Copy,
            ..Config::default()
        };
        assert_eq!(change(output, 1), copying);
        let mut languages = submenus.remove("Languages and hotkeys").unwrap();
        let MenuItem::Submenu(mut german) = languages.remove(1) else {
            panic!("not a language");
        };
        assert_eq!(german.label, "German: Alt+Space");
        let MenuItem::RadioGroup(choices) = &german.submenu[3] else {
            panic!("not the choices");
        };
        assert_eq!(choices.options[choices.selected].label, "German");
        let changed = change(german.submenu.remove(3), 9);
        assert_eq!(changed.languages[1].language.name(), "French");
        assert_eq!(changed.hotkeys(), Config::default().hotkeys());
        let settings = submenus.remove("Settings").unwrap();
        for (item, (label, setting, _)) in settings.into_iter().zip(SWITCHES) {
            assert!(matches!(&item, MenuItem::Checkmark(item) if item.label == *label));
            let mut expected = Config::default();
            *setting(&mut expected) ^= true;
            assert_eq!(change(item, 0), expected);
        }
    }
}
