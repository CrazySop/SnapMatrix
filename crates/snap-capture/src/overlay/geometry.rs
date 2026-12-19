use crate::{Point, ScreenRect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

impl ResizeHandle {
    pub const ALL: [Self; 8] = [
        Self::NW,
        Self::N,
        Self::NE,
        Self::E,
        Self::SE,
        Self::S,
        Self::SW,
        Self::W,
    ];

    fn axes(self) -> (i64, i64) {
        match self {
            Self::NW => (-1, -1),
            Self::N => (0, -1),
            Self::NE => (1, -1),
            Self::E => (1, 0),
            Self::SE => (1, 1),
            Self::S => (0, 1),
            Self::SW => (-1, 1),
            Self::W => (-1, 0),
        }
    }

    pub fn center(self, r: ScreenRect) -> Point {
        let (sx, sy) = self.axes();
        let axis = |lo: i32, span: u32, s| {
            (i64::from(lo) + i64::from(span.saturating_sub(1)) * (s + 1) / 2) as i32
        };
        (axis(r.x, r.width, sx), axis(r.y, r.height, sy))
    }
}

pub fn hit_test_handle(r: ScreenRect, p: Point, dpi: u32) -> Option<ResizeHandle> {
    if r.width == 0 || r.height == 0 {
        return None;
    }
    let px = |dip: i64| ((dip * i64::from(dpi) + 48) / 96).max(1);
    let delta = |h: ResizeHandle| {
        let (x, y) = h.center(r);
        (i64::from(p.0) - i64::from(x), i64::from(p.1) - i64::from(y))
    };
    let in_span = |d: i64, n: i64| (-n / 2..n - n / 2).contains(&d);
    let closest = ResizeHandle::ALL
        .into_iter()
        .filter_map(|h| {
            let (x, y) = delta(h);
            let (sx, sy) = h.axes();
            (in_span(x, px(16)) && in_span(y, px(16))).then(|| ((x * x + y * y, sx * sy == 0), h))
        })
        .min_by_key(|(score, _)| *score);
    if let Some((_, h)) = closest {
        return Some(h);
    }
    use ResizeHandle::{E, N, S, W};
    [N, E, S, W]
        .into_iter()
        .filter_map(|h| {
            let (x, y) = delta(h);
            let d = if h == N || h == S {
                if p.0 < r.x || i64::from(p.0) >= r.right() {
                    return None;
                }
                y
            } else {
                if p.1 < r.y || i64::from(p.1) >= r.bottom() {
                    return None;
                }
                x
            };
            in_span(d, px(6)).then_some((d.abs(), h))
        })
        .min_by_key(|(d, _)| *d)
        .map(|(_, h)| h)
}

pub(super) fn drag(a: Point, b: Point, bounds: ScreenRect, square: bool) -> ScreenRect {
    let (mut x, mut y) = (i64::from(b.0), i64::from(b.1));
    let (ax, ay) = (i64::from(a.0), i64::from(a.1));
    if square {
        let sx = if x < ax || (x == ax && x == bounds.right() - 1) {
            -1
        } else {
            1
        };
        let sy = if y < ay || (y == ay && y == bounds.bottom() - 1) {
            -1
        } else {
            1
        };
        let mx = if sx < 0 {
            ax - i64::from(bounds.x)
        } else {
            bounds.right() - 1 - ax
        };
        let my = if sy < 0 {
            ay - i64::from(bounds.y)
        } else {
            bounds.bottom() - 1 - ay
        };
        let side = (x - ax).abs().max((y - ay).abs()).min(mx).min(my);
        x = ax + sx * side;
        y = ay + sy * side;
    }
    ScreenRect::new(
        ax.min(x) as i32,
        ay.min(y) as i32,
        (ax.max(x) + 1 - ax.min(x)) as u32,
        (ay.max(y) + 1 - ay.min(y)) as u32,
    )
}

pub(super) fn moved(r: ScreenRect, b: ScreenRect, dx: i64, dy: i64) -> ScreenRect {
    ScreenRect {
        x: (i64::from(r.x) + dx).clamp(i64::from(b.x), b.right() - i64::from(r.width)) as i32,
        y: (i64::from(r.y) + dy).clamp(i64::from(b.y), b.bottom() - i64::from(r.height)) as i32,
        ..r
    }
}

// All anchors refer to actual pixels, including the last pixel on each axis.
// Use the total pointer delta so pressing off-center never adds the hit radius.
struct Axis {
    lo: i64,
    hi: i64,
    center: i64,
    anchor: i64,
    sign: i64,
    span: i64,
    limit: i64,
}

impl Axis {
    fn new(start: i32, end: i64, lo: i32, hi: i64, side: i64, delta: i64) -> Self {
        let (start, lo) = (i64::from(start), i64::from(lo));
        let anchor = if side < 0 { end - 1 } else { start };
        let edge = if side < 0 { start } else { end - 1 };
        let d = (edge + delta).clamp(lo, hi - 1) - anchor;
        let sign = if side == 0 || d == 0 {
            side
        } else {
            d.signum()
        };
        let span = if side == 0 { end - start } else { d.abs() + 1 };
        let center = start + end;
        let limit = match sign {
            -1 => anchor - lo + 1,
            1 => hi - anchor,
            _ => (center - lo * 2).min(hi * 2 - center),
        };
        Self {
            lo,
            hi,
            center,
            anchor,
            sign,
            span,
            limit,
        }
    }
    fn origin(&self) -> i32 {
        (match self.sign {
            -1 => self.anchor - self.span + 1,
            1 => self.anchor,
            _ => (self.center - self.span)
                .div_euclid(2)
                .clamp(self.lo, self.hi - self.span),
        }) as i32
    }
}

pub(super) fn resize(
    r: ScreenRect,
    b: ScreenRect,
    handle: ResizeHandle,
    dx: i64,
    dy: i64,
    aspect: bool,
) -> (ScreenRect, ResizeHandle) {
    let (sx, sy) = handle.axes();
    let mut x = Axis::new(r.x, r.right(), b.x, b.right(), sx, dx);
    let mut y = Axis::new(r.y, r.bottom(), b.y, b.bottom(), sy, dy);
    if aspect {
        let (w, h) = (i64::from(r.width), i64::from(r.height));
        // Frame-local dimensions fit i32. Scale by a rational factor and
        // round once, even on a seam or when the moving side flips.
        let mut scale = if sy == 0 || (sx != 0 && x.span * h >= y.span * w) {
            (x.span, w)
        } else {
            (y.span, h)
        };
        for (limit, base) in [(x.limit, w), (y.limit, h)] {
            if scale.0 * base > limit * scale.1 {
                scale = (limit, base);
            }
        }
        x.span = ((w * scale.0 + scale.1 / 2) / scale.1).max(1);
        y.span = ((h * scale.0 + scale.1 / 2) / scale.1).max(1);
    }
    let flipped = ResizeHandle::ALL
        .into_iter()
        .find(|h| h.axes() == (x.sign, y.sign))
        .unwrap();
    (
        ScreenRect::new(x.origin(), y.origin(), x.span as u32, y.span as u32),
        flipped,
    )
}
