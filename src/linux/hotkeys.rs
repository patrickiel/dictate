//! Global shortcuts on Wayland. Physical keyboards are grabbed through evdev, and
//! every key that Dictate does not consume is forwarded through a uinput keyboard.
//! Pointer devices are only read, to reject shortcuts with held mouse buttons.
use crate::{app::Event, keyboard::*, platform::keymap::Keymap};
use anyhow::{Context, Result, ensure};
use evdev::{
    AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, LedCode,
    RelativeAxisCode, raw_stream::RawDevice, uinput::VirtualDevice,
};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::inotify::{AddWatchFlags, InitFlags, Inotify},
};
use std::{
    collections::BTreeSet,
    io,
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

const DEVICES: &str = "/dev/input";
const INSERT: u16 = 110;
const MODIFIERS: [u16; 8] = [
    LEFT_CTRL,
    RIGHT_CTRL,
    LEFT_ALT,
    ALTGR,
    LEFT_SHIFT,
    RIGHT_SHIFT,
    LEFT_SUPER,
    RIGHT_SUPER,
];
/// In the order of `Keyboard::locks`.
const LOCK_LEDS: [LedCode; 3] = [LedCode::LED_CAPSL, LedCode::LED_NUML, LedCode::LED_SCROLLL];
const ACCESS_HINT: &str = "Dictate needs access to keyboards and /dev/uinput. Choose “Grant keyboard access” in Dictate's tray menu (or install the .deb), then try again.";
const NOT_INSERTED: &str = "Could not insert; transcript retained (Copy last)";

/// The virtual keyboard and what the physical ones are doing.
pub struct Hotkeys {
    keyboard: Arc<Mutex<Keyboard>>,
    output: Arc<Mutex<VirtualDevice>>,
}

impl Hotkeys {
    /// Listens until the app ends. Reports with `HotkeyError` if that is impossible.
    pub fn start(keyboard: &Arc<Mutex<Keyboard>>, events: mpsc::Sender<Event>) -> Result<Self> {
        let output = Arc::new(Mutex::new(virtual_keyboard()?));
        let watch = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
        // Permissions arrive after the device itself, as a change of attributes.
        let changes = AddWatchFlags::IN_CREATE | AddWatchFlags::IN_ATTRIB;
        watch
            .add_watch(DEVICES, changes)
            .context("Cannot watch input devices")?;
        let mut listener = Listener {
            keyboard: keyboard.clone(),
            output: output.clone(),
            watch,
            sources: Vec::new(),
        };
        let mut denied = false;
        for node in std::fs::read_dir(DEVICES).into_iter().flatten().flatten() {
            if let Err(error) = listener.open(&node.path()) {
                denied |= error.kind() == io::ErrorKind::PermissionDenied;
            }
        }
        let keyboards = listener.sources.iter().filter(|source| source.keyboard);
        let leds: Vec<_> = keyboards
            .map(|source| source.device.get_led_state().unwrap_or_default())
            .collect();
        // Without any keyboard, the listener waits for one.
        ensure!(!(denied && leds.is_empty()), ACCESS_HINT);
        let locks = LOCK_LEDS.map(|led| leds.iter().any(|leds| leds.contains(led)));
        keyboard.lock().unwrap().reset(BTreeSet::new(), locks);
        thread::Builder::new()
            .name("dictation-keys".into())
            .spawn(move || {
                if let Err(error) = listener.run() {
                    let _ = events.send(Event::HotkeyError(format!(
                        "The dictation key listener stopped ({error}): restart Dictate"
                    )));
                }
            })
            .context("Cannot start dictation key listener")?;
        Ok(Self {
            keyboard: keyboard.clone(),
            output,
        })
    }

    /// Whether a key is held that would alter inserted text.
    pub fn modifiers_held(&self) -> bool {
        let keyboard = self.keyboard.lock().unwrap();
        MODIFIERS.iter().any(|key| keyboard.held.contains(key))
    }

    /// Pastes into the focused app. Shift+Insert also works in terminals.
    pub fn paste(&self) -> Result<()> {
        tap(&mut self.output.lock().unwrap(), INSERT, &[LEFT_SHIFT]).context(NOT_INSERTED)
    }

    /// Types into the focused app. Returns false, having typed nothing, if a character
    /// needs another way.
    pub fn type_text(&self, text: &str) -> Result<bool> {
        let keyboard = self.keyboard.lock().unwrap();
        let characters = keyboard
            .keymap
            .as_ref()
            .map(Keymap::characters)
            .filter(|_| !keyboard.locks[0]) // Caps Lock
            .unwrap_or_default();
        drop(keyboard);
        let keys: Option<Vec<_>> = text
            .chars()
            .filter(|character| *character != '\r')
            .map(|character| characters.get(&character))
            .collect();
        let Some(keys) = keys else {
            return Ok(false);
        };
        // Physical keys wait until everything is typed.
        let mut output = self.output.lock().unwrap();
        for (key, modifiers) in keys {
            tap(&mut output, *key, modifiers).context(NOT_INSERTED)?;
            // The compositor's queue for a keyboard is short.
            thread::sleep(Duration::from_millis(1));
        }
        Ok(true)
    }
}

fn virtual_keyboard() -> Result<VirtualDevice> {
    // Keyboard keys only: pointer button codes would make this look like a mouse.
    let keys: AttributeSet<KeyCode> = (1..0x100).chain(0x160..0x2ff).map(KeyCode::new).collect();
    let device = VirtualDevice::builder().and_then(|builder| {
        builder
            .name("Dictate virtual keyboard")
            .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1209, 0xd1c7, 1))
            .with_keys(&keys)?
            // Never used. It doubles the queue that the kernel keeps for each reader.
            .with_relative_axes(&AttributeSet::from_iter([RelativeAxisCode::REL_MISC]))?
            .build()
    });
    device.map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => anyhow::anyhow!(ACCESS_HINT),
        _ => anyhow::anyhow!("Cannot create the virtual keyboard: {error}"),
    })
}

/// One key press with held modifiers, as a person would type it.
fn tap(output: &mut VirtualDevice, key: u16, modifiers: &[u16]) -> io::Result<()> {
    let down = modifiers.iter().chain([&key]).map(|&key| (key, 1));
    let up = [&key].into_iter().chain(modifiers.iter().rev());
    for (key, value) in down.chain(up.map(|&key| (key, 0))) {
        output.emit(&[InputEvent::new(EventType::KEY.0, key, value)])?;
    }
    Ok(())
}

struct Source {
    device: RawDevice,
    path: PathBuf,
    keyboard: bool,
    /// Keyboards are grabbed at a moment when no key is held, so the compositor never
    /// sees a press whose release goes to the virtual keyboard.
    grabbed: bool,
    held: BTreeSet<u16>,
}

impl Source {
    /// A grabbed keyboard ignores the desktop's LED changes, so lock keys are mirrored.
    fn show_locks(&mut self, locks: [bool; 3]) {
        let led = |(led, on): (LedCode, bool)| InputEvent::new(EventType::LED.0, led.0, on.into());
        let leds: Vec<_> = LOCK_LEDS.into_iter().zip(locks).map(led).collect();
        let _ = self.device.send_events(&leds);
    }
}

struct Listener {
    keyboard: Arc<Mutex<Keyboard>>,
    output: Arc<Mutex<VirtualDevice>>,
    watch: Inotify,
    sources: Vec<Source>,
}

impl Listener {
    fn run(mut self) -> Result<()> {
        loop {
            self.grab();
            let watch = std::iter::once(self.watch.as_fd());
            let devices = self.sources.iter().map(|source| source.device.as_fd());
            let mut inputs: Vec<_> = watch
                .chain(devices)
                .map(|input| PollFd::new(input, PollFlags::POLLIN))
                .collect();
            // No timeout: the listener sleeps until input or hotplug.
            match poll(&mut inputs, PollTimeout::NONE) {
                Err(Errno::EINTR) => continue,
                result => result?,
            };
            let ready: Vec<_> = inputs
                .iter()
                .map(|input| input.any() != Some(false))
                .collect();
            // From the end, so removing a device does not move the unread ones.
            for index in (1..ready.len()).rev().filter(|&index| ready[index]) {
                self.read(index - 1)?;
            }
            if ready[0] {
                for change in self.watch.read_events()? {
                    if let Some(name) = change.name {
                        let _ = self.open(&Path::new(DEVICES).join(name));
                    }
                }
            }
        }
    }

    /// Reads a keyboard or pointer from now on, and ignores other devices.
    fn open(&mut self, path: &Path) -> io::Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !name.starts_with("event") || self.sources.iter().any(|source| source.path == path) {
            return Ok(());
        }
        let device = RawDevice::open(path)?;
        // Generated input, which includes the virtual keyboard's own, does not count.
        if device.input_id().bus_type() == BusType::BUS_VIRTUAL {
            return Ok(());
        }
        let has = |key| {
            device
                .supported_keys()
                .is_some_and(|keys| keys.contains(key))
        };
        let moves = device
            .supported_relative_axes()
            .is_some_and(|axes| axes.contains(RelativeAxisCode::REL_X))
            || device
                .supported_absolute_axes()
                .is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_X));
        let keyboard = has(KeyCode::KEY_SPACE) && has(KeyCode::KEY_ENTER) && !moves;
        if keyboard || has(KeyCode::BTN_LEFT) {
            fcntl(device.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
            self.sources.push(Source {
                device,
                path: path.into(),
                keyboard,
                grabbed: false,
                held: BTreeSet::new(),
            });
        }
        Ok(())
    }

    fn grab(&mut self) {
        let waiting = |source: &&mut Source| source.keyboard && !source.grabbed;
        for source in self.sources.iter_mut().filter(waiting) {
            let keys = source.device.get_key_state();
            if keys.is_ok_and(|keys| keys.iter().next().is_none()) && source.device.grab().is_ok() {
                source.grabbed = true;
                source.show_locks(self.keyboard.lock().unwrap().locks);
            }
        }
    }

    fn read(&mut self, index: usize) -> Result<()> {
        let source = &mut self.sources[index];
        let events = source
            .device
            .fetch_events()
            .map(Iterator::collect::<Vec<_>>);
        match events {
            Ok(events) => {
                for event in events {
                    self.handle(index, event)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => {
                // Keys held on an unplugged keyboard would otherwise stay down.
                for key in std::mem::take(&mut source.held) {
                    self.handle(index, InputEvent::new(EventType::KEY.0, key, 0))?;
                }
                self.sources.swap_remove(index);
            }
        }
        Ok(())
    }

    fn handle(&mut self, index: usize, event: InputEvent) -> Result<()> {
        let source = &mut self.sources[index];
        let (key, down) = (event.code(), event.value() != 0);
        let button = (MOUSE..MOUSE + 5).contains(&key);
        // Keys that are not grabbed have reached the apps already.
        if event.event_type() != EventType::KEY || !(source.grabbed || button) {
            return Ok(());
        }
        if down {
            source.held.insert(key);
        } else {
            source.held.remove(&key);
        }
        let mut keyboard = self.keyboard.lock().unwrap();
        let before = keyboard.locks;
        let consumed = keyboard.input(key, down);
        let (locks, mask) = (keyboard.locks, keyboard.take_menu_mask());
        drop(keyboard);
        let mut output = self.output.lock().unwrap();
        if mask {
            // Ctrl breaks the tap of Alt or Super, which would open a menu or the overview.
            tap(&mut output, LEFT_CTRL, &[])?;
        }
        if source.grabbed && !consumed {
            output.emit(&[event])?;
        }
        if locks != before {
            for source in self.sources.iter_mut().filter(|source| source.grabbed) {
                source.show_locks(locks);
            }
        }
        Ok(())
    }
}
