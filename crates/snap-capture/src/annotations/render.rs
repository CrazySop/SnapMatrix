//! Render only the native-resolution crop, in command order. All coordinates
//! entering the rasterizer are signed desktop pixels, including off-crop items.
use super::{arrow, badge_half_extension, distance, vertex, AnnotationScene, Shape, Vertex};
use crate::{FrozenDesktop, Point, RgbaFrame, ScreenRect, SnapError};

mod text;

/// Produce a flattened, independent image. The output contains only the crop
/// and committed pixels. Use solid redaction to conceal sensitive text, as
/// spatial filters can leave features recognizable.
pub fn render_cropped_output(
    desktop: &FrozenDesktop,
    selection_rect: ScreenRect,
    scene: &AnnotationScene,
) -> Result<RgbaFrame, SnapError> {
    let mut image = desktop.crop(selection_rect)?;
    let mut surface = Surface {
        rect: selection_rect,
        frame: &mut image,
    };
    let mut fonts = text::Fonts::default();
    for mark in scene.items() {
        let color = mark.style.color;
        let width = mark.style.stroke_width;
        let t = i64::from(width);
        match &mark.shape {
            Shape::Rect(r) => surface.fill(*r, color, |x, y| {
                let (x, y) = (i64::from(x), i64::from(y));
                if x < i64::from(r.x) + t
                    || y < i64::from(r.y) + t
                    || x >= r.right() - t
                    || y >= r.bottom() - t
                {
                    255
                } else {
                    0
                }
            }),
            Shape::Ellipse(r) => {
                let (rx, ry) = (f64::from(r.width) / 2.0, f64::from(r.height) / 2.0);
                surface.fill(*r, color, |x, y| {
                    let dx = f64::from(x) - f64::from(r.x) + 0.5 - rx;
                    let dy = f64::from(y) - f64::from(r.y) + 0.5 - ry;
                    let coverage = |a: f64, b: f64| {
                        if a <= 0.0 || b <= 0.0 {
                            return 0.0;
                        }
                        let d = (dx / a).hypot(dy / b);
                        ((1.0 - d) * a.min(b) + 0.5).clamp(0.0, 1.0)
                    };
                    let w = f64::from(width);
                    ((coverage(rx, ry) - coverage(rx - w, ry - w)) * 255.0).round() as u8
                });
            }
            Shape::Arrow { from, to } => {
                surface.stroke(&arrow(*from, *to, width), width, color, false)
            }
            Shape::Pen(path) | Shape::Highlighter(path) => {
                let segments = smooth_path(path);
                surface.stroke(
                    &segments,
                    width,
                    color,
                    matches!(mark.shape, Shape::Highlighter(_)),
                );
            }
            Shape::Text { at, text } => {
                fonts.draw(&mut surface, *at, text, mark.style.font_size, color, false)?
            }
            Shape::StepBadge { center, number } => {
                let ext = badge_half_extension(*number) as i32;
                let (cx, cy) = *center;
                let area = ScreenRect::new(
                    cx.saturating_sub(12 + ext),
                    cy.saturating_sub(12),
                    (24 + ext * 2) as u32,
                    24,
                );
                surface.fill(area, color, |x, y| {
                    let dx = ((f64::from(x) + 0.5 - f64::from(cx)).abs() - f64::from(ext)).max(0.0);
                    let dy = f64::from(y) + 0.5 - f64::from(cy);
                    ((12.5 - dx.hypot(dy)).clamp(0.0, 1.0) * 255.0).round() as u8
                });
                fonts.draw(
                    &mut surface,
                    *center,
                    &number.to_string(),
                    14,
                    [255; 3],
                    true,
                )?;
            }
            Shape::SolidRedact(r) => surface.fill(*r, color, |_, _| 255),
            Shape::Mosaic(r) => surface.mosaic(*r, mark.style.block_size),
            Shape::Blur(r) => surface.blur(*r, mark.style.blur_radius),
        }
    }
    Ok(image)
}

struct Surface<'a> {
    rect: ScreenRect,
    frame: &'a mut RgbaFrame,
}

impl Surface<'_> {
    fn index(&self, x: i32, y: i32) -> usize {
        (y.abs_diff(self.rect.y) as usize * self.rect.width as usize
            + x.abs_diff(self.rect.x) as usize)
            * 4
    }

    // Straight-alpha source over. A solid cover replaces all four bytes.
    fn blend(&mut self, x: i32, y: i32, color: [u8; 3], alpha: u8) {
        if alpha == 0 {
            return;
        }
        let i = self.index(x, y);
        let dst = &mut self.frame.pixels[i..i + 4];
        let a = u32::from(alpha) * 255;
        let b = u32::from(dst[3]) * u32::from(255 - alpha);
        let total = a + b;
        for (out, c) in dst[..3].iter_mut().zip(color) {
            *out = ((a * u32::from(c) + b * u32::from(*out) + total / 2) / total) as u8;
        }
        dst[3] = ((total + 127) / 255) as u8;
    }
    fn fill(&mut self, r: ScreenRect, color: [u8; 3], alpha: impl Fn(i32, i32) -> u8) {
        let Some(r) = self.rect.intersection(r) else {
            return;
        };
        for y in r.y..r.bottom() as i32 {
            for x in r.x..r.right() as i32 {
                self.blend(x, y, color, alpha(x, y));
            }
        }
    }

    fn stroke(
        &mut self,
        segments: &[(Vertex, Vertex)],
        width: u8,
        color: [u8; 3],
        highlight: bool,
    ) {
        let radius = f64::from(width) / 2.0 + 0.5;
        let mut left = self.rect.right() as i32;
        let mut right = self.rect.x;
        let mut top = self.rect.bottom() as i32;
        let mut bottom = self.rect.y;
        for &(a, b) in segments {
            left = left.min((a.0.min(b.0) - radius).floor() as i32);
            right = right.max((a.0.max(b.0) + radius).ceil() as i32);
            top = top.min((a.1.min(b.1) - radius).floor() as i32);
            bottom = bottom.max((a.1.max(b.1) + radius).ceil() as i32);
        }
        let Some(r) = self.rect.intersection(ScreenRect::new(
            left,
            top,
            left.abs_diff(right),
            top.abs_diff(bottom),
        )) else {
            return;
        };
        // Union coverage before applying alpha. Crossing one's own path, or a
        // shared cap between adjacent segments, must not double the opacity.
        let mut mask = vec![0u8; r.width as usize * r.height as usize];
        let index =
            |x: i32, y: i32| y.abs_diff(r.y) as usize * r.width as usize + x.abs_diff(r.x) as usize;
        for &(a, b) in segments {
            let (a, b) = if a.1 <= b.1 { (a, b) } else { (b, a) };
            let y0 = r.y.max((a.1 - radius).floor() as i32);
            let y1 = (r.bottom() as i32).min((b.1 + radius).ceil() as i32);
            for y in y0..y1 {
                let cy = f64::from(y);
                let along = |v: f64| a.0 + (b.0 - a.0) * ((v - a.1) / (b.1 - a.1)).clamp(0.0, 1.0);
                let (u, v) = if a.1 == b.1 {
                    (a.0, b.0)
                } else {
                    (along(cy - radius), along(cy + radius))
                };
                let x0 = r.x.max((u.min(v) - radius).floor() as i32);
                let x1 = (r.right() as i32).min((u.max(v) + radius).ceil() as i32);
                for x in x0..x1 {
                    let d = distance((f64::from(x), cy), a, b);
                    let coverage = (radius - d).clamp(0.0, 1.0);
                    let opacity = if highlight { 0.35 } else { 1.0 };
                    let slot = &mut mask[index(x, y)];
                    *slot = (*slot).max((255.0 * opacity * coverage).round() as u8);
                }
            }
        }
        self.fill(r, color, |x, y| mask[index(x, y)]);
    }

    fn mosaic(&mut self, area: ScreenRect, block: u8) {
        let Some(r) = self.rect.intersection(area) else {
            return;
        };
        let n = i64::from(block);
        let start = |a: i32, b: i32| i64::from(a) - i64::from(a.abs_diff(b)) % n;
        for y in (start(r.y, area.y)..r.bottom()).step_by(block as usize) {
            for x in (start(r.x, area.x)..r.right()).step_by(block as usize) {
                let tile = ScreenRect::new(x as i32, y as i32, block.into(), block.into())
                    .intersection(r)
                    .unwrap();
                let mut rgb = [0u32; 3];
                let count = tile.width * tile.height;
                for row in tile.y..tile.bottom() as i32 {
                    for col in tile.x..tile.right() as i32 {
                        let i = self.index(col, row);
                        if self.frame.pixels[i + 3] != 0 {
                            for (sum, &v) in rgb.iter_mut().zip(&self.frame.pixels[i..i + 3]) {
                                *sum += u32::from(v);
                            }
                        }
                    }
                }
                // A single-pixel remainder cannot be anonymized by averaging itself.
                let color = if count == 1 {
                    [0; 3]
                } else {
                    rgb.map(|v| (v / count) as u8)
                };
                self.fill(tile, color, |_, _| 255);
            }
        }
    }

    fn blur(&mut self, area: ScreenRect, radius: u8) {
        let Some(r) = self.rect.intersection(area) else {
            return;
        };
        if r.width == 1 && r.height == 1 {
            self.fill(r, [0; 3], |_, _| 255);
            return;
        }
        let start = self.index(r.x, r.y);
        let stride = self.rect.width as usize * 4;
        let (w, h) = (r.width as usize, r.height as usize);
        let radius = radius as usize;
        let mut line = vec![[0u8; 3]; w.max(h)];
        // Separable sliding box, shrinking the kernel at the selected edges.
        for (len, lines, step, pitch) in [(w, h, 4, stride), (h, w, stride, 4)] {
            for row in 0..lines {
                let base = start + row * pitch;
                for (k, p) in line[..len].iter_mut().enumerate() {
                    let i = base + k * step;
                    // Flattening must not make previously invisible RGB visible.
                    if self.frame.pixels[i + 3] == 0 {
                        *p = [0; 3];
                    } else {
                        p.copy_from_slice(&self.frame.pixels[i..i + 3]);
                    }
                }
                let mut sum = [0u32; 3];
                let mut end = 0;
                for k in 0..len {
                    while end < len && end <= k + radius {
                        for (s, c) in sum.iter_mut().zip(line[end]) {
                            *s += u32::from(c);
                        }
                        end += 1;
                    }
                    if k > radius {
                        for (s, c) in sum.iter_mut().zip(line[k - radius - 1]) {
                            *s -= u32::from(c);
                        }
                    }
                    let count = (end - k.saturating_sub(radius)) as u32;
                    let i = base + k * step;
                    self.frame.pixels[i..i + 3]
                        .copy_from_slice(&sum.map(|s| ((s + count / 2) / count) as u8));
                    self.frame.pixels[i + 3] = 255;
                }
            }
        }
    }
}

// Clip corner rounding to a few native pixels so sparse input samples still
// follow the original path. The capsule distance gives each end a round cap.
fn smooth_path(path: &[Point]) -> Vec<(Vertex, Vertex)> {
    let mut last = vertex(path[0]);
    let mut segments = Vec::with_capacity(path.len());
    for p in path.windows(3) {
        let mid = vertex(p[1]);
        let approach = |q: Point| {
            let (x, y) = vertex(q);
            let (dx, dy) = (x - mid.0, y - mid.1);
            let t = (3.0 / dx.hypot(dy)).min(0.5);
            (mid.0 + t * dx, mid.1 + t * dy)
        };
        let (a, b) = (approach(p[0]), approach(p[2]));
        for i in 0..=4 {
            let t = f64::from(i) / 4.0;
            let u = 1.0 - t;
            let point = (
                u * u * a.0 + 2.0 * u * t * mid.0 + t * t * b.0,
                u * u * a.1 + 2.0 * u * t * mid.1 + t * t * b.1,
            );
            segments.push((last, point));
            last = point;
        }
    }
    segments.push((last, vertex(*path.last().unwrap())));
    segments
}
