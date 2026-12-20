//! Native emoji categories and helpers (same standard set as the Sharkord web
//! client / Discord).

use std::sync::OnceLock;

use crate::emojis_data::EMOJIS;

pub struct EmojiCategory {
    pub label: &'static str,
    pub label_en: &'static str,
    pub icon: &'static str,
}

impl EmojiCategory {
    /// Category name in the active UI language.
    pub fn label(&self) -> &'static str {
        crate::lang::tr(self.label, self.label_en)
    }
}

/// Index 0 is "recent"; 1..=8 are the standard categories.
pub const CATEGORIES: [EmojiCategory; 9] = [
    EmojiCategory { label: "Seneste", label_en: "Recent", icon: "🕐" },
    EmojiCategory { label: "Smileys og personer", label_en: "Smileys & people", icon: "😀" },
    EmojiCategory { label: "Dyr og natur", label_en: "Animals & nature", icon: "🐻" },
    EmojiCategory { label: "Mad og drikke", label_en: "Food & drink", icon: "🍕" },
    EmojiCategory { label: "Aktiviteter", label_en: "Activities", icon: "⚽" },
    EmojiCategory { label: "Rejser og steder", label_en: "Travel & places", icon: "✈️" },
    EmojiCategory { label: "Ting", label_en: "Objects", icon: "💡" },
    EmojiCategory { label: "Symboler", label_en: "Symbols", icon: "💕" },
    EmojiCategory { label: "Flag", label_en: "Flags", icon: "🏳️" },
];

/// Custom server emojis are shown as this extra pseudo-category.
pub const CUSTOM_CATEGORY: usize = 9;

pub struct EmojiEntry {
    pub shortcode: &'static str,
    pub glyph: &'static str,
    pub category: u8,
    pub search: &'static str,
}

pub fn all() -> impl Iterator<Item = EmojiEntry> {
    EMOJIS.iter().map(|(shortcode, glyph, category, search)| EmojiEntry {
        shortcode,
        glyph,
        category: *category,
        search,
    })
}

/// Emojis in one category. The lists are built once and reused, so opening
/// the emoji picker does not scan and allocate the full emoji table every frame.
pub fn in_category(category: usize) -> &'static [EmojiEntry] {
    static CACHE: OnceLock<Vec<Vec<EmojiEntry>>> = OnceLock::new();
    let cats = CACHE.get_or_init(|| {
        let mut cats: Vec<Vec<EmojiEntry>> =
            (0..=CUSTOM_CATEGORY).map(|_| Vec::new()).collect();
        for e in all() {
            if let Some(slot) = cats.get_mut(e.category as usize) {
                slot.push(e);
            }
        }
        cats
    });
    cats.get(category).map(Vec::as_slice).unwrap_or(&[])
}

pub fn search(query: &str) -> Vec<EmojiEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut exact: Vec<EmojiEntry> = Vec::new();
    let mut rest: Vec<EmojiEntry> = Vec::new();
    for e in all() {
        if e.shortcode == q {
            exact.push(e);
        } else if e.search.contains(&q) {
            rest.push(e);
        }
    }
    exact.extend(rest);
    exact
}

/// Look up an emoji by its GitHub/Sharkord shortcode like "smile" or "+1".
pub fn entry_for_shortcode(code: &str) -> Option<EmojiEntry> {
    EMOJIS
        .iter()
        .find(|(shortcode, _, _, _)| *shortcode == code)
        .map(|(shortcode, glyph, category, search)| EmojiEntry {
            shortcode,
            glyph,
            category: *category,
            search,
        })
}

/// Look up the glyph for a GitHub/Sharkord shortcode like "smile" or "+1".
pub fn glyph_for_shortcode(code: &str) -> Option<&'static str> {
    entry_for_shortcode(code).map(|e| e.glyph)
}
