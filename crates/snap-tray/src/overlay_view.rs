//! All input is routed by the resident STA. The passive layered windows never
//! own the mouse. Only committed marks are replayed into the export DC.
mod chrome;
mod selection;

use crate::{
    config_store::CapturePrefs,
    native::{self, px, Button, Edit, Palette, Window, P, R},
    pipeline::gui::{FrozenDesktop, Mode, Output},
};
use chrome::{Chrome, Toolbar, COLORS};
use selection::Selection;
use snap_capture::{RgbaFrame, WindowCandidate};
use snap_types::MonitorScope;
use std::{
    io,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm},
};

pub enum Request {
    Cancel,
    Publish(Output),
    Target(bool, usize),
}
struct Canvas {
    window: Window,
    screen: R,
}
pub struct Overlay {
    input: Option<(Edit, P)>,
    canvases: Vec<Canvas>,
    chrome: Chrome,
    src: FrozenDesktop,
    pub edit: bool,
    view: R,
    ratio: f32,
    model: Selection,
    candidates: Vec<WindowCandidate>,
    chain: Vec<R>,
    level: usize,
    wheel: i32,
    mouse: P,
    dock_at: P,
    rgb: bool,
    shift_tap: bool,
    style: bool,
    peek: Option<Instant>,
    hover: Option<usize>,
    hover_since: Instant,
    copied: Option<Instant>,
    focus: Option<usize>,
    scope: MonitorScope,
    hint: String,
    targets: [String; 2],
    target_tips: [String; 2],
    theme: Palette,
    pressed: bool,
}
impl Overlay {
    pub fn image(frame: RgbaFrame, prefs: &CapturePrefs, t: Palette) -> io::Result<Self> {
        let start = native::cursor();
        let (monitor, work, _) = native::screen(start);
        let bounds = R::new(0, 0, frame.width as i32, frame.height as i32);
        let area = work.inset(24);
        let view = R::new(area.x, area.y + 52, area.w, (area.h - 112).max(1))
            .contain(frame.width, frame.height);
        let src = FrozenDesktop {
            pixels: frame,
            bounds,
            monitors: vec![monitor],
            primary: monitor,
            start,
        };
        Self::new(src, Mode::Region, prefs, t, Some(view), None, String::new())
    }
    pub fn new(
        src: FrozenDesktop,
        mode: Mode,
        prefs: &CapturePrefs,
        theme: Palette,
        image: Option<R>,
        last: Option<R>,
        hint: String,
    ) -> io::Result<Self> {
        let (monitor, _, s) = native::screen(src.start);
        let mut model = Selection::new(src.bounds, mode, prefs.color, prefs.stroke.into());
        model.last = last.filter(|&r| r.w > 0 && r.h > 0 && src.bounds.intersect(r) == Some(r));
        let mut canvases = vec![];
        for &screen in &src.monitors {
            canvases.push(Canvas {
                window: Window::canvas(screen)?,
                screen,
            });
        }
        let edit = image.is_some();
        let view = image.unwrap_or(src.bounds);
        let ratio = view.w as f32 / src.bounds.w as f32;
        if edit {
            model.locked = Some(src.bounds);
        }
        let at = src.start;
        let mut v = Self {
            src,
            model,
            canvases,
            chrome: Chrome::new(monitor, s, edit)?,
            mouse: at,
            dock_at: at,
            view,
            ratio,
            edit,
            candidates: vec![],
            chain: vec![],
            level: 0,
            wheel: 0,
            rgb: prefs.rgb,
            shift_tap: false,
            style: false,
            input: None,
            peek: None,
            focus: None,
            scope: prefs.scope,
            hover: None,
            hover_since: Instant::now(),
            copied: None,
            pressed: false,
            hint,
            targets: Default::default(),
            target_tips: Default::default(),
            theme,
        };
        if mode == Mode::Full {
            v.full(prefs.scope)
        }
        v.paint_canvas()?;
        for c in &v.canvases {
            c.window.show(false)
        }
        if let Some(c) = v
            .canvases
            .iter()
            .find(|c| c.screen.has(at))
            .or(v.canvases.first())
        {
            c.window.show(true)
        }
        v.paint_chrome()?;
        Ok(v)
    }
    pub fn owner(&self) -> HWND {
        self.canvases
            .iter()
            .find(|c| c.screen.has(self.mouse))
            .unwrap_or(&self.canvases[0])
            .window
            .hwnd
    }
    pub fn owns(&self, h: HWND) -> bool {
        self.canvases.iter().any(|c| c.window.hwnd == h)
            || self.input.as_ref().is_some_and(|(e, _)| e.0 == h)
    }
    pub fn set_candidates(&mut self, items: Vec<WindowCandidate>) -> io::Result<()> {
        self.candidates = items;
        if self.model.locked.is_none() && !self.model.dragging() {
            self.preselect();
            self.redraw()?;
        }
        Ok(())
    }
    pub fn update_targets(
        &mut self,
        config: &crate::SnapMatrixConfig,
        cursor: &crate::CursorController,
    ) -> io::Result<()> {
        let layout = config.session_layout().map_err(io::Error::other)?;
        let next = cursor.snapshot_for_profile(&layout);
        if config.office_targets.word.is_some() && next.word_slots_per_page != 0 {
            self.targets[0] = format!(
                "{}·{}",
                next.word_page_1based, next.word_slot_in_page_1based
            );
            self.target_tips[0] = format!(
                "送入 Word · 第 {} 页  第 {}/{} 格",
                next.word_page_1based, next.word_slot_in_page_1based, next.word_slots_per_page
            );
        }
        if config.office_targets.excel.is_some() && next.excel_max_per_sheet != 0 {
            self.targets[1].clone_from(&next.excel_cell_a1);
            self.target_tips[1] = format!(
                "送入 Excel · {}  {}  第 {}/{} 张",
                next.excel_sheet_name,
                next.excel_cell_a1,
                next.excel_slot_in_sheet_1based,
                next.excel_max_per_sheet
            );
        }
        if self.chrome.bar.visible() && self.targets.iter().any(|v| !v.is_empty()) {
            self.paint_chrome()?;
        }
        Ok(())
    }
    pub fn mode(&self) -> Mode {
        self.model.mode
    }
    fn to_screen(&self, r: R) -> R {
        r.offset(-self.src.bounds.x, -self.src.bounds.y)
            .scale(self.ratio)
            .offset(self.view.x, self.view.y)
    }
    fn source(&self, point: P) -> P {
        let b = self.src.bounds;
        let coord = |x: i32, origin: i32| ((x - origin) as f32 / self.ratio).floor() as i32;
        (
            b.x + coord(point.0, self.view.x).clamp(0, b.w - 1),
            b.y + coord(point.1, self.view.y).clamp(0, b.h - 1),
        )
    }
    pub fn selected(&self) -> Option<R> {
        self.model.target()
    }
    pub fn title(&self) -> String {
        self.candidates
            .iter()
            .find(|c| !c.is_cloaked && c.frame_rect.contains(self.mouse.0, self.mouse.1))
            .map(|c| c.title.clone())
            .unwrap_or_default()
    }
    pub fn export(&mut self) -> io::Result<Option<(RgbaFrame, R)>> {
        self.commit_text(true);
        let Some(r) = self.selected() else {
            return Ok(None);
        };
        if !self.edit && !self.src.monitors.iter().any(|m| m.intersect(r).is_some()) {
            return Err(io::Error::other("选区未覆盖屏幕，请重新选择"));
        }
        let b = self.src.bounds;
        let clip = r.offset(-b.x, -b.y);
        let mut frame = self
            .src
            .pixels
            .crop_rect(clip.into())
            .map_err(io::Error::other)?;
        if !self.model.marks.is_empty() {
            frame = native::flatten(frame, self.theme, |p| {
                p.transform(1., (-r.x, -r.y));
                self.model.scene(p, &self.src.pixels, false);
            })?;
        }
        Ok(Some((frame, self.to_screen(r))))
    }
    fn preselect(&mut self) {
        if self.edit || self.model.locked.is_some() || self.model.dragging() {
            return;
        }
        let mut chain = selection::chain(self.mouse, &self.candidates, self.src.bounds);
        if chain != self.chain {
            self.level = if self.model.mode == Mode::Window {
                chain.len().saturating_sub(1)
            } else {
                0
            };
            std::mem::swap(&mut self.chain, &mut chain);
        }
        self.model.hover = self.chain.get(self.level).copied();
    }
    fn full(&mut self, scope: MonitorScope) {
        self.scope = scope;
        self.model.mode = Mode::Full;
        self.model.locked = Some(match scope {
            MonitorScope::CursorMonitor => self
                .src
                .monitors
                .iter()
                .find(|r| r.has(self.src.start))
                .copied()
                .unwrap_or(self.src.primary),
            MonitorScope::PrimaryMonitor => self.src.primary,
            MonitorScope::AllVirtualDesktop => self.src.bounds,
        });
        self.model.hover = None;
    }
    fn switch(&mut self, i: usize, dropdown: bool) -> Option<Request> {
        if self.edit {
            return None;
        }
        self.style = false;
        self.model.tool = 0;
        match i {
            0 => self.model.mode = Mode::Region,
            1 => {
                self.model.mode = Mode::Window;
                self.model.locked = None;
                self.chain.clear();
                self.preselect();
            }
            2 => {
                let scope = if dropdown || self.model.mode == Mode::Full {
                    match native::menu(self.owner(), &["光标屏", "主屏", "全部屏幕"]) {
                        1 => MonitorScope::CursorMonitor,
                        2 => MonitorScope::PrimaryMonitor,
                        3 => MonitorScope::AllVirtualDesktop,
                        _ => return None,
                    }
                } else {
                    self.scope
                };
                self.full(scope)
            }
            _ => return Some(Request::Cancel),
        }
        None
    }
    fn hidden(&self) -> bool {
        self.peek
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(180))
    }
    fn paint_canvas(&self) -> io::Result<()> {
        let t = self.theme;
        let b = self.src.bounds;
        for c in &self.canvases {
            let screen = c.screen;
            let s = native::scale(c.window.hwnd);
            c.window.paint(t, 1., |p| {
                let canvas = R::new(0, 0, screen.w, screen.h);
                if self.edit {
                    p.fill(canvas, 0, 0x191d23);
                    p.image(
                        self.view.offset(-screen.x, -screen.y),
                        &self.src.pixels,
                        true,
                    )?;
                } else {
                    p.image_part(canvas, &self.src.pixels, screen.offset(-b.x, -b.y), true)?;
                }
                let selection = self
                    .model
                    .target()
                    .map(|r| self.to_screen(r).offset(-screen.x, -screen.y));
                let dim = |r| p.tint(r, 0, 0x070c16, 0.44);
                if let Some(r) = selection.and_then(|v| v.intersect(canvas)) {
                    dim(R::new(0, 0, canvas.w, r.y));
                    dim(R::new(0, r.bottom(), canvas.w, canvas.h - r.bottom()));
                    dim(R::new(0, r.y, r.x, r.h));
                    dim(R::new(r.right(), r.y, canvas.w - r.right(), r.h));
                } else if !self.edit {
                    dim(canvas);
                }
                if let Some(r) = self.model.target() {
                    let v = self.to_screen(r).offset(-screen.x, -screen.y);
                    let dx = self.view.x - screen.x - px(b.x, self.ratio);
                    let dy = self.view.y - screen.y - px(b.y, self.ratio);
                    p.transform(self.ratio, (dx, dy));
                    p.clip(r, || self.model.scene(p, &self.src.pixels, true));
                    p.transform(1., (0, 0));
                    if !self.hidden() {
                        p.border(v.inset(-1), 0, 0x101820);
                        p.border(v, 0, t.selection);
                        if self.model.locked.is_some() {
                            let d = px(8, s);
                            for (x, y) in selection::handles(v) {
                                let h = R::new(x - d / 2, y - d / 2, d, d);
                                p.fill(h, d / 2, 0xffffff);
                                p.border(h, d / 2, t.selection);
                            }
                        }
                        if screen.has((self.to_screen(r).x, self.to_screen(r).y)) {
                            let label = format!("{} × {}", r.w, r.h);
                            let y = if v.y >= px(30, s) {
                                v.y - px(30, s)
                            } else {
                                v.y + px(6, s)
                            };
                            let tw = p.measure_width(&label, px(12, s), true, true);
                            let badge = R::new(
                                v.x,
                                y,
                                (tw + px(20, s)).max(px(64, s)),
                                px(26, s),
                            )
                            .clamp_to(canvas);
                            p.fill(badge, px(6, s), t.surface);
                            p.border(badge, px(6, s), t.stroke);
                            p.text(badge, &label, px(12, s), t.text, true, true, true);
                        }
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    fn color(&self) -> (u32, String) {
        let (x, y) = self.source(self.mouse);
        let b = self.src.bounds;
        let i = (((y - b.y) * b.w + (x - b.x)) * 4) as usize;
        let pixel = &self.src.pixels.pixels[i..i + 3];
        let (r, g, blue) = (pixel[0], pixel[1], pixel[2]);
        let c = u32::from_be_bytes([0, r, g, blue]);
        (
            c,
            if self.rgb {
                format!("RGB({r}, {g}, {blue})")
            } else {
                format!("#{c:06X}")
            },
        )
    }
    fn hud(&self) -> io::Result<()> {
        let t = self.theme;
        if self.input.is_some()
            || self.style
            || self.hidden()
            || self.model.locked.is_some() && !self.model.dragging()
        {
            if self.chrome.hud.visible() {
                self.chrome.hud.hide()
            }
            return Ok(());
        }
        let (x, y) = self.source(self.mouse);
        let b = self.src.bounds;
        let (_, work, s) = native::screen(self.mouse);
        let mut avoid = vec![self.chrome.top_r];
        if let Some(r) = self.model.target() {
            for (x, y) in selection::handles(self.to_screen(r)) {
                avoid.push(R::new(x - 8, y - 8, 16, 16))
            }
        }
        let r = chrome::hud_at(work, self.mouse, &avoid, s);
        let (c, label) = self.color();
        let size = self
            .model
            .target()
            .map_or_else(|| "—".into(), |r| format!("{} × {} px", r.w, r.h));
        self.chrome.hud.layer(r, t, s, false, 255, |p| {
            p.panel(R::new(0, 0, 204, 200), 10, false);
            let pad = px(18, s);
            let y0 = (px(124, s) - 108) / 2;
            p.transform(1., (pad + (r.w - 108) / 2, pad + y0));
            for row in 0..9 {
                for col in 0..9 {
                    let sx = (x - b.x + col - 4).clamp(0, b.w - 1);
                    let sy = (y - b.y + row - 4).clamp(0, b.h - 1);
                    let i = ((sy * b.w + sx) * 4) as usize;
                    let v = &self.src.pixels.pixels[i..i + 3];
                    let cell = R::new(col * 12, row * 12, 12, 12);
                    p.fill(cell, 0, u32::from_be_bytes([0, v[0], v[1], v[2]]));
                    p.tint(R::new(cell.x, cell.y, 1, 12), 0, 0x080808, 0.28);
                    p.tint(R::new(cell.x, cell.y, 12, 1), 0, 0x080808, 0.28);
                }
            }
            p.border(R::new(47, 47, 14, 14), 0, 0x000000);
            p.border(R::new(48, 48, 12, 12), 0, 0xffffff);
            p.transform(s, (pad, pad));
            for (i, line_txt) in [format!("({x}, {y})"), size.clone(), label.clone()]
                .iter()
                .enumerate()
            {
                p.text(
                    R::new(
                        if i == 2 { 30 } else { 8 },
                        123 + 23 * i as i32,
                        if i == 2 { 164 } else { 188 },
                        22,
                    ),
                    line_txt,
                    12,
                    t.text,
                    true,
                    false,
                    true,
                )
            }
            p.fill(R::new(12, 172, 15, 15), 3, c);
            p.border(R::new(12, 172, 15, 15), 3, t.stroke);
            Ok(())
        })
    }
    fn params(&self) -> &'static [i32] {
        match self.model.tool {
            5 => &[14, 18, 24, 32],
            6 => &[6, 12, 24],
            _ => &[1, 2, 3, 5, 8],
        }
    }
    fn paint_chrome(&mut self) -> io::Result<()> {
        if self.hidden() {
            self.chrome.hide();
            return Ok(());
        }
        let t = self.theme;
        self.chrome
            .draw_modes(t, self.model.mode, self.focus.filter(|&i| i < 4))?;
        if let Some(r) = self
            .model
            .locked
            .filter(|_| !self.model.dragging() && self.input.is_none())
        {
            let (_, work, s) = native::screen(self.dock_at);
            let bar = Toolbar::layout(
                work,
                self.to_screen(r),
                self.chrome.top_r,
                s,
                !self.hint.is_empty(),
            );
            self.chrome.toolbar = bar;
            bar.draw(
                &self.chrome.bar,
                t,
                self.model.tool,
                self.focus.and_then(|i| i.checked_sub(4)).or(self.hover),
                &self.hint,
                &self.targets,
            )?;
            if self.style {
                let tool = bar.buttons[self.model.tool].scale(s);
                let height = px(88, s);
                let y = if bar.r.y - height - px(8, s) >= work.y {
                    bar.r.y - height - px(8, s)
                } else {
                    bar.r.bottom() + px(8, s)
                };
                let popup = R::new(bar.r.x + tool.x, y, px(256, s), height).clamp_to(work.inset(4));
                self.chrome.popup_r = popup;
                self.chrome.popup.layer(popup, t, s, false, 255, |p| {
                    p.panel(R::new(0, 0, 256, 88), 10, false);
                    let choices = self.params();
                    let w = 240 / choices.len() as i32;
                    for (i, &v) in choices.iter().enumerate() {
                        p.button(
                            R::new(8 + i as i32 * w, 8, w, 32),
                            &format!("{v} px"),
                            None,
                            Button {
                                flat: true,
                                selected: v == self.model.param(),
                                ..Default::default()
                            },
                        );
                    }
                    for (i, &c) in COLORS.iter().enumerate() {
                        let rect = R::new(15 + 30 * i as i32, 56, 16, 16);
                        p.fill(rect, 8, c);
                        p.border(rect, 8, t.stroke);
                        if c == self.model.color {
                            p.outline(rect.inset(-3), 11, t.accent, 2.)
                        }
                    }
                    Ok(())
                })?;
            } else {
                self.chrome.popup.hide()
            }
        } else {
            self.chrome.bar.hide();
            self.chrome.popup.hide();
            self.chrome.toolbar = Toolbar::default();
        }
        self.hud()
    }
    pub fn redraw(&mut self) -> io::Result<()> {
        self.paint_canvas()?;
        self.paint_chrome()
    }
    fn commit_text(&mut self, keep: bool) {
        if let Some((edit, at)) = self.input.take() {
            if keep {
                self.model.text(at, edit.value())
            }
            drop(edit);
            unsafe {
                kb::SetFocus(self.owner());
            }
        }
    }
    fn button(&mut self, i: usize, split: bool) -> Option<Request> {
        self.style = false;
        match i {
            0..=7 => {
                self.model.tool = if self.model.tool == i { 0 } else { i };
                self.style = matches!(self.model.tool, 1..=6);
            }
            8 | 9 => self.model.undo(i == 9),
            10 => return Some(Request::Publish(Output::Pin)),
            11 => return Some(Request::Publish(Output::Save)),
            12 | 13 if split => {
                let which = native::menu(
                    self.owner(),
                    &[
                        "选择目标…",
                        "跳过一格",
                        if i == 12 { "下一页" } else { "下一表" },
                        "查看排版预览",
                    ],
                );
                if which != 0 {
                    return Some(Request::Target(i == 13, which));
                }
            }
            12 => return Some(Request::Publish(Output::Word)),
            13 => return Some(Request::Publish(Output::Excel)),
            14 => return Some(Request::Cancel),
            _ => return Some(Request::Publish(Output::Finish)),
        }
        None
    }

    fn notice(&self, text: &str) -> io::Result<()> {
        let (_, work, s) = native::screen(self.mouse);
        let width = (text
            .chars()
            .map(|ch| if ch.is_ascii() { 7 } else { 13 })
            .sum::<i32>()
            + 22)
            .clamp(144, px(work.w, 1. / s).max(144));
        let r = R::new(
            self.mouse.0 - px(width / 2, s),
            self.mouse.1 - px(48, s),
            px(width, s),
            px(30, s),
        )
        .clamp_to(work);
        self.chrome.notice.layer(r, self.theme, s, false, 255, |p| {
            let body = R::new(0, 0, width, 30);
            p.panel(body, 8, false);
            p.center(body, text, 12, p.t.text);
            Ok(())
        })
    }
    pub fn tick(&mut self) -> io::Result<()> {
        if self.hidden() && (self.chrome.top.visible() || self.chrome.bar.visible()) {
            return self.redraw();
        }
        if let Some(at) = self.copied {
            if at.elapsed() >= Duration::from_millis(600) {
                self.chrome.notice.hide();
                self.copied = None;
            }
        } else if let Some(i) = self.hover {
            if !self.chrome.notice.visible()
                && self.hover_since.elapsed() >= Duration::from_millis(350)
                && !self.hidden()
            {
                let detail = i
                    .checked_sub(12)
                    .and_then(|k| self.target_tips.get(k))
                    .filter(|tip| !tip.is_empty());
                self.notice(detail.map_or(chrome::NAMES[i], String::as_str))?;
            }
        }
        Ok(())
    }
    fn down(&mut self, pt: P) -> io::Result<Option<Request>> {
        self.focus = None;
        if self.input.is_some() {
            self.commit_text(true);
            self.redraw()?;
            return Ok(None);
        }
        if !self.hidden() {
            let top = self.chrome.top_r;
            if top.has(pt) {
                for (i, r) in self.chrome.modes.iter().enumerate() {
                    let rect = r.scale(self.chrome.scale).offset(top.x, top.y);
                    if rect.has(pt) {
                        return Ok(self.switch(i, pt.0 > rect.right() - px(24, self.chrome.scale)));
                    }
                }
                return Ok(None);
            }
            let bar = self.chrome.toolbar;
            if self.style && self.chrome.popup_r.has(pt) {
                let pop = self.chrome.popup_r;
                let x = px(pt.0 - pop.x, 1. / bar.s) - 8;
                let y = px(pt.1 - pop.y, 1. / bar.s);
                if (0..240).contains(&x) {
                    if y >= 48 {
                        self.model.color = COLORS[x as usize / 30];
                    } else {
                        let choices = self.params();
                        self.model
                            .set_param(choices[x as usize * choices.len() / 240]);
                    }
                }
                return Ok(None);
            }
            if bar.r.has(pt) {
                return Ok(bar.hit(pt).and_then(|i| {
                    let right = bar.r.x + px(bar.buttons[i].right(), bar.s);
                    self.button(i, pt.0 >= right - px(24, bar.s))
                }));
            }
        }
        if self.edit && !self.view.has(pt) {
            return Ok(None);
        }
        self.style = false;
        self.mouse = pt;
        self.preselect();
        if self.model.mode == Mode::Full && self.model.locked.is_some_and(|r| !r.has(pt)) {
            self.model.locked = self.src.monitors.iter().find(|r| r.has(pt)).copied();
            self.dock_at = pt;
            return Ok(None);
        }
        let at = self.source(pt);
        let h = self.owner();
        let s = native::scale(h);
        if self
            .model
            .begin(at, s / self.ratio, native::key(kb::VK_MENU))
        {
            let (x, y) = native::client_point(h, pt);
            let rect = R::new(x, y, px(320, s), px(90, s)).clamp_to(native::client(h));
            self.input = Some((Edit::new(h, rect, "", true)?, at));
        } else {
            self.pressed = true;
            unsafe {
                kb::SetCapture(h);
            }
        }
        Ok(None)
    }
    fn keyboard(&mut self, k: u16) -> io::Result<Option<Request>> {
        let ctrl = native::ctrl();
        let shift = native::shift();
        if k == kb::VK_SHIFT {
            self.shift_tap = !self.model.dragging() && !ctrl;
            return Ok(None);
        }
        self.shift_tap = false;
        if ctrl && k == kb::VK_S {
            return Ok(Some(Request::Publish(Output::Save)));
        }
        if ctrl && k == kb::VK_T {
            return Ok(Some(Request::Publish(Output::Pin)));
        }
        if native::key(kb::VK_MENU) && (kb::VK_1..=kb::VK_3).contains(&k) {
            return Ok(self.switch((k - kb::VK_1) as usize, false));
        }
        if k == kb::VK_TAB {
            let start = if self.edit { 4 } else { 0 };
            let end = if self.model.locked.is_some() { 20 } else { 4 };
            if end > start {
                let i = self.focus.map_or(start, |i| {
                    start
                        + (i.saturating_sub(start) + if shift { end - start - 1 } else { 1 })
                            % (end - start)
                });
                self.focus = Some(i);
            }
            return Ok(None);
        }
        if let Some(i) = self.focus {
            if matches!(k, kb::VK_LEFT | kb::VK_RIGHT) {
                let (first, n) = if i < 4 { (0, 4) } else { (4, 16) };
                self.focus =
                    Some(first + (i - first + if k == kb::VK_LEFT { n - 1 } else { 1 }) % n);
                return Ok(None);
            }
            if matches!(k, kb::VK_RETURN | kb::VK_SPACE) {
                self.focus = None;
                return Ok(if i < 4 {
                    self.switch(i, false)
                } else {
                    self.button(i - 4, false)
                });
            }
        }
        match k {
            kb::VK_ESCAPE => {
                if self.model.cancel_drag() {
                    unsafe {
                        kb::ReleaseCapture();
                    }
                    self.pressed = false
                } else if self.style {
                    self.style = false
                } else {
                    return Ok(Some(Request::Cancel));
                }
            }
            kb::VK_RETURN => return Ok(Some(Request::Publish(Output::Finish))),
            kb::VK_F3 => return Ok(Some(Request::Publish(Output::Pin))),
            kb::VK_SPACE => {
                self.peek.get_or_insert_with(Instant::now);
            }
            kb::VK_C if ctrl => return Ok(Some(Request::Publish(Output::Copy))),
            kb::VK_C => {
                native::clipboard::text(self.owner(), &self.color().1)?;
                self.copied = Some(Instant::now());
                self.notice("色值已复制")?;
            }
            kb::VK_R if !self.edit => {
                if let Some(last) = self.model.last {
                    self.model.locked = Some(last);
                }
            }
            kb::VK_Z => self.model.undo(ctrl && shift),
            kb::VK_Y if ctrl => self.model.undo(true),
            kb::VK_DELETE => self.model.delete(),
            kb::VK_1..=kb::VK_4 if self.model.locked.is_some() => {
                return Ok(self.button([1, 3, 7, 6][(k - kb::VK_1) as usize], false))
            }
            _ => {
                let (dx, dy) = match k {
                    kb::VK_LEFT | kb::VK_A => (-1, 0),
                    kb::VK_RIGHT | kb::VK_D => (1, 0),
                    kb::VK_UP | kb::VK_W => (0, -1),
                    kb::VK_DOWN | kb::VK_S => (0, 1),
                    _ => return Ok(None),
                };
                if let Some(mut r) = self.model.locked {
                    if ctrl {
                        if shift {
                            r.x += dx;
                            r.y += dy;
                            r.w -= dx;
                            r.h -= dy
                        } else {
                            r.w += dx;
                            r.h += dy
                        }
                        if let Some(next) = r.intersect(self.src.bounds) {
                            self.model.locked = Some(next)
                        }
                    } else {
                        self.model.locked = Some(r.offset(dx, dy).clamp_to(self.src.bounds))
                    }
                } else {
                    self.mouse = (self.mouse.0 + dx, self.mouse.1 + dy);
                    self.preselect();
                    unsafe {
                        wm::SetPhysicalCursorPos(self.mouse.0, self.mouse.1);
                    }
                }
            }
        }
        Ok(None)
    }
    pub fn event(&mut self, m: &wm::MSG) -> io::Result<Option<Request>> {
        let pt = (m.pt.x, m.pt.y);
        if let Some((edit, _)) = &self.input {
            if edit.0 == m.hwnd {
                let k = m.wParam as u16;
                if m.message == wm::WM_KEYDOWN
                    && (k == kb::VK_ESCAPE || k == kb::VK_RETURN && native::ctrl())
                {
                    self.commit_text(k != kb::VK_ESCAPE);
                    self.redraw()?;
                } else {
                    unsafe {
                        wm::TranslateMessage(m);
                        wm::DispatchMessageW(m);
                    }
                }
                return Ok(None);
            }
        }
        let mut request = None;
        match m.message {
            native::CHANGED | native::CLOSE => return Ok(Some(Request::Cancel)),
            native::LOST => {
                if !self.owns(unsafe { wm::GetForegroundWindow() }) {
                    return Ok(Some(Request::Cancel));
                }
            }
            native::CAPTURE_LOST => {
                if !self.model.cancel_drag() {
                    return Ok(None);
                }
                self.pressed = false;
            }
            wm::WM_MOUSEMOVE => {
                self.mouse = pt;
                let s = native::scale(m.hwnd);
                let hover = self.chrome.toolbar.hit(pt);
                let changed = hover != self.hover;
                if changed {
                    self.hover = hover;
                    self.hover_since = Instant::now();
                    if self.copied.is_none() {
                        self.chrome.notice.hide();
                    }
                }
                if self.model.dragging() {
                    self.shift_tap = false;
                    self.model
                        .update(self.source(pt), s / self.ratio, native::shift());
                } else if let Some(r) = self.model.locked {
                    let kind = if hover.is_some() {
                        wm::IDC_HAND
                    } else {
                        match selection::handle(self.to_screen(r), pt, s) {
                            Some(0 | 2) => wm::IDC_SIZENWSE,
                            Some(1 | 3) => wm::IDC_SIZENESW,
                            Some(4 | 6) => wm::IDC_SIZENS,
                            Some(_) => wm::IDC_SIZEWE,
                            None if self.model.tool == 0 && self.to_screen(r).has(pt) => {
                                wm::IDC_SIZEALL
                            }
                            _ => wm::IDC_CROSS,
                        }
                    };
                    unsafe {
                        wm::SetCursor(wm::LoadCursorW(null_mut(), kind));
                    }
                    if changed {
                        self.paint_chrome()?
                    }
                    return Ok(None);
                } else {
                    unsafe {
                        wm::SetCursor(wm::LoadCursorW(null_mut(), wm::IDC_CROSS));
                    }
                    let old = self.model.hover;
                    self.preselect();
                    if self.model.hover == old {
                        self.hud()?;
                        return Ok(None);
                    }
                }
            }
            wm::WM_LBUTTONDOWN => request = self.down(pt)?,
            wm::WM_LBUTTONUP if self.pressed => {
                self.pressed = false;
                self.mouse = pt;
                self.dock_at = pt;
                self.model.update(
                    self.source(pt),
                    native::scale(m.hwnd) / self.ratio,
                    native::shift(),
                );
                self.model.finish();
                unsafe {
                    kb::ReleaseCapture();
                }
            }
            wm::WM_LBUTTONDBLCLK
                if self.model.locked.is_some_and(|r| self.to_screen(r).has(pt))
                    && !self.chrome.toolbar.r.has(pt)
                    && !self.chrome.top_r.has(pt) =>
            {
                request = Some(Request::Publish(Output::Finish))
            }
            wm::WM_RBUTTONUP => {
                if self.model.cancel_drag() {
                    unsafe {
                        kb::ReleaseCapture();
                    }
                    self.pressed = false
                } else if self.style {
                    self.style = false;
                } else if self.model.locked.is_some() && !self.edit {
                    self.model.locked = None;
                    self.model.tool = 0;
                    self.preselect();
                } else {
                    request = Some(Request::Cancel)
                }
            }
            wm::WM_MOUSEWHEEL if self.model.locked.is_none() && !self.chain.is_empty() => {
                self.wheel += (m.wParam >> 16) as i16 as i32;
                self.level = (self.level as i32 + self.wheel / 120)
                    .clamp(0, self.chain.len() as i32 - 1) as usize;
                self.wheel %= 120;
                self.model.hover = self.chain.get(self.level).copied();
            }
            wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => request = self.keyboard(m.wParam as u16)?,
            wm::WM_KEYUP if m.wParam as u16 == kb::VK_SHIFT && self.shift_tap => {
                self.rgb = !self.rgb;
                self.shift_tap = false;
            }
            wm::WM_KEYUP if m.wParam as u16 == kb::VK_SPACE => {
                if self.peek.is_some() && !self.hidden() && self.model.locked.is_none() {
                    self.model.locked = Some(
                        self.model
                            .hover
                            .unwrap_or_else(|| selection::span(self.mouse, self.mouse)),
                    );
                }
                self.peek = None;
            }
            native::REDRAW => {
                self.paint_canvas()?;
                return Ok(None);
            }
            _ => return Ok(None),
        }
        if request.is_none() {
            self.redraw()?;
        }
        Ok(request)
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            if self.pressed {
                kb::ReleaseCapture();
            }
        }
    }
}
