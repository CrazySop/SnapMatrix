//! Transient launcher and process-local, size-bounded history.
use crate::{
    native::{self, Button, Icon, Palette, Window, R},
    pipeline::gui::{Mode, Office},
    CursorController, SnapMatrixConfig,
};
use snap_capture::RgbaFrame;
use std::io;
use windows_sys::Win32::UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm};

pub struct Recent {
    thumb: RgbaFrame,
    original: Option<Vec<u8>>,
}
#[derive(Default)]
pub struct History(pub Vec<Recent>);
impl History {
    pub fn push(&mut self, frame: &RgbaFrame, png: Vec<u8>) -> io::Result<()> {
        let thumb = frame.downscale_to_max_edge(156).map_err(io::Error::other)?;
        self.0.insert(
            0,
            Recent {
                thumb,
                original: Some(png),
            },
        );
        self.0.truncate(6);
        let mut budget = 4 * 1024 * 1024;
        for item in &mut self.0 {
            if let Some(data) = &item.original {
                if data.len() > budget {
                    item.original = None;
                } else {
                    budget -= data.len()
                }
            }
        }
        Ok(())
    }
    pub fn frame(&self, i: usize) -> io::Result<RgbaFrame> {
        self.0
            .get(i)
            .and_then(|item| item.original.as_deref())
            .and_then(native::clipboard::png)
            .ok_or_else(|| io::Error::other("原图已超出缓存上限，仅可预览"))
    }
}
#[derive(Clone, Copy)]
pub enum Request {
    New(Mode, u32),
    Settings(usize),
    Toggle,
    Step(bool),
    History(usize, usize),
}
pub struct Launcher {
    pub window: Window,
    mode: Mode,
    delay: u32,
    focus: usize,
    hover: usize,
    down: usize,
    first: usize,
    excel: bool,
    expand: bool,
}
pub struct State<'a> {
    pub config: &'a SnapMatrixConfig,
    pub cursor: &'a CursorController,
    pub history: &'a History,
    pub office: Office,
    pub conflict: Option<&'a str>,
    pub theme: Palette,
}
pub fn progress(config: &SnapMatrixConfig, cursor: &CursorController, excel: bool) -> String {
    let Ok(profile) = config.session_layout() else {
        return String::new();
    };
    let c = cursor.snapshot_for_profile(&profile);
    if excel {
        format!(
            "Excel  {}  {}  {}/{}",
            c.excel_sheet_name,
            c.excel_cell_a1,
            c.excel_slot_in_sheet_1based,
            c.excel_max_per_sheet
        )
    } else {
        format!(
            "Word  第 {} 页   第 {}/{} 格",
            c.word_page_1based, c.word_slot_in_page_1based, c.word_slots_per_page
        )
    }
}
impl Launcher {
    pub fn new(state: &State) -> io::Result<Self> {
        let (_, work, s) = native::screen(native::cursor());
        let width = 640.min((native::px(work.w, 1. / s) - 24).max(360));
        let narrow = width < 600;
        let tiny = width < 420;
        let height = if state.config.ui.history { 188 } else { 122 }
            + if narrow { 52 } else { 0 }
            + if tiny && state.office.active() { 42 } else { 0 }
            + if state.conflict.is_some() { 34 } else { 0 };
        let window = Window::framed(false, width, height)?;
        Ok(Self {
            window,
            mode: Mode::Region,
            delay: 0,
            focus: 0,
            hover: 99,
            down: 99,
            first: 0,
            excel: false,
            expand: state.conflict.is_some(),
        })
    }
    pub fn needs_resize(&self, state: &State) -> bool {
        self.expand != state.conflict.is_some()
    }
    fn excel(&self, office: Office) -> bool {
        office.excel && (!office.word || self.excel)
    }
    fn layout_with_history(&self, state: &State) -> ([R; 16], i32) {
        let s = native::scale(self.window.hwnd);
        let w = native::px(native::client(self.window.hwnd).w, 1. / s).max(340);
        let mut a = [R::default(); 16];
        let narrow = w < 600;
        let tiny = w < 420;
        let y = if narrow { 122 } else { 70 };
        a[0] = R::new(16, 16, 136, 40);
        let (sx, top, seg_total) = if narrow {
            (16, 68, w - 32)
        } else {
            (164, 16, (w - 164 - 180).clamp(240, 294))
        };
        let gap = 6;
        let seg_w = (seg_total - 2 * gap) / 3;
        for i in 0..3 {
            a[i + 1] = R::new(sx + i as i32 * (seg_w + gap), top, seg_w, 40);
        }
        a[4] = R::new(w - 168, 16, 104, 40);
        a[5] = R::new(w - 56, 16, 40, 40);
        a[6] = R::new(16, y, 176, 34);
        if state.office.active() {
            let (ox, oy) = if tiny { (16, y + 42) } else { (204, y) };
            let bw = if w >= 560 { 112 } else { 80 };
            a[7] = R::new(ox, oy, (w - ox - bw - 28).max(80), 34);
            a[8] = R::new(w - bw - 16, oy, bw, 34);
        }
        let mut hy = y + 48 + if tiny && state.office.active() { 42 } else { 0 };
        if self.expand {
            a[9] = R::new(16, hy - 4, w - 32, 30);
            hy += 34;
        }
        for i in self.first..state.history.0.len() {
            let x = 16 + (i - self.first) as i32 * 102;
            if x + 92 <= w - 14 {
                a[10 + i] = R::new(x, hy, 92, 52);
            }
        }
        (a, hy)
    }
    fn layout(&self, state: &State) -> [R; 16] {
        self.layout_with_history(state).0
    }
    pub fn paint(&self, state: &State) -> io::Result<()> {
        let (a, history_y) = self.layout_with_history(state);
        let t = state.theme;
        let excel = self.excel(state.office);
        self.window.paint(t, native::scale(self.window.hwnd), |p| {
            let button = |i: usize, label: &str, icon, selected| {
                p.button(
                    a[i],
                    label,
                    icon,
                    Button {
                        selected,
                        primary: i == 0,
                        focus: i == self.focus,
                        hover: i == self.hover,
                        down: i == self.down,
                        ..Button::default()
                    },
                )
            };
            button(0, "新建捕获", Some(Icon::New), false);
            for (i, (label, icon, mode)) in [
                ("区域", Icon::Region, Mode::Region),
                ("窗口", Icon::Window, Mode::Window),
                ("全屏", Icon::Full, Mode::Full),
            ]
            .into_iter()
            .enumerate()
            {
                button(i + 1, label, Some(icon), self.mode == mode);
            }
            button(
                4,
                match self.delay {
                    0 => "无延时  ▾",
                    3 => "3 秒  ▾",
                    _ => "5 秒  ▾",
                },
                None,
                false,
            );
            button(5, "", Some(Icon::Settings), false);
            button(
                6,
                if state.office.active() {
                    "Office 连拍取证   开"
                } else {
                    "Office 连拍取证   关"
                },
                None,
                state.office.active(),
            );
            if state.office.active() {
                button(7, &progress(state.config, state.cursor, excel), None, false);
                button(8, if excel { "下一表" } else { "下一页" }, None, false);
            } else {
                let key = |action| {
                    state
                        .config
                        .bindings
                        .iter()
                        .find(|b| b.action == action)
                        .and_then(|b| b.key.as_deref())
                        .unwrap_or("—")
                };
                let hint = format!(
                    "{} 截图   ·   {} 贴图",
                    key(crate::config_store::Action::Capture),
                    key(crate::config_store::Action::Pin)
                );
                let hx = a[6].right() + 12;
                let hw = (a[5].right() - hx).max(80);
                p.right(
                    R::new(hx, a[6].y, hw, a[6].h),
                    &hint,
                    13,
                    t.secondary,
                );
            }
            if let Some(reason) = state.conflict {
                p.center(a[9], &format!("{reason}，点此改键"), 13, t.warning);
                if self.focus == 9 || self.hover == 9 {
                    p.border(a[9], 6, t.warning)
                }
            }
            if state.config.ui.history && state.history.0.is_empty() {
                let width = (a[5].right() - 16).max(120);
                let r = R::new(16, history_y, width, 52);
                p.fill(r, 6, t.surface);
                p.border(r, 6, t.divider);
                p.center(r, "完成截图后，可在这里再次复制或标注", 13, t.secondary);
            }
            for (i, item) in state.history.0.iter().enumerate() {
                let r = a[10 + i];
                if r.w == 0 {
                    continue;
                }
                p.fill(r, 6, t.surface);
                p.image(
                    r.inset(3).contain(item.thumb.width, item.thumb.height),
                    &item.thumb,
                    false,
                )?;
                p.border(
                    r,
                    6,
                    if self.focus == 10 + i || self.hover == 10 + i {
                        t.accent
                    } else {
                        t.stroke
                    },
                );
                if item.original.is_none() {
                    p.fill(r.inset(7), 4, t.surface);
                    p.center(r, "仅预览", 12, t.secondary);
                }
            }
            Ok(())
        })
    }
    pub fn event(&mut self, m: &wm::MSG, state: &State) -> io::Result<Option<Request>> {
        let hwnd = self.window.hwnd;
        let a = self.layout(state);
        let (x, y) = native::client_point(hwnd, (m.pt.x, m.pt.y));
        let s = native::scale(hwnd);
        let hit = a.iter().position(|r| r.scale(s).has((x, y))).unwrap_or(99);
        let mut fire = None;
        match m.message {
            native::CLOSE => {
                self.window.hide();
                return Ok(None);
            }
            wm::WM_MOUSEWHEEL if !state.history.0.is_empty() => {
                let available =
                    ((native::px(native::client(hwnd).w, 1. / s) - 20) / 90).max(1) as usize;
                self.first = self
                    .first
                    .saturating_add_signed(if ((m.wParam >> 16) as i16) < 0 { 1 } else { -1 })
                    .min(state.history.0.len().saturating_sub(available));
            }
            wm::WM_MOUSEMOVE => {
                native::watch_leave(hwnd);
                if self.hover == hit {
                    return Ok(None);
                }
                self.hover = hit;
            }
            native::LEAVE => self.hover = 99,
            wm::WM_LBUTTONDOWN => {
                self.down = hit;
                if hit < 16 {
                    self.focus = hit;
                }
            }
            wm::WM_LBUTTONUP => {
                if self.down == hit {
                    fire = Some(hit)
                }
                self.down = 99;
            }
            wm::WM_RBUTTONUP if (10..16).contains(&hit) => {
                let i = hit - 10;
                let menu = if state.history.0[i].original.is_none() {
                    5 * usize::from(native::menu(hwnd, &["移除"]) == 1)
                } else {
                    match native::menu(hwnd, &["复制", "另存为…", "贴图", "移除"]) {
                        4 => 5,
                        id => id,
                    }
                };
                if menu != 0 {
                    return Ok(Some(Request::History(i, menu)));
                }
            }
            wm::WM_KEYDOWN => match m.wParam as u16 {
                kb::VK_ESCAPE => {
                    self.window.hide();
                    return Ok(None);
                }
                kb::VK_OEM_COMMA if native::ctrl() => return Ok(Some(Request::Settings(0))),
                kb::VK_N if native::ctrl() => fire = Some(0),
                kb::VK_SPACE | kb::VK_RETURN => fire = Some(self.focus),
                kb::VK_DELETE if self.focus >= 10 => {
                    return Ok(Some(Request::History(self.focus - 10, 5)))
                }
                kb::VK_TAB | kb::VK_LEFT | kb::VK_RIGHT | kb::VK_UP | kb::VK_DOWN => {
                    let backwards = matches!(m.wParam as u16, kb::VK_LEFT | kb::VK_UP)
                        || (m.wParam as u16 == kb::VK_TAB && native::shift());
                    let count = 10 + state.history.0.len();
                    loop {
                        self.focus = (self.focus + if backwards { count - 1 } else { 1 }) % count;
                        if self.focus >= 10 || a[self.focus].w > 0 {
                            break;
                        }
                    }
                    if self.focus >= 10 && a[self.focus].w == 0 {
                        self.first = self.focus - 10;
                    }
                    if (1..=3).contains(&self.focus) && m.wParam as u16 != kb::VK_TAB {
                        fire = Some(self.focus)
                    }
                }
                _ => {}
            },
            _ => {}
        }
        let result = match fire {
            Some(0) => Some(Request::New(self.mode, self.delay)),
            Some(i @ 1..=3) => {
                self.mode = [Mode::Region, Mode::Window, Mode::Full][i - 1];
                None
            }
            Some(4) => {
                let i = native::menu(hwnd, &["无延时", "3 秒", "5 秒"]);
                if i > 0 {
                    self.delay = [0, 3, 5][i - 1]
                }
                None
            }
            Some(5) => Some(Request::Settings(0)),
            Some(6) => Some(Request::Toggle),
            Some(7) if state.office.word && state.office.excel => {
                self.excel = !self.excel;
                None
            }
            Some(7) => Some(Request::Settings(4)),
            Some(8) => Some(Request::Step(self.excel(state.office))),
            Some(9) => Some(Request::Settings(1)),
            Some(i @ 10..=15) => Some(Request::History(i - 10, 4)),
            _ => None,
        };
        self.paint(state)?;
        Ok(result)
    }
}

#[test]
fn bounded_history_never_substitutes_a_thumbnail() {
    let mut h = History::default();
    let f = RgbaFrame::new(1, 1, 96, 96, vec![0, 0, 0, 255]).unwrap();
    for _ in 0..7 {
        h.push(&f, vec![0; 1024 * 1024]).unwrap()
    }
    assert_eq!(h.0.len(), 6);
    assert_eq!(h.0.iter().filter(|v| v.original.is_some()).count(), 4);
    assert!(h.frame(5).is_err());
}
