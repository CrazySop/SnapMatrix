use super::OverlaySession;
use crate::frame::draw_numbers;
use crate::{RgbaFrame, ScreenRect, SnapError, MAGNIFIER_SCALE};

const ACCENT: [u8; 4] = [0, 214, 255, 255];
const PANEL: [u8; 4] = [20, 27, 39, 255];
const GRID: [u8; 4] = [61, 71, 83, 255];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagnifierHud {
    pub cursor: (i32, i32),
    pub selection: Option<ScreenRect>,
    /// Placement in the preview frame, independent of the signed desktop origin.
    pub bounds: ScreenRect,
    /// Raw 12x sample, before overlay decorations or annotations.
    pub grid: RgbaFrame,
}

impl OverlaySession {
    pub fn magnifier_hud(&self) -> Result<MagnifierHud, SnapError> {
        let (x, y) = self.local(self.cursor);
        let (w, h) = (self.frozen.width, self.frozen.height);
        let tiles = w.saturating_sub(8).min(h.saturating_sub(36)) / MAGNIFIER_SCALE;
        let radius = (tiles.saturating_sub(1) / 2).min(4);
        let grid = self
            .frozen
            .sample_magnifier_grid(x as u32, y as u32, radius)?;
        let width = 116.min(w);
        let height = (grid.height + 36).min(h);
        let place = |cursor: i32, span: u32, limit: u32| {
            let after = i64::from(cursor) + 16;
            if after + i64::from(span) <= i64::from(limit) {
                after as i32
            } else {
                (cursor - 16 - span as i32).max(0)
            }
        };
        Ok(MagnifierHud {
            cursor: self.cursor,
            selection: self.selection(),
            bounds: ScreenRect::new(place(x, width, w), place(y, height, h), width, height),
            grid,
        })
    }

    pub fn render_overlay_preview(&self) -> RgbaFrame {
        let mut preview = self.frozen.clone();
        self.decorate(&mut preview);
        preview
    }

    /// The Win32 paint path reuses its full-size back buffer between mouse moves.
    pub(super) fn decorate(&self, frame: &mut RgbaFrame) {
        for mark in &self.annotations {
            mark.draw(frame);
        }
        if let Some(mark) = self.pending_annotation() {
            mark.draw(frame);
        }
        let region = self.selection().map(|r| self.local_rect(r));
        let stride = frame.width as usize * 4;
        for (y, row) in frame.pixels.chunks_exact_mut(stride).enumerate() {
            let (start, end) = match region {
                Some(r) if y >= r.y as usize && y < r.bottom() as usize => {
                    (r.x as usize * 4, r.right() as usize * 4)
                }
                _ => (0, 0),
            };
            let (left, rest) = row.split_at_mut(start);
            for p in left
                .chunks_exact_mut(4)
                .chain(rest[end - start..].chunks_exact_mut(4))
            {
                p[0] >>= 1;
                p[1] >>= 1;
                p[2] >>= 1;
            }
        }
        if let Some(r) = region {
            let (x0, x1) = (i64::from(r.x), r.right() - 1);
            let (y0, y1) = (i64::from(r.y), r.bottom() - 1);
            for x in x0..=x1 {
                frame.paint(x, y0, ACCENT);
                frame.paint(x, y1, ACCENT);
            }
            for y in y0..=y1 {
                frame.paint(x0, y, ACCENT);
                frame.paint(x1, y, ACCENT);
            }
            for x in [x0, x1] {
                for y in [y0, y1] {
                    for dy in -2..=2 {
                        for dx in -2..=2 {
                            frame.paint(x + dx, y + dy, ACCENT);
                        }
                    }
                }
            }
        }
        if let Ok(hud) = self.magnifier_hud() {
            hud.draw(frame);
        }
    }
}

impl MagnifierHud {
    fn draw(&self, frame: &mut RgbaFrame) {
        let (left, top) = (i64::from(self.bounds.x), i64::from(self.bounds.y));
        let width = i64::from(self.bounds.width);
        let height = i64::from(self.bounds.height);
        let scale = i64::from(MAGNIFIER_SCALE);
        let side = i64::from(self.grid.width);
        let middle = (side / scale) / 2;
        for y in 0..height {
            for x in 0..width {
                let (gx, gy) = (x - (width - side) / 2, y - 4);
                let color = if (0..side).contains(&gx) && (0..side).contains(&gy) {
                    let center = gx / scale == middle && gy / scale == middle;
                    let (dx, dy) = (gx % scale, gy % scale);
                    if center && (dx == 0 || dy == 0 || dx == scale - 1 || dy == scale - 1) {
                        ACCENT
                    } else if dx == 0 || dy == 0 {
                        GRID
                    } else {
                        let i = ((gy * side + gx) * 4) as usize;
                        let p = &self.grid.pixels[i..i + 3];
                        [p[0], p[1], p[2], 255]
                    }
                } else {
                    PANEL
                };
                frame.paint(left + x, top + y, color);
            }
        }
        let (w, h) = self.selection.map_or((0, 0), |r| (r.width, r.height));
        let labels = [
            format!("{},{}", self.cursor.0, self.cursor.1),
            format!("{w}x{h}"),
        ];
        for (i, label) in labels.iter().enumerate() {
            let units = 4 * label.len() as i64 - 1;
            let scale = if units * 2 + 4 <= width { 2 } else { 1 };
            let y = side + 8 + 14 * i as i64;
            if units * scale <= width && y + 5 * scale <= height {
                draw_numbers(
                    frame,
                    label,
                    left + (width - units * scale) / 2,
                    top + y,
                    scale,
                );
            }
        }
    }
}
