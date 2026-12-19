//! Wave A clipboard adapter. Never follow a shell path or a URL.
use snap_capture::RgbaFrame;
use std::{
    io::{self, Cursor},
    ptr::{copy_nonoverlapping, null_mut},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND},
        System::{
            DataExchange as de, Memory as mem,
            Ole::{CF_DIB, CF_DIBV5, CF_UNICODETEXT},
        },
    },
};

const LIMIT: usize = 256 * 1024 * 1024;
fn check(w: u32, h: u32) -> Option<usize> {
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    (w.max(h) <= 32768 && n > 0 && n <= LIMIT).then_some(n)
}
pub fn png(bytes: &[u8]) -> Option<RgbaFrame> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits { bytes: LIMIT });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.animation_control.is_some() {
        return None;
    }
    let len = check(info.width, info.height)?;
    let mut buf = vec![0; reader.output_buffer_size().filter(|&n| n <= len)?];
    let out = reader.next_frame(&mut buf).ok()?;
    let mut pixels = Vec::with_capacity(len);
    use png::ColorType;
    for p in buf[..out.buffer_size()].chunks_exact(out.color_type.samples()) {
        pixels.extend(match out.color_type {
            ColorType::Rgb => [p[0], p[1], p[2], 255],
            ColorType::Rgba => [p[0], p[1], p[2], p[3]],
            ColorType::Grayscale => [p[0], p[0], p[0], 255],
            ColorType::GrayscaleAlpha => [p[0], p[0], p[0], p[1]],
            ColorType::Indexed => return None,
        })
    }
    RgbaFrame::new(out.width, out.height, 96, 96, pixels).ok()
}
fn dib(bytes: &[u8]) -> Option<RgbaFrame> {
    let word = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    let header = word(0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || word(32)? != 0 {
        return None;
    }
    let width = word(4)?;
    let height = word(8)? as i32;
    let h = height.unsigned_abs();
    let len = check(width, h)?;
    let bpp = word(12)? >> 16;
    if word(12)? & 0xffff != 1 || !matches!(bpp, 24 | 32) {
        return None;
    }
    let compression = word(16)?;
    let mut offset = header;
    if compression == 3 && bpp == 32 {
        if (word(40)?, word(44)?, word(48)?) != (0xff0000, 0xff00, 0xff) {
            return None;
        }
        if header == 40 {
            offset += 12
        }
    } else if compression != 0 {
        return None;
    }
    if header == 124 && word(116)? != 0 {
        return None;
    }
    let bytes_per_px = bpp as usize / 8;
    let stride = (width as usize * bytes_per_px).next_multiple_of(4);
    let bits = bytes.get(offset..offset + stride * h as usize)?;
    let alpha = bpp == 32
        && ((header >= 56 && word(52)? == 0xff000000)
            || (compression == 0 && bits.chunks_exact(4).any(|p| p[3] != 0)));
    let mut pixels = Vec::with_capacity(len);
    for y in 0..h {
        let start = (if height < 0 { y } else { h - 1 - y }) as usize * stride;
        for p in bits[start..start + width as usize * bytes_per_px].chunks_exact(bytes_per_px) {
            pixels.extend([p[2], p[1], p[0], if alpha { p[3] } else { 255 }]);
        }
    }
    RgbaFrame::new(width, h, 96, 96, pixels).ok()
}
pub fn png_format() -> u16 {
    unsafe { de::RegisterClipboardFormatW(w!("PNG")) as u16 }
}
struct Open;
impl Open {
    fn new(hwnd: HWND) -> io::Result<Self> {
        for delay in [0, 5, 10, 20, 40] {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            if unsafe { de::OpenClipboard(hwnd) != 0 } {
                return Ok(Self);
            }
        }
        Err(io::Error::other("剪贴板忙，请重试"))
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            de::CloseClipboard();
        }
    }
}
pub fn read() -> io::Result<RgbaFrame> {
    for format in [png_format(), CF_DIBV5, CF_DIB] {
        let bytes = unsafe {
            let _open = Open::new(null_mut())?;
            if format == 0 || de::IsClipboardFormatAvailable(format as u32) == 0 {
                continue;
            }
            let handle = de::GetClipboardData(format as u32);
            if handle.is_null() {
                continue;
            }
            let size = mem::GlobalSize(handle);
            if size == 0 || size > LIMIT {
                continue;
            }
            let p = mem::GlobalLock(handle);
            if p.is_null() {
                continue;
            }
            let bytes = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
            mem::GlobalUnlock(handle);
            bytes
        };
        if let Some(frame) = if format == CF_DIBV5 || format == CF_DIB {
            dib(&bytes)
        } else {
            png(&bytes)
        } {
            return Ok(frame);
        }
    }
    Err(io::Error::other("剪贴板中没有图片"))
}
pub fn global(bytes: &[u8]) -> io::Result<HGLOBAL> {
    unsafe {
        let h = mem::GlobalAlloc(mem::GMEM_MOVEABLE, bytes.len());
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let p = mem::GlobalLock(h);
        if p.is_null() {
            GlobalFree(h);
            return Err(io::Error::last_os_error());
        }
        copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
        mem::GlobalUnlock(h);
        Ok(h)
    }
}
pub fn text(hwnd: HWND, value: &str) -> io::Result<()> {
    let bytes = super::wide(value)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let _open = Open::new(hwnd)?;
    let h = global(&bytes)?;
    unsafe {
        if de::EmptyClipboard() == 0 || de::SetClipboardData(CF_UNICODETEXT as u32, h).is_null() {
            GlobalFree(h);
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[test]
fn decodes_rgba_and_rejects_truncated_or_oversized_dib() {
    let f = RgbaFrame::new(3, 2, 96, 96, [10, 20, 30, 123].repeat(6)).unwrap();
    assert_eq!(
        png(&snap_capture::encode_png_bytes(&f).unwrap()).unwrap(),
        f
    );
    let mut d = snap_capture::build_dibv5_bytes(&f);
    assert_eq!(dib(&d).unwrap(), f);
    assert!(dib(&d[..d.len() - 1]).is_none());
    d[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
    assert!(dib(&d).is_none());
    let mut d = vec![0; 40];
    d[0] = 40;
    d[4] = 1;
    d[8] = 2;
    d[12] = 1;
    d[14] = 24;
    d.extend([1, 2, 3, 0, 4, 5, 6, 0]);
    assert_eq!(dib(&d).unwrap().pixels, [6, 5, 4, 255, 3, 2, 1, 255]);
}
