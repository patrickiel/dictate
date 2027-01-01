//! The tray icon, the status and settings window, pasting text, and the single running
//! instance. The window has a thread of its own and shows the state it is given.
use super::{
    clipboard::{self, Clipboard},
    font,
    hotkeys::Hotkeys,
    icons::Icons,
    set_window_text, swap_color, target, wide, window_text,
};
use crate::{
    app::Event,
    audio::Microphone,
    config::{Config, OutputMode},
    hotkey::{Assign, LANGUAGES},
    panel::{SWITCHES, State},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, OnceCell, RefCell},
    io,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW, SystemServices::SS_NOPREFIX, Threading::CreateMutexW,
        },
        UI::{
            Controls::{Dialogs::*, EM_SETLIMITTEXT},
            HiDpi::*,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

/// Also how the build script finds a running Dictate, with the command `EXIT`.
const CLASS: PCWSTR = w!("MinimalLocalDictate");
/// The tray icon reports clicks with this message.
const TRAY: u32 = WM_APP;

// Commands, from the menu, the controls, or `Desktop`.
const RENDER: usize = 101;
const CLOSE: usize = 102;
const COPY: usize = 103;
const EXIT: usize = 106;
const SHOW: usize = 107;
// Controls.
const OUTPUT: usize = 104;
const MICROPHONE: usize = 109;
const REFRESH: usize = 110;
const UNMUTE: usize = 111;
const STATUS: usize = 112;
const DETAIL: usize = 113;
const TRANSCRIPT: usize = 114;
const LANGUAGE: usize = 115;
const HOTKEY: usize = 116;
const CHANGE: usize = 117;
const ADD: usize = 118;
const REMOVE: usize = 119;
const OPACITY: usize = 121;
const COLOR: usize = 122;
/// The first of `SWITCHES`.
const SWITCH: usize = 200;
/// The first choices in the menus of `CHANGE` and `ADD`.
const CHANGE_TO: usize = 300;
const ADD_NEW: usize = 400;

const OUTPUTS: [(&str, OutputMode); 3] = [
    ("Paste into active app", OutputMode::Paste),
    ("Copy to clipboard", OutputMode::Copy),
    ("Type into active app", OutputMode::Type),
];
const WIDTH: i32 = 534;
const HEIGHT: i32 = 700;

pub struct Desktop {
    window: HWND,
    state: Arc<Mutex<State>>,
    thread: Option<thread::JoinHandle<()>>,
    clipboard: Clipboard,
}

impl Desktop {
    pub fn new(events: mpsc::Sender<Event>, state: &State) -> Result<Self> {
        single_instance()?;
        let state = Arc::new(Mutex::new(state.clone()));
        let shown = state.clone();
        let (ready, window) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("window".into())
            .spawn(move || {
                if let Err(error) = run(events, shown, &ready) {
                    let _ = ready.send(Err(error));
                }
            })
            .context("Cannot create the Dictate window")?;
        let window = window.recv()?? as HWND;
        Ok(Self {
            window,
            state,
            thread: Some(thread),
            clipboard: Clipboard::new(window),
        })
    }

    fn command(&self, command: usize) {
        unsafe { PostMessageW(self.window, WM_COMMAND, command, 0) };
    }

    pub fn render(&mut self, state: &State) {
        *self.state.lock().unwrap() = state.clone();
        self.command(RENDER);
    }

    /// The window stays hidden until the tray icon opens it, except for the setup.
    pub fn show(&self) {
        self.command(SHOW);
    }

    pub fn copy(&mut self, text: &str) -> Result<()> {
        self.clipboard.copy(text)
    }

    /// Pastes into the focused app. `keep` leaves the text on the clipboard.
    pub fn paste(&mut self, text: &str, keep: bool, hotkeys: &Hotkeys) -> Result<()> {
        if keep {
            self.clipboard.copy(text)?;
            return hotkeys.paste();
        }
        let taken = self
            .clipboard
            .lend(text)
            .context("Could not preserve clipboard; transcript retained (Copy last)")?;
        hotkeys.paste()?;
        ensure!(
            taken.recv().is_ok(),
            "The active app did not take the text; transcript retained (Copy last)"
        );
        Ok(())
    }

    /// Whether the window that the recording was started for is still focused.
    pub fn focused(&self) -> bool {
        let focused = unsafe { GetForegroundWindow() };
        !focused.is_null() && focused == target() && focused != self.window
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.clipboard.restore(None);
        self.command(CLOSE);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Windows forgets the name when the app ends. Older versions use it as well.
fn single_instance() -> Result<()> {
    let instance = unsafe { CreateMutexW(null(), 0, w!("Local\\MinimalLocalSTT")) };
    let error = io::Error::last_os_error();
    ensure!(
        !instance.is_null(),
        "Cannot create the Dictate instance lock: {error}"
    );
    ensure!(
        error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32),
        "Dictate is already running. Quit it from the tray before starting another instance."
    );
    Ok(())
}

thread_local! {
    static WINDOW: OnceCell<Window> = const { OnceCell::new() };
}

/// Creates the window, reports it, and handles its messages until it closes.
fn run(
    events: mpsc::Sender<Event>,
    state: Arc<Mutex<State>>,
    ready: &mpsc::Sender<Result<usize>>,
) -> Result<()> {
    let window = Window::new(events, state)?;
    let hwnd = window.hwnd;
    WINDOW.with(|slot| slot.get_or_init(|| window).render());
    let _ = ready.send(Ok(hwnd as usize));
    unsafe {
        let mut message = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    Ok(())
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The first messages arrive while the window is being created.
    let handles = |window: &OnceCell<Window>| {
        let window = window.get();
        window.is_some_and(|window| window.handle(message, wp, lp))
    };
    if WINDOW.with(handles) {
        0
    } else {
        unsafe { DefWindowProcW(hwnd, message, wp, lp) }
    }
}

/// Messages arrive in the middle of others, so nothing here stays borrowed.
struct Window {
    hwnd: HWND,
    events: mpsc::Sender<Event>,
    state: Arc<Mutex<State>>,
    icons: Icons,
    /// The taskbar sends this message when it starts, also after a crash.
    taskbar_created: u32,
    /// What the list of microphones shows.
    microphones: RefCell<Vec<Microphone>>,
    /// And the list of languages.
    languages: RefCell<Vec<String>>,
    custom_colors: Cell<[u32; 16]>,
}

impl Window {
    fn new(events: mpsc::Sender<Event>, state: Arc<Mutex<State>>) -> Result<Self> {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
            let instance = GetModuleHandleW(null());
            let icons = Icons::load()?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hIcon: icons.window,
                hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                lpszClassName: CLASS,
                ..zeroed()
            });
            let dpi = GetDpiForSystem();
            let scale = |size| size * dpi as i32 / 96;
            let mut frame = RECT {
                right: scale(WIDTH),
                bottom: scale(HEIGHT),
                ..zeroed()
            };
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
            let hwnd = CreateWindowExW(
                0,
                CLASS,
                w!("Dictate · Local dictation"),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                frame.right - frame.left,
                frame.bottom - frame.top,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            ensure!(!hwnd.is_null(), "Cannot create the Dictate window");

            let normal = font(scale(15), FW_NORMAL, CLEARTYPE_QUALITY);
            let control = |class, text: &str, style, id, [x, y, width, height]: [i32; 4]| {
                let control = CreateWindowExW(
                    0,
                    class,
                    wide(text).as_ptr(),
                    WS_CHILD | WS_VISIBLE | style,
                    scale(x),
                    scale(y),
                    scale(width),
                    scale(height),
                    hwnd,
                    id as HMENU,
                    instance,
                    null(),
                );
                SendMessageW(control, WM_SETFONT, normal as usize, 1);
                control
            };
            // Device names and error messages can contain "&".
            let label = |text, id, place| control(w!("STATIC"), text, SS_NOPREFIX, id, place);
            let button = |text, id, place| control(w!("BUTTON"), text, WS_TABSTOP, id, place);
            let list = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
            let list = |id, place| control(w!("COMBOBOX"), "", list, id, place);

            let title = label("Dictate", 0, [24, 16, 324, 44]);
            let large = font(scale(30), FW_SEMIBOLD, CLEARTYPE_QUALITY);
            SendMessageW(title, WM_SETFONT, large as usize, 1);
            let about = concat!("Local dictation · ", env!("DICTATE_BUILD_VERSION"));
            label(about, 0, [26, 64, 482, 24]);
            label("Microphone", 0, [26, 104, 84, 24]);
            list(MICROPHONE, [114, 100, 306, 220]);
            button("Refresh", REFRESH, [428, 98, 80, 28]);
            label("Languages", 0, [26, 140, 84, 24]);
            list(LANGUAGE, [114, 136, 306, 220]);
            button("Hotkey…", HOTKEY, [428, 134, 80, 28]);
            button("Change language…", CHANGE, [114, 168, 150, 28]);
            button("Add language…", ADD, [270, 168, 150, 28]);
            button("Remove", REMOVE, [428, 168, 80, 28]);
            button("Unmute microphone", UNMUTE, [358, 24, 150, 28]);
            for (index, (name, ..)) in SWITCHES.iter().enumerate() {
                let style = WS_TABSTOP | BS_AUTOCHECKBOX as u32;
                let place = [26, 204 + 24 * index as i32, 482, 22];
                control(w!("BUTTON"), name, style, SWITCH + index, place);
            }
            label("Overlay opacity (%)", 0, [26, 354, 206, 24]);
            let style = WS_TABSTOP | WS_BORDER | ES_NUMBER as u32;
            let opacity = control(w!("EDIT"), "", style, OPACITY, [240, 352, 72, 24]);
            SendMessageW(opacity, EM_SETLIMITTEXT, 3, 0);
            button("", COLOR, [322, 350, 186, 28]);
            label("", STATUS, [26, 390, 482, 24]);
            label("", DETAIL, [26, 416, 482, 66]);
            let keys = "Enter: finish · Esc: discard\nType while recording to add words";
            label(keys, 0, [26, 486, 482, 42]);
            label("When finished", 0, [26, 540, 116, 24]);
            let output = list(OUTPUT, [148, 536, 360, 120]);
            for (name, _) in OUTPUTS {
                SendMessageW(output, CB_ADDSTRING, 0, wide(name).as_ptr() as LPARAM);
            }
            let style = WS_BORDER | WS_VSCROLL;
            let style = style | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32;
            control(w!("EDIT"), "", style, TRANSCRIPT, [26, 576, 482, 104]);
            Ok(Self {
                hwnd,
                events,
                state,
                icons,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                microphones: RefCell::default(),
                languages: RefCell::default(),
                custom_colors: Cell::new([0x00ff_ffff; 16]),
            })
        }
    }

    fn control(&self, id: usize) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }
    /// Sends a message without text to a control.
    fn tell(&self, id: usize, message: u32, value: usize) -> LRESULT {
        unsafe { SendMessageW(self.control(id), message, value, 0) }
    }
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn set(&self, change: impl FnOnce(&mut Config) + Send + 'static) {
        self.send(Event::Configure(Box::new(change)));
    }

    /// Returns false if Windows should handle the message.
    fn handle(&self, message: u32, wp: WPARAM, lp: LPARAM) -> bool {
        match message {
            WM_COMMAND => self.command(wp & 0xffff, (wp >> 16) as u32),
            TRAY => match lp as u32 {
                WM_LBUTTONUP => self.show(),
                WM_RBUTTONUP => self.menu(),
                _ => {}
            },
            WM_CLOSE => {
                unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            }
            // The theme can have changed.
            WM_SETTINGCHANGE => {
                self.tray();
                return false;
            }
            WM_ENDSESSION if wp != 0 => {
                // Time to restore playback before Windows ends the app.
                self.send(Event::Exit);
                thread::sleep(Duration::from_secs(1));
            }
            WM_RENDERFORMAT => clipboard::render(),
            WM_DESTROY => {
                self.notify(NIM_DELETE);
                unsafe { PostQuitMessage(0) };
            }
            _ if message == self.taskbar_created => self.tray(),
            _ => return false,
        }
        true
    }

    fn command(&self, id: usize, notification: u32) {
        match (id, notification) {
            (RENDER, _) => self.render(),
            (CLOSE, _) => {
                unsafe { DestroyWindow(self.hwnd) };
            }
            (SHOW, _) => self.show(),
            (EXIT, _) => self.send(Event::Exit),
            (COPY, _) => self.send(Event::CopyLast),
            (REFRESH, BN_CLICKED) => self.send(Event::RefreshMicrophones),
            (UNMUTE, BN_CLICKED) => self.send(Event::UnmuteMicrophone),
            (MICROPHONE, CBN_SELCHANGE) => {
                let selected = self.tell(MICROPHONE, CB_GETCURSEL, 0) as usize;
                if let Some(microphone) = self.microphones.borrow().get(selected) {
                    let id = microphone.id.clone();
                    self.set(|config| config.microphone_id = id);
                }
            }
            (HOTKEY, BN_CLICKED) => {
                if let Some(index) = self.language() {
                    self.send(Event::AssignHotkey(Assign::Change(index)));
                }
            }
            (CHANGE, BN_CLICKED) => self.language_menu(CHANGE, CHANGE_TO),
            (ADD, BN_CLICKED) => self.language_menu(ADD, ADD_NEW),
            (REMOVE, BN_CLICKED) => {
                if let Some(index) = self.language() {
                    self.set(move |config| config.remove_language(index));
                }
            }
            (id, _) if (CHANGE_TO..CHANGE_TO + LANGUAGES.len()).contains(&id) => {
                let language = LANGUAGES[id - CHANGE_TO].0.parse();
                if let (Some(index), Ok(language)) = (self.language(), language) {
                    self.set(move |config| {
                        if let Some(entry) = config.languages.get_mut(index) {
                            entry.language = language;
                        }
                    });
                }
            }
            (id, _) if (ADD_NEW..ADD_NEW + LANGUAGES.len()).contains(&id) => {
                if let Ok(language) = LANGUAGES[id - ADD_NEW].0.parse() {
                    self.send(Event::AssignHotkey(Assign::Add(language)));
                }
            }
            (OUTPUT, CBN_SELCHANGE) => {
                let selected = self.tell(OUTPUT, CB_GETCURSEL, 0) as usize;
                if let Some((_, output)) = OUTPUTS.get(selected) {
                    self.set(|config| config.output = *output);
                }
            }
            (OPACITY, EN_KILLFOCUS) => {
                let edit = self.control(OPACITY);
                let current = self.state.lock().unwrap().config.recording_opacity;
                match window_text(edit).parse() {
                    Ok(opacity @ 0..=100) if opacity != current => {
                        self.set(move |config| config.recording_opacity = opacity);
                    }
                    // Not a percentage, or nothing new.
                    _ => set_window_text(edit, &current.to_string()),
                }
            }
            (COLOR, BN_CLICKED) => self.choose_color(),
            (id, BN_CLICKED) if (SWITCH..SWITCH + SWITCHES.len()).contains(&id) => {
                let (_, setting, _) = SWITCHES[id - SWITCH];
                let checked = self.tell(id, BM_GETCHECK, 0) == 1;
                self.set(move |config| *setting(config) = checked);
            }
            _ => {}
        }
    }

    fn show(&self) {
        // Windows reports new devices, but not whether one is muted.
        self.send(Event::MicrophoneState);
        unsafe {
            ShowWindow(self.hwnd, SW_RESTORE);
            SetForegroundWindow(self.hwnd);
        }
    }

    fn menu(&self) {
        let copy = if self.state.lock().unwrap().has_transcript {
            MF_STRING
        } else {
            MF_GRAYED
        };
        unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, SHOW, w!("Show Dictate"));
            AppendMenuW(menu, copy, COPY, w!("Copy last transcript"));
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, EXIT, w!("Quit Dictate"));
            let mut point = zeroed();
            GetCursorPos(&mut point);
            let (x, y) = (point.x, point.y);
            // Without the first and last of these calls, a click elsewhere would not close
            // the menu, and the next menu would close at once.
            SetForegroundWindow(self.hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON, x, y, 0, self.hwnd, null());
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }
    }

    /// The index of the selected language.
    fn language(&self) -> Option<usize> {
        usize::try_from(self.tell(LANGUAGE, CB_GETCURSEL, 0)).ok()
    }

    /// Offers all languages below a button. Each sends a command, counted from `first`.
    fn language_menu(&self, button: usize, first: usize) {
        unsafe {
            let menu = CreatePopupMenu();
            for (index, (_, name)) in LANGUAGES.iter().enumerate() {
                AppendMenuW(menu, MF_STRING, first + index, wide(name).as_ptr());
            }
            let mut place = zeroed();
            GetWindowRect(self.control(button), &mut place);
            TrackPopupMenu(menu, 0, place.left, place.bottom, 0, self.hwnd, null());
            DestroyMenu(menu);
        }
    }

    fn choose_color(&self) {
        let current = self.state.lock().unwrap().config.overlay_color;
        let mut custom = self.custom_colors.get();
        unsafe {
            let mut dialog = CHOOSECOLORW {
                lStructSize: size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: self.hwnd,
                rgbResult: swap_color(current.unwrap_or(0)),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_RGBINIT | CC_FULLOPEN,
                ..zeroed()
            };
            if ChooseColorW(&mut dialog) != 0 {
                let color = swap_color(dialog.rgbResult);
                self.set(move |config| config.overlay_color = Some(color));
            }
        }
        self.custom_colors.set(custom);
    }

    /// Changes only what differs, so menus stay open and nothing flickers.
    fn render(&self) {
        let mut state = self.state.lock().unwrap().clone();
        let text = |id, text: &str| set_window_text(self.control(id), text);
        let select = |id, index: usize| {
            if self.tell(id, CB_GETCURSEL, 0) != index as isize {
                self.tell(id, CB_SETCURSEL, index);
            }
        };
        let enable = |id, enabled: bool| unsafe {
            if (IsWindowEnabled(self.control(id)) != 0) != enabled {
                EnableWindow(self.control(id), enabled.into());
            }
        };
        text(STATUS, &state.status);
        text(DETAIL, &state.detail);
        let notice = if state.notice.is_empty() {
            "Your last transcript appears here.".into()
        } else {
            state.notice.replace('\n', "\r\n")
        };
        text(TRANSCRIPT, &notice);
        if *self.microphones.borrow() != state.microphones {
            self.tell(MICROPHONE, CB_RESETCONTENT, 0);
            for microphone in &state.microphones {
                let name = wide(&microphone.name);
                let list = self.control(MICROPHONE);
                unsafe { SendMessageW(list, CB_ADDSTRING, 0, name.as_ptr() as LPARAM) };
            }
            *self.microphones.borrow_mut() = state.microphones.clone();
        }
        select(MICROPHONE, state.microphone());
        let languages = state.languages();
        let languages: Vec<_> = languages
            .map(|(name, hotkey)| format!("{name}: {hotkey}"))
            .collect();
        if *self.languages.borrow() != languages {
            let before = self.languages.borrow().len();
            let selected = self.language().unwrap_or(0);
            self.tell(LANGUAGE, CB_RESETCONTENT, 0);
            for language in &languages {
                let (list, text) = (self.control(LANGUAGE), wide(language));
                unsafe { SendMessageW(list, CB_ADDSTRING, 0, text.as_ptr() as LPARAM) };
            }
            // A language that was just added is the last one.
            let last = languages.len().saturating_sub(1);
            let added = before > 0 && languages.len() > before;
            let selected = if added { last } else { selected.min(last) };
            self.tell(LANGUAGE, CB_SETCURSEL, selected);
            *self.languages.borrow_mut() = languages;
        }
        let output = state.config.output;
        let output = OUTPUTS.iter().position(|(_, mode)| *mode == output);
        select(OUTPUT, output.unwrap_or(0));
        for (index, (_, setting, always)) in SWITCHES.iter().enumerate() {
            let checked = usize::from(*setting(&mut state.config));
            let id = SWITCH + index;
            if self.tell(id, BM_GETCHECK, 0) != checked as isize {
                self.tell(id, BM_SETCHECK, checked);
            }
            enable(id, *always || state.settings_enabled);
        }
        if unsafe { GetFocus() } != self.control(OPACITY) {
            text(OPACITY, &state.config.recording_opacity.to_string());
        }
        let color = state.config.overlay_color.unwrap_or(0);
        text(COLOR, &format!("Colour: #{color:06X}"));
        for id in [
            MICROPHONE, REFRESH, LANGUAGE, HOTKEY, CHANGE, ADD, OPACITY, COLOR,
        ] {
            enable(id, state.settings_enabled);
        }
        let removable = state.config.languages.len() > 1;
        enable(REMOVE, state.settings_enabled && removable);
        let unmute = if state.microphone_muted {
            SW_SHOWNA
        } else {
            SW_HIDE
        };
        unsafe { ShowWindow(self.control(UNMUTE), unmute) };
        self.tray();
    }

    fn tray(&self) {
        // At sign-in the taskbar can still be missing. It announces itself.
        if !self.notify(NIM_MODIFY) {
            self.notify(NIM_ADD);
        }
    }

    /// Changes, adds, or removes the tray icon.
    fn notify(&self, action: NOTIFY_ICON_MESSAGE) -> bool {
        let state = self.state.lock().unwrap().clone();
        let icon = if state.recording {
            self.icons.recording
        } else {
            self.icons.idle()
        };
        unsafe {
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                // Windows remembers by it whether the user wants to see the icon.
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: TRAY,
                hIcon: icon,
                ..zeroed()
            };
            let tip = format!("Dictate · {}", state.status);
            // The last unit stays zero.
            for (target, unit) in data.szTip[..127].iter_mut().zip(tip.encode_utf16()) {
                *target = unit;
            }
            Shell_NotifyIconW(action, &data) != 0
        }
    }
}

/// Shows a message box and waits until it is closed.
pub fn show_error(message: &str) {
    eprintln!("{message}");
    let text = wide(message);
    let style = MB_OK | MB_ICONERROR | MB_TOPMOST;
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), w!("Dictate"), style) };
}

#[cfg(test)]
mod tests {
    use super::{super::TARGET, *};
    use std::{sync::atomic::Ordering, time::Instant};
    use windows_sys::Win32::UI::{Controls::EM_SETREADONLY, Input::KeyboardAndMouse::VK_INSERT};

    /// Handles the messages of the test's own window meanwhile.
    fn wait(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            unsafe {
                let mut message = zeroed();
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Drives the real window like a user, then inserts text into another one.
    #[test]
    #[ignore = "needs an interactive desktop and uses the clipboard"]
    fn window_reports_changes_and_text_reaches_the_focused_app() {
        let (events, incoming) = mpsc::channel();
        let microphone = |id: Option<&str>, name: &str| Microphone {
            id: id.map(Into::into),
            name: name.into(),
        };
        let mut state = State {
            status: "Ready".into(),
            settings_enabled: true,
            hotkeys: vec!["Ctrl+Space".into(), "Alt+Space".into()],
            microphones: vec![
                microphone(None, "Default"),
                microphone(Some("second"), "Second & last"),
            ],
            ..State::default()
        };
        let mut desktop = Desktop::new(events.clone(), &state).unwrap();
        assert!(Desktop::new(events, &state).is_err(), "a second instance");
        assert_eq!(unsafe { IsWindowVisible(desktop.window) }, 0);
        let window = desktop.window;
        let control = |id: usize| unsafe { GetDlgItem(window, id as i32) };
        let checked = |id| unsafe { SendMessageW(control(id), BM_GETCHECK, 0, 0) } == 1;

        let copy = SWITCHES.iter().position(|(name, ..)| name.contains("copy"));
        let copy = SWITCH + copy.unwrap();
        unsafe { SendMessageW(control(copy), BM_CLICK, 0, 0) };
        let event = incoming.recv_timeout(Duration::from_secs(5)).unwrap();
        // Until the change is made, the old value comes back.
        desktop.render(&state);
        wait(|| !checked(copy));
        match event {
            Event::Configure(change) => change(&mut state.config),
            _ => panic!("another event"),
        }
        assert!(state.config.auto_copy);
        assert_eq!(window_text(control(LANGUAGE)), "English: Ctrl+Space");
        unsafe { SendMessageW(control(HOTKEY), BM_CLICK, 0, 0) };
        let event = incoming.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(event, Event::AssignHotkey(Assign::Change(0))));
        state.config.output = OutputMode::Type;
        state.config.microphone_id = Some("second".into());
        state.config.recording_opacity = 35;
        desktop.render(&state);
        wait(|| checked(copy) && window_text(control(OPACITY)) == "35");
        assert_eq!(window_text(control(MICROPHONE)), "Second & last");
        assert_eq!(window_text(control(OUTPUT)), "Type into active app");

        // An edit field in a window and a thread of its own stands in for another app.
        let (created, app) = mpsc::channel();
        thread::spawn(move || unsafe {
            let app = CreateWindowExW(
                WS_EX_TOPMOST,
                w!("EDIT"),
                null(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE | ES_MULTILINE as u32,
                50,
                50,
                400,
                200,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            SetForegroundWindow(app);
            created.send(app as usize).unwrap();
            // It is slow to react to the paste keys.
            let mut message = zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                if message.message == WM_KEYDOWN && message.wParam == VK_INSERT as usize {
                    thread::sleep(Duration::from_secs(1));
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        });
        let app = app.recv().unwrap() as HWND;
        TARGET.store(app, Ordering::Relaxed);
        wait(|| desktop.focused());
        desktop.copy("before").unwrap();
        desktop.paste("Grüße 🦜 ", false, &Hotkeys).unwrap();
        wait(|| window_text(app) == "Grüße 🦜 ");
        assert!(Hotkeys.type_text("typed ü ").unwrap());
        wait(|| window_text(app) == "Grüße 🦜 typed ü ");
        // By then the clipboard is as before.
        thread::sleep(Duration::from_secs(1));
        unsafe { SendMessageW(app, WM_PASTE, 0, 0) };
        assert_eq!(window_text(app), "Grüße 🦜 typed ü before");
        // Nothing takes the text.
        unsafe { SendMessageW(app, EM_SETREADONLY, 1, 0) };
        assert!(desktop.paste("lost", false, &Hotkeys).is_err());
        TARGET.store(null_mut(), Ordering::Relaxed);
        assert!(!desktop.focused());
        unsafe { PostMessageW(app, WM_CLOSE, 0, 0) };
    }
}
