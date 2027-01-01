//! Turns key codes into text on the keyboard layout of the focused window. Dead
//! keys are combined here, so the layout's own state is never touched.
use crate::keyboard::{ALTGR, CAPS_LOCK, LEFT_SHIFT, NUM_LOCK, RIGHT_SHIFT};
use std::{collections::BTreeSet, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    Globalization::{NormalizationC, NormalizeString},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetWindowThreadProcessId},
};

/// Windows 10 1607 and later: translate without changing the keyboard state.
const KEEP_STATE: u32 = 4;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout(usize);

impl Layout {
    /// Every window can use its own layout.
    pub fn of(window: HWND) -> Self {
        let thread = unsafe { GetWindowThreadProcessId(window, null_mut()) };
        Self(unsafe { GetKeyboardLayout(thread) } as usize)
    }
    /// Austria uses the German layout.
    #[cfg(test)]
    pub fn austrian() -> Self {
        let german = windows_sys::core::w!("00000407");
        Self(unsafe { LoadKeyboardLayoutW(german, KLF_NOTELLSHELL) } as usize)
    }
}

pub struct Keymap {
    layout: Layout,
    held: BTreeSet<u16>,
    caps: bool,
    num: bool,
    dead: Option<char>,
}

impl Keymap {
    pub fn new(layout: &Layout) -> Option<Self> {
        (layout.0 != 0).then(|| Self {
            layout: layout.clone(),
            held: BTreeSet::new(),
            caps: false,
            num: false,
            dead: None,
        })
    }

    /// Starts afresh from the keys and locks that are active now.
    pub fn reset(&mut self, pressed: impl Iterator<Item = u16>, caps: bool, num: bool) {
        self.dead = None;
        self.held = pressed.collect();
        self.caps = caps;
        self.num = num;
    }

    /// Tracks modifiers and locks; call for every press and release.
    pub fn update(&mut self, key: u16, down: bool) {
        if !down {
            self.held.remove(&key);
        } else if self.held.insert(key) {
            match key {
                CAPS_LOCK => self.caps = !self.caps,
                NUM_LOCK => self.num = !self.num,
                _ => {}
            }
        }
    }

    /// Whether Caps Lock and Num Lock are on.
    pub fn locks(&self) -> [bool; 2] {
        [self.caps, self.num]
    }

    /// The text that the key types now. A dead key only waits for the next one.
    pub fn press(&mut self, key: u16) -> Option<String> {
        let layout = self.layout.0 as HKL;
        let scan = match key {
            98 => 0xe035, // Keypad /
            _ => key as u32,
        };
        let virtual_key = match key {
            55 => VK_MULTIPLY as u32,
            98 => VK_DIVIDE as u32,
            71..=83 if self.num => match key {
                71..=73 => (VK_NUMPAD7 + key - 71) as u32,
                74 => VK_SUBTRACT as u32,
                75..=77 => (VK_NUMPAD4 + key - 75) as u32,
                78 => VK_ADD as u32,
                79..=81 => (VK_NUMPAD1 + key - 79) as u32,
                82 => VK_NUMPAD0 as u32,
                _ => VK_DECIMAL as u32,
            },
            _ => unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, layout) },
        };
        if virtual_key == 0 {
            return None;
        }
        let mut state = [0u8; 256];
        let mut hold = |keys: &[u16]| {
            for &key in keys {
                state[key as usize] = 0x80;
            }
        };
        if self.held.contains(&LEFT_SHIFT) || self.held.contains(&RIGHT_SHIFT) {
            hold(&[VK_SHIFT, VK_LSHIFT]);
        }
        if self.held.contains(&ALTGR) {
            hold(&[VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU]);
        }
        state[VK_CAPITAL as usize] = self.caps as u8;
        state[VK_NUMLOCK as usize] = self.num as u8;
        let mut buffer = [0u16; 8];
        let count = unsafe {
            ToUnicodeEx(
                virtual_key,
                scan & 0xff,
                state.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len() as i32,
                KEEP_STATE,
                layout,
            )
        };
        let waiting = self.dead.take();
        if count < 0 {
            let accent = char::from_u32(buffer[0] as u32);
            if let (Some(waiting), Some(accent)) = (waiting, accent) {
                return Some(format!("{waiting}{accent}"));
            }
            self.dead = accent;
            return None;
        }
        let text = String::from_utf16_lossy(&buffer[..(count as usize).min(buffer.len())]);
        if text.is_empty() || text.chars().any(char::is_control) {
            return None;
        }
        Some(match waiting {
            Some(accent) => combine(accent, &text),
            None => text,
        })
    }

    /// Whether a dead key waits for the next key.
    pub fn waiting(&self) -> bool {
        self.dead.is_some()
    }

    /// Forgets a waiting dead key.
    pub fn cancel(&mut self) {
        self.dead = None;
    }
}

/// `´` and `e` become `é`; an accent before a space is typed alone.
fn combine(accent: char, text: &str) -> String {
    if text == " " {
        return accent.into();
    }
    let separate = format!("{accent}{text}");
    let mark = match accent {
        '`' => '\u{300}',
        '´' | '\'' => '\u{301}',
        '^' => '\u{302}',
        '~' => '\u{303}',
        '¯' => '\u{304}',
        '˘' => '\u{306}',
        '˙' => '\u{307}',
        '¨' | '"' => '\u{308}',
        '°' | '˚' => '\u{30a}',
        '˝' => '\u{30b}',
        'ˇ' => '\u{30c}',
        '¸' => '\u{327}',
        '˛' => '\u{328}',
        _ => return separate,
    };
    let parts: Vec<u16> = format!("{text}{mark}").encode_utf16().collect();
    let mut buffer = [0u16; 16];
    let count = unsafe {
        NormalizeString(
            NormalizationC,
            parts.as_ptr(),
            parts.len() as i32,
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    let combined = String::from_utf16_lossy(&buffer[..count.clamp(0, 16) as usize]);
    if combined.chars().count() == 1 {
        combined
    } else {
        separate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::SPACE;

    const KEY_2: u16 = 3;
    const DEAD_ACUTE: u16 = 13; // On the Austrian layout.
    const Q: u16 = 16;
    const E: u16 = 18;
    const X: u16 = 45;
    const Y: u16 = 21;
    const KEYPAD_7: u16 = 71;

    fn text(value: &str) -> Option<String> {
        Some(value.into())
    }

    #[test]
    fn keys_follow_the_layout_shift_altgr_and_locks() {
        let mut at = Keymap::new(&Layout::austrian()).expect("the Austrian layout");
        assert_eq!(at.press(Y), text("z"));
        at.update(LEFT_SHIFT, true);
        assert_eq!(at.press(Y), text("Z"));
        assert_eq!(at.press(KEY_2), text("\""));
        at.update(LEFT_SHIFT, false);
        at.update(ALTGR, true);
        assert_eq!(at.press(Q), text("@"));
        at.update(ALTGR, false);
        assert_eq!(at.press(Q), text("q"));
        at.reset([].into_iter(), true, true);
        assert_eq!(at.press(Q), text("Q"));
        assert_eq!(at.press(KEYPAD_7), text("7"));
        assert_eq!(at.press(55), text("*"));
        assert_eq!(at.press(98), text("/"));
        at.reset([LEFT_SHIFT].into_iter(), false, false);
        assert_eq!(at.press(Q), text("Q"));
        assert!(Keymap::new(&Layout::default()).is_none());
    }

    #[test]
    fn dead_keys_combine_and_can_be_cancelled() {
        let mut at = Keymap::new(&Layout::austrian()).unwrap();
        for (key, combined) in [(E, "é"), (X, "´x"), (SPACE, "´")] {
            assert_eq!(at.press(DEAD_ACUTE), None);
            assert!(at.waiting());
            assert_eq!(at.press(key), text(combined));
            assert!(!at.waiting());
        }
        at.press(DEAD_ACUTE);
        at.cancel();
        assert_eq!(at.press(E), text("e"));
    }
}
