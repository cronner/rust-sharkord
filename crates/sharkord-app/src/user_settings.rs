//! User settings modal: profile, devices, hotkeys, password, sessions,
//! notifications, other client preferences and account deletion.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use serde_json::{json, Value};
use sharkord_core::state::ClientState;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::Prefs;
use crate::gpu;
use crate::icons::{nav_row, LineIcon, NavIcon};
use crate::images::{self, ImageCache};
use crate::video_codec::{self, CameraCapture};
use crate::worker::UiCommand;

const BG: egui::Color32 = egui::Color32::from_rgb(49, 51, 56);
const SIDEBAR: egui::Color32 = egui::Color32::from_rgb(43, 45, 49);
const CARD: egui::Color32 = egui::Color32::from_rgb(56, 58, 64);
const BORDER: egui::Color32 = egui::Color32::from_rgb(63, 65, 71);
const TEXT: egui::Color32 = egui::Color32::from_rgb(242, 243, 245);
const MUTED: egui::Color32 = egui::Color32::from_rgb(148, 155, 164);
const BLURPLE: egui::Color32 = egui::Color32::from_rgb(88, 101, 242);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const RED: egui::Color32 = egui::Color32::from_rgb(218, 55, 60);
const RED_BG: egui::Color32 = egui::Color32::from_rgb(74, 40, 42);
const GREEN: egui::Color32 = egui::Color32::from_rgb(110, 200, 130);
const WARN: egui::Color32 = egui::Color32::from_rgb(230, 170, 80);

const PROFILE_COLORS: [&str; 12] = [
    "#262626", "#5865f2", "#3ba55c", "#faa81a", "#ed4245", "#eb459e", "#9b59b6", "#1abc9c",
    "#3498db", "#e67e22", "#95a5a6", "#ffffff",
];

enum WebcamPreviewMsg {
    Frame(Vec<u8>, u32, u32),
    Error(String),
}

const LOCALES: [(&str, &str); 9] = [
    ("en", "English"),
    ("cs", "Čeština"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("ru", "Русский"),
    ("zh", "中文"),
    ("pt-BR", "Português (Brasil)"),
    ("tr", "Türkçe"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UserTab {
    Profile,
    Devices,
    Hotkeys,
    Password,
    Sessions,
    Notifications,
    Others,
    DeleteAccount,
}

pub struct UserSettingsPanel {
    pub open: bool,
    tab: UserTab,
    error: Option<String>,
    message: Option<String>,
    name: String,
    bio: String,
    profile_color: String,
    avatar_path: String,
    banner_path: String,
    prefs: Prefs,
    input_devices: Vec<String>,
    output_devices: Vec<String>,
    devices_loaded: bool,
    current_password: String,
    new_password: String,
    confirm_password: String,
    sessions: Option<Vec<Value>>,
    sessions_loading: bool,
    disconnect_confirm: Option<String>,
    delete_password: String,
    delete_wipe: bool,
    delete_confirm: bool,
    cameras: Vec<String>,
    gpus: Vec<gpu::GpuInfo>,
    mic_testing: bool,
    mic_level: Arc<AtomicU32>,
    mic_test_stop: Option<Arc<AtomicBool>>,
    mic_test_error: Arc<Mutex<Option<String>>>,
    webcam_preview_stop: Option<Arc<AtomicBool>>,
    webcam_preview_rx: Option<mpsc::Receiver<WebcamPreviewMsg>>,
    webcam_preview_tex: Option<egui::TextureHandle>,
    webcam_preview_error: Option<String>,
}

impl UserSettingsPanel {
    pub fn new() -> Self {
        UserSettingsPanel {
            open: false,
            tab: UserTab::Profile,
            error: None,
            message: None,
            name: String::new(),
            bio: String::new(),
            profile_color: "#262626".to_string(),
            avatar_path: String::new(),
            banner_path: String::new(),
            prefs: Prefs::default(),
            input_devices: Vec::new(),
            output_devices: Vec::new(),
            devices_loaded: false,
            current_password: String::new(),
            new_password: String::new(),
            confirm_password: String::new(),
            sessions: None,
            sessions_loading: false,
            disconnect_confirm: None,
            delete_password: String::new(),
            delete_wipe: false,
            delete_confirm: false,
            cameras: Vec::new(),
            gpus: Vec::new(),
            mic_testing: false,
            mic_level: Arc::new(AtomicU32::new(0)),
            mic_test_stop: None,
            mic_test_error: Arc::new(Mutex::new(None)),
            webcam_preview_stop: None,
            webcam_preview_rx: None,
            webcam_preview_tex: None,
            webcam_preview_error: None,
        }
    }

    fn stop_devices(&mut self) {
        if let Some(stop) = self.mic_test_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.mic_testing = false;
        self.mic_level.store(0, Ordering::Relaxed);
        if let Some(stop) = self.webcam_preview_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.webcam_preview_rx = None;
        self.webcam_preview_tex = None;
        self.webcam_preview_error = None;
    }

    pub fn open(&mut self, state: &ClientState, prefs: &Prefs) {
        self.stop_devices();
        self.open = true;
        self.tab = UserTab::Profile;
        self.error = None;
        self.message = None;
        self.avatar_path.clear();
        self.banner_path.clear();
        self.current_password.clear();
        self.new_password.clear();
        self.confirm_password.clear();
        self.sessions = None;
        self.sessions_loading = false;
        self.disconnect_confirm = None;
        self.delete_password.clear();
        self.delete_wipe = false;
        self.delete_confirm = false;
        self.prefs = prefs.clone();
        if let Some(own) = state.users.iter().find(|u| u.id == state.own_user_id) {
            self.name = own.name.clone();
            self.bio = own.bio.clone().unwrap_or_default();
            self.profile_color = own
                .profile_color
                .clone()
                .unwrap_or_else(|| "#262626".to_string());
        }
        self.load_devices();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.delete_confirm = false;
        self.stop_devices();
    }

    pub fn reset(&mut self) {
        self.stop_devices();
        *self = UserSettingsPanel::new();
    }


    fn load_devices(&mut self) {
        use cpal::traits::{DeviceTrait, HostTrait};
        let host = cpal::default_host();
        self.input_devices = host
            .input_devices()
            .map(|it| it.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default();
        self.output_devices = host
            .output_devices()
            .map(|it| it.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default();
        self.input_devices.sort();
        self.input_devices.dedup();
        self.output_devices.sort();
        self.output_devices.dedup();
        self.cameras = video_codec::list_cameras();
        self.gpus = gpu::list_gpus();
        self.devices_loaded = true;
    }

    fn send(&self, cmd_tx: &UnboundedSender<UiCommand>, cmd: UiCommand) {
        let _ = cmd_tx.send(cmd);
    }

    fn mutate(
        &mut self,
        cmd_tx: &UnboundedSender<UiCommand>,
        key: &str,
        path: &str,
        input: Value,
        ok: &str,
    ) {
        self.error = None;
        self.message = Some("Gemmer...".to_string());
        self.send(
            cmd_tx,
            UiCommand::RpcMutate {
                key: key.to_string(),
                path: path.to_string(),
                input: Some(input),
                ok: ok.to_string(),
            },
        );
    }

    pub fn on_rpc_data(&mut self, key: &str, value: Value) {
        if key == "user.sessions" {
            self.sessions_loading = false;
            self.sessions = value.as_array().cloned().or_else(|| {
                value.get("sessions").and_then(Value::as_array).cloned()
            });
            self.disconnect_confirm = None;
        }
    }

    pub fn on_rpc_done(&mut self, key: &str, message: String, cmd_tx: &UnboundedSender<UiCommand>) {
        if !key.starts_with("user.") {
            return;
        }
        self.error = None;
        self.message = Some(message);
        if key == "user.sessions.edit" {
            self.sessions = None;
            self.sessions_loading = true;
            self.send(
                cmd_tx,
                UiCommand::RpcQuery {
                    key: "user.sessions".to_string(),
                    path: "users.getOwnSessions".to_string(),
                    input: None,
                },
            );
        }
        if key == "user.password" {
            self.current_password.clear();
            self.new_password.clear();
            self.confirm_password.clear();
        }
    }

    pub fn on_rpc_error(&mut self, key: &str, error: String) {
        if key.starts_with("user.") {
            self.message = None;
            self.sessions_loading = false;
            self.error = Some(error);
        }
    }

    /// Draw the modal. Returns `Some(prefs)` when client preferences were saved.
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
        base_url: &str,
        images: &mut ImageCache,
    ) -> Option<Prefs> {
        if !self.open {
            return None;
        }
        let mut open = self.open;
        let mut close_clicked = false;
        let mut saved_prefs: Option<Prefs> = None;
        let screen = ctx.screen_rect();
        let max_outer_w = (screen.width() - 24.0).max(600.0);
        let max_outer_h = (screen.height() - 24.0).max(420.0);
        let win_w = 920.0_f32.min(max_outer_w - 56.0).max(560.0);
        let win_h = 780.0_f32.min(max_outer_h - 84.0).max(360.0);
        egui::Window::new("Brugerindstillinger")
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_width(win_w)
            .default_height(win_h)
            .min_width(win_w.min(720.0))
            .min_height(win_h.min(460.0))
            .max_width((max_outer_w - 56.0).max(560.0))
            .max_height((max_outer_h - 84.0).max(360.0))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .frame(
                egui::Frame::none()
                    .fill(BG)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::symmetric(16, 14)),
            )
            .show(ctx, |ui| {
                ui.set_min_width((win_w - 40.0).max(360.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Brugerindstillinger")
                            .color(TEXT)
                            .strong()
                            .size(15.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if crate::app::close_x_button(ui) {
                            close_clicked = true;
                        }
                    });
                });
                ui.separator();
                if let Some(err) = self.error.clone() {
                    egui::Frame::none()
                        .fill(RED_BG)
                        .rounding(5.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.colored_label(egui::Color32::from_rgb(248, 160, 160), err);
                        });
                }
                if let Some(msg) = self.message.clone() {
                    ui.colored_label(GREEN, msg);
                }
                ui.add_space(4.0);
                let banner_h = if self.error.is_some() { 34.0 } else { 0.0 }
                    + if self.message.is_some() { 22.0 } else { 0.0 };
                let body_h = (win_h - 140.0 - banner_h).max(180.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(172.0, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(172.0);
                            egui::ScrollArea::vertical()
                                .id_salt("user_settings_tabs")
                                .auto_shrink([false, false])
                                .max_height(body_h)
                                .show(ui, |ui| {
                                    ui.set_width(168.0);
                                    let tabs = [
                                        (UserTab::Profile, "Profil", LineIcon::Person),
                                        (UserTab::Devices, "Enheder", LineIcon::Headphones),
                                        (UserTab::Hotkeys, "Hotkeys", LineIcon::Keyboard),
                                        (UserTab::Password, "Adgangskode", LineIcon::Key),
                                        (UserTab::Sessions, "Sessioner", LineIcon::Sessions),
                                        (UserTab::Notifications, "Notifikationer", LineIcon::Bell),
                                        (UserTab::Others, "Andre", LineIcon::Sliders),
                                        (UserTab::DeleteAccount, "Slet konto", LineIcon::Trash),
                                    ];
                                    for (tab, label, icon) in tabs {
                                        let selected = self.tab == tab;
                                        if nav_row(ui, NavIcon::Line(icon), label, selected) {
                                            self.tab = tab;
                                            self.error = None;
                                            self.message = None;
                                            self.delete_confirm = false;
                                        }
                                    }
                                });
                        },
                    );
                    ui.separator();
                    let right_w = ui.available_width().max(280.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(right_w);
                            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                            egui::ScrollArea::vertical()
                                .id_salt("user_settings_body")
                                .auto_shrink([false, false])
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                                )
                                .max_height(body_h)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    match self.tab {
                                        UserTab::Profile => {
                                            self.ui_profile(ui, state, cmd_tx, base_url, images)
                                        }
                                        UserTab::Devices => self.ui_devices(ui, &mut saved_prefs),
                                        UserTab::Hotkeys => self.ui_hotkeys(ui, &mut saved_prefs),
                                        UserTab::Password => self.ui_password(ui, state, cmd_tx),
                                        UserTab::Sessions => self.ui_sessions(ui, cmd_tx),
                                        UserTab::Notifications => {
                                            self.ui_notifications(ui, &mut saved_prefs)
                                        }
                                        UserTab::Others => self.ui_others(ui, &mut saved_prefs),
                                        UserTab::DeleteAccount => {
                                            self.ui_delete(ui, state, cmd_tx)
                                        }
                                    }
                                });
                        },
                    );
                });
            });
        if close_clicked {
            open = false;
        }
        self.open = open;
        if !self.open {
            self.delete_confirm = false;
            self.stop_devices();
        }
        saved_prefs
    }

    fn save_prefs(&mut self, saved: &mut Option<Prefs>, message: &str) {
        *saved = Some(self.prefs.clone());
        self.error = None;
        self.message = Some(message.to_string());
    }

    fn ui_profile(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
        base_url: &str,
        images: &mut ImageCache,
    ) {
        ui.heading(egui::RichText::new("Din profil").color(TEXT));
        ui.label(
            egui::RichText::new("Opdater dine personlige oplysninger og dit udseende.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(6.0);
        let own = state.users.iter().find(|u| u.id == state.own_user_id);
        let has_avatar = own.and_then(|u| u.avatar.as_ref()).is_some();
        let has_banner = own.and_then(|u| u.banner.as_ref()).is_some();

        // Profile preview (banner + avatar + name) like the official client.
        let banner_tex = own
            .and_then(|u| images::user_banner_url(base_url, u))
            .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
        let avatar_tex = own
            .and_then(|u| images::user_avatar_url(base_url, u))
            .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
        let preview_color = parse_hex_color(&self.profile_color)
            .unwrap_or(egui::Color32::from_rgb(38, 38, 38));
        let preview_w = (ui.available_width() - 4.0).clamp(260.0, 560.0);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(preview_w, 150.0), egui::Sense::hover());
        let banner_rect =
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 108.0));
        let painter = ui.painter();
        painter.rect_filled(banner_rect, 8.0, preview_color);
        if let Some(tex) = banner_tex {
            painter.image(
                tex,
                banner_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        let avatar_center = egui::pos2(rect.left() + 48.0, banner_rect.bottom());
        images::paint_avatar(
            painter,
            avatar_center,
            34.0,
            &self.name,
            preview_color,
            true,
            false,
            avatar_tex,
            BG,
        );
        painter.text(
            egui::pos2(rect.left() + 94.0, rect.bottom() - 18.0),
            egui::Align2::LEFT_CENTER,
            truncate(&self.name, 28),
            egui::FontId::proportional(16.0),
            TEXT,
        );
        ui.add_space(8.0);

        ui.label(egui::RichText::new("Avatar").color(MUTED).size(12.0).strong());
        hint(ui, "Dit profilbillede. Skriv stien til en billedfil på computeren og tryk Upload avatar.");
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                if has_avatar { GREEN } else { MUTED },
                if has_avatar { "Avatar er sat" } else { "Intet avatar" },
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.avatar_path)
                    .hint_text("Sti til billedfil (fx C:\\billede.png)")
                    .desired_width(320.0),
            );
            let path = self.avatar_path.trim().to_string();
            if ui
                .add_enabled(!path.is_empty(), egui::Button::new("Upload avatar"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Uploader avatar...".to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "avatar".to_string(),
                        file_path: Some(path),
                    },
                );
            }
            if ui
                .add_enabled(has_avatar, egui::Button::new("Fjern"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Fjerner avatar...".to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "avatar".to_string(),
                        file_path: None,
                    },
                );
            }
        });
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Banner").color(MUTED).size(12.0).strong());
        hint(ui, "Det brede billede øverst på din profil. Samme fremgangsmåde som avatar.");
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                if has_banner { GREEN } else { MUTED },
                if has_banner { "Banner er sat" } else { "Intet banner" },
            );
            let edit_w = (ui.available_width() - 190.0).clamp(120.0, 320.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.banner_path)
                    .hint_text("Sti til billedfil")
                    .desired_width(edit_w),
            );
            let path = self.banner_path.trim().to_string();
            if ui
                .add_enabled(!path.is_empty(), egui::Button::new("Upload banner"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Uploader banner...".to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "banner".to_string(),
                        file_path: Some(path),
                    },
                );
            }
            if ui
                .add_enabled(has_banner, egui::Button::new("Fjern"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Fjerner banner...".to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "banner".to_string(),
                        file_path: None,
                    },
                );
            }
        });
        ui.add_space(10.0);
        let label_w = (ui.available_width() * 0.36).clamp(110.0, 190.0);
        let field_w = (ui.available_width() - label_w - 24.0).clamp(140.0, 340.0);
        egui::Grid::new("user_profile_grid")
            .num_columns(2)
            .min_col_width(label_w)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label("Brugernavn");
                    hint(ui, "Det navn andre ser på serveren. 1-24 tegn.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .desired_width(field_w)
                        .char_limit(24),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Bio");
                    hint(ui, "En kort tekst om dig, som vises på din profil.");
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.bio)
                        .desired_width(field_w)
                        .desired_rows(3)
                        .char_limit(160)
                        .hint_text("Fortæl lidt om dig selv..."),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Profilfarve");
                    hint(ui, "Farven på dit profilbillede og dit navn. Skriv en farvekode, fx #5865f2, eller vælg en nedenfor.");
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.profile_color)
                            .desired_width(110.0)
                            .char_limit(7),
                    );
                    let c = parse_hex_color(&self.profile_color)
                        .unwrap_or(egui::Color32::from_rgb(60, 64, 67));
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(44.0, 22.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, c);
                });
                ui.end_row();
            });
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Farvepalet").color(MUTED).size(12.0).strong());
        hint(ui, "Klik på en farve for at bruge den som profilfarve.");
        ui.horizontal_wrapped(|ui| {
            for hex in PROFILE_COLORS {
                let selected = self.profile_color.eq_ignore_ascii_case(hex);
                let color = parse_hex_color(hex).unwrap_or(egui::Color32::GRAY);
                let btn = egui::Button::new("")
                    .fill(color)
                    .min_size(egui::vec2(28.0, 28.0))
                    .stroke(if selected {
                        egui::Stroke::new(2.0, WHITE)
                    } else {
                        egui::Stroke::new(1.0, BORDER)
                    });
                if ui.add(btn).on_hover_text(hex).clicked() {
                    self.profile_color = hex.to_string();
                }
            }
        });
        ui.add_space(12.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem profil").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let name = self.name.trim().to_string();
            let color = self.profile_color.trim().to_string();
            if name.is_empty() || name.chars().count() > 24 {
                self.message = None;
                self.error = Some("Brugernavnet skal være 1-24 tegn.".to_string());
            } else if parse_hex_color(&color).is_none()
                || !(color.len() == 4 || color.len() == 7)
                || !color.starts_with('#')
            {
                self.message = None;
                self.error = Some("Farvekoden skal se ud som fx #5865f2.".to_string());
            } else {
                self.mutate(
                    cmd_tx,
                    "user.profile",
                    "users.update",
                    json!({
                        "name": name,
                        "profileColor": color,
                        "bio": self.bio.trim(),
                    }),
                    "Profilen er opdateret.",
                );
            }
        }
        ui.add_space(8.0);
    }

    fn ui_devices(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new("Enheder").color(TEXT));
        ui.label(
            egui::RichText::new("Administrer dine enheder og deres indstillinger.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        if !self.devices_loaded {
            self.load_devices();
        }

        ui.label(egui::RichText::new("Højttaler / afspilning").color(MUTED).size(12.0).strong());
        hint(ui, "Den enhed hvor du hører stemmekanaler og videoer.");
        let current = if self.prefs.playback_id.is_empty() {
            "Standardenhed".to_string()
        } else {
            self.prefs.playback_id.clone()
        };
        egui::ComboBox::from_id_salt("dev_playback")
            .selected_text(current)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.prefs.playback_id, String::new(), "Standardenhed");
                for name in &self.output_devices {
                    ui.selectable_value(&mut self.prefs.playback_id, name.clone(), name);
                }
            });
        ui.add_space(6.0);

        ui.label(egui::RichText::new("Mikrofon").color(MUTED).size(12.0).strong());
        hint(ui, "Den enhed der optager din stemme, når du taler.");
        let current = if self.prefs.microphone_id.is_empty() {
            "Standardenhed".to_string()
        } else {
            self.prefs.microphone_id.clone()
        };
        egui::ComboBox::from_id_salt("dev_mic")
            .selected_text(current)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.prefs.microphone_id, String::new(), "Standardenhed");
                for name in &self.input_devices {
                    ui.selectable_value(&mut self.prefs.microphone_id, name.clone(), name);
                }
            });
        ui.add_space(6.0);

        ui.label(egui::RichText::new("Støjfilter").color(MUTED).size(12.0).strong());
        hint(ui, "Fjerner baggrundsstøj fra mikrofonen, fx ventilator og tastelyd. Vælg Fra for at slå dette filter fra.");
        let noise_label = if self.prefs.noise_suppression == "none" {
            "Fra"
        } else {
            "Standard (fjerner baggrundsstøj)"
        };
        egui::ComboBox::from_id_salt("dev_noise")
            .selected_text(noise_label)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.prefs.noise_suppression,
                    "none".to_string(),
                    "Fra",
                );
                ui.selectable_value(
                    &mut self.prefs.noise_suppression,
                    "standard".to_string(),
                    "Standard (fjerner baggrundsstøj)",
                );
            });
        ui.label(
            egui::RichText::new("Støjfiltret virker med det samme – også mens du er i en stemmekanal. Skift af mikrofon eller højttaler bruger du ved at forlade og genindtræde i kanalen.")
                .color(MUTED)
                .size(11.0),
        );
        ui.add_space(4.0);
        ui.add_enabled(
            false,
            egui::Checkbox::new(
                &mut self.prefs.echo_cancellation,
                "Fjern ekko fra højttalere (ikke klar endnu)",
            ),
        );
        hint(ui, "Fjerner din egen stemme, når den kommer tilbage fra højttalerne. Virker ikke i denne klient endnu.");
        ui.checkbox(
            &mut self.prefs.auto_gain_control,
            "Juster mikrofonstyrken automatisk",
        );
        hint(ui, "Justerer mikrofonlyden automatisk, så du høres lige højt hele tiden.");
        ui.checkbox(&mut self.prefs.noise_gate_enabled, "Dæmp mikrofonen, når du ikke taler");
        hint(ui, "Dæmper mikrofonen, når du ikke taler, så baggrundslyd ikke kommer med.");
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.prefs.noise_gate_enabled, |ui| {
                ui.label("Lydgrænse");
                ui.add(egui::DragValue::new(&mut self.prefs.noise_gate_threshold_db).range(-80..=0));
            });
        });
        hint(ui, "Bestemmer hvor stille der skal være, før mikrofonen dæmpes. Lavere tal gør mikrofonen mere følsom.");
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Mikrofontest").color(MUTED).size(12.0).strong());
        hint(ui, "Vis mikrofonens niveau, så du kan se om den virker. Grøn betyder et godt niveau, og rød betyder, at lyden er for høj. Testen bruger de valgte filtre.");
        ui.horizontal(|ui| {
            if self.mic_testing {
                if ui.button("Stop test").clicked() {
                    if let Some(stop) = self.mic_test_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    self.mic_testing = false;
                    self.mic_level.store(0, Ordering::Relaxed);
                }
                let level = self.mic_level.load(Ordering::Relaxed) as f32 / 1000.0;
                let bar_w = (ui.available_width() - 110.0).clamp(80.0, 260.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(bar_w, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 4.0, CARD);
                let fill = egui::Rect::from_min_size(
                    rect.min,
                    egui::vec2(rect.width() * level.clamp(0.0, 1.0), rect.height()),
                );
                let bar_color = if level > 0.85 { RED } else { GREEN };
                ui.painter().rect_filled(fill, 4.0, bar_color);
                ui.label(
                    egui::RichText::new(format!("{:.0} dB", -70.0 + level * 70.0))
                        .color(MUTED)
                        .size(12.0),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            } else if ui.button("Start mikrofontest").clicked() {
                if let Some(stop) = self.mic_test_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                let stop = Arc::new(AtomicBool::new(false));
                let level = Arc::new(AtomicU32::new(0));
                if let Ok(mut err) = self.mic_test_error.lock() {
                    *err = None;
                }
                let device_name = self.prefs.microphone_id.clone();
                let level_thread = level.clone();
                let stop_thread = stop.clone();
                let err_thread = self.mic_test_error.clone();
                let filters = crate::audio_engine::MicFilterConfig {
                    noise_suppression: self.prefs.noise_suppression != "none",
                    noise_gate_enabled: self.prefs.noise_gate_enabled,
                    noise_gate_threshold_db: self.prefs.noise_gate_threshold_db as f32,
                    auto_gain_control: self.prefs.auto_gain_control,
                };
                std::thread::spawn(move || {
                    run_mic_test(device_name, level_thread, stop_thread, err_thread, filters);
                });
                self.mic_level = level;
                self.mic_test_stop = Some(stop);
                self.mic_testing = true;
            }
        });
        if let Ok(err) = self.mic_test_error.lock() {
            if let Some(err) = err.as_ref() {
                ui.colored_label(WARN, err);
            }
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("Webcam og video").color(TEXT).strong());
        ui.label(egui::RichText::new("Kamera").color(MUTED).size(12.0).strong());
        hint(ui, "Det kamera der bruges, når du slår video til i en stemmekanal.");
        let current_cam = if self.prefs.webcam_id.is_empty() {
            "Standardkamera".to_string()
        } else {
            self.prefs.webcam_id.clone()
        };
        egui::ComboBox::from_id_salt("dev_webcam")
            .selected_text(current_cam)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.prefs.webcam_id, String::new(), "Standardkamera");
                for name in &self.cameras {
                    ui.selectable_value(&mut self.prefs.webcam_id, name.clone(), name);
                }
            });
        if self.cameras.is_empty() {
            ui.label(
                egui::RichText::new("Ingen kamera fundet på denne computer.")
                    .color(MUTED)
                    .size(11.5),
            );
        }
        hint(ui, "Opløsning er hvor skarpt billedet er. FPS er antal billeder i sekundet – højere giver mere flydende video.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Opløsning");
            let res_label = format!("{}x{}", self.prefs.webcam_width, self.prefs.webcam_height);
            egui::ComboBox::from_id_salt("dev_webcam_res")
                .selected_text(res_label)
                .width(120.0)
                .show_ui(ui, |ui| {
                    for (w, h) in [(640u32, 480u32), (1280, 720), (1920, 1080)] {
                        ui.selectable_value(
                            &mut self.prefs.webcam_width,
                            w,
                            format!("{w}x{h}"),
                        );
                        if self.prefs.webcam_width == w {
                            self.prefs.webcam_height = h;
                        }
                    }
                });
            ui.label("Billeder pr. sekund");
            egui::ComboBox::from_id_salt("dev_webcam_fps")
                .selected_text(self.prefs.webcam_fps.to_string())
                .width(70.0)
                .show_ui(ui, |ui| {
                    for fps in [15u32, 24, 30, 60] {
                        ui.selectable_value(&mut self.prefs.webcam_fps, fps, fps.to_string());
                    }
                });
        });
        ui.checkbox(&mut self.prefs.mirror_own_video, "Spejlvend dit eget video-billede");
        hint(ui, "Vender dit eget kamerabillede i forhåndsvisningen i indstillingerne. Andre ser dig normalt.");
        ui.add_enabled_ui(true, |ui| {
            ui.checkbox(
                &mut self.prefs.simulcast_enabled,
                "Send flere videokvaliteter",
            );
        });
        hint(ui, "Sender videoen i flere kvaliteter, så personer med dårligt internet kan se en lavere kvalitet. Virker kun, hvis serveren tillader det. Gemmes kun endnu.");
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Hardwareacceleration").color(MUTED).size(12.0).strong());
        ui.checkbox(
            &mut self.prefs.hardware_acceleration,
            "Brug computerens grafik til video (hardwareacceleration)",
        );
        ui.label(
            egui::RichText::new(
                "Bruger computerens grafikchip til at afspille og behandle video, så det går hurtigere og bruger mindre strøm. Slå fra, hvis video giver problemer. Ændringen virker næste gang, du starter video, deler skærm eller åbner en video.",
            )
            .color(MUTED)
            .size(11.0),
        );
        ui.add_enabled_ui(self.prefs.hardware_acceleration, |ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Grafikchip til video").color(TEXT).size(12.0).strong());
            let selected_label = if self.prefs.gpu_name.is_empty() {
                "Standard (Windows vælger)".to_string()
            } else if let Some(found) = self
                .gpus
                .iter()
                .find(|g| g.name.eq_ignore_ascii_case(self.prefs.gpu_name.trim()))
            {
                gpu::label(found)
            } else {
                format!("{} (ikke fundet)", self.prefs.gpu_name)
            };
            egui::ComboBox::from_id_salt("video_gpu")
                .selected_text(selected_label)
                .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.prefs.gpu_name,
                        String::new(),
                        "Standard (Windows vælger)",
                    );
                    for g in &self.gpus {
                        ui.selectable_value(&mut self.prefs.gpu_name, g.name.clone(), gpu::label(g));
                    }
                });
            hint(ui, "Vælg hvilken grafikchip der skal bruge hardwareacceleration til kamera, skærmdeling og videoafspilning. Skærmdeling bruger altid grafikchippen til den skærm, du deler. Hvis grafikchippen ikke kan, bruger programmet software.");
            if self.gpus.is_empty() {
                ui.label(
                    egui::RichText::new("Ingen grafikchips fundet.")
                        .color(MUTED)
                        .size(11.0),
                );
            } else if !self.prefs.gpu_name.trim().is_empty()
                && !self
                    .gpus
                    .iter()
                    .any(|g| g.name.eq_ignore_ascii_case(self.prefs.gpu_name.trim()))
            {
                ui.colored_label(
                    WARN,
                    egui::RichText::new(
                        "Den valgte grafikchip blev ikke fundet. Windows' standard bliver brugt.",
                    )
                    .size(11.0),
                );
            }
        });
        hint(ui, "Forhåndsvisning viser, hvordan dit kamera ser ud med de valgte indstillinger.");
        ui.horizontal(|ui| {
            if self.webcam_preview_rx.is_some() {
                if ui.button("Stop webcam-forhåndsvisning").clicked() {
                    if let Some(stop) = self.webcam_preview_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    self.webcam_preview_rx = None;
                    self.webcam_preview_tex = None;
                    self.webcam_preview_error = None;
                }
            } else if ui.button("Start webcam-forhåndsvisning").clicked() {
                if let Some(stop) = self.webcam_preview_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                let (tx, rx) = mpsc::channel();
                let stop = Arc::new(AtomicBool::new(false));
                let device_index = self
                    .cameras
                    .iter()
                    .position(|c| c == &self.prefs.webcam_id)
                    .unwrap_or(0);
                let w = self.prefs.webcam_width;
                let h = self.prefs.webcam_height;
                let fps = self.prefs.webcam_fps;
                let stop_thread = stop.clone();
                std::thread::spawn(move || {
                    run_webcam_preview(device_index, w, h, fps, tx, stop_thread);
                });
                self.webcam_preview_stop = Some(stop);
                self.webcam_preview_rx = Some(rx);
                self.webcam_preview_tex = None;
                self.webcam_preview_error = None;
            }
        });
        if let Some(rx) = self.webcam_preview_rx.take() {
            let mut keep = true;
            loop {
                match rx.try_recv() {
                    Ok(WebcamPreviewMsg::Frame(rgba, w, h)) => {
                        if w > 0 && h > 0 && rgba.len() >= (w * h * 4) as usize {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [w as usize, h as usize],
                                &rgba,
                            );
                            self.webcam_preview_tex = Some(ui.ctx().load_texture(
                                "webcam_preview",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                            self.webcam_preview_error = None;
                        }
                    }
                    Ok(WebcamPreviewMsg::Error(err)) => {
                        self.webcam_preview_error = Some(err);
                        keep = false;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        keep = false;
                        break;
                    }
                }
            }
            if keep {
                self.webcam_preview_rx = Some(rx);
                ui.ctx().request_repaint_after(Duration::from_millis(66));
            } else {
                if let Some(stop) = self.webcam_preview_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
            }
        }
        if let Some(tex) = self.webcam_preview_tex.as_ref() {
            let size = tex.size_vec2();
            let width = (ui.available_width() - 4.0).clamp(180.0, 320.0);
            let height = (width * size.y / size.x.max(1.0)).clamp(60.0, 360.0);
            let mut img = egui::Image::new(egui::load::SizedTexture::new(
                tex.id(),
                egui::vec2(width, height),
            ))
            .fit_to_exact_size(egui::vec2(width, height));
            if self.prefs.mirror_own_video {
                img = img.uv(egui::Rect::from_min_max(
                    egui::pos2(1.0, 0.0),
                    egui::pos2(0.0, 1.0),
                ));
            }
            ui.add(img);
        } else if let Some(err) = self.webcam_preview_error.as_ref() {
            ui.colored_label(WARN, format!("Webcam: {err}"));
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("Skærmdeling").color(TEXT).strong());
        hint(ui, "Indstillinger for når du deler din skærm eller et program i en stemmekanal.");
        hint(ui, "Opløsning er hvor skarpt billedet er. Billeder pr. sekund er hvor flydende videoen vises.");
        hint(ui, "Vælg hvor skarpt og flydende skærmbilledet skal være. Lavere kvalitet kræver mindre internet.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Opløsning");
            let res_label = format!("{}x{}", self.prefs.screen_width, self.prefs.screen_height);
            egui::ComboBox::from_id_salt("dev_screen_res")
                .selected_text(res_label)
                .width(120.0)
                .show_ui(ui, |ui| {
                    for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440)] {
                        let selected = self.prefs.screen_width == w && self.prefs.screen_height == h;
                        if ui
                            .selectable_label(selected, format!("{w}x{h}"))
                            .clicked()
                        {
                            self.prefs.screen_width = w;
                            self.prefs.screen_height = h;
                        }
                    }
                });
            ui.label("Billeder pr. sekund");
            egui::ComboBox::from_id_salt("dev_screen_fps")
                .selected_text(self.prefs.screen_fps.to_string())
                .width(70.0)
                .show_ui(ui, |ui| {
                    for fps in [15u32, 30, 60] {
                        let selected = self.prefs.screen_fps == fps;
                        if ui
                            .selectable_label(selected, fps.to_string())
                            .clicked()
                        {
                            self.prefs.screen_fps = fps;
                        }
                    }
                });
        });
        hint(ui, "Hvor meget internet skærmbilledet må bruge. Højere tal giver skarpere billede, men bruger mere internet.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Maks. internetbrug");
            ui.add(
                egui::DragValue::new(&mut self.prefs.screen_bitrate_kbps)
                    .range(500..=20_000)
                    .suffix(" kbit/s"),
            );
            ui.label("Billedformat");
            egui::ComboBox::from_id_salt("dev_screen_codec")
                .selected_text(self.prefs.screen_codec.to_uppercase())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for codec in ["h264", "av1"] {
                        ui.selectable_value(
                            &mut self.prefs.screen_codec,
                            codec.to_string(),
                            codec.to_uppercase(),
                        );
                    }
                });
        });
        hint(ui, "Billedformat bestemmer, hvordan billedet pakkes. H.264 virker overalt. AV1 kræver AV1-kodning på din computer og at modtageren kan afspille AV1; det kan være hurtigere og skarpere ved samme internetbrug.");
        hint(ui, "H.265 understøttes ikke af serveren, så det kan ikke vælges.");
        hint(ui, "Markør bestemmer, om din musepil er med i det delte billede. Optimer til vælger, om billedet skal være skarpest til tekst eller mest flydende til spil. Begge dele gemmes kun endnu – de ændrer ikke skærmdelingen.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Markør");
            let cursor_label = match self.prefs.screen_cursor.as_str() {
                "motion" => "Kun ved bevægelse",
                "never" => "Skjult",
                _ => "Altid synlig",
            };
            egui::ComboBox::from_id_salt("dev_screen_cursor")
                .selected_text(cursor_label)
                .width(120.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.prefs.screen_cursor,
                        "always".to_string(),
                        "Altid synlig",
                    );
                    ui.selectable_value(
                        &mut self.prefs.screen_cursor,
                        "motion".to_string(),
                        "Kun ved bevægelse",
                    );
                    ui.selectable_value(
                        &mut self.prefs.screen_cursor,
                        "never".to_string(),
                        "Skjult",
                    );
                });
            ui.label("Optimer til");
            let opt_label = if self.prefs.screen_optimize == "motion" {
                "Bevægelse / spil"
            } else {
                "Skarp tekst / detaljer"
            };
            egui::ComboBox::from_id_salt("dev_screen_opt")
                .selected_text(opt_label)
                .width(130.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.prefs.screen_optimize,
                        "detail".to_string(),
                        "Skarp tekst / detaljer",
                    );
                    ui.selectable_value(
                        &mut self.prefs.screen_optimize,
                        "motion".to_string(),
                        "Bevægelse / spil",
                    );
                });
        });
        ui.checkbox(
            &mut self.prefs.share_system_audio,
            "Del systemlyd som standard",
        );
        hint(ui, "Del computerens lyd sammen med skærmen. Slå fra, hvis du kun vil dele billedet.");
        ui.label(
            egui::RichText::new(
                "Opløsning, billeder pr. sekund og internetbrug virker med det samme. Billedformat, markør og optimering gemmes kun endnu. Støjfiltrene virker; fjernelse af ekko er ikke klar endnu.",
            )
            .color(WARN)
            .size(11.5),
        );
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem enhedsindstillinger").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, "Enhedsindstillinger gemt.");
        }
    }

    fn ui_hotkeys(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new("Hotkeys (tastaturgenveje)").color(TEXT));
        ui.label(
            egui::RichText::new(
                "Tastaturgenvejene virker kun, når appvinduet er åbent og har fokus.",
            )
            .color(MUTED)
            .size(12.0),
        );
        ui.add_space(8.0);
        ui.checkbox(&mut self.prefs.hotkeys_enabled, "Brug tastaturgenveje");
        hint(ui, "Tastaturgenveje virker kun, når appvinduet er aktivt.");
        ui.add_space(6.0);
        let label_w = (ui.available_width() * 0.36).clamp(110.0, 190.0);
        let field_w = (ui.available_width() - label_w - 24.0).clamp(120.0, 240.0);
        egui::Grid::new("hotkeys_grid")
            .num_columns(2)
            .min_col_width(label_w)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label("Slå mikrofon til/fra");
                    hint(ui, "Slår din mikrofon til eller fra i stemmekanalen.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.hotkey_toggle_mic)
                        .hint_text("fx Ctrl+Shift+M")
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Slå al lyd til/fra");
                    hint(ui, "Slår al lyd fra, så du hverken hører andre eller dig selv.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.hotkey_toggle_sound)
                        .hint_text("fx Ctrl+Shift+D")
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Tal kun, når du holder en tast nede");
                    hint(ui, "Hold genvejen nede for at tale. Genvejen gemmes, men virker ikke endnu.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.hotkey_push_to_talk)
                        .hint_text("fx Ctrl+Space")
                        .desired_width(field_w),
                );
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem hotkeys").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, "Hotkey-indstillinger gemt.");
        }
    }

    fn ui_password(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        ui.heading(egui::RichText::new("Adgangskode").color(TEXT));
        ui.label(
            egui::RichText::new("I denne sektion kan du opdatere din adgangskode.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        if !state.own_password_set {
            ui.colored_label(
                WARN,
                "Denne konto logger ind via en anden tjeneste og har derfor ingen adgangskode i Sharkord, du kan ændre.",
            );
            return;
        }
        let label_w = (ui.available_width() * 0.36).clamp(110.0, 190.0);
        let field_w = (ui.available_width() - label_w - 24.0).clamp(140.0, 300.0);
        egui::Grid::new("password_grid")
            .num_columns(2)
            .min_col_width(label_w)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label("Nuværende adgangskode");
                    hint(ui, "Din nuværende adgangskode til Sharkord.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.current_password)
                        .password(true)
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Ny adgangskode");
                    hint(ui, "Mindst 4 tegn. Vælg en du ikke bruger andre steder.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_password)
                        .password(true)
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Bekræft ny adgangskode");
                    hint(ui, "Skriv den nye adgangskode igen, så den er rigtig.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.confirm_password)
                        .password(true)
                        .desired_width(field_w),
                );
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Opdater adgangskode").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            if self.current_password.len() < 4
                || self.new_password.len() < 4
                || self.confirm_password.len() < 4
            {
                self.message = None;
                self.error = Some("Adgangskoder skal være mindst 4 tegn.".to_string());
            } else if self.new_password != self.confirm_password {
                self.message = None;
                self.error = Some("Den nye adgangskode og bekræftelsen matcher ikke.".to_string());
            } else if self.new_password == self.current_password {
                self.message = None;
                self.error = Some("Den nye adgangskode skal være forskellig fra den nuværende.".to_string());
            } else {
                self.mutate(
                    cmd_tx,
                    "user.password",
                    "users.updatePassword",
                    json!({
                        "currentPassword": self.current_password,
                        "newPassword": self.new_password,
                        "confirmNewPassword": self.confirm_password,
                    }),
                    "Adgangskoden er opdateret. Log ind igen.",
                );
            }
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Når adgangskoden ændres, afbrydes alle dine sessioner – også denne.")
                .color(MUTED)
                .size(11.5),
        );
    }

    fn ui_sessions(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Sessioner").color(TEXT));
        ui.label(
            egui::RichText::new("Alle enheder, der i øjeblikket er forbundet til denne server med din konto.")
                .color(MUTED)
                .size(12.0),
        );
        hint(ui, "Klik Afbryd for at logge en anden enhed ud. Din nuværende enhed kan ikke afbrydes her.");
        ui.add_space(6.0);
        if ui.button("Opdater").clicked() {
            self.sessions = None;
            self.sessions_loading = false;
        }
        if self.sessions.is_none() && !self.sessions_loading {
            self.sessions_loading = true;
            self.send(
                cmd_tx,
                UiCommand::RpcQuery {
                    key: "user.sessions".to_string(),
                    path: "users.getOwnSessions".to_string(),
                    input: None,
                },
            );
        }
        ui.add_space(6.0);
        if self.sessions_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Henter sessioner...");
            });
            return;
        }
        let Some(sessions) = self.sessions.clone() else {
            return;
        };
        if sessions.is_empty() {
            ui.weak("Ingen aktive sessioner fundet.");
            return;
        }
        for s in &sessions {
            let id = s.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let current = s.get("current").and_then(Value::as_bool).unwrap_or(false);
            let device = s.get("device").and_then(Value::as_str).unwrap_or("");
            let browser = s.get("browser").and_then(Value::as_str).unwrap_or("");
            let os = s.get("os").and_then(Value::as_str).unwrap_or("");
            let ip = s.get("ip").and_then(Value::as_str).unwrap_or("");
            let connected = s.get("connectedAt").and_then(Value::as_i64);
            let last_active = s.get("lastActiveAt").and_then(Value::as_i64);
            let in_voice = s.get("voiceChannelId").and_then(Value::as_i64).is_some();
            egui::Frame::none()
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .rounding(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(if device.is_empty() { "Ukendt enhed" } else { device });
                        if current {
                            ui.label(
                                egui::RichText::new("Denne session")
                                    .color(GREEN)
                                    .size(11.5)
                                    .strong(),
                            );
                        }
                        if in_voice {
                            ui.label(
                                egui::RichText::new("I en stemmekanal")
                                    .color(MUTED)
                                    .size(11.0),
                            );
                        }
                    });
                    let mut details = Vec::new();
                    if !browser.is_empty() {
                        details.push(browser.to_string());
                    }
                    if !os.is_empty() {
                        details.push(os.to_string());
                    }
                    if !ip.is_empty() {
                        details.push(ip.to_string());
                    }
                    if !details.is_empty() {
                        ui.label(egui::RichText::new(details.join(" · ")).color(MUTED).size(11.5));
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "Forbundet: {}   ·   Sidst aktiv: {}",
                            fmt_ms(connected),
                            fmt_ms(last_active)
                        ))
                        .color(MUTED)
                        .size(11.0),
                    );
                    if !current {
                        if self.disconnect_confirm.as_deref() == Some(id.as_str()) {
                            ui.horizontal(|ui| {
                                ui.colored_label(WARN, "Afbryd denne enhed?");
                                if ui.button("Ja, afbryd").clicked() {
                                    self.disconnect_confirm = None;
                                    self.mutate(
                                        cmd_tx,
                                        "user.sessions.edit",
                                        "users.disconnectOwnSession",
                                        json!({ "sessionId": id }),
                                        "Sessionen er afbrudt.",
                                    );
                                }
                                if ui.button("Annuller").clicked() {
                                    self.disconnect_confirm = None;
                                }
                            });
                        } else if ui.button("Afbryd").clicked() {
                            self.disconnect_confirm = Some(id);
                        }
                    }
                });
            ui.add_space(4.0);
        }
    }

    fn ui_notifications(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new("Notifikationer").color(TEXT));
        ui.label(
            egui::RichText::new("Styr hvornår du får notifikationer.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        ui.checkbox(
            &mut self.prefs.notify_all_messages,
            "Alle beskeder",
        );
        hint(ui, "Giv besked om hver ny besked i alle kanaler.");
        ui.checkbox(
            &mut self.prefs.notify_mentions_only,
            "Kun når nogen omtaler dig",
        );
        hint(ui, "Giv kun besked, når nogen skriver @ og dit navn.");
        ui.checkbox(
            &mut self.prefs.notify_dms,
            "Private beskeder",
        );
        hint(ui, "Giv besked om hver ny privat besked.");
        ui.checkbox(
            &mut self.prefs.notify_replies,
            "Svar på mine beskeder",
        );
        hint(ui, "Giv besked, når nogen svarer på en af dine beskeder. Virker ikke, hvis 'Alle beskeder' er slået til.");
        ui.checkbox(
            &mut self.prefs.notify_plugins,
            "Beskeder fra tilføjelser (plugins)",
        );
        hint(ui, "Lad ekstra programmer, som er tilføjet serveren, sende dig notifikationer.");
        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("Lyde").color(TEXT).strong());
        ui.checkbox(
            &mut self.prefs.notification_sounds,
            "Afspil en lyd ved notifikationer",
        );
        hint(ui, "Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.message_sent_sound,
            "Afspil en lyd, når du sender en besked",
        );
        hint(ui, "Virker ikke endnu – indstillingen gemmes kun.");
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(
                "Skrivebordsnotifikationer og lyde er endnu ikke koblet på denne native klient; indstillingerne gemmes lokalt.",
            )
            .color(WARN)
            .size(11.5),
        );
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem notifikationer").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, "Notifikationsindstillinger gemt.");
        }
    }

    fn ui_others(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new("Andre").color(TEXT));
        ui.label(
            egui::RichText::new("Generelle indstillinger for Sharkords opførsel.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        ui.checkbox(
            &mut self.prefs.auto_join_last_channel,
            "Åbn den sidste tekstkanal automatisk",
        );
        hint(ui, "Når du logger på, åbner appen den tekstkanal, du var i sidst.");
        ui.checkbox(
            &mut self.prefs.voice_chat_follows_voice,
            "Skift til stemmevisningen, når du går ind i en stemmekanal",
        );
        hint(ui, "Viser automatisk den stemmekanal, du lige er gået ind i. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.close_voice_chat_on_leave,
            "Luk stemmevisningen, når du forlader kanalen",
        );
        hint(ui, "Lukker automatisk stemmevisningen, når du går ud af en stemmekanal. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.freeze_animated_avatars,
            "Vis animerede profilbilleder og baggrundsbilleder som stillbillede",
        );
        hint(ui, "Stopper bevægelse i animerede billeder, så de ikke bruger unødig tid. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.auto_load_youtube_embeds,
            "Vis YouTube-videoer automatisk i samtalen",
        );
        hint(ui, "Indlæser YouTube-videoer direkte i samtalen. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.always_show_all_embeds,
            "Vis altid forhåndsvisning af alle links",
        );
        hint(ui, "Viser altid en lille forhåndsvisning af links i beskeder. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.disable_embeds,
            "Skjul forhåndsvisninger af links",
        );
        hint(ui, "Viser ikke forhåndsvisninger af links i beskeder. Filer, du uploader, vises stadig.");
        ui.checkbox(
            &mut self.prefs.convert_ascii_emoji,
            "Lav følelsesikoner om til emoji, mens du skriver",
        );
        hint(ui, "Når du skriver :) eller <3, bliver det automatisk til 🙂 eller ❤.");
        ui.checkbox(
            &mut self.prefs.pause_new_streams_by_default,
            "Start nye videoer og skærmdelinger på pause",
        );
        hint(ui, "Nye videoer og skærmdelinger starter på pause. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.mute_stream_audio_by_default,
            "Start nye videoer og skærmdelinger uden lyd",
        );
        hint(ui, "Nye videoer og skærmdelinger starter uden lyd. Virker ikke endnu – indstillingen gemmes kun.");
        ui.checkbox(
            &mut self.prefs.start_on_channel_list,
            "Vis kanallisten først, når du åbner appen",
        );
        hint(ui, "Vis kanaloversigten, når intet er åbent. Virker ikke endnu – indstillingen gemmes kun.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Sprog i menuer og knapper");
            let current = LOCALES
                .iter()
                .find(|(code, _)| *code == self.prefs.language)
                .map(|(_, name)| *name)
                .unwrap_or("English");
            egui::ComboBox::from_id_salt("prefs_language")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (code, name) in LOCALES {
                        ui.selectable_value(&mut self.prefs.language, code.to_string(), name);
                    }
                });
        });
        hint(ui, "Vælg sproget i menuer og knapper. Appen findes kun på dansk endnu – valget gemmes kun.");
        ui.label(
            egui::RichText::new(
                "Appen er kun på dansk endnu. Flere af valgene ovenfor gemmes kun og ændrer ikke appen endnu – det står ved hvert valg.",
            )
            .color(WARN)
            .size(11.5),
        );
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem andre indstillinger").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, "Indstillinger gemt.");
        }
    }

    fn ui_delete(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        ui.heading(
            egui::RichText::new("Slet konto").color(egui::Color32::from_rgb(240, 110, 110)),
        );
        ui.label(
            egui::RichText::new("Dette sletter din konto permanent. Handlingen kan ikke fortrydes.")
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        let is_owner = state
            .users
            .iter()
            .find(|u| u.id == state.own_user_id)
            .is_some_and(|u| u.role_ids.contains(&1));
        if is_owner {
            ui.colored_label(
                WARN,
                "Serverens ejer-konto kan ikke slettes.",
            );
            return;
        }
        if state.own_password_set {
            ui.label("Bekræft med din adgangskode");
            hint(ui, "Skriv din adgangskode for at bekræfte, at det er dig.");
            ui.add(
                egui::TextEdit::singleline(&mut self.delete_password)
                    .password(true)
                    .desired_width(280.0),
            );
            ui.add_space(6.0);
        }
        ui.checkbox(
            &mut self.delete_wipe,
            "Slet også alle mine beskeder, reaktioner og uploads",
        );
        hint(ui, "Slå til for også at slette alt, du har skrevet og uploadet. Ellers står det tilbage som en anonym 'Slettet bruger'.");
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new("Slet min konto").color(WHITE).strong(),
                )
                .fill(RED),
            )
            .clicked()
        {
            self.delete_confirm = true;
        }
        if self.delete_confirm {
            ui.add_space(8.0);
            egui::Frame::none()
                .fill(RED_BG)
                .rounding(6.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.label(
                        if self.delete_wipe {
                            "Er du sikker? Alle dine beskeder og filer slettes også permanent."
                        } else {
                            "Er du sikker? Din konto slettes, og dine beskeder vises som 'Slettet bruger'."
                        },
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Ja, slet min konto").color(WHITE).strong(),
                                )
                                .fill(RED),
                            )
                            .clicked()
                        {
                            self.delete_confirm = false;
                            let mut input = json!({ "wipe": self.delete_wipe });
                            if !self.delete_password.is_empty() {
                                input["password"] = json!(self.delete_password);
                            }
                            self.mutate(
                                cmd_tx,
                                "user.deleteOwn",
                                "users.deleteOwn",
                                input,
                                "Kontoen er slettet.",
                            );
                        }
                        if ui.button("Annuller").clicked() {
                            self.delete_confirm = false;
                        }
                    });
                });
        }
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(egui::RichText::new(text).color(MUTED).size(11.0)).wrap(),
    );
}

fn parse_hex_color(hex: &str) -> Option<egui::Color32> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6 {
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        Some(egui::Color32::from_rgb(r, g, b))
    } else if h.len() == 3 {
        let r = u8::from_str_radix(&h[0..1].repeat(2), 16).ok()?;
        let g = u8::from_str_radix(&h[1..2].repeat(2), 16).ok()?;
        let b = u8::from_str_radix(&h[2..3].repeat(2), 16).ok()?;
        Some(egui::Color32::from_rgb(r, g, b))
    } else {
        None
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn update_mic_level<I: Iterator<Item = f32>>(samples: I, level: &AtomicU32) {
    let mut sum = 0.0f32;
    let mut count = 0u32;
    for s in samples {
        sum += s * s;
        count += 1;
    }
    if count == 0 {
        return;
    }
    let rms = (sum / count as f32).sqrt();
    let db = 20.0 * rms.max(1e-6).log10();
    let norm = ((db + 70.0) / 70.0).clamp(0.0, 1.0);
    level.store((norm * 1000.0) as u32, Ordering::Relaxed);
}

fn run_mic_test(
    device_name: String,
    level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    filters: crate::audio_engine::MicFilterConfig,
) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let set_error = |msg: String| {
        if let Ok(mut slot) = error.lock() {
            *slot = Some(msg);
        }
    };
    let host = cpal::default_host();
    let device = host
        .input_devices()
        .ok()
        .and_then(|mut it| {
            it.find(|d| d.name().ok().as_deref() == Some(device_name.as_str()))
        })
        .or_else(|| host.default_input_device());
    let Some(device) = device else {
        set_error("Ingen mikrofon fundet.".to_string());
        return;
    };
    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            set_error(format!("Kunne ikke læse mikrofonformat: {e}"));
            return;
        }
    };
    let sample_format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let err_slot = error.clone();
    let err_fn = move |e| {
        if let Ok(mut slot) = err_slot.lock() {
            *slot = Some(format!("Mikrofonfejl: {e}"));
        }
    };
    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            let level = level.clone();
            let mut filter = crate::audio_engine::MicFilter::new(filters);
            device.build_input_stream(
                &stream_config,
                move |data: &[f32], _| {
                    let mut buf: Vec<f32> = data.to_vec();
                    filter.process(&mut buf);
                    update_mic_level(buf.into_iter(), &level);
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let level = level.clone();
            let mut filter = crate::audio_engine::MicFilter::new(filters);
            device.build_input_stream(
                &stream_config,
                move |data: &[i16], _| {
                    let mut buf: Vec<f32> = data.iter().map(|s| *s as f32 / 32768.0).collect();
                    filter.process(&mut buf);
                    update_mic_level(buf.into_iter(), &level);
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let level = level.clone();
            let mut filter = crate::audio_engine::MicFilter::new(filters);
            device.build_input_stream(
                &stream_config,
                move |data: &[u16], _| {
                    let mut buf: Vec<f32> = data
                        .iter()
                        .map(|s| (*s as f32 - 32768.0) / 32768.0)
                        .collect();
                    filter.process(&mut buf);
                    update_mic_level(buf.into_iter(), &level);
                },
                err_fn,
                None,
            )
        }
        other => {
            set_error(format!("Mikrofonformatet {other:?} understøttes ikke til test."));
            return;
        }
    };
    match stream {
        Ok(stream) => {
            if let Err(e) = stream.play() {
                set_error(format!("Kunne ikke starte mikrofon: {e}"));
                return;
            }
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(stream);
        }
        Err(e) => set_error(format!("Kunne ikke åbne mikrofon: {e}")),
    }
}

fn run_webcam_preview(
    device_index: usize,
    width: u32,
    height: u32,
    fps: u32,
    tx: mpsc::Sender<WebcamPreviewMsg>,
    stop: Arc<AtomicBool>,
) {
    let mut camera = match CameraCapture::new_with_index(device_index, width, height, fps) {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(WebcamPreviewMsg::Error(e));
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) {
        match camera.read_frame() {
            Ok(Some((rgba, w, h))) => {
                if tx.send(WebcamPreviewMsg::Frame(rgba, w, h)).is_err() {
                    break;
                }
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = tx.send(WebcamPreviewMsg::Error(e));
                break;
            }
        }
    }
}

fn fmt_ms(ms: Option<i64>) -> String {
    use chrono::{Local, TimeZone};
    ms.and_then(|m| Local.timestamp_millis_opt(m).single())
        .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
        .unwrap_or_else(|| "ukendt".to_string())
}



#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn settings_window_fits_small_screen() {
        let state = ClientState::default();
        let prefs = Prefs::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut images = ImageCache::new();
        for (sw, sh) in [(1024.0, 600.0), (800.0, 600.0), (640.0, 480.0)] {
            let ctx = egui::Context::default();
            let mut panel = UserSettingsPanel::new();
            panel.open(&state, &prefs);
            let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(sw, sh));
            for tab in [
                UserTab::Profile,
                UserTab::Devices,
                UserTab::Hotkeys,
                UserTab::Password,
                UserTab::Sessions,
                UserTab::Notifications,
                UserTab::Others,
                UserTab::DeleteAccount,
            ] {
                panel.tab = tab;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        let _ = panel.ui(ctx, &state, &cmd_tx, "http://localhost", &mut images);
                    });
                }
                let rect = ctx
                    .memory(|m| m.area_rect(egui::Id::new("Brugerindstillinger")))
                    .expect("settings window rect");
                assert!(
                    rect.width() <= screen.width() + 1.0,
                    "{sw}x{sh} {tab:?}: window too wide: {} > {}",
                    rect.width(),
                    screen.width()
                );
                assert!(
                    rect.height() <= screen.height() + 1.0,
                    "{sw}x{sh} {tab:?}: window too tall: {} > {}",
                    rect.height(),
                    screen.height()
                );
                assert!(
                    rect.left() >= -1.0 && rect.top() >= -1.0,
                    "{sw}x{sh} {tab:?}: window off-screen: {:?}",
                    rect.min
                );
                let used = ctx.used_rect();
                assert!(
                    used.max.x <= rect.max.x + 2.0 && used.max.y <= rect.max.y + 2.0,
                    "{sw}x{sh} {tab:?}: content overflows window: used={used:?} window={rect:?}"
                );
            }
            // Error and status banners must not push the window off a small screen.
            panel.tab = UserTab::Devices;
            panel.error = Some("En lang fejlbesked fra serveren om noget der gik galt.".to_string());
            panel.message = Some("Indstillinger gemt.".to_string());
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    let _ = panel.ui(ctx, &state, &cmd_tx, "http://localhost", &mut images);
                });
            }
            let rect = ctx
                .memory(|m| m.area_rect(egui::Id::new("Brugerindstillinger")))
                .expect("settings window rect");
            assert!(
                rect.width() <= screen.width() + 1.0 && rect.height() <= screen.height() + 1.0,
                "{sw}x{sh} banner: window too big: {rect:?}"
            );
        }
    }
}
