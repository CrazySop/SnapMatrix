//! Deterministic picking and physical-pixel capture backends.
use crate::{RgbaFrame, ScreenRect, SnapError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCandidate {
    pub hwnd: u64,
    pub title: String,
    pub frame_rect: ScreenRect,
    pub child_controls: Vec<ScreenRect>,
    pub is_cloaked: bool,
    /// Lower values are closer to the user.
    pub z_order: usize,
}

/// Choose the frontmost visible window first. Flat control lists encode nesting
/// geometrically. Prefer the longest strict containment chain, then smaller area.
pub fn hit_test_target(
    cursor_x: i32,
    cursor_y: i32,
    candidates: &[WindowCandidate],
) -> Option<ScreenRect> {
    let window = candidates
        .iter()
        .filter(|w| !w.is_cloaked && w.frame_rect.contains(cursor_x, cursor_y))
        .min_by_key(|w| (w.z_order, w.hwnd))?;
    let mut controls: Vec<_> = window
        .child_controls
        .iter()
        .copied()
        .filter(|r| r.contains(cursor_x, cursor_y))
        .map(|r| {
            // Scrolled controls can extend outside the visible window.
            let x = r.x.max(window.frame_rect.x);
            let y = r.y.max(window.frame_rect.y);
            let width = r.right().min(window.frame_rect.right()) - i64::from(x);
            let height = r.bottom().min(window.frame_rect.bottom()) - i64::from(y);
            ScreenRect::new(x, y, width as u32, height as u32)
        })
        .collect();
    let area = |r: &ScreenRect| u64::from(r.width) * u64::from(r.height);
    controls.sort_by_key(area);
    let mut depths = vec![1; controls.len()];
    for i in (0..controls.len()).rev() {
        for j in i + 1..controls.len() {
            if controls[j] != controls[i] && controls[j].encloses(controls[i]) {
                depths[i] = depths[i].max(1 + depths[j]);
            }
        }
    }
    Some(
        controls
            .into_iter()
            .zip(depths)
            .min_by_key(|(r, depth)| (std::cmp::Reverse(*depth), area(r), r.x, r.y, r.width))
            .map_or(window.frame_rect, |(r, _)| r),
    )
}

/// A caller-supplied frozen desktop, addressable in the same virtual pixels as GDI.
#[derive(Debug, Clone)]
pub struct SyntheticCaptureBackend {
    desktop: RgbaFrame,
    bounds: ScreenRect,
}

impl SyntheticCaptureBackend {
    pub fn new(desktop: RgbaFrame, origin_x: i32, origin_y: i32) -> Result<Self, SnapError> {
        desktop.validate()?;
        let bounds = ScreenRect::new(origin_x, origin_y, desktop.width, desktop.height);
        bounds.validate()?;
        Ok(Self { desktop, bounds })
    }

    pub fn capture_virtual_rect(&self, rect: ScreenRect) -> Result<RgbaFrame, SnapError> {
        if !self.bounds.encloses(rect) {
            return Err(SnapError::CaptureFailed(
                "capture outside synthetic desktop".into(),
            ));
        }
        let x = rect.x.checked_sub(self.bounds.x);
        let y = rect.y.checked_sub(self.bounds.y);
        match (x, y) {
            (Some(x), Some(y)) => {
                self.desktop
                    .crop_rect(ScreenRect::new(x, y, rect.width, rect.height))
            }
            _ => Err(SnapError::CaptureFailed("capture offset overflow".into())),
        }
    }
}

#[cfg(windows)]
pub use win32::{capture_virtual_rect_win32, enumerate_monitors_win32, get_shadowless_window_rect};

#[cfg(windows)]
mod win32 {
    use crate::frame::byte_len;
    use crate::{MonitorDescriptor, RgbaFrame, ScreenRect, SnapError};
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
        GdiFlush, GetDC, GetMonitorInfoW, MonitorFromRect, ReleaseDC, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONULL, SRCCOPY,
    };
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, MONITORINFOF_PRIMARY};

    fn failed(api: &str) -> SnapError {
        SnapError::CaptureFailed(format!("{api}: {}", std::io::Error::last_os_error()))
    }

    // Avoid coordinate virtualization without changing the caller's process-wide DPI policy.
    struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

    impl PhysicalPixels {
        fn enter() -> Result<Self, SnapError> {
            let previous =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            if previous.is_null() {
                return Err(failed("SetThreadDpiAwarenessContext"));
            }
            Ok(Self(previous))
        }
    }

    impl Drop for PhysicalPixels {
        fn drop(&mut self) {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }

    fn dpi(monitor: HMONITOR) -> Result<(u32, u32), SnapError> {
        let (mut x, mut y) = (0, 0);
        let hr = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        if hr < 0 || x == 0 || y == 0 {
            return Err(SnapError::CaptureFailed(format!(
                "GetDpiForMonitor: {hr:#x}"
            )));
        }
        Ok((x, y))
    }

    fn screen_rect(r: RECT) -> Result<ScreenRect, SnapError> {
        if r.left >= r.right || r.top >= r.bottom {
            return Err(SnapError::CaptureFailed("empty Win32 rectangle".into()));
        }
        Ok(ScreenRect::new(
            r.left,
            r.top,
            r.right.abs_diff(r.left),
            r.bottom.abs_diff(r.top),
        ))
    }

    /// IDs are indices in this enumeration, not persistent display identifiers.
    pub fn enumerate_monitors_win32() -> Result<Vec<MonitorDescriptor>, SnapError> {
        unsafe extern "system" fn collect(
            handle: HMONITOR,
            _: HDC,
            _: *mut RECT,
            data: LPARAM,
        ) -> i32 {
            // EnumDisplayMonitors invokes this synchronously with our exclusive Vec pointer.
            unsafe {
                (&mut *(data as *mut Vec<HMONITOR>)).push(handle);
            }
            1
        }

        let _pixels = PhysicalPixels::enter()?;
        let mut handles: Vec<HMONITOR> = Vec::new();
        let data = std::ptr::from_mut(&mut handles) as LPARAM;
        if unsafe { EnumDisplayMonitors(null_mut(), null(), Some(collect), data) } == 0 {
            return Err(failed("EnumDisplayMonitors"));
        }
        handles
            .into_iter()
            .enumerate()
            .map(|(i, handle)| {
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if unsafe { GetMonitorInfoW(handle, &mut info) } == 0 {
                    return Err(failed("GetMonitorInfoW"));
                }
                let rect = screen_rect(info.rcMonitor)?;
                Ok(MonitorDescriptor {
                    id: i as u32,
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                    dpi: dpi(handle)?.0,
                    is_primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                })
            })
            .collect()
    }

    pub fn get_shadowless_window_rect(hwnd: u64) -> Result<ScreenRect, SnapError> {
        let _pixels = PhysicalPixels::enter()?;
        let hwnd = usize::try_from(hwnd)
            .map_err(|_| SnapError::CaptureFailed("invalid window handle".into()))?
            as HWND;
        let mut rect = RECT::default();
        // The DWM attribute writes exactly one RECT in physical screen coordinates.
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                std::ptr::from_mut(&mut rect).cast(),
                size_of::<RECT>() as u32,
            )
        };
        if (hr < 0 || rect.left >= rect.right || rect.top >= rect.bottom)
            && unsafe { GetWindowRect(hwnd, &mut rect) } == 0
        {
            return Err(failed("GetWindowRect"));
        }
        screen_rect(rect)
    }

    // Each handle becomes owned as soon as its acquisition succeeds.
    #[derive(Default)]
    struct Surface {
        screen: HDC,
        memory: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                if !self.previous.is_null() {
                    SelectObject(self.memory, self.previous);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                if !self.memory.is_null() {
                    DeleteDC(self.memory);
                }
                if !self.screen.is_null() {
                    ReleaseDC(null_mut(), self.screen);
                }
            }
        }
    }

    /// Use the monitor with the largest intersection for a spanning frame's DPI.
    pub fn capture_virtual_rect_win32(rect: ScreenRect) -> Result<RgbaFrame, SnapError> {
        rect.validate()?;
        let len = byte_len(rect.width, rect.height)?;
        if len > u32::MAX as usize {
            return Err(SnapError::CaptureFailed(
                "bitmap exceeds GDI size limit".into(),
            ));
        }
        let _pixels = PhysicalPixels::enter()?;
        let bounds = RECT {
            left: rect.x,
            top: rect.y,
            right: rect.right() as i32,
            bottom: rect.bottom() as i32,
        };
        let monitor = unsafe { MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL) };
        if monitor.is_null() {
            return Err(SnapError::CaptureFailed(
                "selection does not intersect a display".into(),
            ));
        }
        let (dpi_x, dpi_y) = dpi(monitor)?;
        let (w, h) = (rect.width as i32, rect.height as i32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut surface = Surface {
            screen: unsafe { GetDC(null_mut()) },
            ..Default::default()
        };
        let mut bits = null_mut();
        // All GDI objects are local to this thread. Restore the old selection before releasing them.
        unsafe {
            if surface.screen.is_null() {
                return Err(failed("GetDC"));
            }
            surface.memory = CreateCompatibleDC(surface.screen);
            if surface.memory.is_null() {
                return Err(failed("CreateCompatibleDC"));
            }
            surface.bitmap = CreateDIBSection(
                surface.screen,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                null_mut(),
                0,
            );
            if surface.bitmap.is_null() || bits.is_null() {
                return Err(failed("CreateDIBSection"));
            }
            surface.previous = SelectObject(surface.memory, surface.bitmap);
            if surface.previous.is_null() {
                return Err(failed("SelectObject"));
            }
            if BitBlt(
                surface.memory,
                0,
                0,
                w,
                h,
                surface.screen,
                rect.x,
                rect.y,
                SRCCOPY,
            ) == 0
            {
                return Err(failed("BitBlt"));
            }
            if GdiFlush() == 0 {
                return Err(failed("GdiFlush"));
            }
            // Top-down 32-bpp DIB rows are already DWORD aligned. The bitmap outlives this copy.
            let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), len);
            RgbaFrame::new(rect.width, rect.height, dpi_x, dpi_y, from_bgra(bgra))
        }
    }

    fn from_bgra(bgra: &[u8]) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(bgra.len());
        for p in bgra.chunks_exact(4) {
            pixels.extend_from_slice(&[p[2], p[1], p[0], if p[3] == 0 { 255 } else { p[3] }]);
        }
        pixels
    }

    #[test]
    fn gdi_conversion_repairs_zero_alpha_and_keeps_nonzero_alpha() {
        assert_eq!(
            from_bgra(&[1, 2, 3, 0, 4, 5, 6, 78]),
            [3, 2, 1, 255, 6, 5, 4, 78]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(z_order: usize) -> WindowCandidate {
        WindowCandidate {
            hwnd: z_order as u64 + 1,
            title: format!("window {z_order}"),
            frame_rect: ScreenRect::new(-50, -30, 100, 60),
            child_controls: Vec::new(),
            is_cloaked: false,
            z_order,
        }
    }

    #[test]
    fn z_order_wins_before_control_depth_and_skips_hidden_or_empty() {
        let mut hidden = window(0);
        hidden.is_cloaked = true;
        let mut empty = window(1);
        empty.frame_rect.width = 0;
        let front = window(2);
        let expected = front.frame_rect;
        let mut back = window(3);
        back.child_controls.push(ScreenRect::new(-1, -1, 2, 2));
        let windows = [back, empty, hidden, front];
        assert_eq!(hit_test_target(0, 0, &windows), Some(expected));
        assert_eq!(hit_test_target(50, 0, &windows), None);
    }

    #[test]
    fn deepest_nested_control_beats_smaller_overlapping_sibling() {
        let mut w = window(0);
        let inner = ScreenRect::new(-2, -2, 10, 10);
        w.child_controls = vec![
            inner,
            ScreenRect::new(-9, -9, 19, 19),
            ScreenRect::new(-1, -11, 2, 12),
            ScreenRect::new(-4, -4, 12, 12),
            ScreenRect::new(0, 0, 0, 1),
        ];
        assert_eq!(hit_test_target(0, 0, std::slice::from_ref(&w)), Some(inner));
        w.child_controls.reverse();
        assert_eq!(hit_test_target(0, 0, &[w]), Some(inner));
    }

    #[test]
    fn scrolled_child_is_clipped_to_the_visible_window() {
        let mut w = window(0);
        w.child_controls.push(ScreenRect::new(-70, 10, 60, 100));
        assert_eq!(
            hit_test_target(-40, 15, &[w]),
            Some(ScreenRect::new(-50, 10, 40, 20))
        );
    }

    #[test]
    fn synthetic_backend_crops_across_zero_and_rejects_overrun() {
        let frame = RgbaFrame::new(3, 1, 144, 144, (0..12).collect()).unwrap();
        let backend = SyntheticCaptureBackend::new(frame, -2, -1).unwrap();
        let rect = ScreenRect::new(-1, -1, 2, 1);
        let result = backend.capture_virtual_rect(rect).unwrap();
        assert_eq!(result.pixels, [4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(backend.capture_virtual_rect(rect).unwrap(), result);
        assert!(backend
            .capture_virtual_rect(ScreenRect::new(0, -1, 2, 1))
            .is_err());
    }
}
