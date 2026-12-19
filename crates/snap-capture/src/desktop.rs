//! A frame and the exact topology used to acquire it. Window discovery is a
//! separate operation and can run after the first presentation.
use crate::{
    MonitorDescriptor, MonitorScope, RgbaFrame, ScreenRect, SnapError, VirtualDesktopTopology,
};

pub type MonitorRect = MonitorDescriptor;
pub type Point = (i32, i32);

pub struct FrozenDesktop {
    frame: RgbaFrame,
    topology: VirtualDesktopTopology,
    topology_generation: u64,
}

impl FrozenDesktop {
    /// The signed origin is derived from the union of the physical monitors.
    pub fn new(
        frame: RgbaFrame,
        monitors: Vec<MonitorRect>,
        topology_generation: u64,
    ) -> Result<Self, SnapError> {
        Self::from_topology(
            frame,
            VirtualDesktopTopology::new(monitors)?,
            topology_generation,
        )
    }

    fn from_topology(
        mut frame: RgbaFrame,
        topology: VirtualDesktopTopology,
        topology_generation: u64,
    ) -> Result<Self, SnapError> {
        frame.validate()?;
        let b = topology.bounds();
        ScreenRect::new(0, 0, frame.width, frame.height).validate()?;
        if (frame.width, frame.height) != (b.width, b.height) {
            return Err(SnapError::CaptureFailed(
                "frame does not match desktop topology".into(),
            ));
        }
        // GDI does not define the bytes between displays. Touch gaps only.
        for gap in gaps(b, topology.monitors()) {
            let left = gap.x.abs_diff(b.x) as usize;
            let top = gap.y.abs_diff(b.y) as usize;
            for row in top..top + gap.height as usize {
                let start = (row * frame.width as usize + left) * 4;
                for p in frame.pixels[start..start + gap.width as usize * 4].chunks_exact_mut(4) {
                    p.copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        Ok(Self {
            frame,
            topology,
            topology_generation,
        })
    }

    /// Pass the cached topology for the current WM_DISPLAYCHANGE generation.
    #[cfg(windows)]
    pub fn capture(topology: VirtualDesktopTopology, generation: u64) -> Result<Self, SnapError> {
        let frame = crate::capture_virtual_rect_win32(topology.bounds())?;
        Self::from_topology(frame, topology, generation)
    }

    pub fn frame(&self) -> &RgbaFrame {
        &self.frame
    }
    pub fn bounds(&self) -> ScreenRect {
        self.topology.bounds()
    }
    pub fn origin(&self) -> Point {
        (self.bounds().x, self.bounds().y)
    }
    pub fn monitors(&self) -> &[MonitorRect] {
        self.topology.monitors()
    }
    pub fn topology_generation(&self) -> u64 {
        self.topology_generation
    }

    pub fn scope_rect(&self, scope: MonitorScope, cursor: Point) -> Result<ScreenRect, SnapError> {
        match scope {
            MonitorScope::AllVirtualDesktop => return Ok(self.bounds()),
            MonitorScope::PrimaryMonitor => self.monitors().iter().find(|m| m.is_primary),
            MonitorScope::CursorMonitor => self.topology.monitor_at(cursor.0, cursor.1),
        }
        .map(|m| m.bounds())
        .ok_or_else(|| SnapError::CaptureFailed("requested monitor unavailable".into()))
    }

    pub fn capture_scope(
        &self,
        scope: MonitorScope,
        cursor: Point,
    ) -> Result<RgbaFrame, SnapError> {
        let rect = self.scope_rect(scope, cursor)?;
        let mut crop = self.crop(rect)?;
        if scope != MonitorScope::AllVirtualDesktop {
            if let Some(m) = self.monitors().iter().find(|m| m.bounds() == rect) {
                crop.dpi_x = m.dpi;
                crop.dpi_y = m.dpi;
            }
        }
        Ok(crop)
    }

    pub(crate) fn valid_selection(&self, r: ScreenRect) -> bool {
        self.bounds().encloses(r)
            && self
                .monitors()
                .iter()
                .any(|m| m.bounds().intersection(r).is_some())
    }

    pub fn crop(&self, rect: ScreenRect) -> Result<RgbaFrame, SnapError> {
        if !self.valid_selection(rect) {
            return Err(SnapError::CaptureFailed(
                "selection outside physical displays".into(),
            ));
        }
        let (ox, oy) = self.origin();
        self.frame.crop_rect(ScreenRect::new(
            rect.x - ox,
            rect.y - oy,
            rect.width,
            rect.height,
        ))
    }

    pub fn sample_magnifier(&self, cursor: Point) -> Result<MagnifierSample, SnapError> {
        let (ox, oy) = self.origin();
        let x =
            (i64::from(cursor.0) - i64::from(ox)).clamp(0, i64::from(self.frame.width) - 1) as u32;
        let y =
            (i64::from(cursor.1) - i64::from(oy)).clamp(0, i64::from(self.frame.height) - 1) as u32;
        let i = (y as usize * self.frame.width as usize + x as usize) * 4;
        Ok(MagnifierSample {
            cursor: (ox + x as i32, oy + y as i32),
            rgb: self.frame.pixels[i..i + 3].try_into().unwrap(),
            grid: self.frame.sample_magnifier_grid(x, y, 4)?,
        })
    }
}

/// Subtract display rectangles, not their areas (cloned displays can overlap).
pub(crate) fn gaps(bounds: ScreenRect, monitors: &[MonitorRect]) -> Vec<ScreenRect> {
    if monitors.iter().any(|m| m.bounds().encloses(bounds)) {
        return Vec::new();
    }
    let mut gaps = vec![bounds];
    for m in monitors {
        let mut next = Vec::new();
        for r in gaps {
            let Some(i) = r.intersection(m.bounds()) else {
                next.push(r);
                continue;
            };
            let pieces = [
                ScreenRect::new(r.x, r.y, r.width, i.y.abs_diff(r.y)),
                ScreenRect::new(
                    r.x,
                    i.bottom() as i32,
                    r.width,
                    (r.bottom() - i.bottom()) as u32,
                ),
                ScreenRect::new(r.x, i.y, i.x.abs_diff(r.x), i.height),
                ScreenRect::new(
                    i.right() as i32,
                    i.y,
                    (r.right() - i.right()) as u32,
                    i.height,
                ),
            ];
            next.extend(pieces.into_iter().filter(|r| r.width > 0 && r.height > 0));
        }
        gaps = next;
    }
    gaps
}

#[cfg(windows)]
pub fn freeze_desktop(topology_generation: u64) -> Result<FrozenDesktop, SnapError> {
    FrozenDesktop::capture(
        VirtualDesktopTopology::new(crate::enumerate_monitors_win32()?)?,
        topology_generation,
    )
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagnifierSample {
    pub cursor: Point,
    pub grid: RgbaFrame,
    pub rgb: [u8; 3],
}

impl MagnifierSample {
    pub fn color_string(&self, format: ColorFormat) -> String {
        let [r, g, b] = self.rgb;
        match format {
            ColorFormat::Hex => format!("#{r:02X}{g:02X}{b:02X}"),
            ColorFormat::Rgb => format!("RGB({r}, {g}, {b})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_scopes_gaps_and_raw_sampler_share_one_origin() {
        let a = MonitorRect {
            id: 1,
            x: -2,
            y: -1,
            width: 2,
            height: 2,
            dpi: 144,
            is_primary: false,
        };
        let b = MonitorRect {
            id: 2,
            x: 0,
            y: 0,
            width: 3,
            height: 1,
            dpi: 96,
            is_primary: true,
        };
        let f = RgbaFrame::new(
            5,
            2,
            96,
            96,
            (0..10).flat_map(|n| [n, 171, 254, 255]).collect(),
        )
        .unwrap();
        let d = FrozenDesktop::new(f, vec![a, b], 37).unwrap();
        assert_eq!(d.origin(), (-2, -1));
        assert_eq!(d.topology_generation(), 37);
        let cursor = (-1, 0);
        assert_eq!(
            d.scope_rect(MonitorScope::PrimaryMonitor, cursor).unwrap(),
            b.bounds()
        );
        assert_eq!(
            d.scope_rect(MonitorScope::CursorMonitor, cursor).unwrap(),
            a.bounds()
        );
        let f = d
            .capture_scope(MonitorScope::CursorMonitor, cursor)
            .unwrap();
        assert_eq!(
            (f.width, f.height, f.dpi_x, f.rgb_hex_at(1, 1)),
            (2, 2, 144, "#06ABFE".into())
        );
        let all = d
            .capture_scope(MonitorScope::AllVirtualDesktop, cursor)
            .unwrap();
        assert_eq!(&all.pixels[8..20], [0, 0, 0, 255].repeat(3));
        assert!(d.crop(ScreenRect::new(0, -1, 2, 1)).is_err());
        assert!(d.scope_rect(MonitorScope::CursorMonitor, (0, -1)).is_err());
        let p = d.sample_magnifier((-2, -1)).unwrap();
        assert_eq!((p.grid.width, p.grid.height), (108, 108));
        assert_eq!(p.grid.rgb_hex_at(0, 0), "#00ABFE");
        assert_eq!(p.grid.rgb_hex_at(59, 59), "#00ABFE");
        assert_eq!(p.grid.rgb_hex_at(60, 60), "#06ABFE");
        assert_eq!(p.grid.rgb_hex_at(107, 107), "#09ABFE");
        assert_eq!(p.color_string(ColorFormat::Rgb), "RGB(0, 171, 254)");
    }
}
