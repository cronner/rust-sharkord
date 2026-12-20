//! Shared web-style controls (dark theme): toggle switches and sliders.
//!
//! The Sharkord web client uses shadcn/Radix switches and sliders. These
//! helpers draw the same shapes and colors with egui so settings and popovers
//! look like the web client instead of egui's default checkboxes and sliders.

use eframe::egui;

const TEXT: egui::Color32 = egui::Color32::from_rgb(250, 250, 250);
const MUTED: egui::Color32 = egui::Color32::from_rgb(163, 163, 163);
const PRIMARY: egui::Color32 = egui::Color32::from_rgb(229, 229, 229);
const PRIMARY_FOREGROUND: egui::Color32 = egui::Color32::from_rgb(23, 23, 23);
const TRACK_OFF: egui::Color32 = egui::Color32::from_rgb(45, 45, 45);
const SLIDER_TRACK: egui::Color32 = egui::Color32::from_rgb(38, 38, 38);

fn paint_switch(
    painter: &egui::Painter,
    rect: egui::Rect,
    checked: bool,
    enabled: bool,
    _hovered: bool,
) {
    let radius = rect.height() / 2.0;
    let track = if !enabled {
        if checked {
            egui::Color32::from_rgba_unmultiplied(229, 229, 229, 128)
        } else {
            egui::Color32::from_rgba_unmultiplied(45, 45, 45, 128)
        }
    } else if checked {
        PRIMARY
    } else {
        TRACK_OFF
    };
    painter.rect_filled(rect, radius, track);
    let thumb_color = if !enabled {
        if checked {
            egui::Color32::from_rgba_unmultiplied(23, 23, 23, 200)
        } else {
            egui::Color32::from_rgba_unmultiplied(250, 250, 250, 128)
        }
    } else if checked {
        PRIMARY_FOREGROUND
    } else {
        TEXT
    };
    let cx = if checked {
        rect.right() - 9.5
    } else {
        rect.left() + 9.5
    };
    painter.circle_filled(egui::pos2(cx, rect.center().y), 8.0, thumb_color);
}

/// shadcn Switch: 32x19 pill with a 16px thumb. The returned response has
/// changed() set when the value was toggled.
pub fn switch_enabled(ui: &mut egui::Ui, enabled: bool, checked: &mut bool) -> egui::Response {
    let size = egui::vec2(32.0, 19.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    paint_switch(ui.painter(), rect, *checked, enabled, hovered);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled && resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp
}

pub fn switch(ui: &mut egui::Ui, checked: &mut bool) -> egui::Response {
    switch_enabled(ui, true, checked)
}

/// A web-style settings row: wrapping label on the left and a switch on the
/// right. Clicking anywhere on the row toggles the value.
pub fn switch_row_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    checked: &mut bool,
) -> egui::Response {
    let full_width = ui.available_width();
    let switch_w = 32.0;
    let gap = 12.0;
    let wrap_w = (full_width - switch_w - gap).max(40.0);
    let color = if enabled { TEXT } else { MUTED };
    let galley = ui.painter().layout(
        label.to_string(),
        egui::FontId::proportional(13.5),
        color,
        wrap_w,
    );
    let row_h = galley.size().y.max(19.0) + 4.0;
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(full_width, row_h), sense);
    let hovered = enabled && resp.hovered();
    let text_pos = egui::pos2(
        rect.left(),
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, color);
    let switch_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - switch_w / 2.0, rect.center().y),
        egui::vec2(switch_w, 19.0),
    );
    paint_switch(ui.painter(), switch_rect, *checked, enabled, hovered);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled && resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp
}

pub fn switch_row(ui: &mut egui::Ui, label: &str, checked: &mut bool) -> egui::Response {
    switch_row_enabled(ui, true, label, checked)
}

pub struct SliderResult {
    pub changed: bool,
}

fn slider_impl(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    track: egui::Color32,
    fill: egui::Color32,
    hover_fill: egui::Color32,
    thumb_radius: f32,
    thumb_always: bool,
) -> SliderResult {
    let height = 20.0_f32.max(thumb_radius * 2.0 + 2.0);
    let sense = if enabled {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width.max(24.0), height), sense);
    let hovered = enabled && (resp.hovered() || resp.dragged());
    let track_rect = egui::Rect::from_center_size(
        egui::pos2(rect.center().x, rect.center().y),
        egui::vec2(rect.width(), 4.0),
    );
    let mut changed = false;
    if enabled && (resp.dragged() || resp.clicked() || resp.is_pointer_button_down_on()) {
        if let Some(pointer) = resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
        {
            let t = ((pointer.x - track_rect.left()) / track_rect.width().max(1.0))
                .clamp(0.0, 1.0);
            let mut next = min + t * (max - min);
            if step > 0.0 {
                next = ((next - min) / step).round() * step + min;
            }
            let next = next.clamp(min, max);
            if (next - *value).abs() > 1e-6 {
                *value = next;
                changed = true;
            }
        }
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let span = (max - min).max(1e-6);
    let t = ((*value - min) / span).clamp(0.0, 1.0);
    let painter = ui.painter();
    let track_color = if enabled {
        track
    } else {
        egui::Color32::from_rgba_unmultiplied(track.r(), track.g(), track.b(), 120)
    };
    painter.rect_filled(track_rect, 2.0, track_color);
    let fill_w = (track_rect.width() * t).max(0.0);
    if fill_w > 0.1 {
        let fill_rect = egui::Rect::from_min_size(
            track_rect.min,
            egui::vec2(fill_w, track_rect.height()),
        );
        let fill_color = if !enabled {
            egui::Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 110)
        } else if hovered {
            hover_fill
        } else {
            fill
        };
        painter.rect_filled(fill_rect, 2.0, fill_color);
    }
    if thumb_always || hovered {
        let cx = track_rect.left() + track_rect.width() * t;
        let cy = track_rect.center().y;
        painter.circle_filled(
            egui::pos2(cx, cy + 1.0),
            thumb_radius + 1.0,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 70),
        );
        painter.circle_filled(
            egui::pos2(cx, cy),
            thumb_radius,
            if thumb_always { egui::Color32::WHITE } else { egui::Color32::WHITE },
        );
        if thumb_always {
            painter.circle_stroke(
                egui::pos2(cx, cy),
                thumb_radius,
                egui::Stroke::new(1.0_f32, fill),
            );
        }
    }
    SliderResult { changed }
}

/// Web shadcn slider: 6px track, light primary fill and a white 16px thumb.
pub fn slider(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
) -> SliderResult {
    slider_impl(
        ui,
        width,
        enabled,
        value,
        min,
        max,
        step,
        SLIDER_TRACK,
        PRIMARY,
        egui::Color32::from_rgb(255, 255, 255),
        8.0,
        true,
    )
}

/// Style a standard egui widget (ComboBox / DragValue) like the web dark
/// shadcn controls, without leaking changed spacing/visuals to siblings.
pub fn with_combo_style<R>(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.scope(|ui| {
        let style = ui.style_mut();
        style.spacing.button_padding = egui::vec2(11.0, 6.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.icon_width = 14.0;
        style.spacing.icon_spacing = 6.0;
        style.spacing.combo_width = 120.0;
        style.spacing.menu_margin = egui::Margin::same(4);
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::proportional(13.5),
        );
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::proportional(13.5),
        );
        let white = |a: u8| egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let trigger_bg = white(10);
        let trigger_hover = white(20);
        let fg = egui::Color32::from_rgb(250, 250, 250);
        let radius = egui::CornerRadius::same(6);
        let v = &mut style.visuals;
        v.window_fill = egui::Color32::from_rgb(23, 23, 23);
        v.window_stroke = egui::Stroke::new(1.0_f32, white(26));
        v.menu_corner_radius = radius;
        v.window_corner_radius = radius;
        v.window_shadow = egui::epaint::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: egui::Color32::from_black_alpha(120),
        };
        v.popup_shadow = v.window_shadow;
        v.selection.bg_fill = egui::Color32::from_rgb(38, 38, 38);
        v.selection.stroke = egui::Stroke::NONE;
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.bg_stroke = egui::Stroke::new(1.0_f32, white(38));
            w.corner_radius = radius;
            w.expansion = 0.0;
            w.fg_stroke = egui::Stroke::new(1.0_f32, fg);
            w.bg_fill = trigger_bg;
            w.weak_bg_fill = trigger_bg;
        }
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, fg);
        for w in [
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.bg_fill = trigger_hover;
            w.weak_bg_fill = trigger_hover;
            w.bg_stroke = egui::Stroke::new(1.0_f32, white(26));
        }
        v.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(115, 115, 115));
        add(ui)
    })
    .inner
}

/// Style the popup content of a ComboBox (the popup gets a fresh Ui from the
/// egui context, so its style does not inherit our scoped trigger style).
pub fn style_combo_popup(ui: &mut egui::Ui) {
    let style = ui.style_mut();
    style.spacing.item_spacing = egui::vec2(4.0, 2.0);
    style.spacing.button_padding = egui::vec2(8.0, 6.0);
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(13.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(13.5),
    );
    let fg = egui::Color32::from_rgb(250, 250, 250);
    let accent = egui::Color32::from_rgb(38, 38, 38);
    let radius = egui::CornerRadius::same(4);
    let v = &mut style.visuals;
    v.selection.bg_fill = accent;
    v.selection.stroke = egui::Stroke::NONE;
    for w in [&mut v.widgets.inactive] {
        w.bg_fill = egui::Color32::TRANSPARENT;
        w.weak_bg_fill = egui::Color32::TRANSPARENT;
        w.bg_stroke = egui::Stroke::NONE;
        w.fg_stroke = egui::Stroke::new(1.0_f32, fg);
        w.corner_radius = radius;
        w.expansion = 0.0;
    }
    for w in [&mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.bg_fill = accent;
        w.weak_bg_fill = accent;
        w.bg_stroke = egui::Stroke::NONE;
        w.fg_stroke = egui::Stroke::new(1.0_f32, fg);
        w.corner_radius = radius;
        w.expansion = 0.0;
    }
}
