//! Optional, nonblocking refinement for external windows without child HWNDs.
//! UIA nodes and VARIANTs never leave the windowless COM apartment.
use super::{external, owner, single_flight, ActiveWindow, PhysicalPixels};
use crate::{CandidateKind, HitChain, Point, ScreenRect, SnapCandidate};
use std::ptr::{from_mut, null, null_mut};
use std::sync::{
    atomic::AtomicBool,
    mpsc::{Receiver, TryRecvError},
};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{SysFreeString, HWND};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetElemsize,
};
use windows_sys::Win32::System::Variant::{VariantClear, VARIANT, VT_ARRAY, VT_BOOL, VT_R8};
use windows_sys::Win32::UI::Accessibility::{
    AutomationElementMode_Full, ConditionType_True, NavigateDirection_FirstChild,
    NavigateDirection_NextSibling, TreeScope_Element, UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId, UiaCacheRequest, UiaCondition, UiaGetPropertyValue,
    UiaHUiaNodeFromVariant, UiaNavigate, UiaNodeFromHandle, UiaNodeRelease, HUIANODE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};

const SETTLE: Duration = Duration::from_millis(80);
const BUDGET: Duration = Duration::from_millis(40);

#[derive(Default)]
pub struct UiaHover {
    target: Option<(Point, SnapCandidate, Instant)>,
    pending: Option<(Instant, Receiver<Option<HitChain>>)>,
    attempted: bool,
}

impl UiaHover {
    /// Call on pointer changes and timer ticks in Hover. Feed the result back
    /// only to the same hover session. No result means keep the HWND chain.
    pub fn poll(&mut self, point: Point, chain: &[SnapCandidate]) -> Option<HitChain> {
        static BUSY: AtomicBool = AtomicBool::new(false);
        let [root] = chain else {
            *self = Self::default();
            return None;
        };
        if root.kind != CandidateKind::Window || !root.rect.contains(point.0, point.1) {
            *self = Self::default();
            return None;
        }
        let now = Instant::now();
        if self.target.is_none_or(|(p, r, _)| p != point || r != *root) {
            *self = Self {
                target: Some((point, *root, now)),
                ..Self::default()
            };
            return None;
        }
        let (_, root, since) = self.target?;
        if !self.attempted && now.duration_since(since) >= SETTLE {
            self.attempted = true;
            let deadline = now + BUDGET;
            let rx = single_flight(&BUSY, move || query(point, root, deadline))?;
            self.pending = Some((deadline, rx));
        }
        let (deadline, rx) = self.pending.as_ref()?;
        if Instant::now() >= *deadline {
            self.pending = None;
            return None;
        }
        let answer = match rx.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.pending = None;
        answer
    }
}

fn query(point: Point, root: SnapCandidate, deadline: Instant) -> Option<HitChain> {
    let _pixels = PhysicalPixels::enter().ok()?;
    let hwnd = root.hwnd as HWND;
    if !external(hwnd, &[]) || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return None;
    }
    let target = ActiveWindow::inspect(root.hwnd as u64).ok()?;
    if target.rect() != root.rect || owner(hwnd).0 == std::process::id() {
        return None;
    }
    if unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) } < 0 {
        return None;
    }
    let result = walk(point, root, deadline);
    unsafe {
        CoUninitialize();
    }
    if Instant::now() < deadline && target.unchanged() {
        result
    } else {
        None
    }
}

fn walk(point: Point, root: SnapCandidate, deadline: Instant) -> Option<HitChain> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut handle = null_mut();
    if unsafe { UiaNodeFromHandle(root.hwnd as HWND, &mut handle) } < 0 || handle.is_null() {
        return None;
    }
    let mut node = Node(handle);
    let mut clip = root.rect;
    let mut chain = vec![root];
    let mut direction = NavigateDirection_FirstChild;
    // Navigate only below this root. Never hit-test the desktop or the overlay.
    for _ in 0..256 {
        if Instant::now() >= deadline {
            return None;
        }
        let Some(child) = node.navigate(direction) else {
            break;
        };
        if Instant::now() >= deadline {
            return None;
        }
        let rect = child.bounds().and_then(|r| clip.intersection(r));
        node = child;
        if let Some(rect) = rect.filter(|r| r.contains(point.0, point.1)) {
            if rect != clip {
                chain.push(SnapCandidate {
                    rect,
                    kind: CandidateKind::Automation,
                    ..root
                });
                clip = rect;
            }
            direction = NavigateDirection_FirstChild;
        } else {
            direction = NavigateDirection_NextSibling;
        }
    }
    chain.reverse();
    (chain.len() > 1).then_some(chain)
}

struct Node(HUIANODE);
impl Drop for Node {
    fn drop(&mut self) {
        unsafe {
            UiaNodeRelease(self.0);
        }
    }
}
#[derive(Default)]
struct Value(VARIANT);
impl Drop for Value {
    fn drop(&mut self) {
        unsafe {
            VariantClear(&mut self.0);
        }
    }
}

impl Node {
    fn navigate(&self, direction: i32) -> Option<Self> {
        let mut condition = UiaCondition {
            ConditionType: ConditionType_True,
        };
        let mut request = UiaCacheRequest {
            pViewCondition: &mut condition,
            Scope: TreeScope_Element,
            automationElementMode: AutomationElementMode_Full,
            ..Default::default()
        };
        let mut data = null_mut();
        let mut tree = null();
        let mut node = null_mut();
        let mut item = Value::default();
        // UIA returns a 2D SAFEARRAY of VARIANTs. Column zero contains the
        // reference for this single element, with no text or patterns requested.
        unsafe {
            let hr = UiaNavigate(
                self.0,
                direction,
                &mut condition,
                &mut request,
                &mut data,
                &mut tree,
            );
            SysFreeString(tree);
            if data.is_null() {
                return None;
            }
            let ok = hr >= 0
                && SafeArrayGetDim(data) == 2
                && SafeArrayGetElemsize(data) as usize == size_of::<VARIANT>()
                && SafeArrayGetElement(data, [0, 0].as_ptr(), from_mut(&mut item.0).cast()) >= 0
                && UiaHUiaNodeFromVariant(&mut item.0, &mut node) >= 0;
            SafeArrayDestroy(data);
            if !ok || node.is_null() {
                return None;
            }
        }
        Some(Self(node))
    }

    fn bounds(&self) -> Option<ScreenRect> {
        let mut hidden = Value::default();
        unsafe {
            if UiaGetPropertyValue(self.0, UIA_IsOffscreenPropertyId, &mut hidden.0) < 0
                || hidden.0.Anonymous.Anonymous.vt != VT_BOOL
                || hidden.0.Anonymous.Anonymous.Anonymous.boolVal != 0
            {
                return None;
            }
        }
        self.geometry()
    }

    fn geometry(&self) -> Option<ScreenRect> {
        let mut geometry = Value::default();
        let mut dims = [0.0f64; 4];
        // Check the discriminants before reading either VARIANT union.
        unsafe {
            if UiaGetPropertyValue(self.0, UIA_BoundingRectanglePropertyId, &mut geometry.0) < 0
                || geometry.0.Anonymous.Anonymous.vt != (VT_ARRAY | VT_R8)
            {
                return None;
            }
            let array = geometry.0.Anonymous.Anonymous.Anonymous.parray;
            if array.is_null() || SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 8 {
                return None;
            }
            for (i, v) in dims.iter_mut().enumerate() {
                if SafeArrayGetElement(array, &(i as i32), from_mut(v).cast()) < 0 || !v.is_finite()
                {
                    return None;
                }
            }
        }
        let [x, y, w, h] = dims;
        if w <= 0.0
            || h <= 0.0
            || x < i32::MIN as f64
            || y < i32::MIN as f64
            || x + w > i32::MAX as f64
            || y + h > i32::MAX as f64
        {
            return None;
        }
        let (l, t) = (x.floor() as i32, y.floor() as i32);
        Some(ScreenRect::new(
            l,
            t,
            ((x + w).ceil() as i32).abs_diff(l),
            ((y + h).ceil() as i32).abs_diff(t),
        ))
    }
}

#[test]
fn hover_waits_for_settle_and_discards_late_or_moved_results() {
    let root = SnapCandidate {
        hwnd: 4,
        rect: ScreenRect::new(-5, -5, 10, 10),
        kind: CandidateKind::Window,
    };
    let mut hover = UiaHover::default();
    assert!(hover.poll((0, 0), &[root]).is_none());
    assert!(!hover.attempted);
    let pending = || {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(vec![root])).unwrap();
        rx
    };
    hover.target = Some(((0, 0), root, Instant::now() - SETTLE));
    hover.attempted = true;
    hover.pending = Some((Instant::now(), pending()));
    assert!(hover.poll((0, 0), &[root]).is_none());
    assert!(hover.pending.is_none());
    hover.pending = Some((Instant::now() + BUDGET, pending()));
    assert!(hover.poll((1, 0), &[root]).is_none());
    assert!(hover.pending.is_none() && !hover.attempted);
}

#[test]
fn navigate_only_an_owned_offscreen_test_tree() {
    use windows_sys::core::w;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, ShowWindow, MSG, PM_REMOVE,
        SW_SHOWNOACTIVATE, WS_CHILD, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };
    let _pixels = PhysicalPixels::enter().unwrap();
    let left = crate::enumerate_monitors_win32()
        .unwrap()
        .iter()
        .map(|m| m.x)
        .min()
        .unwrap()
        - 400;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            null(),
            WS_POPUP,
            left,
            0,
            200,
            150,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let child = unsafe {
        CreateWindowExW(
            0,
            w!("BUTTON"),
            null(),
            WS_CHILD | WS_VISIBLE,
            20,
            30,
            80,
            25,
            hwnd,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!child.is_null());
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    assert!(!external(hwnd, &[]));
    let id = hwnd as isize;
    let job = std::thread::spawn(move || {
        let _pixels = PhysicalPixels::enter().unwrap();
        unsafe {
            assert!(CoInitializeEx(null(), COINIT_MULTITHREADED as u32) >= 0);
        }
        let mut root = null_mut();
        assert!(unsafe { UiaNodeFromHandle(id as HWND, &mut root) } >= 0 && !root.is_null());
        let result = Node(root)
            .navigate(NavigateDirection_FirstChild)
            .and_then(|c| c.geometry());
        unsafe {
            CoUninitialize();
        }
        result
    });
    let until = Instant::now() + Duration::from_secs(3);
    let mut msg = MSG::default();
    while !job.is_finished() && Instant::now() < until {
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    unsafe {
        DestroyWindow(hwnd);
    }
    assert!(job.is_finished());
    assert_eq!(
        job.join().unwrap(),
        Some(ScreenRect::new(left + 20, 30, 80, 25))
    );
}
