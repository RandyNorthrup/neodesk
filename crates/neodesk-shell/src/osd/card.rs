//! The card: rose gold glass in the top-right corner, shown for a moment after each key press
//! (`neodesk.osd.card.window`).
//!
//! The flyouts' glass with all four corners rounded: an icon, a title with the value at its right, a detail line
//! (the output's name, the artist and player) and a bar for levels. It sits on the overlay layer 12 px from the top
//! and right edges (under the bar, whose reserved space pushes it down), takes no keyboard and lets clicks through
//! to what is under it. Each press shows the new state and keeps the card up for [`VISIBLE`] after the last one.
//!
//! A media card follows its player: after play/pause or next/previous it updates when the player reports its new
//! state or track. A volume card follows the output while it is up, so it always ends on what PipeWire has.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_services::audio::{self, Audio, Device, Level};
use neodesk_services::players::{MediaState, PlayerError, Players};
use neodesk_services::theming;
use serde_json::{Map, Value, json};

use super::actions::{self, Lights};
use super::cards::{self, Card};
use crate::ui::layer;

const NAMESPACE: &str = "neodesk-osd";
/// How long a card stays up after the last key press.
pub const VISIBLE: Duration = Duration::from_millis(1600);
/// From the top (under the bar, whose exclusive zone pushes the card down) and right edges.
pub const MARGIN: i32 = 12;
/// The card's width.
pub const WIDTH: i32 = 320;
const BAR_MARGIN_TOP: i32 = 8;
const HEADING_SPACING: i32 = 10;
const OFF: &str = "off"; // the CSS class of a dimmed icon and bar
const CSS: &str = concat!(
    "
window.osd { background: transparent; }
window.osd .panel { ",
    neodesk_services::panel_glass!(),
    " }
/* The flyout glass, but floating: all four corners rounded and a top border. */
window.osd .panel.osd-card { border-top: 1px solid rgba(224, 191, 184, 0.32); border-radius: 20px; padding: 14px 18px; }
window.osd .osd-icon { color: #b76e79; -gtk-icon-size: 28px; margin-right: 14px; }
window.osd .osd-icon.off { color: rgba(224, 191, 184, 0.45); }
window.osd .osd-title { font-weight: bold; font-size: 11pt; color: #f0d4cf; }
window.osd .osd-value { font-size: 10pt; color: rgba(224, 191, 184, 0.75); font-feature-settings: \"tnum\"; }
window.osd .osd-detail { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.osd progressbar trough { background: rgba(224, 191, 184, 0.18); min-height: 6px; border-radius: 3px;
                                border: none; }
window.osd progressbar progress { background: linear-gradient(90deg, #b76e79, #e0bfb8); min-height: 6px;
                                  border-radius: 3px; border: none; margin: 0; min-width: 0; }
window.osd progressbar.off progress { background: rgba(224, 191, 184, 0.35); }
"
);

fn label(css_class: &str, xalign: f32, ellipsize: bool) -> gtk::Label {
    let label = gtk::Label::builder().xalign(xalign).build();
    if ellipsize {
        // takes the room left over, cut short with an ellipsis rather than widening the card
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(1);
    }
    label.add_css_class(css_class);
    label
}

/// The player a media card follows: its name, its bus owner and the key just pressed.
#[derive(Clone)]
struct Followed {
    name: String,
    owner: Option<String>,
    key: Option<String>,
}

struct Inner {
    lights: Lights,
    players: Players<gio::DBusConnection>,
    output: RefCell<Option<Rc<Audio>>>,
    following: RefCell<Option<gio::SignalSubscription>>,
    /// What is on screen (None: hidden).
    card: RefCell<Option<Card>>,
    /// (player, its owner, key) of a media card.
    media: RefCell<Option<Followed>>,
    hide: RefCell<Option<glib::SourceId>>,
    /// The looks [`Osd::prepare`] has still to draw.
    rehearsal: RefCell<Vec<Card>>,
    window: gtk::Window,
    icon: gtk::Image,
    title: gtk::Label,
    value: gtk::Label,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
}

/// The card, and the requests that change something and show it.
#[derive(Clone)]
pub struct Osd {
    inner: Rc<Inner>,
}

impl Osd {
    /// Build the card (hidden) and start following the sound output and the players.
    #[must_use]
    pub fn new(display: &gtk::gdk::Display, lights: Lights, session: gio::DBusConnection) -> Self {
        theming::install(display, "osd", CSS, theming::APPLICATION); // the prototype's rose gold, in the theme
        let icon = gtk::Image::new();
        icon.add_css_class("osd-icon");
        let title = label("osd-title", 0.0, true);
        title.set_hexpand(true);
        let value = label("osd-value", 1.0, false);
        let detail = label("osd-detail", 0.0, true);
        let bar = gtk::ProgressBar::builder().margin_top(BAR_MARGIN_TOP).build();
        let heading = gtk::Box::builder().spacing(HEADING_SPACING).build();
        heading.append(&title);
        heading.append(&value);
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        text.append(&heading);
        text.append(&detail);
        text.append(&bar);
        let panel = gtk::Box::builder().width_request(WIDTH).build();
        panel.add_css_class("panel");
        panel.add_css_class("osd-card");
        panel.append(&icon);
        panel.append(&text);
        let window = gtk::Window::builder().child(&panel).build();
        window.add_css_class("osd");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Top, Edge::Right], &[(Edge::Top, MARGIN), (Edge::Right, MARGIN)]);
        window.connect_realize(|window| {
            if let Some(surface) = window.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create())); // clicks go through to what is under it
            }
        });
        WidgetExt::realize(&window); // built once now, so the first key press does not pay for it
        let osd = Self {
            inner: Rc::new(Inner {
                lights,
                players: Players::new(session),
                output: RefCell::new(None),
                following: RefCell::new(None),
                card: RefCell::new(None),
                media: RefCell::new(None),
                hide: RefCell::new(None),
                rehearsal: RefCell::new(Vec::new()),
                window,
                icon,
                title,
                value,
                detail,
                bar,
            }),
        };
        let weak = Rc::downgrade(&osd.inner);
        let output = Audio::new(Rc::new(move || Self::with(&weak, Self::sound_changed)));
        osd.inner.output.replace(Some(output));
        let weak = Rc::downgrade(&osd.inner);
        let following = osd.inner.players.follow(move |sender| Self::with(&weak, |osd| osd.player_changed(sender)));
        osd.inner.following.replace(Some(following));
        osd
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// IPC: make a key's change and show the card (`{"action": ...}`, one of [`actions::ACTIONS`]).
    ///
    /// # Errors
    /// The action is unknown, or its change could not be made.
    pub fn request(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let action = match args.get("action") {
            Some(Value::String(action)) if actions::ACTIONS.contains(&action.as_str()) => action.clone(),
            other => {
                let shown = other.map_or_else(|| "None".to_owned(), neodesk_core::pyrepr::json);
                return Err(format!("unknown action {shown} ({})", actions::ACTIONS.join(", ")));
            }
        };
        self.handle(&action)?;
        Ok(json!({"card": self.inner.card.borrow().as_ref().map(|c| c.kind.clone())}))
    }

    fn output(&self) -> Option<Rc<Audio>> {
        self.inner.output.borrow().clone()
    }

    /// Make the change of `action` and show the result.
    ///
    /// # Errors
    /// The light cannot be changed, or the players could not be listed.
    pub fn handle(&self, action: &str) -> Result<(), String> {
        let lights = &self.inner.lights;
        if let Some(steps) = actions::step_of(&actions::LIGHT_KEYS, action) {
            self.show(&cards::brightness_card(lights.screen.step(steps).map_err(|e| e.to_string())?));
        } else if let Some(steps) = actions::step_of(&actions::KEYBOARD_KEYS, action) {
            self.show(&cards::keyboard_card(lights.keyboard.step(steps).map_err(|e| e.to_string())?));
        } else if actions::VOLUME_KEYS.contains(&action) {
            let changed = self.output().and_then(|output| actions::change_volume(&output, action, None));
            self.show(&changed.map_or_else(cards::no_output_card, |(device, level)| volume_card(&device, level)));
        } else if let Some(key) = actions::media_of(action) {
            let (name, before) = self.inner.players.control(key).map_err(|e: PlayerError| e.to_string())?;
            self.show_media(name.as_deref(), Some(key), before.as_deref());
        } else if action == "show-brightness" {
            self.show(&cards::brightness_card(lights.screen.percent().map_err(|e| e.to_string())?));
        } else if action == "show-kbd" {
            self.show(&cards::keyboard_card(lights.keyboard.percent().map_err(|e| e.to_string())?));
        } else if action == "show-volume" {
            self.show(&self.current_volume_card());
        } else {
            let current = self.inner.players.current().map_err(|e| e.to_string())?;
            self.show_media(current.as_deref(), None, None);
        }
        Ok(())
    }

    fn current_volume_card(&self) -> Card {
        let Some(output) = self.output() else { return cards::no_output_card() };
        let Some(device) = output.default(audio::SINK) else { return cards::no_output_card() };
        output.level(device.id).map_or_else(cards::no_output_card, |level| volume_card(&device, level))
    }

    /// The card of player `name` after `key` (None: no player).
    fn show_media(&self, name: Option<&str>, key: Option<&str>, before: Option<&str>) {
        let Some(name) = name else {
            self.inner.media.replace(None);
            self.show(&cards::media_card(None, None));
            return;
        };
        let state = cards::expected(&self.inner.players.state(name), key, before);
        let owner = self.inner.players.owner(name);
        self.inner.media.replace(Some(Followed { name: name.to_owned(), owner, key: key.map(str::to_owned) }));
        self.show(&cards::media_card(Some(&state), key));
    }

    fn player_changed(&self, sender: &str) {
        let media = self.inner.media.borrow().clone();
        let Some(Followed { name, owner, key }) = media else { return };
        if self.inner.card.borrow().is_none() || owner.as_deref() != Some(sender) {
            return;
        }
        let key = key.filter(|k| k != cards::PLAY_PAUSE);
        self.show(&cards::media_card(Some(&self.inner.players.state(&name)), key.as_deref()));
    }

    fn sound_changed(&self) {
        let volume = self.inner.card.borrow().as_ref().is_some_and(|c| c.kind == "volume");
        if volume {
            self.draw(&self.current_volume_card()); // what PipeWire has now; the card's time is not extended
        }
    }

    /// Put `card` on screen and keep it there for [`VISIBLE`] from now.
    fn show(&self, card: &Card) {
        self.draw(card);
        self.inner.window.set_visible(true);
        if let Some(source) = self.inner.hide.borrow_mut().take() {
            source.remove();
        }
        let weak = Rc::downgrade(&self.inner);
        let source = glib::timeout_add_local_once(VISIBLE, move || {
            Self::with(&weak, |osd| {
                osd.inner.hide.replace(None);
                osd.inner.card.replace(None);
                osd.inner.media.replace(None);
                osd.inner.window.set_visible(false);
                if !osd.inner.rehearsal.borrow().is_empty() {
                    osd.rehearse_next(); // the looks a key interrupted
                }
            });
        });
        self.inner.hide.replace(Some(source));
    }

    /// Make the first card of every look cost what a repeated one does: at idle after start, one look per main
    /// loop iteration, never while a card is up (the rest resume when it goes).
    ///
    /// A card's first showing in a process paid for its first uses: Pango loading the glyphs and metrics of the
    /// card's faces (~30 ms before the first frame), the renderer rasterizing glyphs and icons, and the GL
    /// pipelines of each look the renderer had not drawn yet (~25 ms each: the muted card's dimmed icon and grey bar,
    /// a frame that redraws only part of the card). Every look a card can have ([`looks`]) is laid out and drawn
    /// offscreen through the window's renderer as the card's own widgets draw it, at each monitor's scale, whole and
    /// cut by a partial redraw's damage, so those costs are paid here.
    pub fn prepare(&self) {
        self.inner.rehearsal.replace(looks());
        self.rehearse_next();
    }

    fn rehearse_next(&self) {
        let weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_once(move || {
            Self::with(&weak, |osd| {
                if osd.inner.card.borrow().is_some() {
                    return; // a card is up: the rest go on once it has gone
                }
                let Some(card) = osd.inner.rehearsal.borrow_mut().pop() else { return };
                osd.rehearse(&card);
                if !osd.inner.rehearsal.borrow().is_empty() {
                    osd.rehearse_next();
                }
            });
        });
    }

    /// Lay `card` out and draw it offscreen as the window draws it; the card is then left as nothing shown.
    fn rehearse(&self, card: &Card) {
        let inner = &self.inner;
        let Some(panel) = inner.window.child() else { return };
        let Some(renderer) = inner.window.renderer() else { return };
        self.draw(card);
        let (_, natural) = panel.preferred_size(); // every label laid out: Pango's fonts, glyphs and metrics
        panel.allocate(natural.width(), natural.height(), -1, None);
        // The renderer has a pipeline for each way an operation is clipped (not at all, by a rectangle, by rounded
        // corners), and a frame that redraws only what changed clips the card's parts every way: each part is
        // drawn plain, cut straight and cut round, through windows that leave it whole or cut it.
        for clip in [Clip::None, Clip::Straight, Clip::Round] {
            let snapshot = gtk::Snapshot::new();
            for scale in monitor_scales(&WidgetExt::display(&inner.window)) {
                snapshot.save();
                #[allow(clippy::cast_precision_loss)] // a monitor's scale factor
                let factor = scale as f32;
                snapshot.scale(factor, factor);
                draw_widgets(&panel, &panel, &snapshot, scale, clip);
                snapshot.restore();
            }
            let Some(node) = snapshot.to_node() else { continue };
            for view in &damages(&node.bounds()) {
                let _ = renderer.render_texture(&node, view.as_ref());
            }
        }
        inner.card.replace(None); // drawn: the card is again nothing shown
    }

    fn draw(&self, card: &Card) {
        let inner = &self.inner;
        inner.card.replace(Some(card.clone()));
        inner.icon.set_icon_name(Some(&card.icon));
        inner.title.set_text(&card.title);
        inner.value.set_text(&card.value);
        inner.detail.set_text(&card.detail);
        inner.detail.set_visible(!card.detail.is_empty());
        inner.bar.set_visible(card.fraction.is_some());
        inner.bar.set_fraction(card.fraction.unwrap_or(0.0).clamp(0.0, 1.0));
        for widget in [inner.icon.upcast_ref::<gtk::Widget>(), inner.bar.upcast_ref()] {
            if card.dimmed {
                widget.add_css_class(OFF);
            } else {
                widget.remove_css_class(OFF);
            }
        }
    }
}

/// The parts of a drawing of the card a frame may redraw: all of it, its middle clear of the corners, a corner, and a
/// band across it.
fn damages(bounds: &gtk::graphene::Rect) -> [Option<gtk::graphene::Rect>; 4] {
    let (x, y, width, height) = (bounds.x(), bounds.y(), bounds.width(), bounds.height());
    [
        None,
        Some(gtk::graphene::Rect::new(x + width * 0.3, y + height * 0.3, width * 0.4, height * 0.4)),
        Some(gtk::graphene::Rect::new(x, y, width * 0.5, height * 0.5)),
        Some(gtk::graphene::Rect::new(x, y + height * 0.35, width, height * 0.3)),
    ]
}

/// Every monitor's integer scale, once each.
fn monitor_scales(display: &gtk::gdk::Display) -> Vec<i32> {
    let monitors = display.monitors();
    let mut found: Vec<i32> = (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|m| m.scale_factor())
        .collect();
    found.sort_unstable();
    found.dedup();
    if found.is_empty() {
        found.push(1);
    }
    found
}

/// How [`draw_widgets`] cuts each part it draws.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clip {
    None,
    Straight,
    Round,
}

/// Draw `widget` and what is inside it into `snapshot`, offset as they sit in `origin`, as their own drawing does:
/// each CSS box's background, shadows and border, the labels' text and the images' symbolic icons in their CSS
/// colours.
///
/// GTK draws a widget only while its window is on screen, and the card's is not until a key; these are GTK's own
/// CSS box and text drawing (deprecated for widgets, which draw themselves) giving the same render nodes offscreen.
#[allow(deprecated)] // gtk_snapshot_render_* and the style context: see above
fn draw_widgets(widget: &gtk::Widget, origin: &gtk::Widget, snapshot: &gtk::Snapshot, scale: i32, clip: Clip) {
    // its own flags: the window is hidden, so none of its widgets counts as visible on screen
    if !widget.get_visible() || !widget.is_child_visible() {
        return;
    }
    let Some(bounds) = widget.compute_bounds(origin) else { return };
    let (x, y) = (f64::from(bounds.x()), f64::from(bounds.y()));
    let (width, height) = (f64::from(bounds.width()), f64::from(bounds.height()));
    let context = widget.style_context();
    #[allow(clippy::cast_possible_truncation)] // a radius in logical pixels
    let radius = (width.min(height) / 2.0) as f32;
    match clip {
        Clip::None => snapshot.push_clip(&bounds), // contains the part: the renderer drops it
        Clip::Straight => snapshot.push_clip(&bounds.inset_r(1.0, 1.0)),
        Clip::Round => snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::from_rect(bounds, radius)),
    }
    snapshot.render_background(&context, x, y, width, height);
    snapshot.render_frame(&context, x, y, width, height);
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        snapshot.render_layout(&context, x, y, &label.layout());
    }
    if let Some(image) = widget.downcast_ref::<gtk::Image>()
        && let Some(name) = image.icon_name()
    {
        #[allow(clippy::cast_possible_truncation)] // an icon's size in logical pixels
        let size = width.min(height) as i32;
        let icon = gtk::IconTheme::for_display(&widget.display()).lookup_icon(
            &name,
            &[],
            size,
            scale,
            widget.direction(),
            gtk::IconLookupFlags::empty(),
        );
        let colour = context.color();
        snapshot.save();
        #[allow(clippy::cast_possible_truncation)] // positions in logical pixels
        snapshot.translate(&gtk::graphene::Point::new(x as f32, y as f32));
        icon.snapshot_symbolic(snapshot, width, height, &[colour, colour, colour, colour]);
        snapshot.restore();
    }
    snapshot.pop();
    let mut child = widget.first_child();
    while let Some(inside) = child {
        draw_widgets(&inside, origin, snapshot, scale, clip);
        child = inside.next_sibling();
    }
}

/// How a card looks, apart from its words: what [`looks`] tells cards apart by.
#[derive(PartialEq)]
struct Look {
    icon: String,
    dimmed: bool,
    bar: Option<u8>, // None: no bar; 0 empty, 1 part filled, 2 full
    detail: bool,
    value: bool,
}

fn look_of(card: &Card) -> Look {
    Look {
        icon: card.icon.clone(),
        dimmed: card.dimmed,
        bar: card.fraction.map(|f| {
            if f <= 0.0 {
                0
            } else if f >= 1.0 {
                2
            } else {
                1
            }
        }),
        detail: !card.detail.is_empty(),
        value: !card.value.is_empty(),
    }
}

/// Every look a card can have, from the card functions over their inputs (each once), then one card that holds
/// every character a level shows.
fn looks() -> Vec<Card> {
    const PERCENTS: [i64; 6] = [0, 1, 20, 50, 90, 100];
    let mut all: Vec<Card> = Vec::new();
    for percent in PERCENTS {
        all.push(cards::brightness_card(percent));
        all.push(cards::keyboard_card(percent));
        for muted in [false, true] {
            for device in ["", "Output"] {
                all.push(cards::volume_card(percent, muted, device));
            }
        }
    }
    all.push(cards::no_output_card());
    all.push(cards::media_card(None, None));
    for status in [neodesk_services::players::PLAYING, "Paused", neodesk_services::players::STOPPED, ""] {
        for (title, artist, player) in [("Title", "Artist", "Player"), ("", "", "Player"), ("Title", "", "")] {
            let state = MediaState {
                status: status.to_owned(),
                title: title.to_owned(),
                artist: artist.to_owned(),
                player: player.to_owned(),
            };
            for key in [None, Some(cards::NEXT), Some(cards::PREVIOUS), Some(cards::PLAY_PAUSE)] {
                all.push(cards::media_card(Some(&state), key));
            }
        }
    }
    let mut distinct: Vec<Card> = Vec::new();
    for card in all {
        if !distinct.iter().any(|seen| look_of(seen) == look_of(&card)) {
            distinct.push(card);
        }
    }
    distinct.push(cards::volume_card(1_234_567_890, false, "Off Muted")); // every digit
    distinct
}

fn volume_card(device: &Device, level: Level) -> Card {
    cards::volume_card(audio::percent_of(level.volume), level.muted, &audio::describe(device).1)
}
