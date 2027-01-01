//! What keys do: the hotkeys, and typing into a recording. Each platform reads
//! its keyboards and passes on every key as a Linux evdev code, also on Windows.
use crate::{
    app::Event,
    draft::delete_word,
    hotkey::{Hotkey, Modifiers},
    platform::keymap::{Keymap, Layout},
};
use std::{collections::BTreeSet, sync::mpsc};

// linux/input-event-codes.h
pub const ESCAPE: u16 = 1;
pub const BACKSPACE: u16 = 14;
pub const ENTER: u16 = 28;
pub const LEFT_CTRL: u16 = 29;
pub const LEFT_SHIFT: u16 = 42;
pub const RIGHT_SHIFT: u16 = 54;
pub const LEFT_ALT: u16 = 56;
pub const SPACE: u16 = 57;
pub const CAPS_LOCK: u16 = 58;
pub const NUM_LOCK: u16 = 69;
pub const SCROLL_LOCK: u16 = 70;
pub const KEYPAD_ENTER: u16 = 96;
pub const RIGHT_CTRL: u16 = 97;
pub const ALTGR: u16 = 100;
pub const LEFT_SUPER: u16 = 125;
pub const RIGHT_SUPER: u16 = 126;
/// The left mouse button. The other four follow it.
pub const MOUSE: u16 = 0x110;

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

/// What a key does to a recording.
#[derive(Debug, PartialEq)]
pub enum Signal {
    Start(Hotkey),
    Finish,
    Discard,
    /// The text being typed, after each change.
    Word(String),
    /// Deletes the last character of the transcript, or its last word.
    Erase(bool),
}

pub struct Keyboard {
    events: mpsc::Sender<Event>,
    /// Each starts a recording.
    hotkeys: Vec<Hotkey>,
    /// Their names on the active layout.
    pub labels: Vec<String>,
    /// Whether a hotkey may start a recording now.
    pub enabled: bool,
    /// Whether keys are reported as new hotkeys, and do nothing else.
    pub capturing: bool,
    /// Whether the panel for the look of the overlay is open. Escape closes it.
    #[cfg(target_os = "linux")]
    pub appearance: bool,
    /// The keys and mouse buttons that are down.
    pub held: BTreeSet<u16>,
    /// Caps, Num, and Scroll Lock.
    pub locks: [bool; 3],
    /// Held keys that apps do not know about.
    consumed: BTreeSet<u16>,
    mask_menu: bool,
    /// The number of the current recording, and how many there were.
    recording: Option<u64>,
    recordings: u64,
    layout: Option<Layout>,
    /// None until the layout is known. Until then, typing goes to the focused app.
    pub keymap: Option<Keymap>,
    /// The text being typed into the recording.
    text: String,
    /// The transcript was edited, so spaces are typed as they are needed.
    edited: bool,
}

impl Keyboard {
    pub fn new(events: mpsc::Sender<Event>) -> Self {
        Self {
            events,
            hotkeys: Vec::new(),
            labels: Vec::new(),
            enabled: false,
            capturing: false,
            #[cfg(target_os = "linux")]
            appearance: false,
            held: BTreeSet::new(),
            locks: [false; 3],
            consumed: BTreeSet::new(),
            mask_menu: false,
            recording: None,
            recordings: 0,
            layout: None,
            keymap: None,
            text: String::new(),
            edited: false,
        }
    }

    /// Handles a key that went down, repeated, or went up. Returns whether to hide it
    /// from apps.
    pub fn input(&mut self, key: u16, down: bool) -> bool {
        let changed = if down {
            self.held.insert(key)
        } else {
            self.held.remove(&key)
        };
        if !changed {
            let consumed = self.consumed.contains(&key);
            // Holding a text key or Space repeats it within the word. Backspace goes
            // on through the words before it.
            if down
                && consumed
                && self.recording.is_some()
                && self.edits(key)
                && (key == BACKSPACE || self.typing())
            {
                self.edit(key);
            }
            return consumed;
        }
        let consumed = if down {
            self.press(key)
        } else {
            self.consumed.remove(&key)
        };
        if down && consumed {
            self.consumed.insert(key);
            let (ctrl, alt, meta) = self.commands();
            self.mask_menu |= (alt || meta) && !ctrl;
        } else if down {
            for (lock, on) in [CAPS_LOCK, NUM_LOCK, SCROLL_LOCK]
                .iter()
                .zip(&mut self.locks)
            {
                *on ^= *lock == key;
            }
        }
        if let Some(keymap) = &mut self.keymap {
            keymap.update(key, down);
            // The layout can give these keys another use.
            [self.locks[0], self.locks[1]] = keymap.locks();
        }
        consumed
    }

    /// A new key press. Returns whether it is consumed.
    fn press(&mut self, key: u16) -> bool {
        let button = (MOUSE..MOUSE + 5).contains(&key);
        if self.capturing && !button && !MODIFIERS.contains(&key) {
            let _ = self.events.send(match key {
                ESCAPE => Event::HotkeyCancelled,
                _ => Event::HotkeyPressed(self.combination(key)),
            });
            return true;
        }
        let command = self.commands() != (false, false, false);
        if self.recording.is_none() {
            #[cfg(target_os = "linux")]
            if key == ESCAPE && !command && std::mem::take(&mut self.appearance) {
                let _ = self.events.send(Event::Appearance(false));
                return true;
            }
            return self.activate(key);
        }
        // Between words the transcript has its spaces already, unless it was edited.
        let between_words = self.keymap.is_some() && !self.typing() && !self.edited;
        match key {
            // The hotkeys must not reach apps, where Alt+Space opens the window menu.
            _ if self.hotkey(key).is_some() => {}
            SPACE if between_words && !command => {}
            ESCAPE if self.typing() => {
                self.clear();
                self.send(Signal::Word(String::new()));
            }
            _ if self.edits(key) => self.edit(key),
            ENTER | KEYPAD_ENTER => self.end(Signal::Finish),
            ESCAPE => self.end(Signal::Discard),
            _ => return false,
        }
        true
    }

    /// The key with the modifiers that are down, if nothing else is and it can be a hotkey.
    fn combination(&self, key: u16) -> Option<Hotkey> {
        let (ctrl, alt, meta) = self.commands();
        let modifiers = Modifiers {
            ctrl,
            alt,
            shift: self.held.contains(&LEFT_SHIFT) || self.held.contains(&RIGHT_SHIFT),
            meta,
        };
        let others = self.held.iter().filter(|held| **held != key).count();
        let hotkey = Hotkey::new(modifiers, key)?;
        (others == modifiers.count()).then_some(hotkey)
    }

    /// The hotkey that this key completes.
    fn hotkey(&self, key: u16) -> Option<Hotkey> {
        let hotkey = self.combination(key)?;
        self.hotkeys.contains(&hotkey).then_some(hotkey)
    }

    /// Whether it matters for this key that `held` is right.
    #[cfg(windows)]
    pub fn needs_modifiers(&self, key: u16) -> bool {
        self.capturing || self.hotkeys.iter().any(|hotkey| hotkey.key() == key)
    }

    /// Starts a recording if the key completes a hotkey. It is consumed even while busy,
    /// so it neither opens the Alt+Space window menu nor types a character.
    fn activate(&mut self, key: u16) -> bool {
        let Some(hotkey) = self.hotkey(key) else {
            return false;
        };
        if std::mem::take(&mut self.enabled) {
            self.recordings += 1;
            self.recording = Some(self.recordings);
            self.edited = false;
            self.clear();
            self.sync_keymap();
            self.send(Signal::Start(hotkey));
        }
        true
    }

    pub fn set_hotkeys(&mut self, hotkeys: Vec<Hotkey>) {
        self.hotkeys = hotkeys;
        self.name_hotkeys();
    }

    fn name_hotkeys(&mut self) {
        let mut keymap = self.layout.as_ref().and_then(Keymap::new);
        let mut label = |hotkey: &Hotkey| {
            let typed = keymap.as_mut().and_then(|keymap| {
                keymap.cancel(); // A dead key before this one.
                keymap.press(hotkey.key())
            });
            hotkey.label(typed)
        };
        self.labels = self.hotkeys.iter().map(&mut label).collect();
    }

    fn send(&self, signal: Signal) {
        if let Some(recording) = self.recording {
            let _ = self.events.send(Event::Key(recording, signal));
        }
    }

    fn end(&mut self, signal: Signal) {
        self.send(signal);
        self.recording = None;
        self.clear();
    }

    /// Types or deletes text at the end of the transcript.
    fn edit(&mut self, key: u16) {
        let whole_word = self.deletes_word(key);
        let Some(keymap) = &mut self.keymap else {
            return;
        };
        if key != BACKSPACE {
            let Some(typed) = keymap.press(key) else {
                return;
            };
            self.text.push_str(&typed);
        } else if keymap.waiting() {
            return keymap.cancel(); // Only the dead key goes.
        } else if self.text.is_empty() {
            self.edited = true;
            return self.send(Signal::Erase(whole_word));
        } else if whole_word {
            delete_word(&mut self.text);
        } else {
            self.text.pop();
        }
        self.send(Signal::Word(self.text.clone()));
    }

    /// Whether the key belongs to the transcript rather than to the focused app.
    fn edits(&self, key: u16) -> bool {
        let command = self.commands() != (false, false, false);
        let text = match key {
            SPACE | BACKSPACE => true,
            2..=13 | 16..=27 | 30..=41 | 43..=53 | 86 | 89 | 124 => true,
            // Keypad operators, then digits, which move the cursor without Num Lock.
            55 | 74 | 78 | 98 | 117 | 121 => true,
            71..=73 | 75..=77 | 79..=83 => self.locks[1],
            _ => false,
        };
        self.keymap.is_some() && text && (!command || self.deletes_word(key))
    }

    /// Ctrl+Backspace and Alt+Backspace, but not Ctrl+Alt+Backspace.
    fn deletes_word(&self, key: u16) -> bool {
        let (ctrl, alt, meta) = self.commands();
        key == BACKSPACE && ctrl != alt && !meta
    }

    /// Whether Ctrl, left Alt, and Super are held. They make a key an app shortcut.
    /// AltGr types characters instead.
    fn commands(&self) -> (bool, bool, bool) {
        let held = |keys: &[u16]| keys.iter().any(|key| self.held.contains(key));
        (
            held(&[LEFT_CTRL, RIGHT_CTRL]),
            held(&[LEFT_ALT]),
            held(&[LEFT_SUPER, RIGHT_SUPER]),
        )
    }

    /// Whether something was typed since the last speech, if only a dead key.
    fn typing(&self) -> bool {
        !self.text.is_empty() || self.keymap.as_ref().is_some_and(Keymap::waiting)
    }

    fn clear(&mut self) {
        self.text.clear();
        if let Some(keymap) = &mut self.keymap {
            keymap.cancel();
        }
    }

    /// Starts over with the keys and locks that are active now.
    pub fn reset(&mut self, held: BTreeSet<u16>, locks: [bool; 3]) {
        self.held = held;
        self.locks = locks;
        self.consumed.clear();
        self.sync_keymap();
    }

    /// Forgets the keys that are up again although nobody said so. Consumed keys always
    /// look like that.
    #[cfg(windows)]
    pub fn forget_released(&mut self, down: &BTreeSet<u16>) {
        let consumed = &self.consumed;
        self.held
            .retain(|key| down.contains(key) || consumed.contains(key));
    }

    fn sync_keymap(&mut self) {
        let [caps, num, _] = self.locks;
        if let Some(keymap) = &mut self.keymap {
            keymap.reset(self.held.iter().copied(), caps, num);
        }
    }

    pub fn set_layout(&mut self, layout: Layout) {
        if self.layout.as_ref() != Some(&layout) {
            self.keymap = Keymap::new(&layout);
            self.layout = Some(layout);
            self.sync_keymap();
            self.name_hotkeys();
        }
    }

    /// Ends a recording that stopped by itself. A newer one goes on.
    pub fn finish(&mut self, id: u64) {
        if self.recording == Some(id) {
            self.recording = None;
            self.clear();
        }
    }

    /// Completes the typed word because speech goes on. Returns false if it has changed
    /// meanwhile.
    pub fn end_word(&mut self, id: u64, word: &str) -> bool {
        let unchanged = self.recording == Some(id)
            && self.text == word
            && !self.keymap.as_ref().is_some_and(Keymap::waiting);
        if unchanged {
            self.clear();
        }
        unchanged
    }

    /// Whether to send a harmless key, because the last key press was hidden: apps
    /// would see Alt or Super pressed and released alone, which opens a menu.
    pub fn take_menu_mask(&mut self) -> bool {
        std::mem::take(&mut self.mask_menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_2: u16 = 3;
    const DEAD_ACUTE: u16 = 13; // On the Austrian layout.
    const TAB: u16 = 15;
    const E: u16 = 18;
    const Y: u16 = 21;
    const U_UMLAUT: u16 = 26;
    const KEYPAD_7: u16 = 71;

    const STARTS: [(u16, &str); 3] = [
        (LEFT_CTRL, "Ctrl+Space"),
        (RIGHT_CTRL, "Ctrl+Space"),
        (LEFT_ALT, "Alt+Space"),
    ];

    fn start(hotkey: &str) -> Option<Signal> {
        Some(Signal::Start(hotkey.parse().unwrap()))
    }

    /// A keyboard that may start one recording, and what it reports.
    struct Desk {
        keyboard: Keyboard,
        events: mpsc::Receiver<Event>,
    }

    impl Desk {
        fn new() -> Self {
            let (sender, events) = mpsc::channel();
            let mut keyboard = Keyboard::new(sender);
            keyboard.enabled = true;
            keyboard.set_hotkeys(crate::config::Config::default().hotkeys());
            keyboard.set_layout(Layout::austrian());
            Self { keyboard, events }
        }
        /// A desk where the shortcut was pressed and released.
        fn recording(modifier: u16) -> Self {
            let mut desk = Self::new();
            desk.down(modifier);
            desk.down(SPACE);
            desk.up(SPACE);
            desk.up(modifier);
            desk
        }
        /// Presses or repeats a key. Returns its signal and whether apps miss it.
        fn down(&mut self, key: u16) -> (Option<Signal>, bool) {
            let consumed = self.keyboard.input(key, true);
            let signal = self.events.try_recv().ok().map(|event| match event {
                Event::Key(id, signal) => {
                    assert_eq!(id, self.keyboard.recordings);
                    signal
                }
                _ => panic!("unexpected event"),
            });
            assert!(self.events.try_recv().is_err(), "more than one signal");
            (signal, consumed)
        }
        fn up(&mut self, key: u16) -> bool {
            let consumed = self.keyboard.input(key, false);
            assert!(self.events.try_recv().is_err(), "releases do nothing");
            consumed
        }
        /// Presses and releases a key, which apps see entirely or not at all.
        fn tap(&mut self, key: u16) -> (Option<Signal>, bool) {
            let (signal, consumed) = self.down(key);
            assert_eq!(self.up(key), consumed);
            (signal, consumed)
        }
        fn types(&mut self, key: u16, text: &str) {
            assert_eq!(self.down(key), (word(text), true));
            assert!(self.up(key));
        }
    }

    fn word(text: &str) -> Option<Signal> {
        Some(Signal::Word(text.into()))
    }
    const IGNORED: (Option<Signal>, bool) = (None, false);
    const SWALLOWED: (Option<Signal>, bool) = (None, true);

    #[test]
    fn shortcuts_start_at_once_and_both_release_orders_keep_recording() {
        for (modifier, hotkey) in STARTS {
            for releases in [[modifier, SPACE], [SPACE, modifier]] {
                let mut desk = Desk::new();
                assert_eq!(desk.down(modifier), IGNORED);
                assert_eq!(desk.down(SPACE), (start(hotkey), true));
                for key in releases {
                    assert_eq!(desk.up(key), key == SPACE);
                }
                assert_eq!(desk.down(ENTER), (Some(Signal::Finish), true));
            }
        }
    }

    #[test]
    fn modifiers_alone_and_other_keys_alone_remain_ordinary() {
        for key in [LEFT_CTRL, RIGHT_CTRL, LEFT_ALT, SPACE, ENTER, ESCAPE] {
            let mut desk = Desk::new();
            assert_eq!(desk.down(key), IGNORED);
            assert_eq!(desk.tap(key), IGNORED);
        }
    }

    #[test]
    fn repeats_never_stop_a_new_recording_or_restart_a_finished_one() {
        for (modifier, _) in STARTS {
            let mut desk = Desk::new();
            desk.down(modifier);
            desk.down(SPACE);
            assert_eq!(desk.down(SPACE), SWALLOWED);
            assert_eq!(desk.tap(SPACE), SWALLOWED);
            assert_eq!(desk.down(ENTER), (Some(Signal::Finish), true));
            desk.keyboard.enabled = true;
            assert_eq!(desk.down(ENTER), SWALLOWED);
            assert_eq!(desk.tap(ENTER), SWALLOWED);
        }
    }

    #[test]
    fn enter_finishes_and_escape_discards_only_while_recording() {
        for (modifier, _) in STARTS {
            for (key, signal) in [
                (ENTER, Signal::Finish),
                (KEYPAD_ENTER, Signal::Finish),
                (ESCAPE, Signal::Discard),
            ] {
                let mut desk = Desk::new();
                assert_eq!(desk.tap(key), IGNORED);
                desk.down(modifier);
                desk.down(SPACE);
                assert_eq!(desk.down(key), (Some(signal), true));
                // Stay swallowed even when the app becomes ready again.
                desk.keyboard.enabled = true;
                assert_eq!(desk.tap(key), SWALLOWED);
                assert!(desk.up(SPACE) && !desk.up(modifier));
                assert_eq!(desk.tap(key), IGNORED);
            }
        }
    }

    #[test]
    fn only_space_pressed_after_the_modifier_starts() {
        for enabled in [false, true] {
            for (modifier, _) in STARTS {
                let mut desk = Desk::new();
                desk.keyboard.enabled = enabled;
                desk.down(modifier);
                assert_eq!(desk.tap(ENTER), IGNORED);
            }
        }
        for held in [ENTER, SPACE] {
            let mut desk = Desk::new();
            desk.keyboard.held.insert(held);
            desk.down(LEFT_CTRL);
            assert_eq!(desk.down(SPACE), IGNORED);
            desk.up(held);
            desk.up(SPACE);
            assert_eq!(desk.down(SPACE).0, start("Ctrl+Space"));
        }
    }

    #[test]
    fn extra_keys_altgr_and_held_mouse_buttons_do_not_start() {
        for (modifier, _) in STARTS {
            for extra in [LEFT_SHIFT, ALTGR, LEFT_SUPER, E, ESCAPE, MOUSE, MOUSE + 4] {
                let mut desk = Desk::new();
                assert_eq!(desk.down(extra), IGNORED);
                assert_eq!(desk.down(modifier), IGNORED);
                assert_eq!(desk.tap(SPACE), IGNORED);
            }
        }
        for keys in [&[ALTGR][..], &[LEFT_CTRL, LEFT_ALT]] {
            let mut desk = Desk::new();
            for &key in keys {
                desk.down(key);
            }
            assert_eq!(desk.down(SPACE), IGNORED);
        }
    }

    #[test]
    fn shortcuts_are_swallowed_while_busy_and_need_a_fresh_space_press() {
        for (modifier, hotkey) in STARTS {
            let mut desk = Desk::new();
            desk.keyboard.enabled = false;
            desk.down(modifier);
            assert_eq!(desk.down(SPACE), SWALLOWED);
            desk.keyboard.enabled = true;
            assert_eq!(desk.tap(SPACE), SWALLOWED);
            assert_eq!(desk.down(SPACE), (start(hotkey), true));
            assert!(!desk.keyboard.enabled);
        }
    }

    #[test]
    fn a_recording_that_stops_by_itself_cannot_end_the_next_one() {
        let mut desk = Desk::new();
        desk.down(LEFT_ALT);
        desk.down(SPACE);
        desk.keyboard.finish(1);
        assert_eq!(desk.keyboard.recording, None);
        assert_eq!(desk.tap(SPACE), SWALLOWED);
        desk.up(LEFT_ALT);
        assert_eq!(desk.tap(SPACE), IGNORED);
        desk.keyboard.enabled = true;
        desk.down(LEFT_CTRL);
        assert_eq!(desk.tap(SPACE), (start("Ctrl+Space"), true));
        desk.keyboard.finish(1);
        assert_eq!(desk.keyboard.recording, Some(2));
        assert_eq!(desk.down(ESCAPE), (Some(Signal::Discard), true));
    }

    #[test]
    fn alt_is_masked_once_per_hidden_key_and_never_while_ctrl_is_held() {
        for enabled in [true, false] {
            let mut desk = Desk::new();
            desk.keyboard.enabled = enabled;
            desk.down(LEFT_ALT);
            desk.down(SPACE);
            assert!(desk.keyboard.take_menu_mask());
            assert!(!desk.keyboard.take_menu_mask());
            desk.tap(SPACE);
            assert!(!desk.keyboard.take_menu_mask());
        }
        let mut desk = Desk::recording(LEFT_CTRL);
        assert!(!desk.keyboard.take_menu_mask());
        desk.down(LEFT_ALT);
        assert_eq!(desk.tap(SPACE), SWALLOWED);
        assert!(desk.keyboard.take_menu_mask());
        desk.down(RIGHT_CTRL);
        assert_eq!(desk.tap(SPACE), IGNORED);
        assert!(!desk.keyboard.take_menu_mask());
    }

    #[test]
    fn typing_goes_to_the_transcript_on_the_active_layout() {
        let mut desk = Desk::recording(LEFT_CTRL);
        desk.types(Y, "z");
        assert_eq!(desk.down(U_UMLAUT), (word("zü"), true));
        assert_eq!(desk.down(U_UMLAUT), (word("züü"), true));
        assert!(desk.up(U_UMLAUT));
        assert_eq!(desk.down(LEFT_SHIFT), IGNORED);
        desk.types(KEY_2, "züü\"");
        assert!(!desk.up(LEFT_SHIFT));
        assert_eq!(desk.tap(CAPS_LOCK), IGNORED);
        desk.types(E, "züü\"E");
        assert_eq!(desk.tap(CAPS_LOCK), IGNORED);
        // Holding Backspace goes on through the spoken words before.
        for text in ["züü\"", "züü", "zü", "z", ""] {
            assert_eq!(desk.down(BACKSPACE), (word(text), true));
        }
        assert_eq!(desk.down(BACKSPACE), (Some(Signal::Erase(false)), true));
        assert_eq!(desk.tap(BACKSPACE), (Some(Signal::Erase(false)), true));
        // After the recording a held key stays hidden until it is pressed again.
        assert_eq!(desk.down(E), (word("e"), true));
        desk.keyboard.finish(1);
        assert_eq!(desk.tap(E), SWALLOWED);
        assert_eq!(desk.tap(E), IGNORED);
    }

    #[test]
    fn dead_keys_wait_for_the_next_key() {
        let mut desk = Desk::recording(LEFT_CTRL);
        assert_eq!(desk.tap(DEAD_ACUTE), SWALLOWED);
        desk.types(E, "é");
        // Backspace and Escape drop a waiting accent first.
        assert_eq!(desk.tap(DEAD_ACUTE), SWALLOWED);
        assert!(!desk.keyboard.end_word(1, "é"));
        assert_eq!(desk.tap(BACKSPACE), SWALLOWED);
        desk.types(BACKSPACE, "");
        assert_eq!(desk.tap(DEAD_ACUTE), SWALLOWED);
        assert_eq!(desk.tap(ESCAPE), (word(""), true));
        assert_eq!(desk.tap(DEAD_ACUTE), SWALLOWED);
        assert!(matches!(desk.tap(SPACE), (Some(Signal::Word(text)), true) if !text.is_empty()));
    }

    #[test]
    fn ctrl_or_alt_with_backspace_deletes_whole_words() {
        for (modifier, _) in STARTS {
            let mut desk = Desk::recording(LEFT_CTRL);
            for (key, text) in [(E, "e"), (SPACE, "e "), (E, "e e")] {
                desk.types(key, text);
            }
            desk.down(modifier);
            // Held down, it goes on from the typed words into the speech.
            assert_eq!(desk.down(BACKSPACE), (word("e "), true));
            assert_eq!(desk.down(BACKSPACE), (word(""), true));
            assert_eq!(desk.down(BACKSPACE), (Some(Signal::Erase(true)), true));
            assert_eq!(desk.tap(BACKSPACE), (Some(Signal::Erase(true)), true));
            assert_eq!(desk.keyboard.take_menu_mask(), modifier == LEFT_ALT);
            desk.keyboard.finish(1);
            assert_eq!(desk.tap(BACKSPACE), IGNORED);
        }
        for other in [LEFT_ALT, LEFT_SUPER] {
            let mut desk = Desk::recording(LEFT_CTRL);
            desk.down(LEFT_CTRL);
            desk.down(other);
            assert_eq!(desk.tap(BACKSPACE), IGNORED);
        }
    }

    #[test]
    fn space_types_a_space_only_where_one_can_be_missing() {
        let mut desk = Desk::recording(LEFT_CTRL);
        // The transcript separates speech and words itself.
        assert_eq!(desk.down(SPACE), SWALLOWED);
        assert_eq!(desk.tap(SPACE), SWALLOWED);
        desk.types(E, "e");
        assert_eq!(desk.down(SPACE), (word("e "), true));
        assert_eq!(desk.tap(SPACE), (word("e  "), true));
        assert!(!desk.keyboard.end_word(1, "e"));
        assert!(desk.keyboard.end_word(1, "e  "));
        assert_eq!(desk.tap(SPACE), SWALLOWED);
        // After erasing it may be missing.
        assert_eq!(desk.tap(BACKSPACE), (Some(Signal::Erase(false)), true));
        desk.types(SPACE, " ");
        // The shortcuts do nothing; Super+Space belongs to the desktop.
        for modifier in [LEFT_CTRL, RIGHT_CTRL, LEFT_ALT, LEFT_SUPER] {
            desk.down(modifier);
            assert_eq!(desk.down(SPACE), (None, modifier != LEFT_SUPER));
            assert_eq!(desk.tap(SPACE), (None, modifier != LEFT_SUPER));
            desk.up(modifier);
        }
    }

    #[test]
    fn escape_removes_typed_text_first_and_enter_always_finishes() {
        let mut desk = Desk::recording(LEFT_CTRL);
        desk.types(E, "e");
        assert_eq!(desk.down(ESCAPE), (word(""), true));
        // Holding the key must not go on to discard the recording.
        assert_eq!(desk.tap(ESCAPE), SWALLOWED);
        desk.types(E, "e");
        assert_eq!(desk.tap(ENTER), (Some(Signal::Finish), true));
        assert!(!desk.keyboard.typing());
        let mut desk = Desk::recording(LEFT_CTRL);
        assert_eq!(desk.tap(ESCAPE), (Some(Signal::Discard), true));
    }

    #[test]
    fn app_shortcuts_navigation_and_clicks_still_reach_apps() {
        let mut desk = Desk::recording(LEFT_ALT);
        for modifier in [LEFT_CTRL, RIGHT_CTRL, LEFT_ALT, LEFT_SUPER, RIGHT_SUPER] {
            assert_eq!(desk.down(modifier), IGNORED);
            assert_eq!(desk.tap(E), IGNORED);
            assert!(!desk.up(modifier));
        }
        for key in [TAB, LEFT_SHIFT, ALTGR, MOUSE, KEYPAD_7, NUM_LOCK] {
            assert_eq!(desk.tap(key), IGNORED);
        }
        desk.types(KEYPAD_7, "7");
        assert_eq!(desk.tap(ENTER), (Some(Signal::Finish), true));
    }

    #[test]
    fn typing_reaches_apps_until_the_layout_is_known() {
        let mut desk = Desk::new();
        desk.keyboard.set_layout(Layout::default());
        desk.down(LEFT_CTRL);
        assert_eq!(desk.tap(SPACE).0, start("Ctrl+Space"));
        assert_eq!(desk.tap(BACKSPACE), IGNORED);
        desk.up(LEFT_CTRL);
        for key in [E, SPACE, BACKSPACE] {
            assert_eq!(desk.tap(key), IGNORED);
        }
        desk.keyboard.set_layout(Layout::austrian());
        desk.types(E, "e");
    }

    #[test]
    fn any_hotkey_starts_its_language_and_is_hidden_from_apps() {
        const F5: u16 = 63;
        for (hotkey, modifiers, key) in [
            ("F5", &[][..], F5),
            ("Ctrl+Alt+E", &[LEFT_CTRL, LEFT_ALT], E),
            ("Ctrl+Alt+E", &[LEFT_ALT, RIGHT_CTRL], E),
            ("Shift+Super+Y", &[RIGHT_SUPER, RIGHT_SHIFT], Y),
        ] {
            let mut desk = Desk::new();
            desk.keyboard.hotkeys = vec![hotkey.parse().unwrap()];
            for &modifier in modifiers {
                assert_eq!(desk.down(modifier), IGNORED);
            }
            assert_eq!(desk.down(key), (start(hotkey), true));
            // Apps would otherwise see Super alone, which opens the overview.
            let alone = modifiers.contains(&RIGHT_SUPER);
            assert_eq!(desk.keyboard.take_menu_mask(), alone);
            assert!(desk.up(key));
            // It does nothing while recording, also where it could type.
            assert_eq!(desk.tap(key), SWALLOWED);
            for &modifier in modifiers {
                assert!(!desk.up(modifier));
            }
            desk.types(E, "e");
            assert_eq!(desk.tap(ENTER), (Some(Signal::Finish), true));
            // The former hotkeys belong to the apps again.
            desk.keyboard.enabled = true;
            desk.down(LEFT_CTRL);
            assert_eq!(desk.tap(SPACE), IGNORED);
        }
    }

    #[test]
    fn a_hotkey_needs_exactly_its_modifiers() {
        let mut desk = Desk::new();
        desk.keyboard.hotkeys = vec!["Ctrl+Shift+E".parse().unwrap()];
        for keys in [
            &[][..],
            &[LEFT_CTRL],
            &[LEFT_SHIFT],
            &[LEFT_CTRL, LEFT_SHIFT, LEFT_ALT],
            &[LEFT_CTRL, LEFT_SHIFT, ALTGR],
            &[LEFT_CTRL, LEFT_SHIFT, MOUSE],
            &[LEFT_CTRL, LEFT_SHIFT, RIGHT_SHIFT],
        ] {
            for &key in keys {
                desk.down(key);
            }
            assert_eq!(desk.tap(E), IGNORED, "{keys:?}");
            for &key in keys {
                desk.up(key);
            }
        }
        desk.down(LEFT_SHIFT);
        desk.down(LEFT_CTRL);
        assert_eq!(desk.tap(E), (start("Ctrl+Shift+E"), true));
    }

    #[test]
    fn a_new_hotkey_is_reported_and_does_nothing_else() {
        let mut desk = Desk::new();
        desk.keyboard.capturing = true;
        let mut press = |keys: &[u16]| {
            for (index, &key) in keys.iter().enumerate() {
                let last = index + 1 == keys.len();
                assert_eq!(desk.keyboard.input(key, true), last);
            }
            for &key in keys {
                desk.keyboard.input(key, false);
            }
            let event = desk.events.try_recv().unwrap();
            assert!(desk.events.try_recv().is_err());
            event
        };
        for (keys, name) in [
            (&[LEFT_CTRL, SPACE][..], Some("Ctrl+Space")),
            (&[LEFT_SUPER, LEFT_SHIFT, E], Some("Shift+Super+E")),
            (&[E], None),
            (&[LEFT_CTRL, ENTER], None),
            (&[LEFT_CTRL, CAPS_LOCK], None),
            (&[ALTGR, E], None),
        ] {
            let Event::HotkeyPressed(hotkey) = press(keys) else {
                panic!("another event");
            };
            assert_eq!(hotkey.map(|hotkey| hotkey.to_string()).as_deref(), name);
        }
        assert!(matches!(press(&[ESCAPE]), Event::HotkeyCancelled));
        // Clicks still reach apps.
        assert_eq!(desk.tap(MOUSE), IGNORED);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn escape_closes_the_open_panel_once_and_then_reaches_apps_again() {
        let mut desk = Desk::new();
        desk.keyboard.appearance = true;
        // With a modifier, it is for the desktop.
        desk.keyboard.input(LEFT_ALT, true);
        assert!(!desk.keyboard.input(ESCAPE, true));
        desk.keyboard.input(ESCAPE, false);
        desk.keyboard.input(LEFT_ALT, false);
        assert!(desk.events.try_recv().is_err());
        assert!(desk.keyboard.input(ESCAPE, true) && desk.keyboard.input(ESCAPE, false));
        let closed = desk.events.try_recv();
        assert!(matches!(closed, Ok(Event::Appearance(false))));
        assert!(!desk.keyboard.input(ESCAPE, true));
        assert!(desk.events.try_recv().is_err());
    }

    #[test]
    fn labels_follow_the_layout() {
        let mut desk = Desk::new();
        let hotkeys = ["Ctrl+Space", "Ctrl+=", "Ctrl+Y", "F5"];
        let hotkeys = hotkeys.map(|hotkey| hotkey.parse().unwrap());
        desk.keyboard.set_hotkeys(hotkeys.to_vec());
        // The accent after ß is a dead key, which types nothing by itself.
        let labels = ["Ctrl+Space", "Ctrl+=", "Ctrl+Z", "F5"];
        assert_eq!(desk.keyboard.labels, labels);
        desk.keyboard.set_layout(Layout::default());
        assert_eq!(desk.keyboard.labels[2], "Ctrl+Y");
    }
}
