//! The transcript of one recording: recognized speech with typed words between.
//! `speech[n]` was spoken before `words[n]`, and the last speech follows them all.
use std::ops::Range;

/// A text and the parts of it that were typed.
#[derive(Clone, Default)]
pub struct Marked {
    pub text: String,
    pub typed: Vec<Range<usize>>,
}

impl Marked {
    fn push(&mut self, piece: &str, typed: bool) {
        let start = self.text.len();
        self.text.push_str(piece);
        if typed && !piece.is_empty() {
            self.typed.push(start..self.text.len());
        }
    }
    /// Adds a piece, after a space where one is needed.
    fn append(&mut self, piece: &str, typed: bool) {
        let Some(first) = piece.chars().next() else {
            return;
        };
        let closes = matches!(first, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}');
        let opened = self.text.ends_with(['(', '[', '{']);
        if !self.text.is_empty() && !self.text.ends_with(' ') && !closes && !opened {
            self.text.push(' ');
        }
        self.push(piece, typed);
    }
    /// Deletes the last character or word.
    fn erase(&mut self, word: bool) {
        if word {
            delete_word(&mut self.text);
        } else {
            self.text.pop();
        }
        let end = self.text.len();
        self.typed.retain(|part| part.start < end);
        if let Some(part) = self.typed.last_mut() {
            part.end = part.end.min(end);
        }
    }
}

#[derive(Default)]
pub struct Draft {
    speech: Vec<String>,
    words: Vec<String>,
    typing: bool,
    /// Text the user has erased from, replacing the first `edited` segments and
    /// words. It no longer changes when their recognition does.
    text: Marked,
    edited: usize,
    /// The last of these segments as it was shown when erasing began.
    shown: String,
    latest: String,
    /// Its words that were spoken by then, but recognized only later.
    late: String,
    /// The word typed right after erasing. It continues the text at the cursor,
    /// without the space that otherwise separates words.
    correction: Option<usize>,
}

impl Draft {
    /// Updates the word being typed. Returns true when it starts a new word, so
    /// the speech so far must be closed at this point.
    pub fn type_word(&mut self, text: &str) -> bool {
        let starts = !self.typing && !text.is_empty();
        if starts {
            let edited = self.edited > 0
                && self.words[self.edited..].iter().all(String::is_empty)
                && (self.speech.iter().skip(self.edited)).all(|speech| speech.trim().is_empty());
            if edited {
                self.correction = Some(self.words.len());
            }
            self.words.push(String::new());
        }
        if self.typing || starts {
            *self.words.last_mut().unwrap() = text.into();
        }
        self.typing = !text.is_empty();
        starts
    }
    pub fn end_word(&mut self) {
        self.typing = false;
    }
    /// The unfinished word, if any.
    pub fn word(&self) -> Option<&str> {
        self.typing.then(|| self.words.last().unwrap().as_str())
    }
    /// Deletes the last character or word, spoken or typed. Returns true when the
    /// speech so far must be closed at this point.
    pub fn erase(&mut self, word: bool) -> bool {
        let mut text = self.compose();
        if text.text.trim_end().is_empty() {
            return false;
        }
        let current = self.words.len();
        let speech = self.speech.get(current).cloned().unwrap_or_default();
        let closes = self.edited < current || current == 0 || !speech.trim().is_empty();
        if closes {
            self.words.push(String::new());
            self.edited = self.words.len();
            self.latest = speech;
        }
        self.shown = self.latest.clone();
        self.late.clear();
        self.typing = false;
        self.correction = None;
        text.erase(word);
        self.text = text;
        closes
    }
    pub fn set_speech(&mut self, segment: usize, text: &str) {
        if segment < self.edited {
            if segment + 1 == self.edited {
                self.latest = text.into();
                // Recognition may still finish the last shown word or correct
                // it; only new words after it matter.
                self.late = text
                    .strip_prefix(self.shown.trim_end())
                    .and_then(|more| more.split_once(char::is_whitespace))
                    .map_or(String::new(), |(_, words)| words.trim().into());
            }
            return;
        }
        if self.speech.len() <= segment {
            self.speech.resize(segment + 1, String::new());
        }
        self.speech[segment] = text.into();
    }
    /// Whether words (not only punctuation) were recognized after the last typed word.
    pub fn spoken_after_word(&self) -> bool {
        self.speech
            .get(self.words.len())
            .is_some_and(|text| text.chars().any(char::is_alphanumeric))
    }
    pub fn text(&self) -> String {
        self.compose().text.trim_end().into()
    }
    /// The text with a cursor at its end, after a typed or uncovered space.
    /// While typing, the cursor belongs to the typed text.
    pub fn preview(&self) -> Marked {
        let mut text = self.compose();
        if self.word().is_some_and(|word| word.ends_with(' ')) && !text.text.ends_with(' ') {
            text.push(" ", false);
        }
        text.push("▏", self.typing);
        text
    }
    fn compose(&self) -> Marked {
        let mut result = self.text.clone();
        if let Some(word) = self.correction {
            result.push(&self.words[word], true);
        }
        result.append(&self.late, false);
        for index in self.edited..self.speech.len().max(self.words.len()) {
            let speech = self.speech.get(index).map_or("", |text| text.trim());
            if !result.text.is_empty() && !result.text.ends_with(['.', '!', '?']) {
                result.append(&continue_sentence(speech), false);
            } else {
                result.append(speech, false);
            }
            if self.correction != Some(index) {
                let word = self.words.get(index).map_or("", |word| word.trim());
                result.append(word, true);
            }
        }
        result
    }
}

/// English and German words that are capitalized only at the start of a sentence.
/// Names and German nouns must keep their capital, so unknown words stay as they are.
const SMALL_WORDS: &str = " a about after all also an and are as at be because been before but by \
can could did do does for from had has have he how if in into is it its like my no not of on or our \
over should since so than that the their then there these they this those through to under until \
was we were what when where which while who will with without would you your \
aber als am auch auf aus bei bin bis da damit dann das dass dein dem den denn der des die dieser \
diese dieses doch du durch ein eine einem einen einer er es für gegen hat haben hier ich im ist \
jetzt kann kein keine man mein mit muss nach nicht noch nur ob oder ohne sehr sein sind soll über \
um und uns unter vom von vor war waren was weil wenn werden wie wir wird wo wurde zu zum zur \
zwischen ";

/// Each segment is recognized as a new sentence; undo its capital after a typed word.
fn continue_sentence(speech: &str) -> String {
    let word = speech
        .split(|character: char| !character.is_alphabetic())
        .next()
        .unwrap_or("");
    let small = word.to_lowercase();
    let capitalized = word.chars().skip(1).all(char::is_lowercase);
    if word.is_empty() || !capitalized || !SMALL_WORDS.contains(&format!(" {small} ")) {
        return speech.into();
    }
    small + &speech[word.len()..]
}

/// Deletes the last word and the spaces after it, but not the space before it.
pub fn delete_word(text: &mut String) {
    let words = text.trim_end();
    let start = words
        .char_indices()
        .rfind(|(_, character)| character.is_whitespace())
        .map_or(0, |(index, character)| index + character.len_utf8());
    text.truncate(start);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_words_keep_their_place_at_the_start_middle_and_end() {
        let mut draft = Draft::default();
        assert!(draft.type_word("K"));
        assert!(!draft.type_word("Kubernetes"));
        draft.end_word();
        draft.set_speech(1, "runs on");
        assert!(draft.type_word("Hetzner"));
        draft.end_word();
        // Speech from before the word may be recognized after it was typed.
        draft.set_speech(1, "runs on my");
        assert_eq!(draft.text(), "Kubernetes runs on my Hetzner");
        draft.set_speech(2, "and");
        assert!(draft.type_word("Proxmox"));
        assert_eq!(draft.text(), "Kubernetes runs on my Hetzner and Proxmox");
    }

    #[test]
    fn consecutive_words_are_separated_and_removed_words_leave_no_gap() {
        let mut draft = Draft::default();
        draft.set_speech(0, "open");
        draft.type_word("Visual");
        draft.end_word();
        draft.type_word("Studio");
        assert_eq!(draft.text(), "open Visual Studio");
        assert!(!draft.type_word(""));
        assert_eq!(draft.word(), None);
        assert_eq!(draft.text(), "open Visual");
        assert!(!draft.type_word("")); // Nothing left to remove.
        assert_eq!(draft.text(), "open Visual");
        assert!(draft.type_word("Code"));
        assert_eq!(draft.word(), Some("Code"));
        assert_eq!(draft.text(), "open Visual Code");
    }

    #[test]
    fn punctuation_joins_without_a_space() {
        let mut draft = Draft::default();
        draft.set_speech(0, "I use");
        draft.type_word("Zellij");
        draft.set_speech(1, ". It works");
        assert_eq!(draft.text(), "I use Zellij. It works");
        draft.end_word();
        draft.type_word("(tmux)");
        assert_eq!(draft.text(), "I use Zellij. It works (tmux)");
        draft.end_word();
        draft.type_word("!");
        assert_eq!(draft.text(), "I use Zellij. It works (tmux)!");
    }

    #[test]
    fn speech_after_a_word_continues_the_sentence() {
        let text = |word: &str, speech: &str| {
            let mut draft = Draft::default();
            draft.type_word(word);
            draft.set_speech(1, speech);
            draft.text()
        };
        for (speech, expected) in [
            ("Is running", "Zellij is running"),
            ("It's fast", "Zellij it's fast"),
            ("Über das", "Zellij über das"),
            ("Und Server", "Zellij und Server"),
            ("Server laufen", "Zellij Server laufen"),
            ("I think", "Zellij I think"),
            ("IT department", "Zellij IT department"),
        ] {
            assert_eq!(text("Zellij", speech), expected);
        }
        assert_eq!(text("Zellij.", "Is it"), "Zellij. Is it");
        let mut draft = Draft::default();
        draft.set_speech(0, "The end");
        assert_eq!(draft.text(), "The end");
    }

    fn erase(draft: &mut Draft, count: usize) -> usize {
        (0..count).filter(|_| draft.erase(false)).count()
    }

    #[test]
    fn spoken_and_typed_text_is_erased_from_the_end() {
        let mut draft = Draft::default();
        assert_eq!(draft.preview().text, "▏");
        assert!(!draft.erase(false)); // Nothing to erase, nothing to close.
        draft.set_speech(0, "I use");
        assert!(draft.type_word("Zellij"));
        draft.end_word();
        draft.set_speech(1, "every day");
        // Speech is closed only once for consecutive deletions.
        assert_eq!(erase(&mut draft, 3), 1);
        assert_eq!(draft.preview().text, "I use Zellij every ▏");
        assert_eq!(draft.text(), "I use Zellij every");
        assert_eq!(erase(&mut draft, 9), 0);
        assert_eq!(draft.preview().text, "I use Zell▏");
        // Speech and words continue from there, in new segments.
        assert!(draft.type_word("x"));
        assert_eq!(draft.text(), "I use Zellx");
        draft.type_word("");
        draft.set_speech(3, "And more");
        assert_eq!(draft.text(), "I use Zell and more");
        assert_eq!(erase(&mut draft, 100), 1);
        assert_eq!(draft.text(), "");
        draft.set_speech(4, "New start");
        assert_eq!(draft.text(), "New start");
    }

    #[test]
    fn typing_after_erasing_continues_at_the_cursor() {
        let spoken = |count: usize| {
            let mut draft = Draft::default();
            draft.set_speech(0, "I use Selig");
            erase(&mut draft, count);
            draft
        };
        // Within a word, and with the space that is still there or typed again.
        for (count, typed, expected) in [
            (3, "f", "I use Sef"),
            (5, "Zellij", "I use Zellij"),
            (6, "d", "I used"),
            (6, " Zellij", "I use Zellij"),
            (0, "Zellij", "I use Selig Zellij"),
        ] {
            let mut draft = spoken(count);
            assert!(draft.type_word(typed));
            assert_eq!(draft.text(), expected);
            // Speech that follows is separated again, and so is the next word.
            draft.end_word();
            draft.set_speech(if count == 0 { 1 } else { 2 }, "And more");
            assert_eq!(draft.text(), format!("{expected} and more"));
            draft.type_word("x");
            assert_eq!(draft.text(), format!("{expected} and more x"));
        }
        // A typed space is shown once, also before the first letter.
        let mut draft = spoken(6);
        draft.type_word(" ");
        assert_eq!(draft.preview().text, "I use ▏");
        draft.type_word(" Z");
        assert_eq!(draft.preview().text, "I use Z▏");
        // Removing the typed letters and typing again is still a correction.
        let mut draft = spoken(5);
        draft.type_word("X");
        draft.type_word("");
        assert_eq!(draft.preview().text, "I use ▏");
        draft.type_word("Zel");
        assert_eq!(draft.text(), "I use Zel");
        // Words recognized late were spoken after the corrected one.
        let mut draft = spoken(3);
        draft.type_word("f");
        draft.set_speech(0, "I use Selig on it");
        assert_eq!(draft.text(), "I use Sef on it");
        // Speech after erasing makes the next word an ordinary one.
        let mut draft = spoken(3);
        draft.set_speech(1, "on it");
        draft.type_word("x");
        assert_eq!(draft.text(), "I use Se on it x");
    }

    #[test]
    fn typed_parts_stay_marked_after_speech_and_erasing() {
        let typed = |draft: &Draft| {
            let Marked { text, typed } = draft.preview();
            let parts = typed.into_iter().map(|part| text[part].to_string());
            parts.collect::<Vec<_>>()
        };
        let mut draft = Draft::default();
        draft.set_speech(0, "I use");
        draft.type_word("Zellij");
        assert_eq!(typed(&draft), ["Zellij", "▏"]);
        draft.end_word();
        draft.set_speech(1, "on");
        // The place moves when speech from before the word is recognized late.
        draft.set_speech(0, "Today I use");
        assert_eq!(typed(&draft), ["Zellij"]);
        draft.type_word("Grüße");
        draft.end_word();
        draft.set_speech(2, "every day");
        assert_eq!(typed(&draft), ["Zellij", "Grüße"]);
        // Erasing keeps what is left of a typed word.
        erase(&mut draft, 12);
        assert_eq!(draft.text(), "Today I use Zellij on Grü");
        assert_eq!(typed(&draft), ["Zellij", "Grü"]);
        draft.erase(true);
        assert_eq!(typed(&draft), ["Zellij"]);
        // Of a corrected spoken word, only the new letters were typed.
        erase(&mut draft, 2);
        draft.type_word("ff");
        draft.end_word();
        draft.set_speech(4, "now");
        assert_eq!(draft.text(), "Today I use Zellij off now");
        assert_eq!(typed(&draft), ["Zellij", "ff"]);
    }

    #[test]
    fn whole_words_are_erased_across_typed_and_spoken_text() {
        let mut draft = Draft::default();
        draft.set_speech(0, "I use");
        draft.type_word("Zellij");
        draft.end_word();
        draft.set_speech(1, "every day, für dich.");
        for (closes, left) in [
            (true, "I use Zellij every day, für ▏"),
            (false, "I use Zellij every day, ▏"),
            (false, "I use Zellij every ▏"),
            (false, "I use Zellij ▏"),
            (false, "I use ▏"),
            (false, "I ▏"),
            (false, "▏"),
            (false, "▏"),
        ] {
            assert_eq!(draft.erase(true), closes);
            assert_eq!(draft.preview().text, left);
        }
        // Late recognition does not bring the words back.
        draft.set_speech(1, "every day, für dich.");
        assert_eq!(draft.text(), "");
    }

    #[test]
    fn erased_text_never_returns_but_unseen_words_are_kept() {
        let erased = |text: &str| {
            let mut draft = Draft::default();
            draft.set_speech(0, "hello wor");
            assert_eq!(erase(&mut draft, 4), 1);
            draft.set_speech(0, text);
            draft
        };
        for same in ["hello wor", "hello world", "hello world.", "Hallo Welt."] {
            assert_eq!(erased(same).text(), "hello");
        }
        assert_eq!(erased("hello world it").text(), "hello it");
        // Later results replace earlier ones, also after erasing again.
        let mut draft = erased("hello world it");
        draft.set_speech(0, "hello world it works.");
        assert_eq!(draft.text(), "hello it works.");
        assert!(!draft.erase(false));
        draft.set_speech(0, "hello world it works.");
        assert_eq!(draft.text(), "hello it works");
        draft.set_speech(1, "Is good");
        assert_eq!(draft.text(), "hello it works is good");
    }

    #[test]
    fn only_real_speech_after_the_word_counts_as_continued_speaking() {
        let mut draft = Draft::default();
        draft.set_speech(0, "before");
        draft.type_word("word");
        assert!(!draft.spoken_after_word());
        draft.set_speech(1, ".");
        assert!(!draft.spoken_after_word());
        draft.set_speech(1, ". Then");
        assert!(draft.spoken_after_word());
    }
}
