//! Clipboard wire formats. The encoders are independent of the Windows clipboard.
use crate::{RgbaFrame, SnapError};
use std::path::PathBuf;

fn pixels_per_meter(dpi: u32) -> u32 {
    // 1 inch = 0.0254 meters. Round to the nearest whole pixel per meter.
    ((u64::from(dpi) * 10_000 + 127) / 254).min(i32::MAX as u64) as u32
}

/// Packed BITMAPV5HEADER followed by top-down BGRA pixels (no BMP file header).
/// Returns an empty buffer if the frame cannot be represented as a DIB.
pub fn build_dibv5_bytes(frame: &RgbaFrame) -> Vec<u8> {
    if frame.validate().is_err() || frame.pixels.len() > u32::MAX as usize {
        return Vec::new();
    }
    let mut bytes = Vec::with_capacity(124 + frame.pixels.len());
    bytes.resize(124, 0);
    bytes[0..4].copy_from_slice(&124_u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&frame.width.to_le_bytes());
    bytes[8..12].copy_from_slice(&(-(frame.height as i32)).to_le_bytes());
    bytes[12..14].copy_from_slice(&1_u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&32_u16.to_le_bytes());
    bytes[16..20].copy_from_slice(&3_u32.to_le_bytes()); // BI_BITFIELDS
    bytes[20..24].copy_from_slice(&(frame.pixels.len() as u32).to_le_bytes());
    bytes[24..28].copy_from_slice(&pixels_per_meter(frame.dpi_x).to_le_bytes());
    bytes[28..32].copy_from_slice(&pixels_per_meter(frame.dpi_y).to_le_bytes());
    bytes[40..44].copy_from_slice(&0x00ff_0000_u32.to_le_bytes());
    bytes[44..48].copy_from_slice(&0x0000_ff00_u32.to_le_bytes());
    bytes[48..52].copy_from_slice(&0x0000_00ff_u32.to_le_bytes());
    bytes[52..56].copy_from_slice(&0xff00_0000_u32.to_le_bytes());
    bytes[56..60].copy_from_slice(&0x7352_4742_u32.to_le_bytes()); // LCS_sRGB
    bytes[108..112].copy_from_slice(&4_u32.to_le_bytes()); // LCS_GM_IMAGES
    for p in frame.pixels.chunks_exact(4) {
        bytes.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    bytes
}

pub fn encode_png_bytes(frame: &RgbaFrame) -> Result<Vec<u8>, SnapError> {
    frame.validate()?;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_pixel_dims(Some(png::PixelDimensions {
        xppu: pixels_per_meter(frame.dpi_x),
        yppu: pixels_per_meter(frame.dpi_y),
        unit: png::Unit::Meter,
    }));
    let io_error = |e: png::EncodingError| SnapError::IoError(e.to_string());
    let mut writer = encoder.write_header().map_err(io_error)?;
    writer.write_image_data(&frame.pixels).map_err(io_error)?;
    writer.finish().map_err(io_error)?;
    Ok(bytes)
}

/// DROPFILES followed by a double-NUL-terminated UTF-16LE list.
/// Reject empty paths, embedded NULs and unrepresentable paths with an empty buffer.
pub fn build_cf_hdrop_bytes(files: &[PathBuf]) -> Vec<u8> {
    let mut bytes = vec![0; 20];
    bytes[..4].copy_from_slice(&20_u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&1_u32.to_le_bytes());
    for file in files {
        if file.as_os_str().is_empty() {
            return Vec::new();
        }
        #[cfg(windows)]
        let units = {
            use std::os::windows::ffi::OsStrExt;
            file.as_os_str().encode_wide()
        };
        #[cfg(not(windows))]
        let units = match file.to_str() {
            Some(s) => s.encode_utf16(),
            None => return Vec::new(),
        };
        for unit in units {
            if unit == 0 {
                return Vec::new();
            }
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    if files.is_empty() {
        bytes.extend_from_slice(&[0, 0]);
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

#[cfg(windows)]
pub use win32::write_clipboard_multi_format;

#[cfg(windows)]
mod win32 {
    use super::{build_cf_hdrop_bytes, build_dibv5_bytes, encode_png_bytes};
    use crate::{RgbaFrame, SnapError};
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::time::Duration;
    use windows_sys::core::w;
    use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, SetLastError, HGLOBAL, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };
    use windows_sys::Win32::System::Ole::{CF_DIBV5, CF_HDROP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    fn failed(api: &str) -> SnapError {
        SnapError::IoError(format!("{api}: {}", std::io::Error::last_os_error()))
    }

    struct Payload(HGLOBAL);

    impl Payload {
        fn new(bytes: &[u8]) -> Result<Self, SnapError> {
            if bytes.is_empty() {
                return Err(SnapError::IoError("invalid clipboard payload".into()));
            }
            // Clipboard memory must be movable and unlocked before ownership transfer.
            unsafe {
                let data = Self(GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()));
                if data.0.is_null() {
                    return Err(failed("GlobalAlloc"));
                }
                let dest = GlobalLock(data.0);
                if dest.is_null() {
                    return Err(failed("GlobalLock"));
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest.cast(), bytes.len());
                // The final successful unlock returns zero with ERROR_SUCCESS.
                SetLastError(0);
                if GlobalUnlock(data.0) == 0 && GetLastError() != 0 {
                    return Err(failed("GlobalUnlock"));
                }
                Ok(data)
            }
        }
    }

    impl Drop for Payload {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    GlobalFree(self.0);
                }
            }
        }
    }

    struct Owner(HWND);

    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }

    impl Owner {
        fn new() -> Result<Self, SnapError> {
            // A null owner would leave SetClipboardData without an owner after EmptyClipboard.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            if hwnd.is_null() {
                return Err(failed("CreateWindowExW"));
            }
            Ok(Self(hwnd))
        }

        fn publish(&self, payloads: Vec<(u32, Payload)>) -> Result<(), SnapError> {
            for delay in [0, 5, 10, 20, 40] {
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                if unsafe { OpenClipboard(self.0) } != 0 {
                    let result = publish_open(payloads);
                    if unsafe { CloseClipboard() } == 0 && result.is_ok() {
                        return Err(failed("CloseClipboard"));
                    }
                    return result;
                }
            }
            Err(SnapError::ClipboardBusy)
        }
    }

    fn publish_open(payloads: Vec<(u32, Payload)>) -> Result<(), SnapError> {
        if unsafe { EmptyClipboard() } == 0 {
            return Err(failed("EmptyClipboard"));
        }
        for (format, data) in payloads {
            if unsafe { SetClipboardData(format, data.0) }.is_null() {
                let error = failed("SetClipboardData");
                // Do not expose a partial set. Win32 cannot recover the previous clipboard.
                unsafe {
                    EmptyClipboard();
                }
                return Err(error);
            }
            // Successful SetClipboardData transfers ownership to Windows.
            std::mem::forget(data);
        }
        Ok(())
    }

    fn prepare_payloads(
        frame: &RgbaFrame,
        file: Option<&Path>,
    ) -> Result<Vec<(u32, Payload)>, SnapError> {
        frame.validate()?;
        let png = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if png == 0 {
            return Err(failed("RegisterClipboardFormatW"));
        }
        let mut payloads = Vec::with_capacity(3);
        payloads.push((
            u32::from(CF_DIBV5),
            Payload::new(&build_dibv5_bytes(frame))?,
        ));
        payloads.push((png, Payload::new(&encode_png_bytes(frame)?)?));
        if let Some(path) = file {
            let path = std::path::absolute(path).map_err(|e| SnapError::IoError(e.to_string()))?;
            payloads.push((
                u32::from(CF_HDROP),
                Payload::new(&build_cf_hdrop_bytes(&[path]))?,
            ));
        }
        Ok(payloads)
    }

    /// Prepare every format before acquiring the clipboard. Publish all of them
    /// under one lock, with up to 75 ms of backoff if another process holds it.
    /// Failure after EmptyClipboard cannot restore the previous clipboard contents.
    pub fn write_clipboard_multi_format(
        frame: &RgbaFrame,
        file: Option<&Path>,
    ) -> Result<(), SnapError> {
        let payloads = prepare_payloads(frame, file)?;
        Owner::new()?.publish(payloads)
    }

    #[test]
    fn native_payloads_are_ready_before_opening_the_clipboard() {
        use windows_sys::Win32::System::Memory::GlobalSize;

        let frame = RgbaFrame::new(1, 1, 192, 192, vec![1, 2, 3, 255]).unwrap();
        let path = std::path::absolute("capture.png").unwrap();
        let payloads = prepare_payloads(&frame, Some(&path)).unwrap();
        let expected = [
            (u32::from(CF_DIBV5), build_dibv5_bytes(&frame)),
            (
                unsafe { RegisterClipboardFormatW(w!("PNG")) },
                encode_png_bytes(&frame).unwrap(),
            ),
            (u32::from(CF_HDROP), build_cf_hdrop_bytes(&[path])),
        ];
        assert_eq!(payloads.len(), expected.len());
        for ((id, data), (format, bytes)) in payloads.iter().zip(expected) {
            assert_eq!(*id, format);
            unsafe {
                assert!(GlobalSize(data.0) >= bytes.len());
                let ptr = GlobalLock(data.0);
                assert!(!ptr.is_null());
                let actual = std::slice::from_raw_parts(ptr.cast::<u8>(), bytes.len()).to_vec();
                GlobalUnlock(data.0);
                assert_eq!(actual, bytes);
            }
        }
        assert_eq!(prepare_payloads(&frame, None).unwrap().len(), 2);
        // Create and destroy only our message-only window. Never empty the user's clipboard.
        drop(Owner::new().unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame() -> RgbaFrame {
        RgbaFrame::new(1, 2, 96, 144, vec![1, 2, 3, 4, 10, 20, 30, 255]).unwrap()
    }

    fn field(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn dibv5_has_exact_header_masks_and_top_down_bgra() {
        let b = build_dibv5_bytes(&frame());
        assert_eq!(b.len(), 124 + 8);
        assert_eq!(field(&b, 0), 124);
        assert_eq!(field(&b, 4), 1);
        assert_eq!(field(&b, 8) as i32, -2);
        assert_eq!(&b[12..16], &[1, 0, 32, 0]);
        assert_eq!(field(&b, 16), 3);
        assert_eq!(field(&b, 20), 8);
        assert_eq!((field(&b, 24), field(&b, 28)), (3780, 5669));
        assert_eq!(field(&b, 40), 0x00ff0000);
        assert_eq!(field(&b, 44), 0x0000ff00);
        assert_eq!(field(&b, 48), 0x000000ff);
        assert_eq!(field(&b, 52), 0xff000000);
        assert_eq!(field(&b, 56), 0x73524742);
        assert_eq!(&b[60..108], &[0; 48]);
        assert_eq!(field(&b, 108), 4);
        assert_eq!(&b[112..124], &[0; 12]);
        assert_eq!(&b[124..], &[3, 2, 1, 4, 30, 20, 10, 255]);
    }

    #[test]
    fn png_decodes_losslessly_with_both_physical_resolutions() {
        let original = frame();
        let png = encode_png_bytes(&original).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
        let dims = reader.info().pixel_dims.unwrap();
        assert_eq!(
            (dims.xppu, dims.yppu, dims.unit),
            (3780, 5669, png::Unit::Meter)
        );
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!((info.width, info.height), (1, 2));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&bytes[..info.buffer_size()], &original.pixels);
    }

    #[test]
    fn encoders_reject_invalid_pixel_buffers() {
        let mut f = frame();
        f.width = 2;
        assert!(build_dibv5_bytes(&f).is_empty());
        assert!(encode_png_bytes(&f).is_err());
    }

    #[test]
    fn dropfiles_header_and_utf16_list_include_exactly_two_trailing_nuls() {
        let paths = [PathBuf::from(r"C:\图\📷.png"), PathBuf::from(r"D:\a b.png")];
        let bytes = build_cf_hdrop_bytes(&paths);
        assert_eq!(field(&bytes, 0), 20);
        assert_eq!(&bytes[4..16], &[0; 12]);
        assert_eq!(field(&bytes, 16), 1);
        let expected: Vec<_> = "C:\\图\\📷.png\0D:\\a b.png\0\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(&bytes[20..], expected);
    }

    #[test]
    fn empty_list_is_terminated_and_paths_cannot_inject_extra_entries() {
        assert_eq!(&build_cf_hdrop_bytes(&[])[20..], &[0; 4]);
        assert!(build_cf_hdrop_bytes(&[PathBuf::from("one\0two")]).is_empty());
        assert!(build_cf_hdrop_bytes(&[PathBuf::new()]).is_empty());
    }
}
