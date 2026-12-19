//! Screen coordinates are signed physical pixels. Right and bottom edges are exclusive.
use crate::SnapError;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    pub fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && i64::from(x) < self.right() && i64::from(y) < self.bottom()
    }

    pub(crate) fn encloses(self, other: Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    pub(crate) fn intersection(self, other: Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = self.right().min(other.right()) - i64::from(x);
        let height = self.bottom().min(other.bottom()) - i64::from(y);
        (width > 0 && height > 0).then(|| Self::new(x, y, width as u32, height as u32))
    }

    pub(crate) fn validate(self) -> Result<(), SnapError> {
        if self.width == 0
            || self.height == 0
            || self.right() > i64::from(i32::MAX)
            || self.bottom() > i64::from(i32::MAX)
        {
            return Err(SnapError::CaptureFailed(
                "empty or unrepresentable rectangle".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorDescriptor {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub is_primary: bool,
}

impl MonitorDescriptor {
    pub fn bounds(self) -> ScreenRect {
        ScreenRect::new(self.x, self.y, self.width, self.height)
    }

    /// Map monitor-local 96-DPI units, rounding ties away from zero.
    /// The monitor's virtual desktop origin is already physical and must not be scaled.
    pub fn logical_to_physical(self, x: i32, y: i32) -> Option<(i32, i32)> {
        if self.dpi == 0 {
            return None;
        }
        let map = |origin: i32, offset: i32| {
            let scaled = i64::from(offset) * i64::from(self.dpi);
            i32::try_from(i64::from(origin) + (scaled + scaled.signum() * 48) / 96).ok()
        };
        Some((map(self.x, x)?, map(self.y, y)?))
    }
}

#[derive(Debug, Clone)]
pub struct VirtualDesktopTopology {
    monitors: Vec<MonitorDescriptor>,
    bounds: ScreenRect,
}

impl VirtualDesktopTopology {
    pub fn new(monitors: Vec<MonitorDescriptor>) -> Result<Self, SnapError> {
        let first = monitors
            .first()
            .ok_or_else(|| SnapError::CaptureFailed("no monitors".into()))?;
        let (mut x, mut y) = (first.x, first.y);
        let (mut right, mut bottom) = (first.bounds().right(), first.bounds().bottom());
        for (i, monitor) in monitors.iter().enumerate() {
            let rect = monitor.bounds();
            rect.validate()?;
            if monitor.dpi == 0 || monitors[..i].iter().any(|m| m.id == monitor.id) {
                return Err(SnapError::CaptureFailed(
                    "invalid monitor DPI or duplicate ID".into(),
                ));
            }
            x = x.min(rect.x);
            y = y.min(rect.y);
            right = right.max(rect.right());
            bottom = bottom.max(rect.bottom());
        }
        let bounds = ScreenRect::new(
            x,
            y,
            (right - i64::from(x)) as u32,
            (bottom - i64::from(y)) as u32,
        );
        Ok(Self { monitors, bounds })
    }

    pub fn bounds(&self) -> ScreenRect {
        self.bounds
    }

    pub fn monitors(&self) -> &[MonitorDescriptor] {
        &self.monitors
    }

    pub fn monitor_at(&self, x: i32, y: i32) -> Option<&MonitorDescriptor> {
        self.monitors.iter().find(|m| m.bounds().contains(x, y))
    }

    /// Coordinates are local to the named monitor, so seams and desktop gaps are unambiguous.
    pub fn logical_to_physical(&self, monitor_id: u32, x: i32, y: i32) -> Option<(i32, i32)> {
        self.monitors
            .iter()
            .find(|m| m.id == monitor_id)?
            .logical_to_physical(x, y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionSelection {
    rect: ScreenRect,
    bounds: ScreenRect,
}

impl RegionSelection {
    pub fn new(rect: ScreenRect, bounds: ScreenRect) -> Result<Self, SnapError> {
        bounds.validate()?;
        rect.validate()?;
        if !bounds.encloses(rect) {
            return Err(SnapError::CaptureFailed("selection outside desktop".into()));
        }
        Ok(Self { rect, bounds })
    }

    pub fn rect(&self) -> ScreenRect {
        self.rect
    }

    /// Move by one physical pixel along each requested direction.
    pub fn nudge_1px(&mut self, dx: i32, dy: i32) {
        self.nudge_move(dx.signum(), dy.signum());
    }

    /// Deltas are physical pixels even on scaled monitors.
    pub fn nudge_move(&mut self, dx: i32, dy: i32) {
        let r = &mut self.rect;
        r.x = r.x.saturating_add(dx).clamp(
            self.bounds.x,
            (self.bounds.right() - i64::from(r.width)) as i32,
        );
        r.y = r.y.saturating_add(dy).clamp(
            self.bounds.y,
            (self.bounds.bottom() - i64::from(r.height)) as i32,
        );
    }

    /// Positive deltas move the selected edge right/down. Keep the opposite edge fixed.
    pub fn nudge_resize_edge(&mut self, edge: Edge, delta: i32) {
        let r = &mut self.rect;
        let (mut right, mut bottom) = (r.right() as i32, r.bottom() as i32);
        match edge {
            Edge::Left => r.x = r.x.saturating_add(delta).clamp(self.bounds.x, right - 1),
            Edge::Top => r.y = r.y.saturating_add(delta).clamp(self.bounds.y, bottom - 1),
            Edge::Right => {
                right = right
                    .saturating_add(delta)
                    .clamp(r.x + 1, self.bounds.right() as i32)
            }
            Edge::Bottom => {
                bottom = bottom
                    .saturating_add(delta)
                    .clamp(r.y + 1, self.bounds.bottom() as i32)
            }
        }
        r.width = right.abs_diff(r.x);
        r.height = bottom.abs_diff(r.y);
    }
}

/// Clones share the last confirmed physical selection, including across hotkey threads.
#[derive(Debug, Clone, Default)]
pub struct LastRegionMemory(Arc<Mutex<Option<ScreenRect>>>);

impl LastRegionMemory {
    pub fn remember(&self, rect: ScreenRect) -> Result<(), SnapError> {
        rect.validate()?;
        *self.0.lock().unwrap() = Some(rect);
        Ok(())
    }

    pub fn recall(&self) -> Option<ScreenRect> {
        *self.0.lock().unwrap()
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop() -> VirtualDesktopTopology {
        VirtualDesktopTopology::new(vec![
            MonitorDescriptor {
                id: 1,
                x: -2560,
                y: -400,
                width: 2560,
                height: 1440,
                dpi: 144,
                is_primary: false,
            },
            MonitorDescriptor {
                id: 2,
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                dpi: 192,
                is_primary: true,
            },
        ])
        .unwrap()
    }

    #[test]
    fn mixed_dpi_preserves_negative_origins_and_rounds_offsets() {
        let d = desktop();
        assert_eq!(d.bounds(), ScreenRect::new(-2560, -400, 6400, 2560));
        assert_eq!(d.logical_to_physical(1, 100, 1), Some((-2410, -398)));
        assert_eq!(d.logical_to_physical(1, 1, -1), Some((-2558, -402)));
        assert_eq!(d.logical_to_physical(2, 100, 1), Some((200, 2)));
        assert_eq!(d.logical_to_physical(3, 0, 0), None);
    }

    #[test]
    fn seam_and_gap_are_distinct() {
        let d = desktop();
        assert_eq!(d.monitor_at(-1, 0).unwrap().id, 1);
        assert!(d.monitor_at(0, 0).unwrap().is_primary);
        assert!(d.monitor_at(0, -1).is_none());
        assert!(d.monitor_at(-1, 1040).is_none());
    }

    #[test]
    fn invalid_topology_is_rejected() {
        let m = desktop().monitors()[0];
        assert!(VirtualDesktopTopology::new(vec![]).is_err());
        assert!(VirtualDesktopTopology::new(vec![m, m]).is_err());
        assert!(VirtualDesktopTopology::new(vec![MonitorDescriptor { dpi: 0, ..m }]).is_err());
        assert!(VirtualDesktopTopology::new(vec![MonitorDescriptor { x: i32::MAX, ..m }]).is_err());
    }

    #[test]
    fn move_one_pixel_then_clamp_without_changing_size() {
        let mut s =
            RegionSelection::new(ScreenRect::new(-1, 0, 10, 20), desktop().bounds()).unwrap();
        s.nudge_move(1, -1);
        assert_eq!(s.rect(), ScreenRect::new(0, -1, 10, 20));
        s.nudge_move(i32::MIN, i32::MIN);
        assert_eq!(s.rect(), ScreenRect::new(-2560, -400, 10, 20));
        s.nudge_move(i32::MAX, i32::MAX);
        assert_eq!(s.rect(), ScreenRect::new(3830, 2140, 10, 20));
    }

    #[test]
    fn edges_stop_at_desktop_and_at_one_pixel() {
        let b = desktop().bounds();
        let mut s = RegionSelection::new(ScreenRect::new(-2, -2, 4, 4), b).unwrap();
        s.nudge_resize_edge(Edge::Left, 1);
        s.nudge_resize_edge(Edge::Bottom, -1);
        assert_eq!(s.rect(), ScreenRect::new(-1, -2, 3, 3));
        s.nudge_resize_edge(Edge::Right, -50);
        s.nudge_resize_edge(Edge::Top, 50);
        assert_eq!(s.rect(), ScreenRect::new(-1, 0, 1, 1));
        for edge in [Edge::Top, Edge::Left] {
            s.nudge_resize_edge(edge, i32::MIN);
        }
        for edge in [Edge::Right, Edge::Bottom] {
            s.nudge_resize_edge(edge, i32::MAX);
        }
        assert_eq!(s.rect(), b);
        assert!(RegionSelection::new(ScreenRect::new(3840, 0, 1, 1), b).is_err());
    }

    #[test]
    fn repeat_shares_only_valid_selections_between_threads() {
        let memory = LastRegionMemory::default();
        let worker = memory.clone();
        let rect = ScreenRect::new(-50, 0, 100, 20);
        std::thread::spawn(move || worker.remember(rect))
            .join()
            .unwrap()
            .unwrap();
        assert!(memory.remember(ScreenRect::new(0, 0, 0, 1)).is_err());
        assert_eq!(memory.recall(), Some(rect));
        memory.clear();
        assert_eq!(memory.recall(), None);
    }
}
