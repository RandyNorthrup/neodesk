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
const ICON_SIZE: i32 = 28; // the icon's -gtk-icon-size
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
            });
        });
        self.inner.hide.replace(Some(source));
    }

    /// Make the first card cost what every later one does (at idle after start; nothing is shown).
    ///
    /// The first opening spent about 30 ms before its frame and 6 ms more in it on the card's text and icons being
    /// used for the first time: Pango loading the glyphs of its three faces and their metrics (the ellipsized
    /// labels need them), and the renderer rasterizing those glyphs and the icons. And the first frame that redrew
    /// only part of the card (the fifth, under repeated keys) spent 25 ms more compiling the renderer's pipeline for
    /// its gradients as such a frame draws them. Every kind of card is laid out here, its text and icon drawn
    /// offscreen through the window's renderer at each monitor's scale, and the card's gradients drawn whole and
    /// cut as a partial redraw cuts them, so the fonts, glyph caches, icon textures and pipelines are ready; the
    /// card is then left as nothing shown.
    pub fn prepare(&self) {
        let inner = &self.inner;
        if inner.card.borrow().is_some() {
            return; // a key came first: it paid for this already
        }
        let display = WidgetExt::display(&inner.window);
        let scales: Vec<i32> = {
            let monitors = display.monitors();
            let mut found: Vec<i32> = (0..monitors.n_items())
                .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
                .map(|m| m.scale_factor())
                .collect();
            found.sort_unstable();
            found.dedup();
            found
        };
        let theme = gtk::IconTheme::for_display(&display);
        let snapshot = gtk::Snapshot::new();
        let colour = gtk::gdk::RGBA::new(1.0, 1.0, 1.0, 1.0);
        for card in rehearsed_cards() {
            self.draw(&card);
            let _ = inner.window.preferred_size(); // lays out every label: Pango's fonts, glyphs and metrics
            for scale in &scales {
                snapshot.save();
                #[allow(clippy::cast_precision_loss)] // a monitor's scale factor
                let factor = *scale as f32;
                snapshot.scale(factor, factor);
                for label in [&inner.title, &inner.value, &inner.detail] {
                    snapshot.append_layout(&label.layout(), &colour);
                }
                let icon = theme.lookup_icon(
                    &card.icon,
                    &[],
                    ICON_SIZE,
                    *scale,
                    gtk::TextDirection::None,
                    gtk::IconLookupFlags::empty(),
                );
                icon.snapshot(&snapshot, f64::from(ICON_SIZE), f64::from(ICON_SIZE));
                snapshot.restore();
            }
        }
        rehearse_gradients(&snapshot);
        if let (Some(renderer), Some(node)) = (inner.window.renderer(), snapshot.to_node()) {
            let _ = renderer.render_texture(&node, None);
            let _ = renderer.render_texture(&node, Some(&damage())); // as a frame redraws only what changed
        }
        inner.card.replace(None);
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

/// A partial redraw's damage over the card: the value and the bar, inside the glass.
fn damage() -> gtk::graphene::Rect {
    gtk::graphene::Rect::new(40.0, 20.0, 200.0, 50.0)
}

/// The card's two gradients, the glass (three stops at 170 degrees) and the bar's fill (two across), inside the
/// card's rounded corners (CSS above); `render_texture` with [`damage`] draws them as a partial redraw does.
fn rehearse_gradients(snapshot: &gtk::Snapshot) {
    const CARD_H: f32 = 77.0; // a card with a detail line and a bar
    const RADIUS: f32 = 20.0;
    const BAR: (f32, f32, f32, f32) = (60.0, 60.0, 200.0, 6.0);
    let stop = |offset: f32, rgb: [u8; 3], alpha: f32| {
        let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
        gtk::gsk::ColorStop::new(offset, gtk::gdk::RGBA::new(r, g, b, alpha))
    };
    let glass = [stop(0.0, [74, 44, 51], 0.62), stop(0.45, [20, 12, 14], 0.58), stop(1.0, [13, 8, 9], 0.66)];
    let fill = [stop(0.0, [183, 110, 121], 1.0), stop(1.0, [224, 191, 184], 1.0)];
    #[allow(clippy::cast_precision_loss)] // the card's width in logical pixels
    let card = gtk::graphene::Rect::new(0.0, 0.0, WIDTH as f32, CARD_H);
    snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::from_rect(card, RADIUS));
    // 170 degrees: down the card, leaning right by tan(10 degrees) of its height, through its centre
    let lean = CARD_H * 10.0_f32.to_radians().tan() / 2.0;
    let middle = card.width() / 2.0;
    snapshot.append_linear_gradient(
        &card,
        &gtk::graphene::Point::new(middle - lean, 0.0),
        &gtk::graphene::Point::new(middle + lean, CARD_H),
        &glass,
    );
    let (x, y, width, height) = BAR;
    let bar = gtk::graphene::Rect::new(x, y, width, height);
    snapshot.append_linear_gradient(
        &bar,
        &gtk::graphene::Point::new(x, y),
        &gtk::graphene::Point::new(x + width, y),
        &fill,
    );
    snapshot.pop();
}

/// One card of each kind and icon, with every character a card shows.
fn rehearsed_cards() -> Vec<Card> {
    let playing = MediaState {
        status: neodesk_services::players::PLAYING.to_owned(),
        title: "Title".to_owned(),
        artist: "Artist".to_owned(),
        player: "Player".to_owned(),
    };
    let paused = MediaState { status: "Paused".to_owned(), ..playing.clone() };
    vec![
        cards::brightness_card(100),
        cards::brightness_card(23_456_789),
        cards::keyboard_card(0),
        cards::keyboard_card(50),
        cards::volume_card(20, false, "Speakers"),
        cards::volume_card(50, false, "Headphones"),
        cards::volume_card(90, false, "Output"),
        cards::volume_card(50, true, "Output"),
        cards::no_output_card(),
        cards::media_card(None, None),
        cards::media_card(Some(&playing), None),
        cards::media_card(Some(&paused), None),
        cards::media_card(Some(&playing), Some(cards::NEXT)),
        cards::media_card(Some(&playing), Some(cards::PREVIOUS)),
        cards::media_card(Some(&MediaState { status: "Stopped".to_owned(), ..playing }), None),
    ]
}

fn volume_card(device: &Device, level: Level) -> Card {
    cards::volume_card(audio::percent_of(level.volume), level.muted, &audio::describe(device).1)
}
