//! Microphones and mute switches through the PulseAudio protocol.
use super::pulse::Connection;
use crate::{
    app::Event,
    audio::{CaptureBuffer, Microphone, Mute},
    protocol::SAMPLE_RATE,
};
use anyhow::{Context, Result, bail, ensure};
use pulseaudio::protocol::{self, Command};
use std::{
    ffi::{CStr, CString},
    io::Read,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

pub fn microphones() -> Result<Vec<Microphone>> {
    let sources: protocol::SourceInfoList =
        Connection::open()?.request(&Command::GetSourceInfoList)?;
    // Monitor sources record playback, not a microphone.
    let microphones = sources
        .into_iter()
        .filter(|source| source.monitor_of_sink_index.is_none());
    Ok(microphones
        .map(|source| Microphone {
            name: source
                .description
                .unwrap_or_else(|| source.name.clone())
                .to_string_lossy()
                .into(),
            id: Some(source.name.to_string_lossy().into()),
        })
        .collect())
}

/// Reports whenever an input appears, vanishes or changes, the default input moves,
/// and after each (re)connection to the sound server. At login, PipeWire and
/// USB/Bluetooth inputs often appear after Dictate starts.
pub fn watch_microphones(events: mpsc::Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("microphone-watch".into())
        .spawn(move || {
            let mut pause = 1;
            loop {
                // Nothing polls while the sound server runs.
                pause = match follow_changes(&events) {
                    Ok(()) => 1,
                    Err(_) => 30.min(pause * 2),
                };
                thread::sleep(Duration::from_secs(pause));
            }
        })
        .context("Cannot watch microphones")?;
    Ok(())
}

/// Fails if there is no sound server. Returns when it ends.
fn follow_changes(events: &mpsc::Sender<Event>) -> Result<()> {
    let mut connection = Connection::open()?;
    connection.acknowledge(&Command::Subscribe(
        protocol::SubscriptionMask::SOURCE | protocol::SubscriptionMask::SERVER,
    ))?;
    connection.socket.get_ref().set_read_timeout(None)?;
    let _ = events.send(Event::RefreshMicrophones);
    while let Ok((_, command)) =
        protocol::read_command_message(&mut connection.socket, connection.version)
    {
        if let Command::SubscribeEvent(event) = command
            && let Some(change) = input_change(event.event_facility, event.event_type)
        {
            let _ = events.send(change);
        }
    }
    Ok(())
}

fn input_change(
    facility: protocol::SubscriptionEventFacility,
    kind: protocol::SubscriptionEventType,
) -> Option<Event> {
    use protocol::{SubscriptionEventFacility as Facility, SubscriptionEventType as Kind};
    match (facility, kind) {
        (Facility::Source, Kind::Changed) | (Facility::Server, _) => Some(Event::MicrophoneState),
        (Facility::Source, _) => Some(Event::RefreshMicrophones),
        _ => None,
    }
}

/// An open microphone stream; dropping it closes the microphone.
pub struct Input(UnixStream);

impl Input {
    /// Opens the stream and returns it with its sample rate.
    pub fn open(selected: Option<&str>, buffer: &Arc<Mutex<CaptureBuffer>>) -> Result<(Self, u32)> {
        // For a missing source the server would silently use another one.
        let mut microphone = microphone(selected)?;
        microphone.muted().context(
            "Selected microphone is unavailable. Refresh the microphone list and select an input",
        )?;
        let mut connection = microphone.connection;
        let mut props = protocol::Props::new();
        props.set(protocol::Prop::MediaName, c"Dictation");
        props.set(protocol::Prop::MediaRole, c"production");
        // The server converts to 16 kHz mono with its anti-aliasing resampler.
        let sample_spec = protocol::SampleSpec {
            format: protocol::SampleFormat::Float32Le,
            channels: 1,
            sample_rate: SAMPLE_RATE,
        };
        let stream: protocol::CreateRecordStreamReply = connection
            .request(&Command::CreateRecordStream(protocol::RecordStreamParams {
                sample_spec,
                channel_map: protocol::ChannelMap::mono(),
                flags: protocol::stream::StreamFlags {
                    // A chosen microphone must never move to another source; the
                    // default follows the system default input.
                    no_move: selected.is_some(),
                    adjust_latency: true,
                    ..Default::default()
                },
                source_name: selected.map(CString::new).transpose()?,
                buffer_attr: protocol::stream::BufferAttr {
                    max_length: u32::MAX,
                    // Small, so audio starts early, but not below PipeWire's
                    // usual period of 21 ms, which would strain the audio graph.
                    fragment_size: SAMPLE_RATE / 50 * 4,
                    ..Default::default()
                },
                props,
                ..Default::default()
            }))
            .context(
                "Cannot open microphone. Check Settings › Privacy › Microphone and Sound input",
            )?;
        ensure!(
            stream.sample_spec == sample_spec,
            "Invalid microphone format"
        );
        let socket = connection.socket.get_ref().try_clone()?;
        let buffer = buffer.clone();
        thread::Builder::new()
            .name("microphone".into())
            .spawn(move || {
                let _ = read_stream(connection, stream.channel, &buffer);
                buffer.lock().unwrap().ended = true;
            })
            .context("Cannot start microphone")?;
        Ok((Self(socket), SAMPLE_RATE))
    }

    /// Whether a new recording would use the same microphone. The server moves the stream
    /// when the default changes.
    pub fn is_current(&self) -> bool {
        true
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // This also ends the reader.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Goes on until the microphone or the sound server ends.
fn read_stream(
    mut connection: Connection,
    channel: u32,
    buffer: &Mutex<CaptureBuffer>,
) -> Result<()> {
    let mut bytes = Vec::new();
    loop {
        // Even silence arrives all the time, but nothing more from an unplugged microphone:
        // then the time limit of the connection ends this.
        let descriptor = protocol::read_descriptor(&mut connection.socket)?;
        bytes.resize(descriptor.length as usize, 0);
        connection.socket.read_exact(&mut bytes)?;
        if descriptor.channel == channel {
            let samples = bytes.as_chunks().0.iter();
            let mut buffer = buffer.lock().unwrap();
            buffer.extend(samples.map(|sample| f32::from_le_bytes(*sample)));
            continue;
        }
        match Command::read_tag_prefixed(&mut &bytes[..], connection.version) {
            Ok((_, Command::RecordStreamKilled(_))) => bail!("the stream ended"),
            Ok((_, Command::RecordStreamMoved(to))) if is_monitor(&to.device_name) => {
                bail!("the last microphone is gone")
            }
            _ => {}
        }
    }
}

/// Monitors record what is being played. Without a microphone, they are the default input.
fn is_monitor(source: &CStr) -> bool {
    source.to_bytes().ends_with(b".monitor")
}

/// The mute switch of a sink (playback) or a source (microphone).
pub struct Endpoint {
    connection: Connection,
    /// Pinned, so restoring cannot unmute a different device that became the default.
    name: CString,
    playback: bool,
}

pub fn playback() -> Result<Endpoint> {
    let mut connection = Connection::open()?;
    let server: protocol::ServerInfo = connection.request(&Command::GetServerInfo)?;
    Ok(Endpoint {
        connection,
        name: server
            .default_sink_name
            .context("No default playback device to mute")?,
        playback: true,
    })
}

/// The chosen microphone, or the current default input.
pub fn microphone(selected: Option<&str>) -> Result<Endpoint> {
    let mut connection = Connection::open()?;
    let name = match selected {
        Some(name) => CString::new(name).context("Invalid saved microphone identifier")?,
        None => {
            let server: protocol::ServerInfo = connection.request(&Command::GetServerInfo)?;
            let default = server.default_source_name;
            default
                .filter(|name| !is_monitor(name))
                .context("No microphone found")?
        }
    };
    Ok(Endpoint {
        connection,
        name,
        playback: false,
    })
}

impl Mute for Endpoint {
    fn muted(&mut self) -> Result<bool> {
        let name = Some(self.name.clone());
        if self.playback {
            let request = protocol::GetSinkInfo { index: None, name };
            let sink: protocol::SinkInfo =
                self.connection.request(&Command::GetSinkInfo(request))?;
            Ok(sink.muted)
        } else {
            let request = protocol::GetSourceInfo { index: None, name };
            let source: protocol::SourceInfo =
                self.connection.request(&Command::GetSourceInfo(request))?;
            Ok(source.muted)
        }
    }
    fn set_muted(&mut self, mute: bool) -> Result<()> {
        let change = protocol::SetDeviceMuteParams {
            device_index: None,
            device_name: Some(self.name.clone()),
            mute,
        };
        let command = if self.playback {
            Command::SetSinkMute(change)
        } else {
            Command::SetSourceMute(change)
        };
        if self.connection.acknowledge(&command).is_err() {
            // The sound server has restarted.
            self.connection = Connection::open()?;
            self.connection.acknowledge(&command)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Capture, microphone_muted, unmute_microphone};

    #[test]
    fn mute_and_default_input_changes_refresh_state_not_the_device_list() {
        use protocol::{SubscriptionEventFacility as Facility, SubscriptionEventType as Kind};
        for (facility, kind) in [
            (Facility::Source, Kind::Changed),
            (Facility::Server, Kind::New),
        ] {
            let change = input_change(facility, kind);
            assert!(matches!(change, Some(Event::MicrophoneState)));
        }
        for kind in [Kind::New, Kind::Removed] {
            let change = input_change(Facility::Source, kind);
            assert!(matches!(change, Some(Event::RefreshMicrophones)));
        }
        assert!(input_change(Facility::Sink, Kind::Changed).is_none());
    }

    /// Mutes a real input, then unmutes it as the menu does, restoring its state:
    /// `DICTATE_TEST_SOURCE=<source name> cargo test -- --ignored unmutes`.
    #[test]
    #[ignore = "needs a running PipeWire/PulseAudio session and an input name"]
    fn detects_and_unmutes_a_muted_microphone() {
        let source = std::env::var("DICTATE_TEST_SOURCE").unwrap();
        let set = |mute| microphone(Some(&source)).unwrap().set_muted(mute).unwrap();
        let original = microphone_muted(Some(&source)).unwrap();
        set(true);
        assert!(microphone_muted(Some(&source)).unwrap());
        unmute_microphone(Some(&source)).unwrap();
        assert!(!microphone_muted(Some(&source)).unwrap());
        set(original);
        assert!(microphone_muted(None).is_ok());
        assert!(microphone_muted(Some("dictate.missing.source")).is_err());
    }

    /// Records the default playback monitor (never a microphone) through the
    /// real sound server: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a running PipeWire/PulseAudio session"]
    fn records_16_khz_mono_from_a_live_source_and_detects_bad_names() {
        let monitor = format!("{}.monitor", playback().unwrap().name.to_str().unwrap());
        let mut recording = Capture::open(Some(&monitor)).unwrap().begin(2, || {});
        thread::sleep(Duration::from_millis(700));
        assert!(recording.take().len() > SAMPLE_RATE as usize / 4);
        assert!(recording.error().is_none());
        let (capture, audio) = recording.stop();
        assert!(audio.is_ok());
        drop(capture);
        assert!(Capture::open(Some("dictate.missing.source")).is_err());
    }
}
