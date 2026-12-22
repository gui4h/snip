//! Geometry and document logic. No Win32 in here, so all of it is unit-tested.

use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Half-open pixel rectangle: covers `x..x + w` and `y..y + h`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Rectangle spanned by two corners, dragged in any direction.
    pub fn from_corners(a: (i32, i32), b: (i32, i32)) -> Self {
        Self::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn inflate(self, by: i32) -> Self {
        Self::new(self.x - by, self.y - by, self.w + 2 * by, self.h + 2 * by)
    }

    /// Overlap of both rectangles, or the empty default when they do not touch.
    pub fn intersect(self, o: Self) -> Self {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let r = Self::new(x, y, self.right().min(o.right()) - x, self.bottom().min(o.bottom()) - y);
        if r.is_empty() { Self::default() } else { r }
    }

    /// Smallest rectangle holding both. Empty inputs are ignored.
    pub fn union(self, o: Self) -> Self {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
}

/// Brightness of the overlay out of 255, one step per 60 Hz frame. Recorded
/// from Snipping Tool, which settles at 40 %.
const FADE: [u8; 20] =
    [243, 231, 214, 191, 162, 143, 133, 125, 120, 116, 113, 111, 108, 107, 106, 105, 104, 103, 103, 102];
pub const DIMMED: u8 = FADE[FADE.len() - 1];

/// Brightness `elapsed` milliseconds after the overlay appeared.
pub fn fade(elapsed: u128) -> u8 {
    let step = usize::try_from(elapsed * 60 / 1000).unwrap_or(usize::MAX);
    FADE.get(step).copied().unwrap_or(DIMMED)
}

/// Copies pixels at `level` / 255 brightness, rounded to nearest. Works on two
/// channels at a time, which the compiler turns into vector code.
pub fn shade(to: &mut [u32], from: &[u32], level: u8) {
    let scale = |pair: u32| {
        let t = pair * u32::from(level) + 0x0080_0080;
        (t + (t >> 8 & 0x00FF_00FF)) >> 8 & 0x00FF_00FF
    };
    for (to, from) in to.iter_mut().zip(from) {
        *to = scale(from & 0x00FF_00FF) | (scale(from >> 8 & 0x0000_00FF) << 8);
    }
}

/// Bounding box of a freeform path.
pub fn bounds(points: &[(i32, i32)]) -> Rect {
    let Some(&first) = points.first() else { return Rect::default() };
    let (mut lo, mut hi) = (first, first);
    for &(x, y) in points {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    Rect::from_corners(lo, hi)
}

/// White with zero alpha: programs that ignore alpha paste white, not black.
pub const OUTSIDE: u32 = 0x00FF_FFFF;

/// Replaces every pixel outside the closed polygon with [`OUTSIDE`].
/// `points` are relative to the image. Uses the non-zero winding rule, so a
/// lasso that crosses itself keeps its inner loops.
pub fn mask_outside(pixels: &mut [u32], width: usize, points: &[(i32, i32)]) {
    if width == 0 {
        return;
    }
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for (row, line) in pixels.chunks_exact_mut(width).enumerate() {
        let y = row as f32 + 0.5;
        crossings.clear();
        for i in 0..points.len() {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            let (ay, by) = (a.1 as f32, b.1 as f32);
            if (ay <= y) == (by <= y) {
                continue;
            }
            let t = (y - ay) / (by - ay);
            let x = a.0 as f32 + t * (b.0 - a.0) as f32;
            crossings.push((x, if by > ay { 1 } else { -1 }));
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));

        let (mut winding, mut filled_to) = (0, 0usize);
        for &(x, direction) in &crossings {
            // First pixel whose centre is at or past the crossing.
            let edge = ((x - 0.5).ceil().max(0.0) as usize).min(width);
            if winding == 0 {
                line[filled_to..edge.max(filled_to)].fill(OUTSIDE);
            }
            filled_to = filled_to.max(edge);
            winding += direction;
        }
        line[filled_to..].fill(OUTSIDE);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Pen,
    Highlighter,
}

/// One drawn line, in coordinates of the uncropped image.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub ink: Ink,
    /// 0x00RRGGBB; the renderer picks the opacity from `ink`.
    pub color: u32,
    pub width: f32,
    pub points: Vec<Point>,
}

impl Stroke {
    /// True when `p` is within `reach` of the visible line.
    pub fn hit(&self, p: Point, reach: f32) -> bool {
        let limit = (self.width / 2.0 + reach).powi(2);
        match self.points.as_slice() {
            [] => false,
            [only] => distance_squared(p, *only, *only) <= limit,
            points => points.windows(2).any(|s| distance_squared(p, s[0], s[1]) <= limit),
        }
    }
}

/// Squared distance from `p` to the segment `a`..`b`.
fn distance_squared(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / length).clamp(0.0, 1.0)
    };
    (p.x - a.x - t * dx).powi(2) + (p.y - a.y - t * dy).powi(2)
}

/// Everything undo and redo can change. Strokes are shared, so a snapshot is
/// a short list of pointers.
#[derive(Clone, Debug, PartialEq)]
pub struct Edits {
    pub strokes: Vec<Rc<Stroke>>,
    pub crop: Rect,
}

pub struct Document {
    pub now: Edits,
    undo: Vec<Edits>,
    redo: Vec<Edits>,
}

impl Document {
    pub fn new(width: i32, height: i32) -> Self {
        let now = Edits { strokes: Vec::new(), crop: Rect::new(0, 0, width, height) };
        Self { now, undo: Vec::new(), redo: Vec::new() }
    }

    fn commit(&mut self, next: Edits) {
        self.undo.push(std::mem::replace(&mut self.now, next));
        self.redo.clear();
    }

    pub fn add_stroke(&mut self, stroke: Stroke) {
        let mut next = self.now.clone();
        next.strokes.push(Rc::new(stroke));
        self.commit(next);
    }

    /// Removes whole strokes, like the eraser in Snipping Tool. Returns whether
    /// anything was hit.
    pub fn erase_at(&mut self, p: Point, reach: f32) -> bool {
        let mut next = self.now.clone();
        next.strokes.retain(|s| !s.hit(p, reach));
        let changed = next.strokes.len() != self.now.strokes.len();
        if changed {
            self.commit(next);
        }
        changed
    }

    pub fn erase_all(&mut self) {
        if !self.now.strokes.is_empty() {
            self.commit(Edits { strokes: Vec::new(), ..self.now.clone() });
        }
    }

    pub fn crop_to(&mut self, crop: Rect) {
        if !crop.is_empty() && crop != self.now.crop {
            let next = Edits { crop, ..self.now.clone() };
            self.commit(next);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.now, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.now, next));
        true
    }
}

/// Which edges a crop drag moves. All four together move the whole frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grip {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

pub const MIN_CROP: i32 = 8;

impl Grip {
    pub const MOVE: Self = Self { left: true, top: true, right: true, bottom: true };

    /// Grip under the cursor: edges within `reach`, otherwise the inside.
    pub fn at(frame: Rect, x: i32, y: i32, reach: i32) -> Option<Self> {
        if !frame.inflate(reach).contains(x, y) {
            return None;
        }
        let near = |edge: i32, v: i32| (edge - v).abs() <= reach;
        let (left, top) = (near(frame.x, x), near(frame.y, y));
        // On a tiny frame both edges are in reach; the first one wins.
        let right = !left && near(frame.right(), x);
        let bottom = !top && near(frame.bottom(), y);
        if left || top || right || bottom {
            Some(Self { left, top, right, bottom })
        } else {
            Some(Self::MOVE)
        }
    }

    /// `start` after dragging this grip by (`dx`, `dy`), kept inside `limits`.
    pub fn drag(self, start: Rect, dx: i32, dy: i32, limits: Rect) -> Rect {
        if self == Self::MOVE {
            let x = (start.x + dx).clamp(limits.x, limits.right() - start.w);
            let y = (start.y + dy).clamp(limits.y, limits.bottom() - start.h);
            return Rect::new(x, y, start.w, start.h);
        }
        let (min_w, min_h) = (MIN_CROP.min(start.w), MIN_CROP.min(start.h));
        let (mut l, mut t, mut r, mut b) = (start.x, start.y, start.right(), start.bottom());
        if self.left {
            l = (l + dx).clamp(limits.x, r - min_w);
        }
        if self.right {
            r = (r + dx).clamp(l + min_w, limits.right());
        }
        if self.top {
            t = (t + dy).clamp(limits.y, b - min_h);
        }
        if self.bottom {
            b = (b + dy).clamp(t + min_h, limits.bottom());
        }
        Rect::new(l, t, r - l, b - t)
    }
}

/// Maps image pixels to window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}

impl View {
    /// Centres `image` in `area`, shrinking to fit but never enlarging.
    pub fn fit(image: Rect, area: Rect) -> Self {
        let (iw, ih) = (image.w.max(1) as f32, image.h.max(1) as f32);
        let (aw, ah) = (area.w.max(1) as f32, area.h.max(1) as f32);
        let scale = (aw / iw).min(ah / ih).min(1.0);
        // Whole-pixel origin keeps an unscaled image sharp.
        let x = (area.x as f32 + (aw - iw * scale) / 2.0).round() - image.x as f32 * scale;
        let y = (area.y as f32 + (ah - ih * scale) / 2.0).round() - image.y as f32 * scale;
        Self { scale, x, y }
    }

    pub fn to_image(self, x: i32, y: i32) -> Point {
        Point { x: (x as f32 - self.x) / self.scale, y: (y as f32 - self.y) / self.scale }
    }

    pub fn to_window(self, r: Rect) -> Rect {
        let px = |v: i32, origin: f32| (v as f32 * self.scale + origin).round() as i32;
        Rect::from_corners(
            (px(r.x, self.x), px(r.y, self.y)),
            (px(r.right(), self.x), px(r.bottom(), self.y)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[(f32, f32)]) -> Stroke {
        let points = points.iter().map(|&(x, y)| Point { x, y }).collect();
        Stroke { ink: Ink::Pen, color: 0, width: 4.0, points }
    }

    #[test]
    fn rect_is_the_same_whichever_way_it_is_dragged() {
        let expected = Rect::new(10, 20, 30, 40);
        for (a, b) in [((10, 20), (40, 60)), ((40, 60), (10, 20)), ((40, 20), (10, 60))] {
            assert_eq!(Rect::from_corners(a, b), expected);
        }
    }

    #[test]
    fn shade_rounds_like_snipping_tool() {
        for level in FADE {
            for v in 0..=255u32 {
                let expected = (v * u32::from(level) * 2 + 255) / 510;
                let mut out = [0];
                shade(&mut out, &[0xFF00_0000 | v << 16 | (255 - v) << 8 | v], level);
                assert_eq!((out[0] >> 16, out[0] & 0xFF), (expected, expected), "{v} at {level}");
            }
        }
        // The settled overlay, as measured: 40 % of every channel.
        let mut out = [0];
        shade(&mut out, &[0x003C_3CC8], DIMMED);
        assert_eq!(out[0], 0x0018_1850);
    }

    #[test]
    fn fade_only_gets_darker_and_ends_dimmed() {
        assert!(FADE.is_sorted_by(|a, b| a >= b));
        assert_eq!((fade(0), fade(5000)), (FADE[0], DIMMED));
    }

    #[test]
    fn rect_works_left_of_the_primary_monitor() {
        let left_monitor = Rect::new(-1920, 0, 1920, 1080);
        let selection = Rect::from_corners((-100, 10), (50, 60));
        assert_eq!(selection.intersect(left_monitor), Rect::new(-100, 10, 100, 50));
        assert!(Rect::new(0, 0, 5, 5).intersect(Rect::new(9, 9, 5, 5)).is_empty());
    }

    #[test]
    fn union_ignores_empty_rects() {
        let r = Rect::new(3, 4, 5, 6);
        assert_eq!(r.union(Rect::default()), r);
        assert_eq!(Rect::default().union(r), r);
        assert_eq!(r.union(Rect::new(0, 0, 1, 1)), Rect::new(0, 0, 8, 10));
    }

    #[test]
    fn mask_keeps_only_the_inside() {
        let mut px = vec![7u32; 8 * 8];
        mask_outside(&mut px, 8, &[(2, 2), (6, 2), (6, 6), (2, 6)]);
        for y in 0..8 {
            for x in 0..8 {
                let inside = Rect::new(2, 2, 4, 4).contains(x, y);
                let expected = if inside { 7 } else { OUTSIDE };
                assert_eq!(px[(y * 8 + x) as usize], expected, "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn mask_keeps_inner_loop_of_a_self_crossing_lasso() {
        // Same square traced twice: even-odd would punch it out.
        let square = [(1, 1), (7, 1), (7, 7), (1, 7)];
        let twice: Vec<_> = square.iter().chain(&square).copied().collect();
        let mut px = vec![7u32; 64];
        mask_outside(&mut px, 8, &twice);
        assert_eq!(px[3 * 8 + 3], 7);
        assert_eq!(px[0], OUTSIDE);
    }

    #[test]
    fn mask_survives_degenerate_paths() {
        for points in [&[][..], &[(1, 1)][..], &[(0, 0), (3, 3)][..], &[(-9, -9), (99, -9), (99, 99)][..]] {
            let mut px = vec![7u32; 16];
            mask_outside(&mut px, 4, points);
        }
        mask_outside(&mut [], 0, &[(0, 0)]);
    }

    #[test]
    fn eraser_hits_the_line_between_points() {
        let s = line(&[(0.0, 0.0), (100.0, 0.0)]);
        assert!(s.hit(Point { x: 50.0, y: 3.0 }, 2.0));
        assert!(!s.hit(Point { x: 50.0, y: 9.0 }, 2.0));
        assert!(!s.hit(Point { x: 110.0, y: 0.0 }, 2.0));
        assert!(line(&[(5.0, 5.0)]).hit(Point { x: 6.0, y: 5.0 }, 0.0));
    }

    #[test]
    fn undo_and_redo_walk_strokes_erasures_and_crops() {
        let mut d = Document::new(100, 100);
        assert!(!d.undo() && !d.redo());
        d.add_stroke(line(&[(0.0, 0.0), (10.0, 0.0)]));
        d.crop_to(Rect::new(5, 5, 50, 50));
        assert!(d.erase_at(Point { x: 5.0, y: 0.0 }, 1.0));
        assert!(!d.erase_at(Point { x: 5.0, y: 0.0 }, 1.0), "nothing left to erase");
        assert!(d.now.strokes.is_empty());

        assert!(d.undo());
        assert_eq!((d.now.strokes.len(), d.now.crop.w), (1, 50));
        assert!(d.undo() && d.undo());
        assert_eq!((d.now.strokes.len(), d.now.crop.w), (0, 100));
        assert!(!d.can_undo());
        assert!(d.redo());
        assert_eq!((d.now.strokes.len(), d.now.crop.w), (1, 100));

        d.add_stroke(line(&[(0.0, 9.0)]));
        assert!(!d.can_redo(), "a new edit drops the redo branch");

        d.erase_all();
        assert!(d.now.strokes.is_empty());
        assert!(d.undo());
        assert_eq!(d.now.strokes.len(), 2, "one undo brings all lines back");
    }

    #[test]
    fn crop_ignores_empty_and_unchanged_frames() {
        let mut d = Document::new(100, 100);
        d.crop_to(Rect::default());
        d.crop_to(Rect::new(0, 0, 100, 100));
        assert!(!d.can_undo());
    }

    #[test]
    fn crop_grips_stay_inside_the_image() {
        let limits = Rect::new(0, 0, 100, 80);
        let frame = Rect::new(10, 10, 50, 40);
        let corner = Grip::at(frame, 10, 10, 6).unwrap();
        assert_eq!(corner.drag(frame, -99, -99, limits), Rect::new(0, 0, 60, 50));
        assert_eq!(corner.drag(frame, 999, 999, limits), Rect::new(52, 42, MIN_CROP, MIN_CROP));
        let inside = Grip::at(frame, 35, 30, 6).unwrap();
        assert_eq!(inside, Grip::MOVE);
        assert_eq!(inside.drag(frame, 999, -999, limits), Rect::new(50, 0, 50, 40));
        assert_eq!(Grip::at(frame, 90, 70, 6), None);
    }

    #[test]
    fn view_fits_large_images_and_leaves_small_ones_alone() {
        let area = Rect::new(0, 50, 800, 600);
        let small = View::fit(Rect::new(0, 0, 200, 100), area);
        assert_eq!(small, View { scale: 1.0, x: 300.0, y: 300.0 });
        let large = View::fit(Rect::new(0, 0, 1600, 600), area);
        assert_eq!(large.scale, 0.5);
        let shown = large.to_window(Rect::new(0, 0, 1600, 600));
        assert_eq!(shown, Rect::new(0, 200, 800, 300));
    }

    #[test]
    fn view_round_trips_through_a_crop() {
        let crop = Rect::new(400, 300, 1000, 500);
        let v = View::fit(crop, Rect::new(0, 60, 640, 480));
        let shown = v.to_window(crop);
        let p = v.to_image(shown.x, shown.y);
        assert!((p.x - 400.0).abs() < 1.0 && (p.y - 300.0).abs() < 1.0, "{p:?}");
    }
}
