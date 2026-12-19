//! Frozen desktop selector. Input and selections use physical screen coordinates,
//! while annotations stay attached to the underlying frame pixels across nudges.
use crate::frame::{badge, mosaic};
use crate::{
    apply_annotations, hit_test_target, AnnotationPrimitive, RegionSelection, RgbaFrame,
    ScreenRect, SnapError, WindowCandidate,
};

mod geometry;
mod preview;
mod selection;
#[cfg(test)]
mod selection_tests;
pub use geometry::{hit_test_handle, ResizeHandle};
pub use preview::MagnifierHud;
pub use selection::{
    SelectionAction, SelectionKey, SelectionMode, SelectionSession, SelectionState,
    SelectionTarget, TargetKind,
};
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub use win32::select_region_interactive_win32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayTool {
    Select,
    Rectangle,
    Arrow,
    StepBadge,
    MosaicBlur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKey {
    Char(char),
    Left,
    Up,
    Right,
    Down,
    Enter,
    Escape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayStatus {
    Active,
    Confirmed,
    Cancelled,
}

/// Frame-local placement gives the existing whole-frame badge and mosaic
/// primitives a position and an extent without changing their public format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayAnnotation {
    pub bounds: ScreenRect,
    pub primitive: AnnotationPrimitive,
}

impl OverlayAnnotation {
    fn draw(&self, frame: &mut RgbaFrame) {
        match self.primitive {
            AnnotationPrimitive::StepBadge(n) => {
                badge(
                    frame,
                    n,
                    (i64::from(self.bounds.x), i64::from(self.bounds.y)),
                    2,
                );
            }
            AnnotationPrimitive::Mosaic { block_px } => mosaic(frame, block_px, self.bounds),
            primitive => apply_annotations(frame, &[primitive]).expect("validated overlay frame"),
        }
    }
}

type Point = (i32, i32);

fn clamp_point((x, y): Point, bounds: ScreenRect) -> Point {
    (
        x.clamp(bounds.x, (bounds.right() - 1) as i32),
        y.clamp(bounds.y, (bounds.bottom() - 1) as i32),
    )
}

// Both pointed-at pixels are included, even when dragging back to the origin
// or selecting the very last row/column. ScreenRect still has exclusive ends.
fn drag_rect(a: Point, b: Point) -> ScreenRect {
    ScreenRect::new(
        a.0.min(b.0),
        a.1.min(b.1),
        a.0.abs_diff(b.0) + 1,
        a.1.abs_diff(b.1) + 1,
    )
}

/// A single selection on an immutable desktop snapshot. Click to lock a hover
/// target or drag across both endpoint pixels. Press a tool key again to return
/// to selection mode. Call `finish` once the status leaves `Active`.
pub struct OverlaySession {
    frozen: RgbaFrame,
    bounds: ScreenRect,
    candidates: Vec<WindowCandidate>,
    last_region: Option<ScreenRect>,
    cursor: Point,
    hover: Option<ScreenRect>,
    pinned: Option<ScreenRect>,
    drag_from: Option<Point>,
    tool: OverlayTool,
    annotations: Vec<OverlayAnnotation>,
    status: OverlayStatus,
}

impl OverlaySession {
    pub fn new(
        frozen: RgbaFrame,
        origin_x: i32,
        origin_y: i32,
        candidates: impl Into<Option<Vec<WindowCandidate>>>,
        last_region: Option<ScreenRect>,
    ) -> Result<Self, SnapError> {
        frozen.validate()?;
        let bounds = ScreenRect::new(origin_x, origin_y, frozen.width, frozen.height);
        bounds.validate()?;
        // Frame-local positions must also be representable by ScreenRect.
        ScreenRect::new(0, 0, frozen.width, frozen.height).validate()?;
        let mut session = Self {
            frozen,
            bounds,
            candidates: candidates.into().unwrap_or_default(),
            last_region: last_region.and_then(|r| bounds.intersection(r)),
            cursor: (origin_x, origin_y),
            hover: None,
            pinned: None,
            drag_from: None,
            tool: OverlayTool::Select,
            annotations: Vec::new(),
            status: OverlayStatus::Active,
        };
        session.pointer_move(origin_x, origin_y);
        Ok(session)
    }

    pub fn status(&self) -> OverlayStatus {
        self.status
    }

    pub fn cursor(&self) -> Point {
        self.cursor
    }

    pub fn tool(&self) -> OverlayTool {
        self.tool
    }

    pub fn annotations(&self) -> &[OverlayAnnotation] {
        &self.annotations
    }

    /// The current drag preview, locked region or live hover target, in that order.
    pub fn selection(&self) -> Option<ScreenRect> {
        if self.tool == OverlayTool::Select {
            if let Some(start) = self.drag_from {
                if start != self.cursor {
                    return Some(drag_rect(start, self.cursor));
                }
            }
        }
        self.pinned.or(self.hover)
    }

    fn local(&self, (x, y): Point) -> Point {
        (x - self.bounds.x, y - self.bounds.y)
    }

    fn local_rect(&self, rect: ScreenRect) -> ScreenRect {
        let (x, y) = self.local((rect.x, rect.y));
        ScreenRect { x, y, ..rect }
    }

    pub fn pointer_move(&mut self, x: i32, y: i32) {
        if self.status != OverlayStatus::Active {
            return;
        }
        self.cursor = clamp_point((x, y), self.bounds);
        if self.drag_from.is_none() && self.pinned.is_none() {
            self.hover = hit_test_target(self.cursor.0, self.cursor.1, &self.candidates)
                .and_then(|r| self.bounds.intersection(r));
        }
    }

    pub fn pointer_down(&mut self, x: i32, y: i32) {
        if self.status != OverlayStatus::Active || self.drag_from.is_some() {
            return;
        }
        self.pointer_move(x, y);
        if self.tool == OverlayTool::Select || self.pinned.is_some_and(|r| r.contains(x, y)) {
            self.drag_from = Some(self.cursor);
        }
    }

    pub fn pointer_up(&mut self, x: i32, y: i32) {
        if self.status != OverlayStatus::Active {
            return;
        }
        self.pointer_move(x, y);
        let Some(start) = self.drag_from else { return };
        if let Some(mark) = self.pending_annotation() {
            self.annotations.push(mark);
        } else {
            // A stationary click locks the snapped target for subsequent edits.
            self.pinned = self
                .selection()
                .or_else(|| Some(drag_rect(start, self.cursor)));
        }
        self.drag_from = None;
    }

    fn pending_annotation(&self) -> Option<OverlayAnnotation> {
        let from = self.local(self.drag_from?);
        let selection = self.pinned?;
        let to = self.local(clamp_point(self.cursor, selection));
        let mut bounds = drag_rect(from, to);
        let color = [240, 55, 64, 255];
        let primitive = match self.tool {
            OverlayTool::Select => return None,
            OverlayTool::Rectangle => AnnotationPrimitive::Rect {
                rect: bounds,
                color,
                thickness: 2,
            },
            OverlayTool::Arrow => AnnotationPrimitive::Arrow { from, to, color },
            OverlayTool::StepBadge => {
                let n = self
                    .annotations
                    .iter()
                    .filter(|a| matches!(a.primitive, AnnotationPrimitive::StepBadge(_)))
                    .count() as u32
                    + 1;
                let area = self.local_rect(selection);
                let w = (8 * (n.ilog10() + 1) + 6).min(area.width);
                let h = 18.min(area.height);
                let x = (to.0 - (w / 2) as i32).clamp(area.x, area.right() as i32 - w as i32);
                let y = (to.1 - (h / 2) as i32).clamp(area.y, area.bottom() as i32 - h as i32);
                bounds = ScreenRect::new(x, y, w, h);
                AnnotationPrimitive::StepBadge(n)
            }
            OverlayTool::MosaicBlur => AnnotationPrimitive::Mosaic { block_px: 12 },
        };
        Some(OverlayAnnotation { bounds, primitive })
    }

    pub fn key_down(&mut self, key: OverlayKey) {
        if self.status != OverlayStatus::Active {
            return;
        }
        let key = match key {
            OverlayKey::Char(c) => OverlayKey::Char(c.to_ascii_uppercase()),
            other => other,
        };
        match key {
            OverlayKey::Escape => self.cancel(),
            OverlayKey::Enter => self.confirm(),
            _ if self.drag_from.is_some() => (),
            OverlayKey::Up | OverlayKey::Char('W') => self.nudge(0, -1),
            OverlayKey::Down | OverlayKey::Char('S') => self.nudge(0, 1),
            OverlayKey::Left | OverlayKey::Char('A') => self.nudge(-1, 0),
            OverlayKey::Right | OverlayKey::Char('D') => self.nudge(1, 0),
            OverlayKey::Char('R') => {
                if let Some(last) = self.last_region {
                    self.pinned = Some(last);
                    self.tool = OverlayTool::Select;
                }
            }
            OverlayKey::Char('Z') => {
                self.annotations.pop();
            }
            OverlayKey::Char(c) => {
                let tool = match c {
                    '1' => OverlayTool::Rectangle,
                    '2' => OverlayTool::Arrow,
                    '3' => OverlayTool::StepBadge,
                    '4' => OverlayTool::MosaicBlur,
                    _ => return,
                };
                self.pinned = self.selection().or(Some(self.bounds));
                self.tool = if self.tool == tool {
                    OverlayTool::Select
                } else {
                    tool
                };
            }
        }
    }

    fn nudge(&mut self, dx: i32, dy: i32) {
        if let Some(rect) = self.selection() {
            let mut region = RegionSelection::new(rect, self.bounds).expect("clipped selection");
            region.nudge_1px(dx, dy);
            self.pinned = Some(region.rect());
        }
    }

    pub fn confirm(&mut self) {
        if self.status != OverlayStatus::Active {
            return;
        }
        if self.drag_from.is_some() {
            self.pointer_up(self.cursor.0, self.cursor.1);
        }
        if self.selection().is_some() {
            self.status = OverlayStatus::Confirmed;
        }
    }

    pub fn cancel(&mut self) {
        if self.status == OverlayStatus::Active {
            self.drag_from = None;
            self.status = OverlayStatus::Cancelled;
        }
    }

    pub fn right_click(&mut self) {
        self.cancel();
    }

    /// Only committed annotations reach the crop. Preview UI never touches the source.
    pub fn finish(mut self) -> Result<Option<(RgbaFrame, ScreenRect)>, SnapError> {
        match self.status {
            OverlayStatus::Cancelled => Ok(None),
            OverlayStatus::Active => {
                Err(SnapError::CaptureFailed("selection is still active".into()))
            }
            OverlayStatus::Confirmed => {
                let rect = self.selection().expect("confirmed selection");
                for mark in &self.annotations {
                    mark.draw(&mut self.frozen);
                }
                let frame = if rect == self.bounds {
                    self.frozen
                } else {
                    self.frozen.crop_rect(self.local_rect(rect))?
                };
                Ok(Some((frame, rect)))
            }
        }
    }
}
