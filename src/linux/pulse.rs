//! Minimal synchronous PulseAudio native-protocol client. PipeWire serves this
//! protocol through pipewire-pulse; no libpulse build dependency is needed.
use anyhow::{Context, Result};
use pulseaudio::protocol::{self, Command, CommandReply};
use std::{io::BufReader, os::unix::net::UnixStream, time::Duration};

pub struct Connection {
    pub socket: BufReader<UnixStream>,
    pub version: u16,
    sequence: u32,
}

impl Connection {
    pub fn open() -> Result<Self> {
        let path = pulseaudio::socket_path_from_env()
            .context("The sound server is not running. Check PipeWire (pipewire-pulse).")?;
        let stream = UnixStream::connect(&path).context("Cannot connect to the sound server")?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        // PipeWire accepts any cookie of the right length.
        let cookie = pulseaudio::cookie_path_from_env()
            .and_then(|path| std::fs::read(path).ok())
            .unwrap_or_else(|| vec![0; 256]);
        let mut connection = Self {
            socket: BufReader::new(stream),
            version: protocol::MAX_VERSION,
            sequence: 0,
        };
        let auth: protocol::AuthReply =
            connection.request(&Command::Auth(protocol::AuthParams {
                version: protocol::MAX_VERSION,
                supports_shm: false,
                supports_memfd: false,
                cookie,
            }))?;
        connection.version = protocol::MAX_VERSION.min(auth.version);
        let mut props = protocol::Props::new();
        props.set(protocol::Prop::ApplicationName, c"Dictate");
        props.set(protocol::Prop::ApplicationId, c"dictate");
        let _: protocol::SetClientNameReply = connection.request(&Command::SetClientName(props))?;
        Ok(connection)
    }

    fn send(&mut self, command: &Command) -> Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        protocol::write_command_message(self.socket.get_mut(), self.sequence, command, self.version)
            .context("Sound server connection failed")
    }

    pub fn request<T: CommandReply>(&mut self, command: &Command) -> Result<T> {
        self.send(command)?;
        let (_, reply) = protocol::read_reply_message::<T>(&mut self.socket, self.version)
            .context("Sound server request failed")?;
        Ok(reply)
    }

    pub fn acknowledge(&mut self, command: &Command) -> Result<()> {
        self.send(command)?;
        protocol::read_ack_message(&mut self.socket).context("Sound server request failed")?;
        Ok(())
    }
}
