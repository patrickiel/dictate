//! The panel for the look of the overlay. While it is open, the overlay shows a sample:
//! pointing at a choice tries it there, and clicking keeps it.
use super::overlay::{Fonts, Image, Look, line_width};
use crate::{
    app::Event,
    config::{Config, Skin},
    panel::Setting,
};
use cosmic_text::{Color, Weight};
use std::{ops::Range, sync::mpsc};

const DARK_SKINS: [(&str, Skin); 5] = [
    ("Graphite", Skin::Graphite),
    ("Midnight", Skin::Midnight),
    ("Aubergine", Skin::Aubergine),
    ("Terminal", Skin::Terminal),
    ("Contrast", Skin::Contrast),
];
const LIGHT_SKINS: [(&str, Skin); 5] = [
    ("Paper", Skin::Paper),
    ("Mist", Skin::Mist),
    ("Sepia", Skin::Sepia),
    ("Note", Skin::Note),
    ("Blossom", Skin::Blossom),
];
/// Black, red, orange, green, blue, and purple.
const COLORS: [u32; 6] = [0x000000, 0xc01c28, 0xe66100, 0x26a269, 0x1a5fb4, 0x813d9c];
const SWITCHES: [(&str, Setting); 3] = [
    ("Recording overlay", |config| &mut config.visual_feedback),
    ("Show spoken text", |config| &mut config.overlay_text),
    ("Show voice graph", |config| &mut config.overlay_graph),
];

/// The transcript in the sample, and its typed part.
pub const SAMPLE: &str = "What you say appears here. Words you type have their own colour▏";
pub const SAMPLE_TYPED: Range<usize> = 27..41;

// Everything here is measured before scaling.
pub const WIDTH: f32 = 424.0;
pub const HEIGHT: f32 = 542.0;
const EDGE: f32 = 18.0;
const INSIDE: f32 = WIDTH - 2.0 * EDGE;
const TILE_GAP: f32 = 8.0;
const TILE_HEIGHT: f32 = 46.0;
/// Where the sliders and the colours start.
const CONTROLS: f32 = 146.0;
const SLIDER: f32 = 204.0;
/// Above and below the field with all colours.
const FIELD: Range<f32> = 374.0..414.0;
/// A colour is invisible without any opacity, so it is tried with at least this one.
const COLOR_OPACITY: u8 = 20;

/// Left, top, width, and height.
type Area = [f32; 4];
type Point = (f32, f32);

/// What the mouse does, at a place in the panel.
pub enum Mouse {
    Moved(Point),
    Left,
    Pressed(Point),
    Released(Point),
}

impl Mouse {
    pub fn scaled(self, scale: f32) -> Self {
        let scaled = |(x, y): Point| (x * scale, y * scale);
        match self {
            Self::Moved(at) => Self::Moved(scaled(at)),
            Self::Left => Self::Left,
            Self::Pressed(at) => Self::Pressed(scaled(at)),
            Self::Released(at) => Self::Released(scaled(at)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Close,
    Skin(Skin),
    SkinOpacity,
    OverlayOpacity,
    Color(u32),
    /// The field with all colours.
    Field,
    /// An index into `SWITCHES`.
    Switch(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Skin(Skin),
    SkinOpacity(u8),
    OverlayOpacity(u8),
    Color(u32),
    Switch(usize, bool),
}

impl Change {
    fn apply(self, config: &mut Config) {
        match self {
            Self::Skin(skin) => config.skin = skin,
            Self::SkinOpacity(opacity) => config.skin_opacity = opacity,
            Self::OverlayOpacity(opacity) => config.recording_opacity = opacity,
            Self::Color(color) => config.overlay_color = Some(color),
            Self::Switch(index, on) => *SWITCHES[index].1(config) = on,
        }
    }
}

pub struct Panel {
    saved: Config,
    /// Shown, but not saved.
    trying: Option<Change>,
    pointed: Option<Item>,
    /// Where the mouse button went down, if it matters where it goes up.
    pressed: Option<Item>,
    events: mpsc::Sender<Event>,
}

impl Panel {
    pub fn new(saved: Config, events: mpsc::Sender<Event>) -> Self {
        Self {
            saved,
            trying: None,
            pointed: None,
            pressed: None,
            events,
        }
    }

    /// The settings in use, also after a change was refused.
    pub fn set_saved(&mut self, config: Config) {
        self.saved = config;
    }

    pub fn into_saved(self) -> Config {
        self.saved
    }

    /// The settings that the overlay should show now.
    pub fn shown(&self) -> Config {
        let mut config = self.saved.clone();
        if let Some(change) = self.trying {
            // Also if the overlay is off.
            config.visual_feedback = true;
            if matches!(change, Change::Color(_)) {
                config.recording_opacity = config.recording_opacity.max(COLOR_OPACITY);
            }
            change.apply(&mut config);
        }
        config
    }

    /// Returns whether the panel or the overlay looks different now.
    pub fn mouse(&mut self, mouse: Mouse) -> bool {
        let before = (self.trying, self.pointed);
        match mouse {
            Mouse::Moved(at) => self.point(Some(at)),
            Mouse::Left => self.point(None),
            Mouse::Pressed(at) => {
                self.press(at);
                return true;
            }
            Mouse::Released(at) => {
                self.release(at);
                return true;
            }
        }
        before != (self.trying, self.pointed)
    }

    fn point(&mut self, at: Option<Point>) {
        if let Some(item) = self.pressed {
            // A slider follows the mouse, also outside the panel.
            if let Some(at) = at {
                self.trying = self.change(item, at);
            }
            return;
        }
        self.pointed = at.and_then(|at| self.item(at));
        self.trying = match (self.pointed, at) {
            (Some(item @ (Item::Skin(_) | Item::Color(_) | Item::Field)), Some(at)) => {
                self.change(item, at)
            }
            _ => None,
        };
    }

    fn press(&mut self, at: Point) {
        self.pressed = None;
        self.point(Some(at));
        let Some(item) = self.pointed else {
            return;
        };
        match item {
            Item::Close | Item::SkinOpacity | Item::OverlayOpacity | Item::Field => {
                self.pressed = Some(item);
                self.trying = self.change(item, at);
            }
            _ => self.save(self.change(item, at)),
        }
    }

    fn release(&mut self, at: Point) {
        match self.pressed.take() {
            Some(Item::Close) if self.item(at) == Some(Item::Close) => {
                let _ = self.events.send(Event::Appearance(false));
            }
            Some(item) => self.save(self.change(item, at)),
            None => {}
        }
        self.point(Some(at));
    }

    fn save(&mut self, change: Option<Change>) {
        if let Some(change) = change {
            change.apply(&mut self.saved);
            let change = move |config: &mut Config| change.apply(config);
            let _ = self.events.send(Event::Configure(Box::new(change)));
        }
    }

    fn change(&self, item: Item, at: Point) -> Option<Change> {
        let percent = ((at.0 - CONTROLS) / SLIDER * 100.0).round() as u8; // Saturates.
        Some(match item {
            Item::Close => return None,
            Item::Skin(skin) => Change::Skin(skin),
            Item::SkinOpacity => Change::SkinOpacity(percent.min(100)),
            Item::OverlayOpacity => Change::OverlayOpacity(percent.min(100)),
            Item::Color(color) => Change::Color(color),
            Item::Field => Change::Color(color_at(at)),
            Item::Switch(index) => Change::Switch(index, !self.is_on(index)),
        })
    }

    fn is_on(&self, index: usize) -> bool {
        *SWITCHES[index].1(&mut self.saved.clone())
    }

    fn item(&self, (x, y): Point) -> Option<Item> {
        let mut items = self.items().into_iter();
        let inside = |[left, top, width, height]: Area| {
            (left..left + width).contains(&x) && (top..top + height).contains(&y)
        };
        items.find_map(|(item, area)| inside(area).then_some(item))
    }

    /// Everything that can be pointed at.
    fn items(&self) -> Vec<(Item, Area)> {
        let mut items = vec![(Item::Close, [WIDTH - EDGE - 28.0, 16.0, 28.0, 28.0])];
        let width = (INSIDE - 4.0 * TILE_GAP) / 5.0;
        for (top, skins) in [(76.0, DARK_SKINS), (176.0, LIGHT_SKINS)] {
            for (index, (_, skin)) in skins.into_iter().enumerate() {
                let left = EDGE + index as f32 * (width + TILE_GAP);
                items.push((Item::Skin(skin), [left, top, width, 68.0]));
            }
        }
        // A little wider than the sliders, so their ends are easy to reach.
        let slider = |top| [CONTROLS - 10.0, top, SLIDER + 20.0, 28.0];
        items.push((Item::SkinOpacity, slider(254.0)));
        items.push((Item::OverlayOpacity, slider(302.0)));
        let custom = self.saved.overlay_color;
        let custom = custom.filter(|color| !COLORS.contains(color));
        for (index, color) in COLORS.into_iter().chain(custom).enumerate() {
            let left = CONTROLS + index as f32 * 35.0;
            items.push((Item::Color(color), [left, 337.0, 26.0, 26.0]));
        }
        let height = FIELD.end - FIELD.start;
        items.push((Item::Field, [EDGE, FIELD.start, INSIDE, height]));
        for index in 0..SWITCHES.len() {
            let top = 434.0 + index as f32 * 32.0;
            items.push((Item::Switch(index), [EDGE, top, INSIDE, 32.0]));
        }
        items
    }

    pub fn draw(&self, fonts: &mut Fonts, scale: f32) -> Image {
        let (width, height) = ((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
        let mut canvas = Canvas {
            image: Image::clear(width, height),
            fonts,
            look: Look::new(&Config::default()),
            scale,
        };
        canvas.fill([0.0, 0.0, WIDTH, HEIGHT], 16.0, LINE);
        canvas.fill([1.0, 1.0, WIDTH - 2.0, HEIGHT - 2.0], 15.0, BACKGROUND);
        canvas.text("Appearance", 17.0, Weight::BOLD, WHITE, (EDGE, 30.0), 0.0);
        for (text, middle, color) in [
            ("Dark skins", 59.0, GREY),
            ("Light skins", 160.0, GREY),
            ("Skin opacity", 268.0, WHITE),
            ("Overlay opacity", 316.0, WHITE),
            ("Overlay colour", 350.0, WHITE),
        ] {
            canvas.text(text, 14.5, Weight::MEDIUM, color, (EDGE, middle), 0.0);
        }
        for top in [292.0, 425.0] {
            canvas.fill([EDGE, top, INSIDE, 1.0], 0.0, LINE);
        }
        // A slider shows where it is dragged to. Everything else shows what is saved.
        let mut dragged = self.saved.clone();
        if let (Some(_), Some(change)) = (self.pressed, self.trying) {
            change.apply(&mut dragged);
        }
        for (item, area) in self.items() {
            let pointed = self.pointed == Some(item);
            match item {
                Item::Close => canvas.close(area, pointed),
                Item::Skin(skin) => canvas.tile(area, skin, self.saved.skin == skin, pointed),
                Item::SkinOpacity => canvas.slider(area, dragged.skin_opacity, pointed),
                Item::OverlayOpacity => canvas.slider(area, dragged.recording_opacity, pointed),
                Item::Color(color) => {
                    let chosen = self.saved.overlay_color.unwrap_or(0) == color;
                    canvas.color(area, color, chosen, pointed);
                }
                Item::Field => canvas.field(area),
                Item::Switch(index) => canvas.switch(area, index, self.is_on(index), pointed),
            }
        }
        canvas.image
    }
}

/// The colours of the field: all hues from left to right, from light to dark.
fn color_at((x, y): Point) -> u32 {
    let hue = ((x - EDGE) / INSIDE).clamp(0.0, 1.0) * 12.0;
    let down = (y - FIELD.start) / (FIELD.end - FIELD.start);
    let light = 0.9 - 0.8 * down.clamp(0.0, 1.0);
    let strong = 0.85 * light.min(1.0 - light);
    let channel = |offset: f32| {
        let at = (offset + hue) % 12.0;
        let value = light - strong * (at - 3.0).min(9.0 - at).clamp(-1.0, 1.0);
        (value * 255.0).round() as u32
    };
    channel(0.0) << 16 | channel(8.0) << 8 | channel(4.0)
}

const WHITE: Color = Color::rgb(255, 255, 255);
const GREY: Color = Color::rgb(195, 195, 201);
const BACKGROUND: Color = Color::rgb(54, 54, 58);
const LINE: Color = Color::rgb(81, 81, 86);
const BUTTON: Color = Color::rgb(75, 75, 80);
const TRACK: Color = Color::rgb(106, 106, 112);
const ON: Color = Color::rgb(53, 132, 228);

fn rgb(color: u32) -> Color {
    Color::rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn wider([left, top, width, height]: Area, by: f32) -> Area {
    [left - by, top - by, width + 2.0 * by, height + 2.0 * by]
}

/// Draws with sizes before scaling.
struct Canvas<'a> {
    image: Image,
    fonts: &'a mut Fonts,
    /// For the font.
    look: Look,
    scale: f32,
}

impl Canvas<'_> {
    fn fill(&mut self, area: Area, radius: f32, color: Color) {
        self.paint(area, radius, |_| color);
    }

    fn paint(
        &mut self,
        [left, top, width, height]: Area,
        radius: f32,
        color: impl Fn(Point) -> Color,
    ) {
        let pixel = |value: f32| (value * self.scale).round();
        let (left, top) = (pixel(left), pixel(top));
        // Lines never get thinner than a pixel.
        let size = (pixel(width).max(1.0) as u32, pixel(height).max(1.0) as u32);
        let scale = self.scale;
        let color = |x: u32, y: u32| color(((left + x as f32) / scale, (top + y as f32) / scale));
        let at = (left as i32, top as i32);
        self.image.fill(at, size, radius * scale, color);
    }

    /// Draws a text around the given height. `align` is the part of its width that is
    /// left of the given place.
    fn text(&mut self, text: &str, size: f32, weight: Weight, color: Color, at: Point, align: f32) {
        let look = self.look;
        self.parts(&look, &[(text, false)], size, weight, color, (at, align));
    }

    fn parts(
        &mut self,
        look: &Look,
        parts: &[(&str, bool)],
        size: f32,
        weight: Weight,
        color: Color,
        ((x, middle), align): (Point, f32),
    ) {
        let text = (self.fonts).layout(look, parts, size * self.scale, weight, None);
        let left = (x * self.scale - align * line_width(&text)).round();
        let top = middle * self.scale - text.metrics().line_height / 2.0;
        let rows = 0..self.image.height;
        self.fonts
            .draw(&mut self.image, &text, (left, top), rows, color);
    }

    /// A line around what is chosen, or a thin one around what the mouse points at.
    fn ring(&mut self, area: Area, radius: f32, chosen: bool, pointed: bool) {
        let line = match (chosen, pointed) {
            (true, _) => 2.0,
            (_, true) => 1.0,
            _ => return,
        };
        self.fill(wider(area, 2.0 + line), radius + 2.0 + line, WHITE);
        self.fill(wider(area, 2.0), radius + 2.0, BACKGROUND);
    }

    fn close(&mut self, area: Area, pointed: bool) {
        let [left, top, width, height] = area;
        self.fill(area, width / 2.0, if pointed { TRACK } else { BUTTON });
        let middle = (left + width / 2.0, top + height / 2.0);
        self.text("×", 19.0, Weight::MEDIUM, WHITE, middle, 0.5);
    }

    fn tile(&mut self, [left, top, width, _]: Area, skin: Skin, chosen: bool, pointed: bool) {
        let look = Look::new(&Config {
            skin,
            skin_opacity: 100,
            ..Config::default()
        });
        let area = [left, top, width, TILE_HEIGHT];
        let (radius, border) = (look.radius.min(16.0), look.border_width.min(2.0));
        self.ring(area, radius, chosen, pointed);
        self.fill(area, radius, look.border);
        self.fill(
            wider(area, -border),
            (radius - border).max(0.0),
            look.background,
        );
        let center = left + width / 2.0;
        let letters = [("A", false), ("b", true)];
        let at = ((center, top + TILE_HEIGHT / 2.0), 0.5);
        self.parts(&look, &letters, 18.0, look.weight, look.text, at);
        let mut skins = DARK_SKINS.into_iter().chain(LIGHT_SKINS);
        let name = skins.find(|(_, other)| *other == skin);
        let name = name.map_or("", |(name, _)| name);
        let weight = if chosen { Weight::BOLD } else { Weight::MEDIUM };
        self.text(name, 13.0, weight, WHITE, (center, top + 58.0), 0.5);
    }

    fn slider(&mut self, [_, top, _, height]: Area, percent: u8, pointed: bool) {
        let middle = top + height / 2.0;
        let filled = SLIDER * f32::from(percent) / 100.0;
        self.fill([CONTROLS, middle - 2.0, SLIDER, 4.0], 2.0, TRACK);
        self.fill([CONTROLS, middle - 2.0, filled, 4.0], 2.0, WHITE);
        let size = if pointed { 18.0 } else { 16.0 };
        let knob = [
            CONTROLS + filled - size / 2.0,
            middle - size / 2.0,
            size,
            size,
        ];
        self.fill(knob, size / 2.0, WHITE);
        let at = (WIDTH - EDGE, middle);
        self.text(&format!("{percent}%"), 14.5, Weight::MEDIUM, WHITE, at, 1.0);
    }

    fn color(&mut self, area: Area, color: u32, chosen: bool, pointed: bool) {
        self.ring(area, 13.0, chosen, pointed);
        self.fill(area, 13.0, GREY);
        self.fill(wider(area, -1.0), 12.0, rgb(color));
    }

    fn field(&mut self, area: Area) {
        self.paint(area, 6.0, |at| rgb(color_at(at)));
    }

    fn switch(&mut self, [left, top, width, height]: Area, index: usize, on: bool, pointed: bool) {
        let middle = top + height / 2.0;
        let (name, _) = SWITCHES[index];
        self.text(name, 14.5, Weight::MEDIUM, WHITE, (left, middle), 0.0);
        let track = [left + width - 38.0, middle - 11.0, 38.0, 22.0];
        if pointed {
            self.fill(wider(track, 1.5), 12.5, WHITE);
        }
        self.fill(track, 11.0, if on { ON } else { TRACK });
        let knob = track[0] + if on { 19.0 } else { 3.0 };
        self.fill([knob, middle - 8.0, 16.0, 16.0], 8.0, WHITE);
    }
}

/// Something like a voice, from one sample to another, for the line in the overlay.
pub fn sample_voice(samples: Range<usize>) -> Vec<f32> {
    let voice = |index: usize| {
        // It starts over every minute, which keeps the numbers exact.
        let time = (index % 960_000) as f32 / 16_000.0;
        let pitch = std::f32::consts::TAU * (135.0 * time + 2.2 * (time * 5.0).sin());
        let vowel = 0.5 + 0.5 * (time * 7.3).sin();
        let wave = pitch.sin()
            + 0.6 * vowel * (2.0 * pitch).sin()
            + 0.5 * (1.0 - vowel) * (3.0 * pitch).sin()
            + 0.25 * (5.0 * pitch).sin();
        let syllable = 0.35 + 0.65 * (time * 13.0).sin().abs();
        0.16 * wave * syllable
    };
    samples.map(voice).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Desk {
        panel: Panel,
        events: mpsc::Receiver<Event>,
    }

    impl Desk {
        fn new(saved: Config) -> Self {
            let (sender, events) = mpsc::channel();
            let panel = Panel::new(saved, sender);
            Self { panel, events }
        }
        fn middle(&self, item: Item) -> Point {
            let mut items = self.panel.items().into_iter();
            let (_, [left, top, width, height]) = items.find(|(other, _)| *other == item).unwrap();
            (left + width / 2.0, top + height / 2.0)
        }
        fn point(&mut self, item: Item) -> Config {
            self.panel.mouse(Mouse::Moved(self.middle(item)));
            self.panel.shown()
        }
        fn click(&mut self, item: Item) {
            let at = self.middle(item);
            self.panel.mouse(Mouse::Pressed(at));
            self.panel.mouse(Mouse::Released(at));
        }
        /// The settings after what the panel has sent to the app.
        fn sent(&self, mut config: Config) -> Option<Config> {
            let mut events = self.events.try_iter().peekable();
            events.peek()?;
            for event in events {
                match event {
                    Event::Configure(change) => change(&mut config),
                    _ => panic!("not a setting"),
                }
            }
            Some(config)
        }
    }

    #[test]
    fn pointing_tries_a_choice_and_only_a_click_keeps_it() {
        let saved = Config::default();
        for (item, change) in [
            (Item::Skin(Skin::Sepia), Change::Skin(Skin::Sepia)),
            (Item::Color(COLORS[4]), Change::Color(COLORS[4])),
        ] {
            let mut desk = Desk::new(saved.clone());
            let mut expected = saved.clone();
            change.apply(&mut expected);
            let shown = desk.point(item);
            assert_eq!(shown.skin, expected.skin);
            assert_eq!(shown.overlay_color, expected.overlay_color);
            assert_eq!(desk.sent(saved.clone()), None);
            // Away from it, everything is as before.
            assert!(desk.panel.mouse(Mouse::Left));
            assert_eq!(desk.panel.shown(), saved);
            assert!(!desk.panel.mouse(Mouse::Left), "nothing new to draw");
            desk.click(item);
            assert_eq!(desk.sent(saved.clone()), Some(expected.clone()));
            desk.panel.mouse(Mouse::Left);
            assert_eq!(desk.panel.shown(), expected);
        }
    }

    #[test]
    fn a_choice_is_visible_even_if_the_overlay_is_off_or_has_no_tint() {
        let mut desk = Desk::new(Config {
            visual_feedback: false,
            ..Config::default()
        });
        assert!(desk.point(Item::Skin(Skin::Note)).visual_feedback);
        let shown = desk.point(Item::Color(COLORS[1]));
        assert!(shown.visual_feedback && shown.recording_opacity == COLOR_OPACITY);
        desk.panel.mouse(Mouse::Left);
        assert!(!desk.panel.shown().visual_feedback);
        // Trying a colour does not change a higher opacity.
        desk.panel.set_saved(Config {
            recording_opacity: 60,
            ..Config::default()
        });
        assert_eq!(desk.point(Item::Color(COLORS[1])).recording_opacity, 60);
    }

    #[test]
    fn sliders_follow_the_mouse_and_save_once_at_the_end() {
        for (item, value) in [
            (
                Item::SkinOpacity,
                (|config| config.skin_opacity) as fn(Config) -> u8,
            ),
            (Item::OverlayOpacity, |config| config.recording_opacity),
        ] {
            let saved = Config::default();
            let mut desk = Desk::new(saved.clone());
            // Pointing alone moves nothing.
            assert_eq!(desk.point(item), saved);
            let (_, y) = desk.middle(item);
            let at = |percent: f32| (CONTROLS + SLIDER * percent / 100.0, y);
            desk.panel.mouse(Mouse::Pressed(at(30.0)));
            assert_eq!(value(desk.panel.shown()), 30);
            desk.panel.mouse(Mouse::Moved(at(55.0)));
            assert_eq!(value(desk.panel.shown()), 55);
            desk.panel.mouse(Mouse::Left);
            assert_eq!(value(desk.panel.shown()), 55);
            for (percent, limit) in [(-500.0, 0), (900.0, 100)] {
                let (x, y) = at(percent);
                desk.panel.mouse(Mouse::Moved((x, y + 300.0)));
                assert_eq!(value(desk.panel.shown()), limit);
            }
            assert_eq!(desk.sent(saved.clone()), None);
            desk.panel.mouse(Mouse::Released(at(72.0)));
            assert_eq!(desk.events.try_iter().count(), 1);
            assert_eq!(value(desk.panel.shown()), 72);
        }
    }

    #[test]
    fn switches_change_at_once_and_the_button_closes_the_panel() {
        let saved = Config::default();
        let mut desk = Desk::new(saved.clone());
        for index in 0..SWITCHES.len() {
            desk.click(Item::Switch(index));
            assert!(!desk.panel.is_on(index));
            desk.click(Item::Switch(index));
            assert!(desk.panel.is_on(index));
        }
        assert_eq!(desk.sent(saved.clone()), Some(saved));
        let close = desk.middle(Item::Close);
        // Only if the button goes up there, too.
        desk.panel.mouse(Mouse::Pressed(close));
        desk.panel.mouse(Mouse::Released((5.0, 300.0)));
        assert!(desk.events.try_recv().is_err());
        desk.click(Item::Close);
        assert!(matches!(
            desk.events.try_recv(),
            Ok(Event::Appearance(false))
        ));
    }

    #[test]
    fn any_colour_can_be_chosen_and_is_offered_again() {
        let mut desk = Desk::new(Config::default());
        let red = color_at((EDGE, 394.0));
        let green = color_at((EDGE + INSIDE / 3.0, 394.0));
        let blue = color_at((EDGE + INSIDE * 2.0 / 3.0, 394.0));
        for (color, strongest) in [(red, 16), (green, 8), (blue, 0)] {
            for shift in [16, 8, 0] {
                let channel = color >> shift & 255;
                assert_eq!(channel > 200, shift == strongest, "{color:06x}");
            }
        }
        desk.click(Item::Field);
        let config = desk.sent(Config::default()).unwrap();
        let color = config.overlay_color.unwrap();
        assert!(!COLORS.contains(&color));
        let offered = |desk: &Desk, color| {
            let items = desk.panel.items();
            items.iter().any(|(item, _)| *item == Item::Color(color))
        };
        assert!(offered(&desk, color) && !offered(&desk, red));
    }

    #[test]
    fn nothing_overlaps_or_leaves_the_panel() {
        let desk = Desk::new(Config {
            overlay_color: Some(0x123456),
            ..Config::default()
        });
        let items = desk.panel.items();
        assert_eq!(items.len(), 1 + 10 + 2 + 7 + 1 + 3);
        for (index, (item, [left, top, width, height])) in items.iter().enumerate() {
            assert!(*left >= 0.0 && *top >= 0.0, "{item:?}");
            assert!(left + width <= WIDTH && top + height <= HEIGHT, "{item:?}");
            for (other, area) in &items[..index] {
                let apart = left + width <= area[0]
                    || area[0] + area[2] <= *left
                    || top + height <= area[1]
                    || area[1] + area[3] <= *top;
                assert!(apart, "{item:?} {other:?}");
            }
        }
    }

    #[test]
    fn the_sample_marks_its_typed_words() {
        assert_eq!(&SAMPLE[SAMPLE_TYPED], "Words you type");
    }
}
