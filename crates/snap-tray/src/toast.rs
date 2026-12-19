use crate::native::{self, px, Button, Icon, Palette, Window, P, R};
use snap_capture::RgbaFrame;
use std::{
    io,
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm},
};

pub struct Card {
    pub window: Window,
    pub frame: RgbaFrame,
    preview: RgbaFrame,
    at: R,
    s: f32,
    last: Instant,
    remaining: Duration,
    hover: bool,
    drag: Option<P>,
    focus: usize,
}
const ACTIONS: [R; 5] = [
    R::new(12, 12, 264, 122),
    R::new(12, 144, 84, 34),
    R::new(102, 144, 84, 34),
    R::new(192, 144, 84, 34),
    R::new(252, 4, 28, 28),
];
impl Card {
    pub fn new(frame: RgbaFrame, at: P, t: Palette) -> io::Result<Self> {
        let (_, work, s) = native::screen(at);
        let preview = frame
            .downscale_to_max_edge(px(264, s) as u32)
            .map_err(io::Error::other)?;
        let at = R::new(
            work.x + px(16, s),
            work.bottom() - px(206, s),
            px(288, s),
            px(190, s),
        );
        let card = Self {
            window: Window::floating(w!("SnapMatrix.Card"), false)?,
            frame,
            preview,
            at,
            s,
            last: Instant::now(),
            remaining: Duration::from_secs(4),
            hover: false,
            drag: None,
            focus: 0,
        };
        card.paint(t, 32)?;
        Ok(card)
    }
    fn paint(&self, t: Palette, alpha: u8) -> io::Result<()> {
        self.window.layer(self.at, t, self.s, true, alpha, |p| {
            p.panel(R::new(0, 0, 288, 190), 12, true);
            p.fill(ACTIONS[0], 6, t.canvas);
            p.image(
                ACTIONS[0].contain(self.preview.width, self.preview.height),
                &self.preview,
                true,
            )?;
            for (i, label) in ["复制", "保存", "贴图", ""].into_iter().enumerate() {
                p.button(
                    ACTIONS[i + 1],
                    label,
                    [None, Some(Icon::Save), Some(Icon::Pin), Some(Icon::Close)][i],
                    Button {
                        focus: self.focus == i + 1,
                        ..Default::default()
                    },
                );
            }
            Ok(())
        })
    }
    pub fn tick(&mut self, t: Palette) -> io::Result<bool> {
        let elapsed = self.last.elapsed();
        self.last = Instant::now();
        if self.hover || self.drag.is_some() || unsafe { kb::GetFocus() == self.window.hwnd } {
            return Ok(false);
        }
        let before = self.remaining.as_millis();
        self.remaining = self.remaining.saturating_sub(elapsed);
        let ms = self.remaining.as_millis();
        if ms == 0 {
            return Ok(true);
        }
        if before > 3900 || ms < 160 {
            let a = if ms > 3900 {
                (4000 - ms) * 255 / 100
            } else {
                ms * 255 / 160
            };
            self.paint(t, a.min(255) as u8)?;
        }
        Ok(false)
    }
    pub fn event(&mut self, m: &wm::MSG, t: Palette) -> io::Result<Option<usize>> {
        let pt = (m.pt.x, m.pt.y);
        let h = self.window.hwnd;
        let hit = ACTIONS
            .iter()
            .rposition(|r| r.scale(self.s).offset(self.at.x, self.at.y).has(pt));
        match m.message {
            wm::WM_LBUTTONDOWN if hit == Some(0) => {
                self.drag = Some(pt);
                unsafe {
                    kb::SetCapture(h);
                }
            }
            wm::WM_MOUSEMOVE => {
                native::watch_leave(h);
                if !self.hover {
                    self.hover = true;
                    self.paint(t, 255)?;
                }
                if let Some(p) = self.drag {
                    if unsafe {
                        (pt.0 - p.0).abs() >= wm::GetSystemMetrics(wm::SM_CXDRAG)
                            || (pt.1 - p.1).abs() >= wm::GetSystemMetrics(wm::SM_CYDRAG)
                    } {
                        self.drag = None;
                        unsafe {
                            kb::ReleaseCapture();
                        }
                        let result = native::drag::start(&self.frame);
                        self.last = Instant::now();
                        self.remaining = self.remaining.max(Duration::from_secs(1));
                        result?;
                    }
                }
            }
            native::LEAVE => {
                self.hover = false;
                self.remaining = self.remaining.max(Duration::from_secs(1));
            }
            wm::WM_LBUTTONUP => {
                let preview = self.drag.take().is_some();
                unsafe {
                    if kb::GetCapture() == h {
                        kb::ReleaseCapture();
                    }
                }
                return Ok(hit.filter(|&i| i != 0 || preview));
            }
            native::CAPTURE_LOST => self.drag = None,
            native::CLOSE => return Ok(Some(4)),
            wm::WM_KEYDOWN => match m.wParam as u16 {
                kb::VK_TAB => {
                    self.focus = (self.focus + if native::shift() { 4 } else { 1 }) % 5;
                    self.paint(t, 255)?
                }
                kb::VK_RETURN | kb::VK_SPACE => return Ok(Some(self.focus)),
                kb::VK_ESCAPE => return Ok(Some(4)),
                _ => {}
            },
            _ => {}
        }
        Ok(None)
    }
}
