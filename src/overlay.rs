//! Full-screen selection overlay: frozen desktop, dimmed, with a small bar for
//! the snipping mode. Sizes, colours and behaviour of the bar are taken from
//! Snipping Tool, without its photo/video switch.

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

use crate::capture::{self, Shot};
use crate::gfx::*;
use crate::model::{DIMMED, Rect, fade, shade};
use crate::output;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Rectangle,
    Window,
    Fullscreen,
    Freeform,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Rectangle, Self::Window, Self::Fullscreen, Self::Freeform];

    pub fn icon(self) -> char {
        match self {
            Self::Rectangle => '\u{F407}',
            Self::Window => '\u{F7ED}',
            Self::Fullscreen => '\u{E9A6}',
            Self::Freeform => '\u{F408}',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Window => "Window",
            Self::Fullscreen => "Full screen",
            Self::Freeform => "Freeform",
        }
    }
}

const CLOSE_ICON: char = '\u{E711}';
pub const ARROW_ICON: char = '\u{E70D}';
/// A press that moves less than this is a click, not a selection.
const MIN_DRAG: i32 = 3;

/// Rows drawn at a time. One small buffer instead of a second screen image,
/// and it fits the processor cache.
const BAND: i32 = 128;
const FADE_TIMER: usize = 1;
const TIP_TIMER: usize = 2;

/// What the mouse can hit on the bar.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Modes,
    Close,
    /// Row of the open mode list.
    Row(Mode),
}

impl Part {
    fn tip(self) -> &'static str {
        match self {
            Self::Modes => "Snipping mode",
            Self::Close => "Close",
            Self::Row(_) => "",
        }
    }
}

/// Places on the bar, and of the list that opens over it.
struct Bar {
    frame: Rect,
    modes: Rect,
    divider: Rect,
    close: Rect,
    list: List,
}

impl Bar {
    fn new(center: i32, top: i32, dpi: u32) -> Self {
        let px = |length| scaled(length, dpi);
        let (side, gap, height) = (1 + px(4), px(8), px(32));
        let w = side + px(56) + gap + 1 + gap + height + side;
        let frame = Rect::new(center - w / 2, top, w, height + 2 * (1 + px(6)));
        let y = frame.y + 1 + px(6);
        let modes = Rect::new(frame.x + side, y, px(56), height);
        let divider = Rect::new(modes.right() + gap, y + px(4), 1, px(24));
        let close = Rect::new(divider.right() + gap, y, height, height);
        let list = List::new(modes.x, frame.y, 114, dpi);
        Self { frame, modes, divider, close, list }
    }
}

/// A finished selection.
pub struct Snip {
    pub image: Image,
    pub copied: bool,
}

struct Overlay {
    shot: Shot,
    band: Canvas,
    /// Brightness of everything outside the selection.
    level: u8,
    opened: Instant,
    windows: Vec<Rect>,
    mode: Mode,
    theme: Theme,
    fonts: Fonts,
    dpi: u32,
    bar: Bar,
    list_open: bool,
    hover: Option<Part>,
    pressed: Option<Part>,
    mouse: (i32, i32),
    /// Empty while no hint shows.
    tip: Rect,
    /// Part shown at full brightness.
    lit: Rect,
    anchor: Option<(i32, i32)>,
    path: Vec<(i32, i32)>,
    outcome: Option<Option<Image>>,
}

thread_local! {
    static STATE: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    // A failed borrow means the overlay is handling a message right now.
    STATE.with(|s| s.try_borrow().map_or(true, |s| s.is_some()))
}

/// Lets the user pick part of the screen. `None` means cancelled.
pub fn run(mode: Mode) -> Result<Option<Snip>> {
    let shot = Shot::take()?;
    if mode == Mode::Fullscreen {
        return Ok(Some(Snip { image: shot.crop(shot.whole()), copied: false }));
    }
    let area = shot.area;
    let overlay = Overlay::new(shot, mode)?;
    STATE.set(Some(overlay));
    let result = unsafe { show(area) };
    // Releases the screen image as well.
    STATE.take();
    result
}

unsafe fn show(area: Rect) -> Result<Option<Snip>> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class = w!("SnipOverlay");
        // Registering again after the first snip fails harmlessly.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Snip"), WS_POPUP,
            area.x, area.y, area.w, area.h, None, None, Some(instance), None,
        )?;
        let off = BOOL::from(true);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, (&raw const off).cast(), 4);
        // Picture first: taking the focus is slow and can wait until it shows.
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        let _ = UpdateWindow(hwnd);
        // Snipping Tool fades even when animations are off in Windows.
        STATE.with_borrow_mut(|s| s.iter_mut().for_each(|o| o.opened = Instant::now()));
        SetTimer(Some(hwnd), FADE_TIMER, USER_TIMER_MINIMUM, None);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while STATE.with_borrow(|s| s.as_ref().is_some_and(|o| o.outcome.is_none())) {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // Hand WM_QUIT on to the main loop.
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let image = STATE.with_borrow_mut(|s| s.as_mut()?.outcome.take()?);
        // Closing the overlay is slow too, so the copy goes first. If it fails
        // the editor tries again and reports the reason.
        let snip = image.map(|image| Snip { copied: output::copy(hwnd, &image).is_ok(), image });
        DestroyWindow(hwnd)?;
        Ok(snip)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let handled = STATE.with(|s| s.try_borrow_mut().ok()?.as_mut()?.handle(hwnd, msg, wp, lp));
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

pub fn mouse(lp: LPARAM) -> (i32, i32) {
    // Signed 16-bit halves: negative during a drag past the left or top edge.
    (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32)
}

impl Overlay {
    fn new(shot: Shot, mode: Mode) -> Result<Self> {
        let band = Canvas::new(shot.area.w, BAND)?;
        let windows = capture::windows()
            .into_iter()
            .map(|r| Rect::new(r.x - shot.area.x, r.y - shot.area.y, r.w, r.h).intersect(shot.whole()))
            .filter(|r| !r.is_empty())
            .collect();

        // The bar goes on the monitor the user is looking at.
        let (monitor, dpi) = unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let handle = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(handle, &mut info);
            let (mut dpi, mut same) = (96, 0);
            let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
            (from_win(info.rcMonitor), dpi)
        };
        let bar = Bar::new(
            monitor.x - shot.area.x + monitor.w / 2,
            monitor.y - shot.area.y + scaled(8, dpi),
            dpi,
        );

        Ok(Self {
            shot,
            band,
            level: fade(0),
            opened: Instant::now(),
            windows,
            mode,
            theme: Theme::system(),
            fonts: Fonts::new(dpi),
            dpi,
            bar,
            list_open: false,
            hover: None,
            pressed: None,
            mouse: (0, 0),
            tip: Rect::default(),
            lit: Rect::default(),
            anchor: None,
            path: Vec::new(),
            outcome: None,
        })
    }

    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                self.paint(dc, from_win(ps.rcPaint));
                let _ = EndPaint(hwnd, &ps);
            },
            WM_TIMER if wp.0 == TIP_TIMER => {
                let _ = unsafe { KillTimer(Some(hwnd), TIP_TIMER) };
                self.show_tip(hwnd);
            }
            WM_TIMER => {
                let level = fade(self.opened.elapsed().as_millis());
                if level != self.level {
                    self.level = level;
                    self.redraw(hwnd, self.shot.whole());
                }
                if level == DIMMED {
                    let _ = unsafe { KillTimer(Some(hwnd), FADE_TIMER) };
                }
            }
            WM_SETCURSOR => unsafe {
                let cross = self.hover.is_none() && !self.list_open && self.mode != Mode::Window;
                SetCursor(LoadCursorW(None, if cross { IDC_CROSS } else { IDC_ARROW }).ok());
                return Some(LRESULT(1));
            },
            WM_MOUSEMOVE => self.moved(hwnd, mouse(lp)),
            WM_LBUTTONDOWN => self.pressed(hwnd, mouse(lp)),
            WM_LBUTTONUP => self.released(hwnd, mouse(lp)),
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 && self.list_open => self.open_list(hwnd, false),
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => self.outcome = Some(None),
            // The frozen picture no longer matches the screen layout.
            WM_CLOSE | WM_DISPLAYCHANGE => self.outcome = Some(None),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn redraw(&self, hwnd: HWND, r: Rect) {
        // Room for the border and the freeform line around the area.
        let r = to_win(r.inflate(scaled(4, self.dpi)));
        let _ = unsafe { InvalidateRect(Some(hwnd), Some(&r), false) };
    }

    fn light(&mut self, hwnd: HWND, r: Rect) {
        if r != self.lit {
            self.redraw(hwnd, self.lit.union(r));
            self.lit = r;
        }
    }

    fn window_at(&self, (x, y): (i32, i32)) -> Rect {
        self.windows.iter().copied().find(|r| r.contains(x, y)).unwrap_or_default()
    }

    /// Dragged rectangle. The far edge is not included, as in Snipping Tool.
    fn selection(&self, to: (i32, i32)) -> Rect {
        let from = self.anchor.unwrap_or(to);
        Rect::from_corners(from, to).intersect(self.shot.whole())
    }

    fn moved(&mut self, hwnd: HWND, at: (i32, i32)) {
        if self.anchor.is_some() {
            match self.mode {
                Mode::Rectangle => self.light(hwnd, self.selection(at)),
                Mode::Freeform => {
                    if let Some(&last) = self.path.last().filter(|&&last| last != at) {
                        self.path.push(at);
                        self.redraw(hwnd, Rect::from_corners(last, at));
                    }
                }
                _ => {}
            }
            return;
        }
        self.mouse = at;
        self.point_at(hwnd, self.part_at(at));
        if self.mode == Mode::Window {
            let over_bar = self.list_open || self.bar.frame.contains(at.0, at.1);
            self.light(hwnd, if over_bar { Rect::default() } else { self.window_at(at) });
        }
    }

    /// Everything the bar can cover.
    fn bar_area(&self) -> Rect {
        self.bar.frame.union(self.bar.list.frame).union(self.tip)
    }

    fn part_at(&self, (x, y): (i32, i32)) -> Option<Part> {
        if self.list_open {
            return self.bar.list.row_at((x, y)).map(|i| Part::Row(Mode::ALL[i]));
        }
        let parts = [(self.bar.modes, Part::Modes), (self.bar.close, Part::Close)];
        parts.into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, part)| part)
    }

    fn point_at(&mut self, hwnd: HWND, part: Option<Part>) {
        if part == self.hover {
            return;
        }
        self.redraw(hwnd, self.bar_area());
        self.hover = part;
        self.tip = Rect::default();
        unsafe {
            let _ = KillTimer(Some(hwnd), TIP_TIMER);
            if matches!(part, Some(Part::Modes | Part::Close)) {
                SetTimer(Some(hwnd), TIP_TIMER, TIP_DELAY, None);
            }
        }
    }

    fn show_tip(&mut self, hwnd: HWND) {
        let Some(part) = self.hover else { return };
        self.tip = tip_rect(self.band.dc, &self.fonts, self.dpi, self.mouse, self.shot.area.w, part.tip());
        self.redraw(hwnd, self.tip);
    }

    fn open_list(&mut self, hwnd: HWND, open: bool) {
        self.point_at(hwnd, None);
        self.list_open = open;
        self.redraw(hwnd, self.bar_area());
    }

    fn pressed(&mut self, hwnd: HWND, at: (i32, i32)) {
        self.pressed = self.part_at(at);
        if self.pressed.is_some() {
            self.redraw(hwnd, self.bar_area());
        } else if self.list_open {
            // A click elsewhere only closes the list.
            if !self.bar.list.frame.contains(at.0, at.1) {
                self.open_list(hwnd, false);
            }
        } else if !self.bar.frame.contains(at.0, at.1) {
            self.anchor = Some(at);
            self.path = vec![at];
            unsafe { SetCapture(hwnd) };
            self.redraw(hwnd, self.bar_area());
        }
    }

    /// Runs a button once the mouse is let go on it.
    fn click(&mut self, hwnd: HWND, part: Part) {
        match part {
            Part::Modes => self.open_list(hwnd, true),
            Part::Close => self.outcome = Some(None),
            Part::Row(Mode::Fullscreen) => self.outcome = Some(Some(self.shot.crop(self.shot.whole()))),
            Part::Row(mode) => {
                self.mode = mode;
                self.open_list(hwnd, false);
            }
        }
    }

    fn released(&mut self, hwnd: HWND, at: (i32, i32)) {
        if let Some(part) = self.pressed.take() {
            self.redraw(hwnd, self.bar_area());
            if self.part_at(at) == Some(part) {
                self.click(hwnd, part);
            }
            return;
        }
        let Some(from) = self.anchor else { return };
        let _ = unsafe { ReleaseCapture() };
        let image = match self.mode {
            Mode::Rectangle => {
                let far = (at.0 - from.0).abs().max((at.1 - from.1).abs()) >= MIN_DRAG;
                far.then(|| self.shot.crop(self.selection(at)))
            }
            Mode::Window => {
                let r = self.window_at(at);
                (!r.is_empty()).then(|| self.shot.crop(r))
            }
            Mode::Freeform => {
                let r = crate::model::bounds(&self.path).intersect(self.shot.whole());
                (r.w >= MIN_DRAG && r.h >= MIN_DRAG).then(|| self.shot.lasso(&self.path))
            }
            Mode::Fullscreen => None,
        };
        if image.is_some() {
            self.outcome = Some(image);
        } else {
            // Only a click: stay open and let the user try again.
            self.anchor = None;
            self.path.clear();
            self.lit = Rect::default();
            self.redraw(hwnd, self.shot.whole());
        }
    }

    fn paint(&mut self, target: HDC, dirty: Rect) {
        for y in (dirty.y..dirty.bottom()).step_by(BAND as usize) {
            let part = Rect::new(dirty.x, y, dirty.w, BAND.min(dirty.bottom() - y));
            self.draw(part);
            self.band.copy_to(target, part);
        }
    }

    /// Draws one part of the screen, at most `BAND` rows, into the buffer.
    fn draw(&mut self, dirty: Rect) {
        let (stride, w) = (self.shot.area.w as usize, dirty.w as usize);
        let (source, target) = (self.shot.canvas.pixels(), self.band.pixels_mut());
        for row in 0..dirty.h as usize {
            let (from, to) = ((dirty.y as usize + row) * stride + dirty.x as usize, row * stride + dirty.x as usize);
            shade(&mut target[to..to + w], &source[from..from + w], self.level);
        }
        let dc = self.band.dc;
        // From here on the buffer is addressed in screen positions.
        let _ = unsafe { SetWindowOrgEx(dc, 0, dirty.y, None) };
        if !self.lit.is_empty() {
            self.shot.canvas.copy_to(dc, self.lit.intersect(dirty));
            frame(dc, self.lit, scaled(2, self.dpi), 0xFFFFFF);
        }
        if self.path.len() > 1 && self.mode == Mode::Freeform {
            Painter::on(dc).polyline(&self.path, scaled(2, self.dpi) as f32, 0xFFFF_FFFF);
        }
        // The bar gets out of the way while selecting.
        if self.anchor.is_none() && !dirty.intersect(self.bar_area()).is_empty() {
            self.draw_bar(dc);
        }
    }

    fn draw_bar(&self, dc: HDC) {
        let (bar, theme, fonts, dpi) = (&self.bar, &self.theme, &self.fonts, self.dpi);
        let px = |length| scaled(length, dpi);
        let touch = |part| match (self.pressed, self.hover) {
            (Some(p), _) if p == part => Touch::Pressed,
            (_, Some(h)) if h == part => Touch::Hover,
            _ => Touch::None,
        };

        surface(dc, dpi, bar.frame, 8, theme.overlay, theme.overlay_border);
        let ink = back(dc, theme, dpi, bar.modes, touch(Part::Modes), false);
        let place = Rect::new(bar.modes.x + px(12), bar.modes.y, px(16), bar.modes.h);
        icon(dc, fonts.icon, self.mode.icon(), raised(place), ink);
        // The arrow dips while the button is held.
        let dip = if self.pressed == Some(Part::Modes) { px(2) } else { 0 };
        let place = Rect::new(bar.modes.x + px(33), bar.modes.y + dip, px(11), bar.modes.h);
        icon(dc, fonts.small_icon, ARROW_ICON, place, theme.faint);
        fill(dc, bar.divider, theme.divider);
        let ink = back(dc, theme, dpi, bar.close, touch(Part::Close), false);
        icon(dc, fonts.icon, CLOSE_ICON, bar.close, ink);

        if self.list_open {
            let chosen = Mode::ALL.iter().position(|&m| m == self.mode).unwrap_or(0);
            bar.list.draw(
                dc, fonts, theme, dpi, Mode::ALL.map(Mode::label), chosen, |i| touch(Part::Row(Mode::ALL[i])),
                |i, r, ink| icon(dc, fonts.icon, Mode::ALL[i].icon(), r, ink),
            );
        }
        if !self.tip.is_empty() {
            draw_tip(dc, fonts, theme, dpi, self.tip, self.hover.map_or("", Part::tip));
        }
    }
}
