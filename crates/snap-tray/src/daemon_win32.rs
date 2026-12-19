//! Command mapping is independent of the Win32 window and message pump.
#[cfg(not(windows))]
use std::io;
#[cfg(not(windows))]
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    Quiet,
    Launcher,
    Settings,
}

#[cfg(not(windows))]
pub fn run_gui(path: &Path, cursor: Option<&Path>, _: Startup) -> io::Result<()> {
    run_daemon(path, cursor, None)
}

#[cfg(windows)]
pub(crate) use host::coordinate_cli;
#[cfg(windows)]
pub use host::{activate_studio, attach_parent_console, run_daemon, run_gui, show_error, AppIcon};
#[cfg(windows)]
mod resident;

#[cfg(windows)]
mod host {
    use super::{hotkey_binding, SnapError, Startup, EXIT, STUDIO};
    use crate::{
        native::{self, wide, Hidden},
        SnapMatrixConfig,
    };
    use std::{
        cell::{Cell, RefCell},
        io,
        os::windows::io::{FromRawHandle, OwnedHandle},
        path::Path,
        ptr::{null, null_mut},
        time::Duration,
    };
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::{
                GetLastError, ERROR_ALREADY_EXISTS, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT,
                WPARAM,
            },
            Graphics::Gdi::{CreateBitmap, DeleteObject},
            System::{
                Console::{
                    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
                    STD_OUTPUT_HANDLE,
                },
                LibraryLoader::GetModuleHandleW,
                Ole::{OleInitialize, OleUninitialize},
                RemoteDesktop as wts,
                Threading::{CreateMutexW, GetCurrentProcessId},
            },
            UI::{
                HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
                Input::KeyboardAndMouse as kb,
                Shell as shell,
                WindowsAndMessaging::{
                    self as wm, CreateIconIndirect, DestroyIcon, GetSystemMetrics, LoadIconW,
                    LoadImageW, HICON, ICONINFO, IMAGE_ICON, SM_CXSMICON,
                },
            },
        },
    };
    const TRAY: u32 = wm::WM_APP + 1;
    pub const MENU: u32 = wm::WM_APP + 2;
    pub const COMMAND: u32 = wm::WM_APP + 3;
    pub const READY: u32 = wm::WM_APP + 6;
    pub const LAUNCHER: usize = 10;
    pub const LOCK: u32 = wm::WM_APP + 7;
    pub const UNLOCK: u32 = wm::WM_APP + 10;
    const SUSPEND: u32 = wm::WM_APP + 8;
    const RESUME: u32 = wm::WM_APP + 9;
    const ACK: usize = 0x534d02;
    thread_local! {
        static CLI:RefCell<Option<(usize,Hidden)>>=const{RefCell::new(None)};
        static BUSY:Cell<bool>=const{Cell::new(false)};
        static TASKBAR:Cell<u32>=const{Cell::new(0)};
    }
    pub fn busy(value: bool) {
        BUSY.set(value)
    }
    pub fn suspended() -> bool {
        CLI.with(|v| v.borrow().is_some())
    }

    pub struct CliGuard(HWND);
    impl Drop for CliGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                native::post(self.0, RESUME, unsafe { GetCurrentProcessId() } as usize);
            }
        }
    }
    pub fn coordinate_cli() -> Result<CliGuard, SnapError> {
        unsafe {
            let h = wm::FindWindowW(w!("SnapMatrix.CursorPill"), null());
            if !h.is_null() {
                let mut ack = 0;
                if wm::SendMessageTimeoutW(
                    h,
                    SUSPEND,
                    GetCurrentProcessId() as usize,
                    0,
                    wm::SMTO_ABORTIFHUNG | wm::SMTO_BLOCK,
                    2000,
                    &mut ack,
                ) == 0
                    || ack != ACK
                {
                    return Err(SnapError::CaptureFailed(
                        "驻留程序忙，无法确认界面已隐藏".into(),
                    ));
                }
            }
            Ok(CliGuard(h))
        }
    }
    pub fn activate_studio() -> io::Result<bool> {
        activate(STUDIO)
    }
    fn activate(id: usize) -> io::Result<bool> {
        unsafe {
            let h = wm::FindWindowW(w!("SnapMatrix.CursorPill"), null());
            if h.is_null() {
                return Ok(false);
            }
            let mut pid = 0;
            wm::GetWindowThreadProcessId(h, &mut pid);
            wm::AllowSetForegroundWindow(pid);
            if wm::PostMessageW(h, COMMAND, id, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(true)
        }
    }
    fn claim(start: Startup) -> io::Result<Option<OwnedHandle>> {
        let h = unsafe { CreateMutexW(null(), 0, w!("Local\\SnapMatrix.Daemon.v1")) };
        let code = unsafe { GetLastError() };
        if h.is_null() {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let guard = unsafe { OwnedHandle::from_raw_handle(h) };
        if code != ERROR_ALREADY_EXISTS {
            return Ok(Some(guard));
        }
        if start == Startup::Quiet {
            return Ok(None);
        }
        for _ in 0..80 {
            if activate(if start == Startup::Settings {
                STUDIO
            } else {
                LAUNCHER
            })? {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(io::Error::other("已运行的 SnapMatrix 暂时无法响应。"))
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                TRAY => match lp as u32 {
                    wm::WM_LBUTTONUP | wm::WM_LBUTTONDBLCLK => {
                        native::post(hwnd, COMMAND, LAUNCHER)
                    }
                    wm::WM_RBUTTONUP | wm::WM_CONTEXTMENU => native::post(hwnd, MENU, 0),
                    _ => {}
                },
                wm::WM_CLOSE => native::post(hwnd, COMMAND, EXIT),
                wm::WM_WTSSESSION_CHANGE if wp == wm::WTS_SESSION_LOCK as usize => {
                    CLI.with(|v| {
                        if let Some((_, hidden)) = v.borrow_mut().as_mut() {
                            hidden.cancel_restore();
                        }
                    });
                    native::post(hwnd, LOCK, 0)
                }
                wm::WM_WTSSESSION_CHANGE if wp == wm::WTS_SESSION_UNLOCK as usize => {
                    native::post(hwnd, UNLOCK, 0)
                }
                wm::WM_DISPLAYCHANGE => native::post(hwnd, native::CHANGED, 0),
                wm::WM_THEMECHANGED | wm::WM_SETTINGCHANGE => native::post(hwnd, native::THEME, 0),
                SUSPEND if !BUSY.get() && !suspended() => {
                    BUSY.set(true);
                    let result = Hidden::begin();
                    BUSY.set(false);
                    if let Ok(hidden) = result {
                        CLI.with(|v| v.replace(Some((wp, hidden))));
                        wm::SetTimer(hwnd, 9, 60000, None);
                        return ACK as isize;
                    }
                }
                RESUME | wm::WM_TIMER if msg == RESUME || wp == 9 => {
                    if CLI.with(|v| {
                        v.borrow()
                            .as_ref()
                            .is_some_and(|(id, _)| msg == wm::WM_TIMER || *id == wp)
                    }) {
                        wm::KillTimer(hwnd, 9);
                        drop(CLI.with(RefCell::take));
                    }
                }
                _ if msg != 0 && msg == TASKBAR.get() => native::post(hwnd, READY, 0),
                _ => return wm::DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        0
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
            wm::MessageBoxW(
                null_mut(),
                wide(message).as_ptr(),
                w!("SnapMatrix"),
                wm::MB_OK | wm::MB_ICONERROR,
            );
        }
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

    #[derive(Clone, Copy)]
    struct Registered {
        key: (u32, u32),
        id: i32,
        row: usize,
    }
    pub struct Trial {
        hwnd: HWND,
        installed: Vec<Registered>,
        added: Vec<i32>,
        errors: Vec<(usize, String)>,
    }
    impl Drop for Trial {
        fn drop(&mut self) {
            for id in self.added.drain(..) {
                unsafe {
                    kb::UnregisterHotKey(self.hwnd, id);
                }
            }
        }
    }
    pub struct Tray {
        pub hwnd: HWND,
        icon: shell::NOTIFYICONDATAW,
        _app: AppIcon,
        _small: AppIcon,
        keys: Vec<Registered>,
        pub errors: Vec<(usize, String)>,
    }
    impl Tray {
        fn new() -> io::Result<Self> {
            unsafe {
                let app = AppIcon::load(false)?;
                let small = AppIcon::load(true)?;
                let instance = GetModuleHandleW(null());
                let name = w!("SnapMatrix.CursorPill");
                let class = wm::WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    hIcon: app.handle(),
                    lpszClassName: name,
                    ..Default::default()
                };
                if wm::RegisterClassW(&class) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let hwnd = wm::CreateWindowExW(
                    wm::WS_EX_TOOLWINDOW | wm::WS_EX_NOACTIVATE,
                    name,
                    w!("SnapMatrix"),
                    wm::WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                if hwnd.is_null() {
                    return Err(io::Error::last_os_error());
                }
                native::exclude(hwnd);
                wts::WTSRegisterSessionNotification(hwnd, 0);
                TASKBAR.set(wm::RegisterWindowMessageW(w!("TaskbarCreated")));
                let mut icon = shell::NOTIFYICONDATAW {
                    cbSize: size_of::<shell::NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uFlags: shell::NIF_ICON | shell::NIF_MESSAGE | shell::NIF_TIP,
                    uCallbackMessage: TRAY,
                    hIcon: small.handle(),
                    ..Default::default()
                };
                let label = wide("SnapMatrix");
                icon.szTip[..label.len()].copy_from_slice(&label);
                Ok(Self {
                    hwnd,
                    icon,
                    _app: app,
                    _small: small,
                    keys: vec![],
                    errors: vec![],
                })
            }
        }
        pub fn add(&self) {
            unsafe {
                shell::Shell_NotifyIconW(shell::NIM_ADD, &self.icon);
            }
        }
        pub fn tip(&mut self, label: &str) {
            self.icon.szTip = [0; 128];
            for (dst, ch) in self.icon.szTip[..127].iter_mut().zip(label.encode_utf16()) {
                *dst = ch
            }
            unsafe {
                shell::Shell_NotifyIconW(shell::NIM_MODIFY, &self.icon);
            }
        }
        pub fn lookup(&self, id: usize) -> Option<usize> {
            self.keys
                .iter()
                .find(|k| k.id as usize == id)
                .map(|k| k.row)
        }
        // Reuse already registered chords even when two rows swap. A dropped
        // trial rolls back only the newly acquired registrations.
        pub fn stage(&self, c: &SnapMatrixConfig, startup: bool) -> io::Result<Trial> {
            let mut trial = Trial {
                hwnd: self.hwnd,
                installed: vec![],
                added: vec![],
                errors: vec![],
            };
            for (row, b) in c.bindings.iter().enumerate() {
                let Some(label) = &b.key else { continue };
                let key = hotkey_binding(label).map_err(io::Error::other)?;
                let id = if let Some(old) = self.keys.iter().find(|k| k.key == key) {
                    old.id
                } else {
                    let id = (1..0xbfff)
                        .find(|&id| {
                            !self.keys.iter().any(|k| k.id == id) && !trial.added.contains(&id)
                        })
                        .ok_or_else(|| io::Error::other("快捷键过多"))?;
                    if key.1 == 0x7b
                        || unsafe { kb::RegisterHotKey(self.hwnd, id, key.0, key.1) } == 0
                    {
                        let reason = format!("{label} 已被占用");
                        if !startup && !self.errors.contains(&(row, reason.clone())) {
                            return Err(io::Error::other(reason));
                        }
                        trial.errors.push((row, reason));
                        continue;
                    }
                    trial.added.push(id);
                    id
                };
                trial.installed.push(Registered { row, key, id });
            }
            Ok(trial)
        }
        pub fn commit(&mut self, mut trial: Trial) {
            for k in &self.keys {
                if !trial.installed.iter().any(|new| new.id == k.id) {
                    unsafe {
                        kb::UnregisterHotKey(self.hwnd, k.id);
                    }
                }
            }
            self.keys = std::mem::take(&mut trial.installed);
            self.errors = std::mem::take(&mut trial.errors);
            trial.added.clear();
        }
    }
    impl Drop for Tray {
        fn drop(&mut self) {
            unsafe {
                for k in &self.keys {
                    kb::UnregisterHotKey(self.hwnd, k.id);
                }
                shell::Shell_NotifyIconW(shell::NIM_DELETE, &self.icon);
                wts::WTSUnRegisterSessionNotification(self.hwnd);
                wm::DestroyWindow(self.hwnd);
                wm::UnregisterClassW(w!("SnapMatrix.CursorPill"), GetModuleHandleW(null()));
            }
        }
    }
    pub fn run_gui(path: &Path, cursor: Option<&Path>, start: Startup) -> io::Result<()> {
        run(path, cursor, start, None)
    }
    pub fn run_daemon(path: &Path, cursor: Option<&Path>, max: Option<u32>) -> io::Result<()> {
        run(path, cursor, Startup::Quiet, max)
    }
    fn run(path: &Path, cursor: Option<&Path>, start: Startup, max: Option<u32>) -> io::Result<()> {
        let _guard = if max == Some(0) {
            None
        } else {
            let Some(guard) = claim(start)? else {
                return Ok(());
            };
            Some(guard)
        };
        unsafe {
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if OleInitialize(null()) < 0 {
                return Err(io::Error::other("无法初始化 OLE"));
            }
            let result =
                Tray::new().and_then(|tray| super::resident::run(tray, path, cursor, start, max));
            OleUninitialize();
            if !previous.is_null() {
                SetThreadDpiAwarenessContext(previous);
            }
            result
        }
    }

    #[test]
    fn hidden_pill_has_native_pixel_bounds_and_posts_all_four_commands() {
        let tray = Tray::new().unwrap();
        let hwnd = tray.hwnd;
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        unsafe {
            assert_ne!(wm::GetClientRect(hwnd, &mut rect), 0);
            assert_eq!((rect.right, rect.bottom), (0, 0));
            assert_eq!(wm::IsWindowVisible(hwnd), 0);
            let flags = wm::WS_EX_TOOLWINDOW | wm::WS_EX_NOACTIVATE;
            assert_eq!(
                wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32 & flags,
                flags
            );
            for (msg, lp, expected) in [
                (TRAY, wm::WM_LBUTTONUP, LAUNCHER),
                (TRAY, wm::WM_LBUTTONDBLCLK, LAUNCHER),
                (wm::WM_CLOSE, 0, EXIT),
            ] {
                wm::SendMessageW(hwnd, msg, 0, lp as isize);
                let mut command = wm::MSG::default();
                assert_ne!(
                    wm::PeekMessageW(&mut command, hwnd, COMMAND, COMMAND, wm::PM_REMOVE),
                    0
                );
                assert_eq!(command.wParam, expected);
                assert_eq!(wm::IsWindowVisible(hwnd), 0);
            }
            native::post(hwnd, COMMAND, STUDIO);
            let mut command = wm::MSG::default();
            assert_ne!(
                wm::PeekMessageW(&mut command, hwnd, COMMAND, COMMAND, wm::PM_REMOVE),
                0
            );
            assert_eq!(command.wParam, STUDIO);
            drop(tray);
            assert_eq!(wm::IsWindow(hwnd), 0);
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
