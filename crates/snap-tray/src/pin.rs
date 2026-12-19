//! Pin geometry uses source pixels; only the controls scale with monitor DPI.
use crate::{
    config_store::PinPrefs,
    native::{self, px, Button, Icon, Palette, Window, P, R},
};
use snap_capture::RgbaFrame;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm},
};

pub struct Pin {
    pub window: Window,
    image: RgbaFrame,
    origin: P,
    zoom: f32,
    opacity: u8,
    border: bool,
    through: bool,
    hover: bool,
    drag: Option<(P, P)>,
    bar: R,
    badge: Option<Instant>,
    wheel: i32,
}
fn zoom_at(origin: P, p: P, zoom: f32, next: f32) -> P {
    (
        p.0 - px(p.0 - origin.0, next / zoom),
        p.1 - px(p.1 - origin.1, next / zoom),
    )
}
impl Pin {
    pub fn new(
        image: RgbaFrame,
        anchor: Option<P>,
        prefs: &PinPrefs,
        t: Palette,
    ) -> io::Result<Self> {
        let pos = anchor.unwrap_or_else(native::cursor);
        let (_, work, s) = native::screen(pos);
        let zoom = (prefs.zoom as f32 / 100.)
            .min(work.w as f32 * 0.8 / image.width as f32)
            .min(work.h as f32 * 0.8 / image.height as f32)
            .max(0.1);
        let at = if anchor.is_some() {
            pos
        } else {
            (pos.0 + px(16, s), pos.1 + px(16, s))
        };
        let r = R::new(
            at.0,
            at.1,
            px(image.width as i32, zoom),
            px(image.height as i32, zoom),
        )
        .clamp_to(work);
        let mut pin = Self {
            window: Window::floating(w!("SnapMatrix.Pin"), false)?,
            image,
            origin: (r.x, r.y),
            zoom,
            opacity: prefs.opacity,
            border: prefs.border,
            through: false,
            hover: false,
            drag: None,
            bar: R::default(),
            badge: None,
            wheel: 0,
        };
        pin.paint(t)?;
        Ok(pin)
    }
    fn rect(&self) -> R {
        R::new(
            self.origin.0,
            self.origin.1,
            px(self.image.width as i32, self.zoom).max(1),
            px(self.image.height as i32, self.zoom).max(1),
        )
    }
    fn change(&mut self, value: f32, p: P) {
        let next = value.clamp(0.1, 8.);
        self.origin = zoom_at(self.origin, p, self.zoom, next);
        self.zoom = next;
        self.badge = Some(Instant::now());
    }
    pub fn click_through(&mut self, enable: bool, t: Palette) -> io::Result<()> {
        self.through = enable;
        self.hover = false;
        self.drag = None;
        let h = self.window.hwnd;
        unsafe {
            let flags = wm::GetWindowLongW(h, wm::GWL_EXSTYLE) as u32;
            let mask = wm::WS_EX_TRANSPARENT | wm::WS_EX_NOACTIVATE;
            wm::SetWindowLongW(
                h,
                wm::GWL_EXSTYLE,
                if enable { flags | mask } else { flags & !mask } as i32,
            );
            if enable && kb::GetFocus() == h {
                kb::SetFocus(std::ptr::null_mut());
            }
        }
        self.paint(t)
    }
    pub fn tick(&mut self, t: Palette) -> io::Result<()> {
        if self
            .badge
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(800))
        {
            self.badge = None;
            self.paint(t)?;
        }
        Ok(())
    }
    pub fn paint(&mut self, t: Palette) -> io::Result<()> {
        let (monitor, _, s) = native::screen(self.rect().center());
        let grip = px(24, s);
        let mut r = self.rect();
        r.x = r.x.clamp(
            monitor.x + grip.min(r.w) - r.w,
            monitor.right() - grip.min(r.w),
        );
        r.y = r.y.clamp(
            monitor.y + grip.min(r.h) - r.h,
            monitor.bottom() - grip.min(r.h),
        );
        self.origin = (r.x, r.y);
        // Never allocate the magnified bitmap: clip the destination to the virtual desktop.
        let desktop = unsafe {
            R::new(
                wm::GetSystemMetrics(wm::SM_XVIRTUALSCREEN),
                wm::GetSystemMetrics(wm::SM_YVIRTUALSCREEN),
                wm::GetSystemMetrics(wm::SM_CXVIRTUALSCREEN),
                wm::GetSystemMetrics(wm::SM_CYVIRTUALSCREEN),
            )
        };
        let mut view = r.intersect(desktop).unwrap_or(r);
        let mut bar = R::new(
            view.right() - px(108, s),
            view.y + px(4, s),
            px(104, s),
            px(36, s),
        );
        if view.w < px(112, s) || view.h < px(44, s) {
            bar.y = view.y - bar.h;
        }
        self.bar = bar.clamp_to(monitor);
        if self.hover || self.badge.is_some() {
            let left = view.x.min(self.bar.x);
            let y = view.y.min(self.bar.y);
            view = R::new(
                left,
                y,
                view.right().max(self.bar.right()) - left,
                view.bottom().max(self.bar.bottom()) - y,
            );
        }
        let alpha = (self.opacity as u16 * 255 / 100) as u8;
        self.window.layer(view, t, s, true, alpha, |p| {
            let pad = px(30, s);
            p.transform(1., (pad, pad));
            let img = r.offset(-view.x, -view.y);
            if self.border {
                p.panel(img.inset(-2), px(6, s), true);
            }
            p.image(img, &self.image, true)?;
            if self.border {
                p.border(img.inset(-1), px(6, s), t.stroke);
            }
            p.transform(s, (pad + self.bar.x - view.x, pad + self.bar.y - view.y));
            if self.hover && !self.through {
                p.panel(R::new(0, 0, 104, 36), 8, false);
                for (i, label) in ["100%", "穿透", ""].into_iter().enumerate() {
                    let b = R::new(4 + i as i32 * 32, 2, 32, 32);
                    p.button(
                        b,
                        label,
                        (i == 2).then_some(Icon::Close),
                        Button {
                            flat: true,
                            ..Default::default()
                        },
                    );
                }
            }
            if self.badge.is_some() {
                let r = R::new(0, if self.hover { 38 } else { 0 }, 104, 26);
                p.fill(r, 6, t.surface);
                p.center(
                    r,
                    &format!("{:.0}%  ·  {}%", self.zoom * 100., self.opacity),
                    12,
                    t.text,
                );
            }
            Ok(())
        })
    }
    pub fn event(&mut self, m: &wm::MSG, t: Palette, dir: &Path) -> io::Result<bool> {
        let p = (m.pt.x, m.pt.y);
        let h = self.window.hwnd;
        let mut action = 0;
        match m.message {
            native::CLOSE | wm::WM_LBUTTONDBLCLK => return Ok(true),
            wm::WM_LBUTTONDOWN => {
                if self.hover && self.bar.has(p) {
                    action = match ((p.0 - self.bar.x) * 3) / self.bar.w {
                        0 => 6,
                        1 => 4,
                        _ => 5,
                    };
                } else {
                    self.drag = Some((p, self.origin));
                    unsafe {
                        kb::SetCapture(h);
                        kb::SetFocus(h);
                    }
                }
            }
            wm::WM_LBUTTONUP | native::CAPTURE_LOST => {
                self.drag = None;
                unsafe {
                    if kb::GetCapture() == h {
                        kb::ReleaseCapture();
                    }
                }
            }
            wm::WM_MOUSEMOVE => {
                native::watch_leave(h);
                if let Some((start, origin)) = self.drag {
                    self.origin = (origin.0 + p.0 - start.0, origin.1 + p.1 - start.1);
                } else if self.hover {
                    return Ok(false);
                }
                self.hover = true;
            }
            native::LEAVE => {
                if self.drag.is_none() {
                    self.hover = false;
                }
            }
            wm::WM_RBUTTONUP => {
                action = native::menu(
                    h,
                    &[
                        "复制原图",
                        "另存为…",
                        if self.border {
                            "关闭边框与阴影"
                        } else {
                            "显示边框与阴影"
                        },
                        "穿透",
                        "关闭",
                    ],
                )
            }
            wm::WM_MOUSEWHEEL => {
                self.wheel += (m.wParam >> 16) as i16 as i32;
                let n = self.wheel / 120;
                self.wheel %= 120;
                if native::ctrl() {
                    self.opacity = (self.opacity as i32 + 5 * n).clamp(20, 100) as u8;
                    self.badge = Some(Instant::now())
                } else {
                    self.change(self.zoom * 1.1f32.powi(n), p)
                }
            }
            wm::WM_KEYDOWN => match m.wParam as u16 {
                kb::VK_ESCAPE => return Ok(true),
                kb::VK_X => action = 4,
                kb::VK_0 => action = 6,
                kb::VK_LEFT => self.origin.0 -= 1,
                kb::VK_RIGHT => self.origin.0 += 1,
                kb::VK_UP => self.origin.1 -= 1,
                kb::VK_DOWN => self.origin.1 += 1,
                k @ (kb::VK_OEM_PLUS | kb::VK_ADD | kb::VK_OEM_MINUS | kb::VK_SUBTRACT) => {
                    let n = if matches!(k, kb::VK_OEM_PLUS | kb::VK_ADD) {
                        1
                    } else {
                        -1
                    };
                    if native::ctrl() {
                        self.opacity = (self.opacity as i32 + 5 * n).clamp(20, 100) as u8;
                        self.badge = Some(Instant::now())
                    } else {
                        self.change(self.zoom * 1.1f32.powi(n), self.rect().center())
                    }
                }
                _ => {}
            },
            _ => return Ok(false),
        }
        match action {
            1 => snap_capture::write_clipboard_multi_format(&self.image, None)
                .map_err(io::Error::other)?,
            2 => {
                native::save_as(h, &self.image, dir)?;
            }
            3 => self.border = !self.border,
            4 => self.click_through(true, t)?,
            5 => return Ok(true),
            6 => self.change(1., self.rect().center()),
            _ => {}
        }
        self.paint(t)?;
        Ok(false)
    }
}
#[test]
fn zoom_keeps_negative_monitor_source_pixel_under_pointer() {
    let at = (-800, 200);
    let pos = zoom_at((-1000, 100), at, 1., 2.);
    assert_eq!(pos, (-1200, 0));
    assert_eq!(zoom_at(pos, at, 2., 1.), (-1000, 100));
}
