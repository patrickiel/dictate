//! Global shortcuts through low-level input hooks, and keys sent to other apps. Every
//! key becomes an evdev code, which the shared keyboard logic uses.
use crate::{
    app::Event,
    keyboard::{
        ALTGR, KEYPAD_ENTER, Keyboard, LEFT_SUPER, MOUSE, NUM_LOCK, RIGHT_CTRL, RIGHT_SHIFT,
        RIGHT_SUPER,
    },
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    io,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

const MASK_ALT_MENU: u32 = WM_APP;
const BLOCKED: &str = "Windows blocked text insertion; transcript retained (Copy last)";
/// "Paste" in the menu of a console window.
const CONSOLE_PASTE: WPARAM = 0xFFF1;
/// Keys that only count as held get codes from here on.
const OTHER_KEYS: u16 = 0x200;

/// For the hooks, which cannot carry data.
static KEYBOARD: OnceLock<Arc<Mutex<Keyboard>>> = OnceLock::new();

pub struct Hotkeys;

impl Hotkeys {
    /// Listens until the app ends. Reports with `HotkeyError` if that is impossible.
    pub fn start(keyboard: &Arc<Mutex<Keyboard>>, events: mpsc::Sender<Event>) -> Result<Self> {
        let _ = KEYBOARD.set(keyboard.clone());
        let (ready, listening) = mpsc::channel();
        thread::Builder::new()
            .name("dictation-keys".into())
            .spawn(move || {
                let _ = ready.send(listen());
                let mut message = unsafe { zeroed() };
                // Windows calls the hooks while this waits.
                while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
                    if message.message == MASK_ALT_MENU {
                        mask_alt_menu();
                    }
                }
                let error = "The dictation key listener stopped: restart Dictate";
                let _ = events.send(Event::HotkeyError(error.into()));
            })
            .context("Cannot start dictation key listener")?;
        listening
            .recv()?
            .context("Cannot install dictation key listener")?;
        Ok(Self)
    }

    /// Whether a key is held that would alter inserted text.
    pub fn modifiers_held(&self) -> bool {
        [VK_LWIN, VK_RWIN, VK_SHIFT, VK_CONTROL, VK_MENU]
            .into_iter()
            .any(held)
    }

    /// Pastes into the focused app. Shift+Insert also works in terminals, except in the
    /// console of Windows, where it depends on the program. Its menu always works.
    pub fn paste(&self) -> Result<()> {
        let window = unsafe { GetForegroundWindow() };
        let mut class = [0; 32];
        let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
        if String::from_utf16_lossy(&class[..length as usize]) != "ConsoleWindowClass" {
            return press(&[VK_SHIFT, VK_INSERT]);
        }
        let posted = unsafe { PostMessageW(window, WM_COMMAND, CONSOLE_PASTE, 0) } != 0;
        ensure!(posted, BLOCKED);
        Ok(())
    }

    /// Types into the focused app. Windows can type every character.
    pub fn type_text(&self, text: &str) -> Result<bool> {
        let keys = text.encode_utf16().flat_map(|unit| {
            let down = KEYEVENTF_UNICODE;
            [down, down | KEYEVENTF_KEYUP].map(|flags| key(0, unit, flags))
        });
        send(&keys.collect::<Vec<_>>())?;
        Ok(true)
    }
}

fn held(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}

/// Presses keys together, as a person would.
fn press(keys: &[u16]) -> Result<()> {
    let down = keys.iter().map(|&code| key(code, 0, 0));
    let up = keys.iter().rev().map(|&code| key(code, 0, KEYEVENTF_KEYUP));
    let up: Vec<_> = up.collect();
    let sent = send(&down.chain(up.clone()).collect::<Vec<_>>());
    if sent.is_err() {
        // None may stay down if Windows accepted only some.
        let _ = send(&up);
    }
    sent
}

fn key(code: u16, character: u16, mut flags: KEYBD_EVENT_FLAGS) -> INPUT {
    if code == VK_INSERT {
        // Without this it is the key of the number pad, which is a 0 with Num Lock.
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let ki = KEYBDINPUT {
        wVk: code,
        wScan: character,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

fn send(keys: &[INPUT]) -> Result<()> {
    let size = size_of::<INPUT>() as i32;
    let sent = unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size) };
    ensure!(sent as usize == keys.len(), BLOCKED);
    Ok(())
}

/// Ctrl breaks the Alt tap that toggles menu bars in some apps.
fn mask_alt_menu() {
    // A Ctrl key that is held does that already, and must not be released.
    if !held(VK_CONTROL) {
        let _ = press(&[VK_CONTROL]);
    }
}

/// Installs the hooks on this thread.
fn listen() -> Result<()> {
    unsafe {
        // Creates the message queue, which knows the state of the lock keys.
        PeekMessageW(&mut zeroed(), null_mut(), 0, 0, PM_NOREMOVE);
        synchronize();
        let module = GetModuleHandleW(null());
        let hooks: [(_, HOOKPROC); 2] = [
            (WH_MOUSE_LL, Some(mouse_hook)),
            (WH_KEYBOARD_LL, Some(keyboard_hook)),
        ];
        for (kind, hook) in hooks {
            let hook = SetWindowsHookExW(kind, hook, module, 0);
            ensure!(!hook.is_null(), io::Error::last_os_error());
        }
        // The hooks miss the keys that are released on the lock screen and the like.
        let switch = EVENT_SYSTEM_DESKTOPSWITCH;
        let flags = WINEVENT_OUTOFCONTEXT;
        SetWinEventHook(
            switch,
            switch,
            null_mut(),
            Some(desktop_switched),
            0,
            0,
            flags,
        );
    }
    Ok(())
}

/// Learns which keys are down and which locks are on.
fn synchronize() {
    let locks = [VK_CAPITAL, VK_NUMLOCK, VK_SCROLL];
    let locks = locks.map(|key| unsafe { GetKeyState(key.into()) } & 1 != 0);
    let keyboard = KEYBOARD.get().unwrap();
    keyboard.lock().unwrap().reset(pressed(), locks);
}

/// The keys and mouse buttons that are down.
fn pressed() -> BTreeSet<u16> {
    let buttons = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2];
    // The codes 16 to 18 do not tell the left modifiers from the right ones.
    let keys = (7..255).filter(|key| !(VK_SHIFT..=VK_MENU).contains(key));
    (buttons.into_iter().zip(MOUSE..))
        .chain(keys.map(|key| (key, evdev(0, false, key.into()))))
        .filter(|(key, _)| held(*key))
        .map(|(_, code)| code)
        .collect()
}

unsafe extern "system" fn desktop_switched(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    synchronize();
}

unsafe extern "system" fn keyboard_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let event = &*(data as *const KBDLLHOOKSTRUCT);
            // Generated input does not count. The Ctrl that AltGr adds is not marked as
            // such, but by SCANCODE_SIMULATED (0x200, kbd.h).
            if event.flags & LLKHF_INJECTED == 0 && event.scanCode & 0x200 == 0 {
                let extended = event.flags & LLKHF_EXTENDED != 0;
                let key = evdev(event.scanCode, extended, event.vkCode);
                if handle(key, matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN)) {
                    return 1;
                }
            }
        }
        CallNextHookEx(null_mut(), code, message, data)
    }
}

unsafe extern "system" fn mouse_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let event = &*(data as *const MSLLHOOKSTRUCT);
            let change = match message as u32 {
                WM_LBUTTONDOWN => Some((0, true)),
                WM_LBUTTONUP => Some((0, false)),
                WM_RBUTTONDOWN => Some((1, true)),
                WM_RBUTTONUP => Some((1, false)),
                WM_MBUTTONDOWN => Some((2, true)),
                WM_MBUTTONUP => Some((2, false)),
                WM_XBUTTONDOWN => Some((2 + (event.mouseData >> 16) as u16, true)),
                WM_XBUTTONUP => Some((2 + (event.mouseData >> 16) as u16, false)),
                _ => None,
            };
            if let Some((button, down)) = change
                && event.flags & LLMHF_INJECTED == 0
            {
                handle(MOUSE + button, down);
            }
        }
        CallNextHookEx(null_mut(), code, message, data)
    }
}

/// Returns whether to hide the key from other apps.
fn handle(key: u16, down: bool) -> bool {
    let mut keyboard = KEYBOARD.get().unwrap().lock().unwrap();
    if down && keyboard.needs_modifiers(key) {
        // The hooks miss keys that are released in the window of an administrator.
        keyboard.forget_released(&pressed());
    }
    let consumed = keyboard.input(key, down);
    if keyboard.take_menu_mask() {
        // The hook must return before input can be generated.
        unsafe { PostThreadMessageW(GetCurrentThreadId(), MASK_ALT_MENU, 0, 0) };
    }
    consumed
}

/// The evdev code of a key. Most equal the key's scan code.
fn evdev(scan: u32, extended: bool, virtual_key: u32) -> u16 {
    let (scan, extended) = match scan {
        0 => {
            // Some remote control tools leave the scan code out.
            let full = unsafe { MapVirtualKeyW(virtual_key, MAPVK_VK_TO_VSC_EX) };
            (full as u16 & 0xff, full >> 8 == 0xe0)
        }
        _ => (scan as u16 & 0xff, extended),
    };
    match (virtual_key as u16, scan, extended) {
        // Pause and Num Lock share a scan code.
        (VK_NUMLOCK, ..) => NUM_LOCK,
        (VK_PAUSE, ..) => 119,
        (VK_F13..=VK_F24, ..) => 183 + virtual_key as u16 - VK_F13,
        (_, 0x36, _) => RIGHT_SHIFT, // Can be marked as extended.
        (_, 0x1c, true) => KEYPAD_ENTER,
        (_, 0x1d, true) => RIGHT_CTRL,
        (_, 0x35, true) => 98, // Keypad /
        (_, 0x38, true) => ALTGR,
        (_, 0x5b, true) => LEFT_SUPER,
        (_, 0x5c, true) => RIGHT_SUPER,
        // Home, Up, and Page Up, then Left and Right, then End, Down, and so on.
        (_, 0x47..=0x49, true) => 102 + scan - 0x47,
        (_, 0x4b, true) => 105,
        (_, 0x4d, true) => 106,
        (_, 0x4f..=0x53, true) => 107 + scan - 0x4f,
        (_, 0x5d, true) => 127, // Menu
        (_, 1..=0x58, false) => scan,
        _ => OTHER_KEYS + scan,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::{BACKSPACE, ENTER, ESCAPE, LEFT_ALT, LEFT_CTRL, SPACE};

    #[test]
    fn scan_codes_become_evdev_codes() {
        for (scan, extended, key, code) in [
            (0x39, false, VK_SPACE, SPACE),
            (0x1c, false, VK_RETURN, ENTER),
            (0x1c, true, VK_RETURN, KEYPAD_ENTER),
            (0x1d, false, VK_LCONTROL, LEFT_CTRL),
            (0x1d, true, VK_RCONTROL, RIGHT_CTRL),
            (0x38, false, VK_LMENU, LEFT_ALT),
            (0x38, true, VK_RMENU, ALTGR),
            (0x5b, true, VK_LWIN, LEFT_SUPER),
            (0x5c, true, VK_RWIN, RIGHT_SUPER),
            (0x01, false, VK_ESCAPE, ESCAPE),
            (0x0e, false, VK_BACK, BACKSPACE),
            (0x36, true, VK_RSHIFT, RIGHT_SHIFT),
            (0x45, true, VK_NUMLOCK, NUM_LOCK),
            (0x45, false, VK_PAUSE, 119),
            (0x64, false, VK_F13, 183),
            (0x76, false, VK_F24, 194),
            (0x58, false, VK_F12, 88),
            (0x35, true, VK_DIVIDE, 98),
            (0x47, false, VK_NUMPAD7, 71),
            (0x47, true, VK_HOME, 102),
            (0x49, true, VK_PRIOR, 104),
            (0x4b, true, VK_LEFT, 105),
            (0x4d, true, VK_RIGHT, 106),
            (0x4f, true, VK_END, 107),
            (0x51, true, VK_NEXT, 109),
            (0x53, true, VK_DELETE, 111),
            (0x5d, true, VK_APPS, 127),
            (0x37, true, VK_SNAPSHOT, OTHER_KEYS + 0x37),
            (0x56, false, VK_OEM_102, 86),
            // Without a scan code.
            (0, false, VK_SPACE, SPACE),
            (0, false, VK_RCONTROL, RIGHT_CTRL),
        ] {
            assert_eq!(evdev(scan, extended, key.into()), code);
        }
    }
}
