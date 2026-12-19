//! Opaque HWNDs and premultiplied, top-down DC surfaces. All COM objects stay on the UI STA.
use super::{Icon, Palette, P, R};
use snap_capture::RgbaFrame;
use std::{
    cell::RefCell,
    io,
    ptr::null_mut,
    rc::{Rc, Weak},
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND as WHwnd, RECT as WRect},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC as WHdc,
        },
    },
};
use windows_numerics::{Matrix3x2, Vector2};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, SIZE},
    Graphics::Gdi as g,
    UI::WindowsAndMessaging as wm,
};

pub fn premultiply(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    append_pixels(&mut out, rgba);
    out
}
fn append_pixels(out: &mut Vec<u8>, rgba: &[u8]) {
    for p in rgba.chunks_exact(4) {
        let mul = |c: u8| ((c as u16 * p[3] as u16 + 127) / 255) as u8;
        out.extend([mul(p[2]), mul(p[1]), mul(p[0]), p[3]]);
    }
}

fn straight(bgra: &mut [u8]) {
    for p in bgra.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        p.swap(0, 2);
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a.max(1)).min(255) as u8
            }
        }
    }
}
fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let [_, r, g, b] = rgb.to_be_bytes();
    D2D1_COLOR_F {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a,
    }
}
fn pixel_format(alpha: bool) -> D2D1_PIXEL_FORMAT {
    D2D1_PIXEL_FORMAT {
        format: DXGI_FORMAT_B8G8R8A8_UNORM,
        alphaMode: if alpha {
            D2D1_ALPHA_MODE_PREMULTIPLIED
        } else {
            D2D1_ALPHA_MODE_IGNORE
        },
    }
}
fn props(alpha: bool) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        pixelFormat: pixel_format(alpha),
        dpiX: 96.,
        dpiY: 96.,
        ..Default::default()
    }
}
fn point(p: P) -> Vector2 {
    Vector2 {
        X: p.0 as f32,
        Y: p.1 as f32,
    }
}
fn rect(r: R, d: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x as f32 + d,
        top: r.y as f32 + d,
        right: r.right() as f32 - d,
        bottom: r.bottom() as f32 - d,
    }
}
fn round(r: R, radius: f32, d: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(r, d),
        radiusX: radius,
        radiusY: radius,
    }
}
fn matrix(s: f32, x: f32, y: f32) -> Matrix3x2 {
    Matrix3x2 {
        M11: s,
        M22: s,
        M31: x,
        M32: y,
        ..Default::default()
    }
}

struct Factories {
    d2d: ID2D1Factory,
    write: IDWriteFactory,
    style: ID2D1StrokeStyle,
    paths: RefCell<Vec<(Icon, ID2D1PathGeometry)>>,
    variable: bool,
    fonts: RefCell<Vec<(Font, IDWriteTextFormat)>>,
}
#[derive(Clone, Copy, PartialEq)]
struct Font {
    size: i32,
    align: u8,
    bold: bool,
    family: u8,
}
thread_local! {static CACHE:RefCell<Weak<Factories>>=const{RefCell::new(Weak::new())};}
impl Factories {
    fn get() -> io::Result<Rc<Self>> {
        if let Some(f) = CACHE.with(|v| v.borrow().upgrade()) {
            return Ok(f);
        }
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            write.GetSystemFontCollection(&mut fonts, false)?;
            let mut exists = Default::default();
            if let Some(fonts) = fonts {
                fonts.FindFamilyName(w!("Segoe UI Variable"), &mut 0, &mut exists)?;
            }
            let style = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.,
                    ..Default::default()
                },
                None,
            )?;
            let f = Rc::new(Self {
                d2d,
                write,
                style,
                paths: RefCell::default(),
                fonts: RefCell::default(),
                variable: exists.as_bool(),
            });
            CACHE.with(|v| *v.borrow_mut() = Rc::downgrade(&f));
            Ok(f)
        }
    }
    fn font(&self, k: Font) -> windows::core::Result<IDWriteTextFormat> {
        let mut cache = self.fonts.borrow_mut();
        if let Some((_, f)) = cache.iter().find(|(s, _)| *s == k) {
            return Ok(f.clone());
        }
        unsafe {
            let face = match k.family {
                1 => w!("Microsoft YaHei UI"),
                2 => w!("Consolas"),
                _ if self.variable => w!("Segoe UI Variable"),
                _ => w!("Segoe UI"),
            };
            let f = self.write.CreateTextFormat(
                face,
                None,
                if k.bold {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                k.size as f32,
                w!("zh-CN"),
            )?;
            f.SetTextAlignment(match k.align {
                1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            })?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if let Ok(sign) = self.write.CreateEllipsisTrimmingSign(&f) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = f.SetTrimming(&trim, &sign);
            }
            cache.push((k, f.clone()));
            Ok(f)
        }
    }
}
pub struct Painter<'a> {
    f: &'a Factories,
    rt: &'a ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
    pub t: Palette,
    pub scale: f32,
    origin: P,
    frozen: &'a RefCell<Option<ID2D1Bitmap>>,
}
impl Painter<'_> {
    fn ink(&self, c: u32, a: f32) -> &ID2D1SolidColorBrush {
        unsafe {
            self.brush.SetColor(&color(c, a));
        }
        &self.brush
    }
    pub fn transform(&mut self, s: f32, origin: P) {
        self.scale = s;
        self.origin = origin;
        unsafe {
            self.rt
                .SetTransform(&matrix(s, origin.0 as f32, origin.1 as f32))
        }
    }
    pub fn fill(&self, r: R, radius: i32, c: u32) {
        self.tint(r, radius, c, 1.)
    }
    pub fn tint(&self, r: R, radius: i32, c: u32, a: f32) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        unsafe {
            self.rt
                .FillRoundedRectangle(&round(r, radius as f32, 0.), self.ink(c, a))
        }
    }
    pub fn outline(&self, r: R, radius: i32, c: u32, width: f32) {
        unsafe {
            self.rt.DrawRoundedRectangle(
                &round(r, radius as f32, width / 2.),
                self.ink(c, 1.),
                width,
                None,
            )
        }
    }
    pub fn border(&self, r: R, radius: i32, c: u32) {
        self.outline(r, radius, c, 1. / self.scale)
    }
    pub fn line(&self, a: P, b: P, c: u32, width: f32) {
        unsafe {
            self.rt
                .DrawLine(point(a), point(b), self.ink(c, 1.), width, &self.f.style)
        }
    }
    pub fn ellipse(&self, r: R, c: u32, width: f32) {
        let e = D2D1_ELLIPSE {
            point: point(r.center()),
            radiusX: r.w as f32 / 2.,
            radiusY: r.h as f32 / 2.,
        };
        unsafe { self.rt.DrawEllipse(&e, self.ink(c, 1.), width, None) }
    }
    pub fn clip(&self, r: R, draw: impl FnOnce()) {
        unsafe {
            self.rt
                .PushAxisAlignedClip(&rect(r, 0.), D2D1_ANTIALIAS_MODE_ALIASED);
        }
        draw();
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
    }
    pub fn measure_width(&self, s: &str, size: i32, bold: bool, mono: bool) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let family = if mono { 2 } else { 1 };
        let Ok(font) = self.f.font(Font {
            size,
            align: 0,
            bold,
            family,
        }) else {
            return s.chars().count() as i32 * size;
        };
        let utf16 = s.encode_utf16().collect::<Vec<_>>();
        unsafe {
            let Ok(layout) = self.f.write.CreateTextLayout(&utf16, &font, 4096., 256.) else {
                return s.chars().count() as i32 * size;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.widthIncludingTrailingWhitespace.ceil() as i32
            } else {
                s.chars().count() as i32 * size
            }
        }
    }
    pub fn label(&self, r: R, s: &str, size: i32, c: u32) {
        self.text_aligned(r, s, size, c, 0, false, false)
    }
    pub fn center(&self, r: R, s: &str, size: i32, c: u32) {
        self.text_aligned(r, s, size, c, 1, false, false)
    }
    pub fn right(&self, r: R, s: &str, size: i32, c: u32) {
        self.text_aligned(r, s, size, c, 2, false, false)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, r: R, s: &str, size: i32, c: u32, center: bool, bold: bool, mono: bool) {
        self.text_aligned(r, s, size, c, u8::from(center), bold, mono)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn text_aligned(&self, r: R, s: &str, size: i32, c: u32, align: u8, bold: bool, mono: bool) {
        if r.w <= 0 || r.h <= 0 || s.is_empty() {
            return;
        }
        // Always use Microsoft YaHei UI for UI strings (clean unified CJK + Latin metrics) and Consolas for monospace.
        let family = if mono { 2 } else { 1 };
        if let Ok(font) = self.f.font(Font {
            size,
            align,
            bold,
            family,
        }) {
            unsafe {
                self.rt.DrawText(
                    &s.encode_utf16().collect::<Vec<_>>(),
                    &font,
                    &rect(r, 0.),
                    self.ink(c, 1.),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            }
        }
    }
    pub fn icon(&self, r: R, icon: Icon, c: u32) {
        let mut paths = self.f.paths.borrow_mut();
        let geo = if let Some((_, path)) = paths.iter().find(|(i, _)| *i == icon) {
            path
        } else {
            let Ok(path) = icon.geometry(&self.f.d2d) else {
                return;
            };
            paths.push((icon, path));
            &paths.last().unwrap().1
        };
        let (cx, cy) = r.center();
        let s = self.scale;
        let side = r.w.min(r.h).min(20) as f32;
        let (x, y) = (self.origin.0 as f32, self.origin.1 as f32);
        unsafe {
            self.rt.SetTransform(&matrix(
                s * side / 20.,
                x + (cx as f32 - side / 2.) * s,
                y + (cy as f32 - side / 2.) * s,
            ));
            self.rt
                .DrawGeometry(geo, self.ink(c, 1.), 1.6, &self.f.style);
            self.rt.SetTransform(&matrix(s, x, y));
        }
    }
    pub fn button(&self, r: R, label: &str, icon: Option<Icon>, state: Button) {
        let t = self.t;
        let (bg, fg) = if state.primary {
            (
                if state.down {
                    t.accent_down
                } else if state.hover {
                    t.accent_hover
                } else {
                    t.accent
                },
                t.on_accent,
            )
        } else if state.selected {
            (t.selected, t.accent)
        } else {
            (
                if state.down {
                    t.pressed
                } else if state.hover {
                    t.hover
                } else {
                    t.surface
                },
                t.text,
            )
        };
        self.fill(r, 6, bg);
        if !state.primary && (!state.flat || t.contrast) {
            self.border(r, 6, if state.selected { t.accent } else { t.stroke });
        }
        if state.focus {
            self.outline(r.inset(-4), 9, t.focus, 2.)
        }
        match (icon, label.is_empty()) {
            (Some(i), true) => {
                self.icon(r, i, fg);
            }
            (None, false) => {
                let avail = (r.w - 12).max(1);
                let mut fsz = if r.w >= 88 { 13 } else { 12 };
                while fsz > 10 && self.measure_width(label, fsz, state.primary, false) > avail {
                    fsz -= 1;
                }
                self.text(
                    R::new(r.x + 6, r.y, avail, r.h),
                    label,
                    fsz,
                    fg,
                    true,
                    state.primary,
                    false,
                );
            }
            (Some(i), false) => {
                let icon_w = 18;
                let gap = 6;
                let avail = (r.w - 12).max(1);
                let mut fsz = if r.w >= 92 { 13 } else { 12 };
                let mut tw = self.measure_width(label, fsz, state.primary, false);
                while fsz > 10 && icon_w + gap + tw > avail {
                    fsz -= 1;
                    tw = self.measure_width(label, fsz, state.primary, false);
                }
                let group_w = (icon_w + gap + tw).min(avail);
                let sx = r.x + (r.w - group_w) / 2;
                self.icon(R::new(sx, r.y, icon_w, r.h), i, fg);
                let tx = sx + icon_w + gap;
                let tw_box = (r.right() - 4 - tx).max(1);
                self.text_aligned(
                    R::new(tx, r.y, tw_box, r.h),
                    label,
                    fsz,
                    fg,
                    0,
                    state.primary,
                    false,
                );
            }
            (None, true) => {}
        }
    }
    pub fn image(&self, r: R, src: &RgbaFrame, cached: bool) -> io::Result<()> {
        self.image_part(
            r,
            src,
            R::new(0, 0, src.width as i32, src.height as i32),
            cached,
        )
    }
    pub fn image_part(&self, r: R, src: &RgbaFrame, region: R, cached: bool) -> io::Result<()> {
        let mut slot = self.frozen.borrow_mut();
        let bitmap = match slot.as_ref().filter(|_| cached) {
            Some(b) => b.clone(),
            None => {
                let bounds = R::new(0, 0, src.width as i32, src.height as i32);
                let bytes = if region == bounds {
                    premultiply(&src.pixels)
                } else {
                    if bounds.intersect(region) != Some(region) {
                        return Err(io::Error::other("冻结帧与屏幕尺寸不符"));
                    }
                    let pitch = region.w as usize * 4;
                    let mut pixels = Vec::with_capacity(pitch * region.h as usize);
                    for y in region.y..region.bottom() {
                        let start = (y as usize * src.width as usize + region.x as usize) * 4;
                        append_pixels(&mut pixels, &src.pixels[start..start + pitch]);
                    }
                    pixels
                };
                let bp = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: pixel_format(true),
                    dpiX: 96.,
                    dpiY: 96.,
                };
                let b = unsafe {
                    self.rt.CreateBitmap(
                        D2D_SIZE_U {
                            width: region.w as u32,
                            height: region.h as u32,
                        },
                        Some(bytes.as_ptr().cast()),
                        4 * region.w as u32,
                        &bp,
                    )
                }?;
                if cached {
                    *slot = Some(b.clone())
                }
                b
            }
        };
        unsafe {
            self.rt.DrawBitmap(
                &bitmap,
                Some(&rect(r, 0.)),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            )
        }
        Ok(())
    }
    pub fn panel(&self, r: R, radius: i32, large: bool) {
        if !self.t.contrast {
            let (sigma, dy, alpha) = if large {
                (8., 6, if self.t.dark { 0.38 } else { 0.18 })
            } else {
                (5., 3, if self.t.dark { 0.32 } else { 0.14 })
            };
            // Integrate a Gaussian normal to the rounded contour. The area
            // under the inner half is covered by the opaque panel.
            for i in (0..=3 * sigma as i32).rev() {
                let u = i as f32 / sigma;
                self.tint(
                    r.inset(-i).offset(0, dy),
                    radius + i,
                    0,
                    alpha * (-0.5 * u * u).exp() / (2.5066 * sigma),
                );
            }
        }
        self.fill(r, radius, self.t.surface);
        self.border(r, radius, self.t.stroke);
    }
}
#[derive(Default, Clone, Copy)]
pub struct Button {
    pub primary: bool,
    pub selected: bool,
    pub focus: bool,
    pub hover: bool,
    pub down: bool,
    pub flat: bool,
}

struct Dib {
    dc: g::HDC,
    bitmap: g::HBITMAP,
    old: g::HGDIOBJ,
    bits: *mut u8,
}
impl Dib {
    fn new(w: i32, h: i32) -> io::Result<Self> {
        if w <= 0 || h <= 0 || w as i64 * h as i64 > 128 * 1024 * 1024 {
            return Err(io::Error::other("位图尺寸超出限制"));
        }
        unsafe {
            let info = g::BITMAPINFO {
                bmiHeader: g::BITMAPINFOHEADER {
                    biSize: size_of::<g::BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: g::BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut d = Self {
                dc: g::CreateCompatibleDC(null_mut()),
                bitmap: null_mut(),
                old: null_mut(),
                bits: null_mut(),
            };
            if d.dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut bits = null_mut();
            d.bitmap =
                g::CreateDIBSection(d.dc, &info, g::DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if d.bitmap.is_null() || bits.is_null() {
                return Err(io::Error::last_os_error());
            }
            d.bits = bits.cast();
            d.old = g::SelectObject(d.dc, d.bitmap);
            if d.old.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(d)
        }
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() {
                g::SelectObject(self.dc, self.old);
            }
            if !self.bitmap.is_null() {
                g::DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                g::DeleteDC(self.dc);
            }
        }
    }
}
enum Target {
    Normal(ID2D1HwndRenderTarget),
    Memory(ID2D1DCRenderTarget, Dib),
}
pub struct Surface {
    target: Target,
    f: Rc<Factories>,
    size: P,
    frozen: RefCell<Option<ID2D1Bitmap>>,
}
impl Surface {
    pub fn new(hwnd: HWND, size: P, layer: bool, software: bool) -> io::Result<Self> {
        let f = Factories::get()?;
        let (w, h) = size;
        let target = unsafe {
            if layer {
                let dib = Dib::new(w, h)?;
                let rt = f.d2d.CreateDCRenderTarget(&props(true))?;
                rt.BindDC(
                    WHdc(dib.dc),
                    &WRect {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: h,
                    },
                )?;
                Target::Memory(rt, dib)
            } else {
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: WHwnd(hwnd),
                    pixelSize: D2D_SIZE_U {
                        width: w as u32,
                        height: h as u32,
                    },
                    ..Default::default()
                };
                let mut p = props(false);
                if software {
                    p.r#type = D2D1_RENDER_TARGET_TYPE_SOFTWARE;
                }
                Target::Normal(f.d2d.CreateHwndRenderTarget(&p, &hp)?)
            }
        };
        Ok(Self {
            target,
            f,
            size,
            frozen: RefCell::default(),
        })
    }
    pub fn fits(&self, size: P) -> bool {
        self.size == size
    }
    pub fn draw(
        &self,
        t: Palette,
        s: f32,
        origin: P,
        draw: &impl Fn(&mut Painter) -> io::Result<()>,
    ) -> io::Result<()> {
        let rt: &ID2D1RenderTarget = match &self.target {
            Target::Memory(rt, _) => rt,
            Target::Normal(rt) => rt,
        };
        let alpha = matches!(self.target, Target::Memory(..));
        unsafe {
            let brush = rt.CreateSolidColorBrush(&color(0, 1.), None)?;
            rt.BeginDraw();
            if alpha {
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            }
            rt.Clear(Some(&color(t.canvas, if alpha { 0. } else { 1. })));
            let mut p = Painter {
                rt,
                f: &self.f,
                brush,
                t,
                scale: s,
                origin,
                frozen: &self.frozen,
            };
            p.transform(s, origin);
            let result = draw(&mut p);
            rt.EndDraw(None, None)?;
            result
        }
    }
    pub fn present(&self, hwnd: HWND, at: P, opacity: u8) -> io::Result<()> {
        if let Target::Memory(_, d) = &self.target {
            let blend = g::BLENDFUNCTION {
                BlendOp: g::AC_SRC_OVER as u8,
                SourceConstantAlpha: opacity,
                AlphaFormat: g::AC_SRC_ALPHA as u8,
                BlendFlags: 0,
            };
            if unsafe {
                wm::UpdateLayeredWindow(
                    hwnd,
                    null_mut(),
                    &POINT { x: at.0, y: at.1 },
                    &SIZE {
                        cx: self.size.0,
                        cy: self.size.1,
                    },
                    d.dc,
                    &POINT::default(),
                    0,
                    &blend,
                    wm::ULW_ALPHA,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}
pub fn flatten(
    mut frame: RgbaFrame,
    t: Palette,
    draw: impl Fn(&mut Painter),
) -> io::Result<RgbaFrame> {
    let size = (frame.width as i32, frame.height as i32);
    let surface = Surface::new(null_mut(), size, true, false)?;
    surface.draw(t, 1., (0, 0), &|p| {
        p.image(R::new(0, 0, size.0, size.1), &frame, false)?;
        draw(p);
        Ok(())
    })?;
    if let Target::Memory(_, dib) = &surface.target {
        unsafe {
            g::GdiFlush();
            std::ptr::copy_nonoverlapping(dib.bits, frame.pixels.as_mut_ptr(), frame.pixels.len())
        }
        straight(&mut frame.pixels);
    }
    Ok(frame)
}
#[test]
fn straight_rgba_to_premultiplied_top_down_bgra() {
    assert_eq!(
        premultiply(&[200, 100, 50, 128, 255, 1, 2, 0, 1, 2, 3, 255]),
        [25, 50, 100, 128, 0, 0, 0, 0, 3, 2, 1, 255]
    );
}
#[test]
fn dc_target_preserves_opaque_pixels_and_flattens_only_committed_ink() {
    let f = RgbaFrame::new(8, 4, 96, 96, [29, 93, 170, 255].repeat(32)).unwrap();
    let out = flatten(f, super::palette(&crate::config_store::Theme::Light), |p| {
        p.fill(R::new(0, 0, 2, 2), 0, 0x112233)
    })
    .unwrap();
    assert_eq!(&out.pixels[..4], &[17, 34, 51, 255]);
    assert_eq!(&out.pixels[124..], &[29, 93, 170, 255]);
}
