use super::{selection::handles, Mode};
use crate::native::{px, Button, Icon, Palette, Window, P, R};
use std::io;
use windows_sys::core::w;

pub const COLORS: [u32; 8] = [
    0xe53232, 0xff901a, 0xffd629, 0x18a758, 0x1479ed, 0x933de2, 0x15171b, 0xffffff,
];
const ICONS: [Icon; 16] = [
    Icon::Select,
    Icon::Rect,
    Icon::Ellipse,
    Icon::Arrow,
    Icon::Pen,
    Icon::Text,
    Icon::Mosaic,
    Icon::Step,
    Icon::Undo,
    Icon::Redo,
    Icon::Pin,
    Icon::Save,
    Icon::Word,
    Icon::Excel,
    Icon::Close,
    Icon::Check,
];
pub const NAMES: [&str; 16] = [
    "选择",
    "矩形  1",
    "椭圆",
    "箭头  2",
    "画笔",
    "文字",
    "马赛克  4",
    "序号  3",
    "撤销  Ctrl+Z",
    "重做  Ctrl+Y",
    "贴图  Ctrl+T",
    "另存为  Ctrl+S",
    "送入 Word",
    "送入 Excel",
    "取消  Esc",
    "完成  Enter",
];

pub fn dock(work: R, sel: R, top: R, size: P, s: f32) -> R {
    let gap = px(8, s);
    let b = work.inset(gap);
    let (w, h) = size;
    let x = (sel.right() - w).clamp(b.x, (b.right() - w).max(b.x));
    let candidates = [
        sel.bottom() + gap,
        sel.y - gap - h,
        sel.bottom() - h - 2 * gap,
        sel.y + 2 * gap,
        b.bottom() - h,
        b.y,
    ];
    for y in candidates {
        let r = R::new(x, y, w, h);
        if r.intersect(b) == Some(r)
            && r.intersect(top).is_none()
            && !handles(sel).iter().any(|&p| r.inset(1 - gap).has(p))
        {
            return r;
        }
    }
    R::new(x, b.bottom() - h, w, h).clamp_to(b)
}
pub fn hud_at(work: R, at: P, avoid: &[R], s: f32) -> R {
    let (w, h, d) = (px(204, s), px(200, s), px(18, s));
    let b = work.inset(px(8, s));
    for (x, y) in [
        (at.0 + d, at.1 + d),
        (at.0 - d - w, at.1 + d),
        (at.0 + d, at.1 - d - h),
        (at.0 - d - w, at.1 - d - h),
    ] {
        let r = R::new(x, y, w, h);
        if r.intersect(b) == Some(r) && avoid.iter().all(|&a| a.intersect(r).is_none()) {
            return r;
        }
    }
    R::new(at.0 + d, at.1 + d, w, h).clamp_to(b)
}
#[derive(Clone, Copy, Default)]
pub struct Toolbar {
    pub r: R,
    pub buttons: [R; 16],
    pub s: f32,
    pub hint: i32,
}
impl Toolbar {
    pub fn layout(work: R, sel: R, mode: R, s: f32, hint: bool) -> Self {
        let avail = (px(work.w, 1. / s) - 16).max(240);
        let top = if hint { 24 } else { 0 };
        let (w, h) = if avail >= 900 {
            (900, 52)
        } else if avail >= 500 {
            (500, 100)
        } else {
            (avail, 152)
        };
        let mut buttons = [R::default(); 16];
        let mut x = if h == 52 {
            10
        } else if h == 100 {
            (w - 367 - 10).max(8)
        } else {
            8
        };
        let mut y = 9 + top;
        for (i, r) in buttons.iter_mut().enumerate() {
            let width = match i {
                12 => 116,
                13 => 120,
                15 => 104,
                _ => 34,
            };
            if h == 52 && matches!(i, 10 | 12 | 14) {
                x += 14;
            }
            if h == 100 && i == 10 {
                x = 10;
                y += 46;
            }
            if h > 100 && x > 8 && x + width > w - 8 {
                x = 8;
                y += 42;
            }
            if h == 52 && i == 14 {
                x = (w - (34 + 8 + 104) - 10).max(x);
            }
            *r = R::new(x, y, width, 34);
            let step_gap = if i == 14 { 8 } else if i == 12 { 6 } else { 3 };
            x += width + step_gap;
        }
        let total_h = (h + top).max(y + 43);
        let r = dock(work, sel, mode, (px(w, s), px(total_h, s)), s);
        Self {
            r,
            buttons,
            s,
            hint: top,
        }
    }
    pub fn hit(self, pt: P) -> Option<usize> {
        self.buttons
            .iter()
            .position(|r| r.scale(self.s).offset(self.r.x, self.r.y).has(pt))
    }
    pub fn draw(
        &self,
        window: &Window,
        t: Palette,
        tool: usize,
        hover: Option<usize>,
        title: &str,
        targets: &[String; 2],
    ) -> io::Result<()> {
        window.layer(self.r, t, self.s, false, 255, |p| {
            let panel = R::new(0, 0, px(self.r.w, 1. / self.s), px(self.r.h, 1. / self.s));
            p.panel(panel, 10, false);
            if self.hint > 0 {
                p.center(R::new(4, 2, panel.w - 8, 22), title, 12, t.secondary);
            }
            for (i, &r) in self.buttons.iter().enumerate() {
                let label = match i {
                    12 => "送入 Word",
                    13 => "送入 Excel",
                    15 if self.hint > 0 => "完成取证",
                    15 => "完成复制",
                    _ => "",
                };
                let state = Button {
                    primary: i == 15,
                    selected: i == tool,
                    hover: hover == Some(i),
                    flat: true,
                    ..Default::default()
                };
                if matches!(i, 12 | 13) {
                    let body_w = r.w - 22;
                    let body = R::new(r.x, r.y, body_w, r.h);
                    let badge = &targets[i - 12];
                    if badge.is_empty() {
                        p.button(body, label, None, state);
                    } else {
                        p.button(body, "", None, state);
                        let brand = if i == 12 { "Word" } else { "Excel" };
                        p.center(R::new(r.x + 4, r.y, 44, r.h), brand, 12, t.text);
                        let slot = R::new(r.x + 48, r.y + 6, (body_w - 52).max(24), r.h - 12);
                        p.fill(slot, 4, t.selected);
                        p.text(slot, badge, 11, t.accent, true, true, true);
                    }
                    let drop_r = R::new(r.x + body_w, r.y, 22, r.h);
                    p.icon(drop_r, Icon::Down, t.secondary);
                } else {
                    p.button(r, label, Some(ICONS[i]), state)
                }
                if i > 0 && r.y == self.buttons[i - 1].y && r.x - self.buttons[i - 1].right() >= 12 {
                    let div_x = (self.buttons[i - 1].right() + r.x) / 2;
                    p.fill(R::new(div_x, r.y + 6, 1, 22), 0, t.divider);
                }
            }
            Ok(())
        })
    }
}
pub struct Chrome {
    pub top: Window,
    pub hud: Window,
    pub bar: Window,
    pub popup: Window,
    pub notice: Window,
    pub top_r: R,
    pub modes: [R; 4],
    pub toolbar: Toolbar,
    pub popup_r: R,
    pub scale: f32,
}
impl Chrome {
    pub fn new(monitor: R, s: f32, edit: bool) -> io::Result<Self> {
        let short = monitor.w < px(520, s);
        let width = if short { 236 } else { 500 };
        let top_r = if edit {
            R::default()
        } else {
            R::new(
                monitor.center().0 - px(width / 2, s),
                monitor.y + px(16, s),
                px(width, s),
                px(52, s),
            )
        };
        let modes = if short {
            [
                R::new(8, 8, 48, 36),
                R::new(62, 8, 48, 36),
                R::new(116, 8, 64, 36),
                R::new(188, 8, 40, 36),
            ]
        } else {
            [
                R::new(8, 8, 142, 36),
                R::new(156, 8, 152, 36),
                R::new(314, 8, 132, 36),
                R::new(452, 8, 40, 36),
            ]
        };
        Ok(Self {
            top: Window::floating(w!("SnapMatrix.Mode"), true)?,
            bar: Window::floating(w!("SnapMatrix.Tools"), true)?,
            hud: Window::floating(w!("SnapMatrix.Hud"), true)?,
            popup: Window::floating(w!("SnapMatrix.Style"), true)?,
            notice: Window::floating(w!("SnapMatrix.Notice"), true)?,
            top_r,
            modes,
            toolbar: Toolbar::default(),
            popup_r: R::default(),
            scale: s,
        })
    }
    pub fn hide(&self) {
        for w in [&self.top, &self.bar, &self.hud, &self.popup, &self.notice] {
            w.hide()
        }
    }
    pub fn draw_modes(&self, t: Palette, mode: Mode, focus: Option<usize>) -> io::Result<()> {
        if self.top_r.w == 0 {
            return Ok(());
        }
        let short = self.modes[0].w < 100;
        self.top.layer(self.top_r, t, self.scale, false, 255, |p| {
            p.panel(R::new(0, 0, if short { 236 } else { 500 }, 52), 26, false);
            for (i, (label, icon)) in [
                ("区域框选", Icon::Region),
                ("窗口/元素", Icon::Window),
                ("全屏  ▾", Icon::Full),
                ("", Icon::Close),
            ]
            .into_iter()
            .enumerate()
            {
                let selected = mode as usize == i;
                let r = self.modes[i];
                p.button(
                    r,
                    if short { "" } else { label },
                    Some(icon),
                    Button {
                        selected,
                        flat: true,
                        focus: focus == Some(i),
                        ..Default::default()
                    },
                );
                if selected {
                    p.fill(R::new(r.center().0 - 10, 42, 20, 2), 1, t.accent);
                }
            }
            Ok(())
        })
    }
}

#[test]
fn smart_dock_flips_clamps_and_avoids_mode_and_pointer_on_negative_dpi_monitor() {
    let work = R::new(-1920, -100, 1920, 1040);
    let top = R::new(-1200, -84, 460, 52);
    let a = dock(work, R::new(-1910, 670, 800, 230), top, (764, 48), 1.);
    assert_eq!(a.y, 614);
    assert_eq!(a.x, -1874);
    let b = dock(work, R::new(-1880, 20, 80, 20), top, (1146, 72), 1.5);
    assert_eq!(b.x, -1908);
    assert_eq!(b.y, 52);
    let h = hud_at(work, (-4, 910), &[top], 1.5);
    assert!(h.bottom() < 910 && h.right() < -4);
    assert_eq!(h.intersect(work), Some(h));
    for w in [360, 480, 768, 1024] {
        let bar = Toolbar::layout(
            R::new(0, 0, w, 700),
            R::new(10, 40, 44, 90),
            R::default(),
            1.,
            true,
        );
        for r in bar.buttons {
            assert!(r.right() <= bar.r.w && r.bottom() <= bar.r.h)
        }
    }
}
