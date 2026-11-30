//! The tray glyph, drawn in code (no image asset, no decoder): two opposed arrows
//! (ready), two bars (paused) or a triangle with a cut-out "!" (needs attention),
//! 4x4 supersampled.
//!
//! macOS: black template image (only alpha counts; the menu bar recolours it).
//! Windows/Linux: white glyph with a dark rim, readable on light and dark bars.

/// Pixel size: macOS shows 18 pt, so 36 px is sharp on Retina; Windows and SNI hosts
/// scale 32 px down to their tray size.
const SIZE: u32 = if cfg!(target_os = "macos") { 36 } else { 32 };
const TEMPLATE: bool = cfg!(target_os = "macos");
const SUB: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Ready,
    Paused,
    /// Blocked (no access, unsupported keyboard, two keyboards, config error) or the
    /// last switch failed.
    Warning,
}

type Shape = fn(f32, f32) -> bool;

/// Point-in-triangle by edge signs.
fn tri(x: f32, y: f32, p: [(f32, f32); 3]) -> bool {
    let s = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
    let (d0, d1, d2) = (s(p[0], p[1]), s(p[1], p[2]), s(p[2], p[0]));
    (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
}

fn rect(x: f32, y: f32, x0: f32, x1: f32, y0: f32, y1: f32) -> bool {
    (x0..=x1).contains(&x) && (y0..=y1).contains(&y)
}

/// Unit square, y down: a right arrow on top, a left arrow below.
fn arrows(x: f32, y: f32) -> bool {
    rect(x, y, 0.10, 0.64, 0.25, 0.37)
        || tri(x, y, [(0.58, 0.12), (0.92, 0.31), (0.58, 0.50)])
        || rect(x, y, 0.36, 0.90, 0.63, 0.75)
        || tri(x, y, [(0.42, 0.50), (0.08, 0.69), (0.42, 0.88)])
}

fn bars(x: f32, y: f32) -> bool {
    rect(x, y, 0.26, 0.42, 0.16, 0.84) || rect(x, y, 0.58, 0.74, 0.16, 0.84)
}

/// A warning triangle with the "!" cut out.
fn warning(x: f32, y: f32) -> bool {
    tri(x, y, [(0.50, 0.08), (0.96, 0.90), (0.04, 0.90)])
        && !rect(x, y, 0.445, 0.555, 0.36, 0.64)
        && !rect(x, y, 0.445, 0.555, 0.71, 0.81)
}

/// Coverage 0..=1 per pixel.
fn coverage(shape: Shape) -> Vec<f32> {
    let n = SIZE as usize;
    let mut cov = vec![0.0; n * n];
    let step = 1.0 / (SIZE * SUB) as f32;
    for py in 0..n {
        for px in 0..n {
            let mut hits = 0;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let x = (px as u32 * SUB + sx) as f32 * step + step / 2.0;
                    let y = (py as u32 * SUB + sy) as f32 * step + step / 2.0;
                    hits += u32::from(shape(x, y));
                }
            }
            cov[py * n + px] = hits as f32 / (SUB * SUB) as f32;
        }
    }
    cov
}

/// RGBA pixels, `SIZE` x `SIZE`.
pub fn rgba(glyph: Glyph) -> (Vec<u8>, u32) {
    let cov = coverage(match glyph {
        Glyph::Ready => arrows,
        Glyph::Paused => bars,
        Glyph::Warning => warning,
    });
    let n = SIZE as usize;
    let mut out = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let c = cov[y * n + x];
            if TEMPLATE {
                out.extend_from_slice(&[0, 0, 0, (c * 255.0).round() as u8]);
                continue;
            }
            // Rim: the glyph dilated by one pixel, drawn dark under the white glyph.
            let mut rim: f32 = 0.0;
            for ny in y.saturating_sub(1)..(y + 2).min(n) {
                for nx in x.saturating_sub(1)..(x + 2).min(n) {
                    rim = rim.max(cov[ny * n + nx]);
                }
            }
            let a = c.max(rim * 0.85);
            let white = if a > 0.0 { c / a } else { 0.0 };
            let v = (40.0 + 215.0 * white).round() as u8;
            out.extend_from_slice(&[v, v, v, (a * 255.0).round() as u8]);
        }
    }
    (out, SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_differ_and_are_visible() {
        let (a, n) = rgba(Glyph::Ready);
        let (b, _) = rgba(Glyph::Paused);
        assert_eq!(a.len(), (n * n * 4) as usize);
        assert_ne!(a, b);
        let opaque = |p: &[u8]| p.chunks(4).filter(|px| px[3] > 200).count();
        assert!(opaque(&a) > (n * n / 8) as usize);
        assert!(opaque(&b) > (n * n / 8) as usize);
        assert_eq!(a[3], 0, "corner is transparent");
    }

    #[test]
    fn warning_glyph_is_distinct_with_a_cut_out_mark() {
        let (w, n) = rgba(Glyph::Warning);
        assert_ne!(w, rgba(Glyph::Ready).0);
        assert_ne!(w, rgba(Glyph::Paused).0);
        let px = |x: f32, y: f32| {
            let (px, py) = ((x * n as f32) as usize, (y * n as f32) as usize);
            &w[(py * n as usize + px) * 4..][..4]
        };
        // Solid triangle beside the mark, the mark itself not white/opaque glyph.
        assert!(px(0.35, 0.75)[3] > 200);
        let mark = px(0.5, 0.5);
        if TEMPLATE {
            assert!(mark[3] < 60, "{mark:?}");
        } else {
            assert!(mark[0] < 120, "{mark:?}");
        }
        assert!(px(0.5, 0.97)[3] == 0, "below the triangle is transparent");
    }
}
