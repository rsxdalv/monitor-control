//! The two bitmaps the app makes itself: the tray's sun and the popup's slider knob.

pub const BG: [u8; 3] = [0x2c, 0x2c, 0x2c];
pub const TEXT: [u8; 3] = [0xff, 0xff, 0xff];
pub const TRACK: [u8; 3] = [0x9d, 0x9d, 0x9d];
pub const ACCENT: [u8; 3] = [0x4c, 0xc2, 0xff];
pub const KNOB: [u8; 3] = [0x45, 0x45, 0x45];
pub const EDGE: [u8; 3] = [0x45, 0x45, 0x45];

/// An amber sun as an icon resource (BITMAPINFOHEADER, BGRA rows, mask), as in `tray.py`.
pub fn sun_icon(size: u32) -> Vec<u8> {
    let centre = (size - 1) as f64 / 2.0;
    let s = size as f64;
    let mut data = Vec::new();
    for field in [40, size, size * 2] {
        data.extend(field.to_le_bytes());
    }
    data.extend(1u16.to_le_bytes());
    data.extend(32u16.to_le_bytes());
    data.extend([0u8; 24]);
    for y in (0..size).rev() {
        // bitmaps are stored bottom row first
        for x in 0..size {
            let (dx, dy) = (x as f64 - centre, y as f64 - centre);
            let r = dx.hypot(dy);
            let to_ray = ((dy.atan2(dx).to_degrees() + 22.5).rem_euclid(45.0) - 22.5).abs();
            let lit = r <= s * 0.23 || (s * 0.32 <= r && r <= s * 0.49 && r * to_ray.to_radians() <= 1.8);
            data.extend(if lit { [40, 185, 255, 255] } else { [0; 4] });
        }
    }
    data.extend(std::iter::repeat_n(0, size as usize * 4));
    data
}

/// A smooth two-tone circle on the popup background, `size` pixels square, rows from the top.
pub fn knob(size: u32, inner: f64) -> Vec<[u8; 3]> {
    const N: u32 = 4;
    let (centre, outer) = (size as f64 / 2.0, size as f64 / 2.0 - 0.5);
    let mut pixels = Vec::new();
    for y in 0..size {
        for x in 0..size {
            let mut total = [0u32; 3];
            for i in 0..N * N {
                let dx = x as f64 + ((i % N) as f64 + 0.5) / N as f64 - centre;
                let dy = y as f64 + ((i / N) as f64 + 0.5) / N as f64 - centre;
                let r = (dx * dx + dy * dy).sqrt();
                let colour = if r <= inner {
                    ACCENT
                } else if r <= outer {
                    KNOB
                } else {
                    BG
                };
                for (sum, part) in total.iter_mut().zip(colour) {
                    *sum += part as u32;
                }
            }
            pixels.push(total.map(|sum| (sum / (N * N)) as u8));
        }
    }
    pixels
}
