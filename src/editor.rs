//! Main window: starts snips, shows the result, draws on it, exports it.
//!
//! Win32 calls that wait for the user (menus, dialogs, the overlay) deliver
//! new messages while they run. They must not run while the state is borrowed,
//! so `Editor::handle` only records an `Action` and `perform` runs it after.

use std::cell::RefCell;
use std::sync::Arc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, HSTRING, PCWSTR, Result, w};

use crate::gfx::*;
use crate::model::{Document, Grip, Ink, Point, Rect, Stroke, View};
use crate::{output, shortcuts};
use crate::overlay::{self, ARROW_ICON, Mode, Snip, mouse};

pub const CLASS: PCWSTR = w!("SnipMain");
/// Sent by a second instance. `wParam`: 0 shows the window, 1 + n snips in
/// mode n of `Mode::ALL`.
pub const WM_REQUEST: u32 = WM_APP;
const WM_TRAY: u32 = WM_APP + 1;
/// The snip is in the Screenshots folder. `wparam` is 1 if it was copied too.
const WM_SAVED: u32 = WM_APP + 2;

const HOTKEY: i32 = 1;
const DELAY_TIMER: usize = 1;
const NOTICE_TIMER: usize = 2;
const TIP_TIMER: usize = 3;
const DELAYS: [u32; 4] = [0, 3, 5, 10];
const DELAY_LABELS: [&str; 4] = ["No delay", "3-second delay", "5-second delay", "10-second delay"];
const SHORTCUTS: &str = "Win+Shift+S and Print Screen";
const MENU: [(char, &str, &str); 3] = [
    ('\u{E838}', "Open file", "Ctrl+O"),
    ('\u{E765}', SHORTCUTS, ""),
    ('\u{E8B7}', "Open Screenshots folder", ""),
];

/// Colours and widths of Snipping Tool.
const PEN_COLORS: [u32; 30] = [
    0x000000, 0xFFFFFF, 0xD1D3D4, 0xA7A9AC, 0x808285, 0x58595B, //
    0xB31564, 0xE61B1B, 0xFF5500, 0xFFAA00, 0xFFCE00, 0xFFE600, //
    0xA2E61B, 0x26E600, 0x008055, 0x00AACC, 0x004DE6, 0x3D00B8, //
    0x6600CC, 0x600080, 0xF7D7C4, 0xBB9167, 0x8E562E, 0x613D30, //
    0xFF80FF, 0xFFC680, 0xFFFF80, 0x80FF9E, 0x80D6FF, 0xBCB3FF,
];
const HIGHLIGHTER_COLORS: [u32; 6] = [0xFFE600, 0x26E600, 0x44C8F5, 0xEC008C, 0xFF5500, 0x6600CC];

fn colors(ink: Ink) -> &'static [u32] {
    match ink {
        Ink::Pen => &PEN_COLORS,
        Ink::Highlighter => &HIGHLIGHTER_COLORS,
    }
}

/// Thinnest and thickest line.
fn widths(ink: Ink) -> (f32, f32) {
    match ink {
        Ink::Pen => (1.0, 24.0),
        Ink::Highlighter => (12.0, 24.0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    New,
    Mode,
    Delay,
    Ink(Ink),
    Eraser,
    Crop,
    Undo,
    Redo,
    Save,
    Copy,
    More,
    ApplyCrop,
    CancelCrop,
    /// Row of the open list or menu.
    Row(usize),
}

impl Button {
    fn icon(self) -> char {
        match self {
            Self::New => '\u{E710}',
            Self::Ink(Ink::Pen) => '\u{E76D}',
            Self::Ink(Ink::Highlighter) => '\u{E7E6}',
            Self::Eraser => '\u{ED60}',
            Self::Crop => '\u{E7A8}',
            Self::Undo => '\u{E7A7}',
            Self::Redo => '\u{E7A6}',
            Self::Save => '\u{E74E}',
            Self::Copy => '\u{E8C8}',
            Self::ApplyCrop => '\u{E73E}',
            Self::CancelCrop => '\u{E711}',
            // These are drawn or show the current choice.
            Self::Mode | Self::Delay | Self::More | Self::Row(_) => ' ',
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Self::New => "New screenshot (Ctrl+N)",
            Self::Mode => "Snipping mode",
            Self::Delay => "Delay snip",
            Self::Ink(Ink::Pen) => "Ballpoint pen",
            Self::Ink(Ink::Highlighter) => "Highlighter",
            Self::Eraser => "Eraser",
            Self::Crop => "Image crop",
            Self::Undo => "Undo (Ctrl+Z)",
            Self::Redo => "Redo (Ctrl+Y)",
            Self::Save => "Save as (Ctrl+S)",
            Self::Copy => "Copy (Ctrl+C)",
            Self::More => "See more",
            Self::ApplyCrop => "Apply (Enter)",
            Self::CancelCrop => "Cancel (Esc)",
            Self::Row(_) => "",
        }
    }
}

/// What is open below the toolbar.
#[derive(Clone, Copy, PartialEq)]
enum Popup {
    Modes,
    Delays,
    Eraser,
    More,
    Ink(Ink),
}

/// Colours and line width of a drawing tool.
struct Panel {
    frame: Rect,
    /// Squares around the colour dots.
    colors: Vec<Rect>,
    size_label: Rect,
    /// Middle of the sample line.
    sample: i32,
    track: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    None,
    Ink(Ink),
    Eraser,
    Crop,
}

#[derive(Clone, Copy)]
struct Style {
    color: u32,
    width: f32,
}

enum Gesture {
    Draw(Stroke),
    Erase,
    Crop { grip: Grip, from: (i32, i32), start: Rect },
    /// Moves the line width slider.
    Width(Ink),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Destination {
    Quick,
    Editor,
}

enum Action {
    Snip(Destination),
    /// The delay is over, or no delay was set.
    SnipNow(Mode, Destination),
    OpenFile,
    ShowFolder,
    ToggleShortcuts,
    Copy,
    Save,
    Notify(&'static str),
    Show,
    Move(Rect),
    TrayMenu,
    Close,
}

/// The snip being edited, plus its scaled picture for the current window size.
struct Open {
    image: Arc<Image>,
    opaque: bool,
    doc: Document,
    shown: Option<Shown>,
}

struct Shown {
    crop: Rect,
    stage: Rect,
    /// Colour around the image.
    around: u32,
    canvas: Canvas,
}

impl Open {
    /// Image with all edits applied.
    fn export(&self) -> Image {
        let crop = self.doc.now.crop;
        let mut out = self.image.crop(crop);
        let (view, whole) = (View { scale: 1.0, x: -crop.x as f32, y: -crop.y as f32 }, Rect::new(0, 0, out.w, out.h));
        draw_strokes(&mut out.px, out.w, FORMAT_ARGB, whole, view, self.doc.now.strokes.iter().map(|s| &**s));
        out
    }
}

struct Editor {
    dpi: u32,
    theme: Theme,
    fonts: Fonts,
    client: Rect,
    back: Option<Canvas>,
    mode: Mode,
    delay: u32,
    pending: Option<Destination>,
    open: Option<Open>,
    tool: Tool,
    /// Tool to go back to after cropping.
    before_crop: Tool,
    pen: Style,
    highlighter: Style,
    gesture: Option<Gesture>,
    /// Frame being adjusted while the crop tool is active.
    frame: Rect,
    popup: Option<Popup>,
    hover: Option<Button>,
    /// Button the mouse went down on.
    held: Option<Button>,
    mouse: (i32, i32),
    /// The hint for `hover` is showing.
    tip: bool,
    notice: Option<&'static str>,
    action: Option<Action>,
    /// Keeps running in the tray after the window closes.
    background: bool,
    hotkey: bool,
}

thread_local! {
    static STATE: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Editor) -> T) -> T {
    STATE.with_borrow_mut(|s| f(s.as_mut().expect("the editor exists while its window does")))
}

/// Creates the hidden main window.
pub fn create(background: bool) -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: CLASS,
            hIcon: app_icon(SM_CXICON),
            hIconSm: app_icon(SM_CXSMICON),
            ..Default::default()
        });
        let theme = Theme::system();
        STATE.set(Some(Editor {
            dpi: 96,
            theme,
            fonts: Fonts::new(96),
            client: Rect::default(),
            back: None,
            mode: Mode::Rectangle,
            delay: 0,
            pending: None,
            open: None,
            tool: Tool::Ink(Ink::Pen),
            before_crop: Tool::Ink(Ink::Pen),
            pen: Style { color: PEN_COLORS[7], width: 4.0 },
            highlighter: Style { color: HIGHLIGHTER_COLORS[0], width: 12.0 },
            gesture: None,
            frame: Rect::default(),
            popup: None,
            hover: None,
            held: None,
            mouse: (0, 0),
            tip: false,
            notice: None,
            action: None,
            background,
            hotkey: false,
        }));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), CLASS, w!("Snip"), WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, None, None, Some(instance), None,
        )?;
        let dpi = GetDpiForWindow(hwnd);
        let hotkey = RegisterHotKey(Some(hwnd), HOTKEY, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, u32::from(b'S'));
        with(|e| {
            e.set_dpi(dpi);
            e.hotkey = hotkey.is_ok();
        });
        paint_title_bar(hwnd, &theme);
        fit_window(hwnd);
        if let Err(e) = shortcuts::restore(hwnd) {
            report(hwnd, &e);
        }
        if background || shortcuts::enabled() {
            tray(hwnd, NIM_ADD);
            if !shortcuts::enabled() {
                hotkey?;
            }
        }
        Ok(hwnd)
    }
}

/// Both capture paths copy and save. Only explicit editor captures replace the document.
pub fn finish(hwnd: HWND, snip: Snip, destination: Destination) {
    let image = Arc::new(snip.image);
    let copied = if snip.copied { Ok(()) } else { output::copy(hwnd, &image) };
    let (window, was_copied) = (hwnd.0 as usize, usize::from(copied.is_ok()));
    output::auto_save(Arc::clone(&image), move |saved| match saved {
        // Fails when the window is already gone, and then nobody needs it.
        Ok(()) if destination == Destination::Editor => {
            let _ = unsafe { PostMessageW(Some(HWND(window as _)), WM_SAVED, WPARAM(was_copied), LPARAM(0)) };
        }
        Ok(()) => {}
        Err(e) => report(HWND::default(), &e),
    });
    if destination == Destination::Quick {
        if let Err(e) = copied {
            report(HWND::default(), &e);
        }
        return;
    }
    edit(hwnd, image);
    match copied {
        Ok(()) => notify(hwnd, "Snip copied to clipboard"),
        Err(e) => report(hwnd, &e),
    }
}

/// Puts an image in the window.
fn edit(hwnd: HWND, image: Arc<Image>) {
    let first = with(|e| {
        let (opaque, doc) = (image.is_opaque(), Document::new(image.w, image.h));
        // The last drawing tool stays active, as in Snipping Tool.
        match e.tool {
            Tool::None => e.tool = Tool::Ink(Ink::Pen),
            Tool::Crop => e.tool = e.before_crop,
            _ => {}
        }
        (e.popup, e.gesture, e.held) = (None, None, None);
        e.open.replace(Open { image, opaque, doc, shown: None }).is_none()
    });
    if first {
        fit_window(hwnd);
    }
    show(hwnd);
}

pub fn show(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn report(owner: HWND, e: &Error) {
    let owner = (!owner.is_invalid()).then_some(owner);
    unsafe { MessageBoxW(owner, &HSTRING::from(e.message()), w!("Snip"), MB_ICONERROR) };
}

/// Message that fades from the window by itself.
fn notify(hwnd: HWND, notice: &'static str) {
    with(|e| e.notice = Some(notice));
    unsafe {
        SetTimer(Some(hwnd), NOTICE_TIMER, 1800, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn paint_title_bar(hwnd: HWND, theme: &Theme) {
    let dark = BOOL::from(theme.dark);
    // One surface with the toolbar. Windows 10 does not know the colour.
    let color = colorref(theme.bar);
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const color).cast(), 4);
    }
}

/// Size of a window whose inside has the given size at 96 DPI.
fn outer_size((w, h): (i32, i32), dpi: u32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: scaled(w, dpi), bottom: scaled(h, dpi) };
    let _ = unsafe { AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi) };
    (r.right - r.left, r.bottom - r.top)
}

/// Centres the window at its usual size, which only depends on whether it shows
/// a snip. A maximised window stays as it is.
fn fit_window(hwnd: HWND) {
    let (dpi, filled) = with(|e| (e.dpi, e.open.is_some()));
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            return;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info);
        let work = from_win(info.rcWork);
        let (w, h) = outer_size(if filled { FILLED } else { EMPTY }, dpi);
        let (w, h) = (w.min(work.w), h.min(work.h));
        let (x, y) = (work.x + (work.w - w) / 2, work.y + (work.h - h) / 2);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn snip(hwnd: HWND, mode: Mode, destination: Destination) -> Result<()> {
    if overlay::is_open() {
        return Ok(());
    }
    // A global shortcut must not raise the editor or discard work in progress.
    if destination == Destination::Quick {
        if let Some(snip) = overlay::run(mode)? {
            finish(hwnd, snip, destination);
        }
        return Ok(());
    }
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    hide(hwnd);
    match overlay::run(mode) {
        Ok(Some(snip)) => finish(hwnd, snip, destination),
        result => {
            // Cancelled or failed: back to how it was before.
            if visible || (!shortcuts::enabled() && with(|e| !e.background)) {
                show(hwnd);
            }
            result?;
        }
    }
    Ok(())
}

fn hide(hwnd: HWND) {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        // Without this the window is still fading out in the screenshot.
        let set = |off: bool| {
            let off = BOOL::from(off);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, (&raw const off).cast(), 4);
        };
        set(true);
        let _ = ShowWindow(hwnd, SW_HIDE);
        set(false);
        // One frame to drop the window, one to be sure it reached the screen.
        let _ = DwmFlush();
        let _ = DwmFlush();
    }
}

fn perform(hwnd: HWND, action: Action) -> Result<()> {
    match action {
        Action::Snip(destination) => {
            let (mode, delay) = with(|e| (e.mode, e.delay));
            if with(|e| e.pending.is_some()) {
                return Ok(());
            }
            if delay == 0 || overlay::is_open() {
                return snip(hwnd, mode, destination);
            }
            if unsafe { SetTimer(Some(hwnd), DELAY_TIMER, delay * 1000, None) } == 0 {
                return snip(hwnd, mode, destination);
            }
            with(|e| e.pending = Some(destination));
            if destination == Destination::Editor {
                hide(hwnd);
            }
        }
        Action::SnipNow(mode, destination) => snip(hwnd, mode, destination)?,
        Action::OpenFile => {
            if let Some(path) = output::ask_open(hwnd)? {
                edit(hwnd, Arc::new(output::load(&path)?));
            }
        }
        Action::ShowFolder => {
            let folder = HSTRING::from(output::screenshots_folder()?.as_path());
            let started = unsafe { ShellExecuteW(Some(hwnd), w!("open"), &folder, None, None, SW_SHOWNORMAL) };
            // Up to 32 is an error code, not a handle.
            if started.0 as usize <= 32 {
                return Err(Error::from_thread());
            }
        }
        Action::Copy => {
            if let Some(image) = with(|e| e.open.as_ref().map(Open::export)) {
                output::copy(hwnd, &image)?;
                notify(hwnd, "Copied");
            }
        }
        Action::Save => {
            if let Some(image) = with(|e| e.open.as_ref().map(Open::export)) {
                if let Some(path) = output::ask_save(hwnd)? {
                    output::save_png(&image, &path)?;
                    notify(hwnd, "Saved");
                }
            }
        }
        Action::Notify(notice) => notify(hwnd, notice),
        Action::Show => show(hwnd),
        Action::Move(r) => unsafe {
            SetWindowPos(hwnd, None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE)?;
        },
        Action::ToggleShortcuts => {
            shortcuts::toggle(hwnd)?;
            if !with(|e| e.background) {
                if shortcuts::enabled() {
                    tray(hwnd, NIM_ADD);
                } else {
                    show(hwnd);
                    tray(hwnd, NIM_DELETE);
                }
            }
            if unsafe { IsWindowVisible(hwnd).as_bool() } {
                notify(hwnd, if shortcuts::enabled() { "Windows shortcuts on" } else { "Windows shortcuts off" });
            }
        }
        Action::TrayMenu => {
            let mut at = POINT::default();
            let _ = unsafe { GetCursorPos(&mut at) };
            // The menu only closes on an outside click if we are in front.
            let _ = unsafe { SetForegroundWindow(hwnd) };
            match show_menu(hwnd, at, &["New snip", "Open", SHORTCUTS, "Quit"]) {
                Some(0) => return perform(hwnd, Action::Snip(Destination::Quick)),
                Some(1) => show(hwnd),
                Some(2) => return perform(hwnd, Action::ToggleShortcuts),
                Some(3) => unsafe { DestroyWindow(hwnd)? },
                _ => {}
            }
        }
        Action::Close => {
            if shortcuts::enabled() || with(|e| e.background) {
                // Give the screenshot's memory back while idle in the tray.
                with(|e| {
                    e.open = None;
                    e.back = None;
                    e.popup = None;
                });
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                fit_window(hwnd);
            } else {
                unsafe { DestroyWindow(hwnd)? };
            }
        }
    }
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    Ok(())
}

/// Returns the index of the chosen item.
fn show_menu(hwnd: HWND, at: POINT, items: &[&str]) -> Option<usize> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (i, label) in items.iter().enumerate() {
            let flags = if *label == SHORTCUTS && shortcuts::enabled() { MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(*label));
        }
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        usize::try_from(picked.0).ok()?.checked_sub(1)
    }
}

fn tray(hwnd: HWND, what: NOTIFY_ICON_MESSAGE) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: if what == NIM_ADD { app_icon(SM_CXSMICON) } else { HICON::default() },
        ..Default::default()
    };
    for (to, from) in data.szTip.iter_mut().zip("Snip (Alt+Shift+S)".encode_utf16()) {
        *to = from;
    }
    let _ = unsafe { Shell_NotifyIconW(what, &data) };
}

/// The logo that `build.rs` puts into the program, at one of Windows' sizes.
fn app_icon(size: SYSTEM_METRICS_INDEX) -> HICON {
    unsafe {
        let size = GetSystemMetrics(size);
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        // Number 1 in place of a name.
        let icon = LoadImageW(instance, PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
        icon.map_or_else(|_| HICON::default(), |icon| HICON(icon.0))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        shortcuts::remove();
        tray(hwnd, NIM_DELETE);
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    let (handled, action) = STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return (None, None) };
        let Some(e) = s.as_mut() else { return (None, None) };
        (e.handle(hwnd, msg, wp, lp), e.action.take())
    });
    if let Some(action) = action {
        if let Err(e) = perform(hwnd, action) {
            report(hwnd, &e);
        }
    }
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

/// Lengths at 96 DPI, read from Snipping Tool like all others in here.
const MARGIN: i32 = 24;
/// Inside of the window without and with a snip.
const EMPTY: (i32, i32) = (500, 201);
const FILLED: (i32, i32) = (946, 570);
/// Narrowest window that still has room for all buttons.
const MIN_FILLED: (i32, i32) = (580, 201);

impl Editor {
    fn px(&self, length: i32) -> i32 {
        scaled(length, self.dpi)
    }

    fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi;
        self.fonts = Fonts::new(dpi);
    }

    /// Height of the toolbar without the line below it.
    fn bar(&self) -> i32 {
        self.px(49) + 1
    }

    /// Everything below the toolbar and its line.
    fn stage(&self) -> Rect {
        let top = self.bar() + 1;
        Rect::new(0, top, self.client.w, (self.client.h - top).max(0))
    }

    fn view(&self) -> Option<View> {
        let crop = self.open.as_ref()?.doc.now.crop;
        Some(View::fit(crop, self.stage().inflate(-self.px(MARGIN))))
    }

    fn cropping(&self) -> bool {
        self.open.is_some() && self.tool == Tool::Crop
    }

    fn style(&mut self, ink: Ink) -> &mut Style {
        match ink {
            Ink::Pen => &mut self.pen,
            Ink::Highlighter => &mut self.highlighter,
        }
    }

    /// Toolbar buttons, and the lines between them.
    fn toolbar(&self) -> (Vec<(Button, Rect)>, Vec<Rect>) {
        let px = |length| self.px(length);
        let (w, size, middle) = (self.client.w, px(36), self.bar() - px(24));
        let row = |x, w, h| Rect::new(x, middle - h / 2, w, h);
        let square = |x| row(x, size, size);
        if self.cropping() {
            let x = w / 2 + 1;
            return (vec![(Button::ApplyCrop, square(x - px(4) - size)), (Button::CancelCrop, square(x))], vec![]);
        }
        let filled = self.open.is_some();
        let new = row(px(16), px(if filled { 39 } else { 75 }), px(32));
        let mode = row(new.right() + px(12), px(56), px(32));
        let delay = row(mode.right(), px(56), px(32));
        let more = row(w - 1 - px(5) - px(40), px(40), size);
        let mut buttons = vec![(Button::New, new), (Button::Mode, mode), (Button::Delay, delay), (Button::More, more)];
        if !filled {
            return (buttons, vec![]);
        }
        let line = |x| row(x, 1, px(24));
        let last_line = line(more.x - px(8) - 1);
        let copy = square(last_line.x - px(8) - size);
        let save = square(copy.x - px(4) - size);
        // The drawing tools sit in the middle of what is left.
        let step = size + px(4);
        let first_line = 2 * step + size + px(7);
        let crop = first_line + 1 + px(9);
        let second_line = crop + size + px(7);
        let undo = second_line + 1 + px(4);
        let x = (delay.right() + save.x - undo - 2 * size) / 2;
        buttons.extend([
            (Button::Ink(Ink::Pen), square(x)),
            (Button::Ink(Ink::Highlighter), square(x + step)),
            (Button::Eraser, square(x + 2 * step)),
            (Button::Crop, square(x + crop)),
            (Button::Undo, square(x + undo)),
            (Button::Redo, square(x + undo + size)),
            (Button::Save, save),
            (Button::Copy, copy),
        ]);
        (buttons, vec![line(x + first_line), line(x + second_line), last_line])
    }

    fn place(&self, button: Button) -> Rect {
        self.toolbar().0.into_iter().find(|(b, _)| *b == button).map_or(Rect::default(), |b| b.1)
    }

    /// Button under the mouse. An open list or menu blocks the toolbar.
    fn button_at(&self, at: (i32, i32)) -> Option<Button> {
        let on = |r: &Rect| r.contains(at.0, at.1);
        match self.popup {
            None => self.toolbar().0.into_iter().find(|(b, r)| on(r) && self.enabled(*b)).map(|b| b.0),
            Some(popup) => self.rows(popup).1.iter().position(on).map(Button::Row),
        }
    }

    fn list(&self, popup: Popup) -> List {
        let (owner, row) = if popup == Popup::Modes { (Button::Mode, 114) } else { (Button::Delay, 148) };
        List::new(self.place(owner).x, self.bar() - self.px(46), row, self.dpi)
    }

    fn menu(&self) -> &'static [(char, &'static str, &'static str)] {
        if self.open.is_some() { &MENU } else { &MENU[..2] }
    }

    /// Outline of the open list, menu or panel, and the rows to choose from.
    fn rows(&self, popup: Popup) -> (Rect, Vec<Rect>) {
        let px = |length| self.px(length);
        let side = 1 + px(4);
        match popup {
            Popup::Modes | Popup::Delays => {
                let list = self.list(popup);
                (list.frame, list.rows.to_vec())
            }
            Popup::More => {
                let (w, n) = (px(300), self.menu().len() as i32);
                let frame = Rect::new(self.client.w - w, self.bar(), w, n * px(32) + 2 * side);
                let row = |i| Rect::new(frame.x + side, frame.y + side + i * px(32), w - 2 * side, px(32));
                (frame, (0..n).map(row).collect())
            }
            Popup::Eraser => {
                let frame = self.below(Button::Eraser, 2 + px(136), 2 + px(42));
                (frame, vec![frame.inflate(-side)])
            }
            Popup::Ink(ink) => (self.panel(ink).frame, vec![]),
        }
    }

    /// Place for a panel below a button, moved up in a low window.
    fn below(&self, button: Button, w: i32, h: i32) -> Rect {
        let owner = self.place(button);
        let y = (self.bar() + self.px(2)).min(self.client.h - h).max(0);
        Rect::new(owner.x + (owner.w - w) / 2 + self.px(2), y, w, h)
    }

    fn panel(&self, ink: Ink) -> Panel {
        let px = |length| self.px(length);
        // The highlighter's sample line gets more room.
        let (sample, track) = if ink == Ink::Pen { (px(38), px(92)) } else { (px(58), px(132)) };
        let (count, cell, first) = (colors(ink).len() as i32, px(52), px(66) - 1);
        let label = first + (count / 6 - 1) * cell + px(51);
        let frame = self.below(Button::Ink(ink), 2 + px(320), label + track + px(40));
        let dot = |i| {
            let (x, y) = (frame.x + px(30) + i % 6 * cell, frame.y + first + i / 6 * cell);
            Rect::new(x - cell / 2, y - cell / 2, cell, cell)
        };
        let side = 1 + px(12);
        Panel {
            frame,
            colors: (0..count).map(dot).collect(),
            size_label: Rect::new(frame.x + side, frame.y + label - px(10), px(100), px(20)),
            sample: frame.y + label + sample,
            track: Rect::new(frame.x + side, frame.y + label + track - px(2), frame.w - 2 * side, px(4)),
        }
    }

    /// Sets the line width from the mouse position on the slider.
    fn slide(&mut self, ink: Ink, x: i32) {
        let (track, reach) = (self.panel(ink).track, self.px(9));
        let (min, max) = widths(ink);
        let part = (x - track.x - reach) as f32 / (track.w - 2 * reach) as f32;
        self.style(ink).width = (min + part.clamp(0.0, 1.0) * (max - min)).round();
    }

    fn enabled(&self, button: Button) -> bool {
        let doc = self.open.as_ref().map(|o| &o.doc);
        match button {
            Button::Undo => doc.is_some_and(Document::can_undo),
            Button::Redo => doc.is_some_and(Document::can_redo),
            _ => true,
        }
    }

    fn refresh(&self, hwnd: HWND) {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }

    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                self.paint(dc);
                let _ = EndPaint(hwnd, &ps);
            },
            WM_SIZE => {
                self.client = Rect::new(0, 0, lp.0 as i32 & 0xFFFF, (lp.0 >> 16) as i32 & 0xFFFF);
                self.refresh(hwnd);
            }
            WM_GETMINMAXINFO => {
                let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                let (x, y) = outer_size(if self.open.is_some() { MIN_FILLED } else { EMPTY }, self.dpi);
                info.ptMinTrackSize = POINT { x, y };
            }
            WM_DPICHANGED => {
                self.set_dpi(wp.0 as u32 & 0xFFFF);
                self.action = Some(Action::Move(from_win(unsafe { *(lp.0 as *const RECT) })));
            }
            WM_SETTINGCHANGE => {
                let theme = Theme::system();
                if theme.dark != self.theme.dark {
                    self.theme = theme;
                    paint_title_bar(hwnd, &theme);
                    self.refresh(hwnd);
                }
                return None;
            }
            WM_HOTKEY => self.action = Some(Action::Snip(Destination::Quick)),
            WM_SAVED => {
                self.action = Some(Action::Notify(match wp.0 {
                    1 => "Snip copied and saved to Screenshots",
                    _ => "Snip saved to Screenshots",
                }));
            }
            WM_REQUEST => {
                let mode = wp.0.checked_sub(1).and_then(|i| Mode::ALL.get(i));
                self.action = Some(mode.map_or(Action::Show, |&m| Action::SnipNow(m, Destination::Editor)));
            }
            WM_TRAY => match lp.0 as u32 {
                WM_LBUTTONUP => self.action = Some(Action::Snip(Destination::Quick)),
                WM_RBUTTONUP => self.action = Some(Action::TrayMenu),
                _ => {}
            },
            WM_TIMER => {
                let _ = unsafe { KillTimer(Some(hwnd), wp.0) };
                match wp.0 {
                    DELAY_TIMER => self.action = self.pending.take().map(|d| Action::SnipNow(self.mode, d)),
                    TIP_TIMER => self.tip = self.hover.is_some(),
                    _ => self.notice = None,
                }
                self.refresh(hwnd);
            }
            WM_CLOSE => self.action = Some(Action::Close),
            WM_KEYDOWN => self.key(hwnd, VIRTUAL_KEY(wp.0 as u16)),
            WM_LBUTTONDOWN => self.pressed(hwnd, mouse(lp)),
            WM_MOUSEMOVE => self.moved(hwnd, mouse(lp)),
            WM_LBUTTONUP => self.released(hwnd, mouse(lp)),
            WM_CAPTURECHANGED => {
                // Another window took the mouse: drop the unfinished gesture.
                (self.gesture, self.held) = (None, None);
                self.refresh(hwnd);
            }
            WM_MOUSELEAVE => self.point_at(hwnd, None),
            WM_SETCURSOR if lp.0 as u32 & 0xFFFF == HTCLIENT => {
                let mut at = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut at);
                    let _ = ScreenToClient(hwnd, &mut at);
                    SetCursor(LoadCursorW(None, self.cursor((at.x, at.y))).ok());
                }
                return Some(LRESULT(1));
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn cursor(&self, at: (i32, i32)) -> PCWSTR {
        if !self.stage().contains(at.0, at.1) || self.popup.is_some() || self.open.is_none() {
            return IDC_ARROW;
        }
        match self.tool {
            Tool::None => IDC_ARROW,
            Tool::Ink(_) | Tool::Eraser => IDC_CROSS,
            Tool::Crop => match self.grip_at(at) {
                None => IDC_ARROW,
                Some(Grip::MOVE) => IDC_SIZEALL,
                Some(g) if (g.left && g.top) || (g.right && g.bottom) => IDC_SIZENWSE,
                Some(g) if (g.left || g.right) && (g.top || g.bottom) => IDC_SIZENESW,
                Some(g) if g.left || g.right => IDC_SIZEWE,
                Some(_) => IDC_SIZENS,
            },
        }
    }

    fn grip_at(&self, (x, y): (i32, i32)) -> Option<Grip> {
        Grip::at(self.view()?.to_window(self.frame), x, y, self.px(10))
    }

    fn key(&mut self, hwnd: HWND, key: VIRTUAL_KEY) {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let button = match key {
            VK_ESCAPE if self.popup.is_some() => {
                self.popup = None;
                return self.refresh(hwnd);
            }
            VK_ESCAPE if self.cropping() => Button::CancelCrop,
            VK_ESCAPE => {
                self.tool = Tool::None;
                return self.refresh(hwnd);
            }
            VK_RETURN if self.cropping() => Button::ApplyCrop,
            VK_N if down(VK_CONTROL) => Button::New,
            VK_O if down(VK_CONTROL) => {
                self.action = Some(Action::OpenFile);
                return;
            }
            VK_C if down(VK_CONTROL) => Button::Copy,
            VK_S if down(VK_CONTROL) => Button::Save,
            VK_Z if down(VK_CONTROL) && down(VK_SHIFT) => Button::Redo,
            VK_Z if down(VK_CONTROL) => Button::Undo,
            VK_Y if down(VK_CONTROL) => Button::Redo,
            _ => return,
        };
        // Changing the document mid-drag would pull it from under the gesture.
        if self.gesture.is_none() {
            self.click(hwnd, button);
        }
    }

    fn click(&mut self, hwnd: HWND, button: Button) {
        let popup = self.popup.take();
        match button {
            Button::New => self.action = Some(Action::Snip(Destination::Editor)),
            Button::Mode => self.popup = Some(Popup::Modes),
            Button::Delay => self.popup = Some(Popup::Delays),
            Button::More => self.popup = Some(Popup::More),
            Button::Copy => self.action = Some(Action::Copy),
            Button::Save => self.action = Some(Action::Save),
            Button::Row(i) => match popup {
                Some(Popup::Modes) => self.mode = Mode::ALL[i],
                Some(Popup::Delays) => self.delay = DELAYS[i],
                Some(Popup::More) => self.action = Some(match i {
                    0 => Action::OpenFile,
                    1 => Action::ToggleShortcuts,
                    _ => Action::ShowFolder,
                }),
                Some(Popup::Eraser) => self.open.iter_mut().for_each(|o| o.doc.erase_all()),
                _ => {}
            },
            // A second click on the active tool opens its settings.
            Button::Ink(ink) if self.tool == Tool::Ink(ink) => self.popup = Some(Popup::Ink(ink)),
            Button::Ink(ink) => self.tool = Tool::Ink(ink),
            Button::Eraser if self.tool == Tool::Eraser => self.popup = Some(Popup::Eraser),
            Button::Eraser => self.tool = Tool::Eraser,
            Button::Crop | Button::ApplyCrop | Button::CancelCrop | Button::Undo | Button::Redo => self.change(button),
        }
        self.point_at(hwnd, None);
        self.refresh(hwnd);
    }

    /// Buttons that work on the open snip.
    fn change(&mut self, button: Button) {
        let Some(open) = &mut self.open else { return };
        match button {
            Button::Crop => {
                self.before_crop = self.tool;
                self.tool = Tool::Crop;
            }
            Button::ApplyCrop => {
                open.doc.crop_to(self.frame);
                self.tool = self.before_crop;
            }
            Button::CancelCrop => self.tool = self.before_crop,
            Button::Undo => drop(open.doc.undo()),
            _ => drop(open.doc.redo()),
        }
        // The frame must stay inside whatever is shown now.
        self.frame = open.doc.now.crop;
    }

    fn pressed(&mut self, hwnd: HWND, at: (i32, i32)) {
        self.held = self.button_at(at);
        if self.held.is_some() {
            unsafe { SetCapture(hwnd) };
        } else if let Some(popup) = self.popup {
            if !self.rows(popup).0.contains(at.0, at.1) {
                // A click elsewhere only closes it.
                self.popup = None;
            } else if let Popup::Ink(ink) = popup {
                self.press_panel(hwnd, ink, at);
            }
        } else if let Some(view) = self.view().filter(|_| self.stage().contains(at.0, at.1)) {
            let p = view.to_image(at.0, at.1);
            self.gesture = match self.tool {
                Tool::None => None,
                Tool::Ink(ink) => {
                    let Style { color, width } = *self.style(ink);
                    let width = width * self.dpi as f32 / 96.0;
                    Some(Gesture::Draw(Stroke { ink, color, width, points: vec![p] }))
                }
                Tool::Eraser => {
                    self.erase(view, at);
                    Some(Gesture::Erase)
                }
                Tool::Crop => self.grip_at(at).map(|grip| Gesture::Crop { grip, from: at, start: self.frame }),
            };
            if self.gesture.is_some() {
                unsafe { SetCapture(hwnd) };
            }
        }
        self.tip = false;
        self.refresh(hwnd);
    }

    fn press_panel(&mut self, hwnd: HWND, ink: Ink, at: (i32, i32)) {
        let panel = self.panel(ink);
        if let Some(i) = panel.colors.iter().position(|r| r.contains(at.0, at.1)) {
            self.style(ink).color = colors(ink)[i];
        } else if panel.track.inflate(self.px(11)).contains(at.0, at.1) {
            self.slide(ink, at.0);
            self.gesture = Some(Gesture::Width(ink));
            unsafe { SetCapture(hwnd) };
        }
    }

    /// Notes what the mouse is on, and starts waiting to show its hint.
    fn point_at(&mut self, hwnd: HWND, button: Option<Button>) {
        if button == self.hover {
            return;
        }
        self.hover = button;
        self.tip = false;
        unsafe {
            let _ = KillTimer(Some(hwnd), TIP_TIMER);
            if button.is_some_and(|b| !b.tip().is_empty()) {
                SetTimer(Some(hwnd), TIP_TIMER, TIP_DELAY, None);
            }
        }
        self.refresh(hwnd);
    }

    fn erase(&mut self, view: View, at: (i32, i32)) {
        let reach = self.px(6) as f32 / view.scale;
        if let Some(open) = &mut self.open {
            open.doc.erase_at(view.to_image(at.0, at.1), reach);
        }
    }

    fn moved(&mut self, hwnd: HWND, at: (i32, i32)) {
        self.mouse = at;
        let Some(view) = self.view().filter(|_| self.gesture.is_some()) else {
            if self.hover.is_none() {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            return self.point_at(hwnd, self.button_at(at));
        };
        match &mut self.gesture {
            Some(Gesture::Draw(stroke)) => {
                let p = view.to_image(at.0, at.1);
                // Windows also sends moves without movement. A repeated point
                // would round off the flat end of the highlighter.
                if stroke.points.last() != Some(&p) {
                    stroke.points.push(p);
                }
            }
            Some(Gesture::Erase) => self.erase(view, at),
            Some(Gesture::Width(ink)) => {
                let ink = *ink;
                self.slide(ink, at.0);
            }
            Some(Gesture::Crop { grip, from, start }) => {
                let scale = |d: i32| (d as f32 / view.scale).round() as i32;
                let limits = self.open.as_ref().map_or(Rect::default(), |o| o.doc.now.crop);
                self.frame = grip.drag(*start, scale(at.0 - from.0), scale(at.1 - from.1), limits);
            }
            None => {}
        }
        self.refresh(hwnd);
    }

    fn released(&mut self, hwnd: HWND, at: (i32, i32)) {
        if let Some(button) = self.held.take().filter(|&b| self.button_at(at) == Some(b)) {
            self.click(hwnd, button);
        }
        if let (Some(Gesture::Draw(stroke)), Some(open)) = (self.gesture.take(), &mut self.open) {
            open.doc.add_stroke(stroke);
        }
        let _ = unsafe { ReleaseCapture() };
        self.refresh(hwnd);
    }

    fn paint(&mut self, target: HDC) {
        let client = self.client;
        if client.is_empty() {
            return;
        }
        // Kept only while dragging, when every mouse move repaints.
        let mut buffer = match self.back.take().filter(|b| (b.w, b.h) == (client.w, client.h)) {
            Some(buffer) => buffer,
            None => match Canvas::new(client.w, client.h) {
                Ok(buffer) => buffer,
                Err(_) => return,
            },
        };
        self.paint_stage(&mut buffer);
        let (dc, fonts, theme, dpi) = (buffer.dc, &self.fonts, &self.theme, self.dpi);
        self.paint_bar(dc);
        if let Some(popup) = self.popup {
            self.paint_popup(dc, popup);
        }
        if let Some(button) = self.hover.filter(|_| self.tip) {
            draw_tip(dc, fonts, theme, dpi, tip_rect(dc, fonts, dpi, self.mouse, client.w, button.tip()), button.tip());
        }
        if let Some(notice) = self.notice {
            let at = (client.w / 2, client.h - self.px(68));
            draw_tip(dc, fonts, theme, dpi, tip_rect(dc, fonts, dpi, at, client.w, notice), notice);
        }
        buffer.copy_to(target, client);
        self.back = self.gesture.is_some().then_some(buffer);
    }

    fn paint_stage(&mut self, buffer: &mut Canvas) {
        let (dc, stage, theme) = (buffer.dc, self.stage(), self.theme);
        let Some(view) = self.view() else {
            fill(dc, stage, theme.empty);
            return self.paint_hint(dc, stage);
        };
        let around = if self.cropping() { theme.crop } else { theme.canvas };
        let Some(open) = &mut self.open else { return };
        let crop = open.doc.now.crop;
        let shown = view.to_window(crop);

        if view.scale == 1.0 && open.opaque {
            // Straight from the snip, no second copy needed.
            open.shown = None;
            fill(dc, stage, around);
            draw_image(dc, &open.image, crop, shown.x, shown.y);
        } else if open.shown.as_ref().is_none_or(|s| (s.crop, s.stage, s.around) != (crop, stage, around)) {
            // Smooth scaling is slow, so its result is kept.
            let Ok(canvas) = Canvas::new(stage.w.max(1), stage.h.max(1)) else { return };
            canvas.fill(Rect::new(0, 0, stage.w, stage.h), around);
            let to = Rect::new(shown.x - stage.x, shown.y - stage.y, shown.w, shown.h);
            Painter::on(canvas.dc).image(&Bitmap::read(&open.image), crop, to);
            open.shown = Some(Shown { crop, stage, around, canvas });
        }
        if let Some(Shown { canvas, .. }) = &open.shown {
            let _ = unsafe { BitBlt(dc, stage.x, stage.y, stage.w, stage.h, Some(canvas.dc), 0, 0, SRCCOPY) };
        }

        let drawing = match &self.gesture {
            Some(Gesture::Draw(stroke)) => Some(stroke),
            _ => None,
        };
        let strokes = open.doc.now.strokes.iter().map(|s| &**s).chain(drawing);
        let width = buffer.w;
        draw_strokes(buffer.pixels_mut(), width, FORMAT_RGB, shown, view, strokes);
        if self.cropping() {
            self.paint_crop(dc, shown, view.to_window(self.frame));
        }
    }

    fn paint_hint(&self, dc: HDC, stage: Rect) {
        let fonts = &self.fonts;
        let key = if self.hotkey { "Alt + Shift + S" } else { "New" };
        let parts = [("Press ", fonts.text), (key, fonts.bold), (" to start a snip", fonts.text)];
        let widths = parts.map(|(s, font)| text_width(dc, font, s));
        // A little above the middle, as in Snipping Tool.
        let mut at = Rect::new((stage.w - widths.iter().sum::<i32>()) / 2, stage.y - self.px(14), 0, stage.h);
        for ((s, font), w) in parts.into_iter().zip(widths) {
            at.w = w;
            text(dc, font, s, at, self.theme.text, LEFT);
            at.x += w;
        }
    }

    /// Darkens what gets cut off and draws the handles, just outside `f`.
    fn paint_crop(&self, dc: HDC, shown: Rect, f: Rect) {
        let painter = Painter::on(dc);
        for cut_off in [
            Rect::new(shown.x, shown.y, shown.w, f.y - shown.y),
            Rect::new(shown.x, f.bottom(), shown.w, shown.bottom() - f.bottom()),
            Rect::new(shown.x, f.y, f.x - shown.x, f.h),
            Rect::new(f.right(), f.y, shown.right() - f.right(), f.h),
        ] {
            painter.rect(cut_off, 0x9900_0000);
        }
        drop(painter);
        frame(dc, f, 1, 0xFFFFFF);
        let (thick, long) = (self.px(4), self.px(24));
        let painter = Painter::on(dc);
        let handle = |x, y, w, h| painter.round_rect(Rect::new(x, y, w, h), 1.0, 0xFFFF_FFFF);
        for y in [f.y - thick, f.bottom()] {
            for x in [f.x - thick, f.right() + thick - long] {
                handle(x, y, long, thick);
            }
        }
        for x in [f.x - thick, f.right()] {
            for y in [f.y - thick, f.bottom() + thick - long] {
                handle(x, y, thick, long);
            }
        }
        for y in [f.y - 1 - thick, f.bottom() + 1] {
            handle(f.x + (f.w - long) / 2, y, long, thick);
        }
        for x in [f.x - 1 - thick, f.right() + 1] {
            handle(x, f.y + (f.h - long) / 2, thick, long);
        }
    }

    fn touch(&self, button: Button) -> Touch {
        match (self.held, self.hover) {
            (Some(held), _) if held == button => Touch::Pressed,
            (_, Some(hover)) if hover == button => Touch::Hover,
            _ => Touch::None,
        }
    }

    fn paint_bar(&self, dc: HDC) {
        let (theme, fonts, dpi) = (&self.theme, &self.fonts, self.dpi);
        let px = |length| self.px(length);
        fill(dc, Rect::new(0, 0, self.client.w, self.bar()), theme.bar);
        fill(dc, Rect::new(0, self.bar(), self.client.w, 1), theme.divider);
        let (buttons, lines) = self.toolbar();
        lines.into_iter().for_each(|r| fill(dc, r, theme.divider));
        for (button, r) in buttons {
            let touch = self.touch(button);
            if button == Button::New {
                let rgb = if touch == Touch::None { theme.button } else { theme.button_hover };
                surface(dc, dpi, r, 4, rgb, 0xFF00_0000 | theme.button_border);
                let plus = Rect::new(r.x + px(11), r.y, px(16), r.h);
                icon(dc, fonts.icon, button.icon(), raised(plus), theme.accent);
                if self.open.is_none() {
                    text(dc, fonts.text, "New", Rect::new(r.x + px(35), r.y, r.w, r.h), theme.text, LEFT);
                }
                continue;
            }
            let active = match button {
                Button::Ink(ink) => self.tool == Tool::Ink(ink),
                Button::Eraser => self.tool == Tool::Eraser,
                _ => false,
            };
            let ink = if self.enabled(button) { back(dc, theme, dpi, r, touch, active) } else { theme.disabled };
            if active {
                let arrow = Rect::new(r.x, r.bottom() - px(11), r.w, px(11));
                icon(dc, fonts.small_icon, ARROW_ICON, arrow, theme.tool);
            }
            match button {
                Button::Mode | Button::Delay => {
                    let at = raised(Rect::new(r.x + px(12), r.y, px(16), r.h));
                    if button == Button::Mode {
                        icon(dc, fonts.icon, self.mode.icon(), at, ink);
                    } else {
                        self.delay_icon(dc, self.delay, at, ink);
                    }
                    let dip = if touch == Touch::Pressed { px(2) } else { 0 };
                    icon(dc, fonts.small_icon, ARROW_ICON, Rect::new(r.x + px(33), r.y + dip, px(11), r.h), theme.faint);
                }
                Button::More => {
                    // The dots of the icon font are smaller.
                    let real = |length: f32| length * dpi as f32 / 96.0;
                    let painter = Painter::on(dc);
                    for x in [-6.6, 0.0, 6.6] {
                        let x = r.x as f32 + r.w as f32 / 2.0 + real(x);
                        painter.dot(Point { x, y: r.y as f32 + r.h as f32 / 2.0 }, real(1.7), 0xFF00_0000 | ink);
                    }
                }
                Button::Ink(tool) => {
                    // The coloured part of the pen is a symbol of its own.
                    let (part, style) = match tool {
                        Ink::Pen => ('\u{E88F}', self.pen),
                        Ink::Highlighter => ('\u{E891}', self.highlighter),
                    };
                    icon(dc, fonts.icon, part, r, style.color);
                    icon(dc, fonts.icon, button.icon(), r, ink);
                }
                _ => icon(dc, fonts.icon, button.icon(), r, ink),
            }
        }
    }

    /// Clock, or a stopwatch with the seconds in its corner.
    fn delay_icon(&self, dc: HDC, seconds: u32, at: Rect, rgb: u32) {
        let fonts = &self.fonts;
        if seconds == 0 {
            return icon(dc, fonts.icon, '\u{E823}', at, rgb);
        }
        let digits = seconds.to_string();
        let w = text_width(dc, fonts.small_text, &digits);
        let middle = at.y + at.h / 2;
        let corner = Rect::new(at.right() + 1 - w, middle - self.px(1), w, self.px(10));
        unsafe {
            ExcludeClipRect(dc, corner.x - 1, corner.y, corner.right(), corner.bottom());
            icon(dc, fonts.icon, '\u{E916}', at, rgb);
            SelectClipRgn(dc, None);
        }
        text(dc, fonts.small_text, &digits, corner, rgb, CENTERED | DT_NOCLIP);
    }

    fn paint_popup(&self, dc: HDC, popup: Popup) {
        let (theme, fonts, dpi) = (&self.theme, &self.fonts, self.dpi);
        let px = |length| self.px(length);
        let touch = |i| self.touch(Button::Row(i));
        let panel_border = 0xFF00_0000 | theme.panel_border;
        match popup {
            Popup::Modes => {
                let chosen = Mode::ALL.iter().position(|&m| m == self.mode).unwrap_or(0);
                self.list(popup).draw(dc, fonts, theme, dpi, Mode::ALL.map(Mode::label), chosen, touch, |i, r, ink| {
                    icon(dc, fonts.icon, Mode::ALL[i].icon(), r, ink);
                });
            }
            Popup::Delays => {
                let chosen = DELAYS.iter().position(|&d| d == self.delay).unwrap_or(0);
                self.list(popup).draw(dc, fonts, theme, dpi, DELAY_LABELS, chosen, touch, |i, r, ink| {
                    self.delay_icon(dc, DELAYS[i], r, ink);
                });
            }
            Popup::More => {
                let (frame, rows) = self.rows(popup);
                surface(dc, dpi, frame, 8, theme.list, theme.list_border);
                for (i, (r, &(glyph, label, shortcut))) in rows.into_iter().zip(self.menu()).enumerate() {
                    let ink = back(dc, theme, dpi, r, touch(i), false);
                    icon(dc, fonts.icon, glyph, raised(Rect::new(frame.x + 1 + px(12), r.y, px(16), r.h)), ink);
                    text(dc, fonts.text, label, raised(Rect::new(frame.x + px(38), r.y, r.w, r.h)), ink, LEFT);
                    let shortcut = if label == SHORTCUTS {
                        if shortcuts::enabled() { "On" } else { "Off" }
                    } else {
                        shortcut
                    };
                    let w = text_width(dc, fonts.small_text, shortcut);
                    let at = Rect::new(frame.right() - 1 - px(12) - w, r.y, w, r.h);
                    text(dc, fonts.small_text, shortcut, at, theme.faint, LEFT);
                }
            }
            Popup::Eraser => {
                let (frame, rows) = self.rows(popup);
                surface(dc, dpi, frame, 4, theme.list, panel_border);
                let ink = back(dc, theme, dpi, rows[0], touch(0), false);
                icon(dc, fonts.icon, '\u{E74D}', Rect::new(frame.x + 1 + px(14), frame.y, px(16), frame.h), ink);
                let label = Rect::new(frame.x + 1 + px(42), frame.y, frame.w, frame.h);
                text(dc, fonts.text, "Erase all ink", label, ink, LEFT);
            }
            Popup::Ink(ink) => {
                let panel = self.panel(ink);
                surface(dc, dpi, panel.frame, 4, theme.list, panel_border);
                self.paint_panel(dc, ink, &panel);
            }
        }
    }

    fn paint_panel(&self, dc: HDC, ink: Ink, panel: &Panel) {
        let (theme, fonts) = (&self.theme, &self.fonts);
        let real = |length: f32| length * self.dpi as f32 / 96.0;
        let title = Rect::new(panel.size_label.x, panel.frame.y + self.px(9), panel.size_label.w, panel.size_label.h);
        text(dc, fonts.bold, "Colors", title, theme.text, LEFT);
        text(dc, fonts.bold, "Size", panel.size_label, theme.text, LEFT);

        let style = if ink == Ink::Pen { self.pen } else { self.highlighter };
        let p = Painter::on(dc);
        for (cell, &color) in panel.colors.iter().zip(colors(ink)) {
            let center = Point { x: cell.x as f32 + cell.w as f32 / 2.0, y: cell.y as f32 + cell.h as f32 / 2.0 };
            let chosen = color == style.color;
            p.dot(center, real(if chosen { 16.4 } else { 18.0 }), 0xFF00_0000 | color);
            if chosen {
                p.ring(center, real(19.0), real(2.0), 0xFF00_0000 | theme.text);
            }
        }

        let place = |(x, y): (f32, f32)| Point { x: panel.frame.x as f32 + real(x), y: panel.sample as f32 + real(y) };
        let sample = [
            (37.0, 9.5), (60.0, -4.5), (87.0, -11.0), (129.0, -9.5), (170.0, 5.0), (212.0, 11.5), (254.0, 5.5),
            (285.0, -11.5),
        ];
        let sample = sample.map(place);
        p.curve(&sample, real(style.width), 0xFF00_0000 | style.color, ink);

        let (min, max) = widths(ink);
        let (track, reach) = (panel.track, self.px(9));
        let x = track.x + reach + ((style.width - min) / (max - min) * (track.w - 2 * reach) as f32) as i32;
        let thumb = Point { x: x as f32, y: track.y as f32 + track.h as f32 / 2.0 };
        p.round_rect(track, real(2.0), 0xFF00_0000 | theme.track);
        p.round_rect(Rect::new(track.x, track.y, x - track.x, track.h), real(2.0), 0xFF00_0000 | theme.accent);
        p.dot(thumb, real(11.0), 0xFF00_0000 | theme.thumb);
        p.dot(thumb, real(5.0), 0xFF00_0000 | theme.accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_applies_drawings_and_crop_and_nothing_else() {
        crate::gfx::start().unwrap();
        const WHITE: u32 = 0xFFFF_FFFF;
        // White above, black below.
        let px = [[WHITE; 40 * 12].as_slice(), &[0xFF00_0000; 40 * 18]].concat();
        let image = Arc::new(Image { w: 40, h: 30, px });
        let mut open = Open { doc: Document::new(40, 30), image, opaque: true, shown: None };
        assert_eq!(open.export(), *open.image, "no edits, no changes");

        let down = |x: f32| vec![Point { x, y: 0.0 }, Point { x, y: 30.0 }];
        let pen = Stroke { ink: Ink::Pen, color: 0xD13438, width: 4.0, points: down(15.0) };
        let marker = Stroke { ink: Ink::Highlighter, color: 0xFFE600, width: 4.0, points: down(25.0) };
        open.doc.add_stroke(pen);
        open.doc.add_stroke(marker);
        open.doc.crop_to(Rect::new(10, 5, 20, 12));

        let out = open.export();
        assert_eq!((out.w, out.h), (20, 12));
        let row = &out.px[6 * 20..7 * 20];
        assert_eq!((row[0], row[5], row[10]), (WHITE, 0xFFD1_3438, WHITE));
        assert_eq!((row[15], out.px[9 * 20 + 15]), (0xFFFF_E600, 0xFF00_0000), "the highlighter never covers dark text");
        assert!(out.is_opaque());

        open.doc.undo();
        assert_eq!(open.export().w, 40, "undo brings the cropped part back");
    }
}
