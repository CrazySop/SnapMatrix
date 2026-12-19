use super::{OverlayKey, OverlaySession, OverlayStatus};
use crate::window_snap::PhysicalPixels;
use crate::{
    capture_virtual_rect_win32, enumerate_monitors_win32, enumerate_windows_and_controls_win32,
    RgbaFrame, ScreenRect, SnapError, VirtualDesktopTopology,
};
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::{from_ref, null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{
    GetLastError, SetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, StretchDIBits, UpdateWindow, BITMAPV4HEADER,
    BI_BITFIELDS, DIB_RGB_COLORS, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetPhysicalCursorPos, GetWindowLongPtrW, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow,
    UnregisterClassW, CS_DBLCLKS, GWLP_USERDATA, IDC_CROSS, LWA_ALPHA, MSG, SW_SHOW, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_CLOSE, WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

fn failed(api: &str) -> SnapError {
    SnapError::CaptureFailed(format!("{api}: {}", std::io::Error::last_os_error()))
}

struct State {
    session: RefCell<OverlaySession>,
    back: RefCell<RgbaFrame>,
    error: Cell<Option<SnapError>>,
}

impl State {
    fn paint(&self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let dc = unsafe { BeginPaint(hwnd, &mut ps) };
        if dc.is_null() {
            self.error.set(Some(failed("BeginPaint")));
            self.session.borrow_mut().cancel();
            return;
        }
        if ps.rcPaint.left >= ps.rcPaint.right || ps.rcPaint.top >= ps.rcPaint.bottom {
            unsafe { EndPaint(hwnd, &ps) };
            return;
        }
        // Use explicit RGBA masks to blit the completed top-down buffer in one
        // operation, without an extra full-desktop red/blue channel swap.
        let mut back = self.back.borrow_mut();
        {
            let session = self.session.borrow();
            back.pixels.copy_from_slice(&session.frozen.pixels);
            session.decorate(&mut back);
        }
        let (width, height) = (back.width as i32, back.height as i32);
        let info = BITMAPV4HEADER {
            bV4Size: size_of::<BITMAPV4HEADER>() as u32,
            bV4Width: width,
            bV4Height: -height,
            bV4Planes: 1,
            bV4BitCount: 32,
            bV4V4Compression: BI_BITFIELDS,
            bV4RedMask: 0x0000_00ff,
            bV4GreenMask: 0x0000_ff00,
            bV4BlueMask: 0x00ff_0000,
            ..Default::default()
        };
        let rows = unsafe {
            StretchDIBits(
                dc,
                0,
                0,
                width,
                height,
                0,
                0,
                width,
                height,
                back.pixels.as_ptr().cast(),
                from_ref(&info).cast(),
                DIB_RGB_COLORS,
                SRCCOPY,
            )
        };
        drop(back);
        if rows <= 0 {
            self.error.set(Some(failed("StretchDIBits")));
            self.session.borrow_mut().cancel();
        }
        unsafe { EndPaint(hwnd, &ps) };
    }
}

fn overlay_key(key: u16) -> Option<OverlayKey> {
    Some(match key {
        VK_ESCAPE => OverlayKey::Escape,
        VK_RETURN => OverlayKey::Enter,
        VK_LEFT => OverlayKey::Left,
        VK_UP => OverlayKey::Up,
        VK_RIGHT => OverlayKey::Right,
        VK_DOWN => OverlayKey::Down,
        0x31..=0x34 | 0x41..=0x5a => OverlayKey::Char(key as u8 as char),
        _ => return None,
    })
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // The window borrows State only between successful creation and detachment
    // in Drop. Do not keep a mutable borrow across reentrant user32 calls.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
    let Some(state) = (unsafe { ptr.as_ref() }) else {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    };
    let session = &state.session;
    match message {
        WM_ERASEBKGND => return 1,
        WM_PAINT => state.paint(hwnd),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            let bounds = session.borrow().bounds;
            let mut x = bounds.x.saturating_add(i32::from(lparam as i16));
            let mut y = bounds.y.saturating_add(i32::from((lparam >> 16) as i16));
            if bounds.width > i16::MAX as u32 || bounds.height > i16::MAX as u32 {
                // LPARAM only carries signed 16-bit client coordinates.
                let mut pt = POINT::default();
                if unsafe { GetPhysicalCursorPos(&mut pt) } != 0 {
                    (x, y) = (pt.x, pt.y);
                }
            }
            match message {
                WM_LBUTTONDOWN => {
                    session.borrow_mut().pointer_down(x, y);
                    unsafe { SetCapture(hwnd) };
                }
                WM_LBUTTONUP => {
                    session.borrow_mut().pointer_up(x, y);
                    if unsafe { GetCapture() } == hwnd {
                        unsafe { ReleaseCapture() };
                    }
                }
                WM_LBUTTONDBLCLK => {
                    session.borrow_mut().pointer_move(x, y);
                    session.borrow_mut().confirm();
                }
                _ => session.borrow_mut().pointer_move(x, y),
            }
        }
        WM_RBUTTONUP => session.borrow_mut().right_click(),
        WM_CLOSE | WM_CANCELMODE | WM_DISPLAYCHANGE => session.borrow_mut().cancel(),
        WM_CAPTURECHANGED if session.borrow().drag_from.is_some() => session.borrow_mut().cancel(),
        WM_KEYDOWN => {
            // Auto-repeat is useful for nudges, but must not toggle tools repeatedly.
            if lparam & (1 << 30) != 0 && (0x31..=0x34).contains(&wparam) {
                return 0;
            }
            if let Some(key) = overlay_key(wparam as u16) {
                session.borrow_mut().key_down(key);
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
    if session.borrow().status() != OverlayStatus::Active {
        // Also wake GetMessage if a synchronous WM_CLOSE arrived while it waited.
        unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
    } else if message != WM_PAINT {
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
    0
}

struct SelectorWindow<'a> {
    hwnd: HWND,
    instance: HINSTANCE,
    state: &'a State,
}

impl Drop for SelectorWindow<'_> {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                if GetCapture() == self.hwnd {
                    ReleaseCapture();
                }
                DestroyWindow(self.hwnd);
            }
            UnregisterClassW(w!("SnapMatrix.RegionOverlay"), self.instance);
        }
    }
}

impl<'a> SelectorWindow<'a> {
    fn new(state: &'a State) -> Result<Self, SnapError> {
        let instance = unsafe { GetModuleHandleW(null()) };
        if instance.is_null() {
            return Err(failed("GetModuleHandleW"));
        }
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_CROSS) },
            lpszClassName: w!("SnapMatrix.RegionOverlay"),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(failed("RegisterClassW"));
        }
        let mut window = Self {
            hwnd: null_mut(),
            instance,
            state,
        };
        let bounds = state.session.borrow().bounds;
        unsafe {
            window.hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class.lpszClassName,
                null(),
                WS_POPUP,
                bounds.x,
                bounds.y,
                bounds.width as i32,
                bounds.height as i32,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if window.hwnd.is_null() {
                return Err(failed("CreateWindowExW"));
            }
            SetLastError(0);
            if SetWindowLongPtrW(window.hwnd, GWLP_USERDATA, from_ref(state) as _) == 0
                && GetLastError() != 0
            {
                return Err(failed("SetWindowLongPtrW"));
            }
            if SetLayeredWindowAttributes(window.hwnd, 0, 255, LWA_ALPHA) == 0 {
                return Err(failed("SetLayeredWindowAttributes"));
            }
        }
        Ok(window)
    }

    fn show(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
            InvalidateRect(self.hwnd, null(), 0);
            UpdateWindow(self.hwnd);
        }
    }

    fn pump_messages(&self) -> Result<(), SnapError> {
        let mut msg = MSG::default();
        while self.state.session.borrow().status() == OverlayStatus::Active {
            // Filter on this popup so the host tray's hotkeys remain queued.
            match unsafe { GetMessageW(&mut msg, self.hwnd, 0, 0) } {
                -1 => return Err(failed("GetMessageW")),
                0 => {
                    self.state.session.borrow_mut().cancel();
                    unsafe { PostQuitMessage(msg.wParam as i32) };
                }
                _ => unsafe {
                    DispatchMessageW(&msg);
                },
            }
        }
        match self.state.error.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Freeze before creating the topmost window so it never appears in its own
/// snapshot. The caller's DPI context is restored on all exits.
pub fn select_region_interactive_win32(
    last_region: Option<ScreenRect>,
) -> Result<Option<(RgbaFrame, ScreenRect)>, SnapError> {
    let _pixels = PhysicalPixels::enter()?;
    let bounds = VirtualDesktopTopology::new(enumerate_monitors_win32()?)?.bounds();
    let frozen = capture_virtual_rect_win32(bounds)?;
    let candidates = enumerate_windows_and_controls_win32(None)?;
    let mut session = OverlaySession::new(frozen, bounds.x, bounds.y, candidates, last_region)?;
    let mut cursor = POINT::default();
    if unsafe { GetPhysicalCursorPos(&mut cursor) } != 0 {
        session.pointer_move(cursor.x, cursor.y);
    }
    let state = State {
        back: RefCell::new(session.frozen.clone()),
        session: RefCell::new(session),
        error: Cell::new(None),
    };
    {
        let window = SelectorWindow::new(&state)?;
        window.show();
        window.pump_messages()?;
    }
    drop(state.back);
    state.session.into_inner().finish()
}

#[test]
fn offscreen_selector_roundtrips_pixels_dispatches_input_and_releases_resources() {
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindow, IsWindowVisible, SetWindowTextW, SW_SHOWNOACTIVATE, WS_CHILD, WS_VISIBLE,
    };

    let _pixels = PhysicalPixels::enter().unwrap();
    let desktop = VirtualDesktopTopology::new(enumerate_monitors_win32().unwrap())
        .unwrap()
        .bounds();
    let left = desktop.x - 400;
    for end in [WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_RBUTTONUP] {
        let frame = RgbaFrame::new(320, 240, 96, 96, [10, 20, 30, 255].repeat(320 * 240)).unwrap();
        let state = State {
            back: RefCell::new(frame.clone()),
            session: RefCell::new(OverlaySession::new(frame, left, -10, None, None).unwrap()),
            error: Cell::new(None),
        };
        let window = SelectorWindow::new(&state).unwrap();
        let hwnd = window.hwnd;
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        if end == WM_KEYDOWN {
            // Paint a layered window outside all displays, with no foreground
            // activation. A desktop fallback cannot supply these pixels.
            let rect = crate::get_shadowless_window_rect(hwnd as u64).unwrap();
            assert!(desktop.intersection(rect).is_none());
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
                DwmFlush();
            }
            let expected = state.session.borrow().render_overlay_preview();
            let printed = crate::capture_window_win32(hwnd as u64).unwrap();
            assert_eq!((printed.width, printed.height), (320, 240));
            assert!(printed.is_fully_opaque());
            assert_eq!(printed.rgb_hex_at(200, 200), "#050A0F");
            assert!(printed.pixels == expected.pixels);

            // Two real child levels, both owned by this popup and destroyed with it.
            let child = |parent, x, y, width, height| unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    null(),
                    WS_CHILD | WS_VISIBLE,
                    x,
                    y,
                    width,
                    height,
                    parent,
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            assert_ne!(unsafe { SetWindowTextW(hwnd, w!("SnapMatrix 検証")) }, 0);
            let panel = child(hwnd, 8, 4, 120, 80);
            assert!(!panel.is_null());
            assert!(!child(panel, 5, 6, 16, 12).is_null());
            assert!(!child(hwnd, 300, 220, 40, 40).is_null());
            let own = enumerate_windows_and_controls_win32(None)
                .unwrap()
                .into_iter()
                .find(|w| w.hwnd == hwnd as u64)
                .unwrap();
            assert_eq!(own.title, "SnapMatrix 検証");
            assert!(own
                .child_controls
                .contains(&ScreenRect::new(left + 8, -6, 120, 80)));
            assert!(own
                .child_controls
                .contains(&ScreenRect::new(left + 13, 0, 16, 12)));
            assert!(own
                .child_controls
                .contains(&ScreenRect::new(left + 300, 210, 20, 20)));
            assert!(!enumerate_windows_and_controls_win32(Some(hwnd as u64))
                .unwrap()
                .iter()
                .any(|w| w.hwnd == hwnd as u64));
        }
        // Only this test window receives input. No real cursor or foreground change.
        for (message, key, point) in [
            (WM_LBUTTONDOWN, 0, 5 | (3 << 16)),
            (WM_MOUSEMOVE, 0, 15 | (13 << 16)),
            (WM_LBUTTONUP, 0, 15 | (13 << 16)),
            (WM_KEYDOWN, VK_RIGHT, 0),
            (end, VK_RETURN, 10 | (8 << 16)),
            (WM_CLOSE, 0, 0),
        ] {
            assert_ne!(unsafe { PostMessageW(hwnd, message, key.into(), point) }, 0);
        }
        window.pump_messages().unwrap();
        drop(window);
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        assert_ne!(unsafe { GetCapture() }, hwnd);
        let result = state.session.into_inner().finish().unwrap();
        if end == WM_RBUTTONUP {
            assert!(result.is_none());
        } else {
            let (crop, rect) = result.unwrap();
            assert_eq!(rect, ScreenRect::new(left + 6, -7, 11, 11));
            assert_eq!(crop.pixels, [10, 20, 30, 255].repeat(121));
        }
    }
}
