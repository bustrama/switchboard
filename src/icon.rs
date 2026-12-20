// The tray icon, drawn in code (no image assets): a routing symbol. One source node on the left
// can feed two outputs on the right; the live route and its node are drawn in the state colour,
// the idle one stays grey. A cut in the live route means the microphone is muted.
// No background, so it works on light and dark taskbars.

pub const N: u32 = 64;

fn cov(d: f32) -> f32 {
    // Signed distance in pixels (negative inside) to anti-aliased coverage 0..1.
    (0.5 - d).clamp(0.0, 1.0)
}

type P = (f32, f32);

fn bezier(t: f32, p0: P, c1: P, c2: P, p3: P) -> P {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (a * p0.0 + b * c1.0 + c * c2.0 + d * p3.0, a * p0.1 + b * c1.1 + c * c2.1 + d * p3.1)
}

fn seg_dist(px: f32, py: f32, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - a.0 - t * dx).hypot(py - a.1 - t * dy)
}

/// Distance from a point to the curve, from a pre-sampled polyline.
fn curve_dist(px: f32, py: f32, pts: &[P]) -> f32 {
    pts.windows(2).map(|w| seg_dist(px, py, w[0], w[1])).fold(f32::MAX, f32::min)
}

fn over(dst: &mut [f32; 4], rgb: [f32; 3], a: f32) {
    let oa = a + dst[3] * (1.0 - a);
    if oa > 0.0 {
        for k in 0..3 {
            dst[k] = (rgb[k] * a + dst[k] * dst[3] * (1.0 - a)) / oa;
        }
    }
    dst[3] = oa;
}

/// RGBA pixels, `N` x `N`.
pub fn rgba(rgb: [u8; 3], muted: bool) -> Vec<u8> {
    let accent = [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32];
    let grey = [138.0f32, 145.0, 156.0];
    // Cyan means "fallback microphone": route to the lower output; everything else uses the upper.
    let lower = rgb[2] > 200 && rgb[0] < 120;

    let src: P = (13.0, 32.0);
    let hi: P = (51.0, 14.0);
    let lo: P = (51.0, 50.0);
    let route = |end: P| -> Vec<P> {
        (0..=40).map(|i| bezier(i as f32 / 40.0, src, (34.0, 32.0), (30.0, end.1), end)).collect()
    };
    let (up, down) = (route(hi), route(lo));
    let (live, idle, live_end, idle_end) = if lower { (&down, &up, lo, hi) } else { (&up, &down, hi, lo) };
    let mid = live[20];

    let mut out = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut px_ = [0.0f32, 0.0, 0.0, 0.0];

            // Idle route and its hollow node.
            over(&mut px_, grey, cov(curve_dist(px, py, idle) - 1.4) * 0.85);
            let d = (px - idle_end.0).hypot(py - idle_end.1);
            over(&mut px_, grey, cov((d - 6.6).max(-(d - 4.2))) * 0.95);

            // Live route, cut while muted.
            let mut live_a = cov(curve_dist(px, py, live) - 2.3);
            if muted {
                live_a *= 1.0 - cov((px - mid.0).hypot(py - mid.1) - 5.0);
            }
            over(&mut px_, accent, live_a);
            let d = (px - live_end.0).hypot(py - live_end.1);
            over(&mut px_, accent, cov(d - 7.4));

            // Source node.
            let d = (px - src.0).hypot(py - src.1);
            over(&mut px_, grey, cov(d - 7.4));

            out.extend_from_slice(&[px_[0] as u8, px_[1] as u8, px_[2] as u8, (px_[3] * 255.0) as u8]);
        }
    }
    out
}
