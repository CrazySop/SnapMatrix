pub mod clipboard;
pub mod drag;
mod icons;
mod render;
mod theme;

pub use icons::Icon;
use render::Surface;
pub use render::{flatten, Button, Painter};
use snap_capture::ScreenRect;
use std::{
    cell::{Cell, RefCell},
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
pub use theme::{palette, Palette};
use windows_sys::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::{Dwm as dwm, Gdi as g},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Controls::Dialogs as dlg, HiDpi as dpi, Input::KeyboardAndMouse as kb,
            WindowsAndMessaging as wm,
        },
    },
};

pub type P = (i32, i32);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct R {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl R {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }
    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }
    pub fn center(self) -> P {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
    pub fn has(self, p: P) -> bool {
        (self.x..self.right()).contains(&p.0) && (self.y..self.bottom()).contains(&p.1)
    }
    pub fn inset(self, d: i32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2 * d, self.h - 2 * d)
    }
    pub fn offset(self, x: i32, y: i32) -> Self {
        Self::new(self.x + x, self.y + y, self.w, self.h)
    }
    pub fn intersect(self, b: Self) -> Option<Self> {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        let w = self.right().min(b.right()).saturating_sub(x);
        let h = self.bottom().min(b.bottom()).saturating_sub(y);
        (w > 0 && h > 0).then(|| Self::new(x, y, w, h))
    }
    pub fn clamp_to(self, b: Self) -> Self {
        Self::new(
            self.x.clamp(b.x, (b.right() - self.w).max(b.x)),
            self.y.clamp(b.y, (b.bottom() - self.h).max(b.y)),
            self.w,
            self.h,
        )
    }
    pub fn scale(self, s: f32) -> Self {
        let x = px(self.x, s);
        let y = px(self.y, s);
        Self::new(x, y, px(self.right(), s) - x, px(self.bottom(), s) - y)
    }
    pub fn contain(self, w: u32, h: u32) -> Self {
        let s = (self.w as f32 / w as f32).min(self.h as f32 / h as f32);
        let w = px(w as i32, s).max(1);
        let h = px(h as i32, s).max(1);
        Self::new(self.x + (self.w - w) / 2, self.y + (self.h - h) / 2, w, h)
    }
}
impl From<RECT> for R {
    fn from(r: RECT) -> Self {
        Self::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }
}
impl From<ScreenRect> for R {
    fn from(r: ScreenRect) -> Self {
        Self::new(r.x, r.y, r.width as i32, r.height as i32)
    }
}
impl From<R> for ScreenRect {
    fn from(r: R) -> Self {
        Self::new(r.x, r.y, r.w as u32, r.h as u32)
    }
}
pub fn px(d: i32, s: f32) -> i32 {
    (d as f32 * s).round() as i32
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn key(k: u16) -> bool {
    unsafe { kb::GetKeyState(k as i32) < 0 }
}
pub fn ctrl() -> bool {
    key(kb::VK_CONTROL)
}
pub fn shift() -> bool {
    key(kb::VK_SHIFT)
}
pub fn cursor() -> P {
    let mut p = POINT::default();
    unsafe {
        wm::GetPhysicalCursorPos(&mut p);
    }
    (p.x, p.y)
}
pub fn client_point(hwnd: HWND, p: P) -> P {
    let mut v = POINT { x: p.0, y: p.1 };
    unsafe {
        g::ScreenToClient(hwnd, &mut v);
    }
    (v.x, v.y)
}
pub fn screen(p: P) -> (R, R, f32) {
    unsafe {
        let mon = g::MonitorFromPoint(POINT { x: p.0, y: p.1 }, g::MONITOR_DEFAULTTONEAREST);
        let mut info = g::MONITORINFO {
            cbSize: size_of::<g::MONITORINFO>() as u32,
            ..Default::default()
        };
        g::GetMonitorInfoW(mon, &mut info);
        let mut dpi_x = 96;
        dpi::GetDpiForMonitor(mon, dpi::MDT_EFFECTIVE_DPI, &mut dpi_x, &mut 96);
        (
            info.rcMonitor.into(),
            info.rcWork.into(),
            dpi_x.max(96) as f32 / 96.,
        )
    }
}
pub fn client(hwnd: HWND) -> R {
    let mut r = RECT::default();
    unsafe {
        wm::GetClientRect(hwnd, &mut r);
    }
    r.into()
}
pub fn scale(hwnd: HWND) -> f32 {
    unsafe { dpi::GetDpiForWindow(hwnd).max(96) as f32 / 96. }
}
pub fn watch_leave(hwnd: HWND) {
    unsafe {
        kb::TrackMouseEvent(&mut kb::TRACKMOUSEEVENT {
            cbSize: size_of::<kb::TRACKMOUSEEVENT>() as u32,
            dwFlags: kb::TME_LEAVE,
            hwndTrack: hwnd,
            ..Default::default()
        });
    }
}
pub fn post(hwnd: HWND, msg: u32, w: usize) {
    unsafe {
        wm::PostMessageW(hwnd, msg, w, 0);
    }
}
pub const REDRAW: u32 = wm::WM_APP + 40;
pub const CLOSE: u32 = wm::WM_APP + 41;
pub const CHANGED: u32 = wm::WM_APP + 42;
pub const LOST: u32 = wm::WM_APP + 43;
pub const THEME: u32 = wm::WM_APP + 44;
pub const LEAVE: u32 = 0x02a3;
pub const EDIT_CHANGED: u32 = wm::WM_APP + 46;
pub const CAPTURE_LOST: u32 = wm::WM_APP + 45;
pub fn exclude(hwnd: HWND) {
    unsafe {
        wm::SetWindowDisplayAffinity(hwnd, wm::WDA_EXCLUDEFROMCAPTURE);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            wm::WM_NCCREATE => {
                exclude(hwnd);
                return wm::DefWindowProcW(hwnd, msg, wp, lp);
            }
            wm::WM_ERASEBKGND => return 1,
            wm::WM_PAINT => {
                let mut ps = g::PAINTSTRUCT::default();
                g::BeginPaint(hwnd, &mut ps);
                g::EndPaint(hwnd, &ps);
                if wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32 & wm::WS_EX_LAYERED == 0 {
                    post(hwnd, REDRAW, 0);
                }
            }
            wm::WM_CLOSE => post(hwnd, CLOSE, 0),
            wm::WM_SIZE
                if wp as u32 == wm::SIZE_MINIMIZED
                    && wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32 & wm::WS_THICKFRAME == 0 =>
            {
                wm::ShowWindow(hwnd, wm::SW_HIDE);
                post(hwnd, CLOSE, 0);
            }
            wm::WM_SIZE => post(hwnd, REDRAW, 0),
            wm::WM_DPICHANGED => {
                if wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32 & wm::WS_CAPTION != 0 {
                    let r = R::from(*(lp as *const RECT));
                    wm::SetWindowPos(
                        hwnd,
                        null_mut(),
                        r.x,
                        r.y,
                        r.w,
                        r.h,
                        wm::SWP_NOACTIVATE | wm::SWP_NOZORDER,
                    );
                }
                post(hwnd, REDRAW, 0);
            }
            wm::WM_COMMAND if (wp >> 16) as u32 == wm::EN_CHANGE => post(hwnd, EDIT_CHANGED, 0),
            wm::WM_DISPLAYCHANGE => post(hwnd, CHANGED, 0),
            wm::WM_ACTIVATEAPP if wp == 0 => post(hwnd, LOST, 0),
            wm::WM_CAPTURECHANGED => post(hwnd, CAPTURE_LOST, 0),
            wm::WM_THEMECHANGED | wm::WM_SETTINGCHANGE => post(hwnd, THEME, 0),
            _ => return wm::DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

// The Wave-A backend may fall back from PrintWindow to screen pixels without
// identifying which path won. Reject even a possible occlusion on that path.
pub fn unobstructed(target: HWND, bounds: R) -> bool {
    struct Probe {
        hwnd: HWND,
        bounds: R,
        found: bool,
    }
    unsafe extern "system" fn visit(h: HWND, data: LPARAM) -> i32 {
        unsafe {
            let probe = &mut *(data as *mut Probe);
            if h == probe.hwnd {
                probe.found = wm::IsWindowVisible(h) != 0 && wm::IsIconic(h) == 0;
                return 0;
            }
            if wm::IsWindowVisible(h) == 0 || wm::IsIconic(h) != 0 {
                return 1;
            }
            let mut rect = RECT::default();
            if wm::GetWindowRect(h, &mut rect) == 0 {
                return 0;
            }
            if probe.bounds.intersect(rect.into()).is_none() {
                return 1;
            }
            let mut cloaked = 0u32;
            dwm::DwmGetWindowAttribute(
                h,
                dwm::DWMWA_CLOAKED as u32,
                std::ptr::from_mut(&mut cloaked).cast(),
                4,
            );
            i32::from(cloaked != 0)
        }
    }
    let mut probe = Probe {
        hwnd: target,
        bounds,
        found: false,
    };
    unsafe {
        wm::EnumWindows(Some(visit), std::ptr::from_mut(&mut probe) as isize);
    }
    probe.found
}

pub struct Window {
    pub hwnd: HWND,
    surface: RefCell<Option<Surface>>,
    layer: bool,
    title_dark: Cell<Option<bool>>,
}
impl Drop for Window {
    fn drop(&mut self) {
        self.surface.take();
        unsafe {
            wm::DestroyWindow(self.hwnd);
        }
    }
}
impl Window {
    fn create(class: PCWSTR, title: &str, ex: u32, style: u32, r: R) -> io::Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let wc = wm::WNDCLASSW {
                style: wm::CS_DBLCLKS,
                hInstance: instance,
                lpfnWndProc: Some(proc),
                lpszClassName: class,
                hCursor: wm::LoadCursorW(null_mut(), wm::IDC_ARROW),
                hIcon: wm::LoadIconW(instance, std::ptr::without_provenance(1)),
                ..Default::default()
            };
            if wm::RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(io::Error::last_os_error());
            }
            let hwnd = wm::CreateWindowExW(
                ex,
                class,
                wide(title).as_ptr(),
                style,
                r.x,
                r.y,
                r.w,
                r.h,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            exclude(hwnd);
            let corner = if style & wm::WS_CAPTION != 0 {
                dwm::DWMWCP_ROUND
            } else {
                dwm::DWMWCP_DONOTROUND
            };
            dwm::DwmSetWindowAttribute(
                hwnd,
                dwm::DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner as *const i32).cast(),
                4,
            );
            Ok(Self {
                hwnd,
                surface: RefCell::default(),
                layer: ex & wm::WS_EX_LAYERED != 0,
                title_dark: Cell::new((style & wm::WS_CAPTION != 0).then_some(false)),
            })
        }
    }
    pub fn framed(settings: bool, width: i32, height: i32) -> io::Result<Self> {
        let (_, area, s) = screen(cursor());
        let (class, title, style) = if settings {
            (
                w!("SnapMatrix.Settings"),
                "SnapMatrix 设置",
                wm::WS_OVERLAPPEDWINDOW,
            )
        } else {
            (
                w!("SnapMatrix.Launcher"),
                "SnapMatrix",
                wm::WS_CAPTION | wm::WS_SYSMENU | wm::WS_MINIMIZEBOX,
            )
        };
        let want_cw = px(width, s);
        let want_ch = px(height, s);
        let mut outer = RECT {
            right: want_cw,
            bottom: want_ch,
            ..Default::default()
        };
        unsafe {
            dpi::AdjustWindowRectExForDpi(&mut outer, style, 0, 0, px(96, s) as u32);
        }
        let mut w = (outer.right - outer.left).min(area.w);
        let mut h = (outer.bottom - outer.top).min(area.h);
        let win = Self::create(
            class,
            title,
            0,
            style | wm::WS_CLIPCHILDREN,
            R::new(
                area.x + (area.w - w) / 2,
                area.y + (area.h - h) / if settings { 2 } else { 3 },
                w,
                h,
            ),
        )?;
        // Guarantee exact client pixel area despite DWM DPI border rounding.
        let actual = client(win.hwnd);
        let dw = (want_cw - actual.w).max(0);
        let dh = (want_ch - actual.h).max(0);
        if (dw > 0 || dh > 0) && w + dw <= area.w && h + dh <= area.h {
            w += dw;
            h += dh;
            unsafe {
                wm::SetWindowPos(
                    win.hwnd,
                    null_mut(),
                    area.x + (area.w - w) / 2,
                    area.y + (area.h - h) / if settings { 2 } else { 3 },
                    w,
                    h,
                    wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
                );
            }
        }
        Ok(win)
    }
    pub fn canvas(r: R) -> io::Result<Self> {
        Self::create(
            w!("SnapMatrix.Canvas"),
            "SnapMatrix 捕获",
            wm::WS_EX_TOPMOST | wm::WS_EX_TOOLWINDOW,
            wm::WS_POPUP | wm::WS_CLIPCHILDREN,
            r,
        )
    }
    pub fn floating(class: PCWSTR, pass: bool) -> io::Result<Self> {
        Self::create(
            class,
            "SnapMatrix",
            wm::WS_EX_TOPMOST
                | wm::WS_EX_TOOLWINDOW
                | wm::WS_EX_LAYERED
                | if pass {
                    wm::WS_EX_TRANSPARENT | wm::WS_EX_NOACTIVATE
                } else {
                    0
                },
            wm::WS_POPUP,
            R::default(),
        )
    }
    pub fn show(&self, focus: bool) {
        unsafe {
            if focus {
                wm::ShowWindow(
                    self.hwnd,
                    if wm::IsIconic(self.hwnd) != 0 {
                        wm::SW_RESTORE
                    } else {
                        wm::SW_SHOW
                    },
                );
                wm::SetForegroundWindow(self.hwnd);
                kb::SetFocus(self.hwnd);
            } else if !self.visible() {
                wm::ShowWindow(self.hwnd, wm::SW_SHOWNOACTIVATE);
            }
        }
    }
    pub fn visible(&self) -> bool {
        unsafe { wm::IsWindowVisible(self.hwnd) != 0 }
    }
    pub fn hide(&self) {
        unsafe {
            wm::ShowWindow(self.hwnd, wm::SW_HIDE);
        }
        self.surface.take();
    }
    fn render(
        &self,
        r: R,
        t: Palette,
        s: f32,
        pad: i32,
        alpha: u8,
        draw: impl Fn(&mut Painter) -> io::Result<()>,
    ) -> io::Result<()> {
        let size = (r.w + 2 * pad, r.h + 2 * pad);
        if size.0 <= 0 || size.1 <= 0 {
            return Ok(());
        }
        let mut slot = self.surface.borrow_mut();
        for software in [false, true] {
            let res = (|| {
                if slot.as_ref().is_none_or(|rt| !rt.fits(size)) {
                    *slot = Some(Surface::new(self.hwnd, size, self.layer, software)?);
                }
                let rt = slot.as_ref().unwrap();
                rt.draw(t, s, (pad, pad), &draw)?;
                rt.present(self.hwnd, (r.x - pad, r.y - pad), alpha)
            })();
            if res.is_ok() {
                return res;
            }
            *slot = None;
            if software {
                return res;
            }
        }
        unreachable!()
    }
    pub fn paint(
        &self,
        t: Palette,
        s: f32,
        draw: impl Fn(&mut Painter) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.title_dark.get().is_some_and(|dark| dark != t.dark) {
            let dark = i32::from(t.dark);
            unsafe {
                dwm::DwmSetWindowAttribute(
                    self.hwnd,
                    dwm::DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    (&dark as *const i32).cast(),
                    4,
                );
            }
            self.title_dark.set(Some(t.dark));
        }
        self.render(client(self.hwnd), t, s, 0, 255, draw)
    }
    pub fn layer(
        &self,
        r: R,
        t: Palette,
        s: f32,
        large: bool,
        alpha: u8,
        draw: impl Fn(&mut Painter) -> io::Result<()>,
    ) -> io::Result<()> {
        self.render(
            r,
            t,
            s,
            px(if large { 30 } else { 18 }, s),
            if t.contrast { 255 } else { alpha },
            draw,
        )?;
        self.show(false);
        Ok(())
    }
}
pub fn menu(hwnd: HWND, labels: &[&str]) -> usize {
    unsafe {
        let m = wm::CreatePopupMenu();
        if m.is_null() {
            return 0;
        }
        for (i, label) in labels.iter().enumerate() {
            wm::AppendMenuW(m, wm::MF_STRING, i + 1, wide(label).as_ptr());
        }
        let id = track(hwnd, m);
        wm::DestroyMenu(m);
        id
    }
}
pub fn track(hwnd: HWND, m: wm::HMENU) -> usize {
    let (x, y) = cursor();
    unsafe {
        wm::SetForegroundWindow(hwnd);
        let result = wm::TrackPopupMenu(
            m,
            wm::TPM_RIGHTBUTTON | wm::TPM_RETURNCMD,
            x,
            y,
            0,
            hwnd,
            null(),
        );
        post(hwnd, wm::WM_NULL, 0);
        result as usize
    }
}
pub fn choose(hwnd: HWND, ext: &str, path: &Path) -> io::Result<Option<PathBuf>> {
    let mut buf = vec![0u16; 32768];
    let name = wide(&path.file_name().unwrap_or_default().to_string_lossy());
    let n = name.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&name[..n]);
    let dir = wide(&path.parent().unwrap_or(Path::new("")).to_string_lossy());
    let filter = wide(&format!("{ext} (*.{ext})\0*.{ext}\0"));
    let suffix = wide(ext);
    let mut ofn = dlg::OPENFILENAMEW {
        lStructSize: size_of::<dlg::OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrInitialDir: dir.as_ptr(),
        lpstrFilter: filter.as_ptr(),
        lpstrDefExt: suffix.as_ptr(),
        Flags: dlg::OFN_NOCHANGEDIR
            | dlg::OFN_PATHMUSTEXIST
            | dlg::OFN_EXPLORER
            | if ext == "png" {
                dlg::OFN_OVERWRITEPROMPT
            } else {
                0
            },
        ..Default::default()
    };
    unsafe {
        if dlg::GetSaveFileNameW(&mut ofn) == 0 {
            let code = dlg::CommDlgExtendedError();
            return if code == 0 {
                Ok(None)
            } else {
                Err(io::Error::other(format!("文件选择失败 {code}")))
            };
        }
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]));
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
    {
        return Err(io::Error::other(format!("请选择 .{ext} 文件")));
    }
    Ok(Some(path))
}
pub fn save_as(hwnd: HWND, frame: &snap_capture::RgbaFrame, dir: &Path) -> io::Result<bool> {
    let Some(file) = choose(hwnd, "png", &dir.join("SnapMatrix.png"))? else {
        return Ok(false);
    };
    let png = snap_capture::encode_png_bytes(frame).map_err(io::Error::other)?;
    crate::config_store::write_atomic(&file, &png)?;
    Ok(true)
}

pub struct Edit(pub HWND, g::HFONT);
impl Edit {
    pub fn new(owner: HWND, r: R, initial: &str, multi: bool) -> io::Result<Self> {
        unsafe {
            let h = wm::CreateWindowExW(
                wm::WS_EX_CLIENTEDGE,
                w!("EDIT"),
                wide(initial).as_ptr(),
                wm::WS_CHILD
                    | wm::WS_VISIBLE
                    | wm::WS_TABSTOP
                    | if multi {
                        (wm::ES_MULTILINE | wm::ES_AUTOVSCROLL | wm::ES_WANTRETURN) as u32
                    } else {
                        wm::ES_AUTOHSCROLL as u32
                    },
                r.x,
                r.y,
                r.w,
                r.h,
                owner,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let s = scale(owner);
            let font = g::CreateFontW(
                -px(14, s),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w!("Microsoft YaHei UI"),
            );
            let use_font = if font.is_null() {
                g::GetStockObject(g::DEFAULT_GUI_FONT)
            } else {
                font
            };
            wm::SendMessageW(h, wm::WM_SETFONT, use_font as usize, 1);
            wm::SendMessageW(h, 0xb1, 0, -1);
            kb::SetFocus(h);
            Ok(Self(h, font))
        }
    }
    pub fn value(&self) -> String {
        unsafe {
            let mut buf = vec![0; wm::GetWindowTextLengthW(self.0) as usize + 1];
            let n = wm::GetWindowTextW(self.0, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
}
impl Drop for Edit {
    fn drop(&mut self) {
        unsafe {
            wm::DestroyWindow(self.0);
            if !self.1.is_null() {
                g::DeleteObject(self.1);
            }
        }
    }
}

// Snapshot actual top-level visibility, including owned popup windows, before DWM synchronization.
pub struct Hidden(Vec<HWND>);
impl Hidden {
    pub fn begin() -> io::Result<Self> {
        unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> i32 {
            unsafe {
                if wm::IsWindowVisible(h) != 0 {
                    (*(lp as *mut Vec<HWND>)).push(h);
                }
            }
            1
        }
        unsafe {
            let mut list = Vec::new();
            wm::EnumThreadWindows(
                GetCurrentThreadId(),
                Some(collect),
                std::ptr::from_mut(&mut list) as isize,
            );
            let hidden = Self(list);
            for &h in &hidden.0 {
                wm::ShowWindow(h, wm::SW_HIDE);
            }
            if hidden.0.iter().any(|&h| wm::IsWindowVisible(h) != 0) || dwm::DwmFlush() < 0 {
                return Err(io::Error::other("无法确认截图界面已隐藏，请重试"));
            }
            Ok(hidden)
        }
    }
    pub fn cancel_restore(&mut self) {
        self.0.clear();
    }
    pub fn forget(&mut self, h: HWND) {
        self.0.retain(|v| *v != h)
    }
}
impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            for &h in self.0.iter().rev() {
                if wm::IsWindow(h) != 0 {
                    wm::ShowWindow(h, wm::SW_SHOWNOACTIVATE);
                }
            }
        }
    }
}
