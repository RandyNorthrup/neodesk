// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Curated Unicode emoji & symbol catalog, Fitzpatrick skin-tone composition, keyword search, and MRU recents.

use std::fs;
use std::path::{Path, PathBuf};

/// Maximum number of recently used glyphs remembered on disk.
pub const MAX_RECENT: usize = 36;

/// Category tabs shown in the Emoji & Symbol Keyboard and Picker.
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
    /// Travel, vehicles, places, and landmarks.
    Travel,
    /// Sports, games, music, and celebrations.
    Activities,
    /// Tech, tools, and everyday objects.
    Objects,
    /// Color symbols, math, arrows, currency, and keyboard keys.
    Symbols,
    /// World and specialty flags.
    Flags,
}

impl Category {
    /// All tabs in display order.
    pub const ALL: [Self; 10] = [
        Self::Recent,
        Self::Smileys,
        Self::People,
        Self::Nature,
        Self::Food,
        Self::Travel,
        Self::Activities,
        Self::Objects,
        Self::Symbols,
        Self::Flags,
    ];

    /// Short user-facing Title-Case label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Smileys => "Smileys",
            Self::People => "People",
            Self::Nature => "Nature",
            Self::Food => "Food",
            Self::Travel => "Travel",
            Self::Activities => "Activities",
            Self::Objects => "Objects",
            Self::Symbols => "Symbols",
            Self::Flags => "Flags",
        }
    }

    /// Representative full-color Unicode emoji icon for the category tab.
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Recent => "🕘",
            Self::Smileys => "😀",
            Self::People => "👋",
            Self::Nature => "🐾",
            Self::Food => "🍔",
            Self::Travel => "✈️",
            Self::Activities => "⚽",
            Self::Objects => "💡",
            Self::Symbols => "✨",
            Self::Flags => "🏁",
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
    pub const ALL: [Self; 6] =
        [Self::Default, Self::Light, Self::MediumLight, Self::Medium, Self::MediumDark, Self::Dark];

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
    let stripped: String = glyph.chars().filter(|c| !matches!(*c, '\u{1F3FB}'..='\u{1F3FF}' | '\u{FE0F}')).collect();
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
            .map_or_default(|mut v| {
                v.truncate(MAX_RECENT);
                v
            });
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

/// Built-in comprehensive Unicode emoji & symbol catalog across all 9 categories.
pub const CATALOG: &[GlyphEntry] = &[
    // ── Smileys & Emotion ────────────────────────────────────────────────────
    e("😀", "Grinning Face", "smile happy grin joy", Category::Smileys),
    e("😃", "Grinning Face With Big Eyes", "smile happy joy", Category::Smileys),
    e("😄", "Grinning Face With Smiling Eyes", "smile happy laugh", Category::Smileys),
    e("😁", "Beaming Face", "grin teeth happy", Category::Smileys),
    e("😆", "Grinning Squinting Face", "laugh haha happy", Category::Smileys),
    e("😅", "Grinning Face With Sweat", "phew relief nervous laugh", Category::Smileys),
    e("🤣", "Rolling on the Floor Laughing", "rofl lol laugh", Category::Smileys),
    e("😂", "Face With Tears of Joy", "laugh lol funny cry", Category::Smileys),
    e("🙂", "Slightly Smiling Face", "smile ok subtle", Category::Smileys),
    e("🙃", "Upside-Down Face", "silly sarcastic", Category::Smileys),
    e("🫠", "Melting Face", "melt awkward heat", Category::Smileys),
    e("😉", "Winking Face", "wink flirt joke", Category::Smileys),
    e("😊", "Smiling Face With Smiling Eyes", "blush happy warm", Category::Smileys),
    e("😇", "Smiling Face With Halo", "angel innocent good", Category::Smileys),
    e("🥰", "Smiling Face With Hearts", "love affection warm", Category::Smileys),
    e("😍", "Smiling Face With Heart-Eyes", "love adore crush", Category::Smileys),
    e("🤩", "Star-Struck", "wow amazed star", Category::Smileys),
    e("😘", "Face Blowing a Kiss", "kiss love", Category::Smileys),
    e("😗", "Kissing Face", "kiss love", Category::Smileys),
    e("☺️", "Smiling Face", "warm blush happy", Category::Smileys),
    e("😚", "Kissing Face With Closed Eyes", "kiss love blush", Category::Smileys),
    e("😙", "Kissing Face With Smiling Eyes", "kiss smile", Category::Smileys),
    e("🥲", "Smiling Face With Tear", "grateful proud bittersweet", Category::Smileys),
    e("😋", "Face Savoring Food", "yum delicious tasty", Category::Smileys),
    e("😛", "Face With Tongue", "silly playful", Category::Smileys),
    e("😜", "Winking Face With Tongue", "crazy playful joke", Category::Smileys),
    e("🤪", "Zany Face", "goofy wild silly", Category::Smileys),
    e("😝", "Squinting Face With Tongue", "silly prank", Category::Smileys),
    e("🤑", "Money-Mouth Face", "rich cash dollar", Category::Smileys),
    e("🤗", "Hugging Face", "hug warm welcome", Category::Smileys),
    e("🤭", "Face With Hand Over Mouth", "oops giggle secret", Category::Smileys),
    e("🫢", "Face With Open Eyes and Hand Over Mouth", "gasp shock oops", Category::Smileys),
    e("🤫", "Shushing Face", "quiet shh secret", Category::Smileys),
    e("🤔", "Thinking Face", "hmm think ponder wonder", Category::Smileys),
    e("🫡", "Saluting Face", "salute respect yes sir", Category::Smileys),
    e("🤐", "Zipper-Mouth Face", "secret mute quiet", Category::Smileys),
    e("🤨", "Face With Raised Eyebrow", "skeptical doubt sus", Category::Smileys),
    e("😐", "Neutral Face", "meh blank flat", Category::Smileys),
    e("😑", "Expressionless Face", "blank unimpressed", Category::Smileys),
    e("😶", "Face Without Mouth", "speechless silent", Category::Smileys),
    e("😏", "Smirking Face", "smirk sly smug", Category::Smileys),
    e("😒", "Unamused Face", "annoyed meh bored", Category::Smileys),
    e("🙄", "Face With Rolling Eyes", "eyeroll annoyed sigh", Category::Smileys),
    e("😬", "Grimacing Face", "awkward yikes cringe", Category::Smileys),
    e("😮‍💨", "Face Exhaling", "sigh relief tired", Category::Smileys),
    e("🤥", "Lying Face", "pinocchio lie", Category::Smileys),
    e("😌", "Relieved Face", "calm peace relax", Category::Smileys),
    e("😔", "Pensive Face", "sad thoughtful sorry", Category::Smileys),
    e("😪", "Sleepy Face", "tired sleepy", Category::Smileys),
    e("🤤", "Drooling Face", "hungry yum drool", Category::Smileys),
    e("😴", "Sleeping Face", "sleep tired zzz nap", Category::Smileys),
    e("😷", "Face With Medical Mask", "sick mask covid", Category::Smileys),
    e("🤒", "Face With Thermometer", "sick fever ill", Category::Smileys),
    e("🤕", "Face With Head-Bandage", "hurt injured ouch", Category::Smileys),
    e("🤢", "Nauseated Face", "sick gross green", Category::Smileys),
    e("🤮", "Face Vomiting", "sick gross puke", Category::Smileys),
    e("🤧", "Sneezing Face", "achoo cold allergy", Category::Smileys),
    e("🥵", "Hot Face", "sweat heat summer", Category::Smileys),
    e("🥶", "Cold Face", "freezing winter ice", Category::Smileys),
    e("🥴", "Woozy Face", "dizzy drunk tipsy", Category::Smileys),
    e("😵", "Face With Crossed-Out Eyes", "dizzy knocked out", Category::Smileys),
    e("🤯", "Exploding Head", "mindblown shocked", Category::Smileys),
    e("🤠", "Cowboy Hat Face", "cowboy yeehaw western", Category::Smileys),
    e("🥳", "Partying Face", "party celebrate birthday", Category::Smileys),
    e("🥸", "Disguised Face", "incognito spy glasses", Category::Smileys),
    e("😎", "Smiling Face With Sunglasses", "cool shades awesome", Category::Smileys),
    e("🤓", "Nerd Face", "geek glasses smart", Category::Smileys),
    e("🧐", "Face With Monocle", "inspect curious fancy", Category::Smileys),
    e("😕", "Confused Face", "unsure puzzled", Category::Smileys),
    e("😟", "Worried Face", "anxious concerned", Category::Smileys),
    e("🙁", "Slightly Frowning Face", "sad frown", Category::Smileys),
    e("😮", "Face With Open Mouth", "surprised wow gasp", Category::Smileys),
    e("😯", "Hushed Face", "surprised stunned", Category::Smileys),
    e("😲", "Astonished Face", "shocked amazed", Category::Smileys),
    e("😳", "Flushed Face", "embarrassed shy blush", Category::Smileys),
    e("🥺", "Pleading Face", "puppy eyes please cute", Category::Smileys),
    e("🥹", "Face Holding Back Tears", "touched emotional proud", Category::Smileys),
    e("😦", "Frowning Face With Open Mouth", "shock dismay", Category::Smileys),
    e("😨", "Fearful Face", "scared afraid shock", Category::Smileys),
    e("😰", "Anxious Face With Sweat", "nervous stressed", Category::Smileys),
    e("😢", "Crying Face", "sad tear cry", Category::Smileys),
    e("😭", "Loudly Crying Face", "sob sad bawling", Category::Smileys),
    e("😱", "Face Screaming in Fear", "scream scared horror", Category::Smileys),
    e("😖", "Confounded Face", "frustrated cringe", Category::Smileys),
    e("😞", "Disappointed Face", "sad letdown", Category::Smileys),
    e("😓", "Downcast Face With Sweat", "hard work stressed", Category::Smileys),
    e("😩", "Weary Face", "tired exhausted", Category::Smileys),
    e("😫", "Tired Face", "exhausted drained", Category::Smileys),
    e("🥱", "Yawning Face", "bored sleepy yawn", Category::Smileys),
    e("😤", "Face With Steam From Nose", "triumph hmph mad", Category::Smileys),
    e("😡", "Enraged Face", "angry mad furious", Category::Smileys),
    e("😠", "Angry Face", "mad annoyed", Category::Smileys),
    e("🤬", "Face With Symbols on Mouth", "swearing furious curse", Category::Smileys),
    e("😈", "Smiling Face With Horns", "devil mischievous evil", Category::Smileys),
    e("👿", "Angry Face With Horns", "devil angry imp", Category::Smileys),
    e("💀", "Skull", "dead skeleton lmao", Category::Smileys),
    e("☠️", "Skull and Crossbones", "danger pirate poison", Category::Smileys),
    e("💩", "Pile of Poo", "poop funny", Category::Smileys),
    e("🤡", "Clown Face", "clown silly circus", Category::Smileys),
    e("👻", "Ghost", "spooky halloween boo", Category::Smileys),
    e("👽", "Alien", "ufo space extraterrestrial", Category::Smileys),
    e("🤖", "Robot", "ai bot android tech", Category::Smileys),
    e("❤️", "Red Heart", "love like favorite", Category::Smileys),
    e("🩷", "Pink Heart", "love cute pink", Category::Smileys),
    e("🧡", "Orange Heart", "love warm", Category::Smileys),
    e("💛", "Yellow Heart", "love friendship", Category::Smileys),
    e("💚", "Green Heart", "love nature", Category::Smileys),
    e("🩵", "Light Blue Heart", "love sky blue", Category::Smileys),
    e("💙", "Blue Heart", "love trust", Category::Smileys),
    e("💜", "Purple Heart", "love", Category::Smileys),
    e("🖤", "Black Heart", "love dark", Category::Smileys),
    e("🩶", "Grey Heart", "love silver gray", Category::Smileys),
    e("🤍", "White Heart", "love pure", Category::Smileys),
    e("🤎", "Brown Heart", "love warm earth", Category::Smileys),
    e("💔", "Broken Heart", "sad heartbreak", Category::Smileys),
    e("❤️‍🔥", "Heart on Fire", "passion love fire", Category::Smileys),
    e("💕", "Two Hearts", "love affection", Category::Smileys),
    e("💖", "Sparkling Heart", "love shiny sparkle", Category::Smileys),
    e("💘", "Heart With Arrow", "cupid crush love", Category::Smileys),
    e("💝", "Heart With Ribbon", "gift love valentine", Category::Smileys),
    e("💋", "Kiss Mark", "lips kiss love", Category::Smileys),
    e("💥", "Collision", "boom bang crash", Category::Smileys),
    e("💫", "Dizzy", "star sparkle magic", Category::Smileys),
    e("💦", "Sweat Droplets", "water splash sweat", Category::Smileys),
    e("💤", "Zzz", "sleep nap snore", Category::Smileys),
    e("🔥", "Fire", "hot lit flame burn", Category::Smileys),
    e("✨", "Sparkles", "magic shiny stars new", Category::Smileys),
    e("💯", "Hundred Points", "100 perfect score", Category::Smileys),
    // ── People & Gestures (toneable!) ────────────────────────────────────────
    t("👋", "Waving Hand", "hello hi bye wave", Category::People),
    t("🤚", "Raised Back of Hand", "hand stop", Category::People),
    t("🖐️", "Hand With Fingers Splayed", "five hand stop", Category::People),
    t("✋", "Raised Hand", "stop high five", Category::People),
    t("🖖", "Vulcan Salute", "spock star trek live long", Category::People),
    t("🫱", "Rightwards Hand", "hand reach", Category::People),
    t("🫲", "Leftwards Hand", "hand reach", Category::People),
    t("👌", "OK Hand", "ok perfect nice", Category::People),
    t("🤌", "Pinched Fingers", "italian chef kiss", Category::People),
    t("🤏", "Pinching Hand", "tiny small little bit", Category::People),
    t("✌️", "Victory Hand", "peace two", Category::People),
    t("🤞", "Crossed Fingers", "luck hope wish", Category::People),
    t("🫰", "Hand With Index Finger and Thumb Crossed", "money snap heart", Category::People),
    t("🤟", "Love-You Gesture", "love rock sign", Category::People),
    t("🤘", "Sign of the Horns", "rock metal concert", Category::People),
    t("🤙", "Call Me Hand", "shaka hang loose", Category::People),
    t("👈", "Backhand Index Pointing Left", "point left back", Category::People),
    t("👉", "Backhand Index Pointing Right", "point right next", Category::People),
    t("👆", "Backhand Index Pointing Up", "point up above", Category::People),
    t("👇", "Backhand Index Pointing Down", "point down below", Category::People),
    t("☝️", "Index Pointing Up", "point one idea", Category::People),
    t("🫵", "Index Pointing at the Viewer", "you point", Category::People),
    t("👍", "Thumbs Up", "yes ok approve good like +1", Category::People),
    t("👎", "Thumbs Down", "no bad reject -1", Category::People),
    t("✊", "Raised Fist", "power solidarity fist", Category::People),
    t("👊", "Oncoming Fist", "fist bump punch bro", Category::People),
    t("🤛", "Left-Facing Fist", "fist bump", Category::People),
    t("🤜", "Right-Facing Fist", "fist bump", Category::People),
    t("👏", "Clapping Hands", "applause bravo congrats", Category::People),
    t("🙌", "Raising Hands", "hooray celebrate praise", Category::People),
    t("🫶", "Heart Hands", "love thanks care", Category::People),
    t("👐", "Open Hands", "jazz hands welcome", Category::People),
    t("🤲", "Palms Up Together", "cupped hands offer", Category::People),
    t("🤝", "Handshake", "deal agree partner", Category::People),
    t("🙏", "Folded Hands", "please thanks pray namaste", Category::People),
    t("✍️", "Writing Hand", "write note sign pen", Category::People),
    t("💅", "Nail Polish", "fabulous manicure sass", Category::People),
    t("🤳", "Selfie", "camera phone photo", Category::People),
    t("💪", "Flexed Biceps", "strong muscle workout power", Category::People),
    e("🦾", "Mechanical Arm", "robot bionic strong", Category::People),
    e("🧠", "Brain", "smart think mind idea", Category::People),
    e("👀", "Eyes", "look see watch", Category::People),
    e("👁️", "Eye", "see look watch", Category::People),
    e("👂", "Ear", "listen hear sound", Category::People),
    t("👶", "Baby", "child infant kid", Category::People),
    t("🧒", "Child", "kid young", Category::People),
    t("👦", "Boy", "kid male", Category::People),
    t("👧", "Girl", "kid female", Category::People),
    t("🧑", "Person", "adult human", Category::People),
    t("👨", "Man", "adult male", Category::People),
    t("👩", "Woman", "adult female", Category::People),
    t("🧓", "Older Person", "senior elder", Category::People),
    t("🙋", "Person Raising Hand", "question volunteer hi", Category::People),
    t("🤦", "Person Facepalming", "facepalm doh sigh", Category::People),
    t("🤷", "Person Shrugging", "shrug idk dunno", Category::People),
    t("🙇", "Person Bowing", "sorry thanks respect", Category::People),
    t("💁", "Person Tipping Hand", "help sass info", Category::People),
    t("🙅", "Person Gesturing No", "no stop nope", Category::People),
    t("🙆", "Person Gesturing OK", "ok yes", Category::People),
    t("💃", "Woman Dancing", "dance party salsa", Category::People),
    t("🕺", "Man Dancing", "dance party disco", Category::People),
    t("🏃", "Person Running", "run jog sprint fast", Category::People),
    t("🚶", "Person Walking", "walk stroll", Category::People),
    t("🧘", "Person in Lotus Position", "yoga meditate calm zen", Category::People),
    t("🧑‍💻", "Technologist", "developer coder programmer laptop", Category::People),
    t("🧑‍🎨", "Artist", "painter designer creative", Category::People),
    t("🧑‍🚀", "Astronaut", "space rocket explorer", Category::People),
    t("🧑‍🍳", "Cook", "chef kitchen food", Category::People),
    t("🧑‍🔬", "Scientist", "lab research science", Category::People),
    t("🦸", "Superhero", "hero cape super", Category::People),
    t("🧙", "Mage", "wizard magic spell", Category::People),
    t("🥷", "Ninja", "stealth shadow martial", Category::People),
    // ── Animals & Nature ─────────────────────────────────────────────────────
    e("🐶", "Dog Face", "puppy pet dog", Category::Nature),
    e("🐱", "Cat Face", "kitty pet cat", Category::Nature),
    e("🐭", "Mouse Face", "rodent mouse", Category::Nature),
    e("🐹", "Hamster", "pet rodent cute", Category::Nature),
    e("🐰", "Rabbit Face", "bunny easter cute", Category::Nature),
    e("🦊", "Fox", "animal fox clever", Category::Nature),
    e("🐻", "Bear", "animal bear", Category::Nature),
    e("🐼", "Panda", "bear bamboo cute", Category::Nature),
    e("🐻‍❄️", "Polar Bear", "arctic bear snow", Category::Nature),
    e("🐨", "Koala", "australia cute animal", Category::Nature),
    e("🐯", "Tiger Face", "cat wild tiger", Category::Nature),
    e("🦁", "Lion", "king wild cat", Category::Nature),
    e("🐮", "Cow Face", "farm moo milk", Category::Nature),
    e("🐷", "Pig Face", "farm oink pig", Category::Nature),
    e("🐸", "Frog", "amphibian ribbit green", Category::Nature),
    e("🐵", "Monkey Face", "ape primate cheeky", Category::Nature),
    e("🙈", "See-No-Evil Monkey", "shy oops hide", Category::Nature),
    e("🙉", "Hear-No-Evil Monkey", "ignore ears", Category::Nature),
    e("🙊", "Speak-No-Evil Monkey", "oops secret quiet", Category::Nature),
    e("🐔", "Chicken", "bird farm poultry", Category::Nature),
    e("🐧", "Penguin", "linux arch bird penguin", Category::Nature),
    e("🐦", "Bird", "tweet fly feather", Category::Nature),
    e("🦅", "Eagle", "bird freedom raptor", Category::Nature),
    e("🦆", "Duck", "bird quack rubber", Category::Nature),
    e("🦉", "Owl", "bird night wise", Category::Nature),
    e("🐺", "Wolf", "wild howl pack", Category::Nature),
    e("🐴", "Horse Face", "equestrian pony", Category::Nature),
    e("🦄", "Unicorn", "magic fantasy horse", Category::Nature),
    e("🐝", "Honeybee", "bee buzz honey insect", Category::Nature),
    e("🦋", "Butterfly", "insect nature", Category::Nature),
    e("🐛", "Bug", "defect issue debug caterpillar", Category::Nature),
    e("🐞", "Lady Beetle", "ladybug insect luck", Category::Nature),
    e("🐢", "Turtle", "slow shell reptile", Category::Nature),
    e("🐍", "Snake", "python reptile slither", Category::Nature),
    e("🦖", "T-Rex", "dinosaur jurassic rawr", Category::Nature),
    e("🐙", "Octopus", "ocean sea tentacles", Category::Nature),
    e("🦀", "Crab", "rust ferris crab", Category::Nature),
    e("🐬", "Dolphin", "ocean sea smart", Category::Nature),
    e("🐳", "Spouting Whale", "docker ocean whale", Category::Nature),
    e("🦈", "Shark", "ocean predator fish", Category::Nature),
    e("🐾", "Paw Prints", "pet dog cat tracks", Category::Nature),
    e("🌸", "Cherry Blossom", "flower pink spring rose", Category::Nature),
    e("🌹", "Rose", "flower rose gold love", Category::Nature),
    e("🌺", "Hibiscus", "flower tropical pink", Category::Nature),
    e("🌻", "Sunflower", "flower yellow summer", Category::Nature),
    e("🌷", "Tulip", "flower spring pink", Category::Nature),
    e("💐", "Bouquet", "flowers gift romance", Category::Nature),
    e("🌱", "Seedling", "plant grow sprout", Category::Nature),
    e("🌿", "Herb", "leaf plant green", Category::Nature),
    e("🍀", "Four Leaf Clover", "luck irish green", Category::Nature),
    e("🍁", "Maple Leaf", "autumn fall canada", Category::Nature),
    e("🌲", "Evergreen Tree", "forest pine nature", Category::Nature),
    e("🌳", "Deciduous Tree", "forest park green", Category::Nature),
    e("🌴", "Palm Tree", "tropical beach vacation", Category::Nature),
    e("🌵", "Cactus", "desert plant succulent", Category::Nature),
    e("🍄", "Mushroom", "fungi forest toadstool", Category::Nature),
    e("☀️", "Sun", "sunny bright light day", Category::Nature),
    e("🌤️", "Sun Behind Small Cloud", "partly cloudy weather", Category::Nature),
    e("⛅", "Sun Behind Cloud", "cloudy weather", Category::Nature),
    e("🌧️", "Cloud With Rain", "rain weather storm", Category::Nature),
    e("⛈️", "Cloud With Lightning and Rain", "thunderstorm storm", Category::Nature),
    e("🌈", "Rainbow", "colors pride sky", Category::Nature),
    e("⚡", "High Voltage", "lightning fast power zap", Category::Nature),
    e("❄️", "Snowflake", "cold winter ice freeze", Category::Nature),
    e("☃️", "Snowman", "winter snow cold", Category::Nature),
    e("🌊", "Water Wave", "ocean sea surf", Category::Nature),
    e("🌙", "Crescent Moon", "night dark sleep", Category::Nature),
    e("🌕", "Full Moon", "night lunar bright", Category::Nature),
    e("⭐", "Star", "favorite rating night", Category::Nature),
    e("🌟", "Glowing Star", "shine bright awesome", Category::Nature),
    e("🌠", "Shooting Star", "wish comet night", Category::Nature),
    e("🌍", "Globe Showing Europe-Africa", "earth world planet", Category::Nature),
    e("🌎", "Globe Showing Americas", "earth world planet", Category::Nature),
    // ── Food & Drink ─────────────────────────────────────────────────────────
    e("🍎", "Red Apple", "fruit apple", Category::Food),
    e("🍏", "Green Apple", "fruit apple sour", Category::Food),
    e("🍐", "Pear", "fruit green", Category::Food),
    e("🍊", "Tangerine", "orange citrus fruit", Category::Food),
    e("🍋", "Lemon", "citrus sour yellow", Category::Food),
    e("🍌", "Banana", "fruit yellow potassium", Category::Food),
    e("🍉", "Watermelon", "summer fruit melon", Category::Food),
    e("🍇", "Grapes", "fruit purple wine", Category::Food),
    e("🍓", "Strawberry", "berry fruit red", Category::Food),
    e("🫐", "Blueberries", "berry fruit blue", Category::Food),
    e("🍒", "Cherries", "fruit red cherry", Category::Food),
    e("🍑", "Peach", "fruit summer", Category::Food),
    e("🥭", "Mango", "tropical fruit", Category::Food),
    e("🍍", "Pineapple", "tropical fruit", Category::Food),
    e("🥥", "Coconut", "tropical palm", Category::Food),
    e("🥑", "Avocado", "fruit guac green", Category::Food),
    e("🍅", "Tomato", "vegetable red salad", Category::Food),
    e("🌶️", "Hot Pepper", "spicy chili", Category::Food),
    e("🌽", "Ear of Corn", "corn vegetable cob", Category::Food),
    e("🥕", "Carrot", "vegetable orange", Category::Food),
    e("🥔", "Potato", "vegetable spud", Category::Food),
    e("🥐", "Croissant", "bakery french pastry", Category::Food),
    e("🍞", "Bread", "loaf toast bakery", Category::Food),
    e("🥨", "Pretzel", "snack baked twisted", Category::Food),
    e("🧀", "Cheese Wedge", "dairy cheddar cheese", Category::Food),
    e("🥚", "Egg", "breakfast protein", Category::Food),
    e("🍳", "Cooking", "fried egg pan breakfast", Category::Food),
    e("🥓", "Bacon", "breakfast meat crispy", Category::Food),
    e("🥞", "Pancakes", "breakfast syrup stack", Category::Food),
    e("🧇", "Waffle", "breakfast syrup", Category::Food),
    e("🥩", "Cut of Meat", "steak beef dinner", Category::Food),
    e("🍗", "Poultry Leg", "chicken drumstick", Category::Food),
    e("🍔", "Hamburger", "burger food lunch", Category::Food),
    e("🍟", "French Fries", "fries fast food snack", Category::Food),
    e("🍕", "Pizza", "food slice dinner", Category::Food),
    e("🌭", "Hot Dog", "sausage ballpark snack", Category::Food),
    e("🥪", "Sandwich", "lunch bread deli", Category::Food),
    e("🌮", "Taco", "mexican food", Category::Food),
    e("🌯", "Burrito", "mexican wrap food", Category::Food),
    e("🥗", "Green Salad", "healthy bowl fresh", Category::Food),
    e("🍝", "Spaghetti", "pasta italian dinner", Category::Food),
    e("🍜", "Steaming Bowl", "ramen noodles soup", Category::Food),
    e("🍛", "Curry Rice", "indian japanese spicy", Category::Food),
    e("🍣", "Sushi", "japanese food", Category::Food),
    e("🍱", "Bento Box", "japanese lunch", Category::Food),
    e("🥟", "Dumpling", "gyoza dim sum", Category::Food),
    e("🍿", "Popcorn", "movie cinema snack", Category::Food),
    e("🍦", "Soft Ice Cream", "dessert cone sweet", Category::Food),
    e("🍨", "Ice Cream", "dessert sundae sweet", Category::Food),
    e("🍩", "Doughnut", "donut sweet dessert", Category::Food),
    e("🍪", "Cookie", "biscuit chocolate chip", Category::Food),
    e("🎂", "Birthday Cake", "cake party dessert", Category::Food),
    e("🍰", "Shortcake", "cake slice strawberry", Category::Food),
    e("🧁", "Cupcake", "dessert frosting sweet", Category::Food),
    e("🍫", "Chocolate Bar", "candy sweet cocoa", Category::Food),
    e("🍬", "Candy", "sweet wrapper sugar", Category::Food),
    e("☕", "Hot Beverage", "coffee tea cafe mug", Category::Food),
    e("🍵", "Teacup Without Handle", "tea matcha green", Category::Food),
    e("🧋", "Bubble Tea", "boba milk tea", Category::Food),
    e("🥤", "Cup With Straw", "soda drink cold", Category::Food),
    e("🍺", "Beer Mug", "drink cheers pub", Category::Food),
    e("🍻", "Clinking Beer Mugs", "cheers drinks party", Category::Food),
    e("🥂", "Clinking Glasses", "champagne toast celebrate", Category::Food),
    e("🍷", "Wine Glass", "drink red wine", Category::Food),
    e("🍸", "Cocktail Glass", "martini drink bar", Category::Food),
    e("🍹", "Tropical Drink", "cocktail vacation beach", Category::Food),
    // ── Travel & Places ──────────────────────────────────────────────────────
    e("🚗", "Automobile", "car drive vehicle", Category::Travel),
    e("🚕", "Taxi", "cab car ride", Category::Travel),
    e("🚙", "Sport Utility Vehicle", "suv car roadtrip", Category::Travel),
    e("🚌", "Bus", "transit public bus", Category::Travel),
    e("🏎️", "Racing Car", "fast f1 speed", Category::Travel),
    e("🚓", "Police Car", "cop siren law", Category::Travel),
    e("🚑", "Ambulance", "medical emergency", Category::Travel),
    e("🚒", "Fire Engine", "firetruck emergency", Category::Travel),
    e("🚚", "Delivery Truck", "shipping package cargo", Category::Travel),
    e("🚲", "Bicycle", "bike cycling ride", Category::Travel),
    e("🛵", "Motor Scooter", "vespa moped ride", Category::Travel),
    e("🏍️", "Motorcycle", "bike fast road", Category::Travel),
    e("🚄", "High-Speed Train", "shinkansen rail bullet", Category::Travel),
    e("🚇", "Metro", "subway underground train", Category::Travel),
    e("✈️", "Airplane", "flight travel jet vacation", Category::Travel),
    e("🛫", "Airplane Departure", "takeoff flight travel", Category::Travel),
    e("🛬", "Airplane Arrival", "landing flight travel", Category::Travel),
    e("🚁", "Helicopter", "chopper fly", Category::Travel),
    e("🚀", "Rocket", "launch ship deploy fast space", Category::Travel),
    e("🛸", "Flying Saucer", "ufo alien space", Category::Travel),
    e("⛵", "Sailboat", "sailing sea boat", Category::Travel),
    e("🚢", "Ship", "cruise ocean boat", Category::Travel),
    e("⚓", "Anchor", "nautical port ship", Category::Travel),
    e("⛽", "Fuel Pump", "gas station petrol", Category::Travel),
    e("🚦", "Vertical Traffic Light", "signal road traffic", Category::Travel),
    e("🗺️", "World Map", "geography travel atlas", Category::Travel),
    e("🧭", "Compass", "navigate direction north", Category::Travel),
    e("🧳", "Luggage", "suitcase travel trip", Category::Travel),
    e("🏠", "House", "home residence building", Category::Travel),
    e("🏡", "House With Garden", "home yard suburb", Category::Travel),
    e("🏢", "Office Building", "work corporate city", Category::Travel),
    e("🏥", "Hospital", "medical health clinic", Category::Travel),
    e("🏫", "School", "education campus study", Category::Travel),
    e("🏰", "Castle", "fortress medieval royal", Category::Travel),
    e("🗽", "Statue of Liberty", "new york usa landmark", Category::Travel),
    e("🗼", "Tokyo Tower", "japan landmark", Category::Travel),
    e("🌉", "Bridge at Night", "city skyline golden gate", Category::Travel),
    e("🌆", "Cityscape at Dusk", "sunset urban city", Category::Travel),
    e("🌃", "Night With Stars", "city night skyline", Category::Travel),
    e("🏔️", "Snow-Capped Mountain", "alps peak hike", Category::Travel),
    e("⛰️", "Mountain", "hike peak nature", Category::Travel),
    e("🌋", "Volcano", "lava eruption island", Category::Travel),
    e("🏕️", "Camping", "tent outdoors forest", Category::Travel),
    e("🏖️", "Beach With Umbrella", "vacation sand ocean", Category::Travel),
    e("🏝️", "Desert Island", "tropical paradise palm", Category::Travel),
    e("🌅", "Sunrise", "morning dawn ocean", Category::Travel),
    e("🌄", "Sunrise Over Mountains", "morning hike dawn", Category::Travel),
    // ── Activities & Sports ──────────────────────────────────────────────────
    e("⚽", "Soccer Ball", "football sport goal", Category::Activities),
    e("🏀", "Basketball", "hoops nba sport", Category::Activities),
    e("🏈", "American Football", "nfl sport touchdown", Category::Activities),
    e("⚾", "Baseball", "mlb sport bat", Category::Activities),
    e("🥎", "Softball", "sport ball", Category::Activities),
    e("🎾", "Tennis", "racket court sport", Category::Activities),
    e("🏐", "Volleyball", "beach net sport", Category::Activities),
    e("🏉", "Rugby Football", "sport tackle", Category::Activities),
    e("🎱", "Pool 8 Ball", "billiards game eight", Category::Activities),
    e("🏓", "Ping Pong", "table tennis paddle", Category::Activities),
    e("🏸", "Badminton", "shuttlecock racket", Category::Activities),
    e("🏒", "Ice Hockey", "puck stick nhl", Category::Activities),
    e("⛳", "Flag in Hole", "golf green course", Category::Activities),
    e("🎳", "Bowling", "strike pins alley", Category::Activities),
    e("🥊", "Boxing Glove", "fight sport punch", Category::Activities),
    e("🛹", "Skateboard", "skate park deck", Category::Activities),
    e("🎿", "Skis", "skiing snow winter", Category::Activities),
    e("🏄", "Person Surfing", "wave ocean board", Category::Activities),
    e("🏆", "Trophy", "win award prize first", Category::Activities),
    e("🥇", "1st Place Medal", "gold winner first", Category::Activities),
    e("🥈", "2nd Place Medal", "silver second", Category::Activities),
    e("🥉", "3rd Place Medal", "bronze third", Category::Activities),
    e("🏅", "Sports Medal", "award honor", Category::Activities),
    e("🎖️", "Military Medal", "honor badge", Category::Activities),
    e("🎉", "Party Popper", "tada celebrate hooray", Category::Activities),
    e("🎊", "Confetti Ball", "party celebrate", Category::Activities),
    e("🎈", "Balloon", "birthday party float", Category::Activities),
    e("🎁", "Wrapped Gift", "present birthday holiday", Category::Activities),
    e("🎆", "Fireworks", "celebrate new year july", Category::Activities),
    e("🎇", "Sparkler", "celebrate lights", Category::Activities),
    e("🎄", "Christmas Tree", "holiday winter xmas", Category::Activities),
    e("🎃", "Jack-O-Lantern", "halloween pumpkin", Category::Activities),
    e("🎮", "Video Game", "controller gaming play", Category::Activities),
    e("🕹️", "Joystick", "arcade retro gaming", Category::Activities),
    e("🎲", "Game Die", "dice board game luck", Category::Activities),
    e("♟️", "Chess Pawn", "chess strategy board", Category::Activities),
    e("🧩", "Puzzle Piece", "jigsaw plugin solve", Category::Activities),
    e("🎯", "Bullseye", "target goal dart hit", Category::Activities),
    e("🪄", "Magic Wand", "magic wizard sparkle", Category::Activities),
    e("🎨", "Artist Palette", "theme color paint design", Category::Activities),
    e("🎬", "Clapper Board", "movie film video action", Category::Activities),
    e("🎤", "Microphone", "karaoke sing podcast", Category::Activities),
    e("🎧", "Headphone", "audio music sound", Category::Activities),
    e("🎸", "Guitar", "music rock band", Category::Activities),
    e("🎹", "Musical Keyboard", "piano synth music", Category::Activities),
    e("🥁", "Drum", "beats percussion music", Category::Activities),
    e("🎟️", "Admission Tickets", "concert event pass", Category::Activities),
    // ── Objects & Tech ───────────────────────────────────────────────────────
    e("💻", "Laptop", "computer code dev macbook", Category::Objects),
    e("🖥️", "Desktop Computer", "monitor screen display", Category::Objects),
    e("⌨️", "Keyboard", "type keys input", Category::Objects),
    e("🖱️", "Computer Mouse", "click pointer cursor", Category::Objects),
    e("🖨️", "Printer", "print paper document", Category::Objects),
    e("📱", "Mobile Phone", "smartphone iphone android", Category::Objects),
    e("☎️", "Telephone", "call phone landline", Category::Objects),
    e("⌚", "Watch", "time smartwatch wrist", Category::Objects),
    e("📷", "Camera", "photo screenshot picture", Category::Objects),
    e("📸", "Camera With Flash", "photo snap picture", Category::Objects),
    e("🎥", "Movie Camera", "video record film", Category::Objects),
    e("📺", "Television", "tv screen show", Category::Objects),
    e("📻", "Radio", "broadcast fm audio", Category::Objects),
    e("🔋", "Battery", "power charge energy", Category::Objects),
    e("🔌", "Electric Plug", "power outlet cable", Category::Objects),
    e("💡", "Light Bulb", "idea tip bright", Category::Objects),
    e("🔦", "Flashlight", "torch light beam", Category::Objects),
    e("🕯️", "Candle", "flame cozy light", Category::Objects),
    e("💾", "Floppy Disk", "save storage retro", Category::Objects),
    e("💿", "Optical Disk", "cd dvd media", Category::Objects),
    e("📁", "File Folder", "folder directory files", Category::Objects),
    e("📂", "Open File Folder", "folder directory open", Category::Objects),
    e("📄", "Page Facing Up", "document file paper", Category::Objects),
    e("📝", "Memo", "note write document edit", Category::Objects),
    e("📖", "Open Book", "read study manual", Category::Objects),
    e("📚", "Books", "library study reading", Category::Objects),
    e("📰", "Newspaper", "news article press", Category::Objects),
    e("📅", "Calendar", "date schedule event", Category::Objects),
    e("⏰", "Alarm Clock", "time timer alarm", Category::Objects),
    e("⏱️", "Stopwatch", "timer benchmark speed", Category::Objects),
    e("⏳", "Hourglass Not Done", "waiting loading time", Category::Objects),
    e("📌", "Pushpin", "pin bookmark save", Category::Objects),
    e("📎", "Paperclip", "attach file clip", Category::Objects),
    e("✂️", "Scissors", "cut trim craft", Category::Objects),
    e("✏️", "Pencil", "write draw edit", Category::Objects),
    e("🖊️", "Pen", "write ink sign", Category::Objects),
    e("🔍", "Magnifying Glass Tilted Left", "search find zoom", Category::Objects),
    e("🔎", "Magnifying Glass Tilted Right", "search inspect", Category::Objects),
    e("🔒", "Locked", "lock security private password", Category::Objects),
    e("🔓", "Unlocked", "unlock open security", Category::Objects),
    e("🔑", "Key", "key password secret auth", Category::Objects),
    e("🗝️", "Old Key", "vintage key secret", Category::Objects),
    e("🛡️", "Shield", "security protect firewall", Category::Objects),
    e("⚙️", "Gear", "settings config preferences", Category::Objects),
    e("🔧", "Wrench", "tool fix adjust", Category::Objects),
    e("🔨", "Hammer", "build construct tool", Category::Objects),
    e("🛠️", "Hammer and Wrench", "tools build fix repair", Category::Objects),
    e("🧲", "Magnet", "attract physics snap", Category::Objects),
    e("🧪", "Test Tube", "experiment lab test", Category::Objects),
    e("🧬", "DNA", "genetics science bio", Category::Objects),
    e("🔬", "Microscope", "science lab zoom", Category::Objects),
    e("🔭", "Telescope", "astronomy stars space", Category::Objects),
    e("💊", "Pill", "medicine health pharmacy", Category::Objects),
    e("💰", "Money Bag", "cash dollar rich", Category::Objects),
    e("💵", "Dollar Banknote", "money cash usd", Category::Objects),
    e("💳", "Credit Card", "pay purchase bank", Category::Objects),
    e("💎", "Gem Stone", "diamond jewel luxury", Category::Objects),
    e("📦", "Package", "box parcel delivery", Category::Objects),
    e("✉️", "Envelope", "mail email letter", Category::Objects),
    e("📬", "Open Mailbox With Raised Flag", "inbox mail letter", Category::Objects),
    e("🔔", "Bell", "notification alert ring", Category::Objects),
    e("🔕", "Bell With Slash", "mute dnd silent", Category::Objects),
    e("📢", "Loudspeaker", "announce megaphone news", Category::Objects),
    e("🔊", "Speaker High Volume", "audio loud sound", Category::Objects),
    e("🔇", "Muted Speaker", "audio mute silent", Category::Objects),
    e("🗑️", "Wastebasket", "trash delete bin", Category::Objects),
    // ── Symbols, Color Icons, Math, Arrows & Currency ────────────────────────
    e("✅", "Check Mark Button", "done pass ok yes green", Category::Symbols),
    e("❌", "Cross Mark", "no fail error delete", Category::Symbols),
    e("⚠️", "Warning", "alert caution danger", Category::Symbols),
    e("❗", "Red Exclamation Mark", "alert important bang", Category::Symbols),
    e("❓", "Red Question Mark", "help question ask", Category::Symbols),
    e("ℹ️", "Information", "info help about", Category::Symbols),
    e("→", "Rightwards Arrow", "arrow right next to", Category::Symbols),
    e("←", "Leftwards Arrow", "arrow left back from", Category::Symbols),
    e("↑", "Upwards Arrow", "arrow up", Category::Symbols),
    e("↓", "Downwards Arrow", "arrow down", Category::Symbols),
    e("↔", "Left Right Arrow", "arrow both sync", Category::Symbols),
    e("⇒", "Rightwards Double Arrow", "implies arrow fat", Category::Symbols),
    e("↵", "Downwards Arrow With Corner Leftwards", "return enter newline", Category::Symbols),
    e("☑️", "Check Box With Check", "done task complete", Category::Symbols),
    e("🚫", "Prohibited", "ban forbidden stop no", Category::Symbols),
    e("⛔", "No Entry", "stop blocked error", Category::Symbols),
    e("‼️", "Double Exclamation Mark", "urgent alert", Category::Symbols),
    e("⁉️", "Exclamation Question Mark", "what surprise interrobang", Category::Symbols),
    e("♻️", "Recycling Symbol", "recycle green reuse", Category::Symbols),
    e("🎵", "Musical Note", "music song audio", Category::Symbols),
    e("🎶", "Musical Notes", "music melody song", Category::Symbols),
    e("🔴", "Red Circle", "dot red record", Category::Symbols),
    e("🟠", "Orange Circle", "dot orange", Category::Symbols),
    e("🟡", "Yellow Circle", "dot yellow", Category::Symbols),
    e("🟢", "Green Circle", "dot green online", Category::Symbols),
    e("🔵", "Blue Circle", "dot blue", Category::Symbols),
    e("🟣", "Purple Circle", "dot purple", Category::Symbols),
    e("⚫", "Black Circle", "dot black", Category::Symbols),
    e("⚪", "White Circle", "dot white", Category::Symbols),
    e("🟥", "Red Square", "square red block", Category::Symbols),
    e("🟩", "Green Square", "square green block", Category::Symbols),
    e("🟦", "Blue Square", "square blue block", Category::Symbols),
    e("🟨", "Yellow Square", "square yellow block", Category::Symbols),
    e("🔶", "Large Orange Diamond", "diamond orange", Category::Symbols),
    e("🔷", "Large Blue Diamond", "diamond blue", Category::Symbols),
    e("➕", "Plus", "add math plus", Category::Symbols),
    e("➖", "Minus", "subtract math minus", Category::Symbols),
    e("✖️", "Multiply", "times math cross", Category::Symbols),
    e("➗", "Divide", "division math", Category::Symbols),
    e("♾️", "Infinity Emoji", "forever endless loop", Category::Symbols),
    e("⌘", "Place of Interest Sign", "command cmd super mac apple", Category::Symbols),
    e("⌥", "Option Key", "alt option mac", Category::Symbols),
    e("⇧", "Upwards White Arrow", "shift key", Category::Symbols),
    e("⌃", "Up Arrowhead", "control ctrl key", Category::Symbols),
    e("±", "Plus-Minus Sign", "math plus minus approx", Category::Symbols),
    e("×", "Multiplication Sign", "math times multiply cross", Category::Symbols),
    e("÷", "Division Sign", "math divide", Category::Symbols),
    e("≠", "Not Equal to", "math neq unequal", Category::Symbols),
    e("≈", "Almost Equal to", "math approx about", Category::Symbols),
    e("≤", "Less-Than or Equal to", "math leq", Category::Symbols),
    e("≥", "Greater-Than or Equal to", "math geq", Category::Symbols),
    e("∞", "Infinity", "math infinite forever", Category::Symbols),
    e("√", "Square Root", "math sqrt radical", Category::Symbols),
    e("∑", "N-Ary Summation", "math sum sigma", Category::Symbols),
    e("π", "Greek Small Letter Pi", "math pi 3.14", Category::Symbols),
    e("Δ", "Greek Capital Letter Delta", "math delta diff change", Category::Symbols),
    e("µ", "Micro Sign", "math micro mu", Category::Symbols),
    e("°", "Degree Sign", "temperature angle deg", Category::Symbols),
    e("€", "Euro Sign", "currency money eur", Category::Symbols),
    e("£", "Pound Sign", "currency money gbp", Category::Symbols),
    e("¥", "Yen Sign", "currency money jpy cny", Category::Symbols),
    e("₹", "Indian Rupee Sign", "currency money inr", Category::Symbols),
    e("¢", "Cent Sign", "currency money cent", Category::Symbols),
    e("₿", "Bitcoin Sign", "currency crypto btc", Category::Symbols),
    e("—", "Em Dash", "dash punctuation long", Category::Symbols),
    e("–", "En Dash", "dash punctuation range", Category::Symbols),
    e("…", "Horizontal Ellipsis", "dots ellipsis", Category::Symbols),
    e("•", "Bullet", "dot bullet list", Category::Symbols),
    e("©", "Copyright Sign", "copyright legal", Category::Symbols),
    e("®", "Registered Sign", "registered trademark", Category::Symbols),
    e("™", "Trade Mark Sign", "tm trademark", Category::Symbols),
    e("§", "Section Sign", "section legal", Category::Symbols),
    e("✓", "Check Mark", "tick yes ok check", Category::Symbols),
    e("✗", "Ballot X", "cross no x", Category::Symbols),
    // ── Flags ────────────────────────────────────────────────────────────────
    e("🏁", "Chequered Flag", "race finish flag", Category::Flags),
    e("🚩", "Triangular Flag", "red flag alert mark", Category::Flags),
    e("🎌", "Crossed Flags", "celebrate japan flags", Category::Flags),
    e("🏴", "Black Flag", "flag black", Category::Flags),
    e("🏳️", "White Flag", "surrender peace flag", Category::Flags),
    e("🏳️‍🌈", "Rainbow Flag", "pride lgbtq flag", Category::Flags),
    e("🏴‍☠️", "Pirate Flag", "jolly roger skull flag", Category::Flags),
    e("🇺🇸", "Flag: United States", "usa america us flag", Category::Flags),
    e("🇨🇦", "Flag: Canada", "canada ca maple flag", Category::Flags),
    e("🇬🇧", "Flag: United Kingdom", "uk britain england flag", Category::Flags),
    e("🇲🇽", "Flag: Mexico", "mexico mx flag", Category::Flags),
    e("🇧🇷", "Flag: Brazil", "brazil br flag", Category::Flags),
    e("🇦🇷", "Flag: Argentina", "argentina ar flag", Category::Flags),
    e("🇫🇷", "Flag: France", "france fr flag", Category::Flags),
    e("🇩🇪", "Flag: Germany", "germany de flag", Category::Flags),
    e("🇮🇹", "Flag: Italy", "italy it flag", Category::Flags),
    e("🇪🇸", "Flag: Spain", "spain es flag", Category::Flags),
    e("🇵🇹", "Flag: Portugal", "portugal pt flag", Category::Flags),
    e("🇳🇱", "Flag: Netherlands", "netherlands nl dutch flag", Category::Flags),
    e("🇧🇪", "Flag: Belgium", "belgium be flag", Category::Flags),
    e("🇨🇭", "Flag: Switzerland", "switzerland ch swiss flag", Category::Flags),
    e("🇦🇹", "Flag: Austria", "austria at flag", Category::Flags),
    e("🇸🇪", "Flag: Sweden", "sweden se flag", Category::Flags),
    e("🇳🇴", "Flag: Norway", "norway no flag", Category::Flags),
    e("🇩🇰", "Flag: Denmark", "denmark dk flag", Category::Flags),
    e("🇫🇮", "Flag: Finland", "finland fi flag", Category::Flags),
    e("🇮🇪", "Flag: Ireland", "ireland ie flag", Category::Flags),
    e("🇵🇱", "Flag: Poland", "poland pl flag", Category::Flags),
    e("🇺🇦", "Flag: Ukraine", "ukraine ua flag", Category::Flags),
    e("🇬🇷", "Flag: Greece", "greece gr flag", Category::Flags),
    e("🇹🇷", "Flag: Turkey", "turkey tr flag", Category::Flags),
    e("🇮🇳", "Flag: India", "india in flag", Category::Flags),
    e("🇯🇵", "Flag: Japan", "japan jp flag", Category::Flags),
    e("🇰🇷", "Flag: South Korea", "korea kr flag", Category::Flags),
    e("🇨🇳", "Flag: China", "china cn flag", Category::Flags),
    e("🇹🇼", "Flag: Taiwan", "taiwan tw flag", Category::Flags),
    e("🇦🇺", "Flag: Australia", "australia au flag", Category::Flags),
    e("🇳🇿", "Flag: New Zealand", "new zealand nz flag", Category::Flags),
    e("🇿🇦", "Flag: South Africa", "south africa za flag", Category::Flags),
    e("🇸🇬", "Flag: Singapore", "singapore sg flag", Category::Flags),
    e("🇪🇺", "Flag: European Union", "eu europe flag", Category::Flags),
    e("🇺🇳", "Flag: United Nations", "un world flag", Category::Flags),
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
        assert_eq!(find_by_glyph(&rendered).map(|e| e.name), Some("Thumbs Up"));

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

    #[test]
    fn catalog_covers_all_standard_categories_with_icons_and_rich_coverage() {
        assert!(CATALOG.len() >= 450, "expected full emoji keyboard catalog, got {}", CATALOG.len());
        for cat in Category::ALL {
            assert!(!cat.icon().is_empty(), "{cat:?} missing category icon");
            if cat != Category::Recent {
                let count = search("", cat).len();
                assert!(count >= 35, "category {cat:?} should have a rich set of emojis, got {count}");
            }
        }
        assert!(search("usa", Category::Smileys).iter().any(|e| e.glyph == "🇺🇸"));
        assert!(search("soccer", Category::Smileys).iter().any(|e| e.glyph == "⚽"));
        assert!(search("airplane", Category::Smileys).iter().any(|e| e.glyph == "✈️"));
    }
}
