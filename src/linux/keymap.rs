//! Turns evdev key codes into text on the user's keyboard layout, using the
//! system's libxkbcommon (loaded at run time; GNOME depends on it).
use crate::keyboard::{ALTGR, ENTER, LEFT_SHIFT, SPACE};
use std::{
    collections::HashMap,
    ffi::{CString, c_char, c_int},
};
use xkbcommon_dl::*;

const EVDEV_OFFSET: u32 = 8;

/// XKB names of the active layout, read from GNOME's settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub layout: String,
    pub variant: String,
    pub options: String,
}

#[cfg(test)]
impl Layout {
    pub fn austrian() -> Self {
        Self {
            layout: "at".into(),
            ..Self::default()
        }
    }
}

/// Owns its xkbcommon objects; used by one thread at a time.
pub struct Keymap {
    xkb: &'static XkbCommon,
    keymap: *mut xkb_keymap,
    state: *mut xkb_state,
    compose: Option<(&'static XkbCommonCompose, *mut xkb_compose_state)>,
}
unsafe impl Send for Keymap {}

impl Keymap {
    /// None when libxkbcommon is missing or does not know the layout.
    pub fn new(names: &Layout) -> Option<Self> {
        if names.layout.is_empty() {
            return None;
        }
        let xkb = xkbcommon_option()?;
        let layout = CString::new(names.layout.as_str()).ok()?;
        let variant = CString::new(names.variant.as_str()).ok()?;
        let options = CString::new(names.options.as_str()).ok()?;
        let rules = xkb_rule_names {
            rules: c"evdev".as_ptr(),
            model: c"pc105".as_ptr(),
            layout: layout.as_ptr(),
            variant: variant.as_ptr(),
            options: options.as_ptr(),
        };
        // Each object keeps its own reference to its parent, so the context and
        // compose table can be released right away.
        unsafe {
            let context = (xkb.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if context.is_null() {
                return None;
            }
            let keymap = (xkb.xkb_keymap_new_from_names)(
                context,
                &rules,
                xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            let compose = compose_state(context);
            (xkb.xkb_context_unref)(context);
            let mut result = Self {
                xkb,
                keymap,
                state: std::ptr::null_mut(),
                compose,
            };
            if keymap.is_null() {
                return None;
            }
            result.state = (xkb.xkb_state_new)(keymap);
            (!result.state.is_null()).then_some(result)
        }
    }

    /// Starts afresh from the keys and locks that are active now.
    pub fn reset(&mut self, pressed: impl Iterator<Item = u16>, caps: bool, num: bool) {
        self.cancel();
        unsafe {
            let state = (self.xkb.xkb_state_new)(self.keymap);
            if state.is_null() {
                return;
            }
            (self.xkb.xkb_state_unref)(self.state);
            self.state = state;
            let mask = |name: *const c_char, on: bool| {
                let index = (self.xkb.xkb_keymap_mod_get_index)(self.keymap, name);
                if on && index < 32 { 1 << index } else { 0 }
            };
            let locked = mask(c"Lock".as_ptr(), caps) | mask(c"Mod2".as_ptr(), num);
            (self.xkb.xkb_state_update_mask)(state, 0, 0, locked, 0, 0, 0);
        }
        for key in pressed {
            self.update(key, true);
        }
    }

    /// Tracks modifiers and layout levels; call for every press and release.
    pub fn update(&mut self, key: u16, down: bool) {
        let direction = if down {
            xkb_key_direction::XKB_KEY_DOWN
        } else {
            xkb_key_direction::XKB_KEY_UP
        };
        unsafe {
            (self.xkb.xkb_state_update_key)(self.state, key as u32 + EVDEV_OFFSET, direction);
        }
    }

    /// Whether Caps Lock and Num Lock are on.
    pub fn locks(&self) -> [bool; 2] {
        [c"Lock", c"Mod2"].map(|name| unsafe {
            let locked = xkb_state_component::XKB_STATE_MODS_LOCKED;
            (self.xkb.xkb_state_mod_name_is_active)(self.state, name.as_ptr(), locked) > 0
        })
    }

    /// The text that the key types now. A dead key only waits for the next one.
    pub fn press(&mut self, key: u16) -> Option<String> {
        let key = key as u32 + EVDEV_OFFSET;
        if let Some((library, compose)) = self.compose {
            let symbol = unsafe { (self.xkb.xkb_state_key_get_one_sym)(self.state, key) };
            unsafe { (library.xkb_compose_state_feed)(compose, symbol) };
            match self.compose_status() {
                xkb_compose_status::XKB_COMPOSE_COMPOSING => return None,
                xkb_compose_status::XKB_COMPOSE_COMPOSED => {
                    let text = read_text(|buffer, size| unsafe {
                        (library.xkb_compose_state_get_utf8)(compose, buffer, size)
                    });
                    self.cancel();
                    return text;
                }
                xkb_compose_status::XKB_COMPOSE_CANCELLED => {
                    self.cancel();
                    return None;
                }
                xkb_compose_status::XKB_COMPOSE_NOTHING => {}
            }
        }
        read_text(|buffer, size| unsafe {
            (self.xkb.xkb_state_key_get_utf8)(self.state, key, buffer, size)
        })
    }

    fn compose_status(&self) -> xkb_compose_status {
        match self.compose {
            Some((library, compose)) => unsafe { (library.xkb_compose_state_get_status)(compose) },
            None => xkb_compose_status::XKB_COMPOSE_NOTHING,
        }
    }

    /// Whether a dead key waits for the next key.
    pub fn waiting(&self) -> bool {
        self.compose_status() == xkb_compose_status::XKB_COMPOSE_COMPOSING
    }

    /// The key and held modifiers that type each character, for characters that
    /// need no dead key.
    pub fn characters(&self) -> HashMap<char, (u16, &'static [u16])> {
        let mut found = HashMap::new();
        for modifiers in [&[][..], &[LEFT_SHIFT], &[ALTGR], &[LEFT_SHIFT, ALTGR]] {
            let state = unsafe { (self.xkb.xkb_state_new)(self.keymap) };
            if state.is_null() {
                break;
            }
            let down = xkb_key_direction::XKB_KEY_DOWN;
            for &key in modifiers {
                unsafe { (self.xkb.xkb_state_update_key)(state, key as u32 + EVDEV_OFFSET, down) };
            }
            // The main block and the extra key of European keyboards.
            for key in (2..=13)
                .chain(16..=27)
                .chain(30..=41)
                .chain(43..=53)
                .chain([SPACE, 86])
            {
                let text = read_text(|buffer, size| unsafe {
                    let key = key as u32 + EVDEV_OFFSET;
                    (self.xkb.xkb_state_key_get_utf8)(state, key, buffer, size)
                });
                if let Some(character) = text.and_then(|text| text.chars().next()) {
                    found.entry(character).or_insert((key, modifiers));
                }
            }
            unsafe { (self.xkb.xkb_state_unref)(state) };
        }
        found.insert('\n', (ENTER, &[][..]));
        found.insert('\t', (15, &[][..]));
        found
    }

    /// Forgets a waiting dead key.
    pub fn cancel(&mut self) {
        if let Some((library, compose)) = self.compose {
            unsafe { (library.xkb_compose_state_reset)(compose) }
        }
    }
}

impl Drop for Keymap {
    fn drop(&mut self) {
        unsafe {
            if let Some((library, compose)) = self.compose {
                (library.xkb_compose_state_unref)(compose);
            }
            (self.xkb.xkb_state_unref)(self.state);
            (self.xkb.xkb_keymap_unref)(self.keymap);
        }
    }
}

unsafe fn compose_state(
    context: *mut xkb_context,
) -> Option<(&'static XkbCommonCompose, *mut xkb_compose_state)> {
    let library = xkbcommon_compose_option()?;
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "C.UTF-8".into());
    let locale = CString::new(locale).ok()?;
    unsafe {
        let table = (library.xkb_compose_table_new_from_locale)(
            context,
            locale.as_ptr(),
            xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
        );
        if table.is_null() {
            return None;
        }
        let state = (library.xkb_compose_state_new)(
            table,
            xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS,
        );
        (library.xkb_compose_table_unref)(table);
        (!state.is_null()).then_some((library, state))
    }
}

fn read_text(read: impl Fn(*mut c_char, usize) -> c_int) -> Option<String> {
    let mut buffer = [0u8; 64];
    let length = read(buffer.as_mut_ptr().cast(), buffer.len());
    let text = std::str::from_utf8(buffer.get(..length.try_into().ok()?)?).ok()?;
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::CAPS_LOCK;

    const KEY_2: u16 = 3;
    const DEAD_ACUTE: u16 = 13; // On the Austrian layout.
    const Q: u16 = 16;
    const E: u16 = 18;
    const Y: u16 = 21;
    const U_UMLAUT: u16 = 26;
    const KEYPAD_7: u16 = 71;

    fn keymap(layout: &str, variant: &str) -> Keymap {
        Keymap::new(&Layout {
            layout: layout.into(),
            variant: variant.into(),
            options: String::new(),
        })
        .expect("libxkbcommon and its layouts")
    }
    fn text(value: &str) -> Option<String> {
        Some(value.into())
    }

    #[test]
    fn keys_follow_the_layout_shift_altgr_and_locks() {
        let mut at = keymap("at", "");
        assert_eq!(at.press(Y), text("z"));
        assert_eq!(at.press(U_UMLAUT), text("ü"));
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
        at.reset([LEFT_SHIFT].into_iter(), false, false);
        assert_eq!(at.press(Q), text("Q"));
        at.update(LEFT_SHIFT, false);
        assert_eq!(at.press(KEYPAD_7), None);
        assert_eq!(keymap("us", "").press(Y), text("y"));
        assert_eq!(keymap("us", "dvorak").press(Q), text("'"));
    }

    #[test]
    fn a_layout_can_give_caps_lock_another_use() {
        for (options, locks) in [("", true), ("caps:escape", false)] {
            let layout = Layout {
                options: options.into(),
                ..Layout::austrian()
            };
            let mut keymap = Keymap::new(&layout).unwrap();
            for on in [locks, false] {
                keymap.update(CAPS_LOCK, true);
                keymap.update(CAPS_LOCK, false);
                assert_eq!(keymap.locks(), [on, false]);
            }
        }
    }

    #[test]
    fn dead_keys_combine_and_can_be_cancelled() {
        let mut at = keymap("at", "");
        for cancelled in [false, true] {
            assert_eq!(at.press(DEAD_ACUTE), None);
            assert!(at.waiting());
            if cancelled {
                at.cancel();
            }
            let expected = if cancelled { "e" } else { "é" };
            assert_eq!(at.press(E), text(expected));
            assert!(!at.waiting());
        }
    }

    #[test]
    fn text_is_typed_with_the_keys_of_the_layout() {
        let at = keymap("at", "").characters();
        assert_eq!(at[&'z'], (Y, &[][..]));
        assert_eq!(at[&'Z'], (Y, &[LEFT_SHIFT][..]));
        assert_eq!(at[&'ü'], (U_UMLAUT, &[][..]));
        assert_eq!(at[&'@'], (Q, &[ALTGR][..]));
        assert_eq!(at[&' '].0, 57);
        // Dead keys need a second key, so these are pasted instead.
        assert!(!at.contains_key(&'é') && !at.contains_key(&'🦜'));
    }

    #[test]
    fn unknown_layouts_are_rejected() {
        assert!(Keymap::new(&Layout::default()).is_none());
        for layout in ["no-such-layout", "a\0b"] {
            assert!(
                Keymap::new(&Layout {
                    layout: layout.into(),
                    ..Layout::default()
                })
                .is_none()
            );
        }
    }
}
