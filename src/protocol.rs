//! What Dictate and its engine process tell each other through pipes. Requests consist of
//! little-endian numbers, and each one is answered by a line of JSON. The engine includes
//! this file too; each side uses about half of it.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, ErrorKind, Read, Write};

pub const SAMPLE_RATE: u32 = 16_000;
pub const MAX_RECORD_SECONDS: u32 = 180;
pub const MAX_SAMPLES: usize = SAMPLE_RATE as usize * MAX_RECORD_SECONDS as usize;

// Requests start with one of these, or with the number of samples that follow.
const BEGIN: u32 = 0;
const LANGUAGE: u32 = u32::MAX - 1;
const END: u32 = u32::MAX;
const MAX_LANGUAGE_BYTES: u32 = 32;
const MAX_REPLY_BYTES: u64 = 1024 * 1024;

pub enum Request {
    /// Applies to the following recordings.
    Language(String),
    Begin,
    Audio(Vec<f32>),
    End,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Reply {
    Ready,
    Partial { text: String },
    Transcript { text: String, milliseconds: u64 },
    Error { message: String },
}

impl Request {
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let mut number = |number: u32| out.write_all(&number.to_le_bytes());
        match self {
            Self::Begin => number(BEGIN)?,
            Self::End => number(END)?,
            Self::Language(code) => {
                number(LANGUAGE)?;
                number(code.len() as u32)?;
                out.write_all(code.as_bytes())?;
            }
            Self::Audio(samples) => {
                if samples.is_empty() || samples.len() > MAX_SAMPLES {
                    return Err(invalid("Invalid audio length"));
                }
                number(samples.len() as u32)?;
                for sample in samples {
                    out.write_all(&sample.to_le_bytes())?;
                }
            }
        }
        out.flush()
    }

    /// Returns None when the pipe was closed.
    pub fn read(input: &mut impl BufRead) -> io::Result<Option<Self>> {
        if input.fill_buf()?.is_empty() {
            return Ok(None);
        }
        Ok(Some(match read_number(input)? {
            BEGIN => Self::Begin,
            END => Self::End,
            LANGUAGE => {
                let length = read_number(input)?;
                if length > MAX_LANGUAGE_BYTES {
                    return Err(invalid("Language code exceeds limit"));
                }
                let mut code = vec![0; length as usize];
                input.read_exact(&mut code)?;
                Self::Language(String::from_utf8(code).map_err(invalid)?)
            }
            length => {
                if length as usize > MAX_SAMPLES {
                    return Err(invalid("Audio frame exceeds limit"));
                }
                let mut bytes = vec![0; length as usize * 4];
                input.read_exact(&mut bytes)?;
                let samples = bytes.as_chunks().0.iter();
                let samples: Vec<_> = samples.map(|bytes| f32::from_le_bytes(*bytes)).collect();
                if samples.iter().any(|sample| !sample.is_finite()) {
                    return Err(invalid("Non-finite audio"));
                }
                Self::Audio(samples)
            }
        }))
    }
}

impl Reply {
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        serde_json::to_writer(&mut out, self)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    pub fn read(input: &mut impl BufRead) -> io::Result<Self> {
        let mut line = String::new();
        input.take(MAX_REPLY_BYTES).read_line(&mut line)?;
        if !line.ends_with('\n') {
            let error = io::Error::new(ErrorKind::UnexpectedEof, "The engine stopped");
            return Err(error);
        }
        Ok(serde_json::from_str(&line)?)
    }
}

fn read_number(input: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(requests: &[Request]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for request in requests {
            request.write(&mut bytes).unwrap();
        }
        bytes
    }

    #[test]
    fn requests_stay_separate_and_in_order() {
        let bytes = written(&[
            Request::Language("de-DE".into()),
            Request::Begin,
            Request::Audio(vec![0.0, -0.8, 1.0]),
            Request::Audio(vec![0.25]),
            Request::End,
        ]);
        let mut input = &bytes[..];
        let mut next = || Request::read(&mut input).unwrap();
        assert!(matches!(next(), Some(Request::Language(code)) if code == "de-DE"));
        assert!(matches!(next(), Some(Request::Begin)));
        assert!(matches!(next(), Some(Request::Audio(audio)) if audio == [0.0, -0.8, 1.0]));
        assert!(matches!(next(), Some(Request::Audio(audio)) if audio == [0.25]));
        assert!(matches!(next(), Some(Request::End)));
        assert!(next().is_none());
    }

    /// The assistant app has its own implementation of this side.
    #[test]
    fn requests_keep_their_format() {
        let bytes = written(&[
            Request::Language("en".into()),
            Request::Begin,
            Request::Audio(vec![1.0]),
            Request::End,
        ]);
        let (language, begin) = ([0xfe, 0xff, 0xff, 0xff, 2, 0, 0, 0, b'e', b'n'], [0; 4]);
        let (audio, end) = ([1, 0, 0, 0, 0, 0, 0x80, 0x3f], [0xff; 4]);
        assert_eq!(bytes, [&language[..], &begin, &audio, &end].concat());
    }

    #[test]
    fn malformed_requests_are_rejected() {
        let number = |number: u32| number.to_le_bytes().to_vec();
        for bytes in [
            vec![1, 0],
            number(1),
            number(MAX_SAMPLES as u32 + 1),
            [number(1), f32::NAN.to_le_bytes().to_vec()].concat(),
            written(&[Request::Language("x".repeat(33))]),
        ] {
            assert!(Request::read(&mut &bytes[..]).is_err());
        }
        // Would be read as `Begin`.
        assert!(Request::Audio(vec![]).write(Vec::new()).is_err());
    }

    #[test]
    fn the_longest_recording_fits_into_one_request() {
        let mut audio = vec![0.25; 180 * 16_000];
        audio[180 * 16_000 - 1] = 0.75;
        let bytes = written(&[Request::Audio(audio.clone())]);
        let read = Request::read(&mut &bytes[..]).unwrap();
        assert!(matches!(read, Some(Request::Audio(samples)) if samples == audio));
        audio.push(0.0);
        assert!(Request::Audio(audio).write(Vec::new()).is_err());
    }

    #[test]
    fn replies_escape_newlines_and_unicode() {
        let text = "Hello\nGrüße 🦜";
        let milliseconds = 8;
        let mut bytes = Vec::new();
        let reply = Reply::Transcript {
            text: text.into(),
            milliseconds,
        };
        reply.write(&mut bytes).unwrap();
        let read = Reply::read(&mut &bytes[..]).unwrap();
        assert!(matches!(read, Reply::Transcript { text: read, milliseconds: 8 } if read == text));
        assert!(Reply::read(&mut &b"{\"event\":\"ready\"}"[..]).is_err());
    }
}
