//! Recording and playback muting, shared by all platforms. `platform::audio` talks to
//! the sound system.
pub use crate::platform::audio::watch_microphones;
use crate::{
    platform::audio::{self as sound, Endpoint, Input},
    resample::Resampler,
};
use anyhow::{Context, Result, anyhow};
use std::sync::{Arc, Mutex};

#[derive(Clone, PartialEq)]
pub struct Microphone {
    /// None follows the system default.
    pub id: Option<String>,
    pub name: String,
}

/// The microphones to choose from, with the selected one even while it is missing.
pub fn microphones(selected: &Option<String>) -> Result<Vec<Microphone>> {
    let mut microphones = vec![Microphone {
        id: None,
        name: "System default microphone".into(),
    }];
    microphones.extend(sound::microphones()?);
    if !microphones.iter().any(|choice| choice.id == *selected) {
        microphones.push(Microphone {
            id: selected.clone(),
            name: "Saved microphone (disconnected)".into(),
        });
    }
    Ok(microphones)
}

/// What the platform's audio thread fills. Audio between recordings is discarded.
#[derive(Default)]
pub struct CaptureBuffer {
    samples: Vec<f32>,
    /// How many more samples fit. None between recordings.
    room: Option<usize>,
    /// Called once, with the first audio of a recording.
    on_audio: Option<Box<dyn FnOnce() + Send>>,
    /// No more audio comes from this microphone.
    pub ended: bool,
}

impl CaptureBuffer {
    fn begin(&mut self, limit: usize, on_audio: impl FnOnce() + Send + 'static) {
        self.samples.clear();
        self.room = Some(limit);
        self.on_audio = Some(Box::new(on_audio));
    }
    /// Idle audio is not even read, which saves its conversion.
    pub fn extend(&mut self, audio: impl Iterator<Item = f32>) {
        let Some(room) = &mut self.room else {
            return;
        };
        for sample in audio.take(*room) {
            *room -= 1;
            let sample = if sample.is_finite() { sample } else { 0.0 };
            self.samples.push(sample.clamp(-1.0, 1.0));
        }
        if !self.samples.is_empty()
            && let Some(on_audio) = self.on_audio.take()
        {
            on_audio();
        }
    }
    fn end(&mut self) -> Vec<f32> {
        self.room = None;
        self.on_audio = None;
        std::mem::take(&mut self.samples)
    }
}

/// An open microphone. It closes when dropped.
pub struct Capture {
    buffer: Arc<Mutex<CaptureBuffer>>,
    rate: u32,
    input: Input,
}

impl Capture {
    pub fn open(selected: Option<&str>) -> Result<Self> {
        let buffer = Arc::default();
        let (input, rate) = Input::open(selected, &buffer)?;
        Ok(Self {
            buffer,
            rate,
            input,
        })
    }
    /// Whether the next recording can use it.
    pub fn usable(&self) -> bool {
        !self.buffer.lock().unwrap().ended && self.input.is_current()
    }
    /// Keeps audio from now on. `on_audio` is called when the first of it arrives.
    pub fn begin(self, seconds: u32, on_audio: impl FnOnce() + Send + 'static) -> Recording {
        let limit = self.rate as usize * seconds as usize;
        self.buffer.lock().unwrap().begin(limit, on_audio);
        Recording {
            resampler: Resampler::new(self.rate),
            capture: self,
            limit,
        }
    }
}

pub struct Recording {
    capture: Capture,
    resampler: Resampler,
    limit: usize,
}

impl Recording {
    /// Why it cannot go on.
    pub fn error(&self) -> Option<&'static str> {
        let ended = self.capture.buffer.lock().unwrap().ended;
        ended.then_some("Microphone disconnected or changed")
    }
    /// The audio since the last call, ready for the engine.
    pub fn take(&mut self) -> Vec<f32> {
        let samples = std::mem::take(&mut self.capture.buffer.lock().unwrap().samples);
        self.resampler.process(&samples, false)
    }
    /// Stops recording and returns the rest of the audio. The microphone stays open.
    pub fn stop(mut self) -> (Capture, Result<Vec<f32>>) {
        let mut buffer = self.capture.buffer.lock().unwrap();
        let length = self.limit - buffer.room.unwrap_or(0);
        let samples = buffer.end();
        drop(buffer);
        let audio = if length >= self.capture.rate as usize / 5 {
            // Also if the microphone ended after that.
            Ok(self.resampler.process(&samples, true))
        } else {
            let short = "Recording too short. Speak for at least 0.2 seconds.";
            Err(anyhow!(self.error().unwrap_or(short)))
        };
        (self.capture, audio)
    }
}

/// Whether the microphone that a recording would use is muted.
pub fn microphone_muted(selected: Option<&str>) -> Result<bool> {
    sound::microphone(selected)?.muted()
}

/// Only on the user's request: people mute on purpose.
pub fn unmute_microphone(selected: Option<&str>) -> Result<()> {
    sound::microphone(selected)?.set_muted(false)
}

pub fn playback_muted() -> Result<bool> {
    sound::playback()?.muted()
}

pub fn mute_playback() -> Result<MuteGuard> {
    MuteGuard::new(sound::playback()?).context("Cannot mute default playback audio")
}

/// An audio device's mute switch.
pub trait Mute {
    fn muted(&mut self) -> Result<bool>;
    fn set_muted(&mut self, muted: bool) -> Result<()>;
}

/// Mutes a device until it is dropped, unless the device was muted before.
pub struct MuteGuard<M: Mute = Endpoint> {
    device: M,
    restore: bool,
}

impl<M: Mute> MuteGuard<M> {
    fn new(mut device: M) -> Result<Self> {
        let restore = !device.muted()?;
        if restore {
            device.set_muted(true)?;
        }
        Ok(Self { device, restore })
    }
    pub fn restore(&mut self) -> Result<()> {
        if std::mem::take(&mut self.restore) {
            self.device.set_muted(false)?;
        }
        Ok(())
    }
}

impl<M: Mute> Drop for MuteGuard<M> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_audio_of_a_recording_is_kept_up_to_its_limit() {
        let mut buffer = CaptureBuffer::default();
        buffer.extend([0.1].into_iter());
        for _ in 0..2 {
            buffer.begin(3, || {});
            buffer.extend([0.2, f32::NAN].into_iter());
            buffer.extend([-7.0, 0.3].into_iter());
            assert_eq!(buffer.room, Some(0));
            assert_eq!(buffer.end(), [0.2, 0.0, -1.0]);
            buffer.extend([0.4].into_iter());
            assert!(buffer.end().is_empty());
        }
    }

    #[test]
    fn the_first_audio_of_each_recording_is_reported_once() {
        let (sender, reports) = std::sync::mpsc::channel();
        let mut buffer = CaptureBuffer::default();
        for recording in 0..2 {
            let sender = sender.clone();
            buffer.extend([0.1].into_iter());
            buffer.begin(4, move || sender.send(recording).unwrap());
            buffer.extend([].into_iter());
            assert!(reports.try_recv().is_err());
            buffer.extend([0.0].into_iter());
            buffer.extend([0.2].into_iter());
            assert_eq!(reports.try_iter().collect::<Vec<_>>(), [recording]);
            buffer.end();
        }
        // A recording that ends before any audio reports nothing.
        buffer.begin(4, move || sender.send(9).unwrap());
        buffer.end();
        buffer.extend([0.1].into_iter());
        assert!(reports.try_recv().is_err());
    }

    /// The mute state, and every change of it.
    struct Fake(bool, Vec<bool>);
    impl Mute for &mut Fake {
        fn muted(&mut self) -> Result<bool> {
            Ok(self.0)
        }
        fn set_muted(&mut self, muted: bool) -> Result<()> {
            self.0 = muted;
            self.1.push(muted);
            Ok(())
        }
    }

    #[test]
    fn playback_is_muted_only_during_a_recording_and_never_unmuted_otherwise() {
        for explicit in [true, false] {
            let mut playback = Fake(false, vec![]);
            let mut guard = MuteGuard::new(&mut playback).unwrap();
            assert!(guard.device.0);
            if explicit {
                guard.restore().unwrap();
            }
            drop(guard);
            assert_eq!(playback.1, [true, false]);
        }
        let mut muted = Fake(true, vec![]);
        drop(MuteGuard::new(&mut muted).unwrap());
        assert!(muted.0 && muted.1.is_empty());
    }
}
