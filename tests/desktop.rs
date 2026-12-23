//! End-to-end check on the real desktop. It covers the screen for some seconds
//! and uses the clipboard (restored afterwards), so it only runs on request:
//!
//!     cargo test --test desktop -- --ignored
//!
//! Input goes to the overlay as window messages; the real mouse stays free.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::null_mut;
use std::time::Duration;

use common::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::GdiPlus as gp;
use windows::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const LIMIT: Duration = Duration::from_secs(10);
const INNER: RECT = RECT { left: 300, top: 250, right: 700, bottom: 550 };

/// Stands in for the user's Screenshots folder.
fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("snip-desktop-{}", std::process::id()))
}

fn load_png(path: &Path) -> (i32, i32, Vec<u32>) {
    unsafe {
        let (mut bitmap, mut w, mut h) = (null_mut(), 0, 0);
        assert_eq!(gp::GdipCreateBitmapFromFile(&HSTRING::from(path), &mut bitmap), gp::Ok);
        gp::GdipGetImageWidth(bitmap.cast(), &mut w);
        gp::GdipGetImageHeight(bitmap.cast(), &mut h);
        let (w, h) = (w as i32, h as i32);
        let pixel = |i: i32| {
            let mut argb = 0;
            gp::GdipBitmapGetPixel(bitmap, i % w, i / w, &mut argb);
            argb
        };
        let px = (0..w * h).map(pixel).collect();
        gp::GdipDisposeImage(bitmap.cast());
        (w, h, px)
    }
}

struct Snip(Child);

impl Snip {
    fn start(mode: &str) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_snip"));
        Self(command.args(["--snip", mode]).env("SNIP_FOLDER", folder()).spawn().unwrap())
    }

    fn overlay(&self) -> HWND {
        wait_for(LIMIT, || visible_window(w!("SnipOverlay"))).expect("overlay did not open")
    }

    fn press(&self, key: VIRTUAL_KEY) {
        unsafe { PostMessageW(Some(self.overlay()), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(0)).unwrap() };
    }

    /// Presses at the first point, moves through the rest and lets go.
    fn drag(&self, path: &[(i32, i32)]) {
        let overlay = self.overlay();
        let post = |msg, (x, y): (i32, i32)| unsafe {
            PostMessageW(Some(overlay), msg, WPARAM(0), LPARAM((y << 16 | x & 0xFFFF) as isize)).unwrap();
        };
        post(WM_LBUTTONDOWN, path[0]);
        path[1..].iter().for_each(|&p| post(WM_MOUSEMOVE, p));
        post(WM_LBUTTONUP, path[path.len() - 1]);
    }

    /// Waits for the copied image, then closes the editor at once. The snip
    /// must have been saved as well, complete and identical.
    fn finish(self, before: u32) -> (i32, i32, Vec<u32>) {
        let editor = wait_for(LIMIT, || visible_window(w!("SnipMain"))).expect("editor did not open");
        self.verify(editor, before)
    }

    fn verify(mut self, editor: HWND, before: u32) -> (i32, i32, Vec<u32>) {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(editor, Some(&mut pid)) };
        assert_eq!(pid, self.0.id());
        assert_ne!(unsafe { GetClipboardSequenceNumber() }, before, "nothing was copied");
        let image = clipboard_image().expect("no bitmap on the clipboard");
        unsafe { PostMessageW(Some(editor), WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
        self.expect_exit();
        let saved: Vec<_> = std::fs::read_dir(folder()).unwrap().map(|f| f.unwrap().path()).collect();
        let [file] = saved.as_slice() else { panic!("expected one saved snip: {saved:?}") };
        let name = file.file_name().unwrap().to_string_lossy();
        // Screenshot 2026-12-21 190849.png
        assert!(name.starts_with("Screenshot 20") && name.len() == 32 && name.ends_with(".png"), "{name}");
        assert!(load_png(file) == image, "the saved file differs from the clipboard");
        std::fs::remove_file(file).unwrap();
        image
    }

    fn expect_exit(&mut self) {
        let status = wait_for(LIMIT, || self.0.try_wait().unwrap()).expect("snip did not exit");
        assert!(status.success(), "{status}");
    }
}

impl Drop for Snip {
    fn drop(&mut self) {
        // Only matters when an assertion failed half-way.
        let _ = self.0.kill();
    }
}

#[track_caller]
fn assert_shows(image: &(i32, i32, Vec<u32>), left: i32, top: i32, w: i32, h: i32) {
    assert_eq!((image.0, image.1), (w, h), "size");
    let wrong: Vec<_> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| {
        image.2[(y * w + x) as usize] != 0xFF00_0000 | pattern(left + x, top + y)
    }).collect();
    if let Some(&(x, y)) = wrong.first() {
        let got = image.2[(y * w + x) as usize];
        panic!("{} pixels differ from the screen, the first at {x},{y}: {got:08X}", wrong.len());
    }
}

#[test]
#[ignore = "takes over the screen for some seconds"]
fn every_mode_copies_exactly_what_was_on_screen() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).unwrap() };
    assert!(unsafe { FindWindowW(w!("SnipMain"), None) }.is_err(), "close Snip before running this test");
    let input = gp::GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    assert_eq!(unsafe { gp::GdiplusStartup(&mut 0, &input, null_mut()) }, gp::Ok);
    std::fs::create_dir(folder()).unwrap();
    let _clipboard = SavedClipboard::take();
    let _backdrop = Backdrop::show(true, Some(INNER));
    let sequence = || unsafe { GetClipboardSequenceNumber() };
    let (w, h) = screen();

    // Global shortcuts copy and save without showing the resident editor.
    let before = sequence();
    let snip = Snip(Command::new(env!("CARGO_BIN_EXE_snip"))
        .arg("--background").env("SNIP_FOLDER", folder()).spawn().unwrap());
    let editor = wait_for(LIMIT, || unsafe { FindWindowW(w!("SnipMain"), None).ok() }).unwrap();
    unsafe { PostMessageW(Some(editor), WM_HOTKEY, WPARAM(1), LPARAM(0)).unwrap() };
    snip.drag(&[(123, 217), (640, 480)]);
    wait_for(LIMIT, || std::fs::read_dir(folder()).unwrap().next()).expect("no saved snip").unwrap();
    // Synchronize with the UI thread after the capture handler has returned.
    unsafe { SendMessageW(editor, WM_NULL, None, None) };
    assert!(!unsafe { IsWindowVisible(editor) }.as_bool(), "hotkey opened the editor");
    assert_shows(&snip.verify(editor, before), 123, 217, 517, 263);

    // Rectangle, dragged from bottom right to top left. Snipping Tool gives
    // exactly this size and position for the same drag.
    let before = sequence();
    let snip = Snip::start("rectangle");
    snip.drag(&[(640, 480), (500, 400), (123, 217)]);
    assert_shows(&snip.finish(before), 123, 217, 517, 263);

    // The last row and column are out of reach, again as in Snipping Tool.
    let before = sequence();
    let snip = Snip::start("rectangle");
    snip.drag(&[(0, 0), (w - 1, h - 1)]);
    assert_shows(&snip.finish(before), 0, 0, w - 1, h - 1);

    // A drag past the edge stops at the edge.
    let before = sequence();
    let snip = Snip::start("rectangle");
    snip.drag(&[(0, 0), (w + 50, h + 50)]);
    assert_shows(&snip.finish(before), 0, 0, w, h);

    let before = sequence();
    let mut target = RECT::default();
    unsafe { GetWindowRect(WindowFromPoint(POINT { x: 400, y: 400 }), &mut target).unwrap() };
    assert_eq!(target, INNER, "the window test target is covered");
    let snip = Snip::start("window");
    snip.drag(&[(400, 400), (401, 400)]);
    let (iw, ih) = (INNER.right - INNER.left, INNER.bottom - INNER.top);
    assert_shows(&snip.finish(before), INNER.left, INNER.top, iw, ih);

    let before = sequence();
    assert_shows(&Snip::start("fullscreen").finish(before), 0, 0, w, h);

    // Freeform: a triangle keeps its inside and loses its outside.
    let before = sequence();
    let snip = Snip::start("freeform");
    snip.drag(&[(200, 200), (400, 200), (200, 400)]);
    let (fw, fh, px) = snip.finish(before);
    assert_eq!((fw, fh), (200, 200));
    assert_eq!(px[20 * 200 + 20], 0xFF00_0000 | pattern(220, 220));
    assert_eq!(px[190 * 200 + 190], 0x00FF_FFFF, "transparent white outside");
    let png = unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("PNG"))) };
    assert!(png.is_ok(), "transparent snips are also copied as PNG");

    // Another mode, picked from the list on the bar. Buttons act when the mouse
    // is let go, and with the list open Escape or a click outside only closes
    // the list. Positions are in units of 1/96 inch from the top centre.
    let dpi = unsafe { GetDpiForSystem() } as i32;
    let bar = |x: i32, y: i32| (w / 2 + x * dpi / 96, y * dpi / 96);
    let (button, window_row) = (bar(-24, 31), bar(-24, 68));
    let before = sequence();
    let snip = Snip::start("rectangle");
    snip.drag(&[button, button]);
    snip.press(VK_ESCAPE);
    snip.drag(&[button, button]);
    snip.drag(&[(600, 600), (700, 700)]);
    snip.drag(&[button, button]);
    snip.drag(&[window_row, window_row]);
    snip.drag(&[(400, 400), (401, 400)]);
    assert_shows(&snip.finish(before), INNER.left, INNER.top, iw, ih);

    // Escape leaves without touching the clipboard.
    let before = sequence();
    let mut snip = Snip::start("rectangle");
    snip.press(VK_ESCAPE);
    snip.expect_exit();
    assert_eq!(sequence(), before);
    std::fs::remove_dir(folder()).expect("cancelling saves nothing");
}
