//! What Dictate does. Everything that happens arrives here as an event.
use crate::{
    audio::{self, Capture, MuteGuard, Recording},
    config::{Config, OutputMode, Paths},
    draft::Draft,
    engine::{Engine, Job, Outcome},
    hotkey::{Assign, Hotkey, Language},
    keyboard::{Keyboard, Signal},
    panel::Panel,
    platform::{
        self,
        desktop::{self, Desktop},
        hotkeys::Hotkeys,
        process, startup,
    },
    resources,
};
use anyhow::{Context, Result, anyhow, ensure};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
const HOTKEY_HINT: &str =
    "Hold Ctrl, Alt, Shift, or Super and press another key, or press a function key. Esc cancels.";
#[cfg(windows)]
const HOTKEY_HINT: &str =
    "Hold Ctrl, Alt, Shift, or Win and press another key, or press a function key. Esc cancels.";
const TICK: Duration = Duration::from_millis(100);
/// Speech ends a typed word only after a pause, so noise cannot split a word.
const WORD_PAUSE: Duration = Duration::from_secs(1);
/// How long the engine may take to load the model or to finish a transcript.
const ENGINE_TIME: Duration = Duration::from_secs(300);
/// How long held modifiers, which would alter keystrokes, may delay an insertion.
const RELEASE_TIME: Duration = Duration::from_millis(900);

/// How long to wait for a new hotkey. Until then, no key reaches the apps.
const HOTKEY_TIME: Duration = Duration::from_secs(10);

pub enum Event {
    /// A key does something to the recording with this number.
    Key(u64, Signal),
    /// The shortcuts stopped working.
    HotkeyError(String),
    /// The microphone delivers the first audio of this recording.
    Listening(u64),
    /// From the engine with this process id.
    Engine(u32, Outcome),
    ResourceProgress(String),
    ResourcesInstalled(Result<(), String>),
    /// The next hotkey that is pressed is for this.
    AssignHotkey(Assign),
    /// None if it cannot be one.
    HotkeyPressed(Option<Hotkey>),
    HotkeyCancelled,
    /// A change of the settings.
    Configure(Box<dyn FnOnce(&mut Config) + Send>),
    /// Open or close the panel for the look of the overlay.
    #[cfg(target_os = "linux")]
    Appearance(bool),
    /// Microphones appeared or vanished.
    RefreshMicrophones,
    /// The microphone in use may have been muted, unmuted, or replaced.
    MicrophoneState,
    UnmuteMicrophone,
    CopyLast,
    #[cfg(target_os = "linux")]
    GrantKeyboardAccess,
    #[cfg(target_os = "linux")]
    KeyboardAccessGranted(Result<(), String>),
    Exit,
}

/// Waiting for a new hotkey.
struct Assignment {
    assign: Assign,
    since: Instant,
    /// Why the last one was refused.
    problem: Option<String>,
    /// What was shown before.
    status: (String, String),
}

/// One recording, from its hotkey to its text.
struct Session {
    id: u64,
    language: Language,
    /// None while the engine finishes the transcript.
    recording: Option<Recording>,
    /// Keeps playback muted.
    mute: Option<MuteGuard>,
    /// When the recording began, or later the wait for its transcript.
    started: Instant,
    draft: Draft,
    typed_at: Instant,
    /// Why the recording ended by itself. Then its text is not inserted.
    stopped: Option<String>,
}

pub struct App {
    events: mpsc::Sender<Event>,
    paths: Paths,
    config: Config,
    panel: Panel,
    keyboard: Arc<Mutex<Keyboard>>,
    /// Or why the shortcuts do not work.
    hotkeys: Result<Hotkeys>,
    resources_ready: bool,
    engine: Option<Engine>,
    /// Since when the engine has been loading the model.
    loading: Option<Instant>,
    session: Option<Session>,
    assignment: Option<Assignment>,
    /// The last completed one.
    transcript: String,
    /// The microphone between recordings, if it stays open.
    idle_capture: Option<Capture>,
}

impl App {
    pub fn new(events: mpsc::Sender<Event>, paths: Paths, config: Config) -> Result<Self> {
        let panel = Panel::new(events.clone(), &config)?;
        // The engine gets it, too.
        if let Err(error) = process::raise_priority() {
            eprintln!("{error:#}");
        }
        #[cfg(target_os = "linux")]
        platform::legacy::remove_extension();
        let keyboard = Arc::new(Mutex::new(Keyboard::new(events.clone())));
        platform::refresh_layout(&keyboard);
        let mut app = Self {
            hotkeys: Hotkeys::start(&keyboard, events.clone()),
            keyboard,
            resources_ready: resources::ready(&paths.data),
            engine: None,
            loading: None,
            session: None,
            assignment: None,
            transcript: String::new(),
            idle_capture: None,
            events,
            paths,
            config,
            panel,
        };
        app.refresh_hotkeys();
        app.refresh_microphones();
        if let Err(error) = audio::watch_microphones(app.events.clone()) {
            app.panel.state.notice = format!("{error:#}");
        }
        if let Err(error) = startup::configure(app.config.start_at_login) {
            app.panel.state.notice = format!("Login startup unavailable: {error:#}");
        }
        if app.resources_ready {
            app.refresh_status();
            app.keep_microphone_open();
            return Ok(app);
        }
        app.panel.set_status(
            "Preparing resources...",
            "First launch downloads and converts the speech model. This may take several minutes.",
        );
        #[cfg(windows)]
        app.panel.desktop.show();
        if let Err(error) = resources::install(&app.paths.data, app.events.clone()) {
            app.fail_setup(format!("{error:#}"));
        }
        Ok(app)
    }

    pub fn run(mut self, incoming: mpsc::Receiver<Event>) {
        let mut next_tick = Instant::now();
        loop {
            let idle = self.session.is_none();
            self.keyboard.lock().unwrap().enabled = idle && self.resources_ready;
            let state = &mut self.panel.state;
            state.settings_enabled = idle;
            state.recording = self.session.as_ref().is_some_and(Session::records);
            state.keyboard_access_needed = self.hotkeys.is_err();
            self.panel.flush();
            // Nothing is polled while idle.
            let wait = if idle && self.loading.is_none() && self.assignment.is_none() {
                Duration::MAX
            } else {
                next_tick.saturating_duration_since(Instant::now())
            };
            match incoming.recv_timeout(wait) {
                Ok(Event::Exit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.handle(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    next_tick = Instant::now() + TICK;
                    self.tick();
                }
            }
        }
        // Restores playback before anything else.
        self.end_recording();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Key(id, signal) => match (signal, self.recording(id)) {
                (Signal::Start(hotkey), _) => {
                    if let Err(error) = self.start(id, hotkey) {
                        self.keyboard.lock().unwrap().finish(id);
                        self.report("Cannot start recording", &format!("{error:#}"));
                    }
                }
                (Signal::Finish, Some(_)) => self.stop(None),
                (Signal::Discard, Some(_)) => self.discard(),
                (Signal::Word(text), Some(session)) => {
                    session.typed_at = Instant::now();
                    let splits = session.draft.type_word(&text);
                    self.show_edit(splits);
                }
                (Signal::Erase(word), Some(session)) => {
                    let splits = session.draft.erase(word);
                    self.show_edit(splits);
                }
                // The recording has just ended by itself.
                (_, None) => {}
            },
            Event::HotkeyError(error) => {
                self.hotkeys = Err(anyhow!(error.clone()));
                self.stop(Some(error));
                self.refresh_status();
            }
            Event::Listening(id) => {
                // Shown exactly when speech is heard, neither sooner nor later.
                if self.recording(id).is_some() {
                    self.panel.show_overlay(true);
                    self.show_draft();
                }
            }
            // An engine that failed can still have sent something.
            Event::Engine(id, _) if self.engine.as_ref().map(Engine::id) != Some(id) => {}
            Event::Engine(_, Outcome::Ready) => {
                self.loading = None;
                self.refresh_status();
            }
            Event::Engine(_, Outcome::Failed(error)) => self.fail_engine(&error),
            Event::Engine(_, Outcome::Speech(id, segment, text)) => {
                if let Some(session) = self.session.as_mut().filter(|session| session.id == id) {
                    session.draft.set_speech(segment, &text);
                    self.show_draft();
                }
            }
            Event::Engine(_, Outcome::Finished(id, milliseconds)) => {
                if let Some(session) = self.session.take_if(|session| session.id == id) {
                    self.complete(session, milliseconds);
                }
            }
            Event::ResourceProgress(message) => {
                self.panel.set_status("Preparing resources...", &message);
            }
            Event::ResourcesInstalled(Ok(())) => {
                self.resources_ready = true;
                self.refresh_status();
                self.keep_microphone_open();
            }
            Event::ResourcesInstalled(Err(error)) => self.fail_setup(error),
            Event::AssignHotkey(assign) => self.await_hotkey(assign),
            Event::HotkeyPressed(hotkey) => self.assign_hotkey(hotkey),
            Event::HotkeyCancelled => self.end_assignment("Hotkey not changed"),
            Event::Configure(change) => {
                self.end_assignment("Hotkey not changed");
                self.configure(change);
            }
            #[cfg(target_os = "linux")]
            Event::Appearance(open) => self.show_appearance(open),
            Event::RefreshMicrophones => {
                self.refresh_microphones();
                // The saved microphone can appear after Dictate starts.
                self.keep_microphone_open();
            }
            Event::MicrophoneState => self.check_microphone(),
            Event::UnmuteMicrophone => {
                match audio::unmute_microphone(self.config.microphone_id.as_deref()) {
                    Ok(()) => self.check_microphone(),
                    Err(error) => {
                        let error = format!("{error:#}");
                        self.panel.set_status("Cannot unmute microphone", &error);
                    }
                }
            }
            Event::CopyLast => {
                if !self.transcript.is_empty()
                    && let Err(error) = self.panel.desktop.copy(&self.transcript)
                {
                    show_error(format!("{error:#}"));
                }
            }
            #[cfg(target_os = "linux")]
            Event::GrantKeyboardAccess => platform::permissions::grant(self.events.clone()),
            #[cfg(target_os = "linux")]
            Event::KeyboardAccessGranted(Ok(())) => {
                if self.hotkeys.is_err() {
                    self.hotkeys = Hotkeys::start(&self.keyboard, self.events.clone());
                }
                self.refresh_status();
            }
            #[cfg(target_os = "linux")]
            Event::KeyboardAccessGranted(Err(error)) => {
                self.panel.set_status("Keyboard access needed", &error);
            }
            Event::Exit => {}
        }
    }

    /// The session with this number, while it records.
    fn recording(&mut self, id: u64) -> Option<&mut Session> {
        let session = self.session.as_mut();
        session.filter(|session| session.id == id && session.records())
    }

    fn start(&mut self, id: u64, hotkey: Hotkey) -> Result<()> {
        ensure!(
            self.session.is_none(),
            "The last recording is not finished."
        );
        let language = self.config.language(hotkey);
        let language = language.context("This hotkey has just been changed.")?;
        #[cfg(target_os = "linux")]
        self.show_appearance(false);
        platform::refresh_layout(&self.keyboard);
        self.panel.state.hotkeys = self.keyboard.lock().unwrap().labels.clone();
        self.panel.prepare_overlay();
        // It can have ended while it was idle, for example because memory ran out.
        self.engine.take_if(|engine| !engine.running());
        if self.engine.is_none() {
            let engine = Engine::start(&self.paths, &self.config, self.events.clone())?;
            self.engine = Some(engine);
            self.loading = Some(Instant::now());
        }
        let capture = match self.idle_capture.take().filter(Capture::usable) {
            Some(capture) => capture,
            None => Capture::open(self.config.microphone_id.as_deref())?,
        };
        let events = self.events.clone();
        let recording = capture.begin(self.config.max_record_seconds, move || {
            let _ = events.send(Event::Listening(id));
        });
        // Muting takes a moment, in which speech must not get lost. It fails without a
        // playback device, which is no reason not to record.
        let mutes = self.config.mute_while_recording;
        let mute = mutes
            .then(audio::mute_playback)
            .and_then(|mute| mute.inspect_err(|error| eprintln!("{error:#}")).ok());
        self.send(Job::Begin(id, language.code().into()));
        self.session = Some(Session {
            id,
            language,
            recording: Some(recording),
            mute,
            started: Instant::now(),
            draft: Draft::default(),
            typed_at: Instant::now(),
            stopped: None,
        });
        self.show_draft();
        // Linux reports mute changes.
        #[cfg(windows)]
        self.check_microphone();
        self.refresh_status();
        Ok(())
    }

    fn tick(&mut self) {
        if self
            .loading
            .is_some_and(|since| since.elapsed() > ENGINE_TIME)
        {
            self.fail_engine("Model load timed out");
        }
        if self
            .assignment
            .as_ref()
            .is_some_and(|assignment| assignment.since.elapsed() > HOTKEY_TIME)
        {
            self.end_assignment("No hotkey was pressed");
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let time = session.started.elapsed();
        let Some(recording) = &session.recording else {
            if time > ENGINE_TIME {
                self.fail_engine("Transcription timed out");
            }
            return;
        };
        let full = time.as_secs() >= self.config.max_record_seconds.into();
        let full = full.then_some("Time limit reached");
        if let Some(reason) = recording.error().or(full) {
            return self.stop(Some(reason.into()));
        }
        if let Some(word) = session.draft.word()
            && session.typed_at.elapsed() >= WORD_PAUSE
            && session.draft.spoken_after_word()
            && self.keyboard.lock().unwrap().end_word(session.id, word)
        {
            session.draft.end_word();
            self.show_draft();
        }
        self.stream();
        self.refresh_status();
    }

    fn show_draft(&mut self) {
        if let Some(session) = &self.session {
            self.panel.show_draft(&session.draft);
        }
    }

    /// If the edit splits the speech, all that was said until now belongs before it.
    fn show_edit(&mut self, splits: bool) {
        self.panel.hide_voice();
        if splits {
            self.stream();
            self.send(Job::Split);
        }
        self.show_draft();
    }

    /// Sends the new audio to the engine.
    fn stream(&mut self) {
        if let Some(session) = &mut self.session
            && let Some(recording) = &mut session.recording
        {
            let audio = recording.take();
            let seconds = session.started.elapsed().as_secs();
            let engine = self.engine.as_ref().map(Engine::id);
            self.panel.show_progress(&audio, seconds, engine);
            self.send(Job::Audio(audio));
        }
    }

    fn send(&self, job: Job) {
        if let Some(engine) = &self.engine {
            engine.send(job);
        }
    }

    /// Ends the recording and lets the engine finish the transcript. There is a reason if
    /// the user did not ask for it.
    fn stop(&mut self, reason: Option<String>) {
        match self.end_recording() {
            None => {}
            Some(Ok(audio)) => {
                self.send(Job::Audio(audio));
                self.send(Job::Finish);
                if let Some(session) = &mut self.session {
                    session.started = Instant::now();
                    session.stopped = reason;
                }
                self.refresh_status();
            }
            Some(Err(error)) => {
                self.send(Job::Cancel);
                self.end_session();
                self.report("Recording stopped", &format!("{error:#}"));
            }
        }
    }

    fn discard(&mut self) {
        self.send(Job::Cancel);
        self.end_session();
        self.panel.set_status(
            "Recording discarded",
            "Current recording deleted; nothing inserted or copied.",
        );
    }

    /// Ends the session without its text and shows the last transcript again.
    fn end_session(&mut self) {
        self.end_recording();
        self.session = None;
        self.keep_microphone_open();
        self.panel.set_transcript(&self.transcript);
    }

    /// Returns the rest of the audio, or None if nothing was being recorded.
    fn end_recording(&mut self) -> Option<Result<Vec<f32>>> {
        let session = self.session.as_mut()?;
        let (capture, audio) = session.recording.take()?.stop();
        self.keyboard.lock().unwrap().finish(session.id);
        self.panel.show_overlay(false);
        if let Some(mut mute) = session.mute.take()
            && let Err(error) = mute.restore()
        {
            show_error(format!(
                "Cannot restore playback mute state: {error:#}. Check the sound settings."
            ));
        }
        if self.config.keep_microphone_open && capture.usable() {
            self.idle_capture = Some(capture);
        }
        Some(audio)
    }

    fn complete(&mut self, session: Session, milliseconds: u64) {
        self.keep_microphone_open();
        let text = session.draft.text();
        if text.is_empty() {
            self.panel.set_transcript(&self.transcript);
            self.check_microphone();
            if self.panel.state.microphone_muted {
                return self.refresh_status();
            }
            return self.panel.set_status(
                "No speech recognized",
                "Try speaking closer to your microphone.",
            );
        }
        self.transcript = text;
        self.panel.set_transcript(&self.transcript);
        let detail = match self.deliver(session.stopped) {
            Ok(done) => format!("{done} - model time {:.2}s", milliseconds as f64 / 1000.0),
            Err(error) => format!("{error:#}"),
        };
        self.panel.set_status("Ready", &detail);
    }

    /// Inserts or copies the transcript, and returns what happened. It is not inserted if
    /// the recording stopped by itself.
    fn deliver(&mut self, stopped: Option<String>) -> Result<String> {
        let (text, desktop) = (&self.transcript, &mut self.panel.desktop);
        let Config {
            output, auto_copy, ..
        } = self.config;
        if output == OutputMode::Copy && stopped.is_none() {
            desktop.copy(text)?;
            return Ok("Copied to clipboard".into());
        }
        let hotkeys = match (stopped, &self.hotkeys) {
            (Some(reason), _) => Err(reason),
            (None, Err(error)) => Err(error.to_string()),
            (None, Ok(hotkeys)) => insertable(hotkeys, desktop).map_err(String::from),
        };
        let done = match hotkeys {
            Err(obstacle) if self.config.may_copy() => {
                desktop.copy(text)?;
                return Ok(format!("{obstacle}; copied to clipboard"));
            }
            Err(obstacle) => return Ok(format!("{obstacle}; transcript retained (Copy last)")),
            Ok(hotkeys) if output == OutputMode::Type && hotkeys.type_text(text)? => {
                if auto_copy {
                    desktop.copy(text)?;
                    "Typed · copied to clipboard"
                } else {
                    "Typed into the active app"
                }
            }
            Ok(hotkeys) => {
                desktop.paste(text, auto_copy, hotkeys)?;
                match (output, auto_copy) {
                    (OutputMode::Type, _) => {
                        "Pasted: this keyboard layout cannot type all characters"
                    }
                    (_, true) => "Pasted · copied to clipboard",
                    (_, false) => "Pasted into the active app",
                }
            }
        };
        Ok(done.into())
    }

    fn fail_engine(&mut self, error: &str) {
        self.engine = None;
        self.loading = None;
        self.end_session();
        let error = format!("{error}. The next recording starts the engine again.");
        self.report("Needs attention", &error);
    }

    fn fail_setup(&mut self, error: String) {
        self.panel.set_status(
            "Resource setup failed",
            "Restart Dictate to resume downloads.",
        );
        self.panel.state.notice = error;
    }

    /// Shows an error, also where there is more room if no transcript is there.
    fn report(&mut self, status: &str, error: &str) {
        self.panel.set_status(status, error);
        if self.transcript.is_empty() {
            self.panel.state.notice = error.into();
        }
    }

    fn refresh_status(&mut self) {
        if let Some(assignment) = &self.assignment {
            let problem = assignment
                .problem
                .iter()
                .map(|problem| format!("{problem}. "));
            let detail: String = problem.chain([HOTKEY_HINT.into()]).collect();
            let prompt = self.prompt(assignment.assign);
            return self.panel.set_status(&prompt, &detail);
        }
        let loading = self.loading.is_some();
        let muted = self.panel.state.microphone_muted;
        let (status, detail) = match &self.session {
            Some(session) if session.records() => {
                let seconds = session.started.elapsed().as_secs();
                let muted = if muted {
                    "Microphone is muted: recording silence\n"
                } else {
                    ""
                };
                let language = session.language.name();
                let loading = if loading { " (loading model)" } else { "" };
                let escape = match session.draft.word() {
                    Some(_) => "undo typing",
                    None => "discard",
                };
                let limit = self.config.max_record_seconds;
                (
                    format!("Recording (locked) - {seconds}s"),
                    format!(
                        "{muted}{language}{loading}\nEnter: finish; Esc: {escape} - {limit}s max"
                    ),
                )
            }
            Some(session) => {
                let detail = if session.stopped.is_some() {
                    "The completed transcript will be retained."
                } else {
                    "Keep your text field focused for insertion."
                };
                ("Finalizing...".into(), detail.into())
            }
            // The setup shows its progress.
            None if !self.resources_ready => return,
            None => {
                let shortcuts = self.panel.state.shortcuts();
                let (status, detail) = match &self.hotkeys {
                    Err(error) => ("Keyboard access needed", format!("{error:#}")),
                    Ok(_) if muted => (
                        "Microphone is muted",
                        "Choose Unmute microphone here, or unmute it in the sound settings.".into(),
                    ),
                    Ok(_) if loading => ("Loading model...", shortcuts),
                    Ok(_) => ("Ready", shortcuts),
                };
                (status.into(), detail)
            }
        };
        self.panel.set_status(&status, &detail);
    }

    fn refresh_microphones(&mut self) {
        match audio::microphones(&self.config.microphone_id) {
            Ok(microphones) => self.panel.state.microphones = microphones,
            Err(error) => {
                let error = format!("{error:#}");
                self.panel.set_status("Microphone list unavailable", &error);
            }
        }
        self.check_microphone();
    }

    /// Learns whether the microphone that a recording would use is muted. A missing one
    /// is reported elsewhere.
    fn check_microphone(&mut self) {
        let muted = audio::microphone_muted(self.config.microphone_id.as_deref());
        let muted = muted.unwrap_or(false);
        if std::mem::replace(&mut self.panel.state.microphone_muted, muted) != muted {
            self.refresh_status();
        }
    }

    /// Opens the microphone between recordings if the user wants that. After a recording it
    /// is still open, unless it failed or another one has become the default.
    fn keep_microphone_open(&mut self) {
        let wanted = self.config.keep_microphone_open && self.resources_ready;
        self.idle_capture
            .take_if(|capture| !(wanted && capture.usable()));
        if !wanted || self.session.is_some() || self.idle_capture.is_some() {
            return;
        }
        match Capture::open(self.config.microphone_id.as_deref()) {
            Ok(capture) => {
                self.idle_capture = Some(capture);
                self.refresh_status();
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.panel.set_status("Microphone unavailable", &error);
            }
        }
    }

    fn configure(&mut self, change: impl FnOnce(&mut Config)) {
        let mut next = self.config.clone();
        change(&mut next);
        if self.session.is_some() {
            // Only these may change during a recording.
            next = Config {
                output: next.output,
                auto_copy: next.auto_copy,
                start_at_login: next.start_at_login,
                ..self.config.clone()
            };
        }
        match self.save(&next) {
            Ok(()) => {
                let previous = std::mem::replace(&mut self.config, next);
                if self.config.microphone_id != previous.microphone_id {
                    self.idle_capture = None;
                    self.refresh_microphones();
                }
                if self.config.languages != previous.languages {
                    self.panel.configure(&self.config); // The status names them.
                    self.refresh_hotkeys();
                    self.refresh_status();
                }
                self.keep_microphone_open();
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.panel.set_status("Setting not saved", &error);
            }
        }
        self.panel.configure(&self.config);
    }

    #[cfg(target_os = "linux")]
    fn show_appearance(&mut self, open: bool) {
        let open = open && self.session.is_none();
        let events = open.then(|| self.events.clone());
        let open = self.panel.show_appearance(events);
        self.keyboard.lock().unwrap().appearance = open;
    }

    /// Passes the hotkeys on, and shows them as the active keyboard layout names them.
    fn refresh_hotkeys(&mut self) {
        let mut keyboard = self.keyboard.lock().unwrap();
        keyboard.set_hotkeys(self.config.hotkeys());
        self.panel.state.hotkeys = keyboard.labels.clone();
    }

    fn prompt(&self, assign: Assign) -> String {
        let language = match assign {
            Assign::Change(index) => self.config.languages.get(index).map(|entry| entry.language),
            Assign::Add(language) => Some(language),
        };
        let name = language.map_or("this language", Language::name);
        format!("Press the new hotkey for {name}")
    }

    /// Lets the next key press become a hotkey.
    fn await_hotkey(&mut self, assign: Assign) {
        if self.session.is_some() || self.assignment.is_some() {
            return;
        }
        if let Err(error) = &self.hotkeys {
            let error = format!("{error:#}");
            return self.panel.set_status("Keyboard access needed", &error);
        }
        platform::refresh_layout(&self.keyboard);
        self.keyboard.lock().unwrap().capturing = true;
        let state = &self.panel.state;
        self.assignment = Some(Assignment {
            assign,
            since: Instant::now(),
            problem: None,
            status: (state.status.clone(), state.detail.clone()),
        });
        self.refresh_status();
        announce(format!("{}. {HOTKEY_HINT}", self.prompt(assign)));
    }

    fn assign_hotkey(&mut self, hotkey: Option<Hotkey>) {
        let Some(assignment) = &mut self.assignment else {
            return;
        };
        let assign = assignment.assign;
        let mut next = self.config.clone();
        let result = match hotkey {
            None => Err("This key cannot be a hotkey".to_string()),
            Some(hotkey) => next
                .assign(assign, hotkey)
                .map(|()| hotkey)
                .map_err(|language| format!("{} has this hotkey already", language.name())),
        };
        match result {
            Err(problem) => {
                // The time goes on, so that typing something else soon works again.
                announce(format!("{problem}. {HOTKEY_HINT}"));
                assignment.problem = Some(problem);
                self.refresh_status();
            }
            Ok(hotkey) => {
                self.end_assignment("");
                self.configure(move |config| *config = next);
                let index = self
                    .config
                    .hotkeys()
                    .iter()
                    .position(|known| *known == hotkey);
                let changed = index.and_then(|index| self.panel.state.languages().nth(index));
                if let Some((name, label)) = changed {
                    announce(format!("{label} now starts {name}"));
                }
            }
        }
    }

    fn end_assignment(&mut self, result: &str) {
        if let Some(assignment) = self.assignment.take() {
            self.keyboard.lock().unwrap().capturing = false;
            let (status, detail) = assignment.status;
            self.panel.set_status(&status, &detail); // Stays during the setup.
            self.refresh_status();
            if !result.is_empty() {
                announce(result.into());
            }
        }
    }

    fn save(&self, next: &Config) -> Result<()> {
        let startup = next.start_at_login != self.config.start_at_login;
        if startup {
            startup::configure(next.start_at_login)?;
        }
        let saved = next.save(&self.paths.config);
        if startup && saved.is_err() {
            let _ = startup::configure(self.config.start_at_login);
        }
        saved
    }
}

impl Session {
    fn records(&self) -> bool {
        self.recording.is_some()
    }
}

/// Tells what happens with a new hotkey. On Linux the menu is closed by then, while the
/// window on Windows shows the status.
fn announce(message: String) {
    #[cfg(target_os = "linux")]
    desktop::notify(message);
    #[cfg(windows)]
    drop(message);
}

/// Shows an error outside of the window, which may be closed. The app goes on meanwhile.
fn show_error(error: String) {
    thread::spawn(move || desktop::show_error(&error));
}

/// Returns the keyboard to insert text with, or why that is impossible now.
fn insertable<'a>(hotkeys: &'a Hotkeys, desktop: &Desktop) -> Result<&'a Hotkeys, &'static str> {
    let deadline = Instant::now() + RELEASE_TIME;
    while hotkeys.modifiers_held() {
        if Instant::now() >= deadline {
            return Err("Keys held");
        }
        thread::sleep(Duration::from_millis(10));
    }
    if desktop.focused() {
        Ok(hotkeys)
    } else {
        Err("Focus changed")
    }
}
