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

const LOCALES: [(&str, &str); 2] = [("da", "Dansk"), ("en", "English")];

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

/// State of the update check shown under "Other".
#[derive(Default)]
enum UpdateUiState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: Option<String>,
    },
    Available {
        latest: String,
        url: String,
    },
    Error(String),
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
    recovery_password: String,
    recovery_code: Option<String>,
    recovery_loading: bool,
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
    update_state: UpdateUiState,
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
            recovery_password: String::new(),
            recovery_code: None,
            recovery_loading: false,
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
            update_state: UpdateUiState::Idle,
        }
    }

    /// Show the result of an update check. Automatic checks only update the
    /// panel when a newer version exists; errors and "up to date" from an
    /// automatic check stay quiet.
    pub fn on_update_result(&mut self, automatic: bool, result: &crate::worker::UpdateCheck) {
        use crate::worker::UpdateCheck;
        match result {
            UpdateCheck::Available { latest, url, .. } => {
                self.update_state = UpdateUiState::Available {
                    latest: latest.clone(),
                    url: url.clone(),
                };
            }
            UpdateCheck::UpToDate { latest, .. } => {
                if !automatic {
                    self.update_state = UpdateUiState::UpToDate {
                        latest: latest.clone(),
                    };
                }
            }
            UpdateCheck::Error(error) => {
                if !automatic {
                    self.update_state = UpdateUiState::Error(error.clone());
                }
            }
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
        self.recovery_password.clear();
        self.recovery_code = None;
        self.recovery_loading = false;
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
        self.message = Some(tr!("Gemmer...", "Saving...").to_string());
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
        if key == "user.recovery" {
            self.recovery_loading = false;
            self.recovery_code = value
                .get("code")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            if self.recovery_code.is_some() {
                self.message = Some(
                    tr!(
                        "Gendannelseskoden er lavet. Gem den nu.",
                        "The recovery code was made. Save it now."
                    )
                    .to_string(),
                );
            }
        }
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
        if key == "user.recovery" {
            self.recovery_password.clear();
        }
    }

    pub fn on_rpc_error(&mut self, key: &str, error: String) {
        if key.starts_with("user.") {
            self.message = None;
            if key == "user.recovery" {
                self.recovery_loading = false;
            }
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
        let screen = ctx.content_rect();
        let max_outer_w = (screen.width() - 24.0).max(600.0);
        let max_outer_h = (screen.height() - 24.0).max(420.0);
        let win_w = 920.0_f32.min(max_outer_w - 56.0).max(560.0);
        let win_h = 780.0_f32.min(max_outer_h - 84.0).max(360.0);
        egui::Window::new("Brugerindstillinger")
            .id(egui::Id::new("Brugerindstillinger"))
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
                egui::Frame::NONE
                    .fill(BG)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(16, 14)),
            )
            .show(ctx, |ui| {
                ui.set_min_width((win_w - 40.0).max(360.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr!("Brugerindstillinger", "User settings"))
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
                    egui::Frame::NONE
                        .fill(RED_BG)
                        .corner_radius(5.0)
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
                                        (UserTab::Profile, tr!("Profil", "Profile"), LineIcon::Person),
                                        (UserTab::Devices, tr!("Enheder", "Devices"), LineIcon::Headphones),
                                        (UserTab::Hotkeys, tr!("Genvejstaster", "Shortcuts"), LineIcon::Keyboard),
                                        (UserTab::Password, tr!("Adgangskode", "Password"), LineIcon::Key),
                                        (UserTab::Sessions, tr!("Sessioner", "Sessions"), LineIcon::Sessions),
                                        (UserTab::Notifications, tr!("Notifikationer", "Notifications"), LineIcon::Bell),
                                        (UserTab::Others, tr!("Andre", "Other"), LineIcon::Sliders),
                                        (UserTab::DeleteAccount, tr!("Slet konto", "Delete account"), LineIcon::Trash),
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
                                        UserTab::Others => {
                                            self.ui_others(ui, cmd_tx, &mut saved_prefs)
                                        }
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
        ui.heading(egui::RichText::new(tr!("Din profil", "Your profile")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("Opdater dine personlige oplysninger og dit udseende.", "Update your personal details and appearance."))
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
        hint(ui, tr!("Dit profilbillede. Skriv stien til en billedfil på computeren og tryk Upload avatar.", "Your profile picture. Enter the path to an image file on the computer and click Upload avatar."));
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                if has_avatar { GREEN } else { MUTED },
                if has_avatar { tr!("Avatar er sat", "Avatar is set") } else { tr!("Intet avatar", "No avatar") },
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.avatar_path)
                    .hint_text(tr!("Sti til billedfil (fx C:\\billede.png)", "Path to image file (e.g. C:\\picture.png)"))
                    .desired_width(320.0),
            );
            let path = self.avatar_path.trim().to_string();
            if ui
                .add_enabled(!path.is_empty(), egui::Button::new(tr!("Upload avatar", "Upload avatar")))
                .clicked()
            {
                self.error = None;
                self.message = Some(tr!("Uploader avatar...", "Uploading avatar...").to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "avatar".to_string(),
                        file_path: Some(path),
                    },
                );
            }
            if ui
                .add_enabled(has_avatar, egui::Button::new(tr!("Fjern", "Remove")))
                .clicked()
            {
                self.error = None;
                self.message = Some(tr!("Fjerner avatar...", "Removing avatar...").to_string());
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
        ui.label(egui::RichText::new(tr!("Banner", "Banner")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Det brede billede øverst på din profil. Samme fremgangsmåde som avatar.", "The wide image at the top of your profile. Same procedure as the avatar."));
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                if has_banner { GREEN } else { MUTED },
                if has_banner { tr!("Banner er sat", "Banner is set") } else { tr!("Intet banner", "No banner") },
            );
            let edit_w = (ui.available_width() - 190.0).clamp(120.0, 320.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.banner_path)
                    .hint_text(tr!("Sti til billedfil", "Path to image file"))
                    .desired_width(edit_w),
            );
            let path = self.banner_path.trim().to_string();
            if ui
                .add_enabled(!path.is_empty(), egui::Button::new(tr!("Upload banner", "Upload banner")))
                .clicked()
            {
                self.error = None;
                self.message = Some(tr!("Uploader banner...", "Uploading banner...").to_string());
                self.send(
                    cmd_tx,
                    UiCommand::UploadProfileImage {
                        kind: "banner".to_string(),
                        file_path: Some(path),
                    },
                );
            }
            if ui
                .add_enabled(has_banner, egui::Button::new(tr!("Fjern", "Remove")))
                .clicked()
            {
                self.error = None;
                self.message = Some(tr!("Fjerner banner...", "Removing banner...").to_string());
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
                    ui.label(tr!("Brugernavn", "Username"));
                    hint(ui, tr!("Det navn andre ser på serveren. 1-24 tegn.", "The name others see on the server. 1-24 characters."));
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .desired_width(field_w)
                        .char_limit(24),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label(tr!("Bio", "Bio"));
                    hint(ui, tr!("En kort tekst om dig, som vises på din profil.", "A short text about you shown on your profile."));
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.bio)
                        .desired_width(field_w)
                        .desired_rows(3)
                        .char_limit(160)
                        .hint_text(tr!("Fortæl lidt om dig selv...", "Tell us a little about yourself...")),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label(tr!("Profilfarve", "Profile colour"));
                    hint(ui, tr!("Farven på dit profilbillede og dit navn. Skriv en farvekode, fx #5865f2, eller vælg en nedenfor.", "The colour of your profile picture and name. Enter a colour code, e.g. #5865f2, or pick one below."));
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
        ui.label(egui::RichText::new(tr!("Farvepalet", "Colour palette")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Klik på en farve for at bruge den som profilfarve.", "Click a colour to use it as your profile colour."));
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
                egui::Button::new(egui::RichText::new(tr!("Gem profil", "Save profile")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let name = self.name.trim().to_string();
            let color = self.profile_color.trim().to_string();
            if name.is_empty() || name.chars().count() > 24 {
                self.message = None;
                self.error = Some(tr!("Brugernavnet skal være 1-24 tegn.", "The username must be 1-24 characters.").to_string());
            } else if parse_hex_color(&color).is_none()
                || !(color.len() == 4 || color.len() == 7)
                || !color.starts_with('#')
            {
                self.message = None;
                self.error = Some(tr!("Farvekoden skal se ud som fx #5865f2.", "The colour code must look like e.g. #5865f2.").to_string());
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
                    tr!("Profilen er opdateret.", "Profile updated."),
                );
            }
        }
        ui.add_space(8.0);
    }

    fn ui_devices(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new(tr!("Enheder", "Devices")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("Administrer dine enheder og deres indstillinger.", "Manage your devices and their settings."))
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        if !self.devices_loaded {
            self.load_devices();
        }

        ui.label(egui::RichText::new(tr!("Højttaler / afspilning", "Speaker / playback")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Den enhed hvor du hører stemmekanaler og videoer.", "The device where you hear voice channels and videos."));
        let current = if self.prefs.playback_id.is_empty() {
            tr!("Standardenhed", "Default device").to_string()
        } else {
            self.prefs.playback_id.clone()
        };
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_playback")
            .selected_text(current)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                ui.selectable_value(&mut self.prefs.playback_id, String::new(), tr!("Standardenhed", "Default device"));
                for name in &self.output_devices {
                    ui.selectable_value(&mut self.prefs.playback_id, name.clone(), name);
                }
            }) });
        ui.add_space(6.0);

        ui.label(egui::RichText::new(tr!("Mikrofon", "Microphone")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Den enhed der optager din stemme, når du taler.", "The device that records your voice when you speak."));
        let current = if self.prefs.microphone_id.is_empty() {
            tr!("Standardenhed", "Default device").to_string()
        } else {
            self.prefs.microphone_id.clone()
        };
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_mic")
            .selected_text(current)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                ui.selectable_value(&mut self.prefs.microphone_id, String::new(), tr!("Standardenhed", "Default device"));
                for name in &self.input_devices {
                    ui.selectable_value(&mut self.prefs.microphone_id, name.clone(), name);
                }
            }) });
        ui.add_space(6.0);

        ui.label(egui::RichText::new(tr!("Støjfilter", "Noise filter")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Fjerner baggrundsstøj fra mikrofonen, fx ventilator og tastelyd. Vælg Fra for at slå dette filter fra.", "Removes background noise from the microphone, e.g. fans and key clicks. Choose Off to turn this filter off."));
        let noise_label = if self.prefs.noise_suppression == "none" {
            tr!("Fra", "Off")
        } else {
            tr!("Standard (fjerner baggrundsstøj)", "Standard (removes background noise)")
        };
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_noise")
            .selected_text(noise_label)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                ui.selectable_value(
                    &mut self.prefs.noise_suppression,
                    "none".to_string(),
                    tr!("Fra", "Off"),
                );
                ui.selectable_value(
                    &mut self.prefs.noise_suppression,
                    "standard".to_string(),
                    tr!("Standard (fjerner baggrundsstøj)", "Standard (removes background noise)"),
                );
            }) });
        paragraph(ui, tr!("Støjfiltret virker med det samme – også mens du er i en stemmekanal. Skift af mikrofon eller højttaler bruger du ved at forlade og genindtræde i kanalen.", "The noise filter takes effect at once, also while you are in a voice channel. To change microphone or speaker, leave and rejoin the channel."), MUTED, 11.0);
        ui.add_space(4.0);
        crate::widgets::switch_row(ui, tr!("Juster mikrofonstyrken automatisk", "Adjust microphone level automatically"), &mut self.prefs.auto_gain_control);
        hint(ui, tr!("Justerer mikrofonlyden automatisk, så du høres lige højt hele tiden.", "Adjusts the microphone level automatically so you are heard at the same volume all the time."));
        crate::widgets::switch_row(ui, tr!("Dæmp mikrofonen, når du ikke taler", "Mute the microphone when you are not speaking"), &mut self.prefs.noise_gate_enabled);
        hint(ui, tr!("Dæmper mikrofonen, når du ikke taler, så baggrundslyd ikke kommer med.", "Lowers the microphone when you are not speaking so background sound does not come through."));
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.prefs.noise_gate_enabled, |ui| {
                ui.label(tr!("Lydgrænse", "Sound threshold"));
                crate::widgets::with_combo_style(ui, |ui| {
                    ui.add(egui::DragValue::new(&mut self.prefs.noise_gate_threshold_db).range(-80..=0));
                });
            });
        });
        hint(ui, tr!("Bestemmer hvor stille der skal være, før mikrofonen dæmpes. Lavere tal gør mikrofonen mere følsom.", "Sets how quiet it must be before the microphone is lowered. A lower number makes the microphone more sensitive."));
        ui.label(tr!("Mikrofonkvalitet", "Microphone quality"));
        let mic_kbps = crate::config::audio_bitrate_kbps(self.prefs.microphone_bitrate_kbps);
        crate::widgets::with_combo_style(ui, |ui| {
            egui::ComboBox::from_id_salt("dev_mic_bitrate")
                .selected_text(format!("{mic_kbps} kbit/s"))
                .width(120.0)
                .show_ui(ui, |ui| {
                    crate::widgets::style_combo_popup(ui);
                    for kbps in crate::config::AUDIO_BITRATES_KBPS {
                        ui.selectable_value(
                            &mut self.prefs.microphone_bitrate_kbps,
                            kbps,
                            format!("{kbps} kbit/s"),
                        );
                    }
                });
        });
        hint(ui, tr!("Højere tal giver fyldigere lyd til musik og stereo, men bruger mere internet for alle, der lytter. 128 kbit/s er rigeligt til tale.", "Higher numbers give fuller sound for music and stereo, but use more internet for everyone listening. 128 kbit/s is plenty for speech."));
        crate::widgets::switch_row(ui, tr!("Stereo-mikrofon", "Stereo microphone"), &mut self.prefs.stereo_input);
        hint(ui, tr!("Send mikrofonen i stereo. Virker kun med en stereo-kilde, fx et mixerpult eller et lydkort med to kanaler. En almindelig mikrofon i ét stik høres kun i det ene øre.", "Send the microphone in stereo. Works only with a stereo source, e.g. a mixer or a two-channel sound card. A normal microphone in one socket is heard in one ear only."));
        paragraph(ui, tr!("Mikrofonkvalitet og stereo virker fra næste gang, du går ind i en stemmekanal. Støjfiltrene virker med det samme.", "Microphone quality and stereo take effect the next time you join a voice channel. The noise filters work at once."), MUTED, 11.0);
        ui.add_space(6.0);
        ui.label(egui::RichText::new(tr!("Mikrofontest", "Microphone test")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Vis mikrofonens niveau, så du kan se om den virker. Grøn betyder et godt niveau, og rød betyder, at lyden er for høj. Testen bruger de valgte filtre.", "Shows the microphone level so you can see if it works. Green means a good level and red means the sound is too loud. The test uses the selected filters."));
        ui.horizontal(|ui| {
            if self.mic_testing {
                if ui.button(tr!("Stop test", "Stop test")).clicked() {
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
            } else if ui.button(tr!("Start mikrofontest", "Start microphone test")).clicked() {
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
        ui.label(egui::RichText::new(tr!("Webkamera og video", "Webcam and video")).color(TEXT).strong());
        ui.label(egui::RichText::new(tr!("Kamera", "Camera")).color(MUTED).size(12.0).strong());
        hint(ui, tr!("Det kamera der bruges, når du slår video til i en stemmekanal.", "The camera used when you turn on video in a voice channel."));
        let current_cam = if self.prefs.webcam_id.is_empty() {
            tr!("Standardkamera", "Default camera").to_string()
        } else {
            self.prefs.webcam_id.clone()
        };
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_webcam")
            .selected_text(current_cam)
            .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                ui.selectable_value(&mut self.prefs.webcam_id, String::new(), tr!("Standardkamera", "Default camera"));
                for name in &self.cameras {
                    ui.selectable_value(&mut self.prefs.webcam_id, name.clone(), name);
                }
            }) });
        if self.cameras.is_empty() {
            ui.label(
                egui::RichText::new(tr!("Ingen kamera fundet på denne computer.", "No camera found on this computer."))
                    .color(MUTED)
                    .size(11.5),
            );
        }
        hint(ui, tr!("Opløsning er hvor skarpt billedet er. FPS er antal billeder i sekundet – højere giver mere flydende video.", "Resolution is how sharp the image is. FPS is frames per second – higher gives smoother video."));
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(tr!("Opløsning", "Resolution"));
                let res_label = format!("{}x{}", self.prefs.webcam_width, self.prefs.webcam_height);
                crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_webcam_res")
                    .selected_text(res_label)
                    .width(120.0)
                    .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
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
                    }) });
            });
            ui.vertical(|ui| {
                ui.label(tr!("Billeder pr. sekund", "Frames per second"));
                crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_webcam_fps")
                    .selected_text(self.prefs.webcam_fps.to_string())
                    .width(70.0)
                    .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                        for fps in [15u32, 24, 30, 60] {
                            ui.selectable_value(&mut self.prefs.webcam_fps, fps, fps.to_string());
                        }
                    }) });
            });
        });
        crate::widgets::switch_row(ui, tr!("Spejlvend dit eget video-billede", "Mirror your own video image"), &mut self.prefs.mirror_own_video);
        hint(ui, tr!("Vender dit eget kamerabillede i forhåndsvisningen i indstillingerne. Andre ser dig normalt.", "Flips your own camera image in the preview in settings. Others see you normally."));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(tr!("Hardwareacceleration", "Hardware acceleration")).color(MUTED).size(12.0).strong());
        crate::widgets::switch_row(ui, tr!("Brug computerens grafik til video (hardwareacceleration)", "Use the computer's graphics for video (hardware acceleration)"), &mut self.prefs.hardware_acceleration);
        paragraph(ui, tr!("Bruger computerens grafikchip til at afspille og behandle video, så det går hurtigere og bruger mindre strøm. Slå fra, hvis video giver problemer. Ændringen virker næste gang, du starter video, deler skærm eller åbner en video.", "Uses the computer's graphics chip to play and process video, so it is faster and uses less power. Turn off if video causes problems. The change takes effect the next time you start video, share your screen or open a video."), MUTED, 11.0);
        ui.add_enabled_ui(self.prefs.hardware_acceleration, |ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(tr!("Grafikchip til video", "Graphics chip for video")).color(TEXT).size(12.0).strong());
            let selected_label = if self.prefs.gpu_name.is_empty() {
                tr!("Standard (Windows vælger)", "Default (Windows chooses)").to_string()
            } else if let Some(found) = self
                .gpus
                .iter()
                .find(|g| g.name.eq_ignore_ascii_case(self.prefs.gpu_name.trim()))
            {
                gpu::label(found)
            } else {
                tr_fmt!("{} (ikke fundet)", "{} (not found)", self.prefs.gpu_name)
            };
            crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("video_gpu")
                .selected_text(selected_label)
                .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
                .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                    ui.selectable_value(
                        &mut self.prefs.gpu_name,
                        String::new(),
                        tr!("Standard (Windows vælger)", "Default (Windows chooses)"),
                    );
                    for g in &self.gpus {
                        ui.selectable_value(&mut self.prefs.gpu_name, g.name.clone(), gpu::label(g));
                    }
                }) });
            hint(ui, tr!("Vælg hvilken grafikchip der skal bruge hardwareacceleration til kamera, skærmdeling og videoafspilning. Skærmdeling bruger altid grafikchippen til den skærm, du deler. Hvis grafikchippen ikke kan, bruger programmet software.", "Choose which graphics chip uses hardware acceleration for camera, screen sharing and video playback. Screen sharing always uses the graphics chip for the screen you share. If the chip cannot, the program uses software."));
            if self.gpus.is_empty() {
                ui.label(
                    egui::RichText::new(tr!("Ingen grafikchips fundet.", "No graphics chips found."))
                        .color(MUTED)
                        .size(11.0),
                );
            } else if !self.prefs.gpu_name.trim().is_empty()
                && !self
                    .gpus
                    .iter()
                    .any(|g| g.name.eq_ignore_ascii_case(self.prefs.gpu_name.trim()))
            {
                paragraph(ui, tr!("Den valgte grafikchip blev ikke fundet. Windows' standard bliver brugt.", "The selected graphics chip was not found. Windows' default is used."), WARN, 11.0);
            }
        });
        hint(ui, tr!("Forhåndsvisning viser, hvordan dit kamera ser ud med de valgte indstillinger.", "Preview shows how your camera looks with the selected settings."));
        ui.horizontal(|ui| {
            if self.webcam_preview_rx.is_some() {
                if ui.button(tr!("Stop kameraforhåndsvisning", "Stop camera preview")).clicked() {
                    if let Some(stop) = self.webcam_preview_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    self.webcam_preview_rx = None;
                    self.webcam_preview_tex = None;
                    self.webcam_preview_error = None;
                }
            } else if ui.button(tr!("Start kameraforhåndsvisning", "Start camera preview")).clicked() {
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
            ui.colored_label(WARN, tr_fmt!("Kamera: {err}", "Camera: {err}"));
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new(tr!("Skærmdeling", "Screen sharing")).color(TEXT).strong());
        hint(ui, tr!("Indstillinger for når du deler din skærm eller et program i en stemmekanal.", "Settings for when you share your screen or an application in a voice channel."));
        hint(ui, tr!("Opløsning er hvor skarpt billedet er. Billeder pr. sekund er hvor flydende videoen vises.", "Resolution is how sharp the image is. Frames per second is how smoothly the video plays."));
        hint(ui, tr!("Vælg hvor skarpt og flydende skærmbilledet skal være. Lavere kvalitet kræver mindre internet.", "Choose how sharp and smooth the screen image should be. Lower quality needs less internet."));
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(tr!("Opløsning", "Resolution"));
                let res_label = format!("{}x{}", self.prefs.screen_width, self.prefs.screen_height);
                crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_screen_res")
                    .selected_text(res_label)
                    .width(120.0)
                    .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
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
                    }) });
            });
            ui.vertical(|ui| {
                ui.label(tr!("Billeder pr. sekund", "Frames per second"));
                crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_screen_fps")
                    .selected_text(self.prefs.screen_fps.to_string())
                    .width(70.0)
                    .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                        for fps in [15u32, 30, 60] {
                            let selected = self.prefs.screen_fps == fps;
                            if ui
                                .selectable_label(selected, fps.to_string())
                                .clicked()
                            {
                                self.prefs.screen_fps = fps;
                            }
                        }
                    }) });
            });
        });
        hint(ui, tr!("Hvor meget internet skærmbilledet må bruge. Højere tal giver skarpere billede, men bruger mere internet.", "How much internet the screen image may use. A higher number gives a sharper image but uses more internet."));
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(tr!("Maks. internetbrug", "Max. internet use"));
                crate::widgets::with_combo_style(ui, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.prefs.screen_bitrate_kbps)
                            .range(500..=20_000)
                            .suffix(" kbit/s"),
                    );
                });
            });
            ui.vertical(|ui| {
                ui.label(tr!("Billedformat", "Image format"));
                crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("dev_screen_codec")
                    .selected_text(self.prefs.screen_codec.to_uppercase())
                    .width(90.0)
                    .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                        for codec in ["h264", "av1"] {
                            ui.selectable_value(
                                &mut self.prefs.screen_codec,
                                codec.to_string(),
                                codec.to_uppercase(),
                            );
                        }
                    }) });
            });
        });
        hint(ui, tr!("Billedformat bestemmer, hvordan billedet pakkes. H.264 virker overalt. AV1 kræver AV1-kodning på din computer og at modtageren kan afspille AV1; det kan være hurtigere og skarpere ved samme internetbrug.", "Image format decides how the image is packed. H.264 works everywhere. AV1 needs AV1 encoding on your computer and that the receiver can play AV1; it can be faster and sharper at the same internet use."));
        let adaptive_before = self.prefs.adaptive_bitrate;
        crate::widgets::switch_row(ui, tr!("Tilpas internetbrug automatisk", "Adjust internet use automatically"), &mut self.prefs.adaptive_bitrate);
        if self.prefs.adaptive_bitrate != adaptive_before {
            // Apply at once to an active call, without the save button below.
            *saved = Some(self.prefs.clone());
        }
        hint(ui, tr!("Skruer automatisk ned for skærmdeling og kamera, hvis modtagerne ikke kan følge med, og op igen bagefter. Den går aldrig over det valgte maksimale internetbrug. Virker med det samme – også i et opkald, du er i nu.", "Automatically lowers the quality of screen sharing and camera when the viewers cannot keep up, and raises it again afterwards. It never goes above the chosen maximum internet use. Takes effect at once – also in a call you are in now."));
        ui.label(tr!("Når internettet er langsomt", "When the internet is slow"));
        let degradation_label = match self.prefs.screen_degradation.as_str() {
            "balanced" => tr!("Balanceret", "Balanced"),
            "framerate" => tr!("Behold billeder pr. sekund", "Keep frames per second"),
            "resolution" => tr!("Behold opløsning", "Keep resolution"),
            _ => tr!("Automatisk", "Automatic"),
        };
        crate::widgets::with_combo_style(ui, |ui| {
            egui::ComboBox::from_id_salt("dev_screen_degrade")
                .selected_text(degradation_label)
                .width((ui.available_width() - 8.0).clamp(180.0, 360.0))
                .show_ui(ui, |ui| {
                    crate::widgets::style_combo_popup(ui);
                    for (value, label) in [
                        ("auto", tr!("Automatisk", "Automatic")),
                        ("balanced", tr!("Balanceret", "Balanced")),
                        ("framerate", tr!("Behold billeder pr. sekund", "Keep frames per second")),
                        ("resolution", tr!("Behold opløsning", "Keep resolution")),
                    ] {
                        ui.selectable_value(&mut self.prefs.screen_degradation, value.to_string(), label);
                    }
                });
        });
        hint(ui, tr!("Bestemmer, hvad der skrues ned først, når internettet ikke kan følge med. Automatisk sænker kun internetbruget. Balanceret deler mellem opløsning og fart. Behold billeder pr. sekund sænker opløsningen. Behold opløsning sænker antallet af billeder. Virker kun sammen med 'Tilpas internetbrug automatisk'.", "Decides what is lowered first when the internet cannot keep up. Automatic only lowers the internet use. Balanced shares between resolution and smoothness. Keep frames per second lowers the resolution. Keep resolution lowers the frame rate. Works only together with 'Adjust internet use automatically'."));
        hint(ui, tr!("H.265 understøttes ikke af serveren, så det kan ikke vælges.", "H.265 is not supported by the server, so it cannot be chosen."));
        crate::widgets::switch_row(ui, tr!("Del systemlyd som standard", "Share system sound by default"), &mut self.prefs.share_system_audio);
        hint(ui, tr!("Del computerens lyd sammen med skærmen. Slå fra, hvis du kun vil dele billedet.", "Share the computer's sound together with the screen. Turn off if you only want to share the picture."));
        ui.label(tr!("Lydkvalitet for skærmdeling", "Screen sound quality"));
        let screen_audio_kbps = crate::config::audio_bitrate_kbps(self.prefs.screen_audio_bitrate_kbps);
        crate::widgets::with_combo_style(ui, |ui| {
            egui::ComboBox::from_id_salt("dev_screen_audio_bitrate")
                .selected_text(format!("{screen_audio_kbps} kbit/s"))
                .width(120.0)
                .show_ui(ui, |ui| {
                    crate::widgets::style_combo_popup(ui);
                    for kbps in crate::config::AUDIO_BITRATES_KBPS {
                        ui.selectable_value(
                            &mut self.prefs.screen_audio_bitrate_kbps,
                            kbps,
                            format!("{kbps} kbit/s"),
                        );
                    }
                });
        });
        hint(ui, tr!("Hvor meget internet lyden fra skærmdelingen må bruge. 128 kbit/s er rigeligt til de fleste.", "How much internet the shared screen sound may use. 128 kbit/s is plenty for most."));
        paragraph(ui, tr!("Opløsning, billeder pr. sekund, billedformat og internetbrug virker med det samme. Støjfiltrene virker. Lydkvalitet for skærmdeling virker fra næste gang, du går ind i en stemmekanal.", "Resolution, frames per second, image format and internet use take effect at once. The noise filters work. Screen sound quality takes effect the next time you join a voice channel."), MUTED, 11.5);
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new(tr!("Gem enhedsindstillinger", "Save device settings")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, tr!("Enhedsindstillinger gemt.", "Device settings saved."));
        }
    }

    fn ui_hotkeys(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new(tr!("Genvejstaster", "Shortcuts")).color(TEXT));
        ui.label(
            egui::RichText::new(
                tr!("Tastaturgenvejene virker kun, når appvinduet er åbent og har fokus.", "Keyboard shortcuts only work when the app window is open and has focus."),
            )
            .color(MUTED)
            .size(12.0),
        );
        ui.add_space(8.0);
        crate::widgets::switch_row(ui, tr!("Brug tastaturgenveje", "Use keyboard shortcuts"), &mut self.prefs.hotkeys_enabled);
        hint(ui, tr!("Tastaturgenveje virker kun, når appvinduet er aktivt.", "Keyboard shortcuts only work when the app window is active."));
        ui.add_space(6.0);
        let label_w = (ui.available_width() * 0.36).clamp(110.0, 190.0);
        let field_w = (ui.available_width() - label_w - 24.0).clamp(120.0, 240.0);
        egui::Grid::new("hotkeys_grid")
            .num_columns(2)
            .min_col_width(label_w)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label(tr!("Slå mikrofon til/fra", "Toggle microphone on/off"));
                    hint(ui, tr!("Slår din mikrofon til eller fra i stemmekanalen.", "Turns your microphone on or off in the voice channel."));
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.hotkey_toggle_mic)
                        .hint_text(tr!("fx Ctrl+Shift+M", "e.g. Ctrl+Shift+M"))
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label(tr!("Slå al lyd til/fra", "Toggle all sound on/off"));
                    hint(ui, tr!("Slår al lyd fra, så du hverken hører andre eller dig selv.", "Turns all sound off so you hear neither others nor yourself."));
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.prefs.hotkey_toggle_sound)
                        .hint_text(tr!("fx Ctrl+Shift+D", "e.g. Ctrl+Shift+D"))
                        .desired_width(field_w),
                );
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new(tr!("Gem genvejstaster", "Save shortcuts")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, tr!("Genvejsindstillinger gemt.", "Shortcut settings saved."));
        }
    }

    fn ui_password(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        ui.heading(egui::RichText::new(tr!("Adgangskode", "Password")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("I denne sektion kan du opdatere din adgangskode.", "In this section you can update your password."))
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        if !state.own_password_set {
            paragraph(ui, tr!("Denne konto logger ind via en anden tjeneste og har derfor ingen adgangskode i Sharkord, du kan ændre.", "This account signs in through another service and therefore has no password in Sharkord that you can change."), WARN, 13.0);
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
                    ui.label(tr!("Nuværende adgangskode", "Current password"));
                    hint(ui, tr!("Din nuværende adgangskode til Sharkord.", "Your current password for Sharkord."));
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.current_password)
                        .password(true)
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label(tr!("Ny adgangskode", "New password"));
                    hint(ui, tr!("Mindst 4 tegn. Vælg en du ikke bruger andre steder.", "At least 4 characters. Choose one you do not use elsewhere."));
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_password)
                        .password(true)
                        .desired_width(field_w),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label(tr!("Bekræft ny adgangskode", "Confirm new password"));
                    hint(ui, tr!("Skriv den nye adgangskode igen, så den er rigtig.", "Type the new password again to be sure."));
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
                egui::Button::new(egui::RichText::new(tr!("Opdater adgangskode", "Update password")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            if self.current_password.len() < 4
                || self.new_password.len() < 4
                || self.confirm_password.len() < 4
            {
                self.message = None;
                self.error = Some(tr!("Adgangskoder skal være mindst 4 tegn.", "Passwords must be at least 4 characters.").to_string());
            } else if self.new_password != self.confirm_password {
                self.message = None;
                self.error = Some(tr!("Den nye adgangskode og bekræftelsen matcher ikke.", "The new password and the confirmation do not match.").to_string());
            } else if self.new_password == self.current_password {
                self.message = None;
                self.error = Some(tr!("Den nye adgangskode skal være forskellig fra den nuværende.", "The new password must be different from the current one.").to_string());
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
                    tr!("Adgangskoden er opdateret. Log ind igen.", "Password updated. Sign in again."),
                );
            }
        }
        ui.add_space(6.0);
        paragraph(ui, tr!("Når adgangskoden ændres, afbrydes alle dine sessioner – også denne.", "When the password is changed, all your sessions are disconnected – including this one."), MUTED, 11.5);

        // Recovery code: lets the user reset the password without an admin.
        ui.add_space(16.0);
        ui.separator();
        ui.label(egui::RichText::new(tr!("Gendannelseskode", "Recovery code")).color(TEXT).strong());
        let allow_recovery = state
            .public_settings
            .get("allowRecoveryCodes")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !allow_recovery {
            paragraph(ui, tr!("Serverens administrator har slået gendannelseskoder fra.", "The server admin has turned off recovery codes."), MUTED, 12.0);
            return;
        }
        hint(ui, tr!("Lav en kode, du kan bruge til at nulstille din adgangskode, hvis du glemmer den. En ny kode erstatter den gamle.", "Make a code you can use to reset your password if you forget it. A new code replaces the old one."));
        if let Some(code) = self.recovery_code.clone() {
            ui.add_space(4.0);
            egui::Frame::NONE
                .fill(CARD)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(&code)
                                .monospace()
                                .strong()
                                .color(TEXT)
                                .size(15.0),
                        );
                        let copy = code.clone();
                        if ui.button(tr!("Kopiér", "Copy")).clicked() {
                            ui.ctx().copy_text(copy);
                        }
                    });
                });
            paragraph(ui, tr!("Koden vises kun nu. Gem den et sikkert sted.", "The code is shown only now. Keep it in a safe place."), WARN, 11.5);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.recovery_password)
                    .password(true)
                    .desired_width(field_w)
                    .hint_text(tr!("Din nuværende adgangskode", "Your current password")),
            );
            if ui
                .add_enabled(
                    !self.recovery_password.is_empty() && !self.recovery_loading,
                    egui::Button::new(tr!("Lav gendannelseskode", "Generate recovery code")),
                )
                .clicked()
            {
                let password = self.recovery_password.clone();
                self.error = None;
                self.message = Some(tr!("Laver gendannelseskode...", "Generating recovery code...").to_string());
                self.recovery_code = None;
                self.recovery_loading = true;
                self.send(
                    cmd_tx,
                    UiCommand::RpcMutateForData {
                        key: "user.recovery".to_string(),
                        path: "users.generateRecoveryCode".to_string(),
                        input: Some(json!({ "password": password })),
                    },
                );
            }
        });
        hint(ui, tr!("Af sikkerhedshensyn skal du skrive din nuværende adgangskode for at lave en ny kode.", "For security, type your current password to make a new code."));
    }

    fn ui_sessions(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new(tr!("Sessioner", "Sessions")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("Alle enheder, der i øjeblikket er forbundet til denne server med din konto.", "All devices currently connected to this server with your account."))
                .color(MUTED)
                .size(12.0),
        );
        hint(ui, tr!("Klik Afbryd for at logge en anden enhed ud. Din nuværende enhed kan ikke afbrydes her.", "Click Disconnect to sign out another device. Your current device cannot be disconnected here."));
        ui.add_space(6.0);
        if ui.button(tr!("Opdater", "Refresh")).clicked() {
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
                ui.label(tr!("Henter sessioner...", "Loading sessions..."));
            });
            return;
        }
        let Some(sessions) = self.sessions.clone() else {
            return;
        };
        if sessions.is_empty() {
            ui.weak(tr!("Ingen aktive sessioner fundet.", "No active sessions found."));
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
            egui::Frame::NONE
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(if device.is_empty() { tr!("Ukendt enhed", "Unknown device") } else { device });
                        if current {
                            ui.label(
                                egui::RichText::new(tr!("Denne session", "This session"))
                                    .color(GREEN)
                                    .size(11.5)
                                    .strong(),
                            );
                        }
                        if in_voice {
                            ui.label(
                                egui::RichText::new(tr!("I en stemmekanal", "In a voice channel"))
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
                        egui::RichText::new(tr_fmt!(
                            "Forbundet: {}   ·   Sidst aktiv: {}", "Connected: {}   ·   Last active: {}",
                            fmt_ms(connected),
                            fmt_ms(last_active)
                        ))
                        .color(MUTED)
                        .size(11.0),
                    );
                    if !current {
                        if self.disconnect_confirm.as_deref() == Some(id.as_str()) {
                            ui.horizontal(|ui| {
                                ui.colored_label(WARN, tr!("Afbryd denne enhed?", "Disconnect this device?"));
                                if ui.button(tr!("Ja, afbryd", "Yes, disconnect")).clicked() {
                                    self.disconnect_confirm = None;
                                    self.mutate(
                                        cmd_tx,
                                        "user.sessions.edit",
                                        "users.disconnectOwnSession",
                                        json!({ "sessionId": id }),
                                        tr!("Sessionen er afbrudt.", "Session disconnected."),
                                    );
                                }
                                if ui.button(tr!("Annuller", "Cancel")).clicked() {
                                    self.disconnect_confirm = None;
                                }
                            });
                        } else if ui.button(tr!("Afbryd", "Disconnect")).clicked() {
                            self.disconnect_confirm = Some(id);
                        }
                    }
                });
            ui.add_space(4.0);
        }
    }

    fn ui_notifications(&mut self, ui: &mut egui::Ui, saved: &mut Option<Prefs>) {
        ui.heading(egui::RichText::new(tr!("Notifikationer", "Notifications")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("Styr hvornår du får notifikationer.", "Control when you get notifications."))
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        crate::widgets::switch_row(ui, tr!("Alle beskeder", "All messages"), &mut self.prefs.notify_all_messages);
        hint(ui, tr!("Giv besked om hver ny besked i alle kanaler.", "Notify about every new message in all channels."));
        crate::widgets::switch_row(ui, tr!("Når nogen omtaler dig", "When someone mentions you"), &mut self.prefs.notify_mentions_only);
        hint(ui, tr!("Giv besked, når nogen omtaler dig med @ og dit navn.", "Notify when someone mentions you with @ and your name."));
        crate::widgets::switch_row(ui, tr!("Private beskeder", "Direct messages"), &mut self.prefs.notify_dms);
        hint(ui, tr!("Giv besked om hver ny privat besked.", "Notify about every new direct message."));
        crate::widgets::switch_row(ui, tr!("Svar på mine beskeder", "Replies to my messages"), &mut self.prefs.notify_replies);
        hint(ui, tr!("Giv besked, når nogen svarer på en af dine beskeder.", "Notify when someone replies to one of your messages."));
        crate::widgets::switch_row(ui, tr!("Beskeder fra udvidelser", "Messages from extensions"), &mut self.prefs.notify_plugins);
        hint(ui, tr!("Lad ekstra programmer, som er tilføjet serveren, sende dig notifikationer.", "Let extra programs added to the server send you notifications."));
        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new(tr!("Lyde", "Sounds")).color(TEXT).strong());
        crate::widgets::switch_row(ui, tr!("Afspil en lyd ved notifikationer", "Play a sound for notifications"), &mut self.prefs.notification_sounds);
        hint(ui, tr!("Windows afspiller sin normale notifikationslyd. Slå fra for at vise notifikationer uden lyd.", "Windows plays its normal notification sound. Turn off to show notifications without sound."));
        crate::widgets::switch_row(ui, tr!("Afspil en lyd, når du muter eller unmuter dig selv", "Play a sound when you mute or unmute yourself"), &mut self.prefs.mute_sounds);
        hint(ui, tr!("Du hører en kort lyd, når du slår din mikrofon eller lyden til eller fra. Den virker også, når du bruger genvejstaster.", "You hear a short sound when you mute or unmute your microphone or sound. It also works with the shortcut keys."));
        ui.add_space(8.0);
        paragraph(ui, tr!("Notifikationer vises i Windows, og bakkeikonet viser antal ulæste beskeder.", "Notifications appear in Windows, and the tray icon shows unread messages."), MUTED, 11.5);
        hint(ui, tr!("Opstart med Windows og indstillinger for systembakken findes under fanen Andre.", "Start with Windows and system tray settings are under the Other tab."));
        if ui
            .button(tr!("Åbn fanen Andre", "Open the Other tab"))
            .clicked()
        {
            self.tab = UserTab::Others;
            self.error = None;
            self.message = None;
        }
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new(tr!("Gem notifikationer", "Save notifications")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, tr!("Notifikationsindstillinger gemt.", "Notification settings saved."));
        }
    }

    fn ui_others(
        &mut self,
        ui: &mut egui::Ui,
        cmd_tx: &UnboundedSender<UiCommand>,
        saved: &mut Option<Prefs>,
    ) {
        let before = self.prefs.clone();
        ui.heading(egui::RichText::new(tr!("Andre", "Other")).color(TEXT));
        ui.label(
            egui::RichText::new(tr!("Indstillinger for opstart, systembakke og Sharkords opførsel.", "Settings for startup, the system tray and Sharkord's behaviour."))
                .color(MUTED)
                .size(12.0),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(tr!("Systembakke og Windows", "System tray and Windows"))
                .color(TEXT)
                .size(12.5)
                .strong(),
        );
        crate::widgets::switch_row(ui, tr!("Minimér til systembakken", "Minimize to the system tray"), &mut self.prefs.minimize_to_tray);
        hint(ui, tr!("Når du klikker på minimer, forsvinder vinduet fra proceslinjen og ligger i systembakken. Klik på bakkeikonet for at åbne det igen.", "When you click minimize, the window leaves the taskbar and stays in the system tray. Click the tray icon to open it again."));
        crate::widgets::switch_row(ui, tr!("Luk til systembakken", "Close to the system tray"), &mut self.prefs.close_to_tray);
        hint(ui, tr!("Når du klikker på luk, bliver appen liggende i systembakken, så du stadig er med i opkald. Vælg Afslut Sharkord i bakkens menu for at afslutte helt.", "When you click close, the app stays in the system tray so you remain in calls. Choose Quit Sharkord in the tray menu to exit completely."));
        let was_autostart = self.prefs.start_with_windows;
        crate::widgets::switch_row(ui, tr!("Start automatisk med Windows", "Start automatically with Windows"), &mut self.prefs.start_with_windows);
        if self.prefs.start_with_windows != was_autostart {
            match crate::tray::set_autostart(self.prefs.start_with_windows) {
                Ok(()) => {
                    self.error = None;
                    self.message = Some(tr!("Opstart med Windows er ændret.", "Start with Windows changed.").to_string());
                    *saved = Some(self.prefs.clone());
                }
                Err(err) => {
                    self.prefs.start_with_windows = was_autostart;
                    self.message = None;
                    self.error = Some(tr_fmt!(
                        "Kunne ikke ændre opstart med Windows: {err}",
                        "Could not change start with Windows: {err}"
                    ));
                }
            }
        }
        hint(ui, tr!("Åbner Sharkord automatisk i systembakken, når du logger ind på Windows. Slå fra for at fjerne Sharkord fra Windows' opstartsliste.", "Opens Sharkord automatically in the system tray when you sign in to Windows. Turn off to remove Sharkord from Windows' startup list."));
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr!("Generelt", "General"))
                .color(TEXT)
                .size(12.5)
                .strong(),
        );
        crate::widgets::switch_row(ui, tr!("Åbn den sidste tekstkanal automatisk", "Open the last text channel automatically"), &mut self.prefs.auto_join_last_channel);
        hint(ui, tr!("Når du logger på, åbner appen den tekstkanal, du var i sidst.", "When you sign in, the app opens the text channel you were in last."));
        crate::widgets::switch_row(ui, tr!("Skjul forhåndsvisninger af links", "Hide link previews"), &mut self.prefs.disable_embeds);
        hint(ui, tr!("Viser ikke forhåndsvisninger af links i beskeder. Filer, du uploader, vises stadig.", "Does not show link previews in messages. Files you upload are still shown."));
        crate::widgets::switch_row(ui, tr!("Lav følelsesikoner om til emoji, mens du skriver", "Turn emoticons into emoji while you type"), &mut self.prefs.convert_ascii_emoji);
        hint(ui, tr!("Når du skriver :) eller <3, bliver det automatisk til 🙂 eller ❤.", "When you type :) or <3, it automatically becomes 🙂 or ❤."));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(tr!("Sprog", "Language"));
            let current = LOCALES
                .iter()
                .find(|(code, _)| *code == self.prefs.language)
                .map(|(_, name)| *name)
                .unwrap_or("Dansk");
            let mut language_changed = false;
            crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("prefs_language")
                .selected_text(current)
                .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                    for (code, name) in LOCALES {
                        if ui
                            .selectable_value(&mut self.prefs.language, code.to_string(), name)
                            .changed()
                        {
                            language_changed = true;
                        }
                    }
                }) });
            if language_changed {
                self.prefs.language_explicit = true;
                crate::lang::set(&self.prefs.language);
                ui.ctx().request_repaint();
                self.save_prefs(
                    saved,
                    crate::lang::tr("Sproget er ændret.", "Language changed."),
                );
            }
        });
        hint(
            ui,
            tr!(
                "Vælg sproget i menuer og knapper.",
                "Choose the language for menus and buttons."
            ),
        );
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new(tr!("Gem andre indstillinger", "Save other settings")).color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            self.save_prefs(saved, tr!("Indstillinger gemt.", "Settings saved."));
        }
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr!("Opdatering", "Updates"))
                .color(TEXT)
                .size(12.5)
                .strong(),
        );
        ui.label(
            egui::RichText::new(tr_fmt!(
                "Du bruger version {}.",
                "You are using version {}.",
                env!("CARGO_PKG_VERSION")
            ))
            .color(MUTED)
            .size(12.0),
        );
        ui.horizontal(|ui| {
            let checking = matches!(self.update_state, UpdateUiState::Checking);
            let label = if checking {
                tr!("Tjekker...", "Checking...")
            } else {
                tr!("Tjek for opdatering", "Check for updates")
            };
            if ui
                .add_enabled(!checking, egui::Button::new(label))
                .clicked()
            {
                self.update_state = UpdateUiState::Checking;
                let _ = cmd_tx.send(UiCommand::CheckUpdate { automatic: false });
            }
            if let UpdateUiState::Available { url, .. } = &self.update_state {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(tr!("Åbn downloadside", "Open download page"))
                                .color(WHITE)
                                .strong(),
                        )
                        .fill(BLURPLE),
                    )
                    .clicked()
                {
                    crate::admin::open_url(url);
                }
            }
        });
        match &self.update_state {
            UpdateUiState::Idle | UpdateUiState::Checking => {}
            UpdateUiState::UpToDate { .. } => {
                ui.colored_label(
                    GREEN,
                    tr!(
                        "Du bruger den nyeste version.",
                        "You are using the newest version."
                    ),
                );
            }
            UpdateUiState::Available { latest, .. } => {
                ui.colored_label(
                    GREEN,
                    tr_fmt!(
                        "Ny version {latest} findes.",
                        "New version {latest} is available."
                    ),
                );
            }
            UpdateUiState::Error(error) => {
                ui.colored_label(
                    WARN,
                    tr_fmt!(
                        "Kunne ikke tjekke for opdatering: {error}",
                        "Could not check for updates: {error}"
                    ),
                );
            }
        }
        hint(
            ui,
            tr!(
                "Appen spørger GitHub, om der er en ny udgave. Den henter ikke noget selv – du åbner selv downloadsiden.",
                "The app asks GitHub if there is a new release. It does not download anything itself – you open the download page yourself."
            ),
        );
        // Save at once when a switch changes, so settings at the top of the tab
        // do not depend on the save button at the bottom.
        if self.prefs != before {
            *saved = Some(self.prefs.clone());
        }
    }

    fn ui_delete(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        ui.heading(
            egui::RichText::new(tr!("Slet konto", "Delete account")).color(egui::Color32::from_rgb(240, 110, 110)),
        );
        ui.label(
            egui::RichText::new(tr!("Dette sletter din konto permanent. Handlingen kan ikke fortrydes.", "This deletes your account permanently. The action cannot be undone."))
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
                tr!("Serverens ejer-konto kan ikke slettes.", "The server owner's account cannot be deleted."),
            );
            return;
        }
        if state.own_password_set {
            ui.label(tr!("Bekræft med din adgangskode", "Confirm with your password"));
            hint(ui, tr!("Skriv din adgangskode for at bekræfte, at det er dig.", "Enter your password to confirm it is you."));
            ui.add(
                egui::TextEdit::singleline(&mut self.delete_password)
                    .password(true)
                    .desired_width(280.0),
            );
            ui.add_space(6.0);
        }
        crate::widgets::switch_row(ui, tr!("Slet også alle mine beskeder, reaktioner og uploads", "Also delete all my messages, reactions and uploads"), &mut self.delete_wipe);
        hint(ui, tr!("Slå til for også at slette alt, du har skrevet og uploadet. Ellers står det tilbage som en anonym 'Slettet bruger'.", "Turn on to also delete everything you wrote and uploaded. Otherwise it remains as an anonymous 'Deleted user'."));
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(tr!("Slet min konto", "Delete my account")).color(WHITE).strong(),
                )
                .fill(RED),
            )
            .clicked()
        {
            self.delete_confirm = true;
        }
        if self.delete_confirm {
            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(RED_BG)
                .corner_radius(6.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.label(
                        if self.delete_wipe {
                            tr!("Er du sikker? Alle dine beskeder og filer slettes også permanent.", "Are you sure? All your messages and files are also deleted permanently.")
                        } else {
                            tr!("Er du sikker? Din konto slettes, og dine beskeder vises som 'Slettet bruger'.", "Are you sure? Your account is deleted and your messages appear as 'Deleted user'.")
                        },
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr!("Ja, slet min konto", "Yes, delete my account")).color(WHITE).strong(),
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
                                tr!("Kontoen er slettet.", "Account deleted."),
                            );
                        }
                        if ui.button(tr!("Annuller", "Cancel")).clicked() {
                            self.delete_confirm = false;
                        }
                    });
                });
        }
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    paragraph(ui, text, MUTED, 11.0);
}

fn paragraph(ui: &mut egui::Ui, text: &str, color: egui::Color32, size: f32) {
    ui.add(egui::Label::new(egui::RichText::new(text).color(color).size(size)).wrap());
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
        set_error(tr!("Ingen mikrofon fundet.", "No microphone found.").to_string());
        return;
    };
    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            set_error(tr_fmt!("Kunne ikke læse mikrofonformat: {e}", "Could not read microphone format: {e}"));
            return;
        }
    };
    let sample_format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let err_slot = error.clone();
    let err_fn = move |e| {
        if let Ok(mut slot) = err_slot.lock() {
            *slot = Some(tr_fmt!("Mikrofonfejl: {e}", "Microphone error: {e}"));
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
            set_error(tr_fmt!("Mikrofonformatet {other:?} understøttes ikke til test.", "The microphone format {other:?} is not supported for testing."));
            return;
        }
    };
    match stream {
        Ok(stream) => {
            if let Err(e) = stream.play() {
                set_error(tr_fmt!("Kunne ikke starte mikrofon: {e}", "Could not start microphone: {e}"));
                return;
            }
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(stream);
        }
        Err(e) => set_error(tr_fmt!("Kunne ikke åbne mikrofon: {e}", "Could not open microphone: {e}")),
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
        .unwrap_or_else(|| tr!("ukendt", "unknown").to_string())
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
                    let _ = ctx.run_ui(input, |ui| {
                        let ctx = ui.ctx().clone();
                        let _ = panel.ui(&ctx, &state, &cmd_tx, "http://localhost", &mut images);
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
                let used = ctx.globally_used_rect();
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
                let _ = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    let _ = panel.ui(&ctx, &state, &cmd_tx, "http://localhost", &mut images);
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
