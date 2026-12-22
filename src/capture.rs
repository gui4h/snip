//! Screen capture and the list of windows that can be snipped.

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{BitBlt, GetDC, ReleaseDC, SRCCOPY};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result};

use crate::gfx::{Canvas, Image, from_win};
use crate::model::{Rect, bounds, mask_outside};

/// All monitors together. The origin is negative when a monitor sits left of
/// or above the primary one.
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// A frozen picture of the desktop. Rectangles handed out or taken in are
/// relative to its top-left corner, not to the primary monitor.
pub struct Shot {
    pub area: Rect,
    pub canvas: Canvas,
}

impl Shot {
    pub fn take() -> Result<Self> {
        let area = virtual_screen();
        let canvas = Canvas::new(area.w, area.h)?;
        unsafe {
            let screen = GetDC(None);
            let copied = BitBlt(canvas.dc, 0, 0, area.w, area.h, Some(screen), area.x, area.y, SRCCOPY);
            ReleaseDC(None, screen);
            copied?;
        }
        Ok(Self { area, canvas })
    }

    pub fn whole(&self) -> Rect {
        Rect::new(0, 0, self.area.w, self.area.h)
    }

    pub fn crop(&self, r: Rect) -> Image {
        let r = r.intersect(self.whole());
        let (stride, source) = (self.area.w as usize, self.canvas.pixels());
        let mut px = Vec::with_capacity((r.w * r.h) as usize);
        for y in r.y..r.bottom() {
            let start = y as usize * stride + r.x as usize;
            // GDI leaves alpha at zero; a screen is fully opaque.
            px.extend(source[start..start + r.w as usize].iter().map(|p| p | 0xFF00_0000));
        }
        Image { w: r.w, h: r.h, px }
    }

    /// Bounding box of the path with everything outside it transparent.
    pub fn lasso(&self, path: &[(i32, i32)]) -> Image {
        let area = bounds(path).intersect(self.whole());
        let mut image = self.crop(area);
        let local: Vec<_> = path.iter().map(|&(x, y)| (x - area.x, y - area.y)).collect();
        mask_outside(&mut image.px, image.w as usize, &local);
        image
    }
}

/// Visible top-level windows from front to back, in screen coordinates.
pub fn windows() -> Vec<Rect> {
    unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(found.0 as *mut Vec<Rect>);
            // Click-through windows (screen filters, game overlays) cover
            // everything but are not what the user points at.
            let passive = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
            if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && !passive {
                // Cloaked: suspended store apps and other virtual desktops.
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
                // Unlike GetWindowRect, this leaves out the invisible resize border.
                let mut r = RECT::default();
                let size = size_of::<RECT>() as u32;
                let bounds = (&raw mut r).cast::<c_void>();
                let known = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, bounds, size);
                let r = from_win(r);
                if cloaked == 0 && known.is_ok() && !r.is_empty() {
                    found.push(r);
                }
            }
        }
        true.into()
    }
    let mut found = Vec::new();
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    found
}
