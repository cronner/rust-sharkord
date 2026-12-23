//! Small async image cache for avatars, banners, server logos and custom emojis.
//! Images are fetched by the worker (`UiCommand::FetchUrl`) and decoded with the
//! `image` crate into egui textures.

use std::collections::HashMap;

use eframe::egui;
use serde_json::Value;
use sharkord_core::model::User;
use sharkord_core::state::ClientState;
use tokio::sync::mpsc::UnboundedSender;

use crate::worker::UiCommand;

/// Key prefix for image fetch commands and URL events.
pub const IMAGE_KEY_PREFIX: &str = "img:";

/// Upper bound for cached image textures; the least recently used are dropped.
const MAX_CACHE_ENTRIES: usize = 512;
/// Limits checked before an image is decoded, to stop decompression bombs.
const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;

enum Entry {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

#[derive(Default)]
pub struct ImageCache {
    entries: HashMap<String, Entry>,
    /// Last-used tick per key, used for eviction.
    stamps: HashMap<String, u64>,
    tick: u64,
    /// Rendered colour emoji textures, keyed by the Unicode glyph.
    emoji_textures: HashMap<String, egui::TextureHandle>,
    /// Glyphs Direct2D could not draw; the picker falls back to text glyphs.
    emoji_failed: std::collections::HashSet<String>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn touch(&mut self, url: &str) {
        self.tick = self.tick.wrapping_add(1);
        if let Some(stamp) = self.stamps.get_mut(url) {
            *stamp = self.tick;
        } else {
            self.stamps.insert(url.to_string(), self.tick);
        }
    }

    fn evict(&mut self) {
        if self.entries.len() <= MAX_CACHE_ENTRIES {
            return;
        }
        let mut keys: Vec<(String, u64)> = self
            .stamps
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        keys.sort_by_key(|(_, stamp)| *stamp);
        let remove = self.entries.len() - MAX_CACHE_ENTRIES;
        for (key, _) in keys.into_iter().take(remove) {
            self.entries.remove(&key);
            self.stamps.remove(&key);
        }
    }

    /// Return the texture for `url`, starting a background fetch the first time.
    pub fn texture(
        &mut self,
        cmd_tx: &UnboundedSender<UiCommand>,
        url: &str,
    ) -> Option<egui::TextureId> {
        if url.is_empty() {
            return None;
        }
        let state = match self.entries.get(url) {
            Some(Entry::Ready(_)) => 1u8,
            Some(Entry::Loading) => 2,
            Some(Entry::Failed) => 3,
            None => 0,
        };
        if state == 0 {
            self.entries.insert(url.to_string(), Entry::Loading);
            self.touch(url);
            let _ = cmd_tx.send(UiCommand::FetchUrl {
                key: format!("{IMAGE_KEY_PREFIX}{url}"),
                url: url.to_string(),
            });
            self.evict();
        } else if state != 2 {
            self.touch(url);
        }
        match self.entries.get(url) {
            Some(Entry::Ready(tex)) => Some(tex.id()),
            _ => None,
        }
    }

    /// Coloured texture for a native emoji glyph. Rendered once on the UI
    /// thread with Direct2D (Segoe UI Emoji) and kept for later frames.
    pub fn color_emoji_texture(
        &mut self,
        ctx: &egui::Context,
        glyph: &str,
    ) -> Option<egui::TextureId> {
        if let Some(tex) = self.emoji_textures.get(glyph) {
            return Some(tex.id());
        }
        if self.emoji_failed.contains(glyph) {
            return None;
        }
        let size = crate::color_emoji::TEXTURE_SIZE;
        let Some(pixels) = crate::color_emoji::render_rgba(glyph, size) else {
            self.emoji_failed.insert(glyph.to_string());
            return None;
        };
        let image = egui::ColorImage::from_rgba_premultiplied(
            [size as usize, size as usize],
            &pixels,
        );
        let tex = ctx.load_texture(
            format!("shark-emoji-{}", short_hash(glyph)),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = tex.id();
        if self.emoji_textures.len() >= 2048 {
            self.emoji_textures.clear();
        }
        self.emoji_textures.insert(glyph.to_string(), tex);
        Some(id)
    }

    /// True when the coloured texture for `glyph` has been rendered (tests).
    #[cfg(test)]
    pub fn has_color_emoji_texture(&self, glyph: &str) -> bool {
        self.emoji_textures.contains_key(glyph)
    }

    /// Handle `UiEvent::UrlData` for an image key. Returns true when the key was an image.
    pub fn on_data(&mut self, ctx: &egui::Context, key: &str, bytes: &[u8]) -> bool {
        let Some(url) = key.strip_prefix(IMAGE_KEY_PREFIX) else {
            return false;
        };
        match decode_texture(ctx, url, bytes) {
            Some(tex) => {
                self.entries.insert(url.to_string(), Entry::Ready(tex));
            }
            None => {
                // Do not keep bytes that cannot be decoded as an image.
                crate::disk_cache::remove_cached_image(url);
                self.entries.insert(url.to_string(), Entry::Failed);
            }
        }
        self.touch(url);
        self.evict();
        true
    }

    pub fn on_error(&mut self, key: &str) -> bool {
        let Some(url) = key.strip_prefix(IMAGE_KEY_PREFIX) else {
            return false;
        };
        self.entries.insert(url.to_string(), Entry::Failed);
        self.touch(url);
        self.evict();
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.stamps.clear();
        self.emoji_textures.clear();
        self.emoji_failed.clear();
    }
}

/// True when the image dimensions are safe to decode into memory.
pub(crate) fn image_within_limits(w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && w <= MAX_IMAGE_SIDE
        && h <= MAX_IMAGE_SIDE
        && (w as u64) * (h as u64) <= MAX_IMAGE_PIXELS
}

fn decode_texture(ctx: &egui::Context, url: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    // Read only the header first, so a decompression bomb cannot allocate
    // gigabytes before it is rejected.
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if !image_within_limits(w, h) {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?;
    // Keep textures small: avatars/emojis/logos never need more than 512 px.
    let img = img.thumbnail(512, 512);
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture(
        format!("shark-img-{}", short_hash(url)),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

fn short_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Public URL for a server file object (`{ name, _accessToken?, _accessTokenExpiresAt? }`).
pub fn file_url(base_url: &str, file: &Value) -> Option<String> {
    if file.is_null() {
        return None;
    }
    sharkord_native::http::public_file_url(base_url, file)
}

pub fn user_avatar_url(base_url: &str, user: &User) -> Option<String> {
    user.avatar.as_ref().and_then(|f| file_url(base_url, f))
}

pub fn user_banner_url(base_url: &str, user: &User) -> Option<String> {
    user.banner.as_ref().and_then(|f| file_url(base_url, f))
}

pub fn emoji_file_url(base_url: &str, emoji: &Value) -> Option<String> {
    emoji.get("file").and_then(|f| file_url(base_url, f))
}

pub fn find_custom_emoji<'a>(state: &'a ClientState, name: &str) -> Option<&'a Value> {
    state.emojis.iter().find(|e| {
        e.get("name").and_then(Value::as_str) == Some(name)
    })
}

/// Draw a circular avatar: image when available, otherwise the colored initial.
#[allow(clippy::too_many_arguments)]
pub fn paint_avatar(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    name: &str,
    color: egui::Color32,
    online: bool,
    show_status: bool,
    image: Option<egui::TextureId>,
    bg: egui::Color32,
) {
    if let Some(tex) = image {
        let mut mesh = egui::Mesh::with_texture(tex);
        let segments = 28u32;
        mesh.vertices.push(egui::epaint::Vertex {
            pos: center,
            uv: egui::pos2(0.5, 0.5),
            color: egui::Color32::WHITE,
        });
        for i in 0..=segments {
            let angle = i as f32 / segments as f32 * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(center.x + cos * radius, center.y + sin * radius),
                uv: egui::pos2(0.5 + cos * 0.5, 0.5 + sin * 0.5),
                color: egui::Color32::WHITE,
            });
        }
        for i in 0..segments {
            mesh.indices.push(0);
            mesh.indices.push(1 + i);
            mesh.indices.push(2 + i);
        }
        painter.add(egui::Shape::mesh(mesh));
    } else {
        painter.circle_filled(center, radius, color);
        let letter = name
            .chars()
            .next()
            .and_then(|c| c.to_uppercase().next())
            .unwrap_or('?')
            .to_string();
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            letter,
            egui::FontId::proportional(radius * 1.15),
            egui::Color32::WHITE,
        );
    }
    if show_status && radius >= 10.0 {
        let dot_center = egui::pos2(center.x + radius * 0.72, center.y + radius * 0.72);
        let dot_color = if online {
            egui::Color32::from_rgb(80, 200, 120)
        } else {
            egui::Color32::from_rgb(120, 120, 125)
        };
        painter.circle_filled(dot_center, radius * 0.34, bg);
        painter.circle_filled(dot_center, radius * 0.25, dot_color);
    }
}
