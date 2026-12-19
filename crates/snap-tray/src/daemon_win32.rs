//! Command mapping is independent of the Win32 window and message pump.
use std::io;
use std::path::Path;

use snap_capture::parse_hotkey;
use snap_types::SnapError;

/// Normalized RegisterHotKey flags and virtual key, also available to headless tests.
pub fn hotkey_binding(binding: &str) -> Result<(u32, u32), SnapError> {
    #[cfg(windows)]
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::MOD_NOREPEAT;
    #[cfg(not(windows))]
    const MOD_NOREPEAT: u32 = 0x4000;
    let (mods, key) = parse_hotkey(binding)?;
    Ok((mods.bits() | MOD_NOREPEAT, key))
}

const ACTIONS: [&str; 5] = [
    "skip-word",
    "next-page",
    "skip-excel",
    "next-sheet",
    "reset",
];
const ACTIVE: usize = 1;
const PILL: usize = 2;
const STUDIO: usize = 3;
const EXIT: usize = 4;
const FIRST_ACTION: usize = 5;
const FIRST_PROFILE: usize = 100;
const WIDTH: i32 = 280;
const HEIGHT: i32 = 32;
const BUTTON_WIDTH: i32 = 27;
const BUTTON_START: i32 = WIDTH - 4 * BUTTON_WIDTH;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Capture(Option<usize>),
    TogglePill,
    OpenStudio,
    Step(&'static str),
    Exit,
}

pub fn menu_command(id: usize, profiles: usize) -> Option<Command> {
    match id {
        ACTIVE => Some(Command::Capture(None)),
        PILL => Some(Command::TogglePill),
        STUDIO => Some(Command::OpenStudio),
        EXIT => Some(Command::Exit),
        i if i >= FIRST_PROFILE && i - FIRST_PROFILE < profiles => {
            Some(Command::Capture(Some(i - FIRST_PROFILE)))
        }
        _ => ACTIONS
            .get(id.checked_sub(FIRST_ACTION)?)
            .copied()
            .map(Command::Step),
    }
}

pub fn pill_action(x: i32, y: i32) -> Option<&'static str> {
    if (BUTTON_START..WIDTH).contains(&x) && (0..HEIGHT).contains(&y) {
        Some(ACTIONS[((x - BUTTON_START) / BUTTON_WIDTH) as usize])
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn run_daemon(_: &Path, _: Option<&Path>, _: Option<u32>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "resident hotkeys require Windows",
    ))
}

#[cfg(windows)]
pub use native::{activate_studio, attach_parent_console, run_daemon, show_error, AppIcon};

#[cfg(windows)]
mod native {
    use std::mem::size_of;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    use windows_sys::core::w;
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT,
        POINT, RECT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateFontW, CreateRoundRectRgn, DeleteObject, DrawTextW,
        Ellipse, EndPaint, FillRect, GetStockObject, InvalidateRect, SelectObject, SetBkMode,
        SetDCBrushColor, SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY, DC_BRUSH, DEFAULT_CHARSET,
        DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, NULL_PEN,
        PAINTSTRUCT, TRANSPARENT,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetCapture, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextW,
        LoadCursorW, LoadIconW, LoadImageW, MessageBoxW, PostMessageW, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
        SetWindowTextW, ShowWindow, SystemParametersInfoW, TrackPopupMenu, TranslateMessage,
        UnregisterClassW, GWLP_USERDATA, HICON, ICONINFO, IDC_ARROW, IMAGE_ICON, MB_ICONERROR,
        MB_OK, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, SPI_GETWORKAREA,
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_ERASEBKGND, WM_HOTKEY,
        WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT,
        WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use super::{
        hotkey_binding, io, menu_command, pill_action, Command, Path, SnapError, ACTIONS, ACTIVE,
        BUTTON_START, BUTTON_WIDTH, EXIT, FIRST_ACTION, FIRST_PROFILE, HEIGHT, PILL, STUDIO, WIDTH,
    };
    use crate::studio_server::{open_browser, Session, SharedSession, StudioServer};
    use crate::{
        execute_capture_shot_with_options, format_pill_badge, SnapMatrixConfig, StudioHostManager,
    };

    const TRAY: u32 = WM_APP + 1;
    const MENU: u32 = WM_APP + 2;
    const COMMAND: u32 = WM_APP + 3;
    const REFRESH: u32 = WM_APP + 4;
    const STUDIO_DONE: u32 = WM_APP + 5;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub fn attach_parent_console() {
        unsafe {
            // AttachConsole can replace both handles. Never disturb a pipe, even
            // if only one stream was redirected by the caller.
            if [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].into_iter().all(|id| {
                let handle = GetStdHandle(id);
                handle.is_null() || handle == INVALID_HANDLE_VALUE
            }) {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    pub fn show_error(message: &str) {
        unsafe {
            MessageBoxW(
                null_mut(),
                wide(message).as_ptr(),
                w!("SnapMatrix"),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    pub fn activate_studio() -> io::Result<bool> {
        unsafe {
            let hwnd = FindWindowW(w!("SnapMatrix.CursorPill"), null());
            if hwnd.is_null() {
                return Ok(false);
            }
            if PostMessageW(hwnd, COMMAND, STUDIO, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(true)
    }

    fn claim_instance() -> io::Result<Option<OwnedHandle>> {
        let mutex = unsafe { CreateMutexW(null(), 0, w!("Local\\SnapMatrix.Daemon.v1")) };
        let status = unsafe { GetLastError() };
        if mutex.is_null() {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let guard = unsafe { OwnedHandle::from_raw_handle(mutex) };
        if status != ERROR_ALREADY_EXISTS {
            return Ok(Some(guard));
        }
        // A second double-click can arrive before the first CreateWindowExW.
        for _ in 0..80 {
            if activate_studio()? {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(io::Error::other(
            "已运行的 SnapMatrix 暂时无法响应，请稍后重试。",
        ))
    }

    pub struct AppIcon {
        handle: HICON,
        shared: bool,
    }

    impl AppIcon {
        pub fn load(small: bool) -> io::Result<Self> {
            unsafe {
                let instance = GetModuleHandleW(null());
                let size = if small {
                    GetSystemMetrics(SM_CXSMICON)
                } else {
                    32
                };
                let resource = std::ptr::without_provenance(1);
                let handle = if small {
                    LoadImageW(instance, resource, IMAGE_ICON, size, size, 0)
                } else {
                    LoadIconW(instance, resource)
                };
                if !handle.is_null() {
                    return Ok(Self {
                        handle,
                        shared: !small,
                    });
                }
                // No Windows SDK at build time. CreateIconIndirect copies both
                // bitmaps. HICON uses premultiplied BGRA, unlike the ICO file.
                let size = if small { 16 } else { 32 };
                let mut pixels = crate::icon::pixels(size);
                for px in pixels.chunks_exact_mut(4) {
                    let alpha = u16::from(px[3]);
                    for c in &mut px[..3] {
                        *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
                    }
                }
                let n = size as i32;
                let color = CreateBitmap(n, n, 1, 32, pixels.as_ptr().cast());
                if color.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mask = CreateBitmap(n, n, 1, 1, null());
                let handle = if mask.is_null() {
                    null_mut()
                } else {
                    CreateIconIndirect(&ICONINFO {
                        fIcon: 1,
                        hbmMask: mask,
                        hbmColor: color,
                        ..Default::default()
                    })
                };
                let error = io::Error::last_os_error();
                DeleteObject(color);
                DeleteObject(mask);
                if handle.is_null() {
                    return Err(error);
                }
                Ok(Self {
                    handle,
                    shared: false,
                })
            }
        }

        pub fn handle(&self) -> HICON {
            self.handle
        }
    }

    impl Drop for AppIcon {
        fn drop(&mut self) {
            if !self.shared {
                unsafe {
                    DestroyIcon(self.handle);
                }
            }
        }
    }

    fn paint(hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        // All drawing objects are selected only for this paint. Stock objects
        // belong to GDI; the font is ours and must be deselected before deletion.
        unsafe {
            let dc = BeginPaint(hwnd, &mut ps);
            if dc.is_null() {
                return;
            }
            let brush = GetStockObject(DC_BRUSH);
            let old_brush = SelectObject(dc, brush);
            let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
            SetDCBrushColor(dc, 0x002a170f); // COLORREF for #0F172A
            FillRect(
                dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: WIDTH,
                    bottom: HEIGHT,
                },
                brush,
            );
            SetDCBrushColor(dc, 0x0099d334);
            Ellipse(dc, 7, 13, 14, 20);
            let font = CreateFontW(
                -11,
                0,
                0,
                0,
                FW_MEDIUM as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00fcfaf8);
            let mut title = [0u16; 256];
            let len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
            let badge = String::from_utf16_lossy(&title[..len as usize]);
            let flags = DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER;
            let line = if badge.contains(" | ") {
                HEIGHT / 2
            } else {
                HEIGHT
            };
            for (row, text) in badge.splitn(2, " | ").enumerate() {
                let top = row as i32 * line;
                let mut area = RECT {
                    left: 18,
                    right: BUTTON_START - 2,
                    top,
                    bottom: top + line,
                };
                DrawTextW(
                    dc,
                    wide(text).as_ptr(),
                    -1,
                    &mut area,
                    flags | DT_END_ELLIPSIS,
                );
            }
            SetDCBrushColor(dc, 0x00553223);
            SetTextColor(dc, 0x00eee5a5);
            for (i, label) in ["+W", "Pg", "+X", "Sh"].iter().enumerate() {
                let left = BUTTON_START + i as i32 * BUTTON_WIDTH;
                FillRect(
                    dc,
                    &RECT {
                        left,
                        top: 7,
                        right: left + 1,
                        bottom: 25,
                    },
                    brush,
                );
                let mut area = RECT {
                    left,
                    top: 0,
                    right: left + BUTTON_WIDTH,
                    bottom: HEIGHT,
                };
                DrawTextW(dc, wide(label).as_ptr(), -1, &mut area, flags | DT_CENTER);
            }
            SelectObject(dc, old_font);
            DeleteObject(font);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            EndPaint(hwnd, &ps);
        }
    }

    fn point(lparam: LPARAM) -> (i32, i32) {
        (i32::from(lparam as i16), i32::from((lparam >> 16) as i16))
    }

    // Never borrow session state inside a reentrant Win32 callback. The outer
    // pump handles commands after popup tracking and paint callbacks return.
    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_ERASEBKGND => return 1,
                WM_PAINT => paint(hwnd),
                WM_LBUTTONDOWN => {
                    let (x, y) = point(lp);
                    if let Some(action) = pill_action(x, y) {
                        if let Some(idx) = ACTIONS.iter().position(|&name| name == action) {
                            PostMessageW(hwnd, COMMAND, FIRST_ACTION + idx, 0);
                        }
                    } else {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
                        SetCapture(hwnd);
                    }
                }
                WM_MOUSEMOVE if GetCapture() == hwnd => {
                    let (dx, dy) = point(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt) != 0 {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            pt.x - dx,
                            pt.y - dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                WM_LBUTTONUP if GetCapture() == hwnd => {
                    ReleaseCapture();
                }
                TRAY if matches!(lp as u32, WM_RBUTTONUP | WM_CONTEXTMENU) => {
                    PostMessageW(hwnd, MENU, 0, 0);
                }
                TRAY if lp as u32 == WM_LBUTTONDBLCLK => {
                    PostMessageW(hwnd, COMMAND, STUDIO, 0);
                }
                WM_RBUTTONUP => {
                    PostMessageW(hwnd, MENU, 0, 0);
                }
                WM_CLOSE => {
                    PostMessageW(hwnd, COMMAND, EXIT, 0);
                }
                _ => return DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        0
    }

    struct Tray {
        hwnd: HWND,
        instance: HINSTANCE,
        previous_dpi: DPI_AWARENESS_CONTEXT,
        icon: NOTIFYICONDATAW,
        _class_icon: AppIcon,
        _tray_icon: AppIcon,
        registered: Vec<i32>,
        visible: bool,
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.unregister();
            unsafe {
                if !self.hwnd.is_null() {
                    Shell_NotifyIconW(NIM_DELETE, &self.icon);
                    DestroyWindow(self.hwnd);
                }
                UnregisterClassW(w!("SnapMatrix.CursorPill"), self.instance);
                if !self.previous_dpi.is_null() {
                    SetThreadDpiAwarenessContext(self.previous_dpi);
                }
            }
        }
    }

    impl Tray {
        fn new() -> io::Result<Self> {
            unsafe {
                let instance = GetModuleHandleW(null());
                let class_icon = AppIcon::load(false)?;
                let tray_icon = AppIcon::load(true)?;
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    hIcon: class_icon.handle(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    lpszClassName: w!("SnapMatrix.CursorPill"),
                    ..Default::default()
                };
                if instance.is_null() || RegisterClassW(&class) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut tray = Self {
                    hwnd: null_mut(),
                    instance,
                    icon: NOTIFYICONDATAW::default(),
                    _class_icon: class_icon,
                    _tray_icon: tray_icon,
                    previous_dpi: SetThreadDpiAwarenessContext(
                        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                    ),
                    registered: Vec::new(),
                    visible: false,
                };
                let mut area = RECT::default();
                if SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    std::ptr::from_mut(&mut area).cast(),
                    0,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                tray.hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class.lpszClassName,
                    w!("SnapMatrix"),
                    WS_POPUP,
                    area.right - WIDTH - 16,
                    area.bottom - HEIGHT - 16,
                    WIDTH,
                    HEIGHT,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                if tray.hwnd.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let region = CreateRoundRectRgn(0, 0, WIDTH + 1, HEIGHT + 1, HEIGHT, HEIGHT);
                // SetWindowRgn takes ownership only on success.
                if !region.is_null() && SetWindowRgn(tray.hwnd, region, 0) == 0 {
                    DeleteObject(region);
                }
                let mut tip = [0; 128];
                let label = wide("SnapMatrix");
                tip[..label.len()].copy_from_slice(&label);
                tray.icon = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: tray.hwnd,
                    uID: 1,
                    uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                    uCallbackMessage: TRAY,
                    hIcon: tray._tray_icon.handle(),
                    szTip: tip,
                    ..Default::default()
                };
                Ok(tray)
            }
        }

        fn unregister(&mut self) {
            for id in self.registered.drain(..) {
                unsafe {
                    UnregisterHotKey(self.hwnd, id);
                }
            }
        }

        fn register(&mut self, config: &SnapMatrixConfig) -> io::Result<()> {
            self.unregister();
            for (idx, profile) in config.profiles.iter().enumerate() {
                let (mods, vk) = hotkey_binding(&profile.hotkey).map_err(io::Error::other)?;
                let id = i32::try_from(idx + 1)
                    .ok()
                    .filter(|&n| n <= 0xbfff)
                    .ok_or_else(|| io::Error::other("too many global hotkeys"))?;
                if unsafe { RegisterHotKey(self.hwnd, id, mods, vk) } == 0 {
                    eprintln!(
                        "Cannot register {} ({}): {}",
                        profile.hotkey,
                        profile.profile_id,
                        io::Error::last_os_error()
                    );
                    continue;
                }
                self.registered.push(id);
            }
            Ok(())
        }

        fn show(&mut self, visible: bool) {
            self.visible = visible;
            unsafe {
                ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }

        fn refresh(&self, session: &Session) -> io::Result<()> {
            let layout = session.config.session_layout().map_err(io::Error::other)?;
            let text = format_pill_badge(&session.cursor.snapshot_for_profile(&layout));
            unsafe {
                SetWindowTextW(self.hwnd, wide(&text).as_ptr());
                InvalidateRect(self.hwnd, null(), 0);
            }
            Ok(())
        }

        fn menu(&self, config: &SnapMatrixConfig) -> usize {
            unsafe {
                let menu = CreatePopupMenu();
                if menu.is_null() {
                    return 0;
                }
                let add = |id, label: &str| {
                    let flags = if id == PILL && self.visible {
                        MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    AppendMenuW(menu, flags, id, wide(label).as_ptr());
                };
                let separator = || {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                };
                add(ACTIVE, "Capture Active Profile");
                for (idx, p) in config.profiles.iter().enumerate() {
                    add(
                        FIRST_PROFILE + idx,
                        &format!("{}\t{}", p.profile_id.replace('&', "&&"), p.hotkey),
                    );
                }
                separator();
                add(PILL, "Show Cursor Pill");
                add(STUDIO, "Rule Studio...");
                separator();
                for (idx, label) in [
                    "Skip Word Slot",
                    "Force Next Word Page",
                    "Skip Excel Cell",
                    "Force Next Excel Sheet",
                    "Reset Sequence",
                ]
                .iter()
                .enumerate()
                {
                    add(FIRST_ACTION + idx, label);
                }
                separator();
                add(EXIT, "Exit Daemon");
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                let previous = GetForegroundWindow();
                SetForegroundWindow(self.hwnd);
                let id = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    self.hwnd,
                    null(),
                );
                PostMessageW(self.hwnd, WM_NULL, 0, 0);
                DestroyMenu(menu);
                if !previous.is_null() && GetForegroundWindow() == self.hwnd {
                    SetForegroundWindow(previous);
                }
                id as usize
            }
        }

        fn capture(&mut self, session: &mut Session, profile_id: &str) -> io::Result<()> {
            let profile = session
                .config
                .profile(profile_id)
                .map_err(io::Error::other)?;
            let visible = self.visible;
            if visible {
                self.show(false);
                unsafe {
                    DwmFlush();
                }
            }
            let before = session.cursor;
            let result = execute_capture_shot_with_options(
                &profile,
                &mut session.cursor,
                None,
                None,
                "",
                true,
                session.config.image_optimization.into(),
                true,
            );
            if visible {
                self.show(true);
            }
            if before != session.cursor {
                if let Some(path) = &session.cursor_path {
                    session.cursor.save(path)?;
                }
            }
            match result {
                Ok(shot) => println!("profile={profile_id} seq={}", shot.seq),
                Err(SnapError::CaptureFailed(reason)) if reason == "capture cancelled" => {}
                Err(e) => return Err(io::Error::other(e)),
            }
            Ok(())
        }
    }

    fn launch_studio(
        session: &SharedSession,
        host: &mut StudioHostManager,
        hwnd: HWND,
    ) -> io::Result<String> {
        // The listener posts only numeric notifications. It is joined before HWND destruction.
        let window = hwnd as usize;
        let server = StudioServer::with_session(
            session.clone(),
            0,
            Some(Box::new(move || unsafe {
                PostMessageW(window as HWND, REFRESH, 0, 0);
            })),
        )?;
        let url = server.url()?;
        server.start(host, move || unsafe {
            PostMessageW(window as HWND, STUDIO_DONE, 0, 0);
        })?;
        Ok(url)
    }

    pub fn run_daemon(
        path: &Path,
        cursor: Option<&Path>,
        max_events: Option<u32>,
    ) -> io::Result<()> {
        // Keep the handle alive until after the window and hotkeys are gone.
        let _instance = if max_events == Some(0) {
            None
        } else {
            let Some(guard) = claim_instance()? else {
                return Ok(());
            };
            Some(guard)
        };
        let shared = Session::load(path, cursor)?;
        let lock = || {
            shared
                .lock()
                .map_err(|_| io::Error::other("session unavailable"))
        };
        let mut config = lock()?.config.clone();
        let mut tray = Tray::new()?;
        if unsafe { Shell_NotifyIconW(NIM_ADD, &tray.icon) } == 0 {
            eprintln!("snapmatrix: taskbar tray area unavailable; hotkeys and pill remain active until TaskbarCreated");
        }
        let mut host = StudioHostManager::new(&config);
        let mut studio_url: Option<String> = None;
        tray.register(&config)?;
        tray.refresh(&*lock()?)?;
        tray.show(config.show_cursor_pill);
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        println!(
            "SnapMatrix ready, {} global hotkeys registered",
            tray.registered.len()
        );
        let mut events = 0u32;
        let mut msg = MSG::default();
        while max_events.is_none_or(|limit| events < limit) {
            match unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => break,
                _ => {}
            }
            let command = match msg.message {
                WM_HOTKEY => tray
                    .registered
                    .iter()
                    .find(|&&id| id as usize == msg.wParam)
                    .map(|&id| Command::Capture(Some(id as usize - 1))),
                COMMAND => menu_command(msg.wParam, config.profiles.len()),
                MENU => menu_command(tray.menu(&config), config.profiles.len()),
                STUDIO_DONE => {
                    studio_url = None;
                    if let Err(e) = host.unload() {
                        eprintln!("Studio: {e}");
                    }
                    continue;
                }
                REFRESH => {
                    let state = lock()?;
                    if config != state.config {
                        if config.show_cursor_pill != state.config.show_cursor_pill {
                            tray.show(state.config.show_cursor_pill);
                        }
                        if config.profiles.iter().map(|p| &p.hotkey).ne(state
                            .config
                            .profiles
                            .iter()
                            .map(|p| &p.hotkey))
                        {
                            tray.register(&state.config)?;
                        }
                        config = state.config.clone();
                    }
                    tray.refresh(&state)?;
                    continue;
                }
                n if n != 0 && n == taskbar_created => {
                    unsafe {
                        Shell_NotifyIconW(NIM_ADD, &tray.icon);
                    }
                    continue;
                }
                _ => {
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    continue;
                }
            };
            let Some(command) = command else { continue };
            events = events.saturating_add(1);
            let result = match command {
                Command::Exit => break,
                Command::TogglePill => {
                    tray.show(!tray.visible);
                    Ok(())
                }
                Command::Step(action) => lock()?.step(action),
                Command::Capture(index) => {
                    let id = index.map_or(&config.active_profile_id, |i| {
                        &config.profiles[i].profile_id
                    });
                    tray.capture(&mut *lock()?, id)
                }
                Command::OpenStudio => {
                    if let Some(url) = &studio_url {
                        open_browser(url)
                    } else {
                        launch_studio(&shared, &mut host, tray.hwnd).and_then(|url| {
                            let result = open_browser(&url);
                            if result.is_err() {
                                host.unload()?;
                            } else {
                                studio_url = Some(url);
                            }
                            result
                        })
                    }
                }
            };
            if let Err(e) = result {
                eprintln!("SnapMatrix: {e}");
            }
            tray.refresh(&*lock()?)?;
        }
        host.unload()
    }

    #[test]
    fn hidden_pill_has_native_pixel_bounds_and_posts_all_four_commands() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetClientRect, GetWindowLongW, IsWindow, IsWindowVisible, PeekMessageW, SendMessageW,
            GWL_EXSTYLE, PM_REMOVE,
        };
        let tray = Tray::new().unwrap();
        let hwnd = tray.hwnd;
        let mut rect = RECT::default();
        unsafe {
            assert_ne!(GetClientRect(hwnd, &mut rect), 0);
            assert_eq!((rect.right, rect.bottom), (280, 32));
            assert_eq!(IsWindowVisible(hwnd), 0);
            let flags = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            assert_eq!(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & flags, flags);
            for (i, x) in [185, 212, 239, 266].into_iter().enumerate() {
                SendMessageW(hwnd, WM_LBUTTONDOWN, 0, x | (16 << 16));
                let mut command = MSG::default();
                assert_ne!(
                    PeekMessageW(&mut command, hwnd, COMMAND, COMMAND, PM_REMOVE),
                    0
                );
                assert_eq!(command.wParam, FIRST_ACTION + i);
            }
            drop(tray);
            assert_eq!(IsWindow(hwnd), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_aliases_and_command_boundaries() {
        for (key, bits, vk) in [
            ("Ctrl+Shift+W", 6, 0x57),
            ("Alt+PrintScreen", 1, 0x2c),
            ("Win+0", 8, 0x30),
            ("F1", 0, 0x70),
            ("F12", 0, 0x7b),
        ] {
            let (mods, key) = hotkey_binding(key).unwrap();
            assert_eq!((mods, key), (bits | 0x4000, vk));
        }
        assert!(hotkey_binding("Ctrl+F0").is_err());
        assert_eq!(menu_command(0, 2), None);
        assert_eq!(
            menu_command(FIRST_PROFILE + 1, 2),
            Some(Command::Capture(Some(1)))
        );
        assert_eq!(menu_command(FIRST_PROFILE + 2, 2), None);
        assert_eq!(pill_action(BUTTON_START - 1, 0), None);
        for i in 0..4 {
            let action = pill_action(BUTTON_START + i * BUTTON_WIDTH, 31).unwrap();
            assert_eq!(
                menu_command(FIRST_ACTION + i as usize, 2),
                Some(Command::Step(action))
            );
        }
        assert_eq!(pill_action(279, 31), Some("next-sheet"));
        assert_eq!(pill_action(280, 31), None);
        assert_eq!(pill_action(279, 32), None);
    }
}
