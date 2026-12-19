//! Physical-pixel capture, annotation, hotkeys and clipboard payloads.
//!
//! For an interactive capture, present the immutable [FrozenDesktop] first.
//! Deliver the HWND tree separately with [SelectionSession::set_windows].
//! Feed optional settled UIA geometry to [SelectionSession::set_hit_chain].
//! The host owns mouse capture, IME and the clock for [SelectionSession::tick].
//! On [SelectionAction::Commit], pass the target rectangle and
//! [SelectionSession::scene] to [render_cropped_output] with the same snapshot.
//! [MonitorScope::AllVirtualDesktop] spans every monitor, including black gaps.
pub mod annotations;
pub mod clipboard_sink;
pub mod desktop;
pub mod dpi_geometry;
pub mod frame;
pub mod hotkey;
pub mod overlay;
pub mod window_snap;

pub use annotations::{
    render_cropped_output, Annotation, AnnotationScene, AnnotationTool, Shape, ToolOptions,
};
#[cfg(windows)]
pub use desktop::{
    freeze_desktop, freeze_desktop as capture_virtual_desktop,
    freeze_desktop as capture_VirtualDesktop,
};
pub use desktop::{ColorFormat, FrozenDesktop, MagnifierSample, MonitorRect, Point};
#[cfg(windows)]
pub use window_snap::capture_virtual_rect_win32 as capture_region;

pub use clipboard_sink::{
    build_cf_hdrop_bytes, build_dibv5_bytes, encode_png_bytes, encode_png_optimized,
    ImageEncodeOptions,
};
#[cfg(windows)]
pub use clipboard_sink::{
    read_clipboard_image, write_clipboard_multi_format,
    write_clipboard_multi_format as write_clipboard_bundle,
};
pub use dpi_geometry::{
    Edge, LastRegionMemory, MonitorDescriptor, RegionSelection, ScreenRect, VirtualDesktopTopology,
};
pub use frame::{apply_annotations, AnnotationPrimitive, RgbaFrame, MAGNIFIER_SCALE};
pub use hotkey::{detect_hotkey_conflicts, parse_hotkey, Hotkey, HotkeyConflict, Modifiers};
#[cfg(windows)]
pub use overlay::select_region_interactive_win32;
pub use overlay::{
    hit_test_handle, MagnifierHud, OverlayAnnotation, OverlayKey, OverlaySession, OverlayStatus,
    OverlayTool, ResizeHandle, SelectionAction, SelectionKey, SelectionMode, SelectionSession,
    SelectionState, SelectionTarget, TargetKind,
};
pub use snap_types::{CaptureMode, CapturedFrameMeta, MonitorScope, SnapError};
#[cfg(windows)]
pub use window_snap::{
    active_window_target, capture_active_window, capture_virtual_rect_win32, capture_window_win32,
    enumerate_monitors_win32, enumerate_window_tree_win32, enumerate_windows_and_controls_win32,
    get_shadowless_window_rect, pick_window_or_control_at_cursor_win32, ActiveWindow, UiaHover,
};
pub use window_snap::{
    flat_hit_chain, hit_chain, hit_test_target, CandidateKind, HitChain, SnapCandidate,
    SyntheticCaptureBackend, WindowCandidate, WindowNode,
};
