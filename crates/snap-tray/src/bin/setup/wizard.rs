use std::io;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use snap_tray::daemon_win32::AppIcon;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
    InvalidateRect, SelectObject, SetBkMode, SetDCBrushColor, SetTextColor, UpdateWindow,
    CLEARTYPE_QUALITY, DC_BRUSH, DEFAULT_CHARSET, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    FW_NORMAL, FW_SEMIBOLD, HDC, HFONT, PAINTSTRUCT, TRANSPARENT, WHITE_BRUSH,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{BST_CHECKED, EM_SETMARGINS};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, DrawIconEx, GetClassLongPtrW,
    GetDlgItem, GetMessageW, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW, LoadCursorW,
    MessageBoxW, MoveWindow, PostMessageW, RegisterClassW, SendMessageW, SetWindowPos,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, UnregisterClassW,
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, DI_NORMAL, EC_LEFTMARGIN,
    ES_AUTOHSCROLL, GCLP_HICON, HICON, IDCANCEL, IDC_ARROW, IDOK, MB_ICONERROR, MB_ICONINFORMATION,
    MB_OK, MSG, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNORMAL, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_PAINT, WM_SETFONT, WNDCLASSW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use super::{from_wide, install_to_dir, shortcuts::Apartment, wide, Options, Payload};

const WIDTH: i32 = 540;
const HEIGHT: i32 = 400;
const ACTION: u32 = WM_APP + 1;
const RESCALE: u32 = WM_APP + 2;
const DIR: i32 = 100;
const BROWSE: i32 = 101;
const DESKTOP: i32 = 102;
const MENU: i32 = 103;
const STARTUP: i32 = 104;
const LAUNCH: i32 = 105;
const STATUS: i32 = 106;
const CHECK: u32 = BS_AUTOCHECKBOX as u32;

struct Control(i32, &'static str, &'static str, u32, [i32; 4]);

const CONTROLS: &[Control] = &[
    Control(107, "STATIC", "安装位置", 0, [28, 106, 480, 21]),
    Control(DIR, "EDIT", "", ES_AUTOHSCROLL as u32, [28, 132, 388, 28]),
    Control(BROWSE, "BUTTON", "浏览...", 0, [426, 131, 86, 30]),
    Control(
        DESKTOP,
        "BUTTON",
        "创建桌面快捷方式",
        CHECK,
        [28, 178, 482, 24],
    ),
    Control(
        MENU,
        "BUTTON",
        "创建开始菜单快捷方式 (含 SnapMatrix 设置)",
        CHECK,
        [28, 208, 482, 24],
    ),
    Control(
        STARTUP,
        "BUTTON",
        "登录后在后台启用截图快捷键",
        CHECK,
        [28, 238, 482, 24],
    ),
    Control(
        LAUNCH,
        "BUTTON",
        "安装完成后打开 SnapMatrix 主窗",
        CHECK,
        [28, 268, 482, 24],
    ),
    Control(STATUS, "STATIC", "仅为当前用户安装", 0, [28, 304, 484, 22]),
    Control(
        IDOK,
        "BUTTON",
        "立即安装",
        BS_DEFPUSHBUTTON as u32,
        [302, 350, 112, 32],
    ),
    Control(IDCANCEL, "BUTTON", "取消", 0, [424, 350, 88, 32]),
];

fn px(n: i32, dpi: u32) -> i32 {
    (n * dpi as i32 + 48) / 96
}

fn font(size: i32, weight: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            CLEARTYPE_QUALITY.into(),
            0,
            w!("Segoe UI"),
        )
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let scale = |n| px(n, GetDpiForWindow(hwnd));
        let fill = |top, bottom, color| {
            let area = RECT {
                left: 0,
                top: scale(top),
                right: scale(WIDTH),
                bottom: scale(bottom),
            };
            SetDCBrushColor(dc, color);
            FillRect(dc, &area, GetStockObject(DC_BRUSH));
        };
        fill(0, 88, 0x002a170f);
        fill(336, 337, 0x00f0e8e2);
        fill(337, HEIGHT, 0x00fcfaf8);
        let icon = GetClassLongPtrW(hwnd, GCLP_HICON) as HICON;
        DrawIconEx(
            dc,
            scale(22),
            scale(20),
            icon,
            scale(48),
            scale(48),
            0,
            null_mut(),
            DI_NORMAL,
        );
        SetBkMode(dc, TRANSPARENT as i32);
        for (text, top, bottom, height, weight, color) in [
            ("安装 SnapMatrix", 12, 48, 25, FW_SEMIBOLD, 0x00ffffff),
            (
                "Ctrl+Alt+A 截图，Ctrl+Alt+T 贴图，可选 Word 和 Excel 连拍取证",
                47,
                73,
                14,
                FW_NORMAL,
                0x00e1d5cb,
            ),
        ] {
            let mut rect = RECT {
                left: scale(84),
                right: scale(520),
                top: scale(top),
                bottom: scale(bottom),
            };
            let face = font(scale(height), weight);
            let old = SelectObject(dc, face);
            SetTextColor(dc, color);
            DrawTextW(
                dc,
                wide(text).as_ptr(),
                -1,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            DeleteObject(face);
        }
        EndPaint(hwnd, &ps);
    }
}

// Queue work for the outer loop. Shell dialogs and message boxes pump messages
// themselves and must never re-enter the install engine.
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => paint(hwnd),
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let dc = wp as HDC;
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(
                    dc,
                    if lp as HWND == GetDlgItem(hwnd, STATUS) {
                        0x00695547
                    } else {
                        0x002a170f
                    },
                );
                return GetStockObject(WHITE_BRUSH) as LRESULT;
            }
            WM_DPICHANGED => {
                let bounds = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PostMessageW(hwnd, RESCALE, 0, 0);
            }
            WM_COMMAND if wp >> 16 == 0 => {
                PostMessageW(hwnd, ACTION, wp, 0);
            }
            WM_CLOSE => {
                PostMessageW(hwnd, ACTION, IDCANCEL as usize, 0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

fn browse(hwnd: HWND) {
    unsafe {
        let mut display = [0u16; 260];
        let info = BROWSEINFOW {
            hwndOwner: hwnd,
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: w!("选择 SnapMatrix 安装位置"),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            ..Default::default()
        };
        let item = SHBrowseForFolderW(&info);
        if !item.is_null() {
            let mut path = [0u16; 260];
            if SHGetPathFromIDListW(item, path.as_mut_ptr()) != 0 {
                SetWindowTextW(GetDlgItem(hwnd, DIR), path.as_ptr());
            }
            CoTaskMemFree(item.cast());
        }
    }
}

fn layout(hwnd: HWND, old_font: HFONT) -> HFONT {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let face = font(px(15, dpi), FW_NORMAL);
        for &Control(id, _, _, _, bounds) in CONTROLS {
            let control = GetDlgItem(hwnd, id);
            let [x, y, width, height] = bounds.map(|v| px(v, dpi));
            MoveWindow(control, x, y, width, height, 1);
            SendMessageW(control, WM_SETFONT, face as usize, 1);
        }
        SendMessageW(
            GetDlgItem(hwnd, DIR),
            EM_SETMARGINS,
            EC_LEFTMARGIN as usize,
            px(6, dpi) as isize,
        );
        if !old_font.is_null() {
            DeleteObject(old_font);
        }
        InvalidateRect(hwnd, null(), 1);
        face
    }
}

fn controls(hwnd: HWND, options: &Options) -> io::Result<()> {
    unsafe {
        for &Control(id, class, label, style, _) in CONTROLS {
            let ex = if id == DIR { WS_EX_CLIENTEDGE } else { 0 };
            let tab = if class == "STATIC" { 0 } else { WS_TABSTOP };
            let child = CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | tab | style,
                0,
                0,
                0,
                0,
                hwnd,
                id as _,
                GetModuleHandleW(null()),
                null(),
            );
            if child.is_null() {
                return Err(io::Error::last_os_error());
            }
        }
        SetWindowTextW(GetDlgItem(hwnd, DIR), wide(&options.dir).as_ptr());
        for (id, checked) in [
            (DESKTOP, options.desktop),
            (MENU, options.start_menu),
            (STARTUP, options.autostart),
            (LAUNCH, options.launch_after_install),
        ] {
            SendMessageW(GetDlgItem(hwnd, id), BM_SETCHECK, usize::from(checked), 0);
        }
        EnableWindow(
            GetDlgItem(hwnd, STARTUP),
            i32::from(options.register_system),
        );
    }
    Ok(())
}

fn read_dir(hwnd: HWND) -> PathBuf {
    unsafe {
        let edit = GetDlgItem(hwnd, DIR);
        let n = GetWindowTextLengthW(edit) + 1;
        let mut buf = vec![0; n as usize];
        GetWindowTextW(edit, buf.as_mut_ptr(), n);
        from_wide(&buf)
    }
}

fn message_loop(
    hwnd: HWND,
    face: &mut HFONT,
    mut options: Options,
    payload: &Payload<'_>,
) -> io::Result<()> {
    unsafe {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetFocus(GetDlgItem(hwnd, IDOK));
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => break,
                _ => {}
            }
            if msg.message == RESCALE {
                *face = layout(hwnd, *face);
            } else if msg.message == ACTION {
                match msg.wParam as i32 {
                    BROWSE => browse(hwnd),
                    IDCANCEL => break,
                    IDOK => {
                        let checked = |id| {
                            SendMessageW(GetDlgItem(hwnd, id), BM_GETCHECK, 0, 0)
                                == BST_CHECKED as isize
                        };
                        options.dir = read_dir(hwnd);
                        options.desktop = checked(DESKTOP);
                        options.start_menu = checked(MENU);
                        options.autostart = checked(STARTUP);
                        options.launch_after_install = checked(LAUNCH);
                        let status = GetDlgItem(hwnd, STATUS);
                        SetWindowTextW(status, w!("正在安装 SnapMatrix…"));
                        EnableWindow(hwnd, 0);
                        UpdateWindow(status);
                        let result = install_to_dir(&options, payload);
                        EnableWindow(hwnd, 1);
                        match result {
                            Ok(()) => {
                                if !options.launch_after_install {
                                    MessageBoxW(
                                        hwnd,
                                        w!("SnapMatrix 已安装。"),
                                        w!("安装完成"),
                                        MB_OK | MB_ICONINFORMATION,
                                    );
                                }
                                break;
                            }
                            Err(e) => {
                                SetWindowTextW(status, w!("安装未完成，请检查后重试。"));
                                MessageBoxW(
                                    hwnd,
                                    wide(e.to_string()).as_ptr(),
                                    w!("安装失败"),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            } else if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

pub fn show(options: Options, payload: &Payload<'_>) -> io::Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _apartment = Apartment::enter()?;
        let icon = AppIcon::load(false)?;
        let class = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpszClassName: w!("SnapMatrix.Setup"),
            hIcon: icon.handle(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(WHITE_BRUSH),
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let dpi = GetDpiForSystem();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: px(WIDTH, dpi),
            bottom: px(HEIGHT, dpi),
        };
        let mut area = RECT::default();
        if AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi) == 0
            || SystemParametersInfoW(
                SPI_GETWORKAREA,
                size_of::<RECT>() as u32,
                std::ptr::from_mut(&mut area).cast(),
                0,
            ) == 0
            || RegisterClassW(&class) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("SnapMatrix v0.3.0 安装向导"),
            style,
            (area.left + area.right - width) / 2,
            (area.top + area.bottom - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        let mut face = null_mut();
        let result = if hwnd.is_null() {
            Err(io::Error::last_os_error())
        } else {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(hwnd, 0x11);
            let result = controls(hwnd, &options).and_then(|()| {
                face = layout(hwnd, face);
                message_loop(hwnd, &mut face, options, payload)
            });
            DestroyWindow(hwnd);
            if !face.is_null() {
                DeleteObject(face);
            }
            result
        };
        UnregisterClassW(class.lpszClassName, class.hInstance);
        result
    }
}
