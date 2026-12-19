//! Window discovery and printing never run as part of the desktop BitBlt.
use super::{
    capture_dib, capture_virtual_rect_win32, enumerate_monitors_win32, get_shadowless_window_rect,
    screen_rect, top_windows, window_rect, PhysicalPixels,
};
use crate::{RgbaFrame, ScreenRect, SnapError, WindowNode};
use std::collections::HashSet;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::MapWindowPoints;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClientRect, GetForegroundWindow, GetTopWindow, GetWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, GA_PARENT, GA_ROOT, GW_HWNDNEXT,
};

mod uia;
pub use uia::UiaHover;

fn owner(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (pid, tid)
}

fn visible(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        IsWindowVisible(hwnd) != 0
            && IsIconic(hwnd) == 0
            && (DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                std::ptr::from_mut(&mut cloaked).cast(),
                size_of::<u32>() as u32,
            ) < 0
                || cloaked == 0)
    }
}

fn external(hwnd: HWND, exclude: &[isize]) -> bool {
    let (pid, _) = owner(hwnd);
    pid != 0 && pid != std::process::id() && !exclude.contains(&(hwnd as isize)) && visible(hwnd)
}

/// Walk actual sibling Z-order. Bound a walk even if another process reparents
/// controls while it runs. Never query window captions or control text.
fn subtree(hwnd: HWND, rect: ScreenRect, exclude: &[isize], depth: u32) -> WindowNode {
    let mut node = WindowNode {
        hwnd: hwnd as isize,
        rect,
        children: Vec::new(),
    };
    let mut child = unsafe { GetTopWindow(hwnd) };
    let mut client = RECT::default();
    if child.is_null() || depth >= 128 || unsafe { GetClientRect(hwnd, &mut client) } == 0 {
        return node;
    }
    // MapWindowPoints maps a RECT as two POINTs and accounts for RTL windows.
    unsafe {
        MapWindowPoints(
            hwnd,
            std::ptr::null_mut(),
            std::ptr::from_mut(&mut client).cast(),
            2,
        );
    }
    let Some(clip) = screen_rect(client).ok().and_then(|r| r.intersection(rect)) else {
        return node;
    };
    let mut seen = HashSet::new();
    while !child.is_null() && seen.insert(child) && unsafe { GetAncestor(child, GA_PARENT) } == hwnd
    {
        if external(child, exclude) {
            if let Some(r) = window_rect(child).ok().and_then(|r| r.intersection(clip)) {
                node.children.push(subtree(child, r, exclude, depth + 1));
            }
        }
        child = unsafe { GetWindow(child, GW_HWNDNEXT) };
    }
    node
}

pub fn enumerate_window_tree_win32(exclude: &[isize]) -> Result<Vec<WindowNode>, SnapError> {
    let _pixels = PhysicalPixels::enter()?;
    Ok(top_windows()?
        .into_iter()
        .filter(|&hwnd| external(hwnd, exclude))
        .filter_map(|hwnd| {
            Some(subtree(
                hwnd,
                get_shadowless_window_rect(hwnd as u64).ok()?,
                exclude,
                0,
            ))
        })
        .collect())
}

// Ownership of the slot follows the actual worker, including after the waiting
// side times out or drops its receiver. A stuck provider costs at most one slot.
fn single_flight<T: Send + 'static>(
    busy: &'static AtomicBool,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<Receiver<T>> {
    if busy.swap(true, Ordering::AcqRel) {
        return None;
    }
    struct Permit(&'static AtomicBool);
    impl Drop for Permit {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let permit = Permit(busy);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let value = job();
            drop(permit);
            let _ = tx.send(value);
        })
        .ok()?;
    Some(rx)
}

fn reselect() -> SnapError {
    SnapError::CaptureFailed("window unavailable, changed or occluded; select again".into())
}

/// Save this identity before hiding launcher windows. A reused HWND, moved
/// window or different foreground window must not silently retarget F2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveWindow {
    hwnd: u64,
    pid: u32,
    tid: u32,
    rect: ScreenRect,
}

impl ActiveWindow {
    pub(super) fn inspect(hwnd: u64) -> Result<Self, SnapError> {
        let handle = usize::try_from(hwnd).map_err(|_| reselect())? as HWND;
        let (pid, tid) = owner(handle);
        if pid == 0 || tid == 0 {
            return Err(reselect());
        }
        Ok(Self {
            hwnd,
            pid,
            tid,
            rect: get_shadowless_window_rect(hwnd)?,
        })
    }
    pub fn hwnd(self) -> u64 {
        self.hwnd
    }
    pub fn rect(self) -> ScreenRect {
        self.rect
    }

    fn unchanged(self) -> bool {
        visible(self.hwnd as HWND) && Self::inspect(self.hwnd).ok() == Some(self)
    }

    fn can_copy_screen(self) -> bool {
        if !self.unchanged() {
            return false;
        }
        let Ok(monitors) = enumerate_monitors_win32() else {
            return false;
        };
        if !crate::desktop::gaps(self.rect, &monitors).is_empty() {
            return false;
        }
        let Ok(windows) = top_windows() else {
            return false;
        };
        // Include our own popups. Ignore zero-area windows but fail closed
        // on an unknown rectangle. Stop querying when we reach the target.
        self.unobstructed(windows.into_iter().filter_map(|h| {
            if !visible(h) {
                return None;
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(h, &mut rect) } == 0 {
                return Some((h as u64, None));
            }
            screen_rect(rect).ok().map(|r| (h as u64, Some(r)))
        }))
    }

    fn unobstructed(self, order: impl Iterator<Item = (u64, Option<ScreenRect>)>) -> bool {
        for (hwnd, rect) in order {
            let Some(rect) = rect else { return false };
            if hwnd == self.hwnd {
                return rect.encloses(self.rect);
            }
            if rect.intersection(self.rect).is_some() {
                return false;
            }
        }
        false
    }

    fn print(self) -> Result<RgbaFrame, SnapError> {
        let _pixels = PhysicalPixels::enter()?;
        let outer = window_rect(self.hwnd as HWND)?;
        if !outer.encloses(self.rect) || Self::inspect(self.hwnd)? != self {
            return Err(reselect());
        }
        capture_dib(outer, self.rect, Some(self.hwnd as HWND))
    }

    /// Synchronous worker entry. PrintWindow must run on the owning thread
    /// for old in-process callers that are themselves dispatching WM_PRINT.
    pub fn capture(self) -> Result<RgbaFrame, SnapError> {
        static PRINT_BUSY: AtomicBool = AtomicBool::new(false);
        const LIMIT: Duration = Duration::from_millis(250);
        let _pixels = PhysicalPixels::enter()?;
        let local = self.pid == std::process::id();
        if !local && !self.unchanged() {
            return Err(reselect());
        }
        let start = Instant::now();
        let printed = if local && self.tid == unsafe { GetCurrentThreadId() } {
            self.print().ok()
        } else {
            single_flight(&PRINT_BUSY, move || self.print())
                .and_then(|rx| rx.recv_timeout(LIMIT.saturating_sub(start.elapsed())).ok())
                .filter(|_| start.elapsed() <= LIMIT)
                .and_then(Result::ok)
        };
        if let Some(frame) = printed {
            return if local || self.unchanged() {
                Ok(frame)
            } else {
                Err(reselect())
            };
        }
        if !self.can_copy_screen() {
            return Err(reselect());
        }
        let mut frame = capture_virtual_rect_win32(self.rect)?;
        if !self.can_copy_screen() {
            return Err(reselect());
        }
        for p in frame.pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Ok(frame)
    }

    /// Nonblocking UI entry. Poll the returned receiver from the host loop.
    pub fn capture_async(self) -> Result<Receiver<Result<RgbaFrame, SnapError>>, SnapError> {
        static F2_BUSY: AtomicBool = AtomicBool::new(false);
        single_flight(&F2_BUSY, move || self.capture())
            .ok_or_else(|| SnapError::CaptureFailed("F2 busy".into()))
    }
}

/// When the launcher has focus only a previously observed external foreground
/// window is eligible. Never guess a target from the next window in Z-order.
pub fn active_window_target(
    exclude: &[isize],
    recent: Option<ActiveWindow>,
) -> Result<ActiveWindow, SnapError> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return Err(reselect());
    }
    if owner(hwnd).0 == std::process::id() || exclude.contains(&(hwnd as isize)) {
        return recent
            .filter(|w| external(w.hwnd as HWND, exclude) && w.unchanged())
            .ok_or_else(reselect);
    }
    if !external(hwnd, exclude) || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return Err(reselect());
    }
    ActiveWindow::inspect(hwnd as u64)
}

/// Synchronous worker convenience. On a UI thread use
/// `active_window_target(exclude, recent)?.capture_async()?` and poll the
/// receiver, so neither the print deadline nor a GDI fallback blocks input.
pub fn capture_active_window() -> Result<RgbaFrame, SnapError> {
    active_window_target(&[], None)?.capture()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_fallback_requires_the_entire_original_window_and_clear_foreground() {
        let rect = ScreenRect::new(-40, -30, 100, 60);
        let window = ActiveWindow {
            hwnd: 10,
            pid: 1,
            tid: 2,
            rect,
        };
        let target = (10, Some(rect));
        let adjacent = (12, Some(ScreenRect::new(60, -30, 20, 1)));
        let cover = (11, Some(ScreenRect::new(59, 29, 1, 1)));
        assert!(window.unobstructed([adjacent, target, cover].into_iter()));
        assert!(!window.unobstructed([cover, target].into_iter()));
        assert!(!window.unobstructed([adjacent].into_iter()));
        assert!(!window.unobstructed([(11, None), target].into_iter()));
        assert!(!window.unobstructed([(10, Some(ScreenRect { x: -39, ..rect }))].into_iter()));
    }
    #[test]
    fn timeout_does_not_release_a_blocked_providers_slot() {
        static SLOT: AtomicBool = AtomicBool::new(false);
        let (release, wait) = mpsc::channel();
        let rx = single_flight(&SLOT, move || wait.recv().unwrap()).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(1)).is_err());
        assert!(single_flight(&SLOT, || ()).is_none());
        release.send(11).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), 11);
        assert!(single_flight(&SLOT, || ()).is_some());
    }
}
