//! App logo: a white shark fin and wave on a blurple rounded square.
//! Used for the window/taskbar icon and on the login screen.

use eframe::egui;

const TOP: (u8, u8, u8) = (99, 112, 248);
const BOTTOM: (u8, u8, u8) = (71, 82, 200);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const BLURPLE: egui::Color32 = egui::Color32::from_rgb(88, 101, 242);

const RADIUS: f32 = 0.22;
pub const FIN: [(f32, f32); 4] = [
    (0.30, 0.70),
    (0.53, 0.26),
    (0.61, 0.44),
    (0.70, 0.70),
];

fn wave_y(x: f32) -> f32 {
    let t = ((x - 0.22) / 0.56).clamp(0.0, 1.0);
    0.80 + 0.032 * (t * std::f32::consts::TAU * 1.5).sin()
}

/// Draw the logo inside `rect` (square).
pub fn paint_logo(painter: &egui::Painter, rect: egui::Rect) {
    let size = rect.width().min(rect.height());
    let radius = size * RADIUS;
    painter.rect_filled(rect, radius, BLURPLE);
    let to_screen = |x: f32, y: f32| {
        egui::pos2(
            rect.left() + x * rect.width(),
            rect.top() + y * rect.height(),
        )
    };
    let fin: Vec<egui::Pos2> = FIN.iter().map(|&(x, y)| to_screen(x, y)).collect();
    painter.add(egui::Shape::convex_polygon(fin, WHITE, egui::Stroke::NONE));
    let mut wave = Vec::new();
    for i in 0..=28 {
        let x = 0.22 + 0.56 * (i as f32 / 28.0);
        wave.push(to_screen(x, wave_y(x)));
    }
    painter.add(egui::Shape::line(
        wave,
        egui::Stroke::new(size * 0.045, WHITE),
    ));
}

fn point_in_poly(x: f32, y: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn in_rounded_square(u: f32, v: f32, radius: f32) -> bool {
    let rx = (u - 0.5).abs() - (0.5 - radius);
    let ry = (v - 0.5).abs() - (0.5 - radius);
    let outside = rx.max(0.0).powi(2) + ry.max(0.0).powi(2);
    if rx > 0.0 && ry > 0.0 {
        outside.sqrt() <= radius
    } else {
        rx.max(ry) <= radius
    }
}

fn sample(u: f32, v: f32) -> (f32, f32, f32, f32) {
    if !in_rounded_square(u, v, RADIUS) {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let t = v.clamp(0.0, 1.0);
    let mut r = TOP.0 as f32 + (BOTTOM.0 as f32 - TOP.0 as f32) * t;
    let mut g = TOP.1 as f32 + (BOTTOM.1 as f32 - TOP.1 as f32) * t;
    let mut b = TOP.2 as f32 + (BOTTOM.2 as f32 - TOP.2 as f32) * t;
    let fin: f32 = if (0.24..=0.72).contains(&v) && point_in_poly(u, v, &FIN) {
        1.0
    } else {
        0.0
    };
    let wave: f32 = if (0.22..=0.78).contains(&u) && (v - wave_y(u)).abs() <= 0.0225 {
        1.0
    } else {
        0.0
    };
    let w = fin.max(wave);
    if w > 0.0 {
        r = r * (1.0 - w) + 255.0 * w;
        g = g * (1.0 - w) + 255.0 * w;
        b = b * (1.0 - w) + 255.0 * w;
    }
    (r, g, b, 1.0)
}

/// Rasterize the logo into straight-alpha RGBA pixels.
fn render_rgba(size: usize, supersample: usize) -> Vec<u8> {
    let n = size * supersample;
    let mut rgba = vec![0u8; size * size * 4];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..supersample {
                for sx in 0..supersample {
                    let u = (px * supersample + sx) as f32 + 0.5;
                    let v = (py * supersample + sy) as f32 + 0.5;
                    let s = sample(u / n as f32, v / n as f32);
                    acc[0] += s.0;
                    acc[1] += s.1;
                    acc[2] += s.2;
                    acc[3] += s.3;
                }
            }
            let samples = (supersample * supersample) as f32;
            let a = acc[3] / samples;
            let idx = (py * size + px) * 4;
            if a > 0.0 {
                rgba[idx] = ((acc[0] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = ((acc[1] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = ((acc[2] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = (a * 255.0).clamp(0.0, 255.0) as u8;
            }
        }
    }
    rgba
}

/// Rasterize the logo into an egui window/taskbar icon (256x256, antialiased).
pub fn app_icon() -> egui::IconData {
    const SIZE: usize = 256;
    egui::IconData {
        rgba: render_rgba(SIZE, 2),
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

/// Rasterize a crisp 32x32 icon for the Windows system tray.
pub fn tray_icon_rgba() -> Vec<u8> {
    render_rgba(32, 4)
}

/// Rasterize the 32x32 tray icon with a red unread badge in the top-right corner.
pub fn tray_icon_badge_rgba() -> Vec<u8> {
    const SIZE: usize = 32;
    const SS: usize = 4;
    let base = render_rgba(SIZE, SS);
    let mut out = base.clone();
    let cx = 0.735 * SIZE as f32;
    let cy = 0.265 * SIZE as f32;
    let r_red = 0.205 * SIZE as f32;
    let r_white = 0.25 * SIZE as f32;
    let red = (237.0f32, 66.0, 69.0);
    let white = (255.0f32, 255.0, 255.0);
    for py in 0..SIZE {
        for px in 0..SIZE {
            let mut sample_r = 0.0f32;
            let mut sample_g = 0.0f32;
            let mut sample_b = 0.0f32;
            let mut covered = 0usize;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f32 + (sx as f32 + 0.5) / SS as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SS as f32;
                    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                    let color = if d <= r_red {
                        Some(red)
                    } else if d <= r_white {
                        Some(white)
                    } else {
                        None
                    };
                    if let Some((r, g, b)) = color {
                        sample_r += r;
                        sample_g += g;
                        sample_b += b;
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let idx = (py * SIZE + px) * 4;
            let badge_a = covered as f32 / (SS * SS) as f32;
            let badge_r = sample_r / covered as f32 / 255.0;
            let badge_g = sample_g / covered as f32 / 255.0;
            let badge_b = sample_b / covered as f32 / 255.0;
            let base_a = base[idx + 3] as f32 / 255.0;
            let base_r = base[idx] as f32 / 255.0;
            let base_g = base[idx + 1] as f32 / 255.0;
            let base_b = base[idx + 2] as f32 / 255.0;
            let out_a = badge_a + base_a * (1.0 - badge_a);
            if out_a > 0.0 {
                let mix = |over: f32, under: f32| {
                    (over * badge_a + under * base_a * (1.0 - badge_a)) / out_a
                };
                out[idx] = (mix(badge_r, base_r) * 255.0).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (mix(badge_g, base_g) * 255.0).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (mix(badge_b, base_b) * 255.0).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod badge_tests {
    use super::*;

    #[test]
    fn tray_badge_icon_has_red_dot() {
        let base = tray_icon_rgba();
        let badge = tray_icon_badge_rgba();
        assert_eq!(base.len(), 32 * 32 * 4);
        assert_eq!(badge.len(), base.len());
        assert_ne!(base, badge);
        let base_red = base.chunks(4).filter(|p| p[0] > 200 && p[1] < 110 && p[2] < 110 && p[3] > 200).count();
        let badge_red = badge.chunks(4).filter(|p| p[0] > 200 && p[1] < 110 && p[2] < 110 && p[3] > 200).count();
        assert_eq!(base_red, 0);
        assert!(badge_red > 40, "red badge pixels: {badge_red}");
    }
}
