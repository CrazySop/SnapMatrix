//! Deterministic picking and physical-pixel capture backends.
use crate::{RgbaFrame, ScreenRect, SnapError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Window,
    Control,
    Automation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapCandidate {
    /// For a virtual element this is its external root HWND.
    pub hwnd: isize,
    pub rect: ScreenRect,
    pub kind: CandidateKind,
}

/// Deepest element first. The last item always identifies the top-level window.
pub type HitChain = Vec<SnapCandidate>;

/// Visible HWND tree, with roots and siblings in front-to-back order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowNode {
    pub hwnd: isize,
    pub rect: ScreenRect,
    pub children: Vec<WindowNode>,
}

pub fn hit_chain(x: i32, y: i32, windows: &[WindowNode]) -> HitChain {
    let mut chain = Vec::new();
    let mut siblings = windows;
    let mut clip = None::<ScreenRect>;
    while let Some(node) = siblings.iter().find(|w| w.rect.contains(x, y)) {
        let rect = match clip {
            None => node.rect,
            Some(parent) => parent.intersection(node.rect).expect("common cursor pixel"),
        };
        if clip != Some(rect) {
            chain.push(SnapCandidate {
                hwnd: node.hwnd,
                rect,
                kind: if clip.is_none() {
                    CandidateKind::Window
                } else {
                    CandidateKind::Control
                },
            });
        }
        // Only this front sibling can contribute descendants.
        clip = Some(rect);
        siblings = &node.children;
    }
    chain.reverse();
    chain
}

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

fn frontmost_window(x: i32, y: i32, candidates: &[WindowCandidate]) -> Option<&WindowCandidate> {
    candidates
        .iter()
        .filter(|w| !w.is_cloaked && w.frame_rect.contains(x, y))
        .min_by_key(|w| (w.z_order, w.hwnd))
}

/// Choose the frontmost visible window first. Flat control lists encode nesting
/// geometrically. Prefer the longest strict containment chain, then smaller area.
pub fn hit_test_target(
    cursor_x: i32,
    cursor_y: i32,
    candidates: &[WindowCandidate],
) -> Option<ScreenRect> {
    flat_hit_chain(cursor_x, cursor_y, candidates)
        .first()
        .map(|c| c.rect)
}

pub fn flat_hit_chain(cursor_x: i32, cursor_y: i32, candidates: &[WindowCandidate]) -> HitChain {
    let Some(window) = frontmost_window(cursor_x, cursor_y, candidates) else {
        return Vec::new();
    };
    let mut controls: Vec<_> = window
        .child_controls
        .iter()
        .copied()
        .filter(|r| r.contains(cursor_x, cursor_y))
        .filter_map(|r| r.intersection(window.frame_rect))
        .collect();
    let area = |r: &ScreenRect| u64::from(r.width) * u64::from(r.height);
    controls.retain(|r| *r != window.frame_rect);
    controls.sort_by_key(|r| (area(r), r.x, r.y, r.width));
    controls.dedup();
    let mut depths = vec![1; controls.len()];
    let mut parents = vec![None; controls.len()];
    for i in (0..controls.len()).rev() {
        for j in i + 1..controls.len() {
            if controls[j].encloses(controls[i]) && depths[i] < 1 + depths[j] {
                depths[i] = 1 + depths[j];
                parents[i] = Some(j);
            }
        }
    }
    let mut chain = Vec::new();
    let mut next = (0..controls.len()).min_by_key(|&i| std::cmp::Reverse(depths[i]));
    while let Some(i) = next {
        chain.push(SnapCandidate {
            hwnd: window.hwnd as isize,
            rect: controls[i],
            kind: CandidateKind::Control,
        });
        next = parents[i];
    }
    chain.push(SnapCandidate {
        hwnd: window.hwnd as isize,
        rect: window.frame_rect,
        kind: CandidateKind::Window,
    });
    chain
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
pub(crate) use win32::PhysicalPixels;
#[cfg(windows)]
pub use win32::{
    active_window_target, capture_active_window, capture_virtual_rect_win32, capture_window_win32,
    enumerate_monitors_win32, enumerate_window_tree_win32, enumerate_windows_and_controls_win32,
    get_shadowless_window_rect, pick_window_or_control_at_cursor_win32, ActiveWindow, UiaHover,
};

#[cfg(windows)]
mod win32 {
    mod targets;
    use super::{frontmost_window, hit_test_target, WindowCandidate};
    use crate::frame::byte_len;
    use crate::{MonitorDescriptor, RgbaFrame, ScreenRect, SnapError};
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    pub use targets::{
        active_window_target, capture_active_window, enumerate_window_tree_win32, ActiveWindow,
        UiaHover,
    };
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
        GdiFlush, GetDC, GetMonitorInfoW, MonitorFromRect, ReleaseDC, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, SRCCOPY,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetPhysicalCursorPos, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY, PW_RENDERFULLCONTENT,
    };

    fn failed(api: &str) -> SnapError {
        SnapError::CaptureFailed(format!("{api}: {}", std::io::Error::last_os_error()))
    }

    // Avoid coordinate virtualization without changing the caller's process-wide DPI policy.
    pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

    impl PhysicalPixels {
        pub(crate) fn enter() -> Result<Self, SnapError> {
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

    fn window_rect(hwnd: HWND) -> Result<ScreenRect, SnapError> {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return Err(failed("GetWindowRect"));
        }
        screen_rect(rect)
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
        if hr < 0 || rect.left >= rect.right || rect.top >= rect.bottom {
            return window_rect(hwnd);
        }
        screen_rect(rect)
    }

    unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> i32 {
        // Both enumerators are synchronous. Query the handles only after the callback returns.
        unsafe { (&mut *(data as *mut Vec<HWND>)).push(hwnd) };
        1
    }

    fn top_windows() -> Result<Vec<HWND>, SnapError> {
        let mut handles: Vec<HWND> = Vec::new();
        let data = std::ptr::from_mut(&mut handles) as LPARAM;
        // An empty desktop can return FALSE without setting a last error.
        unsafe { SetLastError(0) };
        if unsafe { EnumWindows(Some(collect_window), data) == 0 && GetLastError() != 0 } {
            return Err(failed("EnumWindows"));
        }
        Ok(handles)
    }

    /// Snapshot desktop Z-order. A window may disappear between enumeration and
    /// inspection, so skip stale handles without losing the rest of the snapshot.
    pub fn enumerate_windows_and_controls_win32(
        exclude_hwnd: Option<u64>,
    ) -> Result<Vec<WindowCandidate>, SnapError> {
        let _pixels = PhysicalPixels::enter()?;
        let handles = top_windows()?;
        let mut candidates = Vec::new();
        let mut children: Vec<HWND> = Vec::new();
        for (z_order, hwnd) in handles.into_iter().enumerate() {
            let id = hwnd as u64;
            if exclude_hwnd == Some(id)
                || unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 }
                || window_rect(hwnd).is_err()
            {
                continue;
            }
            let Ok(frame_rect) = get_shadowless_window_rect(id) else {
                continue;
            };
            let mut cloaked = 0_u32;
            let hr = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED as u32,
                    std::ptr::from_mut(&mut cloaked).cast(),
                    size_of::<u32>() as u32,
                )
            };
            let len = unsafe { GetWindowTextLengthW(hwnd) }.clamp(0, 32767);
            let mut title = vec![0; len as usize + 1];
            let copied = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), len + 1) };

            // EnumChildWindows includes descendants and has no meaningful return value.
            children.clear();
            let data = std::ptr::from_mut(&mut children) as LPARAM;
            unsafe { EnumChildWindows(hwnd, Some(collect_window), data) };
            let child_controls = children
                .iter()
                .copied()
                .filter(|&child| {
                    Some(child as u64) != exclude_hwnd && unsafe { IsWindowVisible(child) != 0 }
                })
                .filter_map(|child| window_rect(child).ok()?.intersection(frame_rect))
                .collect();
            candidates.push(WindowCandidate {
                hwnd: id,
                title: String::from_utf16_lossy(&title[..copied as usize]),
                frame_rect,
                child_controls,
                is_cloaked: hr >= 0 && cloaked != 0,
                z_order,
            });
        }
        Ok(candidates)
    }

    pub fn pick_window_or_control_at_cursor_win32(
        exclude_hwnd: Option<u64>,
    ) -> Result<(ScreenRect, u64, String), SnapError> {
        let mut pt = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut pt) } == 0 {
            return Err(failed("GetPhysicalCursorPos"));
        }
        let candidates = enumerate_windows_and_controls_win32(exclude_hwnd)?;
        let window = frontmost_window(pt.x, pt.y, &candidates);
        let target = hit_test_target(pt.x, pt.y, &candidates);
        match (window, target) {
            (Some(w), Some(rect)) => Ok((rect, w.hwnd, w.title.clone())),
            _ => Err(SnapError::CaptureFailed(
                "no visible window at cursor".into(),
            )),
        }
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
        let _pixels = PhysicalPixels::enter()?;
        capture_dib(rect, rect, None)
    }

    /// Existing callers can also print their own HWND. Use active_window_target
    /// for the external-only F2 path.
    pub fn capture_window_win32(hwnd: u64) -> Result<RgbaFrame, SnapError> {
        ActiveWindow::inspect(hwnd)?.capture()
    }

    fn capture_dib(
        rect: ScreenRect,
        output: ScreenRect,
        window: Option<HWND>,
    ) -> Result<RgbaFrame, SnapError> {
        rect.validate()?;
        let len = byte_len(rect.width, rect.height)?;
        if len > u32::MAX as usize {
            return Err(SnapError::CaptureFailed(
                "bitmap exceeds GDI size limit".into(),
            ));
        }
        let bounds = RECT {
            left: output.x,
            top: output.y,
            right: output.right() as i32,
            bottom: output.bottom() as i32,
        };
        let fallback = if window.is_some() {
            MONITOR_DEFAULTTONEAREST
        } else {
            MONITOR_DEFAULTTONULL
        };
        let monitor = unsafe { MonitorFromRect(&bounds, fallback) };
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
            if let Some(hwnd) = window {
                // Untouched pixels must be black even for partial WM_PRINT implementations.
                bits.cast::<u8>().write_bytes(0, len);
                if PrintWindow(hwnd, surface.memory, PW_RENDERFULLCONTENT) == 0 {
                    return Err(failed("PrintWindow"));
                }
            } else if BitBlt(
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
            let pixels = if window.is_some() {
                printed_pixels(bgra, rect, output)?
            } else {
                from_bgra(bgra)
            };
            RgbaFrame::new(output.width, output.height, dpi_x, dpi_y, pixels)
        }
    }

    fn printed_pixels(
        bgra: &[u8],
        outer: ScreenRect,
        crop: ScreenRect,
    ) -> Result<Vec<u8>, SnapError> {
        let x = crop.x.abs_diff(outer.x) as usize;
        let y = crop.y.abs_diff(outer.y) as usize;
        let mut pixels = Vec::with_capacity(byte_len(crop.width, crop.height)?);
        let mut rgb = 0;
        let mut white = 255;
        for row in y..y + crop.height as usize {
            let start = (row * outer.width as usize + x) * 4;
            for p in bgra[start..start + crop.width as usize * 4].chunks_exact(4) {
                rgb |= p[0] | p[1] | p[2];
                white &= p[0] & p[1] & p[2];
                pixels.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        if rgb == 0 || white == 255 {
            return Err(SnapError::CaptureFailed("blank PrintWindow frame".into()));
        }
        Ok(pixels)
    }

    fn from_bgra(bgra: &[u8]) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(bgra.len());
        // Fuse channel conversion with the sole DIB-to-owned-buffer copy.
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("ssse3") {
            // SAFETY: the CPU feature was checked, and the complete source
            // length was reserved before accessing spare capacity.
            unsafe { copy_bgra_blocks(bgra, &mut pixels) };
        }
        for p in bgra[pixels.len()..].chunks_exact(4) {
            pixels.extend_from_slice(&[p[2], p[1], p[0], if p[3] == 0 { 255 } else { p[3] }]);
        }
        pixels
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "ssse3")]
    unsafe fn copy_bgra_blocks(src: &[u8], dest: &mut Vec<u8>) {
        use std::arch::x86_64::{
            _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi32,
            _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_storeu_si128,
        };
        let order = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
        let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
        debug_assert!(dest.is_empty() && dest.capacity() >= src.len());
        let len = src.len() / 16 * 16;
        // Each load and store covers one complete 16-byte block. No padding
        // is read, and the scalar tail is appended after the initialized prefix.
        unsafe {
            for i in (0..len).step_by(16) {
                let v = _mm_loadu_si128(src.as_ptr().add(i).cast());
                let repair = _mm_and_si128(_mm_cmpeq_epi8(v, _mm_setzero_si128()), alpha);
                let rgba = _mm_or_si128(_mm_shuffle_epi8(v, order), repair);
                _mm_storeu_si128(dest.as_mut_ptr().add(i).cast(), rgba);
            }
            dest.set_len(len);
        }
    }

    #[test]
    fn desktop_conversion_covers_vector_blocks_and_the_partial_tail() {
        let input: Vec<_> = (0u8..=254).flat_map(|i| [i, 0, 255 - i, i % 7]).collect();
        let expected: Vec<_> = (0u8..=254)
            .flat_map(|i| [255 - i, 0, i, if i % 7 == 0 { 255 } else { i % 7 }])
            .collect();
        assert_eq!(from_bgra(&input), expected);
    }

    #[test]
    fn blank_white_print_is_also_unusable() {
        let r = ScreenRect::new(-5, -5, 2, 3);
        assert!(printed_pixels(&[255; 24], r, r).is_err());
    }

    #[test]
    fn gdi_conversion_repairs_zero_alpha_and_keeps_nonzero_alpha() {
        assert_eq!(
            from_bgra(&[1, 2, 3, 0, 4, 5, 6, 78]),
            [3, 2, 1, 255, 6, 5, 4, 78]
        );
    }

    #[test]
    fn printed_crop_ignores_colored_borders_and_alpha_when_detecting_blank_frames() {
        let outer = ScreenRect::new(-2, -3, 4, 3);
        let crop = ScreenRect::new(-1, -2, 2, 2);
        let mut dib = [0, 0, 0, 123].repeat(12);
        dib[0] = 99;
        assert!(printed_pixels(&dib, outer, crop).is_err());
        dib[20..24].copy_from_slice(&[1, 2, 3, 0]);
        dib[40] = 7;
        assert_eq!(
            printed_pixels(&dib, outer, crop).unwrap(),
            [3, 2, 1, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 7, 255]
        );
    }

    #[test]
    fn live_monitor_and_window_enumeration() {
        assert!(!enumerate_monitors_win32().unwrap().is_empty());
        let windows = enumerate_windows_and_controls_win32(None).unwrap();
        assert!(windows.windows(2).all(|w| w[0].z_order < w[1].z_order));
        for window in &windows {
            assert!(window.frame_rect.validate().is_ok());
            assert!(window
                .child_controls
                .iter()
                .all(|r| r.validate().is_ok() && window.frame_rect.encloses(*r)));
        }
        if let Some(first) = windows.first() {
            let excluded = enumerate_windows_and_controls_win32(Some(first.hwnd)).unwrap();
            assert!(!excluded.iter().any(|w| w.hwnd == first.hwnd));
        }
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
    fn hierarchy_clips_deduplicates_and_stops_at_front_siblings() {
        let leaf = |hwnd, rect| WindowNode {
            hwnd,
            rect,
            children: Vec::new(),
        };
        let desktop = ScreenRect::new(-40, -40, 100, 100);
        let mut root = leaf(1, desktop);
        let mut panel = leaf(2, ScreenRect::new(-20, -20, 60, 60));
        let mut child = leaf(3, ScreenRect::new(-30, -30, 50, 50));
        child.children.push(leaf(4, desktop));
        panel.children.push(child);
        root.children.push(panel);
        root.children.push(leaf(5, ScreenRect::new(0, 0, 1, 1)));
        let chain = hit_chain(0, 0, &[root, leaf(6, ScreenRect::new(0, 0, 1, 1))]);
        assert_eq!(chain.iter().map(|c| c.hwnd).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(chain[0].rect, ScreenRect::new(-20, -20, 40, 40));
        assert_eq!(chain[2].kind, CandidateKind::Window);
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
