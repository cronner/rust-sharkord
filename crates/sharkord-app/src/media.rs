//! Attachment downloads, image display and hardware-accelerated video playback.
//!
//! Video is decoded with Windows Media Foundation. A Direct3D 11 device is
//! given to the Media Foundation Source Reader (`MF_SOURCE_READER_D3D_MANAGER`)
//! together with `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`, so decoders that
//! support DXVA (H.264, HEVC, VP9, AV1, ...) decode on the GPU. Frames are then
//! copied to system memory and uploaded to an egui texture.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::worker::UiCommand;

const ERROR_COLOR: egui::Color32 = egui::Color32::from_rgb(230, 90, 90);
/// Upper bounds so attachment caches cannot grow without limit.
const MAX_IMAGE_TEXTURES: usize = 256;
const MAX_FULL_TEXTURES: usize = 16;
const MAX_VIDEO_PLAYERS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone)]
pub struct ImageViewer {
    pub path: String,
    pub name: String,
    pub size_label: String,
    pub channel_id: i64,
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub id: i64,
    pub name: String,
    pub original_name: String,
    pub mime_type: String,
    pub extension: String,
    pub size: i64,
    pub access_token: Option<String>,
    pub expires_at: Option<i64>,
}

impl Attachment {
    pub fn from_value(v: &Value) -> Option<Attachment> {
        let id = v.get("id").and_then(Value::as_i64)?;
        let name = v
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("fil")
            .to_string();
        let original_name = v
            .get("originalName")
            .and_then(Value::as_str)
            .unwrap_or(&name)
            .to_string();
        let mime_type = v
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let extension = v
            .get("extension")
            .and_then(Value::as_str)
            .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
            .unwrap_or_else(|| {
                original_name
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
            });
        let size = v.get("size").and_then(Value::as_i64).unwrap_or(0);
        let access_token = v
            .get("_accessToken")
            .and_then(Value::as_str)
            .map(str::to_string);
        let expires_at = v.get("_accessTokenExpiresAt").and_then(Value::as_i64);
        Some(Attachment {
            id,
            name,
            original_name,
            mime_type,
            extension,
            size,
            access_token,
            expires_at,
        })
    }

    pub fn kind(&self) -> MediaKind {
        let mime = self.mime_type.to_ascii_lowercase();
        let ext = self.extension.as_str();
        if mime.starts_with("image/") || matches!(ext, "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp") {
            MediaKind::Image
        } else if mime.starts_with("video/") || matches!(ext, "mp4" | "webm" | "mkv" | "mov" | "m4v" | "avi" | "wmv") {
            MediaKind::Video
        } else if mime.starts_with("audio/") || matches!(ext, "mp3" | "wav" | "ogg" | "oga" | "m4a" | "flac" | "opus" | "aac") {
            MediaKind::Audio
        } else {
            MediaKind::Other
        }
    }

    pub fn display_name(&self) -> &str {
        if self.original_name.is_empty() {
            &self.name
        } else {
            &self.original_name
        }
    }

    pub fn url(&self, base_url: &str) -> String {
        let base = sharkord_core::url::normalize_base_url(base_url);
        let encoded = percent_encode(&self.name);
        let mut url = format!("{base}/public/{encoded}");
        if let Some(token) = &self.access_token {
            url.push_str("?accessToken=");
            url.push_str(&percent_encode(token));
            if let Some(expires) = self.expires_at {
                url.push_str(&format!("&expires={expires}"));
            }
        }
        url
    }

    pub fn cache_path(&self) -> PathBuf {
        let dir = crate::disk_cache::media_dir();
        let safe_name: String = self
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        dir.join(format!("{}-{}", self.id, safe_name))
    }

    pub fn size_label(&self) -> String {
        let bytes = self.size.max(0) as f64;
        if bytes >= 1024.0 * 1024.0 {
            format!("{:.1} MB", bytes / (1024.0 * 1024.0))
        } else if bytes >= 1024.0 {
            format!("{:.0} KB", bytes / 1024.0)
        } else {
            format!("{} B", bytes as i64)
        }
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct MediaStore {
    pub downloads: HashMap<String, DownloadEntry>,
    textures: HashMap<String, egui::TextureHandle>,
    image_errors: HashMap<String, String>,
    full_textures: HashMap<String, egui::TextureHandle>,
    full_image_errors: HashMap<String, String>,
    players: HashMap<String, PlayerEntry>,
    texture_order: VecDeque<String>,
    full_order: VecDeque<String>,
    player_order: VecDeque<String>,
    /// When false, video playback uses software decoding only.
    pub hardware_acceleration: bool,
    /// Selected graphics adapter name; empty lets Windows choose.
    pub gpu_name: String,
}

impl Default for MediaStore {
    fn default() -> Self {
        MediaStore {
            downloads: HashMap::new(),
            textures: HashMap::new(),
            image_errors: HashMap::new(),
            full_textures: HashMap::new(),
            full_image_errors: HashMap::new(),
            players: HashMap::new(),
            texture_order: VecDeque::new(),
            full_order: VecDeque::new(),
            player_order: VecDeque::new(),
            hardware_acceleration: true,
            gpu_name: String::new(),
        }
    }
}

pub enum DownloadEntry {
    Requested,
    Ready(PathBuf),
    Failed(String),
}

impl MediaStore {
    pub fn mark_ready(&mut self, url: &str, path: String) {
        self.downloads
            .insert(url.to_string(), DownloadEntry::Ready(PathBuf::from(path)));
    }

    pub fn mark_failed(&mut self, url: &str, error: String) {
        self.downloads
            .insert(url.to_string(), DownloadEntry::Failed(error));
    }

    fn ensure_loaded(
        &mut self,
        att: &Attachment,
        base_url: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) -> Option<PathBuf> {
        let url = att.url(base_url);
        if !self.downloads.contains_key(&url) {
            let dest = att.cache_path();
            if dest.exists() {
                crate::disk_cache::touch(&dest);
                self.downloads.insert(url.clone(), DownloadEntry::Ready(dest.clone()));
                return Some(dest);
            }
            self.downloads.insert(url.clone(), DownloadEntry::Requested);
            let _ = cmd_tx.send(UiCommand::LoadAttachment {
                url,
                dest: dest.to_string_lossy().to_string(),
            });
            return None;
        }
        match self.downloads.get(&url) {
            Some(DownloadEntry::Ready(path)) => Some(path.clone()),
            _ => None,
        }
    }

    pub fn render_attachment(
        &mut self,
        ui: &mut egui::Ui,
        att: &Attachment,
        ctx: &egui::Context,
        base_url: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) -> Option<ImageViewer> {
        let url = att.url(base_url);
        let kind = att.kind();
        if kind == MediaKind::Other || kind == MediaKind::Audio {
            let icon = if kind == MediaKind::Audio { "🎵" } else { "📎" };
            ui.label(format!(
                "{icon} {} ({})",
                att.display_name(),
                att.size_label()
            ));
            return None;
        }

        let path = self.ensure_loaded(att, base_url, cmd_tx);
        let status = self.downloads.get(&url);
        if let Some(DownloadEntry::Failed(err)) = status {
            ui.colored_label(
                ERROR_COLOR,
                tr_fmt!("Kunne ikke hente {}: {err}", "Could not load {}: {err}", att.display_name()),
            );
            return None;
        }
        let Some(path) = path else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(tr_fmt!("Henter {}...", "Loading {}...", att.display_name()));
            });
            return None;
        };

        match kind {
            MediaKind::Image => self.render_image(ui, att, &path, ctx),
            MediaKind::Video => {
                self.render_video(ui, att, &path, ctx);
                None
            }
            _ => None,
        }
    }

    fn render_image(
        &mut self,
        ui: &mut egui::Ui,
        att: &Attachment,
        path: &Path,
        ctx: &egui::Context,
    ) -> Option<ImageViewer> {
        let key = path.to_string_lossy().to_string();
        if !self.textures.contains_key(&key) && !self.image_errors.contains_key(&key) {
            match load_image(path) {
                Ok((size, rgba)) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(
                        format!("img:{key}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.textures.insert(key.clone(), tex);
                    self.texture_order.push_back(key.clone());
                    while self.textures.len() > MAX_IMAGE_TEXTURES {
                        let Some(old) = self.texture_order.pop_front() else {
                            break;
                        };
                        if old == key {
                            self.texture_order.push_back(old);
                            break;
                        }
                        self.textures.remove(&old);
                        self.image_errors.remove(&old);
                    }
                }
                Err(e) => {
                    self.image_errors.insert(key.clone(), e);
                }
            }
        }
        let mut clicked = false;
        if let Some(tex) = self.textures.get(&key) {
            let w = tex.resolution()[0] as f32;
            let h = tex.resolution()[1] as f32;
            let scale = (480.0 / w).min(340.0 / h).min(1.0);
            let size = egui::vec2((w * scale).max(1.0), (h * scale).max(1.0));
            let resp = ui
                .add(
                    egui::Image::new(egui::load::SizedTexture::new(tex.id(), size))
                        .sense(egui::Sense::click()),
                )
                .on_hover_text(tr!("Klik for at se billedet stort", "Click to view the image large"));
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            clicked = resp.clicked();
            ui.weak(format!("{} ({})", att.display_name(), att.size_label()));
        } else if let Some(err) = self.image_errors.get(&key) {
            ui.colored_label(
                ERROR_COLOR,
                tr_fmt!("Kunne ikke vise billede {}: {err}", "Could not show image {}: {err}", att.display_name()),
            );
        }
        if clicked {
            return Some(ImageViewer {
                path: key,
                name: att.display_name().to_string(),
                size_label: att.size_label(),
                channel_id: 0,
            });
        }
        None
    }

    fn full_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Result<(egui::TextureId, egui::Vec2), String> {
        if let Some(tex) = self.full_textures.get(path) {
            return Ok((
                tex.id(),
                egui::vec2(tex.resolution()[0] as f32, tex.resolution()[1] as f32),
            ));
        }
        if let Some(err) = self.full_image_errors.get(path) {
            return Err(err.clone());
        }
        match load_full_image(Path::new(path)) {
            Ok((size, rgba)) => {
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                let tex = ctx.load_texture(
                    format!("full:{path}"),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                let id = tex.id();
                let dims = egui::vec2(size[0] as f32, size[1] as f32);
                self.full_textures.insert(path.to_string(), tex);
                self.full_order.push_back(path.to_string());
                while self.full_textures.len() > MAX_FULL_TEXTURES {
                    let Some(old) = self.full_order.pop_front() else {
                        break;
                    };
                    if old == path {
                        self.full_order.push_back(old);
                        break;
                    }
                    self.full_textures.remove(&old);
                    self.full_image_errors.remove(&old);
                }
                Ok((id, dims))
            }
            Err(e) => {
                self.full_image_errors.insert(path.to_string(), e.clone());
                Err(e)
            }
        }
    }

    /// Draw the full-screen image viewer. Returns true when it should close.
    pub fn render_image_viewer(&mut self, ctx: &egui::Context, viewer: &ImageViewer) -> bool {
        let screen = ctx.content_rect();
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let loaded = self.full_texture(ctx, &viewer.path);
        // The first frame of a new Area is a sizing pass; repaint at once so it shows without a blink.
        ctx.request_repaint();
        egui::Area::new(egui::Id::unique("image_viewer"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                let pointer = ui.ctx().pointer_hover_pos();
                let painter = ui.painter();
                painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(225));
                let margin_x = (screen.width() * 0.06).clamp(24.0, 96.0);
                let top = 56.0;
                let bottom = 56.0;
                let avail = egui::vec2(
                    (screen.width() - margin_x * 2.0).max(64.0),
                    (screen.height() - top - bottom).max(64.0),
                );
                let mut image_rect = egui::Rect::NOTHING;
                match &loaded {
                    Ok((tex_id, tex_size)) => {
                        let scale = (avail.x / tex_size.x.max(1.0))
                            .min(avail.y / tex_size.y.max(1.0))
                            .min(4.0);
                        let img_size = egui::vec2(
                            (tex_size.x * scale).max(1.0),
                            (tex_size.y * scale).max(1.0),
                        );
                        image_rect = egui::Rect::from_center_size(
                            egui::pos2(
                                screen.center().x,
                                screen.center().y + (top - bottom) * 0.5,
                            ),
                            img_size,
                        );
                        painter.image(
                            *tex_id,
                            image_rect,
                            egui::Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(1.0, 1.0),
                            ),
                            egui::Color32::WHITE,
                        );
                    }
                    Err(e) => {
                        painter.text(
                            screen.center(),
                            egui::Align2::CENTER_CENTER,
                            tr_fmt!("Kunne ikke vise billedet: {e}", "Could not show the image: {e}"),
                            egui::FontId::proportional(16.0),
                            egui::Color32::from_rgb(248, 160, 160),
                        );
                    }
                }
                painter.text(
                    egui::pos2(screen.left() + 24.0, screen.top() + 18.0),
                    egui::Align2::LEFT_TOP,
                    format!("{} ({})", viewer.name, viewer.size_label),
                    egui::FontId::proportional(15.0),
                    egui::Color32::WHITE,
                );
                painter.text(
                    egui::pos2(screen.center().x, screen.bottom() - 18.0),
                    egui::Align2::CENTER_BOTTOM,
                    tr!("Klik udenfor eller tryk Esc for at lukke", "Click outside or press Esc to close"),
                    egui::FontId::proportional(13.0),
                    egui::Color32::from_gray(190),
                );
                let close_rect = egui::Rect::from_min_size(
                    egui::pos2(screen.right() - 96.0, screen.top() + 12.0),
                    egui::vec2(72.0, 28.0),
                );
                let close_hovered = pointer.is_some_and(|p| close_rect.contains(p));
                if close_hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                painter.rect_filled(
                    close_rect,
                    6.0,
                    if close_hovered {
                        egui::Color32::from_rgb(90, 94, 102)
                    } else {
                        egui::Color32::from_rgb(64, 68, 75)
                    },
                );
                painter.text(
                    close_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Luk",
                    egui::FontId::proportional(14.0),
                    egui::Color32::WHITE,
                );
                if response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if close_rect.contains(pos) || !image_rect.contains(pos) {
                            close = true;
                        }
                    }
                }
            });
        close
    }

    fn render_video(&mut self, ui: &mut egui::Ui, att: &Attachment, path: &Path, ctx: &egui::Context) {
        let key = path.to_string_lossy().to_string();
        let allow_hw = self.hardware_acceleration;
        let gpu_name = self.gpu_name.clone();
        if !self.players.contains_key(&key) {
            self.player_order.push_back(key.clone());
            while self.players.len() >= MAX_VIDEO_PLAYERS {
                let Some(old) = self.player_order.pop_front() else {
                    break;
                };
                if old == key {
                    self.player_order.push_back(old);
                    break;
                }
                self.players.remove(&old);
            }
        }
        let entry = self.players.entry(key.clone()).or_default();
        ui.horizontal(|ui| {
            ui.label("🎬");
            ui.strong(att.display_name());
            ui.weak(format!("({})", att.size_label()));
        });
        if let Some(err) = &entry.open_error {
            ui.colored_label(ERROR_COLOR, tr_fmt!("Video kunne ikke afspilles: {err}", "Video could not be played: {err}"));
            return;
        }
        if entry.player.is_none() {
            if ui.button(tr!("▶ Afspil video", "▶ Play video")).clicked() {
                entry.open(&key, allow_hw, &gpu_name);
            }
            return;
        }
        entry.tick(ctx, &key);
        if let Some(tex) = &entry.texture {
            let w = tex.resolution()[0] as f32;
            let h = tex.resolution()[1] as f32;
            let scale = (520.0 / w).min(360.0 / h).min(1.0);
            let size = egui::vec2((w * scale).max(1.0), (h * scale).max(1.0));
            ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), size)));
        }
        ui.horizontal(|ui| {
            let label = if entry.playing {
                tr!("⏸ Pause", "⏸ Pause")
            } else if entry.eof {
                tr!("↻ Start forfra", "↻ Start over")
            } else {
                tr!("▶ Afspil", "▶ Play")
            };
            if ui.button(label).clicked() {
                entry.toggle(&key, allow_hw, &gpu_name);
            }
            ui.label(format!(
                "{} / {}",
                format_time(entry.position_ms),
                format_time(entry.duration_ms as i64)
            ));
            ui.weak(if entry.hardware {
                tr!("GPU-afkodning: ja", "GPU decoding: yes")
            } else {
                tr!("GPU-afkodning: nej (software)", "GPU decoding: no (software)")
            });
        });
    }
}

fn format_time(ms: i64) -> String {
    let total = (ms.max(0) / 1000) as u32;
    format!("{}:{:02}", total / 60, total % 60)
}

fn load_image_scaled(
    path: &Path,
    max_w: u32,
    max_h: u32,
) -> Result<([usize; 2], Vec<u8>), String> {
    // Read only the header first and reject huge images before decoding them.
    let dims = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if !crate::images::image_within_limits(dims.0, dims.1) {
        return Err(tr_fmt!(
            "billedet er for stort ({}x{} pixel)", "the image is too large ({}x{} pixels)",
            dims.0, dims.1
        ));
    }
    let img = image::open(path).map_err(|e| e.to_string())?;
    let img = if img.width() > max_w || img.height() > max_h {
        img.thumbnail(max_w, max_h)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(([w as usize, h as usize], rgba.into_raw()))
}

fn load_image(path: &Path) -> Result<([usize; 2], Vec<u8>), String> {
    load_image_scaled(path, 960, 720)
}

fn load_full_image(path: &Path) -> Result<([usize; 2], Vec<u8>), String> {
    load_image_scaled(path, 3840, 2160)
}

#[derive(Default)]
struct PlayerEntry {
    player: Option<VideoDecoder>,
    audio: Option<AudioDecoder>,
    audio_player: Option<crate::audio_engine::PcmPlayer>,
    audio_eof: bool,
    open_error: Option<String>,
    playing: bool,
    eof: bool,
    hardware: bool,
    duration_ms: u64,
    position_ms: i64,
    wall_start: Option<Instant>,
    wall_base_ms: i64,
    texture: Option<egui::TextureHandle>,
    texture_pts: i64,
    queued: Option<DecodedFrame>,
}

impl PlayerEntry {
    fn open(&mut self, key: &str, allow_hw: bool, gpu_name: &str) {
        match VideoDecoder::open_with_gpu(Path::new(key), allow_hw, gpu_name) {
            Ok(dec) => {
                self.duration_ms = dec.duration_ms;
                self.hardware = dec.hardware;
                self.player = Some(dec);
                self.playing = true;
                self.eof = false;
                self.open_error = None;
                self.texture_pts = -1;
                self.queued = None;
                self.wall_base_ms = 0;
                self.wall_start = Some(Instant::now());
                self.position_ms = 0;
                self.audio = None;
                self.audio_player = None;
                self.audio_eof = false;
                if let Ok((player, rate, channels)) = crate::audio_engine::PcmPlayer::new() {
                    if let Ok(adec) = AudioDecoder::open(Path::new(key), rate, channels) {
                        // Wait for the first video frame so sound and picture start together.
                        player.set_paused(true);
                        self.audio = Some(adec);
                        self.audio_player = Some(player);
                    }
                }
            }
            Err(e) => {
                self.open_error = Some(e);
                self.player = None;
                self.audio = None;
                self.audio_player = None;
                self.audio_eof = false;
            }
        }
    }

    fn toggle(&mut self, key: &str, allow_hw: bool, gpu_name: &str) {
        if self.player.is_none() {
            self.open(key, allow_hw, gpu_name);
            return;
        }
        if self.queued.is_none() && self.eof {
            self.player = None;
            self.open(key, allow_hw, gpu_name);
            return;
        }
        self.playing = !self.playing;
        if self.playing {
            self.wall_start = Some(Instant::now());
            self.wall_base_ms = self.position_ms.max(0);
        } else {
            let elapsed = self
                .wall_start
                .map(|s| s.elapsed().as_millis() as i64)
                .unwrap_or(0);
            self.wall_base_ms += elapsed;
            self.position_ms = self.wall_base_ms;
        }
        if let Some(player) = &self.audio_player {
            player.set_paused(!self.playing);
        }
    }

    fn tick(&mut self, ctx: &egui::Context, key: &str) {
        let Some(dec) = self.player.as_mut() else {
            return;
        };
        let target_ms = if self.playing {
            let elapsed = self
                .wall_start
                .map(|s| s.elapsed().as_millis() as i64)
                .unwrap_or(0);
            self.wall_base_ms + elapsed
        } else {
            self.wall_base_ms
        };

        let mut guard = 0;
        while self.queued.is_none() && !self.eof && guard < 4 {
            guard += 1;
            match dec.next_frame() {
                Ok(Some(frame)) => self.queued = Some(frame),
                Ok(None) => self.eof = true,
                Err(e) => {
                    self.open_error = Some(e);
                    self.playing = false;
                    if let Some(player) = &self.audio_player {
                        player.set_paused(true);
                    }
                    break;
                }
            }
        }

        let show = match &self.queued {
            Some(frame) => self.texture_pts < 0 || !self.playing || target_ms >= frame.pts_ms,
            None => false,
        };
        if show {
            if let Some(frame) = self.queued.take() {
                let first_frame = self.texture_pts < 0;
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgba,
                );
                if let Some(tex) = self.texture.as_mut() {
                    // Reuse the GPU texture instead of allocating a new one for
                    // every displayed video frame.
                    tex.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ctx.load_texture(
                        format!("vid:{key}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                self.texture_pts = frame.pts_ms;
                self.position_ms = frame.pts_ms;
                if first_frame {
                    if let Some(player) = &self.audio_player {
                        player.set_paused(!self.playing);
                    }
                }
            }
        }

        if self.playing {
            let PlayerEntry {
                audio,
                audio_player,
                audio_eof,
                ..
            } = self;
            if let (Some(dec), Some(player)) = (audio.as_mut(), audio_player.as_ref()) {
                let mut guard = 0;
                while !*audio_eof && player.buffered_ms() < 250 && guard < 8 {
                    guard += 1;
                    match dec.next_pcm() {
                        Ok(Some(pcm)) => player.push(&pcm),
                        Ok(None) => {
                            *audio_eof = true;
                            break;
                        }
                        Err(_) => {
                            *audio_eof = true;
                            break;
                        }
                    }
                }
            }
            if self.eof && self.queued.is_none() {
                self.playing = false;
                self.position_ms = self.duration_ms as i64;
                if let Some(player) = &self.audio_player {
                    player.set_paused(true);
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(15));
        }
    }
}

pub(crate) struct DecodedFrame {
    pts_ms: i64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::Once;

    use windows::core::{Interface, PCWSTR, PROPVARIANT};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSourceReader,
        MFAudioFormat_PCM, MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFStartup,
        MFVideoFormat_NV12, MFVideoFormat_RGB32, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
        MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_STREAMTICK,
        MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_D3D_MANAGER,
        MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MFSTARTUP_FULL,
        MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    use super::DecodedFrame;

    static MF_INIT: Once = Once::new();

    fn init_mf() {
        // SAFETY: COM and Media Foundation are initialized once before the first
        // decoder is created; both calls take no pointers.
        MF_INIT.call_once(|| unsafe {
            let _ = CoInitializeEx(None::<*const core::ffi::c_void>, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        });
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum DecodeFormat {
        Rgb32,
        Nv12,
    }

    pub struct VideoDecoder {
        reader: IMFSourceReader,
        width: u32,
        height: u32,
        format: DecodeFormat,
        pub duration_ms: u64,
        pub hardware: bool,
        pub diag: String,
        eof: bool,
        _device: Option<ID3D11Device>,
        _context: Option<ID3D11DeviceContext>,
        _manager: Option<IMFDXGIDeviceManager>,
    }

    impl VideoDecoder {
        pub fn open(path: &Path) -> Result<VideoDecoder, String> {
            Self::open_with_hardware(path, true)
        }

        pub fn open_with_hardware(path: &Path, allow_hardware: bool) -> Result<VideoDecoder, String> {
            Self::open_with_gpu(path, allow_hardware, "")
        }

        pub fn open_with_gpu(
            path: &Path,
            allow_hardware: bool,
            gpu_name: &str,
        ) -> Result<VideoDecoder, String> {
            init_mf();
            // SAFETY: init_mf ran above; D3D11 and source-reader creation use
            // out-pointers to live locals and a NUL-terminated wide path, and the
            // returned COM interfaces are kept in VideoDecoder or dropped on error.
            unsafe {
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                let mut level = D3D_FEATURE_LEVEL::default();
                let selected_adapter = if allow_hardware {
                    crate::gpu::find_adapter(gpu_name)
                } else {
                    None
                };
                let d3d_res = if let Some(adapter) = selected_adapter.as_ref() {
                    D3D11CreateDevice(
                        adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        Some(&mut level),
                        Some(&mut context),
                    )
                } else {
                    D3D11CreateDevice(
                        None::<&IDXGIAdapter>,
                        D3D_DRIVER_TYPE_HARDWARE,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        Some(&mut level),
                        Some(&mut context),
                    )
                };
                let d3d_ok = allow_hardware && d3d_res.is_ok() && device.is_some();

                let mut diag = format!(
                    "d3d_ok={d3d_ok} hw_allowed={allow_hardware} gpu={} ",
                    if gpu_name.trim().is_empty() {
                        "standard"
                    } else {
                        gpu_name
                    }
                );
                let mut manager: Option<IMFDXGIDeviceManager> = None;
                let mut d3d_enabled = false;
                if d3d_ok {
                    if let Some(dev) = device.as_ref() {
                        use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
                        match dev.cast::<ID3D10Multithread>() {
                            Ok(mt) => {
                                let _ = mt.SetMultithreadProtected(true);
                                diag.push_str("mt=ok ");
                            }
                            Err(e) => diag.push_str(&format!("mt_fejl={e} ")),
                        }
                    }
                    let mut token: u32 = 0;
                    match MFCreateDXGIDeviceManager(&mut token, &mut manager) {
                        Ok(()) => {
                            if let (Some(m), Some(dev)) = (manager.as_ref(), device.as_ref()) {
                                match m.ResetDevice(dev, token) {
                                    Ok(()) => d3d_enabled = true,
                                    Err(e) => diag.push_str(&format!("reset_fejl={e} ")),
                                }
                            }
                        }
                        Err(e) => diag.push_str(&format!("manager_fejl={e} ")),
                    }
                }

                let wide: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                let try_reader = |with_d3d: bool, hw: bool, adv: bool, vp: bool, diag: &mut String| -> Result<IMFSourceReader, windows::core::Error> {
                    let mut attrs: Option<IMFAttributes> = None;
                    MFCreateAttributes(&mut attrs, 8)?;
                    let attrs = attrs.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
                    if vp {
                        let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
                    }
                    if adv {
                        match attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1) {
                            Ok(()) => diag.push_str("adv=ok "),
                            Err(e) => diag.push_str(&format!("adv_fejl={e} ")),
                        }
                    }
                    if hw {
                        match attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1) {
                            Ok(()) => diag.push_str("hw=ok "),
                            Err(e) => diag.push_str(&format!("hw_fejl={e} ")),
                        }
                    }
                    if with_d3d {
                        if let Some(m) = manager.as_ref() {
                            match attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, m) {
                                Ok(()) => diag.push_str("setunk=ok "),
                                Err(e) => diag.push_str(&format!("setunk_fejl={e} ")),
                            }
                        }
                    }
                    MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attrs)
                };

                let mut reader_and_hw: Option<(IMFSourceReader, bool)> = None;
                for (name, with_d3d, hw, adv, vp) in [
                    ("d3d+hw+adv", true, true, true, false),
                    ("d3d+hw", true, true, false, false),
                    ("d3d", true, false, false, false),
                ] {
                    if !allow_hardware && (with_d3d || hw) {
                        continue;
                    }
                    if with_d3d && !d3d_enabled {
                        continue;
                    }
                    match try_reader(with_d3d, hw, adv, vp, &mut diag) {
                        Ok(r) => {
                            diag.push_str(&format!("valgt={name} "));
                            reader_and_hw = Some((r, true));
                            break;
                        }
                        Err(e) => diag.push_str(&format!("{name}_fejl={e} ")),
                    }
                }
                if reader_and_hw.is_none() {
                    match try_reader(false, false, false, true, &mut diag) {
                        Ok(r) => {
                            diag.push_str("valgt=software ");
                            reader_and_hw = Some((r, false));
                        }
                        Err(e) => return Err(tr_fmt!("åbn video: {e} ({diag})", "open video: {e} ({diag})")),
                    }
                }
                let (reader, d3d_enabled) = reader_and_hw.unwrap();
                reader
                    .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                    .map_err(|e| format!("SetStreamSelection: {e}"))?;
                reader
                    .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                    .map_err(|e| format!("SetStreamSelection video: {e}"))?;

                let mut chosen: Option<(DecodeFormat, IMFMediaType)> = None;
                for (format, subtype) in [
                    (DecodeFormat::Rgb32, MFVideoFormat_RGB32),
                    (DecodeFormat::Nv12, MFVideoFormat_NV12),
                ] {
                    if let Ok(mt) = MFCreateMediaType() {
                        let ok = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_ok()
                            && mt.SetGUID(&MF_MT_SUBTYPE, &subtype).is_ok()
                            && reader
                                .SetCurrentMediaType(
                                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                                    None,
                                    &mt,
                                )
                                .is_ok();
                        if ok {
                            chosen = Some((format, mt));
                            break;
                        }
                    }
                }
                let (format, _mt) = chosen.ok_or(tr!("kunne ikke vælge video-outputtype", "could not select video output type"))?;

                let current = reader
                    .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                    .map_err(|e| format!("GetCurrentMediaType: {e}"))?;
                let frame_size = current
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
                let width = (frame_size >> 32) as u32;
                let height = (frame_size & 0xFFFF_FFFF) as u32;
                if width == 0 || height == 0 {
                    return Err(tr!("video har ukendte dimensioner", "video has unknown dimensions").to_string());
                }

                let duration_100ns = reader
                    .GetPresentationAttribute(
                        MF_SOURCE_READER_MEDIASOURCE.0 as u32,
                        &MF_PD_DURATION,
                    )
                    .map(|pv| propvariant_u64(&pv))
                    .unwrap_or(0);
                let duration_ms = duration_100ns / 10_000;

                Ok(VideoDecoder {
                    reader,
                    width,
                    height,
                    format,
                    duration_ms,
                    hardware: d3d_enabled,
                    diag,
                    eof: false,
                    _device: device,
                    _context: context,
                    _manager: manager,
                })
            }
        }

        pub fn next_frame(&mut self) -> Result<Option<DecodedFrame>, String> {
            // SAFETY: the source reader and samples are owned COM objects in self;
            // the locked buffer is read only for the reported length and unlocked
            // before returning.
            unsafe {
                for _ in 0..8 {
                    let mut flags: u32 = 0;
                    let mut ts: i64 = 0;
                    let mut sample: Option<IMFSample> = None;
                    self.reader
                        .ReadSample(
                            MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                            0,
                            None,
                            Some(&mut flags),
                            Some(&mut ts),
                            Some(&mut sample),
                        )
                        .map_err(|e| format!("ReadSample: {e}"))?;
                    if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                        self.eof = true;
                        return Ok(None);
                    }
                    if flags & (MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                        continue;
                    }
                    let Some(sample) = sample else {
                        continue;
                    };
                    let buffer = sample
                        .ConvertToContiguousBuffer()
                        .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut len: u32 = 0;
                    buffer
                        .Lock(&mut ptr, None, Some(&mut len))
                        .map_err(|e| format!("Lock: {e}"))?;
                    if ptr.is_null() || len == 0 {
                        let _ = buffer.Unlock();
                        continue;
                    }
                    let data = std::slice::from_raw_parts(ptr, len as usize);
                    let converted = match self.format {
                        DecodeFormat::Rgb32 => convert_rgb32(data, self.width, self.height),
                        DecodeFormat::Nv12 => convert_nv12(data, self.width, self.height),
                    };
                    let _ = buffer.Unlock();
                    let rgba = converted?;
                    let pts = sample.GetSampleTime().unwrap_or(ts);
                    return Ok(Some(DecodedFrame {
                        pts_ms: (pts / 10_000).max(0),
                        width: self.width,
                        height: self.height,
                        rgba,
                    }));
                }
                Ok(None)
            }
        }
    }

    pub struct AudioDecoder {
        reader: IMFSourceReader,
        pub sample_rate: u32,
        pub channels: u16,
        eof: bool,
    }

    impl AudioDecoder {
        pub fn open(
            path: &Path,
            sample_rate: u32,
            channels: u16,
        ) -> Result<AudioDecoder, String> {
            init_mf();
            // SAFETY: init_mf ran above; source-reader and media-type calls use owned
            // COM interfaces, out-pointers to live locals and a NUL-terminated wide
            // path.
            unsafe {
                let wide: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let mut attrs: Option<IMFAttributes> = None;
                MFCreateAttributes(&mut attrs, 2)
                    .map_err(|e| tr_fmt!("lyd-attrs: {e}", "audio attributes: {e}"))?;
                let attrs = attrs.ok_or_else(|| tr!("lyd-attrs mangler", "audio attributes are missing").to_string())?;
                let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attrs)
                    .map_err(|e| tr_fmt!("åbn lyd: {e}", "open audio: {e}"))?;
                reader
                    .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                    .map_err(|e| tr_fmt!("lyd stream-valg: {e}", "audio stream selection: {e}"))?;
                reader
                    .SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, true)
                    .map_err(|e| tr_fmt!("lyd stream-valg: {e}", "audio stream selection: {e}"))?;
                let out_type = MFCreateMediaType().map_err(|e| tr_fmt!("lyd-type: {e}", "audio type: {e}"))?;
                out_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| tr_fmt!("lyd major: {e}", "audio major type: {e}"))?;
                out_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                    .map_err(|e| tr_fmt!("lyd subtype: {e}", "audio subtype: {e}"))?;
                out_type
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)
                    .map_err(|e| tr_fmt!("lyd kanaler: {e}", "audio channels: {e}"))?;
                out_type
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)
                    .map_err(|e| tr_fmt!("lyd rate: {e}", "audio rate: {e}"))?;
                out_type
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|e| tr_fmt!("lyd bits: {e}", "audio bits: {e}"))?;
                out_type
                    .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (channels as u32) * 2)
                    .map_err(|e| tr_fmt!("lyd blok: {e}", "audio block: {e}"))?;
                out_type
                    .SetUINT32(
                        &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                        sample_rate * (channels as u32) * 2,
                    )
                    .map_err(|e| tr_fmt!("lyd bytes: {e}", "audio bytes: {e}"))?;
                reader
                    .SetCurrentMediaType(
                        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                        None,
                        &out_type,
                    )
                    .map_err(|e| tr_fmt!("lyd-outputtype: {e}", "audio output type: {e}"))?;
                let current = reader
                    .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
                    .map_err(|e| tr_fmt!("lyd-current: {e}", "audio current type: {e}"))?;
                let rate = current
                    .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                    .unwrap_or(sample_rate);
                let ch = current
                    .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                    .unwrap_or(channels as u32) as u16;
                Ok(AudioDecoder {
                    reader,
                    sample_rate: rate,
                    channels: ch.max(1),
                    eof: false,
                })
            }
        }

        pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>, String> {
            if self.eof {
                return Ok(None);
            }
            // SAFETY: the source reader and samples are owned COM objects in self;
            // each locked buffer is read only for the reported length and unlocked
            // before returning.
            unsafe {
                for _ in 0..8 {
                    let mut flags: u32 = 0;
                    let mut ts: i64 = 0;
                    let mut sample: Option<IMFSample> = None;
                    self.reader
                        .ReadSample(
                            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                            0,
                            None,
                            Some(&mut flags),
                            Some(&mut ts),
                            Some(&mut sample),
                        )
                        .map_err(|e| tr_fmt!("lyd ReadSample: {e}", "audio ReadSample: {e}"))?;
                    if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                        self.eof = true;
                        return Ok(None);
                    }
                    if flags & (MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                        continue;
                    }
                    let Some(sample) = sample else {
                        continue;
                    };
                    let buffer = sample
                        .ConvertToContiguousBuffer()
                        .map_err(|e| tr_fmt!("lyd buffer: {e}", "audio buffer: {e}"))?;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut len: u32 = 0;
                    buffer
                        .Lock(&mut ptr, None, Some(&mut len))
                        .map_err(|e| tr_fmt!("lyd lock: {e}", "audio lock: {e}"))?;
                    if ptr.is_null() || len == 0 {
                        let _ = buffer.Unlock();
                        continue;
                    }
                    let data = std::slice::from_raw_parts(ptr, len as usize);
                    let mut out = Vec::with_capacity(data.len() / 2);
                    for chunk in data.as_chunks::<2>().0 {
                        let v = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
                        out.push(v);
                    }
                    let _ = buffer.Unlock();
                    if out.is_empty() {
                        continue;
                    }
                    return Ok(Some(out));
                }
                Ok(None)
            }
        }
    }

    fn propvariant_u64(pv: &PROPVARIANT) -> u64 {
        // SAFETY: Media Foundation returns MF_PD_DURATION as VT_UI8, so `uhVal` is
        // the active member of the PROPVARIANT union.
        unsafe {
            let raw = pv.as_raw();
            raw.Anonymous.Anonymous.Anonymous.uhVal
        }
    }

    fn convert_rgb32(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        let (w, h) = (width as usize, height as usize);
        let needed = w * h * 4;
        if data.len() < needed {
            return Err(tr_fmt!(
                "for lille billedbuffer: {} bytes, forventede {needed}", "image buffer too small: {} bytes, expected {needed}",
                data.len()
            ));
        }
        let mut out = vec![0u8; needed];
        for y in 0..h {
            // Media Foundation RGB32 output is top-down.
            let src = &data[y * w * 4..y * w * 4 + w * 4];
            let dst = &mut out[y * w * 4..(y + 1) * w * 4];
            for x in 0..w {
                dst[x * 4] = src[x * 4 + 2];
                dst[x * 4 + 1] = src[x * 4 + 1];
                dst[x * 4 + 2] = src[x * 4];
                dst[x * 4 + 3] = 255;
            }
        }
        Ok(out)
    }

    fn convert_nv12(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        let (w, h) = (width as usize, height as usize);
        let y_size = w * h;
        let needed = y_size + (w.div_ceil(2)) * 2 * h.div_ceil(2);
        if data.len() < y_size + (w * h) / 2 || data.len() < needed.min(y_size) {
            return Err(tr_fmt!(
                "for lille NV12-buffer: {} bytes, forventede mindst {}", "NV12 buffer too small: {} bytes, expected at least {}",
                data.len(),
                y_size + (w * h) / 2
            ));
        }
        let uv_offset = y_size;
        let uv_stride = w;
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let yv = data[y * w + x] as f32;
                let uv_index = uv_offset + (y / 2) * uv_stride + (x / 2) * 2;
                let u = data[uv_index] as f32 - 128.0;
                let v = data[uv_index + 1] as f32 - 128.0;
                let r = yv + 1.402 * v;
                let g = yv - 0.344_136 * u - 0.714_136 * v;
                let b = yv + 1.772 * u;
                let o = (y * w + x) * 4;
                out[o] = r.clamp(0.0, 255.0) as u8;
                out[o + 1] = g.clamp(0.0, 255.0) as u8;
                out[o + 2] = b.clamp(0.0, 255.0) as u8;
                out[o + 3] = 255;
            }
        }
        Ok(out)
    }
}

#[cfg(windows)]
pub use win::AudioDecoder;
#[cfg(windows)]
pub use win::VideoDecoder;

#[cfg(not(windows))]
pub struct AudioDecoder {
    pub sample_rate: u32,
    pub channels: u16,
}

#[cfg(not(windows))]
impl AudioDecoder {
    pub fn open(
        _path: &Path,
        _sample_rate: u32,
        _channels: u16,
    ) -> Result<AudioDecoder, String> {
        Err(tr!("lyd i video understøttes kun på Windows", "audio in video is only supported on Windows").to_string())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>, String> {
        Ok(None)
    }
}

#[cfg(not(windows))]
pub struct VideoDecoder {
    pub duration_ms: u64,
    pub hardware: bool,
    pub diag: String,
}

#[cfg(not(windows))]
impl VideoDecoder {
    pub fn open(_path: &Path) -> Result<VideoDecoder, String> {
        Err(tr!("videoafspilning understøttes kun på Windows", "video playback is only supported on Windows").to_string())
    }
    pub fn open_with_hardware(_path: &Path, _allow_hardware: bool) -> Result<VideoDecoder, String> {
        Err(tr!("videoafspilning understøttes kun på Windows", "video playback is only supported on Windows").to_string())
    }
    pub fn open_with_gpu(
        _path: &Path,
        _allow_hardware: bool,
        _gpu_name: &str,
    ) -> Result<VideoDecoder, String> {
        Err(tr!("videoafspilning understøttes kun på Windows", "video playback is only supported on Windows").to_string())
    }
    pub fn next_frame(&mut self) -> Result<Option<DecodedFrame>, String> {
        Ok(None)
    }
}

/// Headless diagnostic used by `--decode-test <path>`.
pub fn decode_test(path: &Path) -> Result<String, String> {
    let mut decoder = VideoDecoder::open(path)?;
    let mut lines = vec![format!(
        "hardware={} duration_ms={} diag={}",
        decoder.hardware, decoder.duration_ms, decoder.diag
    )];
    for _ in 0..3 {
        match decoder.next_frame()? {
            Some(frame) => {
                let px = |x: usize, y: usize| -> [u8; 4] {
                    let o = (y * frame.width as usize + x) * 4;
                    [
                        frame.rgba[o],
                        frame.rgba[o + 1],
                        frame.rgba[o + 2],
                        frame.rgba[o + 3],
                    ]
                };
                lines.push(format!(
                    "frame pts_ms={} size={}x{} top_left={:?} center={:?}",
                    frame.pts_ms,
                    frame.width,
                    frame.height,
                    px(2, 2),
                    px(frame.width as usize / 2, frame.height as usize / 2)
                ));
            }
            None => {
                lines.push("end of stream".to_string());
                break;
            }
        }
    }
    match AudioDecoder::open(path, 48_000, 2) {
        Ok(mut adec) => {
            let mut chunks = 0usize;
            let mut samples = 0usize;
            for _ in 0..8 {
                match adec.next_pcm() {
                    Ok(Some(pcm)) => {
                        chunks += 1;
                        samples += pcm.len();
                    }
                    Ok(None) => break,
                    Err(e) => {
                        lines.push(format!("audio error: {e}"));
                        break;
                    }
                }
            }
            lines.push(format!(
                "audio rate={} channels={} chunks={} samples={}",
                adec.sample_rate, adec.channels, chunks, samples
            ));
        }
        Err(e) => lines.push(format!("audio none: {e}")),
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_image_thumbnail_and_full() {
        let dir = std::env::temp_dir().join("sharkord-rust-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("image-{}.png", std::process::id()));
        let img = image::RgbaImage::from_pixel(1200, 800, image::Rgba([255, 0, 0, 255]));
        img.save(&path).unwrap();

        let (size, rgba) = load_image(&path).unwrap();
        assert_eq!(size, [960, 640]);
        assert_eq!(rgba.len(), 960 * 640 * 4);

        let (full_size, full_rgba) = load_full_image(&path).unwrap();
        assert_eq!(full_size, [1200, 800]);
        assert_eq!(full_rgba.len(), 1200 * 800 * 4);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn attachment_kind_url_and_cache_path() {
        let file = serde_json::json!({
            "id": 7,
            "name": "abc def.mp4",
            "originalName": "Min video.mp4",
            "mimeType": "video/mp4",
            "extension": "mp4",
            "size": 1048576,
            "_accessToken": "tok+en",
            "_accessTokenExpiresAt": 123
        });
        let att = Attachment::from_value(&file).unwrap();
        assert_eq!(att.kind(), MediaKind::Video);
        assert_eq!(att.display_name(), "Min video.mp4");
        assert_eq!(
            att.url("https://chat.example/"),
            "https://chat.example/public/abc%20def.mp4?accessToken=tok%2Ben&expires=123"
        );
        assert!(att.cache_path().ends_with("7-abc_def.mp4"));
        assert_eq!(att.size_label(), "1.0 MB");

        let image = Attachment::from_value(&serde_json::json!({
            "id": 8,
            "name": "a.png",
            "mimeType": "image/png",
            "extension": "png"
        }))
        .unwrap();
        assert_eq!(image.kind(), MediaKind::Image);

        let audio = Attachment::from_value(&serde_json::json!({
            "id": 9,
            "name": "song.ogg",
            "mimeType": "application/octet-stream",
            "extension": "ogg"
        }))
        .unwrap();
        assert_eq!(audio.kind(), MediaKind::Audio);

        let other = Attachment::from_value(&serde_json::json!({
            "id": 10,
            "name": "x.zip",
            "mimeType": "application/zip",
            "extension": "zip"
        }))
        .unwrap();
        assert_eq!(other.kind(), MediaKind::Other);
    }
}
