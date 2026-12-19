//! Physical-pixel interaction adapter for the pre-SelectionSession capture API.
use super::Mode;
use crate::native::{px, Painter, P, R};
use snap_capture::{RgbaFrame, WindowCandidate};

pub fn chain(p: P, windows: &[WindowCandidate], bounds: R) -> Vec<R> {
    let Some(w) = windows
        .iter()
        .filter(|w| !w.is_cloaked && w.frame_rect.contains(p.0, p.1))
        .min_by_key(|w| w.z_order)
    else {
        return Vec::new();
    };
    let Some(root) = bounds.intersect(w.frame_rect.into()) else {
        return Vec::new();
    };
    let mut children = w
        .child_controls
        .iter()
        .filter_map(|&r| root.intersect(r.into()))
        .filter(|r| r.has(p))
        .collect::<Vec<_>>();
    children.sort_by_key(|r| i64::from(r.w) * i64::from(r.h));
    let mut out = Vec::new();
    for rect in children.into_iter().chain([root]) {
        if out
            .last()
            .is_none_or(|&r| r != rect && rect.intersect(r) == Some(r))
        {
            out.push(rect)
        }
    }
    out
}
pub fn handles(r: R) -> [P; 8] {
    let (x, y) = r.center();
    let (l, t, b, d) = (r.x, r.y, r.right() - 1, r.bottom() - 1);
    [
        (l, t),
        (b, t),
        (b, d),
        (l, d),
        (x, t),
        (b, y),
        (x, d),
        (l, y),
    ]
}
pub fn handle(r: R, p: P, s: f32) -> Option<usize> {
    let half = px(8, s);
    if let Some((i, _)) = handles(r)
        .into_iter()
        .enumerate()
        .filter(|(_, a)| (p.0 - a.0).abs() <= half && (p.1 - a.1).abs() <= half)
        .min_by_key(|(_, a)| (p.0 - a.0).pow(2) + (p.1 - a.1).pow(2))
    {
        return Some(i);
    }
    let d = px(3, s);
    if r.inset(-d).has(p) {
        if (p.1 - r.y).abs() <= d {
            return Some(4);
        }
        if (p.0 - r.right() + 1).abs() <= d {
            return Some(5);
        }
        if (p.1 - r.bottom() + 1).abs() <= d {
            return Some(6);
        }
        if (p.0 - r.x).abs() <= d {
            return Some(7);
        }
    }
    None
}
pub fn span(a: P, b: P) -> R {
    R::new(
        a.0.min(b.0),
        a.1.min(b.1),
        (a.0.abs_diff(b.0) as i64 + 1).min(i32::MAX as i64) as i32,
        (a.1.abs_diff(b.1) as i64 + 1).min(i32::MAX as i64) as i32,
    )
}
fn resize(r: R, i: usize, p: P) -> R {
    let (mut a, mut b) = ((r.x, r.y), (r.right() - 1, r.bottom() - 1));
    if matches!(i, 0 | 3 | 7) {
        a.0 = p.0
    }
    if matches!(i, 1 | 2 | 5) {
        b.0 = p.0
    }
    if matches!(i, 0 | 1 | 4) {
        a.1 = p.1
    }
    if matches!(i, 2 | 3 | 6) {
        b.1 = p.1
    }
    span(a, b)
}
#[derive(Clone, Debug)]
pub struct Mark {
    pub tool: usize,
    pub points: Vec<P>,
    pub color: u32,
    pub width: i32,
    pub label: String,
}
impl Mark {
    fn rect(&self) -> R {
        span(self.points[0], *self.points.last().unwrap())
    }
    fn hit(&self, p: P) -> bool {
        let a = self.points[0];
        match self.tool {
            5 => R::new(
                a.0,
                a.1,
                self.label.chars().count() as i32 * self.width,
                self.width * 2,
            )
            .has(p),
            7 => R::new(a.0 - 12, a.1 - 12, 24, 24).has(p),
            4 => self
                .points
                .iter()
                .any(|v| (v.0 - p.0).abs() < 6 && (v.1 - p.1).abs() < 6),
            _ => self.rect().inset(-4).has(p),
        }
    }
    pub fn draw(&self, p: &Painter, frame: &RgbaFrame, bounds: R) {
        let a = self.points[0];
        let b = *self.points.last().unwrap();
        let r = self.rect();
        let w = self.width as f32;
        let c = self.color;
        match self.tool {
            1 => p.outline(r, 0, c, w),
            2 => p.ellipse(r, c, w),
            3 => {
                p.line(a, b, c, w);
                let (dx, dy) = ((b.0 - a.0) as f32, (b.1 - a.1) as f32);
                let angle = dy.atan2(dx);
                let len = (4. * w).max(8.).min(dx.hypot(dy) * 0.8);
                for d in [-0.5, 0.5] {
                    let v = (
                        b.0 - (len * (angle + d).cos()).round() as i32,
                        b.1 - (len * (angle + d).sin()).round() as i32,
                    );
                    p.line(b, v, c, w);
                }
            }
            4 => {
                for pair in self.points.windows(2) {
                    p.line(pair[0], pair[1], c, w)
                }
            }
            5 => {
                for (i, line) in self.label.lines().enumerate() {
                    p.label(
                        R::new(a.0, a.1 + i as i32 * (self.width + 5), 4096, self.width + 5),
                        line,
                        self.width,
                        c,
                    );
                }
            }
            6 => {
                let Some(r) = r.intersect(bounds) else { return };
                for y in (r.y..r.bottom()).step_by(self.width as usize) {
                    for x in (r.x..r.right()).step_by(self.width as usize) {
                        let block = R::new(
                            x,
                            y,
                            self.width.min(r.right() - x),
                            self.width.min(r.bottom() - y),
                        );
                        let (sx, sy) = block.center();
                        let i = ((sy - bounds.y) as usize * frame.width as usize
                            + (sx - bounds.x) as usize)
                            * 4;
                        let pixel = &frame.pixels[i..i + 3];
                        p.fill(
                            block,
                            0,
                            u32::from_be_bytes([0, pixel[0], pixel[1], pixel[2]]),
                        );
                    }
                }
            }
            7 => {
                let width = (self.label.len() as i32 * 9 + 8).max(24);
                let r = R::new(a.0 - width / 2, a.1 - 12, width, 24);
                p.fill(r, 12, c);
                p.text(r, &self.label, 14, 0xffffff, true, true, true);
            }
            _ => {}
        }
    }
}
enum Drag {
    Draw,
    Move,
    Resize(usize),
    Ink(Mark),
    Object(usize, Mark),
}
struct Gesture {
    kind: Drag,
    from: P,
    before: Option<R>,
    moved: bool,
}
struct Change {
    index: usize,
    old: Option<Mark>,
    new: Option<Mark>,
}
pub struct Selection {
    pub bounds: R,
    pub mode: Mode,
    pub locked: Option<R>,
    pub hover: Option<R>,
    pub marks: Vec<Mark>,
    pub tool: usize,
    pub color: u32,
    pub width: i32,
    pub size: i32,
    pub block: i32,
    drag: Option<Gesture>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    picked: Option<usize>,
    pub last: Option<R>,
}
impl Selection {
    pub fn new(bounds: R, mode: Mode, color: u32, width: i32) -> Self {
        Self {
            bounds,
            mode,
            locked: None,
            hover: None,
            marks: vec![],
            tool: 0,
            color,
            width,
            size: 18,
            block: 12,
            drag: None,
            undo: vec![],
            redo: vec![],
            picked: None,
            last: None,
        }
    }
    pub fn target(&self) -> Option<R> {
        self.locked.or(self.hover)
    }
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn param(&self) -> i32 {
        match self.tool {
            5 => self.size,
            6 => self.block,
            _ => self.width,
        }
    }
    pub fn set_param(&mut self, n: i32) {
        match self.tool {
            5 => self.size = n,
            6 => self.block = n,
            _ => self.width = n,
        }
    }
    fn mark(&self, at: P, label: String) -> Mark {
        Mark {
            tool: self.tool,
            points: vec![at, at],
            color: self.color,
            width: self.param(),
            label,
        }
    }
    pub fn text(&mut self, at: P, label: String) {
        if !label.trim().is_empty() {
            self.commit(self.marks.len(), Some(self.mark(at, label)))
        }
    }
    pub fn begin(&mut self, at: P, s: f32, alt: bool) -> bool {
        self.picked = None;
        let mut kind = Drag::Draw;
        if let Some(r) = self.locked {
            if alt && r.has(at) {
                kind = Drag::Move
            } else if let Some(i) = handle(r, at, s) {
                kind = Drag::Resize(i)
            } else if r.has(at) {
                if self.tool == 5 {
                    return true;
                }
                if self.tool != 0 {
                    let number = self
                        .marks
                        .iter()
                        .filter(|m| m.tool == 7)
                        .filter(|m| m.tool == 7)
                        .filter_map(|m| m.label.parse::<u32>().ok())
                        .max()
                        .unwrap_or_default()
                        + 1;
                    kind = Drag::Ink(self.mark(at, number.to_string()));
                } else if let Some(i) = self.marks.iter().rposition(|m| m.hit(at)) {
                    self.picked = Some(i);
                    kind = Drag::Object(i, self.marks[i].clone());
                } else {
                    kind = Drag::Move
                }
            }
        }
        self.drag = Some(Gesture {
            kind,
            from: at,
            before: self.locked,
            moved: false,
        });
        false
    }
    pub fn update(&mut self, mut at: P, s: f32, shift: bool) {
        let Some(g) = &mut self.drag else { return };
        let a = g.from;
        let (mut dx, mut dy) = (at.0 - a.0, at.1 - a.1);
        g.moved |= dx.abs().max(dy.abs()) >= px(3, s);
        if !g.moved && !matches!(g.kind, Drag::Ink(_)) {
            return;
        }
        if shift {
            let d = dx.abs().max(dy.abs());
            if matches!(g.kind, Drag::Draw)
                || matches!(&g.kind,Drag::Ink(m) if matches!(m.tool,1|2))
            {
                at = (a.0 + d * dx.signum(), a.1 + d * dy.signum())
            } else if matches!(&g.kind,Drag::Ink(m) if m.tool==3) {
                let step = std::f32::consts::FRAC_PI_4;
                let angle = ((dy as f32).atan2(dx as f32) / step).round() * step;
                let len = (dx as f32).hypot(dy as f32);
                at = (
                    a.0 + (len * angle.cos()).round() as i32,
                    a.1 + (len * angle.sin()).round() as i32,
                );
            } else if dx.abs() > dy.abs() {
                dy = 0
            } else {
                dx = 0
            }
        }
        let r = g.before.unwrap_or(self.bounds);
        match &mut g.kind {
            Drag::Draw => {
                self.mode = Mode::Region;
                self.locked = span(a, at).intersect(self.bounds)
            }
            Drag::Move => self.locked = Some(r.offset(dx, dy).clamp_to(self.bounds)),
            Drag::Resize(i) => {
                self.mode = Mode::Region;
                self.locked = resize(r, *i, at).intersect(self.bounds)
            }
            Drag::Ink(m) => {
                if m.tool == 4 {
                    m.points.push(at)
                } else {
                    m.points[1] = at
                }
            }
            Drag::Object(i, m) => {
                for (p, start) in m.points.iter_mut().zip(&self.marks[*i].points) {
                    *p = (start.0 + dx, start.1 + dy)
                }
            }
        }
    }
    pub fn finish(&mut self) {
        let Some(g) = self.drag.take() else { return };
        match g.kind {
            Drag::Ink(m) => self.commit(self.marks.len(), Some(m)),
            Drag::Object(i, m) if g.moved => self.commit(i, Some(m)),
            Drag::Draw if !g.moved => {
                self.locked = Some(self.hover.unwrap_or_else(|| span(g.from, g.from)))
            }
            _ => {}
        }
        self.hover = None;
    }
    pub fn cancel_drag(&mut self) -> bool {
        if let Some(g) = self.drag.take() {
            self.locked = g.before;
            true
        } else {
            false
        }
    }
    pub fn delete(&mut self) {
        if self.dragging() {
            return;
        }
        if let Some(i) = self.picked.take() {
            self.commit(i, None)
        }
    }
    fn commit(&mut self, index: usize, new: Option<Mark>) {
        let old = self.marks.get(index).cloned();
        let change = Change { index, old, new };
        self.apply(&change, false);
        self.redo.clear();
        self.undo.push(change);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }
    fn apply(&mut self, c: &Change, undo: bool) {
        self.picked = None;
        let (old, new) = if undo {
            (&c.new, &c.old)
        } else {
            (&c.old, &c.new)
        };
        if old.is_some() {
            self.marks.remove(c.index);
        }
        if let Some(m) = new {
            self.marks.insert(c.index, m.clone());
        }
    }
    pub fn undo(&mut self, redo: bool) {
        // Moving an object borrows its original index until capture is released.
        if self.dragging() {
            return;
        }
        let Some(change) = (if redo { &mut self.redo } else { &mut self.undo }).pop() else {
            return;
        };
        self.apply(&change, !redo);
        if redo { &mut self.undo } else { &mut self.redo }.push(change);
    }
    pub fn scene(&self, p: &Painter, frame: &RgbaFrame, preview: bool) {
        let draft = self.drag.as_ref().filter(|_| preview).map(|g| &g.kind);
        for (i, m) in self.marks.iter().enumerate() {
            if let Some(Drag::Object(j, replacement)) = draft {
                if *j == i {
                    replacement.draw(p, frame, self.bounds);
                    continue;
                }
            }
            m.draw(p, frame, self.bounds)
        }
        if let Some(Drag::Ink(m)) = draft {
            m.draw(p, frame, self.bounds)
        }
    }
}
#[test]
fn reversed_cross_origin_selection_resize_and_undo() {
    let mut s = Selection::new(R::new(-100, -100, 500, 500), Mode::Region, 0xff0000, 2);
    s.begin((-4, 10), 1., false);
    s.update((-14, 5), 1., false);
    s.finish();
    assert_eq!(s.locked, Some(R::new(-14, 5, 11, 6)));
    s.begin((-14, 5), 1., false);
    s.update((60, 70), 1., false);
    s.finish();
    assert_eq!(s.locked, Some(R::new(-4, 10, 65, 61)));
    s.tool = 1;
    s.begin((20, 30), 1., false);
    s.update((50, 60), 1., false);
    s.finish();
    s.undo(false);
    assert!(s.marks.is_empty());
    s.undo(true);
    assert_eq!(s.marks.len(), 1);
    s.tool = 0;
    s.begin((28, 36), 1., false);
    s.delete();
    s.undo(false);
    s.update((38, 46), 1., false);
    s.finish();
    assert_eq!(s.marks[0].points[0], (30, 40));
}
