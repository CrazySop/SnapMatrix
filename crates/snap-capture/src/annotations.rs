//! Desktop-space vector commands. An undo record holds only the inverse edit;
//! neither history nor the scene owns a copy of the desktop or output pixels.
use crate::{Point, ScreenRect, SelectionTarget};
use std::collections::VecDeque;

mod render;
#[cfg(test)]
mod tests;
pub use render::render_cropped_output;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationTool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Highlighter,
    Text,
    Mosaic,
    Blur,
    SolidRedact,
    StepBadge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolOptions {
    pub color: [u8; 3],
    pub stroke_width: u8,
    pub font_size: u8,
    pub block_size: u8,
    pub blur_radius: u8,
}

impl AnnotationTool {
    pub fn defaults(self) -> ToolOptions {
        ToolOptions {
            color: match self {
                Self::Highlighter => [255, 226, 0],
                Self::SolidRedact => [0; 3],
                _ => [240, 55, 64],
            },
            stroke_width: match self {
                Self::Pen => 3,
                Self::Highlighter => 12,
                _ => 2,
            },
            font_size: 18,
            block_size: 12,
            blur_radius: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Rect(ScreenRect),
    Ellipse(ScreenRect),
    Arrow { from: Point, to: Point },
    Pen(Vec<Point>),
    Highlighter(Vec<Point>),
    Text { at: Point, text: String },
    Mosaic(ScreenRect),
    Blur(ScreenRect),
    SolidRedact(ScreenRect),
    StepBadge { center: Point, number: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub shape: Shape,
    pub style: ToolOptions,
}

type Vertex = (f64, f64);
fn vertex(p: Point) -> Vertex {
    (f64::from(p.0), f64::from(p.1))
}

fn distance(p: Vertex, a: Vertex, b: Vertex) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

fn arrow(from: Point, to: Point, width: u8) -> [(Vertex, Vertex); 3] {
    let (a, b) = (vertex(from), vertex(to));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    let scale = (4.0 * f64::from(width)).max(8.0).min(len * 0.45) / len.max(1.0);
    let wing = |sign: f64| {
        (
            b.0 - scale * (dx + sign * 0.5 * dy),
            b.1 - scale * (dy - sign * 0.5 * dx),
        )
    };
    [(a, b), (b, wing(1.0)), (b, wing(-1.0))]
}

fn badge_half_extension(number: u32) -> f64 {
    f64::from(number.max(1).ilog10().saturating_sub(1)) * 4.0
}

impl Annotation {
    fn valid(&self) -> bool {
        let s = self.style;
        if s.stroke_width == 0 {
            return false;
        }
        match &self.shape {
            Shape::Pen(path) | Shape::Highlighter(path) => !path.is_empty(),
            Shape::Text { text, .. } => {
                !text.is_empty() && matches!(s.font_size, 14 | 18 | 24 | 32)
            }
            Shape::Mosaic(r) => matches!(s.block_size, 6 | 12 | 24) && r.validate().is_ok(),
            Shape::Blur(r) => matches!(s.blur_radius, 4 | 8 | 16) && r.validate().is_ok(),
            Shape::SolidRedact(r) | Shape::Rect(r) | Shape::Ellipse(r) => r.validate().is_ok(),
            _ => true,
        }
    }

    pub fn translated(&self, dx: i64, dy: i64) -> Self {
        let mut result = self.clone();
        let shift = |v: i32, d: i64| {
            i64::from(v)
                .saturating_add(d)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        let pt = |p: &mut Point| *p = (shift(p.0, dx), shift(p.1, dy));
        match &mut result.shape {
            Shape::Rect(r)
            | Shape::Ellipse(r)
            | Shape::Mosaic(r)
            | Shape::Blur(r)
            | Shape::SolidRedact(r) => {
                r.x = shift(r.x, dx);
                r.y = shift(r.y, dy);
            }
            Shape::Arrow { from, to } => {
                pt(from);
                pt(to);
            }
            Shape::Pen(path) | Shape::Highlighter(path) => path.iter_mut().for_each(pt),
            Shape::Text { at, .. } | Shape::StepBadge { center: at, .. } => pt(at),
        }
        result
    }

    fn hit(&self, p: Point) -> bool {
        let (x, y) = vertex(p);
        let width = self.style.stroke_width;
        let radius = f64::from(width) * 0.5 + 3.0;
        match &self.shape {
            Shape::Rect(r) => {
                let (l, t) = (f64::from(r.x), f64::from(r.y));
                let (right, bottom) = ((r.right() - 1) as f64, (r.bottom() - 1) as f64);
                let d = (x - l).min(right - x).min(y - t).min(bottom - y);
                d >= -3.0 && d <= f64::from(width) + 3.0
            }
            Shape::Ellipse(r) => {
                let (rx, ry) = (f64::from(r.width) / 2.0, f64::from(r.height) / 2.0);
                let (a, b) = (x + 0.5 - f64::from(r.x) - rx, y + 0.5 - f64::from(r.y) - ry);
                (((a / rx).hypot(b / ry) - 1.0) * rx.min(ry)).abs() <= radius
            }
            Shape::Arrow { from, to } => arrow(*from, *to, width)
                .iter()
                .any(|&(a, b)| distance((x, y), a, b) <= radius),
            Shape::Pen(path) | Shape::Highlighter(path) => {
                path.iter().enumerate().any(|(i, &b)| {
                    distance((x, y), vertex(path[i.saturating_sub(1)]), vertex(b)) <= radius
                })
            }
            Shape::Text { at, text } => {
                let size = f64::from(self.style.font_size);
                let row = ((y - f64::from(at.1)) / (size * 1.25)).floor();
                row >= 0.0
                    && x >= f64::from(at.0)
                    && text.lines().nth(row as usize).is_some_and(|line| {
                        let units: f64 = line
                            .chars()
                            .map(|c| if c.is_ascii() { 0.6 } else { 1.0 })
                            .sum();
                        x < f64::from(at.0) + size * units
                    })
            }
            Shape::StepBadge { center, number } => {
                let d = ((x - f64::from(center.0)).abs() - badge_half_extension(*number)).max(0.0);
                d.hypot(y - f64::from(center.1)) <= 12.0
            }
            Shape::Mosaic(r) | Shape::Blur(r) | Shape::SolidRedact(r) => r.contains(p.0, p.1),
        }
    }
}

#[derive(Debug)]
enum Edit {
    Insert(usize, Annotation),
    Remove(usize),
    Replace(usize, Annotation),
    Selection(Option<SelectionTarget>),
}

#[derive(Debug)]
struct Command {
    edit: Edit,
    last_step: u32,
}

#[derive(Debug, Default)]
pub struct AnnotationScene {
    items: Vec<Annotation>,
    undo: VecDeque<Command>,
    redo: Vec<Command>,
    last_step: u32,
    target: Option<SelectionTarget>,
}

impl AnnotationScene {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }
    pub fn next_step(&self) -> u32 {
        self.last_step.saturating_add(1)
    }
    pub fn pick(&self, p: Point) -> Option<usize> {
        self.items.iter().rposition(|item| item.hit(p))
    }
    pub(crate) fn target(&self) -> Option<SelectionTarget> {
        self.target
    }
    pub(crate) fn select(&mut self, target: Option<SelectionTarget>) {
        if self.target != target {
            self.record(Edit::Selection(target), self.last_step);
        }
    }

    /// Step numbers are assigned on commit, never on pointer down or repaint.
    pub fn push(&mut self, mut item: Annotation) -> bool {
        if !item.valid() {
            return false;
        }
        let mut step = self.last_step;
        if let Shape::StepBadge { number, .. } = &mut item.shape {
            step = self.next_step();
            *number = step;
        }
        self.record(Edit::Insert(self.items.len(), item), step);
        true
    }

    pub fn replace(&mut self, index: usize, mut item: Annotation) -> bool {
        let Some(old) = self.items.get(index) else {
            return false;
        };
        if let Shape::StepBadge { number, .. } = &mut item.shape {
            let Shape::StepBadge {
                number: existing, ..
            } = old.shape
            else {
                return false;
            };
            *number = existing;
        }
        if !item.valid() || old == &item {
            return false;
        }
        self.record(Edit::Replace(index, item), self.last_step);
        true
    }

    pub fn delete(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.record(Edit::Remove(index), self.last_step);
        true
    }

    fn record(&mut self, edit: Edit, step: u32) {
        let inverse = self.apply(Command {
            edit,
            last_step: step,
        });
        if self.undo.len() == 100 {
            self.undo.pop_front();
        }
        self.undo.push_back(inverse);
        self.redo.clear();
    }

    fn apply(&mut self, cmd: Command) -> Command {
        let edit = match cmd.edit {
            Edit::Insert(i, a) => {
                self.items.insert(i, a);
                Edit::Remove(i)
            }
            Edit::Remove(i) => Edit::Insert(i, self.items.remove(i)),
            Edit::Replace(i, a) => Edit::Replace(i, std::mem::replace(&mut self.items[i], a)),
            Edit::Selection(next) => Edit::Selection(std::mem::replace(&mut self.target, next)),
        };
        Command {
            edit,
            last_step: std::mem::replace(&mut self.last_step, cmd.last_step),
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.undo.pop_back() else {
            return false;
        };
        let inverse = self.apply(cmd);
        self.redo.push(inverse);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.redo.pop() else {
            return false;
        };
        let inverse = self.apply(cmd);
        self.undo.push_back(inverse);
        true
    }
}
