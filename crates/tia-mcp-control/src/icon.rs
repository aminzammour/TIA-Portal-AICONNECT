//! The app icon, drawn in code (no image file to ship, no third-party artwork): a rounded blue tile
//! with a white ladder rung and a normally-open contact `-| |-`. The tray variant adds a status dot in
//! the corner (green, blue, amber, red, orange) and turns grey when no server runs, so the state is
//! told by colour *and* by the dot being there.

use crate::servers::Health;

/// Size of the tray icon (Windows scales it).
pub const TRAY_SIZE: u32 = 32;

/// Which icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Window, Start menu and notifications.
    App,
    /// Tray: grey tile without servers, else blue tile with a dot of the worst state.
    Tray(Option<Health>),
}

/// The accent colour of the app (tile, primary buttons).
pub const ACCENT: [u8; 3] = [37, 99, 235];
const ACCENT_DARK: [u8; 3] = [29, 78, 216];
const GREY: [u8; 3] = [107, 114, 128];
const GREY_DARK: [u8; 3] = [75, 85, 99];

/// RGB of a state (dots in the tray, the window and the summary bar).
pub fn health_rgb(h: Option<Health>) -> [u8; 3] {
    match h {
        None => [128, 134, 142],
        Some(Health::Ok) => [34, 160, 80],
        Some(Health::Working) => [59, 130, 246],
        Some(Health::Stale) => [202, 138, 4],
        Some(Health::Problem) => [220, 38, 38],
        Some(Health::Attention) => [234, 108, 10],
    }
}

/// Signed distance to a rounded rectangle centred at `c` with half size `h` and radius `r`.
fn sd_round_rect(p: (f32, f32), c: (f32, f32), h: (f32, f32), r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - h.0 + r;
    let qy = (p.1 - c.1).abs() - h.1 + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_circle(p: (f32, f32), c: (f32, f32), r: f32) -> f32 {
    ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt() - r
}

/// Box from x0..x1, y0..y1 (unit coordinates), slightly rounded.
fn sd_bar(p: (f32, f32), x0: f32, x1: f32, y0: f32, y1: f32) -> f32 {
    let c = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let h = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    sd_round_rect(p, c, h, h.0.min(h.1) * 0.5)
}

/// Colour (RGBA, not premultiplied) of the icon at a point of the unit square.
fn sample(v: Variant, p: (f32, f32)) -> [f32; 4] {
    let (dot, grey) = match v {
        Variant::App => (None, false),
        Variant::Tray(None) => (None, true),
        Variant::Tray(Some(h)) => (Some(h), false),
    };
    let dot_c = (0.78, 0.78);
    let dot_r = 0.21;
    // The dot with a transparent ring around it.
    if dot.is_some() {
        let d = sd_circle(p, dot_c, dot_r);
        if d <= 0.0 {
            let [r, g, b] = health_rgb(dot);
            return [r as f32, g as f32, b as f32, 255.0];
        }
        if d <= 0.06 {
            return [0.0; 4];
        }
    }
    // Tile.
    if sd_round_rect(p, (0.5, 0.5), (0.47, 0.47), 0.2) > 0.0 {
        return [0.0; 4];
    }
    // Ladder: rails, rung with a gap, contact bars.
    let w = 0.075;
    let glyph = [
        sd_bar(p, 0.18, 0.18 + w, 0.2, 0.8),
        sd_bar(p, 0.82 - w, 0.82, 0.2, 0.8),
        sd_bar(p, 0.18, 0.43, 0.5 - w / 2.0, 0.5 + w / 2.0),
        sd_bar(p, 0.57, 0.82, 0.5 - w / 2.0, 0.5 + w / 2.0),
        sd_bar(p, 0.40, 0.40 + w, 0.34, 0.66),
        sd_bar(p, 0.60 - w, 0.60, 0.34, 0.66),
    ]
    .into_iter()
    .any(|d| d <= 0.0);
    if glyph {
        return [255.0, 255.0, 255.0, 255.0];
    }
    // Vertical gradient.
    let (top, bottom) = if grey {
        (GREY, GREY_DARK)
    } else {
        (ACCENT, ACCENT_DARK)
    };
    let t = p.1.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| a as f32 + (b as f32 - a as f32) * t;
    [
        mix(top[0], bottom[0]),
        mix(top[1], bottom[1]),
        mix(top[2], bottom[2]),
        255.0,
    ]
}

/// RGBA pixels (`size` x `size`), anti-aliased with 4x4 samples per pixel.
pub fn rgba(v: Variant, size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    let n = size as usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let p = (
                        (x as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32,
                        (y as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32,
                    );
                    let c = sample(v, p);
                    let a = c[3] / 255.0;
                    acc[0] += c[0] * a;
                    acc[1] += c[1] * a;
                    acc[2] += c[2] * a;
                    acc[3] += a;
                }
            }
            let i = (y as usize * n + x as usize) * 4;
            if acc[3] > 0.0 {
                px[i] = (acc[0] / acc[3]).round() as u8;
                px[i + 1] = (acc[1] / acc[3]).round() as u8;
                px[i + 2] = (acc[2] / acc[3]).round() as u8;
            }
            px[i + 3] = (acc[3] / (SS * SS) as f32 * 255.0).round() as u8;
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(px: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    #[test]
    fn icon_shapes_and_state_dot() {
        let s = 64;
        let app = rgba(Variant::App, s);
        assert_eq!(app.len(), (s * s * 4) as usize);
        // Corners are transparent (rounded tile), the rail is white, the tile is the accent blue.
        assert_eq!(at(&app, s, 0, 0)[3], 0);
        assert_eq!(at(&app, s, 14, 32), [255, 255, 255, 255]);
        let tile = at(&app, s, 32, 10);
        assert!(tile[2] > 200 && tile[0] < 60, "{tile:?}");
        // Tray with a problem: red dot in the corner; without servers: grey tile, no dot.
        let bad = rgba(Variant::Tray(Some(Health::Problem)), s);
        assert_eq!(at(&bad, s, 50, 50), [220, 38, 38, 255]);
        let none = rgba(Variant::Tray(None), s);
        let g = at(&none, s, 32, 10);
        assert!(g[0] == g[1] || g[0].abs_diff(g[2]) < 30, "grey {g:?}");
        assert_ne!(at(&none, s, 50, 50)[0..3], [220, 38, 38]);
    }
}
