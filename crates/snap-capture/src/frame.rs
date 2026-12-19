//! Top-down, tightly packed RGBA pixels. All annotation and sampling coordinates are frame-local.
use crate::{ScreenRect, SnapError};

pub const MAGNIFIER_SCALE: u32 = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub pixels: Vec<u8>,
}

pub(crate) fn byte_len(width: u32, height: u32) -> Result<usize, SnapError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .filter(|&n| n > 0 && n <= isize::MAX as usize)
        .ok_or_else(|| SnapError::CaptureFailed("empty or oversized RGBA frame".into()))
}

impl RgbaFrame {
    pub fn new(
        width: u32,
        height: u32,
        dpi_x: u32,
        dpi_y: u32,
        pixels: Vec<u8>,
    ) -> Result<Self, SnapError> {
        let frame = Self {
            width,
            height,
            dpi_x,
            dpi_y,
            pixels,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn validate(&self) -> Result<(), SnapError> {
        if self.pixels.len() != byte_len(self.width, self.height)? {
            return Err(SnapError::CaptureFailed(
                "RGBA buffer length does not match dimensions".into(),
            ));
        }
        Ok(())
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    pub fn is_fully_opaque(&self) -> bool {
        self.validate().is_ok() && self.pixels.chunks_exact(4).all(|p| p[3] == 255)
    }

    /// Average the exact source area covered by each output pixel. Weight RGB by
    /// alpha so that transparent neighbors cannot tint the visible edges.
    pub fn downscale_to_max_edge(&self, max_long_edge_px: u32) -> Result<Self, SnapError> {
        self.validate()?;
        if max_long_edge_px == 0 {
            return Err(SnapError::CaptureFailed("zero image size limit".into()));
        }
        let long = self.width.max(self.height);
        if long <= max_long_edge_px {
            return Ok(self.clone());
        }
        let scale = |n: u32| {
            ((u64::from(n) * u64::from(max_long_edge_px) + u64::from(long / 2)) / u64::from(long))
                .max(1) as u32
        };
        let (width, height) = (scale(self.width), scale(self.height));
        let mut pixels = Vec::with_capacity(byte_len(width, height)?);

        // In units of 1/dst, both pixel boundaries and overlaps are integers.
        let coverage = |index: u32, src: u32, dst: u32| {
            let dst = u64::from(dst);
            let start = u64::from(index) * u64::from(src);
            let end = start + u64::from(src);
            (start / dst..end.div_ceil(dst)).map(move |i| {
                let overlap = end.min((i + 1) * dst) - start.max(i * dst);
                (i as u32, overlap as f64)
            })
        };
        let area = f64::from(self.width) * f64::from(self.height);
        for y in 0..height {
            for x in 0..width {
                let mut rgb = [0.0; 3];
                let mut alpha = 0.0;
                for (sy, dy) in coverage(y, self.height, height) {
                    for (sx, dx) in coverage(x, self.width, width) {
                        let i = self.offset(sx, sy);
                        let weight = dx * dy * f64::from(self.pixels[i + 3]);
                        alpha += weight;
                        for (sum, &value) in rgb.iter_mut().zip(&self.pixels[i..i + 3]) {
                            *sum += weight * f64::from(value);
                        }
                    }
                }
                pixels.extend(rgb.map(|sum| (sum / alpha.max(1.0)).round() as u8));
                pixels.push((alpha / area).round() as u8);
            }
        }
        Self::new(width, height, self.dpi_x, self.dpi_y, pixels)
    }

    pub fn crop_rect(&self, rect: ScreenRect) -> Result<Self, SnapError> {
        self.validate()?;
        rect.validate()?;
        if !ScreenRect::new(0, 0, self.width, self.height).encloses(rect) {
            return Err(SnapError::CaptureFailed("crop outside frame".into()));
        }
        let mut pixels = Vec::with_capacity(byte_len(rect.width, rect.height)?);
        for y in rect.y as u32..rect.bottom() as u32 {
            let start = self.offset(rect.x as u32, y);
            pixels.extend_from_slice(&self.pixels[start..start + rect.width as usize * 4]);
        }
        Self::new(rect.width, rect.height, self.dpi_x, self.dpi_y, pixels)
    }

    /// Invalid frames and coordinates outside the image have no color (empty string).
    pub fn rgb_hex_at(&self, x: u32, y: u32) -> String {
        if x >= self.width || y >= self.height || self.validate().is_err() {
            return String::new();
        }
        let i = self.offset(x, y);
        let p = &self.pixels[i..i + 3];
        format!("#{:02X}{:02X}{:02X}", p[0], p[1], p[2])
    }

    /// Each of the (2 * radius + 1)² samples becomes a 12×12 tile.
    /// Replicate boundary pixels so the cursor tile never moves within the patch.
    pub fn sample_magnifier_grid(&self, cx: u32, cy: u32, radius: u32) -> Result<Self, SnapError> {
        self.validate()?;
        let side = u32::try_from((2 * u64::from(radius) + 1) * u64::from(MAGNIFIER_SCALE))
            .map_err(|_| SnapError::CaptureFailed("magnifier radius too large".into()))?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(byte_len(side, side)?)
            .map_err(|e| SnapError::CaptureFailed(e.to_string()))?;
        let sample = |center: u32, index: u32, size: u32| {
            (i64::from(center) + i64::from(index) - i64::from(radius)).clamp(0, i64::from(size - 1))
                as u32
        };
        for row in 0..side / MAGNIFIER_SCALE {
            let y = sample(cy, row, self.height);
            let start = pixels.len();
            for col in 0..side / MAGNIFIER_SCALE {
                let i = self.offset(sample(cx, col, self.width), y);
                for _ in 0..MAGNIFIER_SCALE {
                    pixels.extend_from_slice(&self.pixels[i..i + 4]);
                }
            }
            let end = pixels.len();
            for _ in 1..MAGNIFIER_SCALE {
                pixels.extend_from_within(start..end);
            }
        }
        Self::new(side, side, self.dpi_x, self.dpi_y, pixels)
    }

    pub(crate) fn paint(&mut self, x: i64, y: i64, color: [u8; 4]) {
        if (0..i64::from(self.width)).contains(&x) && (0..i64::from(self.height)).contains(&y) {
            let i = self.offset(x as u32, y as u32);
            self.pixels[i..i + 4].copy_from_slice(&color);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationPrimitive {
    Rect {
        rect: ScreenRect,
        color: [u8; 4],
        thickness: u32,
    },
    Arrow {
        from: (i32, i32),
        to: (i32, i32),
        color: [u8; 4],
    },
    /// A numbered badge at the top left of the supplied frame.
    StepBadge(u32),
    /// Pixelate the supplied frame, including partial blocks on its right and bottom.
    Mosaic { block_px: u32 },
}

/// Apply in slice order, replacing the covered pixels with the given RGBA values.
pub fn apply_annotations(
    frame: &mut RgbaFrame,
    annotations: &[AnnotationPrimitive],
) -> Result<(), SnapError> {
    frame.validate()?;
    for &annotation in annotations {
        match annotation {
            AnnotationPrimitive::Rect {
                rect,
                color,
                thickness,
            } => {
                let (left, top) = (i64::from(rect.x), i64::from(rect.y));
                let t = i64::from(thickness);
                let x0 = left.max(0);
                let x1 = rect.right().min(i64::from(frame.width));
                for y in top.max(0)..rect.bottom().min(i64::from(frame.height)) {
                    let horizontal = y < top + t || y >= rect.bottom() - t;
                    let end = if horizontal { x1 } else { x1.min(left + t) };
                    for x in x0..end {
                        frame.paint(x, y, color);
                    }
                    for x in x0.max(end).max(rect.right() - t)..x1 {
                        frame.paint(x, y, color);
                    }
                }
            }
            AnnotationPrimitive::Arrow { from, to, color } => {
                let a = (f64::from(from.0), f64::from(from.1));
                let b = (f64::from(to.0), f64::from(to.1));
                line(frame, a, b, color);
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len > 0.0 {
                    let scale = 0.4_f64.min(10.0 / len);
                    for sign in [-0.5, 0.5] {
                        let wing = (
                            b.0 - scale * (dx + sign * dy),
                            b.1 - scale * (dy - sign * dx),
                        );
                        line(frame, b, wing, color);
                    }
                }
            }
            AnnotationPrimitive::StepBadge(number) => badge(frame, number, (0, 0), 1),
            AnnotationPrimitive::Mosaic { block_px } => mosaic(
                frame,
                block_px,
                ScreenRect::new(0, 0, frame.width, frame.height),
            ),
        }
    }
    Ok(())
}

// Iterate only the visible span of the dominant axis, even for far-offscreen endpoints.
fn line(frame: &mut RgbaFrame, a: (f64, f64), b: (f64, f64), color: [u8; 4]) {
    let steep = (b.1 - a.1).abs() > (b.0 - a.0).abs();
    let axis = |(x, y)| if steep { (y, x) } else { (x, y) };
    let ((x0, y0), (x1, y1)) = (axis(a), axis(b));
    let limit = if steep { frame.height } else { frame.width };
    let slope = if x0 == x1 { 0.0 } else { (y1 - y0) / (x1 - x0) };
    for x in
        (x0.min(x1).round() as i64).max(0)..=(x0.max(x1).round() as i64).min(i64::from(limit) - 1)
    {
        let y = (y0 + (x as f64 - x0) * slope).round() as i64;
        let (x, y) = if steep { (y, x) } else { (x, y) };
        frame.paint(x, y, color);
    }
}

pub(crate) fn draw_numbers(frame: &mut RgbaFrame, text: &str, x: i64, y: i64, scale: i64) {
    // Five rows of three bits per digit. No font engine or system fonts needed.
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    for (i, digit) in text.bytes().enumerate() {
        let glyph = match digit {
            b'0'..=b'9' => DIGITS[(digit - b'0') as usize],
            b'-' => [0, 0, 7, 0, 0],
            b',' => [0, 0, 0, 2, 4],
            b'x' => [0, 5, 2, 5, 0],
            _ => continue,
        };
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            frame.paint(
                                x + (4 * i as i64 + col) * scale + dx,
                                y + row as i64 * scale + dy,
                                [255; 4],
                            );
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn badge(frame: &mut RgbaFrame, number: u32, (x, y): (i64, i64), scale: i64) {
    let text = number.to_string();
    let width = (4 * text.len() as i64 + 3) * scale;
    let height = 9 * scale;
    for row in 0..height {
        for col in 0..width {
            if (row < scale || row >= height - scale) && (col < scale || col >= width - scale) {
                continue;
            }
            frame.paint(x + col, y + row, [214, 36, 50, 255]);
        }
    }
    draw_numbers(frame, &text, x + 2 * scale, y + 2 * scale, scale);
}

/// The caller has already clipped the block region to the frame.
pub(crate) fn mosaic(frame: &mut RgbaFrame, block: u32, rect: ScreenRect) {
    if block < 2 {
        return;
    }
    for y in (rect.y as u32..rect.bottom() as u32).step_by(block as usize) {
        let bottom = y.saturating_add(block).min(rect.bottom() as u32);
        for x in (rect.x as u32..rect.right() as u32).step_by(block as usize) {
            let right = x.saturating_add(block).min(rect.right() as u32);
            let mut sum = [0_u64; 4];
            let count = u64::from(right - x) * u64::from(bottom - y);
            for row in y..bottom {
                let start = frame.offset(x, row);
                let end = frame.offset(right, row);
                for pixel in frame.pixels[start..end].chunks_exact(4) {
                    for (total, &value) in sum.iter_mut().zip(pixel) {
                        *total += u64::from(value);
                    }
                }
            }
            let mean = sum.map(|v| (v / count) as u8);
            for row in y..bottom {
                let start = frame.offset(x, row);
                let end = frame.offset(right, row);
                for pixel in frame.pixels[start..end].chunks_exact_mut(4) {
                    pixel.copy_from_slice(&mean);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> RgbaFrame {
        RgbaFrame::new(
            3,
            2,
            144,
            192,
            (0..6).flat_map(|v| [v * 10, 0xab, 0xff, 200]).collect(),
        )
        .unwrap()
    }

    #[test]
    fn lengths_and_dimensions_are_checked_before_indexing() {
        assert!(RgbaFrame::new(u32::MAX, u32::MAX, 96, 96, vec![]).is_err());
        assert!(RgbaFrame::new(0, 1, 96, 96, vec![]).is_err());
        let mut frame = grid();
        frame.pixels.pop();
        assert!(frame.validate().is_err());
        assert_eq!(frame.rgb_hex_at(0, 0), "");
        assert!(apply_annotations(&mut frame, &[AnnotationPrimitive::StepBadge(2)]).is_err());
        assert!(!frame.is_fully_opaque());
        assert!(frame.downscale_to_max_edge(100).is_err());
    }

    #[test]
    fn opacity_and_box_filter_cover_fractional_pixels_and_preserve_dpi() {
        let mut frame = grid();
        assert!(!frame.is_fully_opaque());
        for p in frame.pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
        assert!(frame.is_fully_opaque());
        let small = frame.downscale_to_max_edge(2).unwrap();
        assert_eq!(
            (small.width, small.height, small.dpi_x, small.dpi_y),
            (2, 1, 144, 192)
        );
        // Each output includes half the middle column and both input rows.
        assert_eq!(small.pixels, [18, 171, 255, 255, 32, 171, 255, 255]);
        assert_eq!(
            frame.downscale_to_max_edge(1).unwrap().pixels,
            [25, 171, 255, 255]
        );
        assert_eq!(frame.downscale_to_max_edge(3).unwrap(), frame);
        assert_eq!(frame.downscale_to_max_edge(u32::MAX).unwrap(), frame);
        assert!(matches!(
            frame.downscale_to_max_edge(0),
            Err(SnapError::CaptureFailed(_))
        ));
    }

    #[test]
    fn downscale_keeps_thin_images_and_ignores_hidden_rgb() {
        let portrait = RgbaFrame::new(3, 8, 96, 96, vec![255; 3 * 8 * 4]).unwrap();
        let small = portrait.downscale_to_max_edge(5).unwrap();
        assert_eq!((small.width, small.height), (2, 5));
        let line = RgbaFrame::new(1, 4, 96, 96, [255, 0, 0, 0, 0, 0, 255, 255].repeat(2)).unwrap();
        let small = line.downscale_to_max_edge(1).unwrap();
        assert_eq!((small.width, small.height), (1, 1));
        assert_eq!(small.pixels, [0, 0, 255, 128]);
    }

    #[test]
    fn crop_respects_stride_and_preserves_alpha_and_dpi() {
        let frame = grid();
        let crop = frame.crop_rect(ScreenRect::new(1, 0, 2, 2)).unwrap();
        assert_eq!(
            (crop.width, crop.height, crop.dpi_x, crop.dpi_y),
            (2, 2, 144, 192)
        );
        assert_eq!(crop.rgb_hex_at(0, 0), "#0AABFF");
        assert_eq!(crop.rgb_hex_at(1, 1), "#32ABFF");
        assert_eq!(crop.pixels[15], 200);
        assert_eq!(crop.rgb_hex_at(2, 0), "");
        assert!(frame.crop_rect(ScreenRect::new(-1, 0, 1, 1)).is_err());
        assert!(frame.crop_rect(ScreenRect::new(1, 1, 3, 1)).is_err());
    }

    #[test]
    fn magnifier_replicates_corners_at_exact_tile_boundaries() {
        let frame = grid();
        let patch = frame.sample_magnifier_grid(0, 0, 1).unwrap();
        assert_eq!((patch.width, patch.height), (36, 36));
        assert_eq!(patch.rgb_hex_at(0, 0), frame.rgb_hex_at(0, 0));
        assert_eq!(patch.rgb_hex_at(23, 23), frame.rgb_hex_at(0, 0));
        assert_eq!(patch.rgb_hex_at(24, 24), frame.rgb_hex_at(1, 1));
        let patch = frame.sample_magnifier_grid(2, 1, 1).unwrap();
        assert_eq!(patch.rgb_hex_at(35, 35), frame.rgb_hex_at(2, 1));
        assert!(frame.sample_magnifier_grid(0, 0, u32::MAX).is_err());
    }

    #[test]
    fn mosaic_averages_partial_blocks_independently() {
        let mut frame = grid();
        apply_annotations(&mut frame, &[AnnotationPrimitive::Mosaic { block_px: 2 }]).unwrap();
        assert_eq!(frame.rgb_hex_at(0, 0), "#14ABFF");
        assert_eq!(frame.rgb_hex_at(1, 1), "#14ABFF");
        assert_eq!(frame.rgb_hex_at(2, 1), "#23ABFF");
        assert_eq!(frame.pixels[3], 200);
    }

    #[test]
    fn rectangle_clips_without_adding_a_false_border() {
        let mut f = RgbaFrame::new(5, 5, 96, 96, vec![0; 100]).unwrap();
        apply_annotations(
            &mut f,
            &[AnnotationPrimitive::Rect {
                rect: ScreenRect::new(-1, 0, 5, 5),
                color: [1, 2, 3, 255],
                thickness: 1,
            }],
        )
        .unwrap();
        assert_eq!(f.rgb_hex_at(0, 0), "#010203");
        assert_eq!(f.rgb_hex_at(0, 1), "#000000");
        assert_eq!(f.rgb_hex_at(3, 2), "#010203");
        assert_eq!(f.rgb_hex_at(4, 2), "#000000");
    }

    #[test]
    fn arrow_has_a_shaft_and_two_wings() {
        let mut f = RgbaFrame::new(20, 20, 96, 96, vec![0; 1600]).unwrap();
        apply_annotations(
            &mut f,
            &[AnnotationPrimitive::Arrow {
                from: (-4, 10),
                to: (16, 10),
                color: [255; 4],
            }],
        )
        .unwrap();
        for (x, y) in [(0, 10), (16, 10), (8, 6), (8, 14)] {
            assert_eq!(f.rgb_hex_at(x, y), "#FFFFFF");
        }
    }

    #[test]
    fn badge_draws_distinct_digits_over_earlier_marks() {
        let mut f = RgbaFrame::new(12, 10, 96, 96, vec![0; 480]).unwrap();
        apply_annotations(
            &mut f,
            &[
                AnnotationPrimitive::Mosaic { block_px: 2 },
                AnnotationPrimitive::StepBadge(12),
            ],
        )
        .unwrap();
        assert_eq!(f.rgb_hex_at(2, 2), "#D62432");
        assert_eq!(f.rgb_hex_at(3, 2), "#FFFFFF");
        assert_eq!(f.rgb_hex_at(6, 2), "#FFFFFF");
        assert_eq!(f.rgb_hex_at(11, 9), "#000000");
    }
}
