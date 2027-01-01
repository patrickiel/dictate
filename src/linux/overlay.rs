//! The recording tint, and a box with the live text, a line that follows the voice, the
//! recording time, and the keys, drawn over everything as X11 windows. GNOME gives Wayland
//! apps no way to do that; Xwayland windows without window management are kept above the
//! panel and other windows. They take no input.
use super::{
    appearance::{self, Mouse, Panel},
    process::cpu_time,
};
use crate::{
    app::Event,
    config::{Config, Skin},
};
use anyhow::{Context, Result};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        Event as X11Event,
        randr::ConnectionExt as _,
        shape::{self, ConnectionExt as _},
        xproto::{
            ChangeWindowAttributesAux, ClipOrdering, ColormapAlloc, ConfigureWindowAux,
            ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, Rectangle,
            VisualClass, Visualid, Window, WindowClass,
        },
    },
    resource_manager,
    rust_connection::RustConnection,
};

/// Keys and what they do: while speaking, and while typing words.
const KEYS: [[(&str, &str); 2]; 2] = [
    [("Enter", "Finish"), ("Esc", "Discard")],
    [("Enter", "Finish"), ("Esc", "Undo typing")],
];
const CURSOR: char = '▏';
/// The time between two pictures while something moves.
const FRAME: Duration = Duration::from_millis(16);
const MAX_LINES: usize = 6;
/// Longer transcripts show only their end, which bounds the layout work.
const MAX_CHARACTERS: usize = 1200;
/// GNOME treats a window exactly as large as a monitor as a fullscreen app and
/// hides its panel, so the tint is a little larger.
const MARGIN: i16 = 8;

enum Command {
    Prepare,
    Configure(Config),
    Recording(bool),
    /// The transcript with a cursor, its typed parts, and whether a word is being typed.
    Text(String, Vec<Range<usize>>, bool),
    /// New audio (16 kHz), the recording time in seconds, and the engine's process.
    Progress(Vec<f32>, u64, Option<u32>),
    HideVoice,
    /// Opens the panel for the look, with a way to the app and back here, or closes it.
    Appearance(Option<(mpsc::Sender<Event>, mpsc::Sender<Command>)>),
    /// In that panel, in pixels.
    Mouse(Mouse),
}

/// Draws in a thread of its own, so recording never waits for it.
pub struct Overlay(mpsc::Sender<Command>);

impl Overlay {
    pub fn new(config: &Config) -> Result<Self> {
        let drawing = Drawing::new(config.clone())?;
        let (sender, commands) = mpsc::channel();
        thread::Builder::new()
            .name("overlay".into())
            .spawn(move || drawing.run(commands))
            .context("Cannot start the overlay")?;
        let overlay = Self(sender);
        overlay.prepare();
        Ok(overlay)
    }
    fn send(&self, command: Command) {
        let _ = self.0.send(command);
    }
    /// Follows changes of the monitors before a recording starts.
    pub fn prepare(&self) {
        self.send(Command::Prepare);
    }
    pub fn configure(&self, config: &Config) {
        self.send(Command::Configure(config.clone()));
    }
    /// While the panel for the look is open, a sample is shown.
    pub fn show_appearance(&self, events: Option<mpsc::Sender<Event>>) {
        let opening = events.map(|events| (events, self.0.clone()));
        self.send(Command::Appearance(opening));
    }
    pub fn set_recording(&self, recording: bool) {
        self.send(Command::Recording(recording));
    }
    /// Texts between recordings are ignored.
    pub fn set_text(&self, text: &str, typed: &[Range<usize>], typing: bool) {
        self.send(Command::Text(text.into(), typed.into(), typing));
    }
    /// Keeps the voice line straight until shortly after the last call.
    pub fn hide_voice(&self) {
        self.send(Command::HideVoice);
    }
    pub fn set_progress(&self, audio: &[f32], seconds: u64, engine: Option<u32>) {
        self.send(Command::Progress(audio.into(), seconds, engine));
    }
}

/// The tint as X11 wants it: ARGB with premultiplied alpha. 0 without one.
fn tint(config: &Config) -> u32 {
    if !config.visual_feedback {
        return 0;
    }
    let color = config.overlay_color.unwrap_or(0);
    let alpha = (u32::from(config.recording_opacity) * 255 + 50) / 100;
    let channel = |shift: u32| ((((color >> shift) & 255) * alpha + 127) / 255) << shift;
    (alpha << 24) | channel(16) | channel(8) | channel(0)
}

/// The colours and the shape of the box.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub background: Color,
    pub border: Color,
    /// Before scaling, like the radius of the corners.
    pub border_width: f32,
    pub radius: f32,
    pub text: Color,
    /// Less important text.
    dim: Color,
    typed: Color,
    /// The line, as soon as there is a voice.
    voice: Color,
    pub weight: Weight,
    mono: bool,
    /// Of the box, from 0 to 1. What is in it stays opaque.
    opacity: f32,
}

impl Look {
    /// All text has a contrast of at least 4.5 to 1 with the background.
    pub fn new(config: &Config) -> Self {
        let rgb = |color: u32| Color::rgb((color >> 16) as u8, (color >> 8) as u8, color as u8);
        let graphite = Self {
            background: rgb(0x1b1b1f),
            border: rgb(0x36363a),
            border_width: 1.0,
            radius: 14.0,
            text: rgb(0xffffff),
            dim: rgb(0xbebec2),
            typed: rgb(0x99c1f1),
            voice: rgb(0xff4b55),
            weight: Weight::MEDIUM,
            mono: false,
            opacity: f32::from(config.skin_opacity) / 100.0,
        };
        match config.skin {
            Skin::Graphite => graphite,
            Skin::Midnight => Self {
                background: rgb(0x101a3a),
                border: rgb(0x2b3a70),
                radius: 22.0,
                text: rgb(0xeef1ff),
                dim: rgb(0xa9b5dc),
                typed: rgb(0xffcf87),
                voice: rgb(0x8aa8ff),
                ..graphite
            },
            Skin::Aubergine => Self {
                background: rgb(0x2c0a22),
                border: rgb(0x4a1d3c),
                dim: rgb(0xcdaec3),
                typed: rgb(0xffb591),
                voice: rgb(0xf0652f),
                ..graphite
            },
            Skin::Terminal => Self {
                background: rgb(0x0e1210),
                border: rgb(0x3c4a41),
                radius: 0.0,
                text: rgb(0xdfe6e1),
                dim: rgb(0x93a399),
                typed: rgb(0x5fe38a),
                voice: rgb(0x5fe38a),
                mono: true,
                ..graphite
            },
            Skin::Contrast => Self {
                background: rgb(0x000000),
                border: rgb(0xffffff),
                border_width: 3.0,
                radius: 6.0,
                dim: rgb(0xffffff),
                typed: rgb(0xffe600),
                voice: rgb(0xffe600),
                weight: Weight::BOLD,
                ..graphite
            },
            Skin::Paper => Self {
                background: rgb(0xffffff),
                border: rgb(0xd2d2d8),
                text: rgb(0x1b1b1f),
                dim: rgb(0x63636b),
                typed: rgb(0x1a62c4),
                voice: rgb(0xe01b34),
                ..graphite
            },
            Skin::Mist => Self {
                background: rgb(0xe8eef5),
                border: rgb(0xccd7e3),
                radius: 30.0,
                text: rgb(0x17222e),
                dim: rgb(0x50606f),
                typed: rgb(0x0a5bd0),
                voice: rgb(0x0a5bd0),
                ..graphite
            },
            Skin::Sepia => Self {
                background: rgb(0xf2e7cf),
                border: rgb(0xdccdaa),
                radius: 8.0,
                text: rgb(0x3b2d1a),
                dim: rgb(0x6f5d41),
                typed: rgb(0x00695f),
                voice: rgb(0x00796d),
                ..graphite
            },
            Skin::Note => Self {
                background: rgb(0xffe680),
                border: rgb(0xf0d050),
                radius: 2.0,
                text: rgb(0x24200f),
                dim: rgb(0x665a22),
                typed: rgb(0x1846b8),
                voice: rgb(0xc8102e),
                ..graphite
            },
            Skin::Blossom => Self {
                background: rgb(0xfce8ee),
                border: rgb(0xf2cad6),
                radius: 30.0,
                text: rgb(0x3a1523),
                dim: rgb(0x7d5263),
                typed: rgb(0xb0105c),
                voice: rgb(0xe0356f),
                ..graphite
            },
        }
    }

    fn border(&self, scale: f32) -> u32 {
        (self.border_width * scale).round().max(1.0) as u32
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Screens {
    /// The size of all monitors together.
    width: u16,
    height: u16,
    /// Position and size of the primary one.
    monitor: (i16, i16, u16, u16),
    scale: f32,
}

/// What the box shows besides the voice line.
#[derive(Clone, PartialEq)]
struct Content {
    /// With a cursor at its end.
    text: String,
    /// The parts of the text that have another colour.
    typed: Vec<Range<usize>>,
    /// Whether a word is being typed.
    typing: bool,
    seconds: u64,
    /// In percent of one CPU core.
    load: Option<u32>,
}

/// How much CPU Dictate and its engine use.
#[derive(Default)]
struct Load {
    engine: Option<u32>,
    /// When it was measured, and the CPU time of both until then.
    measured: VecDeque<(Instant, Duration)>,
}

impl Load {
    /// The average of the last three seconds, if this is called once a second.
    fn measure(&mut self, engine: Option<u32>) -> Option<u32> {
        if self.engine != engine {
            self.measured.clear();
            self.engine = engine;
        }
        let own = cpu_time(std::process::id())?;
        let used = own + engine.and_then(cpu_time).unwrap_or_default();
        self.measured.push_back((Instant::now(), used));
        if self.measured.len() > 4 {
            self.measured.pop_front();
        }
        let (first, last) = (self.measured.front()?, self.measured.back()?);
        let time = (last.0 - first.0).as_secs_f32();
        let used = last.1.saturating_sub(first.1).as_secs_f32();
        (time > 0.5).then(|| (100.0 * used / time).round() as u32)
    }
}

impl Default for Content {
    fn default() -> Self {
        Self {
            text: CURSOR.into(),
            typed: Vec::new(),
            typing: false,
            seconds: 0,
            load: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Block {
    level: f32,
    /// How high the line should be for this loudness.
    target: f32,
    voice: bool,
}

/// The line between text and keys: the sound wave the microphone hears right now. Its
/// height and its shape follow a voice softly; the noise of the room and of typing leaves
/// it straight.
struct Voice {
    /// The newest audio in whole blocks, without a constant offset or slow rumble.
    audio: VecDeque<f32>,
    blocks: VecDeque<Block>,
    /// For how many blocks in a row there has been a tone like that of a voice.
    tone: usize,
    /// For how many blocks there has been none.
    quiet: usize,
    /// For how many blocks the line stays straight, because of a key press.
    hidden: usize,
    /// How much of it is still to come. Audio arrives in pieces of 0.1 seconds, so some
    /// must wait for an even movement.
    waiting: f32,
    /// Audio that does not fill a block yet.
    rest: Vec<f32>,
    /// The last sample before and after removing the rumble.
    last: (f32, f32),
    /// The loudness of the last seconds, to know the noise of the room.
    levels: VecDeque<f32>,
    height: f32,
    /// The wave at evenly spaced places, from -1 to 1.
    shape: [f32; Self::POINTS],
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            audio: VecDeque::new(),
            blocks: VecDeque::new(),
            tone: 0,
            quiet: usize::MAX / 2,
            // The keys that started the recording.
            hidden: Self::HIDDEN_BLOCKS,
            waiting: 0.0,
            rest: Vec::new(),
            last: (0.0, 0.0),
            levels: VecDeque::new(),
            height: 0.0,
            shape: [0.0; Self::POINTS],
        }
    }
}

impl Voice {
    /// The line shows 40 ms, a few waves of a voice.
    const POINTS: usize = 160;
    const SAMPLES_PER_POINT: usize = 4;
    /// Averaging leaves out the finest detail, for a smooth line. With more of it, all
    /// sounds would look the same.
    const AVERAGED: usize = 10;
    /// How many points it can look back for a similar wave: the longest wave of a voice.
    const SEARCHED: usize = 50;
    const RATE: f32 = 16_000.0;
    /// 20 ms.
    const BLOCK: usize = 320;
    const KEPT_BLOCKS: usize = 16;
    /// A tone this long is a voice; a key press is shorter.
    const TONE_BLOCKS: usize = 4;
    /// Consonants have no tone, so a voice goes on for this long without one.
    const VOICE_BLOCKS: usize = 12;
    /// 0.5 seconds.
    const HIDDEN_BLOCKS: usize = 25;
    /// Three seconds.
    const KEPT_LEVELS: usize = 150;
    /// Samples that wait on average, and right after new audio.
    const WAITING: f32 = 1120.0;
    const MOST_WAITING: f32 = 1920.0;

    /// For a new recording. The noise of the room stays known.
    fn restart(&mut self) {
        *self = Self {
            levels: std::mem::take(&mut self.levels),
            ..Self::default()
        };
    }

    /// Lets the line sink now, and keeps it straight for 0.5 seconds.
    fn hide(&mut self) {
        self.hidden = Self::HIDDEN_BLOCKS;
        for block in &mut self.blocks {
            block.target = 0.0;
        }
    }

    fn add(&mut self, audio: &[f32]) {
        let moved = self.moves();
        self.rest.extend(audio);
        let whole = self.rest.len() / Self::BLOCK * Self::BLOCK;
        let rest = self.rest.split_off(whole);
        for block in std::mem::replace(&mut self.rest, rest).chunks(Self::BLOCK) {
            let mut power = 0.0;
            for &sample in block {
                // Lets through what is above about 80 Hz.
                let clean = 0.97 * (self.last.1 + sample - self.last.0);
                self.last = (sample, clean);
                power += clean * clean;
                self.audio.push_back(clean);
            }
            let level = (power / Self::BLOCK as f32).sqrt();
            // Also while hidden, to know the noise of the room.
            let mut target = self.target(level);
            if self.hidden > 0 {
                self.hidden -= 1;
                target = 0.0;
            }
            let tone = target > 0.0 && self.has_tone();
            self.tone = if tone { self.tone + 1 } else { 0 };
            self.blocks.push_back(Block {
                level,
                target,
                voice: false,
            });
            if self.tone >= Self::TONE_BLOCKS {
                // Also its beginning, which is not shown yet.
                let voice = self.blocks.iter_mut().rev().take(Self::TONE_BLOCKS);
                voice.for_each(|block| block.voice = true);
                self.quiet = 0;
            } else {
                self.quiet += 1;
                self.blocks.back_mut().unwrap().voice = self.quiet <= Self::VOICE_BLOCKS;
            }
            self.waiting += Self::BLOCK as f32;
        }
        let old = self.blocks.len().saturating_sub(Self::KEPT_BLOCKS);
        self.blocks.drain(..old);
        self.audio.drain(..old * Self::BLOCK);
        if !moved {
            self.waiting = Self::MOST_WAITING;
        }
        self.waiting = self.waiting.min(2.0 * Self::MOST_WAITING);
    }

    /// How high the line should be for a loudness: 0 for the noise of the room.
    fn target(&mut self, level: f32) -> f32 {
        // A microphone that has just been opened can deliver nothing at all at first.
        if level > 0.0001 {
            self.levels.push_back(level);
        }
        let old = self.levels.len().saturating_sub(Self::KEPT_LEVELS);
        self.levels.drain(..old);
        // There are pauses between words, so the quietest parts are the noise.
        let mut levels: Vec<_> = self.levels.iter().copied().collect();
        levels.sort_by(f32::total_cmp);
        let noise = levels.get(levels.len() / 10).copied().unwrap_or(0.0);
        let above = level / noise.clamp(0.001, 0.03) - 1.5;
        // A quiet voice is easy to see too.
        above.clamp(0.0, 1.0) * (0.4 + 0.6 * level / (level + 0.03))
    }

    /// Whether the last 50 ms repeat themselves 70 to 400 times per second, like a voice.
    fn has_tone(&self) -> bool {
        const STEP: usize = 4;
        const SAMPLES: usize = 200;
        if self.audio.len() < SAMPLES * STEP {
            return false;
        }
        // Less detail is enough and much less work.
        let start = self.audio.len() - SAMPLES * STEP;
        let sound: [f32; SAMPLES] = std::array::from_fn(|at| {
            let samples = self.audio.range(start + at * STEP..start + (at + 1) * STEP);
            samples.sum()
        });
        // Both ends must have some of it, unlike with a single knock.
        let power = |part: &[f32]| part.iter().map(|sample| sample * sample).sum::<f32>();
        let (early, late) = (power(&sound[..SAMPLES / 2]), power(&sound[SAMPLES / 2..]));
        if early.min(late) < 0.1 * early.max(late) {
            return false;
        }
        let alike = |distance: usize| {
            let (before, after) = (&sound[..SAMPLES - distance], &sound[distance..]);
            let both: f32 = before.iter().zip(after).map(|(a, b)| a * b).sum();
            both / (power(before) * power(after)).sqrt().max(1e-9)
        };
        (10..=57).any(|distance| alike(distance) > 0.6)
    }

    /// The loudness and the target for a moment, in samples before the newest one.
    fn block(&self, back: usize) -> Block {
        let index = self.blocks.len().checked_sub(back / Self::BLOCK + 1);
        index.map_or(Block::default(), |index| self.blocks[index])
    }

    /// In silence, the line is straight and needs no new pictures.
    fn moves(&self) -> bool {
        let coming = self.waiting as usize / Self::BLOCK + 1;
        let mut coming = self.blocks.iter().rev().take(coming);
        self.height > 0.0 || coming.any(|block| block.voice && block.target > 0.0)
    }

    fn advance(&mut self, time: Duration) {
        let time = time.as_secs_f32();
        // A little faster or slower, to follow the clock of the microphone.
        let speed = 1.0 + (self.waiting - Self::WAITING) * 0.0002;
        self.waiting = (self.waiting - time * Self::RATE * speed).max(0.0);

        let block = self.block(self.waiting as usize);
        let (level, target) = (block.level, if block.voice { block.target } else { 0.0 });
        // Up faster than down, so the line rests between words, not within them.
        // When a key is pressed, it is gone after 0.2 seconds.
        let pace = match target {
            _ if target > self.height => 14.0,
            _ if self.hidden > 0 => 15.0,
            _ => 6.0,
        };
        self.height += (target - self.height) * (1.0 - (-pace * time).exp());
        if target == 0.0 {
            // Noise does not change the shape; the line only sinks.
            if self.height < 0.01 {
                self.height = 0.0;
            }
            return;
        }

        // The points before this moment, the newest first.
        let points: [f32; Self::POINTS + Self::SEARCHED] = std::array::from_fn(|point| {
            let back = self.waiting as usize + point * Self::SAMPLES_PER_POINT;
            let samples = self.audio.iter().rev().skip(back);
            samples.take(Self::AVERAGED).sum::<f32>() / Self::AVERAGED as f32
        });
        // The wave most like the one shown, so it changes its shape instead of jumping.
        let alike = |wave: &[f32]| -> f32 {
            let pairs = wave.iter().zip(&self.shape);
            pairs.map(|(new, old)| new * old).sum()
        };
        let waves = points.windows(Self::POINTS);
        let wave = waves.max_by(|a, b| alike(a).total_cmp(&alike(b)));
        let wave = wave.unwrap_or(&points);
        let part = 1.0 - (-22.0 * time).exp();
        let mix = |old: f32, new: f32| old + (new - old) * part;
        // The height is separate. Hissing sounds have only a small wave.
        let size = largest(wave);
        let full = size.max(level);
        let mut shape = self.shape;
        for (old, new) in shape.iter_mut().zip(wave) {
            *old = mix(*old, new / full);
        }
        // Different waves partly cancel each other out; this keeps the size.
        let kept = mix(largest(&self.shape), size / full) / largest(&shape).max(0.01);
        self.shape = shape.map(|point| point * kept);
    }

    /// The height of the line at a place from 0 to 1.
    fn at(&self, place: f32) -> f32 {
        let place = place * (Self::POINTS - 1) as f32;
        let point = |index: i32| self.shape[index.clamp(0, Self::POINTS as i32 - 1) as usize];
        let (index, part) = (place as i32, place.fract());
        // A smooth curve through the points.
        let [a, b, c, d] = [-1, 0, 1, 2].map(|next| point(index + next));
        let bend = (3.0 * (b - c) + d - a) * part + 2.0 * a - 5.0 * b + 4.0 * c - d;
        self.height * (b + 0.5 * part * (c - a + part * bend))
    }
}

fn largest(wave: &[f32]) -> f32 {
    wave.iter().fold(0.0, |most, point| most.max(point.abs()))
}

/// How many lines of text the box has space for. It follows the text smoothly.
#[derive(Clone, Copy)]
struct Lines {
    shown: f32,
    speed: f32,
    target: f32,
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            shown: 1.0,
            speed: 0.0,
            target: 1.0,
        }
    }
}

impl Lines {
    fn moves(&self) -> bool {
        self.shown != self.target
    }
    /// A spring that starts and stops softly, without swinging, in about 0.3 seconds.
    fn advance(&mut self, time: Duration) {
        const STIFFNESS: f32 = 20.0;
        let time = time.as_secs_f32().min(0.05);
        let distance = self.shown - self.target;
        let push = self.speed + STIFFNESS * distance;
        let rest = (-STIFFNESS * time).exp();
        self.shown = self.target + (distance + push * time) * rest;
        self.speed = (self.speed - STIFFNESS * push * time) * rest;
        if (self.shown - self.target).abs() < 0.01 && self.speed.abs() < 0.2 {
            (self.shown, self.speed) = (self.target, 0.0);
        }
    }
}

/// The open panel for the look.
struct Opened {
    panel: Panel,
    window: Window,
    /// Its left edge.
    left: i16,
    scale: f32,
    since: Instant,
    /// How many samples of the voice in the sample have been used.
    heard: usize,
}

impl Opened {
    /// The voice since the last call, in pieces as from a microphone.
    fn voice(&mut self) -> Vec<f32> {
        const PIECE: usize = 1600;
        let now = (self.since.elapsed().as_secs_f32() * Voice::RATE) as usize;
        if now < self.heard + PIECE {
            return Vec::new();
        }
        // It was not needed for a while.
        self.heard = self.heard.max(now.saturating_sub(2 * PIECE));
        let pieces = (now - self.heard) / PIECE * PIECE;
        self.heard += pieces;
        appearance::sample_voice(self.heard - pieces..self.heard)
    }
}

struct Drawing {
    connection: RustConnection,
    root: Window,
    visual: Visualid,
    colormap: u32,
    config: Config,
    look: Look,
    screens: Screens,
    /// The tint and the box wait outside the desktop between recordings: filling a new
    /// window as large as the tint takes about 0.2 seconds.
    tint: Option<Window>,
    tint_pixel: u32,
    window: Option<Window>,
    place: (i16, i16),
    /// The box without its voice line.
    picture: Picture,
    content: Content,
    lines: Lines,
    voice: Voice,
    load: Load,
    drawn: Instant,
    /// Whether the windows were made for showing the text.
    with_text: bool,
    /// Also while the panel for the look shows a sample.
    recording: bool,
    panel: Option<Opened>,
}

impl Drawing {
    fn new(config: Config) -> Result<Self> {
        let (connection, screen) =
            x11rb::connect(None).context("Cannot reach Xwayland for the overlay")?;
        connection.prefetch_maximum_request_bytes();
        let screen = &connection.setup().roots[screen];
        let root = screen.root;
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|depth| depth.depth == 32)
            .flat_map(|depth| &depth.visuals)
            .find(|visual| visual.class == VisualClass::TRUE_COLOR)
            .context("Xwayland has no transparent windows")?
            .visual_id;
        let colormap = connection.generate_id()?;
        connection
            .create_colormap(ColormapAlloc::NONE, colormap, root, visual)?
            .check()?;
        Ok(Self {
            connection,
            root,
            visual,
            colormap,
            look: Look::new(&config),
            config,
            screens: Screens::default(),
            tint: None,
            tint_pixel: 0,
            window: None,
            place: (0, 0),
            picture: Picture::default(),
            content: Content::default(),
            lines: Lines::default(),
            voice: Voice::default(),
            load: Load::default(),
            drawn: Instant::now(),
            with_text: false,
            recording: false,
            panel: None,
        })
    }

    fn moves(&self) -> bool {
        self.recording && (self.voice.moves() || self.lines.moves() || self.plays())
    }

    /// Whether the sample has a voice.
    fn plays(&self) -> bool {
        self.panel.is_some() && self.config.visual_feedback && self.config.overlay_graph
    }

    fn run(mut self, commands: mpsc::Receiver<Command>) {
        // Fonts load here, so they do not delay the start.
        let mut fonts = Fonts::new();
        loop {
            // Only something that moves needs to wake up by itself.
            let command = if self.moves() {
                match commands.recv_timeout(FRAME.saturating_sub(self.drawn.elapsed())) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    command => command.ok(),
                }
            } else {
                match commands.recv() {
                    Err(_) => return,
                    command => command.ok(),
                }
            };
            let commands = command.into_iter().chain(commands.try_iter());
            if let Err(error) = self.apply(commands, &mut fonts) {
                eprintln!("Recording overlay: {error:#}");
            }
        }
    }

    /// At login, Dictate can be the first X11 app. Xwayland crashes if a window appears
    /// before GNOME manages the windows, which takes a few milliseconds.
    fn wait_for_desktop(&self) -> Result<()> {
        loop {
            let root = self.connection.get_window_attributes(self.root)?.reply()?;
            if root
                .all_event_masks
                .contains(EventMask::SUBSTRUCTURE_REDIRECT)
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn apply(&mut self, commands: impl Iterator<Item = Command>, fonts: &mut Fonts) -> Result<()> {
        if !self.moves() {
            self.drawn = Instant::now();
        }
        let mut content = self.content.clone();
        let mut changed = false;
        for command in commands {
            match command {
                Command::Prepare => self.prepare(fonts)?,
                Command::Configure(config) => {
                    if let Some(opened) = &mut self.panel {
                        opened.panel.set_saved(config);
                        changed = true;
                    } else {
                        self.config = config;
                        self.prepare(fonts)?;
                    }
                }
                Command::Appearance(opening) => {
                    self.close_panel(fonts)?;
                    if let Some((events, commands)) = opening {
                        self.open_panel(events, commands, fonts)?;
                    }
                    content = self.content.clone();
                }
                Command::Mouse(mouse) => {
                    if let Some(opened) = &mut self.panel {
                        changed |= opened.panel.mouse(mouse.scaled(1.0 / opened.scale));
                    }
                }
                Command::Recording(recording) => {
                    self.show(recording)?;
                    self.voice.restart();
                    self.load = Load::default();
                    self.lines = Lines::default();
                    content = Content::default();
                    if !recording && let Some(window) = self.window.take() {
                        // GNOME does not update a window that is out of view, so this one
                        // would show its old text for a moment when it comes back.
                        self.connection.destroy_window(window)?;
                        self.content = content.clone();
                        self.create_box(fonts)?;
                    }
                }
                Command::Text(..) | Command::Progress(..) if !self.recording => {}
                // Only the newest text is worth drawing.
                Command::Text(text, typed, typing) => {
                    content.text = text;
                    content.typed = typed;
                    content.typing = typing;
                }
                Command::HideVoice => self.voice.hide(),
                Command::Progress(audio, seconds, engine) => {
                    // Without it, the line stays straight.
                    if self.config.overlay_graph {
                        self.voice.add(&audio);
                    }
                    if seconds != content.seconds || self.load.measured.is_empty() {
                        content.load = self.load.measure(engine);
                    }
                    content.seconds = seconds;
                }
            }
        }
        if changed {
            self.show_choice(fonts)?;
        }
        if self.plays()
            && let Some(opened) = &mut self.panel
        {
            let audio = opened.voice();
            if !audio.is_empty() {
                self.voice.add(&audio);
            }
        }
        let time = self.drawn.elapsed();
        let next = self.moves() && time >= FRAME;
        let grows = self.lines.moves();
        if next {
            self.drawn = Instant::now();
            self.voice.advance(time);
            self.lines.advance(time);
        }
        if content != self.content {
            self.content = content;
            self.show_box(fonts)?;
        } else if next && grows {
            self.show_box(fonts)?;
        } else if next {
            self.show_voice()?;
        }
        // Nothing here needs events; drop them instead of collecting them.
        while self.connection.poll_for_event()?.is_some() {}
        self.connection.flush()?;
        Ok(())
    }

    /// Creates the windows ahead, or again if the monitors or settings changed.
    fn prepare(&mut self, fonts: &mut Fonts) -> Result<()> {
        if self.recording {
            return Ok(());
        }
        if self.connection.poll_for_event().is_err() {
            // Xwayland has ended. GNOME starts it again for the next app that connects.
            *self = Self::new(self.config.clone())?;
        }
        self.wait_for_desktop()?;
        let screens = self.screens()?;
        let (pixel, look) = (tint(&self.config), Look::new(&self.config));
        let (enabled, with_text) = (self.config.visual_feedback, self.config.overlay_text);
        if (screens, pixel, look, enabled, with_text)
            == (
                self.screens,
                self.tint_pixel,
                self.look,
                self.window.is_some(),
                self.with_text,
            )
        {
            return Ok(());
        }
        (self.screens, self.tint_pixel, self.with_text) = (screens, pixel, with_text);
        self.look = look;
        for window in [self.tint.take(), self.window.take()].into_iter().flatten() {
            self.connection.destroy_window(window)?;
        }
        // GNOME draws these windows in the order they appear, whatever their order in
        // X11 is, so the tint has to come first.
        if pixel != 0 {
            self.create_tint()?;
        }
        if enabled {
            self.create_box(fonts)?;
        }
        Ok(())
    }

    fn create_tint(&mut self) -> Result<()> {
        let (x, y) = self.parked();
        let area = Rectangle {
            x,
            y,
            width: self.screens.width + 2 * MARGIN as u16,
            height: self.screens.height + 2 * MARGIN as u16,
        };
        let background = CreateWindowAux::new().background_pixel(self.tint_pixel);
        self.tint = Some(self.window(area, background)?);
        Ok(())
    }

    /// Shows the panel for the look at the top right, where the tray icon is, and the
    /// overlay with a sample.
    fn open_panel(
        &mut self,
        events: mpsc::Sender<Event>,
        commands: mpsc::Sender<Command>,
        fonts: &mut Fonts,
    ) -> Result<()> {
        if self.recording {
            return Ok(());
        }
        self.prepare(fonts)?;
        for window in [self.tint.take(), self.window.take()].into_iter().flatten() {
            self.connection.destroy_window(window)?;
        }
        let typed = appearance::SAMPLE_TYPED;
        self.content = Content {
            text: appearance::SAMPLE.into(),
            typed: vec![typed],
            typing: false,
            seconds: 7,
            load: Some(12),
        };
        let (x, y, width, height) = self.screens.monitor;
        let scale = self.screens.scale;
        let below = 38.0 * scale; // The top bar.
        // Smaller if the monitor is not high enough.
        let fitting = (f32::from(height) - below - 8.0 * scale) / appearance::HEIGHT;
        let panel_scale = scale.min(fitting);
        let panel_width = (appearance::WIDTH * panel_scale) as u16;
        let left = x + width as i16 - panel_width as i16 - (10.0 * scale) as i16;
        let area = Rectangle {
            x: left,
            y: y + below as i16,
            width: panel_width,
            height: (appearance::HEIGHT * panel_scale) as u16,
        };
        // In the order in which GNOME draws them. They stay until the panel closes.
        self.create_tint()?;
        self.create_box(fonts)?;
        let window = self.window(area, CreateWindowAux::new().background_pixel(0))?;
        self.connection
            .shape_mask(shape::SO::SET, shape::SK::INPUT, window, 0, 0, x11rb::NONE)?;
        self.panel = Some(Opened {
            panel: Panel::new(self.config.clone(), events),
            window,
            left,
            scale: panel_scale,
            since: Instant::now(),
            heard: 0,
        });
        self.voice = Voice {
            hidden: 0,
            ..Voice::default()
        };
        self.lines = Lines::default();
        self.draw_box(fonts);
        self.lines.shown = self.lines.target;
        self.show(true)?;
        self.show_sample(fonts)?;
        self.show_choice(fonts)?;
        watch_mouse(window, commands)
    }

    /// Draws the panel, and the overlay as it should be now.
    fn show_choice(&mut self, fonts: &mut Fonts) -> Result<()> {
        let Some(opened) = &self.panel else {
            return Ok(());
        };
        let image = opened.panel.draw(fonts, opened.scale);
        self.fill(opened.window, &image)?;
        let config = opened.panel.shown();
        if config != self.config {
            self.config = config;
            self.show_sample(fonts)?;
        }
        Ok(())
    }

    /// Changes the windows of the overlay while they are visible. New ones would flicker
    /// and cover the panel.
    fn show_sample(&mut self, fonts: &mut Fonts) -> Result<()> {
        let pixel = tint(&self.config);
        if let Some(window) = self.tint.filter(|_| pixel != self.tint_pixel) {
            let background = ChangeWindowAttributesAux::new().background_pixel(pixel);
            self.connection
                .change_window_attributes(window, &background)?;
            self.connection.clear_area(false, window, 0, 0, 0, 0)?;
        }
        self.tint_pixel = pixel;
        self.look = Look::new(&self.config);
        self.with_text = self.config.overlay_text;
        if !self.config.overlay_graph {
            self.voice = Voice::default(); // A straight line.
        }
        self.show_box(fonts)?;
        self.place = self.box_place();
        let Some(window) = self.window else {
            return Ok(());
        };
        let (x, y) = if self.config.visual_feedback {
            self.place
        } else {
            self.parked()
        };
        let aux = ConfigureWindowAux::new()
            .x(i32::from(x))
            .y(i32::from(y))
            .width(self.picture.image.width)
            .height(self.picture.image.height);
        self.connection.configure_window(window, &aux)?;
        Ok(())
    }

    fn close_panel(&mut self, fonts: &mut Fonts) -> Result<()> {
        let Some(opened) = self.panel.take() else {
            return Ok(());
        };
        self.recording = false;
        self.connection.destroy_window(opened.window)?;
        for window in [self.tint.take(), self.window.take()].into_iter().flatten() {
            self.connection.destroy_window(window)?;
        }
        self.config = opened.panel.into_saved();
        self.content = Content::default();
        self.lines = Lines::default();
        // The sample says nothing about the noise of the room.
        self.voice = Voice::default();
        // The windows for the next recording are new.
        self.screens = Screens::default();
        self.prepare(fonts)
    }

    fn screens(&self) -> Result<Screens> {
        let resources = resource_manager::new_from_default(&self.connection).ok();
        let dpi = resources.and_then(|database| database.get_value("Xft.dpi", "").ok()?);
        let desktop = self.connection.get_geometry(self.root)?.reply()?;
        let (width, height) = (desktop.width, desktop.height);
        let monitors = self.connection.randr_get_monitors(self.root, true)?;
        let monitors = monitors.reply()?.monitors;
        let primary = monitors.iter().find(|monitor| monitor.primary);
        let monitor = primary.or(monitors.first());
        Ok(Screens {
            width,
            height,
            monitor: monitor.map_or((0, 0, width, height), |monitor| {
                (monitor.x, monitor.y, monitor.width, monitor.height)
            }),
            scale: dpi.map_or(1.0, |dpi: f32| (dpi / 96.0).clamp(0.5, 8.0)),
        })
    }

    /// A place where no part of a window is visible.
    fn parked(&self) -> (i16, i16) {
        let outside = |size: u16| -(size.min(16_000) as i16) * 2 - 4 * MARGIN;
        (outside(self.screens.width), outside(self.screens.height))
    }

    fn window(&self, area: Rectangle, aux: CreateWindowAux) -> Result<Window> {
        let window = self.connection.generate_id()?;
        self.connection.create_window(
            32,
            window,
            self.root,
            area.x,
            area.y,
            area.width,
            area.height,
            0,
            WindowClass::INPUT_OUTPUT,
            self.visual,
            &aux.border_pixel(0)
                .colormap(self.colormap)
                .override_redirect(1),
        )?;
        // An empty input shape lets every click through.
        self.connection.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )?;
        self.connection.map_window(window)?.check()?;
        Ok(window)
    }

    /// Moving windows in and out of view is immediate, unlike creating them.
    fn show(&mut self, recording: bool) -> Result<()> {
        self.recording = recording;
        for (window, place) in [(self.tint, (-MARGIN, -MARGIN)), (self.window, self.place)] {
            let (x, y) = if recording { place } else { self.parked() };
            if let Some(window) = window {
                let aux = ConfigureWindowAux::new().x(i32::from(x)).y(i32::from(y));
                self.connection.configure_window(window, &aux)?;
            }
        }
        Ok(())
    }

    fn create_box(&mut self, fonts: &mut Fonts) -> Result<()> {
        self.draw_box(fonts);
        self.place = self.box_place();
        let image = &self.picture.image;
        let (x, y) = self.parked();
        let area = Rectangle {
            x,
            y,
            width: image.width as u16,
            height: image.height as u16,
        };
        let window = self.window(area, CreateWindowAux::new().background_pixel(0))?;
        self.window = Some(window);
        self.paint(window)
    }

    fn box_place(&self) -> (i16, i16) {
        let (x, y, width, height) = self.screens.monitor;
        let image = &self.picture.image;
        let mut left = (i32::from(width) - image.width as i32) / 2;
        if let Some(opened) = &self.panel {
            // On a small monitor, the box makes room for the panel.
            let gap = (16.0 * self.screens.scale) as i32;
            let free = i32::from(opened.left - x) - gap - image.width as i32;
            left = left.min(free).max(0);
        }
        let free = i32::from(height) - image.height as i32;
        let top = if self.with_text {
            free / 2
        } else {
            (free - (40.0 * self.screens.scale) as i32).max(0)
        };
        (x + left as i16, y + top as i16)
    }

    /// Shows the content in the box, if there is one.
    fn show_box(&mut self, fonts: &mut Fonts) -> Result<()> {
        let Some(window) = self.window else {
            return Ok(());
        };
        self.draw_box(fonts);
        self.paint(window)
    }

    fn draw_box(&mut self, fonts: &mut Fonts) {
        let (.., width, height) = self.screens.monitor;
        let scale = self.screens.scale;
        // Independent of the text, so its words stay in place while it grows.
        let widest = if self.with_text { 760.0 } else { 440.0 };
        let width = (f32::from(width) * 0.75).min(widest * scale) as u32;
        let limit = self.with_text.then_some(f32::from(height) / 2.0);
        let (look, content) = (&self.look, &self.content);
        self.picture = fonts.picture(look, content, &mut self.lines, width, limit, scale);
    }

    /// Draws only the voice line again, which is much less than the box.
    fn show_voice(&mut self) -> Result<()> {
        let Some(window) = self.window else {
            return Ok(());
        };
        let (picture, scale) = (&self.picture, self.screens.scale);
        let strip = picture.voice_strip(&self.look, &self.voice, scale);
        self.put(window, &strip, self.picture.line.0 as i16)
    }

    /// Copies an image to a window or pixmap, `top` pixels below its edge.
    fn put(&self, drawable: u32, image: &Image, top: i16) -> Result<()> {
        let gc = self.connection.generate_id()?;
        self.connection
            .create_gc(gc, drawable, &CreateGCAux::new())?;
        let row = image.width as usize * 4;
        let rows = ((self.connection.maximum_request_bytes() - 1024) / row).max(1);
        for (index, part) in image.pixels.chunks(rows * row).enumerate() {
            self.connection.put_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                gc,
                image.width as u16,
                (part.len() / row) as u16,
                0,
                top + (index * rows) as i16,
                0,
                32,
                part,
            )?;
        }
        self.connection.free_gc(gc)?;
        Ok(())
    }

    /// Shows the picture in its window, all at once.
    fn paint(&self, window: Window) -> Result<()> {
        let (picture, scale) = (&self.picture, self.screens.scale);
        let image = picture.with_voice(&self.look, &self.voice, scale);
        self.fill(window, &image)
    }

    fn fill(&self, window: Window, image: &Image) -> Result<()> {
        // As the window's background, the server repaints it without our help.
        let pixmap = self.connection.generate_id()?;
        let (width, height) = (image.width as u16, image.height as u16);
        self.connection
            .create_pixmap(32, pixmap, self.root, width, height)?;
        self.put(pixmap, image, 0)?;
        let background = ChangeWindowAttributesAux::new().background_pixmap(pixmap);
        self.connection
            .change_window_attributes(window, &background)?;
        self.connection.clear_area(false, window, 0, 0, 0, 0)?;
        self.connection.free_pixmap(pixmap)?.check()?;
        Ok(())
    }
}

/// Reports what the mouse does in a window, until the window is gone. This needs a
/// connection of its own, because the overlay waits for its commands.
fn watch_mouse(window: Window, commands: mpsc::Sender<Command>) -> Result<()> {
    let (connection, _) = x11rb::connect(None)?;
    let events = EventMask::POINTER_MOTION
        | EventMask::LEAVE_WINDOW
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::STRUCTURE_NOTIFY;
    let aux = ChangeWindowAttributesAux::new().event_mask(events);
    connection.change_window_attributes(window, &aux)?.check()?;
    let watch = move || {
        while let Ok(event) = connection.wait_for_event() {
            let at = |x: i16, y: i16| (f32::from(x), f32::from(y));
            let mouse = match event {
                X11Event::MotionNotify(event) => Mouse::Moved(at(event.event_x, event.event_y)),
                X11Event::LeaveNotify(_) => Mouse::Left,
                X11Event::ButtonPress(event) if event.detail == 1 => {
                    Mouse::Pressed(at(event.event_x, event.event_y))
                }
                X11Event::ButtonRelease(event) if event.detail == 1 => {
                    Mouse::Released(at(event.event_x, event.event_y))
                }
                X11Event::DestroyNotify(_) => return,
                _ => continue,
            };
            if commands.send(Command::Mouse(mouse)).is_err() {
                return;
            }
        }
    };
    let thread = thread::Builder::new().name("appearance".into());
    thread.spawn(watch).context("Cannot watch the mouse")?;
    Ok(())
}

/// The end of a long text on one line, starting with a whole word, in parts that were
/// typed or not.
fn latest(text: &str, typed: &[Range<usize>]) -> Vec<(String, bool)> {
    let mut shown: Vec<(char, bool)> = Vec::new();
    for (index, character) in text.char_indices() {
        let typed = typed.iter().any(|part| part.contains(&index));
        if !character.is_whitespace() {
            shown.push((character, typed));
        } else if shown.last().is_some_and(|(last, _)| *last != ' ') {
            shown.push((' ', typed));
        }
    }
    if shown.last().is_some_and(|(last, _)| *last == ' ') {
        shown.pop();
    }
    if shown.len() > MAX_CHARACTERS {
        shown.drain(..shown.len() - MAX_CHARACTERS);
        if let Some(space) = shown.iter().position(|(character, _)| *character == ' ') {
            shown.drain(..=space);
        }
    }
    let parts = shown.chunk_by(|one, next| one.1 == next.1);
    parts
        .map(|part| {
            (
                part.iter().map(|(character, _)| character).collect(),
                part[0].1,
            )
        })
        .collect()
}

/// Interface fonts by preference. A generic family is not resolved reliably.
const FAMILIES: [&str; 7] = [
    "Ubuntu Sans",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
];
const MONO_FAMILIES: [&str; 5] = [
    "Ubuntu Sans Mono",
    "Ubuntu Mono",
    "Adwaita Mono",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
];

pub struct Fonts {
    system: FontSystem,
    cache: SwashCache,
    family: Family<'static>,
    mono: Family<'static>,
}

impl Fonts {
    fn new() -> Self {
        let mut system = FontSystem::new();
        let mut first = |families: &[&'static str], generic| {
            let installed = |name: &&&'static str| {
                let mut faces = system.db_mut().faces();
                faces.any(|face| face.families.iter().any(|(family, _)| family == **name))
            };
            let family = families.iter().find(installed);
            family.map_or(generic, |name| Family::Name(name))
        };
        Self {
            family: first(&FAMILIES, Family::SansSerif),
            mono: first(&MONO_FAMILIES, Family::Monospace),
            cache: SwashCache::new(),
            system,
        }
    }

    /// Lays out one line, or lines of a limited width.
    pub fn layout(
        &mut self,
        look: &Look,
        parts: &[(&str, bool)],
        size: f32,
        weight: Weight,
        width: Option<f32>,
    ) -> Buffer {
        let mut buffer = Buffer::new(&mut self.system, Metrics::relative(size, 38.0 / 28.0));
        buffer.set_size(width, None);
        let family = if look.mono { self.mono } else { self.family };
        let attributes = Attrs::new().family(family).weight(weight);
        let parts = parts.iter().map(|(text, typed)| match typed {
            true => (*text, attributes.clone().color(look.typed)),
            false => (*text, attributes.clone()),
        });
        let align = Some(Align::Left);
        buffer.set_rich_text(parts, &attributes, Shaping::Advanced, align);
        buffer.shape_until_scroll(&mut self.system, false);
        buffer
    }

    /// The box: text up to a height of `limit`, if there is one, space for the voice
    /// line, and below it the recording time and the keys. The image always has the height of
    /// the tallest box, so the window never changes its size, which would not be smooth.
    fn picture(
        &mut self,
        look: &Look,
        content: &Content,
        lines: &mut Lines,
        width: u32,
        limit: Option<f32>,
        scale: f32,
    ) -> Picture {
        let edge = 24.0 * scale;
        let voice = (44.0 * scale).round() as u32;
        let below = voice + (36.0 * scale).ceil() as u32;
        let mut above = (4.0 * scale).round() as u32;
        let mut tallest = above;
        let mut text = None;
        if let Some(limit) = limit {
            let shown = latest(&content.text, &content.typed);
            let shown: Vec<_> = (shown.iter())
                .map(|(text, typed)| (text.as_str(), *typed))
                .collect();
            let inside = width as f32 - 2.0 * edge;
            let buffer = self.layout(look, &shown, 26.0 * scale, look.weight, Some(inside));
            let line_height = buffer.metrics().line_height;
            lines.target = buffer.layout_runs().count().max(1) as f32;
            let most = (limit / line_height).floor().clamp(1.0, MAX_LINES as f32);
            let start = (18.0 * scale).round() as u32;
            let height = (lines.shown.min(most) * line_height).round() as u32;
            // More lines than fit move up and out of the box.
            let hidden = ((lines.shown - most).max(0.0) * line_height).round();
            above += start + height;
            tallest += start + (most * line_height).round() as u32;
            text = Some((buffer, start, height, hidden));
        }
        let top = (tallest - above) / 2;
        let line = (top + above, voice);
        let (size, inner) = ((width, tallest + below), (top, above + below));
        let mut image = Image::new(look, size, inner, scale);
        if let Some((text, start, height, hidden)) = text {
            let start = top + start;
            let rows = start..start + height;
            self.draw(
                &mut image,
                &text,
                (edge, start as f32 - hidden),
                rows,
                look.text,
            );
        }
        // Smaller on a very narrow monitor, so the keys do not meet the time.
        let small = scale.min(width as f32 / 340.0);
        let at = (edge, (line.0 + line.1) as f32);
        self.bar(&mut image, look, content, at, small);
        Picture { image, line }
    }

    /// The recording time on the left, the keys on the right.
    fn bar(
        &mut self,
        image: &mut Image,
        look: &Look,
        content: &Content,
        at: (f32, f32),
        scale: f32,
    ) {
        let size = 14.0 * scale;
        let (edge, top) = at;
        let mut time = format!("{}:{:02}", content.seconds / 60, content.seconds % 60);
        if let Some(load) = content.load {
            time += &format!("   CPU {load}%");
        }
        let time = self.layout(look, &[(&time, false)], size, look.weight, None);
        let rows = 0..image.height;
        self.draw(image, &time, (edge, top), rows.clone(), look.dim);
        let mut right = image.width as f32 - edge;
        for (key, label) in KEYS[usize::from(content.typing)].iter().rev() {
            for (text, weight, color, gap) in [
                (label, look.weight, look.dim, 6.0),
                (key, Weight::BOLD, look.text, 20.0),
            ] {
                let text = self.layout(look, &[(text, false)], size, weight, None);
                right -= line_width(&text);
                self.draw(image, &text, (right, top), rows.clone(), color);
                right -= gap * scale;
            }
        }
    }

    /// Draws a text, but only its part in the given rows of the image.
    pub fn draw(
        &mut self,
        image: &mut Image,
        text: &Buffer,
        at: (f32, f32),
        rows: Range<u32>,
        color: Color,
    ) {
        let visible = rows.start as i32..rows.end as i32;
        for run in text.layout_runs() {
            let top = at.1 + run.line_top;
            if top + run.line_height < rows.start as f32 || top > rows.end as f32 {
                continue;
            }
            for glyph in run.glyphs {
                let color = glyph.color_opt.unwrap_or(color);
                let glyph = glyph.physical((at.0, at.1 + run.line_y), 1.0);
                let blend = |x, y, color| {
                    if visible.contains(&(glyph.y + y)) {
                        image.blend(glyph.x + x, glyph.y + y, color);
                    }
                };
                self.cache
                    .with_pixels(&mut self.system, glyph.cache_key, color, blend);
            }
        }
    }
}

pub fn line_width(buffer: &Buffer) -> f32 {
    buffer.layout_runs().map(|run| run.line_w).sum()
}

/// The box without its voice line, and the top and height of the space for that.
#[derive(Default)]
struct Picture {
    image: Image,
    line: (u32, u32),
}

impl Picture {
    fn with_voice(&self, look: &Look, voice: &Voice, scale: f32) -> Image {
        let mut image = self.image.clone();
        image.voice(look, self.line, voice, scale);
        image
    }
    /// Only the part with the voice line.
    fn voice_strip(&self, look: &Look, voice: &Voice, scale: f32) -> Image {
        let (top, height) = self.line;
        let row = self.image.width as usize * 4;
        let rows = top as usize * row..(top + height) as usize * row;
        let mut strip = Image {
            width: self.image.width,
            height,
            pixels: self.image.pixels[rows].to_vec(),
        };
        strip.voice(look, (0, height), voice, scale);
        strip
    }
}

#[derive(Clone, Default)]
pub struct Image {
    width: u32,
    pub height: u32,
    /// Premultiplied BGRA.
    pixels: Vec<u8>,
}

impl Image {
    pub fn clear(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Fills an area with round corners. Each of its pixels can have another colour.
    pub fn fill(
        &mut self,
        (left, top): (i32, i32),
        (width, height): (u32, u32),
        radius: f32,
        color: impl Fn(u32, u32) -> Color,
    ) {
        let corner = radius.ceil() as u32;
        let near = |at: u32, size: u32| at < corner || at + corner >= size;
        for y in 0..height {
            for x in 0..width {
                let mut color = color(x, y);
                // The rest is covered completely.
                if near(x, width) && near(y, height) {
                    color = faded(color, coverage(x, y, width, height, radius));
                }
                self.blend(left + x as i32, top + y as i32, color);
            }
        }
    }

    /// A box with a border, `inner` pixels high from `top` on, in a clear image.
    fn new(look: &Look, size: (u32, u32), (top, inner): (u32, u32), scale: f32) -> Self {
        let (width, height) = size;
        let radius = look.radius * scale;
        let border = look.border(scale);
        let parts = |color: Color| [color.b(), color.g(), color.r()].map(f32::from);
        let (background, edges) = (parts(look.background), parts(look.border));
        let row = width as usize * 4;
        let mut pixels = vec![0; row * height as usize];
        // All rows between the round corners look the same.
        let corner = ((radius.ceil() as u32).max(border) + 1).min(inner / 2);
        for y in 0..inner {
            let start = (top + y) as usize * row;
            if y > corner && y < inner - corner {
                pixels.copy_within(start - row..start, start);
                continue;
            }
            let pixels = pixels[start..start + row].as_chunks_mut::<4>().0;
            let mut last = [0; 4];
            for (x, pixel) in (0..).zip(pixels) {
                // Between the round corners, all pixels of a row are the same.
                if x > corner && x + corner < width {
                    *pixel = last;
                    continue;
                }
                let alpha = look.opacity * coverage(x, y, width, inner, radius);
                let edge = x.min(y).min(width - 1 - x).min(inner - 1 - y) < border;
                let inside = if edge {
                    0.0
                } else {
                    let (width, inner) = (width - 2 * border, inner - 2 * border);
                    let radius = radius - border as f32;
                    coverage(x - border, y - border, width, inner, radius)
                };
                for (value, (color, edge)) in pixel.iter_mut().zip(background.iter().zip(edges)) {
                    let color = color + (edge - color) * (1.0 - inside);
                    *value = (color * alpha).round() as u8;
                }
                pixel[3] = (255.0 * alpha).round() as u8;
                last = *pixel;
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Draws the voice line into the rows given by their top and height.
    fn voice(&mut self, look: &Look, (top, height): (u32, u32), voice: &Voice, scale: f32) {
        let border = look.border(scale);
        let thickness = scale.round().max(1.0);
        let reach = height as f32 / 2.0 - 5.0 * scale;
        // In silence, exactly on whole pixels.
        let middle = (height / 2) as f32 + thickness / 2.0;
        // From a faint divider to its own colour as soon as there is sound.
        let sound = (voice.height * 10.0).min(1.0);
        let mix = |calm: u8, loud: u8| {
            let (calm, loud) = (f32::from(calm), f32::from(loud));
            (calm + (loud - calm) * sound) as u8
        };
        let (calm, loud) = (look.text, look.voice);
        let color = Color::rgb(
            mix(calm.r(), loud.r()),
            mix(calm.g(), loud.g()),
            mix(calm.b(), loud.b()),
        );
        let opacity = 0.16 + 0.84 * sound;
        let half = thickness / 2.0 + 0.25 * scale * sound;
        let line = |x: u32| {
            let place = x as f32 / self.width as f32;
            // Calm at the ends.
            let ends = (std::f32::consts::PI * place).sin().max(0.0).sqrt();
            middle - (reach * voice.at(place) * ends).clamp(-reach, reach)
        };
        let line: Vec<_> = (0..=self.width).map(line).collect();
        for x in border..self.width.saturating_sub(border) {
            let (here, next) = (line[x as usize], line[x as usize + 1]);
            let (start, end) = (here.min(next) - half, here.max(next) + half);
            // Most rows are not touched by the line.
            for y in start.max(0.0) as u32..height.min(end.ceil() as u32) {
                let covered = end.min(y as f32 + 1.0) - start.max(y as f32);
                self.blend(x as i32, (top + y) as i32, faded(color, covered * opacity));
            }
        }
    }

    fn blend(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let start = (y as usize * self.width as usize + x as usize) * 4;
        let alpha = u32::from(color.a());
        let source = [color.b(), color.g(), color.r(), 255];
        if alpha == 255 {
            return self.pixels[start..start + 4].copy_from_slice(&source);
        }
        for (below, above) in self.pixels[start..start + 4].iter_mut().zip(source) {
            let mixed = u32::from(above) * alpha + u32::from(*below) * (255 - alpha);
            *below = ((mixed + 127) / 255) as u8;
        }
    }
}

/// A color with an opacity from 0 to 1.
fn faded(color: Color, opacity: f32) -> Color {
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(color.r(), color.g(), color.b(), alpha)
}

/// How much of a pixel lies inside a box with round corners, from 0 to 1.
fn coverage(x: u32, y: u32, width: u32, height: u32, radius: f32) -> f32 {
    // With less than half a pixel, edges without round corners would look soft.
    let radius = radius.max(0.5);
    let radius = radius.min(width as f32 / 2.0).min(height as f32 / 2.0);
    // Distance from the pixel's center to the straight part of an edge.
    let outside = |position: u32, size: u32| {
        let center = position as f32 + 0.5;
        (radius - center)
            .max(center - (size as f32 - radius))
            .max(0.0)
    };
    let distance = outside(x, width).hypot(outside(y, height));
    (radius - distance + 0.5).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_pixels_are_premultiplied() {
        let mut config = Config {
            recording_opacity: 20,
            ..Config::default()
        };
        assert_eq!(tint(&config), 0x3300_0000);
        for (color, opacity, pixel) in [
            (0x00ff_8000, 100, 0xffff_8000),
            (0x00ff_ffff, 20, 0x3333_3333),
            (0x00ff_ffff, 0, 0),
        ] {
            config.overlay_color = Some(color);
            config.recording_opacity = opacity;
            assert_eq!(tint(&config), pixel);
        }
        config.recording_opacity = 50;
        config.visual_feedback = false;
        assert_eq!(tint(&config), 0);
    }

    #[test]
    fn long_texts_keep_their_latest_whole_words() {
        let latest = |text: &str| -> String {
            let parts = latest(text, &[]);
            parts.into_iter().map(|(text, _)| text).collect()
        };
        assert_eq!(latest("  Hello \n world "), "Hello world");
        let long = format!("{} end", "word ".repeat(1000));
        let shown = latest(&long);
        assert!(shown.starts_with("word ") && shown.ends_with("word end"));
        assert!(shown.chars().count() <= MAX_CHARACTERS);
        assert_eq!(latest(&"🦜".repeat(2000)).chars().count(), MAX_CHARACTERS);
    }

    #[test]
    fn typed_parts_keep_their_place_in_the_shown_text() {
        let parts = |text: &str, typed: &[Range<usize>]| latest(text, typed);
        let part = |text: &str, typed| (text.to_string(), typed);
        let text = "Grüße  an Zellij and▏";
        assert_eq!(
            parts(text, &typed_part(text, Some("Zellij"))),
            [
                part("Grüße an ", false),
                part("Zellij", true),
                part(" and▏", false)
            ]
        );
        // Also when the start of the text is not shown.
        let long = format!("old {}new end▏", "word ".repeat(1000));
        let new = long.find("new").unwrap();
        let shown = parts(&long, &[0..3, new..new + 3]);
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[1..], [part("new", true), part(" end▏", false)]);
    }

    fn typed_part(text: &str, typed: Option<&str>) -> Vec<Range<usize>> {
        let part = typed.map(|typed| (text.find(typed).unwrap(), typed.len()));
        part.map(|(start, length)| start..start + length)
            .into_iter()
            .collect()
    }

    fn content(text: &str, typed: Option<&str>, typing: bool) -> Content {
        Content {
            text: text.into(),
            typed: typed_part(text, typed),
            typing,
            seconds: 7,
            load: Some(38),
        }
    }

    const SKINS: [Skin; 10] = [
        Skin::Graphite,
        Skin::Midnight,
        Skin::Aubergine,
        Skin::Terminal,
        Skin::Contrast,
        Skin::Paper,
        Skin::Mist,
        Skin::Sepia,
        Skin::Note,
        Skin::Blossom,
    ];

    fn look(skin: Skin) -> Look {
        Look::new(&Config {
            skin,
            ..Config::default()
        })
    }

    fn has(image: &Image, color: Color) -> bool {
        let pixel = [color.b(), color.g(), color.r(), 255];
        image.pixels.as_chunks().0.contains(&pixel)
    }

    /// The box after all movement.
    fn picture(fonts: &mut Fonts, content: &Content, width: u32, limit: Option<f32>) -> Picture {
        drawn(fonts, &look(Skin::Graphite), content, width, limit)
    }

    fn drawn(
        fonts: &mut Fonts,
        look: &Look,
        content: &Content,
        width: u32,
        limit: Option<f32>,
    ) -> Picture {
        let mut lines = Lines::default();
        fonts.picture(look, content, &mut lines, width, limit, 1.0);
        lines.shown = lines.target;
        fonts.picture(look, content, &mut lines, width, limit, 1.0)
    }

    /// How many rows the box fills.
    fn rows(picture: &Picture) -> usize {
        let middle = picture.image.width as usize / 2;
        let rows = picture.image.pixels.as_chunks::<4>().0;
        let rows = rows.chunks(picture.image.width as usize);
        rows.filter(|row| row[middle][3] > 0).count()
    }

    #[test]
    fn the_box_grows_with_the_text_up_to_six_lines() {
        let mut fonts = Fonts::new();
        let mut height = |text: &str, limit| {
            let picture = picture(&mut fonts, &content(text, None, false), 720, limit);
            assert_eq!(picture.image.width, 720);
            rows(&picture)
        };
        let (long, line) = ("many words ".repeat(100), 26.0 * 38.0 / 28.0);
        let bar = height("", None);
        assert!(bar < 90);
        for (text, limit, lines) in [
            ("Grüße 🦜", 2000.0, 1.0),
            (&long, 2000.0, 6.0),
            (&long, 80.0, 2.0),
        ] {
            let text = height(text, Some(limit)) as f32 - bar as f32 - 18.0;
            assert!((text - lines * line).abs() <= 1.0);
        }
    }

    #[test]
    fn a_key_press_hides_the_voice_for_half_a_second() {
        let mut voice = Voice::default();
        let tone = |index: i32| (index as f32 / 80.0 * std::f32::consts::TAU).sin() * 0.3;
        let tone: Vec<_> = (0..1600).map(tone).collect();
        let play = |voice: &mut Voice, pieces: usize| -> Vec<f32> {
            let mut heights = Vec::new();
            for _ in 0..pieces {
                voice.add(&tone);
                for _ in 0..6 {
                    voice.advance(Duration::from_micros(16_667));
                    heights.push(voice.height);
                }
            }
            heights
        };
        // Also after the keys that start a recording.
        assert_eq!(play(&mut voice, 5).last(), Some(&0.0));
        assert!(play(&mut voice, 5).last().unwrap() > &0.6);
        voice.hide();
        let heights = play(&mut voice, 5);
        assert!(heights[0] > 0.4, "it sinks softly");
        assert!(heights[12] < 0.05);
        assert_eq!(heights.last(), Some(&0.0));
        assert!(play(&mut voice, 5).last().unwrap() > &0.6);
        // Every key press counts.
        for _ in 0..5 {
            voice.hide();
            play(&mut voice, 3);
        }
        assert_eq!(voice.height, 0.0);
    }

    #[test]
    fn typing_does_not_move_the_voice_line() {
        let mut seed = 1u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 8_388_608.0 - 1.0
        };
        // Knocks that ring at different pitches, 11 in a second, over room noise.
        for (pitch, ring) in [
            (150.0, 0.006),
            (300.0, 0.01),
            (900.0, 0.01),
            (2500.0, 0.004),
        ] {
            let mut voice = Voice::default();
            let mut highest = 0f32;
            for piece in 0..50 {
                let audio = (piece * 1600..(piece + 1) * 1600).map(|index| {
                    let time = (index % 1450) as f32 / 16_000.0;
                    let knock = (time * pitch * std::f32::consts::TAU).sin() + 0.5 * random();
                    0.2 * knock * (-time / ring).exp() + 0.003 * random()
                });
                voice.add(&audio.collect::<Vec<_>>());
                for _ in 0..6 {
                    voice.advance(Duration::from_micros(16_667));
                    highest = highest.max(voice.height);
                }
            }
            assert_eq!(highest, 0.0, "{pitch} Hz");
        }
    }

    #[test]
    fn a_new_line_makes_the_box_taller_in_small_steps() {
        let mut fonts = Fonts::new();
        let content = content(&"many words ".repeat(12), None, false);
        let mut lines = Lines::default();
        let mut heights = Vec::new();
        let mut sizes = Vec::new();
        for _ in 0..60 {
            let look = look(Skin::Graphite);
            let picture = fonts.picture(&look, &content, &mut lines, 720, Some(500.0), 1.0);
            heights.push(rows(&picture) as i32);
            sizes.push(picture.image.height);
            lines.advance(FRAME);
        }
        assert!(lines.target > 1.0 && !lines.moves());
        assert!(heights[59] - heights[0] >= 35);
        for step in heights.windows(2) {
            assert!((0..=8).contains(&(step[1] - step[0])), "{heights:?}");
        }
        sizes.dedup();
        assert_eq!(sizes.len(), 1);
    }

    #[test]
    fn the_box_is_dark_and_shows_typed_words_and_their_keys() {
        let mut fonts = Fonts::new();
        let spoken = picture(
            &mut fonts,
            &content("Hello▏", None, false),
            760,
            Some(500.0),
        );
        let typed = picture(
            &mut fonts,
            &content("Hello▏", Some("Hello"), true),
            760,
            Some(500.0),
        );
        let Look {
            text, typed: blue, ..
        } = look(Skin::Graphite);
        // Around the box it is clear, the inside is not.
        assert_eq!(spoken.image.pixels[3], 0);
        let middle = (spoken.image.height / 2 * 760 + 10) as usize * 4;
        assert_eq!(spoken.image.pixels[middle..middle + 4], [30, 26, 26, 250]);
        assert!(has(&spoken.image, text) && !has(&spoken.image, blue));
        assert!(has(&typed.image, blue) && has(&typed.image, text));
        let bar = |picture: &Picture| {
            let start = (picture.line.0 + picture.line.1) as usize * 760 * 4;
            picture.image.pixels[start..].to_vec()
        };
        assert_ne!(bar(&spoken), bar(&typed));
        // Speech that follows changes the keys back, but not the colour.
        let after = content("Hello you▏", Some("Hello"), false);
        let after = picture(&mut fonts, &after, 760, Some(500.0));
        assert!(has(&after.image, blue) && has(&after.image, text));
        assert_eq!(bar(&spoken), bar(&after));
    }

    #[test]
    fn text_is_easy_to_read_in_every_skin() {
        let light = |color: Color| {
            let part = |value: u8| match f32::from(value) / 255.0 {
                value if value <= 0.04045 => value / 12.92,
                value => ((value + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * part(color.r()) + 0.7152 * part(color.g()) + 0.0722 * part(color.b())
        };
        for skin in SKINS {
            let look = look(skin);
            let contrast = |color| {
                let (one, other) = (light(color) + 0.05, light(look.background) + 0.05);
                one.max(other) / one.min(other)
            };
            assert!(contrast(look.text) >= 7.0, "{skin:?}");
            assert!(contrast(look.dim) >= 4.5, "{skin:?}");
            assert!(contrast(look.typed) >= 4.5, "{skin:?}");
            assert!(contrast(look.voice) >= 3.0, "{skin:?}");
            assert_ne!(look.typed, look.text);
        }
    }

    #[test]
    fn every_skin_has_its_colours_and_the_chosen_opacity() {
        let mut fonts = Fonts::new();
        let content = content("Hello you▏", Some("Hello"), false);
        for skin in SKINS {
            for (percent, alpha) in [(98, 250), (50, 128), (100, 255), (0, 0)] {
                let look = Look::new(&Config {
                    skin,
                    skin_opacity: percent,
                    ..Config::default()
                });
                let image = drawn(&mut fonts, &look, &content, 760, Some(500.0)).image;
                let rows = image.pixels.as_chunks::<4>().0;
                let rows: Vec<_> = rows.chunks(760).collect();
                let top = rows.iter().position(|row| row[380][3] > 0);
                // See-through text would be hard to read.
                assert!(
                    has(&image, look.text) && has(&image, look.typed),
                    "{skin:?}"
                );
                let Some(top) = top else {
                    assert_eq!(percent, 0);
                    continue;
                };
                let pixel = |color: Color| {
                    let part = |value: u8| (f32::from(value) * look.opacity).round() as u8;
                    [part(color.b()), part(color.g()), part(color.r()), alpha]
                };
                let border = look.border_width as usize;
                for row in 0..border {
                    assert_eq!(rows[top + row][380], pixel(look.border), "{skin:?}");
                }
                assert_eq!(rows[top + border][380], pixel(look.background), "{skin:?}");
                // Only a skin without round corners fills its corners.
                let filled = rows[top][0] == pixel(look.border);
                assert_eq!(filled, look.radius == 0.0, "{skin:?}");
            }
        }
    }

    #[test]
    fn the_voice_line_shows_only_what_is_heard_now() {
        let mut fonts = Fonts::new();
        let picture = picture(
            &mut fonts,
            &content("Hello▏", None, false),
            600,
            Some(500.0),
        );
        let look = look(Skin::Graphite);
        let mut voice = Voice::default();
        let flat = picture.voice_strip(&look, &voice, 1.0);
        // Random noise of an average loudness.
        let mut seed = 1u32;
        let mut noise = move |loud: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            loud * ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * 3f32.sqrt()
        };
        let mut play = |voice: &mut Voice, tone: f32, loud: f32, pieces: i32| {
            let mut largest_step = 0f32;
            for piece in 0..pieces {
                let part = piece * 1600..(piece + 1) * 1600;
                // 200 Hz
                let wave = |index: i32| (index as f32 / 80.0 * std::f32::consts::TAU).sin();
                let audio = part.map(|index| tone * wave(index) + noise(loud));
                voice.add(&audio.collect::<Vec<_>>());
                for _ in 0..6 {
                    let before: Vec<_> = (0..50).map(|at| voice.at(at as f32 / 50.0)).collect();
                    voice.advance(Duration::from_micros(16_667));
                    for (at, before) in before.iter().enumerate() {
                        let step = (voice.at(at as f32 / 50.0) - before).abs();
                        largest_step = largest_step.max(step);
                    }
                }
            }
            largest_step
        };
        for loud in [0.0, 0.002, 0.01, 0.03] {
            let mut voice = Voice::default();
            play(&mut voice, 0.0, loud, 20);
            assert!(!voice.moves() && voice.height == 0.0, "room noise {loud}");
            assert_eq!(picture.voice_strip(&look, &voice, 1.0).pixels, flat.pixels);
        }

        // Half a second of a tone in a noisy room: eight waves in the line.
        play(&mut voice, 0.0, 0.01, 10);
        let step = play(&mut voice, 0.3, 0.01, 5);
        assert!(step < 0.2, "{step}");
        let crossings = voice.shape.windows(2);
        let crossings = crossings.filter(|pair| pair[0].signum() != pair[1].signum());
        assert!((15..=17).contains(&crossings.count()));
        assert!((0.6..1.0).contains(&voice.height), "{}", voice.height);
        assert_ne!(picture.voice_strip(&look, &voice, 1.0).pixels, flat.pixels);
        // The line sinks softly and is straight again.
        let step = play(&mut voice, 0.0, 0.01, 12);
        assert!(step < 0.2, "{step}");
        assert!(!voice.moves());
        assert_eq!(picture.voice_strip(&look, &voice, 1.0).pixels, flat.pixels);

        // Drawing the strip alone gives the same picture as drawing the whole box.
        play(&mut voice, 0.3, 0.0, 2);
        let strip = picture.voice_strip(&look, &voice, 1.0);
        let whole = picture.with_voice(&look, &voice, 1.0);
        let row = 600 * 4;
        let (top, height) = (picture.line.0 as usize, picture.line.1 as usize);
        assert_eq!(whole.pixels[top * row..(top + height) * row], strip.pixels);
        assert_eq!(whole.pixels[..top * row], picture.image.pixels[..top * row]);
    }

    #[test]
    fn spaces_keep_the_width_of_the_text_font() {
        // With a generic family, spaces came from the wide emoji font.
        let mut fonts = Fonts::new();
        let sans = look(Skin::Graphite);
        let buffer = fonts.layout(&sans, &[("a a", false)], 28.0, sans.weight, Some(900.0));
        let run = buffer.layout_runs().next().unwrap();
        assert_eq!(run.glyphs.len(), 3);
        assert!(run.glyphs[1].w < run.glyphs[0].w);
        // All letters of the other font are equally wide.
        let mono = look(Skin::Terminal);
        let buffer = fonts.layout(&mono, &[("i m", false)], 28.0, mono.weight, Some(900.0));
        let run = buffer.layout_runs().next().unwrap();
        assert!(run.glyphs.iter().all(|glyph| glyph.w == run.glyphs[0].w));
    }

    /// Shows the overlay for a few seconds: `cargo test -- --ignored overlay_on`.
    #[test]
    #[ignore = "needs a desktop session with Xwayland"]
    fn overlay_on_a_real_desktop() {
        let config = Config {
            overlay_color: Some(0x001a_5fb4),
            recording_opacity: 30,
            ..Config::default()
        };
        // Something like syllables, for 0.1 seconds.
        let sound = |loud: f32| -> Vec<f32> {
            let at = |index: i32| index as f32 / 1600.0;
            let wave = |at: f32| (at * 90.0).sin() * (at * std::f32::consts::PI).sin();
            (0..1600).map(|index| loud * wave(at(index))).collect()
        };
        let overlay = Overlay::new(&config).unwrap();
        overlay.set_recording(true);
        for (number, (text, typed)) in [
            ("▏", None),
            ("Hello▏", None),
            (
                "Hello, this is a longer live transcript that wraps. Grüße 🦜▏",
                None,
            ),
            (
                "Hello, this is a longer live transcript that wraps. Grüße 🦜 Zellij▏",
                Some("Zellij"),
            ),
            (
                "Hello, this is a longer live transcript that wraps. Grüße 🦜 Zellij is▏",
                Some("Zellij"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let typing = number == 3;
            overlay.set_text(text, &typed_part(text, typed), typing);
            for step in 0..15 {
                let loud = !typing && number > 0;
                overlay.set_progress(&sound(if loud { 0.3 } else { 0.0 }), step / 10, None);
                thread::sleep(Duration::from_millis(100));
            }
        }
        overlay.set_recording(false);
        overlay.set_text("late", &[], false);
        thread::sleep(Duration::from_millis(1500));
        // Only the status bar, and nothing left from before.
        overlay.configure(&Config {
            overlay_text: false,
            ..config.clone()
        });
        overlay.set_recording(true);
        overlay.set_text("hidden▏", &[], false);
        for _ in 0..15 {
            overlay.set_progress(&sound(0.3), 61, None);
            thread::sleep(Duration::from_millis(100));
        }
        overlay.set_recording(false);
        // Without the graph.
        overlay.configure(&Config {
            overlay_graph: false,
            ..config
        });
        overlay.set_recording(true);
        overlay.set_text("No graph▏", &[], false);
        for _ in 0..15 {
            overlay.set_progress(&sound(0.3), 5, None);
            thread::sleep(Duration::from_millis(100));
        }
        overlay.set_recording(false);
        // Every skin.
        for skin in SKINS {
            overlay.configure(&Config {
                skin,
                skin_opacity: 90,
                ..Config::default()
            });
            overlay.set_recording(true);
            let text = "Hello Zellij, in another skin▏";
            overlay.set_text(text, &typed_part(text, Some("Zellij")), false);
            for _ in 0..15 {
                overlay.set_progress(&sound(0.3), 5, None);
                thread::sleep(Duration::from_millis(100));
            }
            overlay.set_recording(false);
        }
        // The panel for the look, and a recording that closes it.
        let (events, _incoming) = mpsc::channel();
        overlay.show_appearance(Some(events));
        thread::sleep(Duration::from_millis(1500));
        overlay.show_appearance(None);
        overlay.prepare();
        overlay.set_recording(true);
        overlay.set_text("After the panel▏", &[], false);
        thread::sleep(Duration::from_millis(1500));
        overlay.set_recording(false);
        thread::sleep(Duration::from_millis(500));
    }
}
