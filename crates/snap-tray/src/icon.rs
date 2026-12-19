// The resource compiler and the GDI fallback share one pixel-aligned 16-unit design.
// Emit straight-alpha BGRA, from top to bottom.
pub fn pixels(size: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let mirror = |p: u32, s: u32| {
                        let pos = (p * 4 + s) as f32 * 4.0 / size as f32 + 2.0 / size as f32;
                        pos.min(16.0 - pos)
                    };
                    let u = mirror(x, sx);
                    let v = mirror(y, sy);
                    let near = u.min(v);
                    let far = u.max(v);
                    let rgb = if (3.5 - u).max(0.0).powi(2) + (3.5 - v).max(0.0).powi(2) > 12.25 {
                        continue;
                    } else if (2.0..3.0).contains(&near) && far < 6.0 {
                        [255, 255, 255]
                    } else if near >= 4.0 && far < if size == 16 { 7.0 } else { 7.5 } {
                        [0x10, 0xb9, 0x81]
                    } else {
                        [0x0f, 0x17, 0x2a]
                    };
                    for (channel, value) in sum.iter_mut().zip(rgb.into_iter().rev()) {
                        *channel += value;
                    }
                    sum[3] += 1;
                }
            }
            let count = sum[3];
            data.extend(sum[..3].iter().map(|v| (v / count.max(1)) as u8));
            data.push(((count * 255 + 8) / 16) as u8);
        }
    }
    data
}
