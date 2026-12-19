//! One acquisition, one ordered sequence and independent Word and Excel positions.
use std::path::PathBuf;

use snap_capture::{encode_png_optimized, ImageEncodeOptions, RgbaFrame, ScreenRect};
use snap_office::{dispatch_office_capture, write_capture, OfficeInsertReport, OfficeTarget};
use snap_types::{CapturedFrameMeta, CursorSnapshot, OutputProfile, SnapError};

use crate::{format_pill_badge, CursorController};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotExecutionSummary {
    pub seq: u32,
    pub meta: CapturedFrameMeta,
    pub saved_file: Option<PathBuf>,
    pub clipboard_written: bool,
    pub word_report: Option<OfficeInsertReport>,
    pub excel_report: Option<OfficeInsertReport>,
    pub snapshot: CursorSnapshot,
    pub pill_badge: String,
}

fn synthetic_frame(width: u32, height: u32) -> Result<RgbaFrame, SnapError> {
    let len = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .filter(|&n| n != 0)
        .ok_or_else(|| SnapError::CaptureFailed("empty or oversized synthetic frame".into()))?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len as usize)
        .map_err(|e| SnapError::CaptureFailed(e.to_string()))?;
    // A repeatable two-axis ramp makes orientation and cropping visible in exports.
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&[x as u8, y as u8, 160, 255]);
        }
    }
    RgbaFrame::new(width, height, 96, 96, pixels)
}

#[cfg(windows)]
fn desktop_frame(
    mode: snap_types::CaptureMode,
    rect: Option<ScreenRect>,
    title: &mut String,
    cursor: &mut CursorController,
    interactive_ui: bool,
) -> Result<RgbaFrame, SnapError> {
    use snap_capture::{
        capture_virtual_rect_win32, capture_window_win32, enumerate_monitors_win32,
        overlay::select_region_interactive_win32, pick_window_or_control_at_cursor_win32,
        VirtualDesktopTopology,
    };
    use snap_types::{CaptureMode, MonitorScope};
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetPhysicalCursorPos, GetWindowTextW,
    };

    if let Some(rect) = rect {
        let frame = capture_virtual_rect_win32(rect)?;
        cursor.last_region = Some(rect.into());
        return Ok(frame);
    }
    let cursor_position = || {
        let mut pt = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut pt) } == 0 {
            return Err(SnapError::CaptureFailed("cannot locate cursor".into()));
        }
        Ok(pt)
    };
    let scope = match mode {
        CaptureMode::ActiveWindowShadowless => {
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.is_null() {
                return Err(SnapError::CaptureFailed("no target window".into()));
            }
            if title.is_empty() {
                let mut buf = [0u16; 512];
                // GetWindowTextW writes at most buf.len() UTF-16 units including the NUL.
                let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
                *title = String::from_utf16_lossy(&buf[..n as usize]);
            }
            return capture_window_win32(hwnd as u64);
        }
        CaptureMode::WindowOrControlPicker => {
            let (bounds, _, picked_title) = pick_window_or_control_at_cursor_win32(None)?;
            if title.is_empty() {
                *title = picked_title;
            }
            return capture_virtual_rect_win32(bounds);
        }
        CaptureMode::FullScreen(scope) => scope,
        CaptureMode::RegionInteractive | CaptureMode::RepeatLastRegion => {
            if mode == CaptureMode::RepeatLastRegion {
                if let Some(last) = cursor.last_region {
                    return capture_virtual_rect_win32(last.into());
                }
            }
            if interactive_ui {
                let (frame, selected) =
                    select_region_interactive_win32(cursor.last_region.map(Into::into))?
                        .ok_or_else(|| SnapError::CaptureFailed("capture cancelled".into()))?;
                cursor.last_region = Some(selected.into());
                return Ok(frame);
            }
            MonitorScope::PrimaryMonitor
        }
    };
    let topology = VirtualDesktopTopology::new(enumerate_monitors_win32()?)?;
    let bounds = match scope {
        MonitorScope::AllVirtualDesktop => topology.bounds(),
        MonitorScope::CursorMonitor => {
            let pt = cursor_position()?;
            topology
                .monitor_at(pt.x, pt.y)
                .ok_or_else(|| SnapError::CaptureFailed("cursor outside displays".into()))?
                .bounds()
        }
        MonitorScope::PrimaryMonitor => topology
            .monitors()
            .iter()
            .find(|m| m.is_primary)
            .ok_or_else(|| SnapError::CaptureFailed("no primary display".into()))?
            .bounds(),
    };
    capture_virtual_rect_win32(bounds)
}

/// An explicit rectangle overrides the profile mode. Synthetic shots use fixed
/// pixels and epoch metadata without consulting the desktop, cursor or clock.
/// Each completed sink keeps its position even if a subsequent sink fails.
pub fn execute_capture_shot(
    profile: &OutputProfile,
    cursor: &mut CursorController,
    rect: Option<ScreenRect>,
    synthetic_size: Option<(u32, u32)>,
    window_title: &str,
    allow_clipboard: bool,
) -> Result<ShotExecutionSummary, SnapError> {
    execute_capture_shot_with_options(
        profile,
        cursor,
        rect,
        synthetic_size,
        window_title,
        allow_clipboard,
        ImageEncodeOptions::default(),
        false,
    )
}

/// Interactive selection is opt-in for unattended callers. The encoded frame
/// determines the dimensions for every sink, including the clipboard.
#[allow(clippy::too_many_arguments)]
pub fn execute_capture_shot_with_options(
    profile: &OutputProfile,
    cursor: &mut CursorController,
    rect: Option<ScreenRect>,
    synthetic_size: Option<(u32, u32)>,
    window_title: &str,
    allow_clipboard: bool,
    encode_opts: ImageEncodeOptions,
    interactive_ui: bool,
) -> Result<ShotExecutionSummary, SnapError> {
    #[cfg(not(windows))]
    let _ = interactive_ui;
    let copy = profile.copy_to_clipboard && allow_clipboard;
    #[cfg(not(windows))]
    if copy {
        return Err(SnapError::CaptureFailed(
            "clipboard output requires Windows; use --no-clipboard".into(),
        ));
    }
    let (frame, title, date_ymd, timestamp_hms) = if let Some((w, h)) = synthetic_size {
        if rect.is_some() {
            return Err(SnapError::CaptureFailed(
                "--rect and --synthetic are mutually exclusive".into(),
            ));
        }
        (
            synthetic_frame(w, h)?,
            window_title.to_owned(),
            "1970-01-01".to_owned(),
            "00:00:00".to_owned(),
        )
    } else {
        #[cfg(not(windows))]
        return Err(SnapError::CaptureFailed(
            "desktop capture requires Windows; use --synthetic WxH".into(),
        ));
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::SYSTEMTIME;
            use windows_sys::Win32::System::SystemInformation::GetLocalTime;

            let mut title = window_title.to_owned();
            let frame = desktop_frame(profile.mode, rect, &mut title, cursor, interactive_ui)?;
            let mut time = SYSTEMTIME::default();
            unsafe { GetLocalTime(&mut time) };
            (
                frame,
                title,
                format!("{:04}-{:02}-{:02}", time.wYear, time.wMonth, time.wDay),
                format!("{:02}:{:02}:{:02}", time.wHour, time.wMinute, time.wSecond),
            )
        }
    };
    let (png, encoded) = encode_png_optimized(&frame, encode_opts)?;
    drop(frame);
    let meta = CapturedFrameMeta {
        width_px: encoded.width,
        height_px: encoded.height,
        dpi_x: encoded.dpi_x,
        dpi_y: encoded.dpi_y,
        window_title: title,
        date_ymd,
        timestamp_hms,
    };
    let saved = profile
        .file_sink
        .as_ref()
        .map(|rule| write_capture(rule, &png, &meta, profile.mode, cursor.next_seq))
        .transpose()?;
    // AutoIncrement can skip an occupied filename. Captions and companion
    // cells must reference the sequence that was actually published.
    let seq = saved.as_ref().map_or(cursor.next_seq, |file| file.seq);
    let saved_file = saved.map(|file| file.path);
    let next = seq.saturating_add(1);
    if saved_file.is_some() {
        cursor.next_seq = next;
    }
    #[cfg(windows)]
    if copy {
        snap_capture::write_clipboard_multi_format(&encoded, saved_file.as_deref())?;
        cursor.next_seq = next;
    }
    drop(encoded);

    let mut insert = |target, index: &mut u32| {
        let report = dispatch_office_capture(target, &png, &meta, seq, *index)?;
        // Offline packages own their insertion count. Only COM uses the live cursor.
        *index = match &report {
            OfficeInsertReport::Word(r) => r.total_images,
            OfficeInsertReport::Excel(r) => r.total_images,
            OfficeInsertReport::LiveCom => index.saturating_add(1),
        };
        cursor.next_seq = next;
        Ok::<_, SnapError>(report)
    };
    // The default Word caption uses {proj}, which belongs to the file rule
    // and is unavailable to the Office engine's frame-only template renderer.
    let mut word = profile.word_sink.clone();
    if let (Some(caption), Some(file)) = (
        word.as_mut()
            .and_then(|rule| rule.caption_template.as_mut()),
        &profile.file_sink,
    ) {
        *caption = caption.replace("{proj}", &file.project_prefix);
    }
    let word_report = word
        .as_ref()
        .map(|rule| insert(OfficeTarget::Word(rule), &mut cursor.word_index))
        .transpose()?;
    let excel_report = profile
        .excel_sink
        .as_ref()
        .map(|rule| insert(OfficeTarget::Excel(rule), &mut cursor.excel_index))
        .transpose()?;
    // A successful encode-only shot also consumes a sequence.
    cursor.next_seq = next;
    let snapshot = cursor.snapshot_for_profile(profile);
    Ok(ShotExecutionSummary {
        seq,
        meta,
        saved_file,
        clipboard_written: copy,
        word_report,
        excel_report,
        pill_badge: format_pill_badge(&snapshot),
        snapshot,
    })
}
