//! Decoders for untrusted, in-memory clipboard data. No filenames or color profile loading.
use crate::{RgbaFrame, SnapError};
use std::io::Cursor;

pub(super) const MAX_BYTES: usize = 256 << 20;

fn invalid() -> SnapError {
    SnapError::IoError("invalid or unsupported clipboard image".into())
}

fn image_len(width: u32, height: u32) -> Result<usize, SnapError> {
    if width > 32768 || height > 32768 {
        return Err(invalid());
    }
    let len = crate::frame::byte_len(width, height)?;
    (len <= MAX_BYTES).then_some(len).ok_or_else(invalid)
}

fn dpi(ppm: u32) -> u32 {
    if ppm == 0 || ppm > i32::MAX as u32 {
        96
    } else {
        ((u64::from(ppm) * 254 + 5000) / 10000).max(1) as u32
    }
}

/// Decode a static PNG, including indexed colors, tRNS and 16-bit samples.
pub fn decode_png_image(bytes: &[u8]) -> Result<RgbaFrame, SnapError> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let header = decoder.read_header_info().map_err(|_| invalid())?;
    let len = image_len(header.width, header.height)?;
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    if reader.info().animation_control.is_some() || reader.info().frame_control.is_some() {
        return Err(invalid());
    }
    let (dx, dy) = reader
        .info()
        .pixel_dims
        .filter(|d| d.unit == png::Unit::Meter)
        .map_or((96, 96), |d| (dpi(d.xppu), dpi(d.yppu)));
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|_| invalid())?;
    pixels.resize(len, 0);
    let info = reader.next_frame(&mut pixels).map_err(|_| invalid())?;
    reader.finish().map_err(|_| invalid())?;
    // Expand backwards in the same allocation. No second image-sized buffer.
    let channels = info.color_type.samples();
    if info.bit_depth != png::BitDepth::Eight
        || info.color_type == png::ColorType::Indexed
        || info.buffer_size() != len / 4 * channels
    {
        return Err(invalid());
    }
    if channels < 4 {
        for i in (0..len / 4).rev() {
            let j = i * channels;
            let gray = pixels[j];
            let rgba = match channels {
                1 => [gray, gray, gray, 255],
                2 => [gray, gray, gray, pixels[j + 1]],
                _ => [pixels[j], pixels[j + 1], pixels[j + 2], 255],
            };
            pixels[4 * i..4 * i + 4].copy_from_slice(&rgba);
        }
    }
    RgbaFrame::new(info.width, info.height, dx, dy, pixels)
}

/// Packed, uncompressed Windows INFO/V2/V3/V4/V5 DIB. BI_RGB 32-bit's
/// reserved byte is not alpha. Only an explicit alpha mask denotes transparency.
pub fn decode_dib_image(bytes: &[u8]) -> Result<RgbaFrame, SnapError> {
    if !(40..=MAX_BYTES).contains(&bytes.len()) {
        return Err(invalid());
    }
    // Fixed fields are read only after checking their complete header/mask span.
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let header = word(0) as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124)
        || bytes.len() < header
        || (header == 124 && (word(112) != 0 || word(116) != 0))
    {
        return Err(invalid());
    }
    let width = word(4);
    let signed_height = word(8) as i32;
    let height = signed_height.unsigned_abs();
    let len = image_len(width, height)?;
    let depth = word(12) >> 16;
    let mode = word(16);
    if word(12) & 0xffff != 1 || !matches!((depth, mode), (16 | 32, 0 | 3 | 6) | (24, 0)) {
        return Err(invalid());
    }
    let mut offset = header;
    let mut masks = if depth == 16 {
        [0x7c00, 0x03e0, 0x001f, 0]
    } else {
        [0xff0000, 0xff00, 0xff, 0]
    };
    if mode != 0 {
        if header == 40 {
            offset += if mode == 6 { 16 } else { 12 };
        }
        if bytes.len() < offset || (mode == 6 && offset < 56) {
            return Err(invalid());
        }
        masks = [
            word(40),
            word(44),
            word(48),
            if offset >= 56 { word(52) } else { 0 },
        ];
    } else if header >= 52 {
        // BI_RGB has fixed color order. Some V5 producers also declare alpha.
        let rgb = [word(40), word(44), word(48)];
        if rgb != [0; 3] && rgb != masks[..3] {
            return Err(invalid());
        }
        if header >= 56 {
            masks[3] = word(52);
        }
    }
    let mut used = 0;
    for (i, &mask) in masks.iter().enumerate() {
        if i == 3 && mask == 0 && mode != 6 {
            continue;
        }
        if mask == 0
            || mask & used != 0
            || mask.leading_zeros() < 32 - depth
            || mask.count_ones() != 32 - mask.leading_zeros() - mask.trailing_zeros()
        {
            return Err(invalid());
        }
        used |= mask;
    }
    let n = (depth / 8) as usize;
    let stride = (width as usize * n).next_multiple_of(4);
    let size = stride.checked_mul(height as usize).ok_or_else(invalid)?;
    offset = offset
        .checked_add((word(32) as usize).checked_mul(4).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    if word(20) != 0 && word(20) as usize != size
        || offset > bytes.len()
        || bytes.len() - offset < size
    {
        return Err(invalid());
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|_| invalid())?;
    for y in 0..height as usize {
        let row = if signed_height < 0 {
            y
        } else {
            height as usize - 1 - y
        };
        let start = offset + row * stride;
        for pixel in bytes[start..start + width as usize * n].chunks_exact(n) {
            let mut raw = [0; 4];
            raw[..n].copy_from_slice(pixel);
            let raw = u32::from_le_bytes(raw);
            pixels.extend(masks.map(|mask| {
                if mask == 0 {
                    return 255;
                }
                let max = u64::from(mask >> mask.trailing_zeros());
                let value = u64::from((raw & mask) >> mask.trailing_zeros());
                ((value * 255 + max / 2) / max) as u8
            }));
        }
    }
    RgbaFrame::new(width, height, dpi(word(24)), dpi(word(28)), pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_dibv5_bytes, encode_png_bytes, encode_png_optimized, ImageEncodeOptions};

    #[test]
    fn roundtrip_alpha_resolution_rgb_and_all_truncations() {
        let mut f = RgbaFrame::new(2, 1, 96, 144, vec![255, 12, 14, 0, 9, 8, 7, 129]).unwrap();
        let png = encode_png_bytes(&f).unwrap();
        let dib = build_dibv5_bytes(&f);
        assert_eq!(decode_png_image(&png).unwrap(), f);
        assert_eq!(decode_dib_image(&dib).unwrap(), f);
        for end in 0..dib.len() {
            assert!(decode_dib_image(&dib[..end]).is_err());
        }
        for end in 0..png.len() {
            assert!(decode_png_image(&png[..end]).is_err());
        }
        f.pixels[3] = 255;
        f.pixels[7] = 255;
        let (rgb, _) = encode_png_optimized(&f, ImageEncodeOptions::default()).unwrap();
        assert_eq!(decode_png_image(&rgb).unwrap(), f);
    }

    #[test]
    fn padded_bottom_up_bgr_and_rgb565_external_masks() {
        let mut b = vec![0; 40];
        b[0] = 40;
        b[4] = 1;
        b[8] = 2;
        b[12] = 1;
        b[14] = 24;
        b.extend([6, 5, 4, 99, 3, 2, 1, 99]);
        assert_eq!(
            decode_dib_image(&b).unwrap().pixels,
            [1, 2, 3, 255, 4, 5, 6, 255]
        );
        b.truncate(40);
        b[14] = 16;
        b[16] = 3;
        b.extend(
            [0xf800u32, 0x07e0, 0x001f]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        b.extend([0, 248, 7, 7, 224, 7, 9, 9]);
        assert_eq!(
            decode_dib_image(&b).unwrap().pixels,
            [0, 255, 0, 255, 255, 0, 0, 255]
        );
    }

    #[test]
    fn reject_oversize_bad_stride_overlapping_sparse_masks_and_profiles() {
        let f = RgbaFrame::new(1, 1, 96, 96, vec![0; 4]).unwrap();
        for (offset, value) in [
            (0, 0u32),
            (4, u32::MAX),
            (8, 1 << 31),
            (12, 1),
            (16, 1),
            (20, 3),
            (32, u32::MAX),
            (40, 0),
            (40, 0xff00),
            (44, 0x500),
            (52, 1),
            (112, 124),
            (116, 10),
        ] {
            let mut bytes = build_dibv5_bytes(&f);
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(decode_dib_image(&bytes).is_err(), "{offset} {value}");
        }
    }
}
