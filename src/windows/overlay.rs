//! The recording tint and the live text, drawn over everything. They are two windows,
//! because the text stays opaque at every opacity of the tint. Neither takes input.
use super::{font, set_window_text, swap_color, target, wide, window_text};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, OnceCell},
    mem::{size_of, zeroed},
    ops::Range,
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

const CLASS: PCWSTR = w!("DictateOverlay");
/// Carries a pointer to a `Command`.
const COMMAND: u32 = WM_APP;
/// Longer transcripts show only their end, which bounds the layout work.
const MAX_CHARACTERS: usize = 1200;
/// Leaves room for the outline of the text.
const MARGIN: i32 = 4;
const OUTLINE: i32 = 2;

enum Command<'a> {
    Configure(&'a Config),
    Recording(bool),
    Text(&'a str),
}

/// Draws in a thread of its own, which handles the messages of its windows.
pub struct Overlay(HWND);

impl Overlay {
    pub fn new(config: &Config) -> Result<Self> {
        let (ready, window) = mpsc::channel();
        thread::Builder::new()
            .name("overlay".into())
            .spawn(move || {
                let tint = Drawing::new()
                    .map(|drawing| DRAWING.with(|slot| slot.get_or_init(|| drawing).tint as usize));
                let _ = ready.send(tint);
                unsafe {
                    let mut message = zeroed();
                    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&message);
                    }
                }
            })
            .context("Cannot start the overlay")?;
        let overlay = Self(window.recv()?? as HWND);
        overlay.configure(config);
        Ok(overlay)
    }
    /// Returns when it is done, so text never overtakes the start or end of a recording.
    fn send(&self, command: Command) {
        unsafe { SendMessageW(self.0, COMMAND, 0, &raw const command as LPARAM) };
    }
    /// Nothing here takes long enough to do it ahead.
    pub fn prepare(&self) {}
    pub fn configure(&self, config: &Config) {
        self.send(Command::Configure(config));
    }
    pub fn set_recording(&self, recording: bool) {
        self.send(Command::Recording(recording));
    }
    /// The voice is not shown here yet.
    pub fn hide_voice(&self) {}
    pub fn set_progress(&self, _audio: &[f32], _seconds: u64, _engine: Option<u32>) {}
    /// Texts between recordings are ignored. The typed parts are not coloured here yet.
    pub fn set_text(&self, text: &str, _typed: &[Range<usize>], _typing: bool) {
        self.send(Command::Text(text));
    }
}

thread_local! {
    static DRAWING: OnceCell<Drawing> = const { OnceCell::new() };
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // The first messages arrive while the windows are being created.
    let handle = |drawing: &OnceCell<Drawing>| match (drawing.get(), message) {
        (Some(drawing), COMMAND) => unsafe {
            drawing.apply(&*(lp as *const Command));
            true
        },
        (Some(drawing), WM_PAINT) => unsafe {
            drawing.paint(window);
            true
        },
        // Windows would destroy the window, for example after `taskkill`.
        (_, WM_CLOSE) => true,
        _ => false,
    };
    if DRAWING.with(handle) {
        0
    } else {
        unsafe { DefWindowProcW(window, message, wp, lp) }
    }
}

/// Windows asks to paint in the middle of other calls, so nothing here stays borrowed.
struct Drawing {
    tint: HWND,
    caption: HWND,
    font: Cell<HFONT>,
    color: Cell<COLORREF>,
    shows_text: Cell<bool>,
    recording: Cell<bool>,
}

impl Drawing {
    fn new() -> Result<Self> {
        unsafe {
            // Real pixels, also on monitors with different scaling.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(null());
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..zeroed()
            });
            let window = || {
                let window = CreateWindowExW(
                    // Clicks go through, and the focus stays where it is.
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW
                        | WS_EX_TOPMOST,
                    CLASS,
                    null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                ensure!(!window.is_null(), "Cannot create the overlay");
                // Windows would take the tint for a fullscreen app and hide the taskbar.
                SetPropW(window, w!("NonRudeHWND"), 1usize as HANDLE);
                Ok(window)
            };
            let (tint, caption) = (window()?, window()?);
            // Black is transparent there.
            SetLayeredWindowAttributes(caption, 0, 0, LWA_COLORKEY);
            Ok(Self {
                tint,
                caption,
                font: Cell::new(null_mut()),
                color: Cell::new(0),
                shows_text: Cell::new(false),
                recording: Cell::new(false),
            })
        }
    }

    unsafe fn apply(&self, command: &Command) {
        unsafe {
            match command {
                Command::Configure(config) => {
                    self.shows_text.set(config.overlay_text);
                    let color = config.overlay_color.unwrap_or(0);
                    self.color.set(swap_color(color));
                    let alpha = (u32::from(config.recording_opacity) * 255 + 50) / 100;
                    SetLayeredWindowAttributes(self.tint, 0, alpha as u8, LWA_ALPHA);
                    InvalidateRect(self.tint, null(), 0);
                }
                Command::Recording(true) => self.show(),
                Command::Recording(false) => {
                    self.recording.set(false);
                    ShowWindow(self.caption, SW_HIDE);
                    ShowWindow(self.tint, SW_HIDE);
                }
                Command::Text(text) if self.recording.get() && self.shows_text.get() => {
                    set_window_text(self.caption, self.fitting(text));
                    InvalidateRect(self.caption, null(), 0);
                    let place = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
                    raise(self.caption, [0; 4], place);
                }
                Command::Text(_) => {}
            }
        }
    }

    /// Covers all monitors. The text goes to the one with the window that was focused
    /// when the recording started.
    unsafe fn show(&self) {
        unsafe {
            let desktop = [
                SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN,
                SM_CXVIRTUALSCREEN,
                SM_CYVIRTUALSCREEN,
            ];
            let desktop = desktop.map(|metric| GetSystemMetrics(metric));
            raise(self.tint, desktop, SWP_SHOWWINDOW);
            UpdateWindow(self.tint);

            let monitor = MonitorFromWindow(target(), MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..zeroed()
            };
            GetMonitorInfoW(monitor, &mut info);
            let monitor = info.rcMonitor;
            // There the window learns the scaling of the monitor.
            raise(self.caption, [monitor.left, monitor.top, 1, 1], 0);
            let dpi = GetDpiForWindow(self.caption) as i32;
            let size = 28 * dpi / 96;
            let font = font(size, FW_SEMIBOLD, ANTIALIASED_QUALITY);
            DeleteObject(self.font.replace(font));
            let (width, height) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
            let caption_width = (width * 3 / 4).min(960 * dpi / 96);
            // Room for six lines.
            let caption_height = (size * 8 + 2 * MARGIN).min(height / 2);
            let place = [
                monitor.left + (width - caption_width) / 2,
                monitor.top + (height - caption_height) / 2,
                caption_width,
                caption_height,
            ];
            raise(self.caption, place, 0);
            self.recording.set(true);
        }
    }

    /// The part of the caption that text can fill.
    unsafe fn area(&self) -> RECT {
        unsafe {
            let mut area = zeroed();
            GetClientRect(self.caption, &mut area);
            InflateRect(&mut area, -MARGIN, -MARGIN);
            area
        }
    }

    /// As much of the end of the text as fits, starting with a whole word if possible.
    unsafe fn fitting<'a>(&self, text: &'a str) -> &'a str {
        let starts = text.char_indices().rev().take(MAX_CHARACTERS);
        let starts: Vec<_> = starts.map(|(start, _)| start).collect();
        let count = unsafe {
            let area = self.area();
            let dc = GetDC(self.caption);
            let font = SelectObject(dc, self.font.get());
            let count = starts.partition_point(|&start| {
                let mut needed = area;
                draw(dc, &text[start..], &mut needed, DT_CALCRECT);
                needed.right <= area.right && needed.bottom <= area.bottom
            });
            SelectObject(dc, font);
            ReleaseDC(self.caption, dc);
            count
        };
        let Some(&start) = starts[..count].last() else {
            return "";
        };
        let (before, end) = text.split_at(start);
        match end.split_once(' ') {
            Some((_, words)) if !before.is_empty() && !before.ends_with(' ') => words,
            _ => end,
        }
    }

    unsafe fn paint(&self, window: HWND) {
        unsafe {
            let mut paint = zeroed();
            let dc = BeginPaint(window, &mut paint);
            let caption = window == self.caption;
            SetDCBrushColor(dc, if caption { 0 } else { self.color.get() });
            FillRect(dc, &paint.rcPaint, GetStockObject(DC_BRUSH));
            if caption {
                let text = window_text(window);
                let font = SelectObject(dc, self.font.get());
                SetBkMode(dc, TRANSPARENT as i32);
                let mut area = self.area();
                let mut needed = area;
                draw(dc, &text, &mut needed, DT_CALCRECT);
                area.top += (area.bottom - needed.bottom) / 2;
                // Almost black, because black is transparent. This outline keeps the
                // white text readable on bright windows.
                let outline = (0..9).map(|index| (index % 3 - 1, index / 3 - 1, 0x0001_0101));
                for (x, y, color) in outline.chain([(0, 0, 0x00ff_ffff)]) {
                    let mut place = area;
                    OffsetRect(&mut place, x * OUTLINE, y * OUTLINE);
                    SetTextColor(dc, color);
                    draw(dc, &text, &mut place, 0);
                }
                SelectObject(dc, font);
            }
            EndPaint(window, &paint);
        }
    }
}

/// Puts a window in front of all others: position, then size.
unsafe fn raise(window: HWND, [x, y, width, height]: [i32; 4], flags: SET_WINDOW_POS_FLAGS) {
    let flags = SWP_NOACTIVATE | flags;
    unsafe { SetWindowPos(window, HWND_TOPMOST, x, y, width, height, flags) };
}

/// Draws centred text. With `DT_CALCRECT` it only learns which area the text needs, which
/// is wider than the given one if a word is.
unsafe fn draw(dc: HDC, text: &str, area: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    let flags = DT_CENTER | DT_WORDBREAK | DT_NOPREFIX | flags;
    unsafe { DrawTextW(dc, wide(text).as_ptr(), -1, area, flags) };
}

#[cfg(test)]
mod tests {
    use super::{super::TARGET, *};
    use std::sync::atomic::Ordering;

    fn visible(window: HWND) -> bool {
        unsafe { IsWindowVisible(window) != 0 }
    }
    fn place(window: HWND) -> RECT {
        unsafe {
            let mut place = zeroed();
            GetWindowRect(window, &mut place);
            place
        }
    }

    #[test]
    #[ignore = "needs an interactive desktop"]
    fn overlay_on_a_real_desktop() {
        // The overlay counts real pixels, too.
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let focused = unsafe { GetForegroundWindow() };
        TARGET.store(focused, Ordering::Relaxed);
        let mut config = Config {
            recording_opacity: 7,
            ..Config::default()
        };
        let overlay = Overlay::new(&config).unwrap();
        let tint = overlay.0;
        let next = |window| unsafe { FindWindowExW(null_mut(), window, CLASS, null()) };
        let caption = match next(null_mut()) {
            first if first == tint => next(tint),
            first => first,
        };
        overlay.set_text("between recordings", &[], false);
        assert!(!visible(tint) && !visible(caption));

        overlay.set_recording(true);
        assert!(visible(tint) && !visible(caption));
        let mut alpha = 0;
        unsafe { GetLayeredWindowAttributes(tint, null_mut(), &mut alpha, null_mut()) };
        assert_eq!(alpha, 18);
        let metric = |metric| unsafe { GetSystemMetrics(metric) };
        let all = place(tint);
        assert_eq!(all.left, metric(SM_XVIRTUALSCREEN));
        assert_eq!(all.top, metric(SM_YVIRTUALSCREEN));
        assert_eq!(all.right - all.left, metric(SM_CXVIRTUALSCREEN));
        assert_eq!(all.bottom - all.top, metric(SM_CYVIRTUALSCREEN));

        let long = "A long transcript that wraps. ".repeat(80) + "latest words▏";
        let endless = "🦜".repeat(1500) + "終";
        for (text, start) in [
            ("Hello & Grüße 🦜▏", "Hello"),
            (&long, "A long transcript"),
            (&endless, "🦜🦜"),
        ] {
            overlay.set_text(text, &[], false);
            assert!(visible(caption));
            let shown = window_text(caption);
            assert!(text.ends_with(&shown), "{shown}");
            assert_eq!(shown == text, text.len() < 100, "{shown}");
            // Long texts start with any whole word.
            assert!(shown.starts_with(start) || text == long, "{shown}");
            assert!(text == endless || !shown.starts_with(' '), "{shown}");
        }
        let monitor = unsafe { MonitorFromWindow(focused, MONITOR_DEFAULTTOPRIMARY) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..unsafe { zeroed() }
        };
        unsafe { GetMonitorInfoW(monitor, &mut info) };
        let (monitor, caption_place) = (info.rcMonitor, place(caption));
        let middle = |place: RECT| {
            let (x, y) = (place.left + place.right, place.top + place.bottom);
            POINT { x: x / 2, y: y / 2 }
        };
        let (point, expected) = (middle(caption_place), middle(monitor));
        assert!((point.x - expected.x).abs() <= 1 && (point.y - expected.y).abs() <= 1);
        // Clicks and the focus stay with the other apps.
        let below = unsafe { WindowFromPoint(point) };
        assert!(below != tint && below != caption);
        assert_eq!(unsafe { GetForegroundWindow() }, focused);

        overlay.set_recording(false);
        overlay.set_text("too late", &[], false);
        assert!(!visible(tint) && !visible(caption));

        config.overlay_text = false;
        overlay.configure(&config);
        overlay.set_recording(true);
        overlay.set_text("not wanted", &[], false);
        assert!(visible(tint) && !visible(caption));
        overlay.set_recording(false);
    }
}
