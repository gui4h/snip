//! Thin drawing layer: GDI for pixels and text, GDI+ for smooth shapes.
//!
//! GDI+ is always used through the `gp` alias. Importing it with `*` would
//! replace `Ok` from the standard prelude with a GDI+ status code.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::{null, null_mut};

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus as gp;
use windows::core::{Error, PCWSTR, Result, w};

use crate::model::{Ink, Point, Rect, Stroke, View, bounds};

/// `PixelFormat32bppARGB`; the `windows` crate does not export these macros.
pub const FORMAT_ARGB: i32 = 0x0026_200A;
/// `PixelFormat32bppRGB`, for screen buffers, where GDI leaves the alpha unset.
pub const FORMAT_RGB: i32 = 0x0002_2009;

/// Starts GDI+ for the lifetime of the process.
pub fn start() -> Result<()> {
    let input = gp::GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    let mut token = 0;
    let status = unsafe { gp::GdiplusStartup(&mut token, &input, null_mut()) };
    if status == gp::Ok { Ok(()) } else { Err(Error::from_thread()) }
}

pub fn to_win(r: Rect) -> RECT {
    RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

pub fn from_win(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

/// Converts 0xRRGGBB to the 0xBBGGRR order GDI expects.
pub fn colorref(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16 & 0xFF))
}

/// 32 bits per pixel, top row first.
fn header(w: i32, h: i32) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    }
}

/// Memory bitmap with its own device context, 32 bits per pixel, top row first.
pub struct Canvas {
    pub dc: HDC,
    pub w: i32,
    pub h: i32,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u32,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        let info = BITMAPINFO { bmiHeader: header(w, h), ..Default::default() };
        unsafe {
            let mut bits: *mut c_void = null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self { dc, w, h, bitmap, previous, bits: bits.cast() })
        }
    }

    pub fn pixels(&self) -> &[u32] {
        unsafe {
            // GDI batches calls; finish them before reading memory directly.
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize)
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }

    /// Copies `part` of this canvas to the same place in `target`.
    pub fn copy_to(&self, target: HDC, part: Rect) {
        unsafe {
            let _ = BitBlt(target, part.x, part.y, part.w, part.h, Some(self.dc), part.x, part.y, SRCCOPY);
        }
    }

    pub fn fill(&self, r: Rect, rgb: u32) {
        fill(self.dc, r, rgb);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn fill(dc: HDC, r: Rect, rgb: u32) {
    unsafe {
        // The stock DC brush recolours without creating an object per call.
        SetDCBrushColor(dc, colorref(rgb));
        FillRect(dc, &to_win(r), HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}

/// Solid border drawn just outside `r`.
pub fn frame(dc: HDC, r: Rect, thick: i32, rgb: u32) {
    let o = r.inflate(thick);
    fill(dc, Rect::new(o.x, o.y, o.w, thick), rgb);
    fill(dc, Rect::new(o.x, r.bottom(), o.w, thick), rgb);
    fill(dc, Rect::new(o.x, r.y, thick, r.h), rgb);
    fill(dc, Rect::new(r.right(), r.y, thick, r.h), rgb);
}

/// Image in memory: 0xAARRGGBB, alpha not premultiplied, top row first.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl Image {
    pub fn is_opaque(&self) -> bool {
        self.px.iter().all(|p| p >> 24 == 0xFF)
    }

    /// `r` must lie inside the image.
    pub fn crop(&self, r: Rect) -> Self {
        let rows = self.px.chunks_exact(self.w as usize).skip(r.y as usize).take(r.h as usize);
        let px = rows.flat_map(|row| &row[r.x as usize..r.right() as usize]).copied().collect();
        Self { w: r.w, h: r.h, px }
    }
}

/// Draws the part `from` of an opaque image unscaled at `x`, `y`.
pub fn draw_image(dc: HDC, image: &Image, from: Rect, x: i32, y: i32) {
    let info = BITMAPINFO { bmiHeader: header(image.w, from.h), ..Default::default() };
    // Starting at the first row needed keeps clear of the special rules GDI
    // has for the vertical offset of top-down images.
    let rows = &image.px[(from.y * image.w) as usize..];
    unsafe {
        StretchDIBits(
            dc, x, y, from.w, from.h, from.x, 0, from.w, from.h, Some(rows.as_ptr().cast()), &info, DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

/// GDI+ bitmap over borrowed pixels. Nothing is copied.
pub struct Bitmap<'a> {
    pub raw: *mut gp::GpBitmap,
    _pixels: PhantomData<&'a [u32]>,
}

impl<'a> Bitmap<'a> {
    pub fn read(image: &'a Image) -> Self {
        Self::over(image.px.as_ptr(), image.w, image.h, FORMAT_ARGB)
    }

    pub fn write(image: &'a mut Image) -> Self {
        Self::over(image.px.as_mut_ptr(), image.w, image.h, FORMAT_ARGB)
    }

    fn over(px: *const u32, w: i32, h: i32, format: i32) -> Self {
        let mut raw = null_mut();
        unsafe { gp::GdipCreateBitmapFromScan0(w, h, w * 4, format, Some(px.cast()), &mut raw) };
        Self { raw, _pixels: PhantomData }
    }
}

impl Drop for Bitmap<'_> {
    fn drop(&mut self) {
        unsafe { gp::GdipDisposeImage(self.raw.cast()) };
    }
}

/// Antialiased drawing. Drop it before drawing GDI text on the same surface,
/// because GDI+ may still hold unfinished work.
pub struct Painter<'a> {
    g: *mut gp::GpGraphics,
    _target: PhantomData<&'a ()>,
}

impl<'a> Painter<'a> {
    pub fn on(dc: HDC) -> Self {
        let mut g = null_mut();
        unsafe { gp::GdipCreateFromHDC(dc, &mut g) };
        Self::ready(g)
    }

    pub fn on_bitmap(bitmap: &'a Bitmap) -> Self {
        let mut g = null_mut();
        unsafe { gp::GdipGetImageGraphicsContext(bitmap.raw.cast(), &mut g) };
        Self::ready(g)
    }

    fn ready(g: *mut gp::GpGraphics) -> Self {
        unsafe {
            gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
            gp::GdipSetPixelOffsetMode(g, gp::PixelOffsetModeHalf);
        }
        Self { g, _target: PhantomData }
    }

    /// Draws in image coordinates from here on.
    pub fn use_view(&self, view: View) {
        unsafe {
            gp::GdipTranslateWorldTransform(self.g, view.x, view.y, gp::MatrixOrderPrepend);
            gp::GdipScaleWorldTransform(self.g, view.scale, view.scale, gp::MatrixOrderPrepend);
        }
    }

    pub fn clip(&self, r: Rect) {
        unsafe { gp::GdipSetClipRectI(self.g, r.x, r.y, r.w, r.h, gp::CombineModeReplace) };
    }

    pub fn image(&self, image: &Bitmap, from: Rect, to: Rect) {
        let mode = if (from.w, from.h) == (to.w, to.h) {
            gp::InterpolationModeNearestNeighbor
        } else {
            gp::InterpolationModeHighQualityBicubic
        };
        unsafe {
            gp::GdipSetInterpolationMode(self.g, mode);
            gp::GdipDrawImageRectRectI(
                self.g, image.raw.cast(), to.x, to.y, to.w, to.h, from.x, from.y, from.w, from.h,
                gp::UnitPixel, null(), 0, null_mut(),
            );
        }
    }

    fn brush(&self, argb: u32, draw: impl FnOnce(*mut gp::GpBrush)) {
        let mut brush = null_mut();
        unsafe {
            gp::GdipCreateSolidFill(argb, &mut brush);
            draw(brush.cast());
            gp::GdipDeleteBrush(brush.cast());
        }
    }

    fn pen(&self, argb: u32, width: f32, draw: impl FnOnce(*mut gp::GpPen)) {
        let mut pen = null_mut();
        unsafe {
            gp::GdipCreatePen1(argb, width, gp::UnitWorld, &mut pen);
            gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
            draw(pen);
            gp::GdipDeletePen(pen);
        }
    }

    fn round_path(r: Rect, radius: f32, draw: impl FnOnce(*mut gp::GpPath)) {
        let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        let d = (radius * 2.0).min(w).min(h);
        let mut path = null_mut();
        unsafe {
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            gp::GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            gp::GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            gp::GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            gp::GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            gp::GdipClosePathFigure(path);
            draw(path);
            gp::GdipDeletePath(path);
        }
    }

    pub fn rect(&self, r: Rect, argb: u32) {
        self.brush(argb, |b| unsafe {
            gp::GdipFillRectangle(self.g, b, r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        });
    }

    pub fn round_rect(&self, r: Rect, radius: f32, argb: u32) {
        Self::round_path(r, radius, |path| {
            self.brush(argb, |b| unsafe {
                gp::GdipFillPath(self.g, b, path);
            });
        });
    }

    pub fn dot(&self, center: Point, radius: f32, argb: u32) {
        let d = radius * 2.0;
        self.brush(argb, |b| unsafe {
            gp::GdipFillEllipse(self.g, b, center.x - radius, center.y - radius, d, d);
        });
    }

    pub fn ring(&self, center: Point, radius: f32, width: f32, argb: u32) {
        let d = radius * 2.0;
        self.pen(argb, width, |p| unsafe {
            gp::GdipDrawEllipse(self.g, p, center.x - radius, center.y - radius, d, d);
        });
    }

    pub fn polyline(&self, points: &[(i32, i32)], width: f32, argb: u32) {
        let points: Vec<_> = points.iter().map(|&(x, y)| gp::PointF { X: x as f32, Y: y as f32 }).collect();
        self.pen(argb, width, |p| unsafe {
            gp::GdipDrawLines(self.g, p, points.as_ptr(), points.len() as i32);
        });
    }

    fn stroke(&self, s: &Stroke) {
        let argb = 0xFF00_0000 | s.color;
        match s.points.as_slice() {
            [only] => self.dot(*only, s.width / 2.0, argb),
            points => self.curve(points, s.width, argb, s.ink),
        }
    }

    /// Smooth line with the ends of the given tool.
    pub fn curve(&self, points: &[Point], width: f32, argb: u32, ink: Ink) {
        let points: Vec<_> = points.iter().map(|p| gp::PointF { X: p.x, Y: p.y }).collect();
        let cap = if ink == Ink::Pen { gp::LineCapRound } else { gp::LineCapFlat };
        self.pen(argb, width, |p| unsafe {
            gp::GdipSetPenStartCap(p, cap);
            gp::GdipSetPenEndCap(p, cap);
            // One call per line, so a highlighter crossing itself stays even.
            gp::GdipDrawCurve(self.g, p, points.as_ptr(), points.len() as i32);
        });
    }
}

impl Drop for Painter<'_> {
    fn drop(&mut self) {
        unsafe { gp::GdipDeleteGraphics(self.g) };
    }
}

/// Draws strokes on rows of `width` pixels, within `clip`.
pub fn draw_strokes<'a>(
    px: &mut [u32], width: i32, format: i32, clip: Rect, view: View, strokes: impl Iterator<Item = &'a Stroke>,
) {
    let height = px.len() as i32 / width;
    let clip = clip.intersect(Rect::new(0, 0, width, height));
    for s in strokes {
        if s.ink == Ink::Highlighter {
            highlight(px, width, clip, view, s);
            continue;
        }
        let bitmap = Bitmap::over(px.as_mut_ptr(), width, height, format);
        let painter = Painter::on_bitmap(&bitmap);
        painter.clip(clip);
        painter.use_view(view);
        painter.stroke(s);
    }
}

/// GDI+ cannot mix colours the way a highlighter needs, so the line is drawn
/// on its own first and only tells how much of each pixel it covers.
fn highlight(px: &mut [u32], width: i32, clip: Rect, view: View, s: &Stroke) {
    let place = |p: &Point| ((p.x * view.scale + view.x) as i32, (p.y * view.scale + view.y) as i32);
    let r = bounds(&s.points.iter().map(place).collect::<Vec<_>>());
    // Curves swing out a little between their points.
    let area = r.inflate((s.width * view.scale) as i32 + r.w.max(r.h) / 4 + 2).intersect(clip);
    if area.is_empty() {
        return;
    }
    let mut line = Image { w: area.w, h: area.h, px: vec![0; (area.w * area.h) as usize] };
    {
        let bitmap = Bitmap::write(&mut line);
        let painter = Painter::on_bitmap(&bitmap);
        painter.use_view(View { x: view.x - area.x as f32, y: view.y - area.y as f32, ..view });
        painter.stroke(s);
    }
    for (row, line) in line.px.chunks_exact(area.w as usize).enumerate() {
        let start = (area.y as usize + row) * width as usize + area.x as usize;
        for (to, from) in px[start..].iter_mut().zip(line) {
            *to = darken(*to, s.color, from >> 24);
        }
    }
}

/// Keeps the darker value of each channel where the line covers the pixel, so
/// text below a highlighter stays readable. Measured in Snipping Tool.
fn darken(under: u32, color: u32, cover: u32) -> u32 {
    let channel = |v: u32, shift: u32| v >> shift & 0xFF;
    let mix = |from: u32, to: u32| (from * (255 - cover) + to * cover + 127) / 255;
    let alpha = mix(under >> 24, 255) << 24;
    [0, 8, 16].iter().fold(alpha, |out, &shift| {
        let v = channel(under, shift);
        out | mix(v, v.min(channel(color, shift))) << shift
    })
}

/// Scales a length given for 96 DPI.
pub fn scaled(length: i32, dpi: u32) -> i32 {
    (length * dpi as i32 + 48) / 96
}

pub struct Fonts {
    pub text: HFONT,
    pub bold: HFONT,
    pub icon: HFONT,
    /// Hints, and the arrows on buttons that open something.
    pub small_text: HFONT,
    pub small_icon: HFONT,
}

impl Fonts {
    pub fn new(dpi: u32) -> Self {
        // Grey smoothing, as in Snipping Tool, without coloured fringes.
        let make = |face: PCWSTR, size: i32, weight: FONT_WEIGHT| unsafe {
            CreateFontW(
                -scaled(size, dpi), 0, 0, 0, weight.0 as i32, 0, 0, 0, DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, face,
            )
        };
        Self {
            text: make(w!("Segoe UI"), 14, FW_NORMAL),
            bold: make(w!("Segoe UI Semibold"), 14, FW_NORMAL),
            icon: make(w!("Segoe Fluent Icons"), 16, FW_NORMAL),
            small_text: make(w!("Segoe UI"), 12, FW_NORMAL),
            small_icon: make(w!("Segoe Fluent Icons"), 11, FW_NORMAL),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.text, self.bold, self.icon, self.small_text, self.small_icon] {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

pub fn text(dc: HDC, font: HFONT, s: &str, r: Rect, rgb: u32, format: DRAW_TEXT_FORMAT) {
    // DrawTextW reads at least one character, even when told there are none.
    if s.is_empty() {
        return;
    }
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let previous = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(rgb));
        DrawTextW(dc, &mut wide, &mut to_win(r), format | DT_NOPREFIX);
        SelectObject(dc, previous);
    }
}

pub const CENTERED: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0);
pub const LEFT: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_VCENTER.0 | DT_SINGLELINE.0);

/// Symbol of an icon font. GDI puts text and most icons one pixel lower than
/// Snipping Tool, so callers pass `raised` areas.
pub fn icon(dc: HDC, font: HFONT, glyph: char, r: Rect, rgb: u32) {
    text(dc, font, glyph.encode_utf8(&mut [0; 4]), r, rgb, CENTERED);
}

pub fn raised(r: Rect) -> Rect {
    Rect::new(r.x, r.y - 1, r.w, r.h)
}

pub fn text_width(dc: HDC, font: HFONT, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT::default();
    unsafe {
        let previous = SelectObject(dc, font.into());
        DrawTextW(dc, &mut wide, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, previous);
    }
    r.right
}

/// Colours as 0xRRGGBB. The see-through ones have their alpha in front. The
/// dark ones were read from Snipping Tool. The light ones follow the Windows
/// design resources and have not been compared.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub text: u32,
    pub faint: u32,
    pub disabled: u32,
    pub accent: u32,
    /// Arrow below the active drawing tool.
    pub tool: u32,
    /// Main window: toolbar, and the area below it without a snip, with one,
    /// and while cropping.
    pub bar: u32,
    pub empty: u32,
    pub canvas: u32,
    pub crop: u32,
    pub divider: u32,
    pub button: u32,
    pub button_hover: u32,
    pub button_border: u32,
    /// Bar of the overlay.
    pub overlay: u32,
    /// Lists, menus, hints and the panel with the colours.
    pub list: u32,
    pub panel_border: u32,
    pub track: u32,
    pub thumb: u32,
    /// See-through from here on.
    pub overlay_border: u32,
    pub list_border: u32,
    pub hover: u32,
    pub pressed: u32,
}

impl Theme {
    pub const DARK: Self = Self {
        dark: true, text: 0xFFFFFF, faint: 0xCCCCCC, disabled: 0x717171, accent: 0x4CC2FF, tool: 0x99EBFF,
        bar: 0x202020, empty: 0x272727, canvas: 0x2C2C2C, crop: 0x121212, divider: 0x313131,
        button: 0x2D2D2D, button_hover: 0x323232, button_border: 0x353535,
        overlay: 0x1F1F1F, list: 0x2C2C2C, panel_border: 0x494949, track: 0x9F9F9F, thumb: 0x454545,
        overlay_border: 0x33FF_FFFF, list_border: 0x3300_0000, hover: 0x0FFF_FFFF, pressed: 0x0AFF_FFFF,
    };
    pub const LIGHT: Self = Self {
        dark: false, text: 0x1B1B1B, faint: 0x5C5C5C, disabled: 0x9F9F9F, accent: 0x005FB8, tool: 0x003E92,
        bar: 0xF3F3F3, empty: 0xF9F9F9, canvas: 0xFFFFFF, crop: 0xDADADA, divider: 0xE5E5E5,
        button: 0xFBFBFB, button_hover: 0xF6F6F6, button_border: 0xE5E5E5,
        overlay: 0xF3F3F3, list: 0xF9F9F9, panel_border: 0xD0D0D0, track: 0x868686, thumb: 0xFFFFFF,
        overlay_border: 0x3300_0000, list_border: 0x0F00_0000, hover: 0x0900_0000, pressed: 0x0600_0000,
    };

    /// Follows the Windows "app mode" setting; dark when it cannot be read.
    pub fn system() -> Self {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
        let (mut light, mut size) = (0u32, 4u32);
        let found = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            )
        };
        if found.is_ok() && light == 1 { Self::LIGHT } else { Self::DARK }
    }
}

/// What the mouse is doing to a button or a row.
#[derive(Clone, Copy, PartialEq)]
pub enum Touch {
    None,
    Hover,
    Pressed,
}

/// Rounded back of a button or row. `chosen` keeps it without the mouse.
/// Returns the colour for what goes on it.
pub fn back(dc: HDC, theme: &Theme, dpi: u32, r: Rect, touch: Touch, chosen: bool) -> u32 {
    let argb = if touch == Touch::Pressed { theme.pressed } else { theme.hover };
    if chosen || touch != Touch::None {
        Painter::on(dc).round_rect(r, scaled(4, dpi) as f32, argb);
    }
    if touch == Touch::Pressed { theme.faint } else { theme.text }
}

/// Rounded panel. The fill covers all of the see-through border but its rim.
pub fn surface(dc: HDC, dpi: u32, r: Rect, radius: i32, rgb: u32, border: u32) {
    let (p, radius) = (Painter::on(dc), scaled(radius, dpi) as f32);
    p.round_rect(r, radius, border);
    p.round_rect(r.inflate(-1), radius - 1.0, 0xFF00_0000 | rgb);
}

/// Drop-down list of four choices, for the snipping mode and the delay.
pub struct List {
    pub frame: Rect,
    pub rows: [Rect; 4],
}

impl List {
    /// `row` is the width of a row at 96 DPI.
    pub fn new(x: i32, y: i32, row: i32, dpi: u32) -> Self {
        let px = |length| scaled(length, dpi);
        let side = 1 + px(5);
        let frame = Rect::new(x, y, px(row) + 2 * side, px(157));
        let rows = [0, 1, 2, 3].map(|i| Rect::new(x + side, y + 1 + px(6) + i * (px(33) + px(4)), px(row), px(33)));
        Self { frame, rows }
    }

    pub fn row_at(&self, (x, y): (i32, i32)) -> Option<usize> {
        self.rows.iter().position(|r| r.contains(x, y))
    }

    /// `draw_icon` gets the row's index, the place and the colour.
    pub fn draw(
        &self, dc: HDC, fonts: &Fonts, theme: &Theme, dpi: u32, labels: [&str; 4], chosen: usize,
        touch: impl Fn(usize) -> Touch, draw_icon: impl Fn(usize, Rect, u32),
    ) {
        let px = |length| scaled(length, dpi);
        surface(dc, dpi, self.frame, 8, theme.list, theme.list_border);
        for (i, r) in self.rows.into_iter().enumerate() {
            let ink = back(dc, theme, dpi, r, touch(i), i == chosen);
            if i == chosen {
                let (w, h) = (px(3), px(16));
                let mark = Rect::new(r.x + 1, r.y + (r.h - h + 1) / 2, w, h);
                Painter::on(dc).round_rect(mark, w as f32 / 2.0, 0xFF00_0000 | theme.accent);
            }
            draw_icon(i, raised(Rect::new(r.x + px(12), r.y, px(16), r.h)), ink);
            text(dc, fonts.text, labels[i], raised(Rect::new(r.x + px(36), r.y, r.w - px(36), r.h)), ink, LEFT);
        }
    }
}

/// Milliseconds the mouse has to rest on a button before its hint shows.
pub const TIP_DELAY: u32 = 1000;

/// Where a hint goes: below the mouse, not below the button.
pub fn tip_rect(dc: HDC, fonts: &Fonts, dpi: u32, mouse: (i32, i32), width: i32, tip: &str) -> Rect {
    let w = text_width(dc, fonts.small_text, tip) + scaled(21, dpi);
    let x = (mouse.0 - w / 2 - 1).min(width - w).max(0);
    Rect::new(x, mouse.1 + scaled(20, dpi), w, scaled(32, dpi))
}

pub fn draw_tip(dc: HDC, fonts: &Fonts, theme: &Theme, dpi: u32, r: Rect, tip: &str) {
    surface(dc, dpi, r, 4, theme.list, theme.list_border);
    text(dc, fonts.small_text, tip, raised(r), theme.text, CENTERED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_has_no_width_and_draws_nothing() {
        let (canvas, fonts) = (Canvas::new(8, 8).unwrap(), Fonts::new(96));
        assert_eq!(text_width(canvas.dc, fonts.text, ""), 0);
        text(canvas.dc, fonts.text, "", Rect::new(0, 0, 8, 8), 0xFFFFFF, LEFT);
        assert!(canvas.pixels().iter().all(|&p| p == 0));
    }
}
