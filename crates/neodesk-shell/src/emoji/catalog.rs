//! Curated Unicode emoji & symbol catalog, Fitzpatrick skin-tone composition, keyword search, and MRU recents.

use std::fs;
use std::path::{Path, PathBuf};

/// Maximum number of recently used glyphs remembered on disk.
pub const MAX_RECENT: usize = 36;

/// Category tabs shown in the Emoji & Symbol Picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Recently picked glyphs (loaded from state dir).
    Recent,
    /// Smileys, faces, and hearts.
    Smileys,
    /// Hands, gestures, and people (supports Fitzpatrick skin tones).
    People,
    /// Animals, plants, and weather.
    Nature,
    /// Food and drink.
    Food,
    /// Tech, tools, travel, and everyday objects.
    Objects,
    /// Math, arrows, currency, keyboard keys, and typography symbols.
    Symbols,
}

impl Category {
    /// All tabs in display order.
    pub const ALL: [Self; 7] = [
        Self::Recent,
        Self::Smileys,
        Self::People,
        Self::Nature,
        Self::Food,
        Self::Objects,
        Self::Symbols,
    ];

    /// Short user-facing label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Smileys => "Smileys",
            Self::People => "People",
            Self::Nature => "Nature",
            Self::Food => "Food",
            Self::Objects => "Objects",
            Self::Symbols => "Symbols",
        }
    }
}

/// Fitzpatrick skin-tone modifier preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkinTone {
    /// Default yellow/neutral presentation (no modifier).
    #[default]
    Default,
    /// Light skin tone (`U+1F3FB`).
    Light,
    /// Medium-light skin tone (`U+1F3FC`).
    MediumLight,
    /// Medium skin tone (`U+1F3FD`).
    Medium,
    /// Medium-dark skin tone (`U+1F3FE`).
    MediumDark,
    /// Dark skin tone (`U+1F3FF`).
    Dark,
}

impl SkinTone {
    /// All six tone choices in order.
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::Light,
        Self::MediumLight,
        Self::Medium,
        Self::MediumDark,
        Self::Dark,
    ];

    /// Unicode modifier scalar, or `None` for default yellow.
    #[must_use]
    pub const fn modifier(self) -> Option<char> {
        match self {
            Self::Default => None,
            Self::Light => Some('\u{1F3FB}'),
            Self::MediumLight => Some('\u{1F3FC}'),
            Self::Medium => Some('\u{1F3FD}'),
            Self::MediumDark => Some('\u{1F3FE}'),
            Self::Dark => Some('\u{1F3FF}'),
        }
    }

    /// Accessible label for the tone picker button.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default skin tone",
            Self::Light => "Light skin tone",
            Self::MediumLight => "Medium-light skin tone",
            Self::Medium => "Medium skin tone",
            Self::MediumDark => "Medium-dark skin tone",
            Self::Dark => "Dark skin tone",
        }
    }
}

/// Static catalog item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphEntry {
    /// Base Unicode string.
    pub glyph: &'static str,
    /// Canonical English name (also used as tooltip & AT-SPI accessible name).
    pub name: &'static str,
    /// Space-separated lowercase search aliases.
    pub keywords: &'static str,
    /// Category tab this item belongs to.
    pub category: Category,
    /// Whether Fitzpatrick skin-tone modifiers apply to this glyph.
    pub toneable: bool,
}

/// Render `entry` with `tone` applied (if `entry.toneable` is true).
///
/// Per Unicode UTS #51, trailing `U+FE0F` variation selector-16 is stripped before appending a Fitzpatrick modifier.
#[must_use]
pub fn render_glyph(entry: &GlyphEntry, tone: SkinTone) -> String {
    if !entry.toneable {
        return entry.glyph.to_owned();
    }
    let Some(mod_ch) = tone.modifier() else {
        return entry.glyph.to_owned();
    };
    let trimmed = entry.glyph.trim_end_matches('\u{FE0F}');
    let mut out = String::with_capacity(trimmed.len() + 4);
    out.push_str(trimmed);
    out.push(mod_ch);
    out
}

/// Filter the catalog by optional `category` (ignored when `query` is non-empty) and multi-word `query`.
#[must_use]
pub fn search(query: &str, category: Category) -> Vec<&'static GlyphEntry> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return CATALOG.iter().filter(|e| e.category == category).collect();
    }
    let tokens: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();
    CATALOG
        .iter()
        .filter(|entry| {
            let name_lc = entry.name.to_lowercase();
            tokens.iter().all(|tok| {
                entry.glyph == tok
                    || name_lc.contains(tok.as_str())
                    || entry.keywords.contains(tok.as_str())
                    || entry.category.label().to_lowercase().contains(tok.as_str())
            })
        })
        .collect()
}

/// Look up an entry by rendered or base glyph string (for naming recent glyphs).
#[must_use]
pub fn find_by_glyph(glyph: &str) -> Option<&'static GlyphEntry> {
    let stripped: String = glyph
        .chars()
        .filter(|c| !matches!(*c, '\u{1F3FB}'..='\u{1F3FF}' | '\u{FE0F}'))
        .collect();
    CATALOG.iter().find(|entry| {
        if entry.glyph == glyph {
            return true;
        }
        let base: String = entry.glyph.chars().filter(|c| *c != '\u{FE0F}').collect();
        base == stripped
    })
}

/// Persistent MRU list of recently copied glyphs stored as a small JSON array under `$XDG_STATE_HOME`.
#[derive(Debug, Clone)]
pub struct RecentStore {
    path: PathBuf,
    items: Vec<String>,
}

impl RecentStore {
    /// Load recent glyphs from `state_dir/emoji-recent.json` (returns an empty list if missing or invalid).
    #[must_use]
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join("emoji-recent.json");
        let items = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .map(|mut v| {
                v.truncate(MAX_RECENT);
                v
            })
            .unwrap_or_default();
        Self { path, items }
    }

    /// Current MRU glyphs (newest first).
    #[must_use]
    pub fn items(&self) -> &[String] {
        &self.items
    }

    /// Record `glyph` at the front, deduplicating and capping at [`MAX_RECENT`], and persist to disk.
    pub fn record(&mut self, glyph: &str) {
        if glyph.is_empty() {
            return;
        }
        self.items.retain(|existing| existing != glyph);
        self.items.insert(0, glyph.to_owned());
        self.items.truncate(MAX_RECENT);
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&self.items) {
            let _ = fs::write(&self.path, json);
        }
    }
}

const fn e(glyph: &'static str, name: &'static str, keywords: &'static str, category: Category) -> GlyphEntry {
    GlyphEntry { glyph, name, keywords, category, toneable: false }
}

const fn t(glyph: &'static str, name: &'static str, keywords: &'static str, category: Category) -> GlyphEntry {
    GlyphEntry { glyph, name, keywords, category, toneable: true }
}

/// Built-in curated emoji & symbol catalog.
pub const CATALOG: &[GlyphEntry] = &[
    // Smileys & Emotion
    e("😀", "Grinning face", "smile happy grin joy", Category::Smileys),
    e("😁", "Beaming face", "grin teeth happy", Category::Smileys),
    e("😂", "Face with tears of joy", "laugh lol funny cry", Category::Smileys),
    e("🤣", "Rolling on the floor laughing", "rofl lol laugh", Category::Smileys),
    e("😊", "Smiling face with smiling eyes", "blush happy warm", Category::Smileys),
    e("😇", "Smiling face with halo", "angel innocent good", Category::Smileys),
    e("🙂", "Slightly smiling face", "smile ok subtle", Category::Smileys),
    e("😉", "Winking face", "wink flirt joke", Category::Smileys),
    e("😍", "Smiling face with heart-eyes", "love adore crush", Category::Smileys),
    e("🥰", "Smiling face with hearts", "love affection warm", Category::Smileys),
    e("😘", "Face blowing a kiss", "kiss love", Category::Smileys),
    e("😋", "Face savoring food", "yum delicious tasty", Category::Smileys),
    e("😎", "Smiling face with sunglasses", "cool shades awesome", Category::Smileys),
    e("🤩", "Star-struck", "wow amazed star", Category::Smileys),
    e("🥳", "Partying face", "party celebrate birthday", Category::Smileys),
    e("🤔", "Thinking face", "hmm think ponder wonder", Category::Smileys),
    e("🤨", "Face with raised eyebrow", "skeptical doubt sus", Category::Smileys),
    e("😐", "Neutral face", "meh blank flat", Category::Smileys),
    e("🙄", "Face with rolling eyes", "eyeroll annoyed sigh", Category::Smileys),
    e("😮", "Face with open mouth", "surprised wow gasp", Category::Smileys),
    e("😲", "Astonished face", "shocked amazed", Category::Smileys),
    e("😳", "Flushed face", "embarrassed shy blush", Category::Smileys),
    e("😢", "Crying face", "sad tear cry", Category::Smileys),
    e("😭", "Loudly crying face", "sob sad bawling", Category::Smileys),
    e("😤", "Face with steam from nose", "triumph hmph mad", Category::Smileys),
    e("😡", "Enraged face", "angry mad furious", Category::Smileys),
    e("🤯", "Exploding head", "mindblown shocked", Category::Smileys),
    e("😴", "Sleeping face", "sleep tired zzz nap", Category::Smileys),
    e("🤓", "Nerd face", "geek glasses smart", Category::Smileys),
    e("🫠", "Melting face", "melt awkward heat", Category::Smileys),
    e("❤️", "Red heart", "love like favorite", Category::Smileys),
    e("🧡", "Orange heart", "love warm", Category::Smileys),
    e("💛", "Yellow heart", "love friendship", Category::Smileys),
    e("💚", "Green heart", "love nature", Category::Smileys),
    e("💙", "Blue heart", "love trust", Category::Smileys),
    e("💜", "Purple heart", "love", Category::Smileys),
    e("🖤", "Black heart", "love dark", Category::Smileys),
    e("🤍", "White heart", "love pure", Category::Smileys),
    e("💔", "Broken heart", "sad heartbreak", Category::Smileys),
    e("🔥", "Fire", "hot lit flame burn", Category::Smileys),
    e("✨", "Sparkles", "magic shiny stars new", Category::Smileys),
    e("💯", "Hundred points", "100 perfect score", Category::Smileys),
    // People & Gestures (toneable!)
    t("👍", "Thumbs up", "yes ok approve good like +1", Category::People),
    t("👎", "Thumbs down", "no bad reject -1", Category::People),
    t("👋", "Waving hand", "hello hi bye wave", Category::People),
    t("👏", "Clapping hands", "applause bravo congrats", Category::People),
    t("🙌", "Raising hands", "hooray celebrate praise", Category::People),
    t("🙏", "Folded hands", "please thanks pray namaste", Category::People),
    t("🤝", "Handshake", "deal agree partner", Category::People),
    t("👌", "OK hand", "ok perfect nice", Category::People),
    t("✌️", "Victory hand", "peace two", Category::People),
    t("🤞", "Crossed fingers", "luck hope wish", Category::People),
    t("🤙", "Call me hand", "shaka hang loose", Category::People),
    t("💪", "Flexed biceps", "strong muscle workout power", Category::People),
    t("👉", "Backhand index pointing right", "point right next", Category::People),
    t("👈", "Backhand index pointing left", "point left back", Category::People),
    t("👆", "Backhand index pointing up", "point up above", Category::People),
    t("👇", "Backhand index pointing down", "point down below", Category::People),
    t("✋", "Raised hand", "stop high five", Category::People),
    t("🫡", "Saluting face", "salute respect yes sir", Category::People),
    t("🫶", "Heart hands", "love thanks care", Category::People),
    t("✍️", "Writing hand", "write note sign pen", Category::People),
    // Animals & Nature
    e("🐶", "Dog face", "puppy pet dog", Category::Nature),
    e("🐱", "Cat face", "kitty pet cat", Category::Nature),
    e("🦊", "Fox", "animal fox clever", Category::Nature),
    e("🐻", "Bear", "animal bear", Category::Nature),
    e("🐧", "Penguin", "linux arch bird penguin", Category::Nature),
    e("🦀", "Crab", "rust ferris crab", Category::Nature),
    e("🦋", "Butterfly", "insect nature", Category::Nature),
    e("🌸", "Cherry blossom", "flower pink spring rose", Category::Nature),
    e("🌹", "Rose", "flower rose gold love", Category::Nature),
    e("🌿", "Herb", "leaf plant green", Category::Nature),
    e("🌲", "Evergreen tree", "forest pine nature", Category::Nature),
    e("☀️", "Sun", "sunny bright light day", Category::Nature),
    e("🌙", "Crescent moon", "night dark sleep", Category::Nature),
    e("⭐", "Star", "favorite rating night", Category::Nature),
    e("🌈", "Rainbow", "colors pride sky", Category::Nature),
    e("⚡", "High voltage", "lightning fast power zap", Category::Nature),
    e("❄️", "Snowflake", "cold winter ice freeze", Category::Nature),
    e("🌊", "Water wave", "ocean sea surf", Category::Nature),
    // Food & Drink
    e("☕", "Hot beverage", "coffee tea cafe mug", Category::Food),
    e("🍵", "Teacup without handle", "tea matcha green", Category::Food),
    e("🍺", "Beer mug", "drink cheers pub", Category::Food),
    e("🍷", "Wine glass", "drink red wine", Category::Food),
    e("🍕", "Pizza", "food slice dinner", Category::Food),
    e("🍔", "Hamburger", "burger food lunch", Category::Food),
    e("🌮", "Taco", "mexican food", Category::Food),
    e("🍣", "Sushi", "japanese food", Category::Food),
    e("🍜", "Steaming bowl", "ramen noodles soup", Category::Food),
    e("🍩", "Doughnut", "donut sweet dessert", Category::Food),
    e("🎂", "Birthday cake", "cake party dessert", Category::Food),
    e("🍎", "Red apple", "fruit apple", Category::Food),
    e("🥑", "Avocado", "fruit guac green", Category::Food),
    e("🌶️", "Hot pepper", "spicy chili", Category::Food),
    // Objects & Activities
    e("🚀", "Rocket", "launch ship deploy fast space", Category::Objects),
    e("🎉", "Party popper", "tada celebrate hooray", Category::Objects),
    e("💡", "Light bulb", "idea tip bright", Category::Objects),
    e("📌", "Pushpin", "pin bookmark save", Category::Objects),
    e("📎", "Paperclip", "attach file clip", Category::Objects),
    e("📁", "File folder", "folder directory files", Category::Objects),
    e("📝", "Memo", "note write document edit", Category::Objects),
    e("📅", "Calendar", "date schedule event", Category::Objects),
    e("⏰", "Alarm clock", "time timer alarm", Category::Objects),
    e("🔍", "Magnifying glass tilted left", "search find zoom", Category::Objects),
    e("🔒", "Locked", "lock security private password", Category::Objects),
    e("🔓", "Unlocked", "unlock open security", Category::Objects),
    e("🔑", "Key", "key password secret auth", Category::Objects),
    e("⚙️", "Gear", "settings config preferences", Category::Objects),
    e("🛠️", "Hammer and wrench", "tools build fix repair", Category::Objects),
    e("💻", "Laptop", "computer code dev macbook", Category::Objects),
    e("🖥️", "Desktop computer", "monitor screen display", Category::Objects),
    e("⌨️", "Keyboard", "type keys input", Category::Objects),
    e("🎧", "Headphone", "audio music sound", Category::Objects),
    e("📷", "Camera", "photo screenshot picture", Category::Objects),
    e("🎨", "Artist palette", "theme color paint design", Category::Objects),
    e("🎵", "Musical note", "music song audio", Category::Objects),
    e("🏆", "Trophy", "win award prize first", Category::Objects),
    e("🐛", "Bug", "defect issue debug", Category::Objects),
    e("✅", "Check mark button", "done pass ok yes green", Category::Objects),
    e("❌", "Cross mark", "no fail error delete", Category::Objects),
    e("⚠️", "Warning", "alert caution danger", Category::Objects),
    e("ℹ️", "Information", "info help about", Category::Objects),
    // Symbols, Math, Arrows, Currency & Keys
    e("→", "Rightwards arrow", "arrow right next to", Category::Symbols),
    e("←", "Leftwards arrow", "arrow left back from", Category::Symbols),
    e("↑", "Upwards arrow", "arrow up", Category::Symbols),
    e("↓", "Downwards arrow", "arrow down", Category::Symbols),
    e("↔", "Left right arrow", "arrow both sync", Category::Symbols),
    e("⇒", "Rightwards double arrow", "implies arrow fat", Category::Symbols),
    e("↵", "Downwards arrow with corner leftwards", "return enter newline", Category::Symbols),
    e("⌘", "Place of interest sign", "command cmd super mac apple", Category::Symbols),
    e("⌥", "Option key", "alt option mac", Category::Symbols),
    e("⇧", "Upwards white arrow", "shift key", Category::Symbols),
    e("⌃", "Up arrowhead", "control ctrl key", Category::Symbols),
    e("±", "Plus-minus sign", "math plus minus approx", Category::Symbols),
    e("×", "Multiplication sign", "math times multiply cross", Category::Symbols),
    e("÷", "Division sign", "math divide", Category::Symbols),
    e("≠", "Not equal to", "math neq unequal", Category::Symbols),
    e("≈", "Almost equal to", "math approx about", Category::Symbols),
    e("≤", "Less-than or equal to", "math leq", Category::Symbols),
    e("≥", "Greater-than or equal to", "math geq", Category::Symbols),
    e("∞", "Infinity", "math infinite forever", Category::Symbols),
    e("√", "Square root", "math sqrt radical", Category::Symbols),
    e("∑", "N-ary summation", "math sum sigma", Category::Symbols),
    e("π", "Greek small letter pi", "math pi 3.14", Category::Symbols),
    e("Δ", "Greek capital letter delta", "math delta diff change", Category::Symbols),
    e("µ", "Micro sign", "math micro mu", Category::Symbols),
    e("°", "Degree sign", "temperature angle deg", Category::Symbols),
    e("€", "Euro sign", "currency money eur", Category::Symbols),
    e("£", "Pound sign", "currency money gbp", Category::Symbols),
    e("¥", "Yen sign", "currency money jpy cny", Category::Symbols),
    e("₹", "Indian rupee sign", "currency money inr", Category::Symbols),
    e("¢", "Cent sign", "currency money cent", Category::Symbols),
    e("₿", "Bitcoin sign", "currency crypto btc", Category::Symbols),
    e("—", "Em dash", "dash punctuation long", Category::Symbols),
    e("–", "En dash", "dash punctuation range", Category::Symbols),
    e("…", "Horizontal ellipsis", "dots ellipsis", Category::Symbols),
    e("•", "Bullet", "dot bullet list", Category::Symbols),
    e("©", "Copyright sign", "copyright legal", Category::Symbols),
    e("®", "Registered sign", "registered trademark", Category::Symbols),
    e("™", "Trade mark sign", "tm trademark", Category::Symbols),
    e("§", "Section sign", "section legal", Category::Symbols),
    e("✓", "Check mark", "tick yes ok check", Category::Symbols),
    e("✗", "Ballot X", "cross no x", Category::Symbols),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_keywords_and_symbols() {
        let arrows = search("arrow right", Category::Smileys);
        assert!(arrows.iter().any(|e| e.glyph == "→"), "multi-token query finds → across categories");
        let pi = search("pi", Category::Smileys);
        assert!(pi.iter().any(|e| e.glyph == "π"), "query finds math symbol π");
        let rust = search("ferris", Category::Smileys);
        assert!(rust.iter().any(|e| e.glyph == "🦀"), "keyword search finds crab");
    }

    #[test]
    fn skin_tone_applies_only_to_toneable_emoji() {
        let thumb = find_by_glyph("👍").unwrap();
        let rendered = render_glyph(thumb, SkinTone::Medium);
        assert_eq!(rendered, "👍\u{1F3FD}");
        assert_eq!(find_by_glyph(&rendered).map(|e| e.name), Some("Thumbs up"));

        // Variation selector FE0F is stripped before modifier per UTS #51.
        let peace = find_by_glyph("✌️").unwrap();
        assert_eq!(render_glyph(peace, SkinTone::Light), "\u{270C}\u{1F3FB}");

        // Non-toneable emoji/symbols stay completely untouched.
        let rocket = find_by_glyph("🚀").unwrap();
        assert_eq!(render_glyph(rocket, SkinTone::Dark), "🚀");
    }

    #[test]
    fn recent_store_deduplicates_persists_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = RecentStore::load(dir.path());
        for i in 0..(MAX_RECENT + 5) {
            store.record(&format!("g{i}"));
        }
        assert_eq!(store.items().len(), MAX_RECENT);
        store.record("g10");
        assert_eq!(store.items()[0], "g10");
        assert_eq!(store.items().iter().filter(|g| *g == "g10").count(), 1);

        let reloaded = RecentStore::load(dir.path());
        assert_eq!(reloaded.items(), store.items());
    }
}
