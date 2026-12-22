//! Times Snip against Windows Snipping Tool from the outside, the same way for
//! both: trigger, then watch the screen or the clipboard.
//!
//!     cargo build --release
//!     cargo run --example measure -- <hotkey|cold|window|copy> [runs] [rest]
//!
//! `rest` is the pause in seconds after each pair of runs, 0 by default.
//!
//! It takes over mouse, keyboard and screen while it runs. It refuses to start
//! when either program is already open, because it ends them between runs.
//! `copy` makes Snipping Tool save its test snips in the Screenshots folder.

#[path = "../tests/common/mod.rs"]
mod common;

use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const PROCESSES: [&str; 2] = ["snip.exe", "SnippingTool.exe"];
const CF_DIB: u32 = 8;
const LIMIT: Duration = Duration::from_secs(30);

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn pause(milliseconds: u64) {
    sleep(Duration::from_millis(milliseconds));
}

fn is_running(process: &str) -> bool {
    let filter = format!("IMAGENAME eq {process}");
    let out = Command::new("tasklist").args(["/NH", "/FO", "CSV", "/FI", &filter]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).to_lowercase().contains(&process.to_lowercase())
}

fn end(process: &str) {
    let quiet = || Stdio::null();
    let _ = Command::new("taskkill").args(["/F", "/IM", process]).stdout(quiet()).stderr(quiet()).status();
}

fn key(code: VIRTUAL_KEY, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    let ki = KEYBDINPUT { wVk: code, dwFlags: flags, ..Default::default() };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn button(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } }
}

fn send(inputs: &[INPUT]) {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "Windows blocked the simulated input");
}

fn chord(keys: &[VIRTUAL_KEY]) {
    let down = keys.iter().map(|&k| key(k, false));
    let up = keys.iter().rev().map(|&k| key(k, true));
    send(&down.chain(up).collect::<Vec<_>>());
}

fn move_to(x: i32, y: i32) {
    let _ = unsafe { SetCursorPos(x, y) };
}

/// Width of the strip that is watched, in pixels.
const STRIP: i32 = 16;

/// Reads a full-height strip through the middle of the screen. It crosses the
/// toolbar of both overlays and any centred window. One read waits for one
/// display refresh, so a single strip is as precise as this can get.
struct Probe {
    dc: HDC,
    bits: *const u32,
    left: i32,
    height: i32,
}

impl Probe {
    fn new() -> Self {
        let (width, height) = screen();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: STRIP,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let dc = CreateCompatibleDC(None);
            SelectObject(dc, bitmap.into());
            Self { dc, bits: bits.cast(), left: (width - STRIP) / 2, height }
        }
    }

    fn sample(&self) -> Vec<u32> {
        unsafe {
            let from = GetDC(None);
            BitBlt(self.dc, 0, 0, STRIP, self.height, Some(from), self.left, 0, SRCCOPY).unwrap();
            ReleaseDC(None, from);
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(self.bits, (STRIP * self.height) as usize);
            px.iter().map(|p| p & 0x00FF_FFFF).collect()
        }
    }

    fn shows_backdrop(&self) -> bool {
        let expected = (0..self.height).flat_map(|y| (0..STRIP).map(move |x| pattern(self.left + x, y)));
        self.sample().into_iter().eq(expected)
    }

    /// Time until anything appears, and until the picture stops changing.
    fn watch(&self, start: Instant, before: &[u32]) -> Option<(f64, f64)> {
        let mut last = loop {
            let now = self.sample();
            if now != before {
                break now;
            }
            if start.elapsed() > LIMIT {
                return None;
            }
        };
        let first = start.elapsed();
        let mut settled = first;
        while start.elapsed() - settled < Duration::from_millis(600) && start.elapsed() < LIMIT {
            let now = self.sample();
            if now != last {
                settled = start.elapsed();
                last = now;
            }
        }
        Some((ms(first), ms(settled)))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum App {
    Snip,
    Microsoft,
}

fn open(target: &str, arguments: &str) {
    let result =
        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), &HSTRING::from(arguments), None, SW_SHOW) };
    assert!(result.0 as usize > 32, "could not start {target}");
}

fn snip_exe() -> String {
    let path = std::env::current_dir().unwrap().join("target\\release\\snip.exe");
    assert!(path.exists(), "run `cargo build --release` first");
    path.display().to_string()
}

fn open_overlay(app: App) {
    match app {
        App::Snip => open(&snip_exe(), "--snip"),
        App::Microsoft => open("ms-screenclip:", ""),
    }
}

fn press_hotkey(app: App) {
    match app {
        App::Snip => chord(&[VK_MENU, VK_SHIFT, VK_S]),
        App::Microsoft => chord(&[VK_LWIN, VK_SHIFT, VK_S]),
    }
}

/// Class and place of a window. Titles can be private, so they stay out.
fn describe(hwnd: HWND) -> String {
    let (mut class, mut r) = ([0u16; 128], RECT::default());
    unsafe {
        let length = GetClassNameW(hwnd, &mut class) as usize;
        let _ = GetWindowRect(hwnd, &mut r);
        let class = String::from_utf16_lossy(&class[..length]);
        format!("{class} at {},{} to {},{}, visible {}", r.left, r.top, r.right, r.bottom, IsWindowVisible(hwnd).as_bool())
    }
}

/// First window at a point that can really be seen. `WindowFromPoint` also
/// reports cloaked ones, such as the overlay Snipping Tool keeps for reuse.
fn window_at(at: POINT) -> HWND {
    unsafe {
        let mut next = GetTopWindow(None);
        while let Ok(hwnd) = next {
            let (mut cloaked, mut r) = (0u32, RECT::default());
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            let _ = GetWindowRect(hwnd, &mut r);
            let passive = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
            let inside = (r.left..r.right).contains(&at.x) && (r.top..r.bottom).contains(&at.y);
            if inside && cloaked == 0 && !passive && IsWindowVisible(hwnd).as_bool() {
                return hwnd;
            }
            next = GetWindow(hwnd, GW_HWNDNEXT);
        }
        HWND::default()
    }
}

/// Clicks the backdrop. Whoever got the last input may bring windows to the
/// front, and stray keys then land on the backdrop.
fn focus_backdrop(backdrop: &Backdrop) {
    let (w, h) = screen();
    let at = POINT { x: w / 2, y: h * 9 / 10 };
    // Never click into a window of the user.
    let clear = wait_for(LIMIT, || (window_at(at) == backdrop.window).then_some(()));
    assert!(clear.is_some(), "{} covers the backdrop; nothing was clicked", describe(window_at(at)));
    move_to(at.x, at.y);
    send(&[button(MOUSEEVENTF_LEFTDOWN), button(MOUSEEVENTF_LEFTUP)]);
    pause(150);
}

fn dismiss(probe: &Probe) {
    for _ in 0..5 {
        chord(&[VK_ESCAPE]);
        if wait_for(Duration::from_millis(1500), || probe.shows_backdrop().then_some(())).is_some() {
            return;
        }
    }
    panic!("the overlay did not close");
}

/// Trigger to picture on screen, for an overlay or a window.
fn time_screen(backdrop: &Backdrop, probe: &Probe, app: App, trigger: impl Fn(App)) -> Option<(f64, f64)> {
    focus_backdrop(backdrop);
    let clean = wait_for(LIMIT, || probe.shows_backdrop().then_some(()));
    assert!(clean.is_some(), "something else is covering the backdrop");
    let before = probe.sample();
    let start = Instant::now();
    trigger(app);
    let times = probe.watch(start, &before);
    if times.is_none() {
        let found = unsafe { FindWindowW(None, w!("Snipping Tool")) };
        eprintln!("nothing on screen after {LIMIT:?}; window: {}", found.map_or("none".into(), describe));
    }
    times
}

/// Mouse release to an image another program can read.
fn time_copy(backdrop: &Backdrop, probe: &Probe, app: App) -> Option<f64> {
    // Returns once the overlay is open and has stopped moving.
    time_screen(backdrop, probe, app, press_hotkey)?;
    move_to(400, 300);
    send(&[button(MOUSEEVENTF_LEFTDOWN)]);
    for i in 1..=20 {
        move_to(400 + i * 40, 300 + i * 20);
        pause(10);
    }
    pause(100);
    let before = unsafe { GetClipboardSequenceNumber() };
    let start = Instant::now();
    send(&[button(MOUSEEVENTF_LEFTUP)]);
    let Some(done) = wait_for_image(start, before) else {
        // The drag was ignored and the overlay is still open.
        dismiss(probe);
        return None;
    };
    let (w, h, _) = clipboard_image().expect("the image is readable");
    assert_eq!((w, h), (800, 400), "unexpected snip size");
    Some(done)
}

fn wait_for_image(start: Instant, before: u32) -> Option<f64> {
    while start.elapsed() < Duration::from_secs(6) {
        unsafe {
            if GetClipboardSequenceNumber() != before && OpenClipboard(None).is_ok() {
                let ready = GetClipboardData(CF_DIB).is_ok();
                let _ = CloseClipboard();
                if ready {
                    return Some(ms(start.elapsed()));
                }
            }
        }
        std::thread::yield_now();
    }
    None
}

fn report(name: &str, values: &mut [f64]) {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    let raw: Vec<String> = values.iter().map(|v| format!("{v:.0}")).collect();
    println!(
        "{name:<34} median {:7.1}  middle half {:.1}..{:.1}  all {}",
        (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0,
        at(0.25),
        at(0.75),
        raw.join(" ")
    );
}

/// Snip saves here instead of in the Screenshots folder.
fn snip_folder() -> std::path::PathBuf {
    std::env::temp_dir().join("snip-measure")
}

/// Leaves nothing behind, also when a run fails.
struct Cleanup(POINT);

impl Drop for Cleanup {
    fn drop(&mut self) {
        PROCESSES.iter().for_each(|p| end(p));
        let _ = std::fs::remove_dir_all(snip_folder());
        move_to(self.0.x, self.0.y);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let scenario = args.next().expect("scenario: hotkey, cold, window or copy");
    let runs: usize = args.next().map_or(10, |n| n.parse().unwrap());
    let rest: u64 = args.next().map_or(0, |n| n.parse().unwrap());
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).unwrap() };
    for process in PROCESSES {
        assert!(!is_running(process), "{process} is open; close it first");
    }
    std::fs::create_dir_all(snip_folder()).unwrap();
    unsafe { std::env::set_var("SNIP_FOLDER", snip_folder()) };
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    let _cleanup = Cleanup(cursor);
    let _clipboard = SavedClipboard::take();
    // Normal windows would open behind a topmost backdrop.
    let backdrop = Backdrop::show(scenario != "window", None);
    let probe = Probe::new();

    let start = Instant::now();
    (0..50).for_each(|_| drop(probe.sample()));
    println!("{scenario}: {runs} runs each, in ms; one look at the screen takes {:.1} ms", ms(start.elapsed()) / 50.0);

    let resident = matches!(scenario.as_str(), "hotkey" | "copy");
    if resident {
        open(&snip_exe(), "--background");
        // First use starts Microsoft's process; it is not measured.
        focus_backdrop(&backdrop);
        press_hotkey(App::Microsoft);
        pause(4000);
        dismiss(&probe);
        println!("SnippingTool.exe stays loaded after use: {}", is_running("SnippingTool.exe"));
    }

    let apps = [(App::Snip, "Snip"), (App::Microsoft, "Snipping Tool")];
    let mut first = [Vec::new(), Vec::new()];
    let mut settled = [Vec::new(), Vec::new()];
    for run in 0..runs {
        // Swap the order every time, so drift hits both the same.
        for i in [run % 2, 1 - run % 2] {
            let app = apps[i].0;
            let times = match scenario.as_str() {
                "hotkey" => {
                    let times = time_screen(&backdrop, &probe, app, press_hotkey);
                    dismiss(&probe);
                    times
                }
                "cold" => {
                    let times = time_screen(&backdrop, &probe, app, open_overlay);
                    dismiss(&probe);
                    end(PROCESSES[i]);
                    times
                }
                "window" => {
                    let times = time_screen(&backdrop, &probe, app, |app| match app {
                        App::Snip => open(&snip_exe(), ""),
                        App::Microsoft => open("shell:AppsFolder\\Microsoft.ScreenSketch_8wekyb3d8bbwe!App", ""),
                    });
                    end(PROCESSES[i]);
                    times
                }
                "copy" => {
                    let time = time_copy(&backdrop, &probe, app);
                    if let Some(editor) = visible_window(w!("SnipMain")) {
                        let _ = unsafe { PostMessageW(Some(editor), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    }
                    time.map(|t| (t, t))
                }
                other => panic!("unknown scenario {other}"),
            };
            eprintln!("run {run}: {} {times:.0?}", apps[i].1);
            if let Some((a, b)) = times {
                first[i].push(a);
                settled[i].push(b);
            }
            pause(500);
        }
        pause(rest * 1000);
    }
    for (i, (_, name)) in apps.iter().enumerate() {
        println!("{name}: worked in {} of {runs} runs", first[i].len());
        if first[i].is_empty() {
            continue;
        }
        if scenario == "copy" {
            report(&format!("{name}, image readable"), &mut first[i]);
        } else {
            report(&format!("{name}, first change"), &mut first[i]);
            report(&format!("{name}, finished drawing"), &mut settled[i]);
        }
    }
}
