//! The clipboard, which a paste borrows for a moment.
use super::wide;
use anyhow::{Context, Result, ensure};
use std::{
    io,
    ptr::{copy_nonoverlapping, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    Graphics::Gdi::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits},
    System::{
        DataExchange::*,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
    },
};

const TEXT: u32 = 13;
const ENHANCED_METAFILE: u32 = 14;
/// These keep borrowed contents out of clipboard histories and the cloud.
const PRIVATE: [&str; 3] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
];
/// Larger clipboards are left alone. Pictures count twice, because Windows converts them.
const MAX_BYTES: usize = 128 * 1024 * 1024;
/// How long another app may keep the clipboard open. Giving it back must not fail.
const BUSY_TIME: Duration = Duration::from_millis(300);
const LONG_BUSY_TIME: Duration = Duration::from_secs(3);
/// How long an app may take to start reading the text after the paste keys.
const PASTE_TIME: Duration = Duration::from_secs(3);
/// The text stays this long once something has read it, which may not be the app.
const SETTLE_TIME: Duration = Duration::from_millis(500);

/// The text of a paste, which Windows asks for when something reads it, and who hears of it.
static LENT: Mutex<Option<(Vec<u8>, mpsc::Sender<()>)>> = Mutex::new(None);

/// Hands the lent text over. The window that owns the clipboard calls this on
/// `WM_RENDERFORMAT`.
pub fn render() {
    if let Some((text, reader)) = &*LENT.lock().unwrap() {
        let _ = set(TEXT, text);
        let _ = reader.send(());
    }
}

/// Every format on the clipboard with its data.
type Contents = Vec<(u32, Vec<u8>)>;

/// What was on the clipboard before a paste.
struct Borrowed {
    contents: Contents,
    /// Windows counts the changes of the clipboard.
    sequence: u32,
}

impl Borrowed {
    fn unchanged(&self) -> bool {
        self.sequence == unsafe { GetClipboardSequenceNumber() }
    }
}

#[derive(Clone)]
pub struct Clipboard {
    owner: usize,
    borrowed: Arc<Mutex<Option<Borrowed>>>,
}

impl Clipboard {
    /// The owner is a window of this app.
    pub fn new(owner: HWND) -> Self {
        Self {
            owner: owner as usize,
            borrowed: Arc::default(),
        }
    }

    pub fn copy(&self, text: &str) -> Result<()> {
        // Windows would let this in while a thread restores the clipboard.
        let _borrowed = self.borrowed.lock().unwrap();
        Open::new(self.owner, BUSY_TIME)?.replace(&encode(text), false)
    }

    /// Offers `text` for pasting now, and soon restores the clipboard. The receiver hears
    /// when something reads the text, and ends if nothing does.
    pub fn lend(&self, text: &str) -> Result<mpsc::Receiver<()>> {
        let mut borrowed = self.borrowed.lock().unwrap();
        let clipboard = Open::new(self.owner, BUSY_TIME)?;
        let contents = match borrowed.take() {
            // Not the text of the last paste, which is still there.
            Some(last) if last.unchanged() => last.contents,
            _ => clipboard.read()?,
        };
        let (reader, read) = mpsc::channel();
        *LENT.lock().unwrap() = Some((encode(text).remove(0).1, reader));
        let replaced = clipboard.replace(&Vec::new(), true);
        // No data: Windows asks for it.
        unsafe { SetClipboardData(TEXT, null_mut()) };
        drop(clipboard);
        let sequence = unsafe { GetClipboardSequenceNumber() };
        *borrowed = Some(Borrowed { contents, sequence });
        let clipboard = self.clone();
        let (taker, taken) = mpsc::channel();
        thread::spawn(move || {
            if read.recv_timeout(PASTE_TIME).is_ok() {
                let _ = taker.send(());
                thread::sleep(SETTLE_TIME);
            }
            clipboard.restore(Some(sequence));
        });
        replaced.map(|()| taken)
    }

    /// Restores the clipboard if this paste, or any, still borrows it.
    pub fn restore(&self, paste: Option<u32>) {
        let mut borrowed = self.borrowed.lock().unwrap();
        let due = |borrowed: &mut Borrowed| paste.is_none_or(|paste| paste == borrowed.sequence);
        let Some(borrowed) = borrowed.take_if(due) else {
            return;
        };
        let restored = Open::new(self.owner, LONG_BUSY_TIME).and_then(|clipboard| {
            if borrowed.unchanged() {
                clipboard.replace(&borrowed.contents, true)
            } else {
                Ok(()) // Something else was copied since.
            }
        });
        if let Err(error) = restored {
            eprintln!("Cannot restore the clipboard: {error:#}");
        }
    }
}

fn encode(text: &str) -> Contents {
    let units = wide(text).into_iter();
    vec![(TEXT, units.flat_map(u16::to_ne_bytes).collect())]
}

/// The clipboard, opened: no other app can use it.
struct Open;

impl Open {
    fn new(owner: usize, patience: Duration) -> Result<Self> {
        let started = Instant::now();
        while unsafe { OpenClipboard(owner as HWND) } == 0 {
            let may_wait = started.elapsed() < patience;
            ensure!(may_wait, "The clipboard is in use. Try again.");
            thread::sleep(Duration::from_millis(10));
        }
        Ok(Self)
    }

    fn read(&self) -> Result<Contents> {
        let mut contents = Vec::new();
        let mut room = MAX_BYTES;
        let mut format = 0;
        loop {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return Ok(contents);
            }
            let handle = if restorable(format) {
                unsafe { GetClipboardData(format) }
            } else {
                null_mut()
            };
            if handle.is_null() {
                continue;
            }
            let picture = format == ENHANCED_METAFILE;
            let size = if picture {
                unsafe { GetEnhMetaFileBits(handle, 0, null_mut()) as usize }
            } else {
                unsafe { GlobalSize(handle) }
            };
            room = room
                .checked_sub(size)
                .context("The clipboard is too large to keep")?;
            let mut data = vec![0; size];
            unsafe {
                if picture {
                    GetEnhMetaFileBits(handle, size as u32, data.as_mut_ptr());
                } else {
                    let address = GlobalLock(handle);
                    if address.is_null() {
                        continue;
                    }
                    copy_nonoverlapping(address.cast(), data.as_mut_ptr(), size);
                    GlobalUnlock(handle);
                }
            }
            contents.push((format, data));
        }
    }

    /// Formats that cannot be written are skipped; the others remain usable.
    fn replace(&self, contents: &Contents, private: bool) -> Result<()> {
        let emptied = unsafe { EmptyClipboard() } != 0;
        ensure!(emptied, "Cannot write the clipboard");
        let mut result = Ok(());
        for (format, data) in contents {
            result = result.and(set(*format, data));
        }
        for name in PRIVATE.iter().filter(|_| private) {
            let format = unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) };
            let _ = set(format, &[0; 4]);
        }
        result
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

/// Whether a copy of the data is as good as the original.
fn restorable(format: u32) -> bool {
    match format {
        // Handles of the graphics system, which Windows makes from other formats, and
        // private ones.
        2 | 3 | 9 | 0x80 | 0x82 | 0x83 | 0x8E | 0x200..=0x3FF => false,
        // Two formats refer to an object in the app that copied it.
        0xC000.. => {
            let mut name = [0; 128];
            let length = unsafe { GetClipboardFormatNameW(format, name.as_mut_ptr(), 128) };
            let name = String::from_utf16_lossy(&name[..length as usize]);
            !matches!(name.as_str(), "DataObject" | "Ole Private Data")
        }
        _ => true,
    }
}

fn set(format: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let picture = format == ENHANCED_METAFILE;
        let handle = if picture {
            SetEnhMetaFileBits(data.len() as u32, data.as_ptr())
        } else {
            global(data)?
        };
        if SetClipboardData(format, handle).is_null() {
            let error = io::Error::last_os_error();
            // Windows did not take the data over.
            if picture {
                DeleteEnhMetaFile(handle);
            } else {
                GlobalFree(handle);
            }
            return Err(error).context("Cannot write the clipboard");
        }
        Ok(())
    }
}

/// Copies the data to memory that Windows can take over.
fn global(data: &[u8]) -> Result<HANDLE> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, data.len());
        let address = GlobalLock(memory);
        ensure!(!address.is_null(), "No memory for the clipboard");
        copy_nonoverlapping(data.as_ptr(), address.cast(), data.len());
        GlobalUnlock(memory);
        Ok(memory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use windows_sys::{
        Win32::{
            Foundation::{LPARAM, LRESULT, WPARAM},
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_WNDPROC, HWND_MESSAGE,
                SetWindowLongPtrW, WM_RENDERFORMAT,
            },
        },
        core::w,
    };

    /// The text on the clipboard, and the start of the data in this format.
    fn read(format: u32) -> (String, Option<[u8; 3]>) {
        let contents = Open::new(0, BUSY_TIME).unwrap().read().unwrap();
        let find = |format| contents.iter().find(|(other, _)| *other == format);
        let units = find(TEXT).unwrap().1.as_chunks().0.iter();
        let units = units.map(|unit| u16::from_ne_bytes(*unit));
        let text: Vec<_> = units.take_while(|unit| *unit != 0).collect();
        let data = find(format).map(|(_, data)| data[..3].try_into().unwrap());
        (String::from_utf16(&text).unwrap(), data)
    }

    unsafe extern "system" fn lender(
        window: HWND,
        message: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if message == WM_RENDERFORMAT {
            render();
            return 0;
        }
        unsafe { DefWindowProcW(window, message, wp, lp) }
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn pasting_borrows_the_clipboard_and_gives_it_back() {
        let parent = HWND_MESSAGE;
        let owner = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                parent,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!owner.is_null());
        unsafe { SetWindowLongPtrW(owner, GWLP_WNDPROC, lender as *const () as isize) };
        let clipboard = Clipboard::new(owner);
        let open = || Open::new(clipboard.owner, BUSY_TIME).unwrap();
        let users_own = open().read().unwrap();

        // Every format comes back.
        let format = unsafe { RegisterClipboardFormatW(w!("DictateTestFormat")) };
        let mut contents = encode("before");
        contents.push((format, vec![1, 2, 3]));
        open().replace(&contents, false).unwrap();
        let taken = clipboard.lend("one").unwrap();
        assert!(taken.try_recv().is_err());
        assert_eq!(read(format), ("one".into(), None));
        assert!(taken.recv().is_ok());
        clipboard.lend("two").unwrap();
        assert_eq!(read(format), ("two".into(), None));
        clipboard.restore(None);
        assert_eq!(read(format), ("before".into(), Some([1, 2, 3])));

        // It also does if nothing reads the text.
        assert!(clipboard.lend("unread").unwrap().recv().is_err());
        assert_eq!(read(format), ("before".into(), Some([1, 2, 3])));

        // Something copied meanwhile stays.
        clipboard.lend("three").unwrap();
        clipboard.copy("copied by the user").unwrap();
        clipboard.restore(None);
        assert_eq!(read(format), ("copied by the user".into(), None));

        open().replace(&users_own, true).unwrap();
        unsafe { DestroyWindow(owner) };
    }
}
