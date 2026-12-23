//! Shared by the desktop test and the measuring tool: a backdrop with known
//! pixels, and care for whatever the user has on the clipboard.
#![allow(dead_code)]

use std::sync::mpsc;
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub const CF_DIBV5: u32 = 17;
/// Formats whose handle is a GDI object, not memory that can be copied.
/// Windows rebuilds the bitmap ones from the DIB formats.
const NOT_MEMORY: [u32; 4] = [2, 3, 9, 14];

pub fn screen() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) }
}

/// Colour the backdrop shows at a screen position. Neighbours always differ,
/// so an image shifted by one pixel cannot pass for a correct one.
pub fn pattern(x: i32, y: i32) -> u32 {
    let (x, y) = (x as u32, y as u32);
    (x & 0xFF) << 16 | (y & 0xFF) << 8 | (x >> 8 & 0xF) << 4 | (y >> 8 & 0xF)
}

/// Polls until `check` gives a value or the time is up.
pub fn wait_for<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(value) = check() {
            return Some(value);
        }
        if start.elapsed() > limit {
            return None;
        }
        sleep(Duration::from_millis(5));
    }
}

pub fn visible_window(class: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(class, None).ok().filter(|&h| IsWindowVisible(h).as_bool()) }
}

/// Windows covering the desktop with the pattern, closed on drop.
pub struct Backdrop {
    pub window: HWND,
    thread: Option<JoinHandle<()>>,
}

impl Backdrop {
    /// `inner` adds a smaller window in front, to be picked in window mode.
    pub fn show(topmost: bool, inner: Option<RECT>) -> Self {
        let (send, receive) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let class = w!("SnipTestBackdrop");
            let instance = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(backdrop_proc),
                hInstance: instance,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
                ..Default::default()
            });
            let level = if topmost { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) };
            let make = |r: RECT, owner: Option<HWND>| {
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let style = WS_POPUP | WS_VISIBLE;
                let made = CreateWindowExW(
                    WS_EX_TOOLWINDOW | level, class, w!("backdrop"), style, r.left, r.top, w, h, owner, None,
                    Some(instance), None,
                );
                made.unwrap()
            };
            let (w, h) = screen();
            let main = make(RECT { left: 0, top: 0, right: w, bottom: h }, None);
            // Before the inner window exists: this raises the big one.
            let _ = SetForegroundWindow(main);
            if !topmost {
                // Windows may refuse the line above. Passing through the
                // topmost level puts it in front of all normal windows.
                for level in [HWND_TOPMOST, HWND_NOTOPMOST] {
                    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    SetWindowPos(main, Some(level), 0, 0, 0, 0, keep).unwrap();
                }
            }
            if let Some(r) = inner {
                // Keep the target above the backdrop when Windows restores focus.
                make(r, Some(main));
            }
            send.send(main.0 as usize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        let window = HWND(receive.recv().unwrap() as _);
        // A busy computer can take a while to bring the first paint to the
        // screen, and a snip taken before that would show something else.
        let (w, h) = screen();
        let shown = || unsafe {
            let dc = GetDC(None);
            // The taskbar stays in front of a backdrop that is not topmost.
            let bottom = if topmost { h - 1 } else { h / 2 };
            let points = [(0, 0), (w - 1, 0), (w / 2, h / 2), (0, bottom), (w - 1, bottom)];
            let all = points.iter().all(|&(x, y)| GetPixel(dc, x, y).0.swap_bytes() >> 8 == pattern(x, y));
            ReleaseDC(None, dc);
            all.then_some(())
        };
        wait_for(Duration::from_secs(10), shown).expect("something covers the test pattern");
        sleep(Duration::from_millis(400));
        Self { window, thread: Some(thread) }
    }
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn backdrop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let px: Vec<u32> = (0..h).flat_map(|y| (0..w).map(move |x| pattern(r.left + x, r.top + y))).collect();
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                SetDIBitsToDevice(
                    dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, px.as_ptr().cast(), &info, DIB_RGB_COLORS,
                );
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn open_clipboard(owner: Option<HWND>) -> bool {
    wait_for(Duration::from_secs(2), || unsafe { OpenClipboard(owner).ok() }).is_some()
}

fn memory(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = HGLOBAL(GetClipboardData(format).ok()?.0);
        let data = GlobalLock(handle).cast::<u8>();
        if data.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(data, GlobalSize(handle)).to_vec();
        let _ = GlobalUnlock(handle);
        Some(bytes)
    }
}

/// Puts the user's clipboard back on drop. Contents are never printed.
pub struct SavedClipboard(Vec<(u32, Vec<u8>)>);

impl SavedClipboard {
    pub fn take() -> Self {
        let mut saved = Vec::new();
        assert!(open_clipboard(None), "the clipboard is held by another program");
        unsafe {
            let mut format = EnumClipboardFormats(0);
            while format != 0 {
                if !NOT_MEMORY.contains(&format) {
                    saved.extend(memory(format).map(|bytes| (format, bytes)));
                }
                format = EnumClipboardFormats(format);
            }
            let _ = CloseClipboard();
        }
        Self(saved)
    }
}

impl Drop for SavedClipboard {
    fn drop(&mut self) {
        unsafe {
            // SetClipboardData needs a window that owns the clipboard.
            let owner = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None,
            );
            let Ok(owner) = owner else { return };
            if open_clipboard(Some(owner)) {
                let _ = EmptyClipboard();
                for (format, bytes) in &self.0 {
                    if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                        GlobalLock(handle).cast::<u8>().copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                        let _ = GlobalUnlock(handle);
                        let _ = SetClipboardData(*format, Some(HANDLE(handle.0)));
                    }
                }
                let _ = CloseClipboard();
            }
            let _ = DestroyWindow(owner);
        }
    }
}

/// Image on the clipboard: width, height, pixels with alpha, top row first.
pub fn clipboard_image() -> Option<(i32, i32, Vec<u32>)> {
    if !open_clipboard(None) {
        return None;
    }
    let bytes = memory(CF_DIBV5);
    let _ = unsafe { CloseClipboard() };
    let bytes = bytes?;
    let number = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let (header, w, h) = (number(0) as usize, number(4), number(8));
    let count = (w * h.abs()) as usize;
    // Windows puts three extra colour masks behind the header when it makes
    // this format from another one.
    let extra = if number(16) == 3 && bytes.len() >= header + 12 + count * 4 { 12 } else { 0 };
    let start = header + extra;
    let px = bytes[start..start + count * 4].chunks_exact(4).map(|p| u32::from_le_bytes(p.try_into().unwrap()));
    let mut px: Vec<u32> = px.collect();
    if h > 0 {
        px = px.chunks_exact(w as usize).rev().flatten().copied().collect();
    }
    Some((w, h.abs(), px))
}
