// The tray icon, drawn in code (no image assets): four stacked, swept bands that narrow to a
// point. Solid and flat, in the state colour (green, cyan or red). Muted adds a slash.
// No background, so it works on light and dark taskbars.

pub const N: u32 = 64;

type P = (f32, f32);

fn seg_dist(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Top edge of the shape: rises from the left to the right in a smooth curve.
fn top(x: f32) -> f32 {
    let t = ((x - 5.0) / 54.0).clamp(0.0, 1.0);
    17.0 - 12.0 * (t * std::f32::consts::FRAC_PI_2).sin().powf(0.8)
}

/// Is this point inside one of the four bands?
fn in_bands(p: P) -> bool {
    let left = 6.0 + 25.0 * ((p.1 - 14.0) / 46.0).clamp(0.0, 1.2).powf(1.55);
    let right = 59.0 - 27.0 * ((p.1 - 4.0) / 55.0).clamp(0.0, 1.2).powf(1.55);
    if p.0 < left || p.0 > right {
        return false;
    }
    let tt = ((p.0 - 5.0) / 54.0).clamp(0.0, 1.0);
    let y = p.1 - top(p.0) - 2.6 * (tt * std::f32::consts::PI).sin();
    if y < 0.0 {
        return false;
    }
    // Bands start at these offsets below the top edge; the gaps between them are 3.4 px.
    const START: [f32; 4] = [0.0, 14.0, 27.0, 39.0];
    const GAP: f32 = 2.8;
    for (i, s) in START.iter().enumerate() {
        let from = if i == 0 { 0.0 } else { s + GAP / 2.0 };
        let to = if i == 3 { f32::MAX } else { START[i + 1] - GAP / 2.0 };
        if y >= from && y < to {
            return true;
        }
    }
    false
}

pub fn rgba(rgb: [u8; 3], muted: bool) -> Vec<u8> {
    let col = if muted { [255u8, 107, 107] } else { rgb };
    let n = N as usize;
    let mut out = vec![0u8; n * n * 4];
    const SS: usize = 4;
    let (sa, sb) = ((13.0, 56.0), (53.0, 9.0));
    for y in 0..n {
        for x in 0..n {
            let (mut shape, mut slash) = (0.0f32, 0.0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let p = (x as f32 + (sx as f32 + 0.5) / SS as f32, y as f32 + (sy as f32 + 0.5) / SS as f32);
                    let d = if muted { seg_dist(p, sa, sb) } else { 99.0 };
                    if d < 1.7 {
                        slash += 1.0;
                    } else if d >= 4.1 && in_bands(p) {
                        shape += 1.0;
                    } else if muted && in_bands(p) && d >= 1.7 {
                        // inside the gap around the slash: stays empty
                    }
                }
            }
            let total = (SS * SS) as f32;
            let a = ((shape + slash) / total * 255.0).round() as u8;
            let i = (y * n + x) * 4;
            out[i] = col[0];
            out[i + 1] = col[1];
            out[i + 2] = col[2];
            out[i + 3] = a;
        }
    }
    out
}
