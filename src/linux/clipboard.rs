//! The clipboard through X11 (Xwayland), which GNOME keeps in step with Wayland.
//! Wayland itself gives the clipboard only to the focused window. Text to paste
//! goes to the clipboard and the primary selection, because Shift+Insert reads
//! the first in most apps and the second in terminals.
//! GNOME and clipboard histories read every new selection at once. While Dictate borrows
//! the clipboard, they get an empty text, which no history records.
use anyhow::{Context, Result, anyhow, ensure};
use nix::{
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::eventfd::{EfdFlags, EventFd},
};
use std::{
    os::fd::AsFd,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, Property,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
            WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
        MULTIPLE,
        SAVE_TARGETS,
        DELETE,
        INCR,
        UTF8_STRING,
        TEXT_PLAIN: b"text/plain;charset=utf-8",
        IMAGE_PNG: b"image/png",
        DICTATE_DATA,
        DICTATE_TIME,
    }
}

/// Larger clipboards are left alone.
const MAX_BYTES: usize = 32 * 1024 * 1024;
const SAVE_TIME: Duration = Duration::from_secs(3);
/// How long an app may take to read the text after the paste keys.
const PASTE_TIME: Duration = Duration::from_secs(3);
/// Lets another program finish reading in several steps.
const SETTLE_TIME: Duration = Duration::from_millis(250);
/// How long a busy GNOME may take to look at a new selection, and the silence after
/// which everyone has.
const LOOK_TIME: Duration = Duration::from_secs(2);
const QUIET_TIME: Duration = Duration::from_millis(50);

type Contents = Arc<Vec<(Atom, Vec<u8>)>>;

enum Command {
    Copy(String),
    /// Whether the text stays on the clipboard afterwards, and who hears that it was read.
    Offer(String, bool, mpsc::Sender<()>),
    /// Before the app ends.
    Restore,
}

pub struct Clipboard {
    commands: mpsc::Sender<(Command, mpsc::Sender<Result<()>>)>,
    wake: Arc<EventFd>,
    thread: thread::JoinHandle<()>,
}

impl Clipboard {
    pub fn new() -> Result<Self> {
        let flags = EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC;
        let wake = Arc::new(EventFd::from_flags(flags)?);
        let mut owner = Owner::new()?;
        let (commands, receiver) = mpsc::channel();
        let signal = wake.clone();
        let thread = thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                if let Err(error) = owner.run(&receiver, &signal) {
                    eprintln!("Clipboard stopped: {error:#}");
                }
            })
            .context("Cannot start the clipboard")?;
        Ok(Self {
            commands,
            wake,
            thread,
        })
    }
    pub fn running(&self) -> bool {
        !self.thread.is_finished()
    }
    fn send(&self, command: Command) -> Result<()> {
        let (reply, answer) = mpsc::channel();
        let _ = self.commands.send((command, reply));
        self.wake.write(1)?;
        answer
            .recv()
            .map_err(|_| anyhow!("The clipboard is unavailable. Try again."))?
    }
    pub fn copy(&self, text: &str) -> Result<()> {
        self.send(Command::Copy(text.into()))
    }
    /// Saves what is there, then offers `text` for pasting: the paste keys come next.
    /// The receiver hears when an app reads it, and ends if none does in time.
    pub fn offer(&self, text: &str, keep: bool) -> Result<mpsc::Receiver<()>> {
        let (reader, taken) = mpsc::channel();
        self.send(Command::Offer(text.into(), keep, reader))?;
        Ok(taken)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = self.send(Command::Restore);
    }
}

struct Selection {
    atom: Atom,
    /// None: another app owns it.
    contents: Option<Contents>,
    previous: Option<Contents>,
    since: u32,
}

struct Owner {
    connection: RustConnection,
    window: Window,
    atoms: Atoms,
    selections: [Selection; 2],
    /// Since when the clipboard has contents that not everyone has looked at.
    new_since: Option<Instant>,
    last_look: Option<Instant>,
    /// Whether they see an empty text instead.
    hidden: bool,
    reader: Option<mpsc::Sender<()>>,
    restore_at: Option<Instant>,
}

impl Owner {
    fn new() -> Result<Self> {
        let (connection, screen) =
            x11rb::connect(None).context("Cannot reach Xwayland for the clipboard")?;
        let atoms = Atoms::new(&connection)?.reply()?;
        let window = connection.generate_id()?;
        let root = connection.setup().roots[screen].root;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                -1,
                -1,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()?;
        connection.prefetch_maximum_request_bytes();
        let selection = |atom| Selection {
            atom,
            contents: None,
            previous: None,
            since: 0,
        };
        Ok(Self {
            selections: [
                selection(atoms.CLIPBOARD),
                selection(AtomEnum::PRIMARY.into()),
            ],
            connection,
            window,
            atoms,
            new_since: None,
            last_look: None,
            hidden: false,
            reader: None,
            restore_at: None,
        })
    }

    fn run(
        &mut self,
        commands: &mpsc::Receiver<(Command, mpsc::Sender<Result<()>>)>,
        wake: &EventFd,
    ) -> Result<()> {
        loop {
            while let Some(event) = self.connection.poll_for_event()? {
                self.handle(event)?;
            }
            loop {
                match commands.try_recv() {
                    Ok((command, reply)) => {
                        let _ = reply.send(self.command(command));
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if self.looked() {
                self.reveal();
            }
            if self.restore_at.is_some_and(|time| Instant::now() >= time) {
                self.restore()?;
            }
            self.connection.flush()?;
            // Commands can queue events while waiting for their own.
            if let Some(event) = self.connection.poll_for_event()? {
                self.handle(event)?;
                continue;
            }
            let deadlines = [self.look_end(), self.restore_at];
            self.wait(Some(wake), deadlines.into_iter().flatten().min());
        }
    }

    /// Sleeps until the server, a command, or the deadline.
    fn wait(&self, wake: Option<&EventFd>, deadline: Option<Instant>) {
        let timeout = deadline.map_or(PollTimeout::NONE, |time| {
            let time = time.saturating_duration_since(Instant::now());
            // Rounded up, or the last millisecond would be spent polling.
            PollTimeout::try_from(time + Duration::from_millis(1)).unwrap_or(PollTimeout::MAX)
        });
        let inputs = [
            Some(self.connection.stream().as_fd()),
            wake.map(AsFd::as_fd),
        ];
        let mut inputs: Vec<_> = inputs
            .into_iter()
            .flatten()
            .map(|input| PollFd::new(input, PollFlags::POLLIN))
            .collect();
        // Every caller looks again after an early return.
        let _ = poll(&mut inputs, timeout);
        if let Some(wake) = wake {
            let _ = wake.read();
        }
    }

    fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Copy(text) => {
                self.restore()?;
                self.own(0, self.text(&text), false)
            }
            Command::Offer(text, keep, reader) => {
                self.restore()?;
                let clipboard = if keep { None } else { Some(self.save(0)?) };
                // The marked text of some other window: not worth failing for.
                let primary = self.save(1).unwrap_or_default();
                self.own(0, self.text(&text), !keep)?;
                self.own(1, self.text(&text), !keep)?;
                self.selections[0].previous = clipboard;
                self.selections[1].previous = Some(primary);
                self.show()?;
                self.restore_at = Some(Instant::now() + PASTE_TIME);
                ensure!(
                    self.selections[0].contents.is_some(),
                    "Clipboard changed; transcript retained (Copy last)"
                );
                self.reader = Some(reader);
                Ok(())
            }
            Command::Restore => {
                self.restore()?;
                // GNOME keeps what it sees now, because its owner is about to end.
                if let Some(contents) = self.selections[0].contents.clone() {
                    self.own(0, contents, false)?;
                    self.show()?;
                }
                Ok(())
            }
        }
    }

    /// When everyone has looked at the new contents of the clipboard.
    fn look_end(&self) -> Option<Instant> {
        let latest = self.new_since? + LOOK_TIME;
        let quiet = self.last_look.map(|time| time + QUIET_TIME);
        Some(quiet.map_or(latest, |time| time.min(latest)))
    }

    fn looked(&self) -> bool {
        self.look_end().is_some_and(|time| Instant::now() >= time)
    }

    /// From now on, readers get the contents.
    fn reveal(&mut self) {
        self.new_since = None;
        self.hidden = false;
    }

    /// Lets everyone look at the new contents first, then reveals them.
    fn show(&mut self) -> Result<()> {
        self.connection.flush()?;
        loop {
            while let Some(event) = self.connection.poll_for_event()? {
                self.handle(event)?;
            }
            if self.new_since.is_none() || self.looked() {
                self.reveal();
                return Ok(());
            }
            self.wait(None, self.look_end());
        }
    }

    fn text(&self, text: &str) -> Contents {
        let bytes = text.as_bytes().to_vec();
        Arc::new(vec![
            (self.atoms.UTF8_STRING, bytes.clone()),
            (self.atoms.TEXT_PLAIN, bytes),
        ])
    }

    /// Gives borrowed selections back unless another app took them meanwhile. Histories
    /// know the previous contents, or should not.
    fn restore(&mut self) -> Result<()> {
        self.restore_at = None;
        self.reader = None;
        for index in 0..self.selections.len() {
            if let Some(previous) = self.selections[index].previous.take()
                && self.selections[index].contents.is_some()
            {
                self.own(index, previous, true)?;
            }
        }
        Ok(())
    }

    /// Even an empty selection is owned: GNOME would bring back the last text.
    fn own(&mut self, index: usize, contents: Contents, hidden: bool) -> Result<()> {
        let time = self.server_time()?;
        if index == 0 {
            self.new_since = Some(Instant::now());
            self.last_look = None;
            self.hidden = hidden;
        }
        let atom = self.selections[index].atom;
        self.connection
            .set_selection_owner(self.window, atom, time)?;
        let owner = self.connection.get_selection_owner(atom)?.reply()?.owner;
        ensure!(owner == self.window, "Cannot use the clipboard");
        self.selections[index].contents = Some(contents);
        self.selections[index].since = time;
        Ok(())
    }

    fn server_time(&mut self) -> Result<u32> {
        let property = self.atoms.DICTATE_TIME;
        self.connection.change_property8(
            PropMode::REPLACE,
            self.window,
            property,
            AtomEnum::STRING,
            b"",
        )?;
        let deadline = Instant::now() + SAVE_TIME;
        self.until(deadline, |event| match event {
            Event::PropertyNotify(change) if change.atom == property => Some(change.time),
            _ => None,
        })
    }

    /// Waits for one event while still answering other apps.
    fn until<T>(
        &mut self,
        deadline: Instant,
        mut wanted: impl FnMut(&Event) -> Option<T>,
    ) -> Result<T> {
        self.connection.flush()?;
        loop {
            while let Some(event) = self.connection.poll_for_event()? {
                if let Some(found) = wanted(&event) {
                    return Ok(found);
                }
                self.handle(event)?;
            }
            ensure!(Instant::now() < deadline, "The clipboard does not answer");
            self.wait(None, Some(deadline));
        }
    }

    /// Every format another app offers, so nothing is lost by pasting.
    fn save(&mut self, index: usize) -> Result<Contents> {
        if let Some(contents) = &self.selections[index].contents {
            return Ok(contents.clone());
        }
        let selection = self.selections[index].atom;
        let owner = self.connection.get_selection_owner(selection)?;
        if owner.reply()?.owner == x11rb::NONE {
            return Ok(Contents::default());
        }
        let deadline = Instant::now() + SAVE_TIME;
        let Some(targets) = self.fetch(selection, self.atoms.TARGETS, MAX_BYTES, deadline)? else {
            return Ok(Contents::default());
        };
        let targets: Vec<Atom> = targets
            .as_chunks()
            .0
            .iter()
            .map(|bytes| Atom::from_ne_bytes(*bytes))
            .collect();
        ensure!(targets.len() <= 64, "Too many clipboard formats to keep");
        let png = targets.contains(&self.atoms.IMAGE_PNG);
        let mut contents = Vec::new();
        let mut remaining = MAX_BYTES;
        for target in targets {
            let skipped = [
                self.atoms.TARGETS,
                self.atoms.TIMESTAMP,
                self.atoms.MULTIPLE,
                self.atoms.SAVE_TARGETS,
                self.atoms.DELETE,
            ];
            if skipped.contains(&target) {
                continue;
            }
            // Apps convert one picture into many formats on demand.
            if png && target != self.atoms.IMAGE_PNG {
                let name = self.connection.get_atom_name(target)?.reply()?.name;
                if name.starts_with(b"image/") {
                    continue;
                }
            }
            if let Some(bytes) = self.fetch(selection, target, remaining, deadline)? {
                remaining -= bytes.len();
                contents.push((target, bytes));
            }
        }
        Ok(Arc::new(contents))
    }

    /// None when the owner cannot provide this format.
    fn fetch(
        &mut self,
        selection: Atom,
        target: Atom,
        limit: usize,
        deadline: Instant,
    ) -> Result<Option<Vec<u8>>> {
        let property = self.atoms.DICTATE_DATA;
        self.connection.delete_property(self.window, property)?;
        self.connection.convert_selection(
            self.window,
            selection,
            target,
            property,
            x11rb::CURRENT_TIME,
        )?;
        let answer = self.until(deadline, |event| match event {
            Event::SelectionNotify(notify)
                if notify.selection == selection && notify.target == target =>
            {
                Some(notify.property)
            }
            _ => None,
        })?;
        if answer == x11rb::NONE {
            return Ok(None);
        }
        let (kind, mut bytes) = self.take_property(limit)?;
        if kind != self.atoms.INCR {
            return Ok(Some(bytes));
        }
        bytes.clear();
        loop {
            self.until(deadline, |event| match event {
                Event::PropertyNotify(change)
                    if change.atom == property && change.state == Property::NEW_VALUE =>
                {
                    Some(())
                }
                _ => None,
            })?;
            let (_, part) = self.take_property(limit - bytes.len())?;
            if part.is_empty() {
                return Ok(Some(bytes));
            }
            bytes.extend(part);
        }
    }

    fn take_property(&self, limit: usize) -> Result<(Atom, Vec<u8>)> {
        let words = limit.div_ceil(4) as u32 + 1;
        let property = self.atoms.DICTATE_DATA;
        let reply = self
            .connection
            .get_property(true, self.window, property, AtomEnum::ANY, 0, words)?
            .reply()?;
        ensure!(
            reply.bytes_after == 0 && reply.value.len() <= limit,
            "The clipboard is too large to keep"
        );
        Ok((reply.type_, reply.value))
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::SelectionRequest(request) => {
                // The other app may be gone by now.
                let property = self.answer(&request).unwrap_or(x11rb::NONE);
                let notify = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property,
                };
                self.connection
                    .send_event(false, request.requestor, EventMask::NO_EVENT, notify)?
                    .ignore_error();
                self.connection.flush()?;
            }
            Event::SelectionClear(clear) => {
                let clipboard = self.atoms.CLIPBOARD;
                for selection in &mut self.selections {
                    if selection.atom == clear.selection
                        && clear.time.wrapping_sub(selection.since) < u32::MAX / 2
                    {
                        selection.contents = None;
                        selection.previous = None;
                        if selection.atom == clipboard {
                            self.new_since = None;
                            self.hidden = false;
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Writes the wanted format to the other app's window and returns the property that
    /// holds it. Fails if there is no such format.
    fn answer(&mut self, request: &SelectionRequestEvent) -> Result<Atom> {
        let window = request.requestor;
        let property = match request.property {
            x11rb::NONE => request.target,
            property => property,
        };
        let mut selections = self.selections.iter();
        let selection = selections
            .find(|selection| selection.atom == request.selection)
            .context("Another selection")?;
        let contents = selection.contents.clone().context("Another owner")?;
        let connection = &self.connection;
        let write = |mode, kind: Atom, bytes: &[u8]| -> Result<()> {
            connection
                .change_property8(mode, window, property, kind, bytes)?
                .check()?;
            Ok(())
        };
        let write32 = |kind: AtomEnum, values: &[u32]| -> Result<()> {
            connection
                .change_property32(PropMode::REPLACE, window, property, kind, values)?
                .check()?;
            Ok(())
        };
        if request.target == self.atoms.TARGETS {
            let mut targets = vec![self.atoms.TARGETS, self.atoms.TIMESTAMP];
            targets.extend(contents.iter().map(|(target, _)| *target));
            write32(AtomEnum::ATOM, &targets)?;
        } else if request.target == self.atoms.TIMESTAMP {
            write32(AtomEnum::INTEGER, &[selection.since])?;
        } else {
            let mut formats = contents.iter();
            let (_, bytes) = formats
                .find(|(target, _)| *target == request.target)
                .context("Another format")?;
            let bytes: &[u8] = if self.hidden { b"" } else { bytes };
            write(PropMode::REPLACE, request.target, b"")?;
            // One request holds at least 256 KiB.
            let part = connection.maximum_request_bytes().max(1 << 18) - 1024;
            for part in bytes.chunks(part) {
                write(PropMode::APPEND, request.target, part)?;
            }
            if request.selection == self.atoms.CLIPBOARD {
                self.last_look = Some(Instant::now());
            }
            if let Some(restore_at) = &mut self.restore_at {
                *restore_at = Instant::now() + SETTLE_TIME;
                if let Some(reader) = self.reader.take() {
                    let _ = reader.send(());
                }
            }
        }
        Ok(property)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, process::Stdio};

    fn read(selection: &[&str]) -> String {
        let output = std::process::Command::new("wl-paste")
            .arg("--no-newline")
            .args(selection)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    /// Run it in a throwaway session: it changes the clipboard.
    #[test]
    #[ignore = "needs a desktop session with Xwayland and wl-clipboard"]
    fn pasting_borrows_the_clipboard_and_gives_it_back() {
        let previous = "previous Grüße ".repeat(50_000);
        let mut copy = std::process::Command::new("wl-copy")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        copy.stdin
            .take()
            .unwrap()
            .write_all(previous.as_bytes())
            .unwrap();
        copy.wait().unwrap();
        let settle = || thread::sleep(Duration::from_millis(600));
        settle();
        let clipboard = Clipboard::new().unwrap();
        for _ in 0..2 {
            let taken = clipboard.offer("dictated 🦜", false).unwrap();
            assert_eq!(read(&[]), "dictated 🦜");
            taken.recv().unwrap();
            assert_eq!(read(&["--primary"]), "dictated 🦜");
            settle();
            assert!(read(&[]) == previous, "the clipboard was not restored");
        }
        // Without a reader, it is given back as well.
        let taken = clipboard.offer("ignored", false).unwrap();
        assert!(taken.recv().is_err());
        settle();
        assert!(read(&[]) == previous, "the clipboard was not restored");
        clipboard.offer("kept", true).unwrap();
        assert_eq!(read(&[]), "kept");
        settle();
        assert_eq!(read(&[]), "kept");
        clipboard.copy("copied").unwrap();
        assert_eq!(read(&[]), "copied");
        // A newer copy by the user is never replaced.
        clipboard.offer("again", false).unwrap();
        std::process::Command::new("wl-copy")
            .arg("newer")
            .status()
            .unwrap();
        thread::sleep(PASTE_TIME + Duration::from_millis(300));
        assert_eq!(read(&[]), "newer");
    }
}
