//! Physical-pixel capture, annotation, hotkeys and clipboard payloads.
pub mod clipboard_sink;
pub mod dpi_geometry;
pub mod frame;
pub mod hotkey;
pub mod window_snap;

#[cfg(windows)]
pub use clipboard_sink::write_clipboard_multi_format;
pub use clipboard_sink::{build_cf_hdrop_bytes, build_dibv5_bytes, encode_png_bytes};
pub use dpi_geometry::{
    Edge, LastRegionMemory, MonitorDescriptor, RegionSelection, ScreenRect, VirtualDesktopTopology,
};
pub use frame::{apply_annotations, AnnotationPrimitive, RgbaFrame, MAGNIFIER_SCALE};
pub use hotkey::{detect_hotkey_conflicts, parse_hotkey, Hotkey, HotkeyConflict, Modifiers};
pub use snap_types::{CaptureMode, CapturedFrameMeta, MonitorScope, SnapError};
#[cfg(windows)]
pub use window_snap::{
    capture_virtual_rect_win32, enumerate_monitors_win32, get_shadowless_window_rect,
};
pub use window_snap::{hit_test_target, SyntheticCaptureBackend, WindowCandidate};
