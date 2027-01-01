//! Microphones and mute switches through WASAPI.
use crate::{
    app::Event,
    audio::{CaptureBuffer, Microphone, Mute},
};
use anyhow::{Context, Result};
use cpal::{
    DeviceId, ErrorKind, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    ptr::null,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{
            DEVICE_STATE, EDataFlow, ERole, Endpoints::IAudioEndpointVolume, IMMDevice,
            IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
            MMDeviceEnumerator, eCapture, eConsole, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
    },
    core::{HSTRING, PCWSTR, implement},
};

pub fn microphones() -> Result<Vec<Microphone>> {
    let devices = cpal::default_host().input_devices()?;
    // One can vanish meanwhile.
    let microphone = |device: cpal::Device| {
        Some(Microphone {
            id: Some(device.id().ok()?.to_string()),
            name: device.description().ok()?.name().into(),
        })
    };
    Ok(devices.filter_map(microphone).collect())
}

/// Reports whenever an audio device appears, vanishes, or becomes the default. Mute
/// switches are read when they matter.
pub fn watch_microphones(events: mpsc::Sender<Event>) -> Result<()> {
    thread::Builder::new()
        .name("microphone-watch".into())
        .spawn(move || {
            if let Err(error) = follow_changes(&events) {
                eprintln!("Cannot watch microphones: {error:#}");
            }
        })
        .context("Cannot watch microphones")?;
    Ok(())
}

fn follow_changes(events: &mpsc::Sender<Event>) -> Result<()> {
    let (sender, changes) = mpsc::channel();
    let watcher: IMMNotificationClient = Watcher(sender).into();
    let devices = devices()?;
    unsafe { devices.RegisterEndpointNotificationCallback(&watcher)? };
    while changes.recv().is_ok() {
        // One device causes several notifications.
        while changes.recv_timeout(Duration::from_millis(300)).is_ok() {}
        let _ = events.send(Event::RefreshMicrophones);
    }
    Ok(())
}

#[implement(IMMNotificationClient)]
struct Watcher(mpsc::Sender<()>);

impl Watcher {
    fn report(&self) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

impl IMMNotificationClient_Impl for Watcher_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        self.report()
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.report()
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.report()
    }
    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.report()
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

/// An open microphone stream; dropping it closes the microphone.
pub struct Input {
    _stream: cpal::Stream,
    /// The microphone, if it was opened because it was the default one.
    default: Option<DeviceId>,
}

impl Input {
    /// Opens the stream and returns it with its sample rate.
    pub fn open(selected: Option<&str>, buffer: &Arc<Mutex<CaptureBuffer>>) -> Result<(Self, u32)> {
        let id = match selected {
            Some(id) => id.parse().context("Invalid saved microphone identifier")?,
            None => default_microphone()
                .context("No default microphone. Check Windows sound settings.")?,
        };
        let device = cpal::default_host().device_by_id(&id).context(
            "Selected microphone is unavailable. Refresh the microphone list and select an input.",
        )?;
        let config = device
            .default_input_config()
            .context("Cannot open microphone")?;
        let config = StreamConfig::from(config);
        let channels = usize::from(config.channels);
        let (samples, state) = (buffer.clone(), buffer.clone());
        // Windows mixes the audio of all apps as 32-bit float.
        let stream = device.build_input_stream(
            config,
            move |data: &[f32], _: &_| {
                let frames = data.chunks_exact(channels);
                let mono = frames.map(|frame| frame.iter().sum::<f32>() / channels as f32);
                samples.lock().unwrap().extend(mono);
            },
            move |error| {
                // Lost samples are a glitch; the stream goes on.
                if error.kind() != ErrorKind::Xrun {
                    eprintln!("Microphone: {error}");
                    state.lock().unwrap().ended = true;
                }
            },
            None,
        );
        let stream = stream.context(
            "Cannot open microphone. Allow desktop microphone access in Windows settings",
        )?;
        stream.play().context("Cannot start microphone")?;
        let input = Self {
            _stream: stream,
            default: selected.is_none().then_some(id),
        };
        Ok((input, config.sample_rate))
    }

    /// Whether a new recording would use the same microphone.
    pub fn is_current(&self) -> bool {
        self.default.is_none() || self.default == default_microphone()
    }
}

/// cpal's default device is only good for its identifier. If a microphone vanishes while a
/// stream follows the default, cpal cannot open the default until Dictate restarts.
fn default_microphone() -> Option<DeviceId> {
    let device = cpal::default_host().default_input_device()?;
    device.id().ok()
}

/// The mute switch of a playback device or a microphone.
pub struct Endpoint(IAudioEndpointVolume);

pub fn playback() -> Result<Endpoint> {
    let device = unsafe { devices()?.GetDefaultAudioEndpoint(eRender, eMultimedia) };
    endpoint(&device.context("No default playback device to mute")?)
}

/// The chosen microphone, or the current default input.
pub fn microphone(selected: Option<&str>) -> Result<Endpoint> {
    let devices = devices()?;
    let device = match selected {
        Some(id) => {
            // cpal puts the name of the audio system in front.
            let id = id.split_once(':').map_or(id, |(_, id)| id);
            unsafe { devices.GetDevice(&HSTRING::from(id)) }
                .context("Selected microphone is unavailable")?
        }
        None => unsafe { devices.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .context("No default microphone")?,
    };
    endpoint(&device)
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe {
        // This thread may use COM already, perhaps in the other mode; both work.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        Ok(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?)
    }
}

fn endpoint(device: &IMMDevice) -> Result<Endpoint> {
    Ok(Endpoint(unsafe { device.Activate(CLSCTX_ALL, None)? }))
}

impl Mute for Endpoint {
    fn muted(&mut self) -> Result<bool> {
        Ok(unsafe { self.0.GetMute()? }.as_bool())
    }
    fn set_muted(&mut self, muted: bool) -> Result<()> {
        unsafe { self.0.SetMute(muted, null())? };
        Ok(())
    }
}
