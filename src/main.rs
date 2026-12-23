//! Snip: a small screenshot tool modelled on Windows Snipping Tool.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod editor;
mod gfx;
mod model;
mod output;
mod overlay;
mod shortcuts;

use windows::Win32::Foundation::{E_INVALIDARG, HWND, LPARAM, WPARAM};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result, w};

use overlay::Mode;

const USAGE: &str = "Usage:
  snip                 open the window
  snip --snip [MODE]   snip right away: rectangle, window, fullscreen or freeform
  snip --background    wait in the tray for Alt+Shift+S";

#[derive(Debug, PartialEq)]
enum Start {
    Window,
    Snip(Mode),
    Background,
}

fn parse(args: &[&str]) -> Option<Start> {
    Some(match args {
        [] => Start::Window,
        ["--background"] => Start::Background,
        ["--snip"] | ["--snip", "rectangle"] => Start::Snip(Mode::Rectangle),
        ["--snip", "window"] => Start::Snip(Mode::Window),
        ["--snip", "fullscreen"] => Start::Snip(Mode::Fullscreen),
        ["--snip", "freeform"] => Start::Snip(Mode::Freeform),
        _ => return None,
    })
}

/// Passes the request to an instance that is already running.
fn hand_over(start: &Start) -> bool {
    let request = match start {
        Start::Window | Start::Background => 0,
        Start::Snip(mode) => 1 + Mode::ALL.iter().position(|m| m == mode).unwrap_or(0),
    };
    unsafe {
        if let Ok(hwnd) = FindWindowW(editor::CLASS, None) {
            // Only the process the user just started may hand over the focus.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            return PostMessageW(Some(hwnd), editor::WM_REQUEST, WPARAM(request), LPARAM(0)).is_ok();
        }
        // A first instance may still be selecting, before its window exists.
        FindWindowW(w!("SnipOverlay"), None).is_ok()
    }
}

fn run() -> Result<()> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let start = parse(&args).ok_or_else(|| Error::new(E_INVALIDARG, USAGE))?;
    if hand_over(&start) {
        return Ok(());
    }
    gfx::start()?;
    match start {
        Start::Window => editor::show(editor::create(false)?),
        Start::Background => {
            editor::create(true)?;
        }
        // The overlay comes first; the window is only built if there is a snip.
        Start::Snip(mode) => match overlay::run(mode)? {
            Some(snip) => editor::finish(editor::create(false)?, snip, editor::Destination::Editor),
            None => return Ok(()),
        },
    }
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    output::finish_saves();
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        editor::report(HWND::default(), &e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_choose_how_to_start() {
        assert_eq!(parse(&[]), Some(Start::Window));
        assert_eq!(parse(&["--snip"]), Some(Start::Snip(Mode::Rectangle)));
        assert_eq!(parse(&["--snip", "freeform"]), Some(Start::Snip(Mode::Freeform)));
        assert_eq!(parse(&["--background"]), Some(Start::Background));
        assert_eq!(parse(&["--snip", "video"]), None);
        assert_eq!(parse(&["--background", "extra"]), None);
    }
}
