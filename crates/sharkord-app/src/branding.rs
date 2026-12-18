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
    let fin: f32 = if v <= 0.72 && v >= 0.24 && point_in_poly(u, v, &FIN) {
        1.0
    } else {
        0.0
    };
    let wave: f32 = if u >= 0.22 && u <= 0.78 && (v - wave_y(u)).abs() <= 0.0225 {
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

/// Rasterize the logo into an egui window/taskbar icon (256x256, antialiased).
pub fn app_icon() -> egui::IconData {
    const SIZE: usize = 256;
    const SS: usize = 2;
    let n = SIZE * SS;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    for py in 0..SIZE {
        for px in 0..SIZE {
            let mut acc = [0.0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (px * SS + sx) as f32 + 0.5;
                    let v = (py * SS + sy) as f32 + 0.5;
                    let s = sample(u / n as f32, v / n as f32);
                    acc[0] += s.0;
                    acc[1] += s.1;
                    acc[2] += s.2;
                    acc[3] += s.3;
                }
            }
            let samples = (SS * SS) as f32;
            let a = acc[3] / samples;
            let idx = (py * SIZE + px) * 4;
            if a > 0.0 {
                rgba[idx] = ((acc[0] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = ((acc[1] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = ((acc[2] / samples) / a).clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = (a * 255.0).clamp(0.0, 255.0) as u8;
            }
        }
    }
    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}
