//! Read outlines on demand from installed fonts. Only the current export
//! retains font data. Rasterization uses grayscale coverage, never ClearType.
use super::{Point, SnapError, Surface, Vertex};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

#[cfg(windows)]
const FILES: &[&str] = &[
    "segoeui.ttf",
    "msyh.ttc",
    "YuGothM.ttc",
    "meiryo.ttc",
    "simsun.ttc",
    "arial.ttf",
];
#[cfg(not(windows))]
const FILES: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/System/Library/Fonts/Helvetica.ttc",
    "/System/Library/Fonts/PingFang.ttc",
];

#[derive(Default)]
pub(super) struct Fonts {
    data: Vec<Vec<u8>>,
    next: usize,
}

impl Fonts {
    fn load_next(&mut self) -> bool {
        while let Some(file) = FILES.get(self.next) {
            self.next += 1;
            #[cfg(windows)]
            let file = std::path::PathBuf::from(
                std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
            )
            .join("Fonts")
            .join(file);
            if let Ok(data) = std::fs::read(file) {
                if Face::parse(&data, 0).is_ok() {
                    self.data.push(data);
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn draw(
        &mut self,
        surface: &mut Surface<'_>,
        at: Point,
        text: &str,
        size: u8,
        color: [u8; 3],
        center: bool,
    ) -> Result<(), SnapError> {
        if self.data.is_empty() && !self.load_next() {
            return Err(SnapError::CaptureFailed("no installed outline font".into()));
        }
        // Only load a CJK or secondary face if the preceding faces lack a glyph.
        loop {
            let faces: Vec<_> = self
                .data
                .iter()
                .filter_map(|b| Face::parse(b, 0).ok())
                .collect();
            if text
                .chars()
                .any(|c| !c.is_control() && !faces.iter().any(|f| f.glyph_index(c).is_some()))
                && self.load_next()
            {
                continue;
            }
            break;
        }
        let faces: Vec<_> = self
            .data
            .iter()
            .filter_map(|b| Face::parse(b, 0).ok())
            .collect();
        let size = f64::from(size);
        let glyph = |c: char| {
            let (face, id) = faces
                .iter()
                .find_map(|f| f.glyph_index(c).map(|id| (f, id)))
                .unwrap_or((&faces[0], GlyphId(0)));
            let scale = size / f64::from(face.units_per_em());
            let advance =
                f64::from(face.glyph_hor_advance(id).unwrap_or(face.units_per_em())) * scale;
            (face, id, scale, advance)
        };
        for (row, line) in text.lines().enumerate() {
            let baseline = f64::from(at.1)
                + if center {
                    size * 0.36
                } else {
                    size * (1.0 + 1.25 * row as f64)
                };
            let mut x = f64::from(at.0);
            if center {
                x -= line.chars().map(|c| glyph(c).3).sum::<f64>() / 2.0;
            }
            for c in line.chars() {
                if x >= surface.rect.right() as f64 {
                    break;
                }
                if c == '\t' {
                    x += size * 2.0;
                    continue;
                }
                let (face, id, scale, advance) = glyph(c);
                let mut path = Outline {
                    origin: (x, baseline),
                    scale,
                    ..Default::default()
                };
                if face.outline_glyph(id, &mut path).is_some() {
                    path.paint(surface, color);
                }
                x += advance;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Outline {
    origin: Vertex,
    scale: f64,
    first: Vertex,
    last: Vertex,
    edges: Vec<(Vertex, Vertex)>,
}
impl Outline {
    fn point(&self, x: f32, y: f32) -> Vertex {
        (
            self.origin.0 + f64::from(x) * self.scale,
            self.origin.1 - f64::from(y) * self.scale,
        )
    }
    fn line(&mut self, p: Vertex) {
        if self.last.1 != p.1 {
            self.edges.push((self.last, p));
        }
        self.last = p;
    }
    fn paint(&self, surface: &mut Surface<'_>, color: [u8; 3]) {
        if self.edges.is_empty() {
            return;
        }
        let mut l = surface.rect.right() as i32;
        let mut r = surface.rect.x;
        let mut top = surface.rect.bottom() as i32;
        let mut bottom = surface.rect.y;
        for &(a, b) in &self.edges {
            l = l.min(a.0.min(b.0).floor() as i32);
            r = r.max(a.0.max(b.0).ceil() as i32);
            top = top.min(a.1.min(b.1).floor() as i32);
            bottom = bottom.max(a.1.max(b.1).ceil() as i32);
        }
        let l = l.max(surface.rect.x);
        let r = r.min(surface.rect.right() as i32);
        if r <= l {
            return;
        }
        let mut hits = Vec::new();
        let mut coverage = vec![0.0; r.abs_diff(l) as usize];
        for y in top.max(surface.rect.y)..bottom.min(surface.rect.bottom() as i32) {
            coverage.fill(0.0);
            // Four scanlines per pixel. Nonzero winding preserves counters
            // (e.g. 8) as well as overlapping composite glyph outlines.
            for k in 0..4 {
                hits.clear();
                let h = f64::from(y) + (f64::from(k) + 0.5) / 4.0;
                for &(a, b) in &self.edges {
                    if (a.1 <= h) != (b.1 <= h) {
                        let x = a.0 + (b.0 - a.0) * (h - a.1) / (b.1 - a.1);
                        hits.push((x, if b.1 > a.1 { 1 } else { -1 }));
                    }
                }
                hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0;
                let mut start = 0.0f64;
                for &(end, d) in &hits {
                    if winding != 0 {
                        for x in l.max(start.floor() as i32)..r.min(end.ceil() as i32) {
                            let u = f64::from(x);
                            coverage[x.abs_diff(l) as usize] +=
                                (end.min(u + 1.0) - start.max(u)).max(0.0);
                        }
                    }
                    winding += d;
                    start = end;
                }
            }
            for (x, &c) in (l..r).zip(&coverage) {
                surface.blend(x, y, color, (c * 255.0 / 4.0).round() as u8);
            }
        }
    }
}
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.first = self.point(x, y);
        self.last = self.first;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.line(self.point(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let a = self.last;
        let b = self.point(x1, y1);
        let c = self.point(x, y);
        for i in 1..=8 {
            let t = f64::from(i) / 8.0;
            let u = 1.0 - t;
            self.line((
                u * u * a.0 + 2.0 * u * t * b.0 + t * t * c.0,
                u * u * a.1 + 2.0 * u * t * b.1 + t * t * c.1,
            ));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let a = self.last;
        let b = self.point(x1, y1);
        let c = self.point(x2, y2);
        let d = self.point(x, y);
        for i in 1..=12 {
            let t = f64::from(i) / 12.0;
            let u = 1.0 - t;
            let axis = |a, b, c, d| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            self.line((axis(a.0, b.0, c.0, d.0), axis(a.1, b.1, c.1, d.1)));
        }
    }
    fn close(&mut self) {
        self.line(self.first);
    }
}
