// The tray icon, drawn in code (no image assets): a dark badge with a light patch cable bent into an "S"
// (a switchboard, and a switch). A small dot shows the state; a cut cable means muted.

pub const N: u32 = 64;

fn cov(d: f32) -> f32 {
    // Signed distance in pixels (negative inside) to anti-aliased coverage 0..1.
    (0.5 - d).clamp(0.0, 1.0)
}

fn round_box(px: f32, py: f32, c: f32, h: f32, r: f32) -> f32 {
    let q = ((px - c).abs() - (h - r)).max(0.0).hypot(((py - c).abs() - (h - r)).max(0.0));
    q + ((px - c).abs() - (h - r)).max((py - c).abs() - (h - r)).min(0.0) - r
}

/// Distance to an arc of a circle, going counter-clockwise (y up) from angle `a0` to `a1` (degrees).
fn arc(px: f32, py: f32, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> f32 {
    let (dx, dy) = (px - cx, -(py - cy));
    let mut a = dy.atan2(dx).to_degrees();
    while a < a0 {
        a += 360.0;
    }
    if a <= a1 {
        return (dx.hypot(dy) - r).abs();
    }
    let end = |deg: f32| {
        let (ex, ey) = (cx + r * deg.to_radians().cos(), cy - r * deg.to_radians().sin());
        (px - ex).hypot(py - ey)
    };
    end(a0).min(end(a1))
}

/// RGBA pixels, `N` x `N`.
pub fn rgba(rgb: [u8; 3], muted: bool) -> Vec<u8> {
    let bg = [24.0f32, 27.0, 33.0];
    let col = [236.0f32, 238.0, 241.0];
    let state = [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32];
    let edge = [74.0f32, 80.0, 91.0];
    let (r, w) = (9.0f32, 2.9f32);
    // The two ends of the S, where the plugs sit.
    let top = (32.0 + r * 20f32.to_radians().cos(), 22.0 - r * 20f32.to_radians().sin());
    let bot = (32.0 + r * 200f32.to_radians().cos(), 40.0 - r * 200f32.to_radians().sin());
    let mut out = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let badge_d = round_box(px, py, 32.0, 31.0, 15.0);
            let badge = cov(badge_d);
            let ring = (badge - cov(badge_d + 2.0)).max(0.0);
            let dd = (px - 49.0).hypot(py - 49.0);
            let halo = cov(dd - 10.0);
            let dot = cov(dd - 6.6);

            let mut cable = arc(px, py, 32.0, 22.0, r, 20.0, 270.0).min(arc(px, py, 32.0, 40.0, r, 200.0, 450.0)) - w;
            if muted {
                // Cut the cable in the middle.
                cable = cable.max(-((px - 32.0).hypot(py - 31.0) - 5.2));
            }
            let plug = |p: (f32, f32)| {
                let d = (px - p.0).hypot(py - p.1);
                (d - 5.4).max(-(d - 2.4)) // ring with a hole
            };
            let plugs = plug(top).min(plug(bot));

            let c = cov(cable);
            let p = cov(plugs);
            let mut rgbf = [0.0f32; 3];
            for k in 0..3 {
                let mut v = bg[k];
                v = v * (1.0 - ring) + edge[k] * ring;
                v = v * (1.0 - c) + col[k] * c;
                v = v * (1.0 - p) + 255.0 * p;
                v = v * (1.0 - halo) + bg[k] * halo;
                v = v * (1.0 - dot) + state[k] * dot;
                rgbf[k] = v;
            }
            out.extend_from_slice(&[rgbf[0] as u8, rgbf[1] as u8, rgbf[2] as u8, (badge * 255.0) as u8]);
        }
    }
    out
}
