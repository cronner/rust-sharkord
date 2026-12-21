//! Monochrome line icons and sidebar rows for the settings windows,
//! matching the icon set used by the Sharkord web UI.

use eframe::egui;

const TEXT: egui::Color32 = egui::Color32::from_rgb(242, 243, 245);
const TEXT_SOFT: egui::Color32 = egui::Color32::from_rgb(204, 207, 213);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const SELECTED: egui::Color32 = egui::Color32::from_rgb(62, 65, 71);
const HOVERED: egui::Color32 = egui::Color32::from_rgb(53, 55, 60);

#[derive(Clone, Copy)]
pub enum LineIcon {
    Gear,
    Shield,
    Smiley,
    Package,
    Gauge,
    Users,
    Mail,
    Refresh,
    Activity,
    Grid,
    Person,
    Headphones,
    Keyboard,
    Key,
    Sessions,
    Bell,
    Sliders,
    Trash,
    MessageSquare,
    UserCog,
    Paperclip,
}

#[derive(Clone)]
pub enum NavIcon {
    Line(LineIcon),
    Plugin {
        texture: Option<egui::TextureId>,
        color: egui::Color32,
        initial: String,
    },
}

/// Draw a 18x18 design-grid outline icon centered at `center`.
pub fn paint_line_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    icon: LineIcon,
    color: egui::Color32,
) {
    let s = size / 18.0;
    let p = |x: f32, y: f32| egui::pos2(center.x + x * s, center.y + y * s);
    let stroke = egui::Stroke::new(1.5 * s, color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let poly = |pts: &[(f32, f32)]| {
        let v: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::line(v, stroke));
    };
    let closed = |pts: &[(f32, f32)]| {
        let v: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::closed_line(v, stroke));
    };
    let circle = |cx: f32, cy: f32, r: f32| painter.circle_stroke(p(cx, cy), r * s, stroke);
    let dot = |cx: f32, cy: f32, r: f32| painter.circle_filled(p(cx, cy), r * s, color);
    let rrect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_max(p(x, y), p(x + w, y + h)),
            r * s,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, steps: usize| {
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(pts, stroke));
    };

    match icon {
        LineIcon::Gear => {
            circle(0.0, 0.0, 3.2);
            dot(0.0, 0.0, 1.15);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                line(
                    (4.3 * a.cos(), 4.3 * a.sin()),
                    (6.6 * a.cos(), 6.6 * a.sin()),
                );
            }
        }
        LineIcon::Shield => {
            closed(&[
                (0.0, -7.0),
                (6.0, -4.5),
                (5.5, 1.2),
                (0.0, 7.0),
                (-5.5, 1.2),
                (-6.0, -4.5),
            ]);
        }
        LineIcon::Smiley => {
            circle(0.0, 0.0, 7.0);
            dot(-2.4, -1.6, 1.0);
            dot(2.4, -1.6, 1.0);
            arc(0.0, 0.2, 4.4, 0.55, std::f32::consts::PI - 0.55, 14);
        }
        LineIcon::Package => {
            closed(&[
                (-6.0, -3.5),
                (0.0, -6.5),
                (6.0, -3.5),
                (6.0, 3.5),
                (0.0, 6.5),
                (-6.0, 3.5),
            ]);
            line((-6.0, -3.5), (0.0, 0.0));
            line((0.0, 0.0), (6.0, -3.5));
            line((0.0, 0.0), (0.0, 6.5));
        }
        LineIcon::Gauge => {
            arc(0.0, 2.5, 6.2, std::f32::consts::PI, std::f32::consts::TAU, 16);
            line((0.0, 2.5), (3.2, -2.2));
            dot(0.0, 2.5, 1.1);
        }
        LineIcon::Users => {
            circle(-2.5, -3.5, 2.5);
            arc(
                -2.5,
                6.5,
                5.3,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                14,
            );
            circle(3.6, -2.4, 2.1);
            arc(
                3.8,
                5.8,
                4.0,
                std::f32::consts::PI * 1.15,
                std::f32::consts::PI * 1.85,
                10,
            );
        }
        LineIcon::Mail => {
            rrect(-7.0, -5.0, 14.0, 10.0, 1.5);
            poly(&[(-7.0, -4.5), (0.0, 1.0), (7.0, -4.5)]);
        }
        LineIcon::Refresh => {
            let r = 5.5f32;
            let head = |angle: f32| {
                let tip = (r * angle.cos(), r * angle.sin());
                // Clockwise tangent and inward normal for a clear arrow head.
                let tx = -angle.sin();
                let ty = angle.cos();
                let nx = -ty;
                let ny = tx;
                let bx = tip.0 - tx * 2.5;
                let by = tip.1 - ty * 2.5;
                line(tip, (bx + nx * 1.5, by + ny * 1.5));
                line(tip, (bx - nx * 1.5, by - ny * 1.5));
            };
            arc(0.0, 0.0, r, -2.7, -0.6, 12);
            head(-0.6);
            arc(0.0, 0.0, r, 0.44, 2.54, 12);
            head(2.54);
        }
        LineIcon::Activity => {
            poly(&[
                (-7.0, 0.0),
                (-3.2, 0.0),
                (-1.6, -6.0),
                (0.8, 6.0),
                (2.8, 0.0),
                (7.0, 0.0),
            ]);
        }
        LineIcon::Grid => {
            rrect(-6.5, -6.5, 5.0, 5.0, 1.0);
            rrect(1.5, -6.5, 5.0, 5.0, 1.0);
            rrect(-6.5, 1.5, 5.0, 5.0, 1.0);
            rrect(1.5, 1.5, 5.0, 5.0, 1.0);
        }
        LineIcon::Person => {
            circle(0.0, -3.2, 2.8);
            arc(
                0.0,
                7.3,
                6.0,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                14,
            );
        }
        LineIcon::Headphones => {
            arc(0.0, 1.0, 6.0, std::f32::consts::PI, std::f32::consts::TAU, 14);
            painter.rect_filled(
                egui::Rect::from_min_max(p(-7.5, 0.5), p(-4.0, 5.5)),
                1.5 * s,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(p(4.0, 0.5), p(7.5, 5.5)),
                1.5 * s,
                color,
            );
        }
        LineIcon::Keyboard => {
            rrect(-7.5, -4.5, 15.0, 9.0, 1.5);
            for x in [-4.8f32, -2.4, 0.0, 2.4, 4.8] {
                dot(x, -1.7, 0.55);
                dot(x, 0.5, 0.55);
            }
            line((-2.6, 2.7), (2.6, 2.7));
        }
        LineIcon::Key => {
            circle(-3.5, -3.5, 3.0);
            line((-1.3, -1.3), (6.5, 6.5));
            line((3.5, 3.5), (5.4, 1.6));
            line((5.0, 5.0), (6.8, 3.2));
        }
        LineIcon::Sessions => {
            rrect(-7.5, -6.0, 15.0, 9.5, 1.5);
            line((0.0, 3.5), (0.0, 6.5));
            line((-4.0, 6.5), (4.0, 6.5));
            line((-3.0, -1.0), (2.8, -1.0));
            poly(&[(0.4, -3.4), (2.8, -1.0), (0.4, 1.4)]);
        }
        LineIcon::Bell => {
            poly(&[
                (-6.5, 3.2),
                (-5.8, 1.4),
                (-5.0, -1.2),
                (-3.8, -3.6),
                (-2.0, -5.2),
                (0.0, -5.6),
                (2.0, -5.2),
                (3.8, -3.6),
                (5.0, -1.2),
                (5.8, 1.4),
                (6.5, 3.2),
            ]);
            line((-6.5, 3.2), (6.5, 3.2));
            arc(0.0, 4.8, 2.0, 0.25, std::f32::consts::PI - 0.25, 10);
            line((0.0, -5.6), (0.0, -7.0));
        }
        LineIcon::Sliders => {
            for y in [-4.2f32, 0.0, 4.2] {
                line((-7.0, y), (7.0, y));
            }
            dot(-2.0, -4.2, 1.6);
            dot(2.4, 0.0, 1.6);
            dot(-3.4, 4.2, 1.6);
        }
        LineIcon::Trash => {
            line((-6.5, -4.5), (6.5, -4.5));
            poly(&[(-2.5, -4.5), (-2.0, -6.5), (2.0, -6.5), (2.5, -4.5)]);
            poly(&[(-5.0, -4.5), (-4.2, 6.5), (4.2, 6.5), (5.0, -4.5)]);
            line((-1.8, -2.0), (-1.5, 4.2));
            line((1.8, -2.0), (1.5, 4.2));
        }
        LineIcon::MessageSquare => {
            closed(&[
                (-7.0, -6.5),
                (6.2, -6.5),
                (7.0, -5.7),
                (7.0, 3.7),
                (6.2, 4.5),
                (-2.6, 4.5),
                (-7.0, 7.5),
            ]);
        }
        LineIcon::UserCog => {
            circle(-4.0, -3.6, 2.5);
            arc(
                -4.0,
                5.8,
                4.8,
                std::f32::consts::PI * 1.10,
                std::f32::consts::PI * 1.72,
                12,
            );
            circle(4.8, 3.4, 2.0);
            dot(4.8, 3.4, 0.7);
            for i in 0..6 {
                let a = i as f32 * std::f32::consts::TAU / 6.0;
                line(
                    (4.8 + 2.6 * a.cos(), 3.4 + 2.6 * a.sin()),
                    (4.8 + 3.9 * a.cos(), 3.4 + 3.9 * a.sin()),
                );
            }
        }
        LineIcon::Paperclip => {
            let p = std::f32::consts::PI;
            let t = std::f32::consts::TAU;
            // Outer loop: a short free end on the left, over the top, down
            // the right side and around the bottom into the inner wire.
            line((-4.0, -0.6), (-4.0, -2.6));
            arc(0.0, -2.6, 4.0, p, t, 12);
            line((4.0, -2.6), (4.0, 3.6));
            arc(1.7, 3.6, 2.3, 0.0, p, 10);
            // Inner wire: up the left side, over the small top curve and
            // down to its free end.
            line((-0.6, 3.6), (-0.6, -0.8));
            arc(1.0, -0.8, 1.6, p, t, 8);
            line((2.6, -0.8), (2.6, 2.6));
        }
    }
}

/// Clickable sidebar row with an icon on the left and a label.
pub fn nav_row(ui: &mut egui::Ui, icon: NavIcon, label: &str, selected: bool) -> bool {
    let width = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
    let hovered = resp.hovered();
    if selected {
        ui.painter().rect_filled(rect, 6.0, SELECTED);
    } else if hovered {
        ui.painter().rect_filled(rect, 6.0, HOVERED);
    }
    let icon_center = egui::pos2(rect.left() + 17.0, rect.center().y);
    let icon_color = if selected { WHITE } else { TEXT_SOFT };
    match icon {
        NavIcon::Line(line_icon) => {
            paint_line_icon(ui.painter(), icon_center, 17.0, line_icon, icon_color);
        }
        NavIcon::Plugin {
            texture,
            color,
            initial,
        } => {
            if let Some(tex) = texture {
                let img_rect = egui::Rect::from_center_size(icon_center, egui::vec2(20.0, 20.0));
                // `new_child` does not move the parent layout cursor, so the
                // next sidebar row keeps its place; clip the logo to a circle.
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(img_rect)
                        .layout(egui::Layout::centered_and_justified(
                            egui::Direction::TopDown,
                        )),
                );
                child.add(
                    egui::Image::new(egui::load::SizedTexture::new(
                        tex,
                        egui::vec2(20.0, 20.0),
                    ))
                    .fit_to_exact_size(egui::vec2(20.0, 20.0))
                    .corner_radius(10.0),
                );
            } else {
                ui.painter().circle_filled(icon_center, 10.0, color);
                ui.painter().text(
                    icon_center,
                    egui::Align2::CENTER_CENTER,
                    initial,
                    egui::FontId::proportional(10.5),
                    WHITE,
                );
            }
        }
    }
    ui.painter().text(
        egui::pos2(rect.left() + 38.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        if selected { WHITE } else { TEXT },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}
