// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The media players the media keys control, over MPRIS on the session bus (the interface playerctl uses)
//! (`neodesk.osd.players`).
//!
//! The player chosen is one that is playing; otherwise the one that most recently reported a change (paused, a new
//! track); otherwise the first by name. That keeps the keys on the music just paused, even with a browser tab that
//! also registered as a player. playerctld is a proxy for the other players, not a player, and is never chosen.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::{Variant, VariantTy};

use crate::log;

/// The start of every player's bus name.
pub const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Every player's object.
pub const PATH: &str = "/org/mpris/MediaPlayer2";
/// The player's identity interface.
pub const ROOT: &str = "org.mpris.MediaPlayer2";
/// The playback interface.
pub const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// Proxies for other players, never chosen.
pub const PROXIES: [&str; 1] = ["org.mpris.MediaPlayer2.playerctld"];
/// The bus itself.
pub const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
/// Properties of an object.
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const CALL_TIMEOUT: Duration = Duration::from_millis(1_000);
/// What a playing player reports.
pub const PLAYING: &str = "Playing";
/// What a player reports when nothing plays (also shown when it reports nothing).
pub const STOPPED: &str = "Stopped";
const FOLLOWED: [&str; 2] = ["PlaybackStatus", "Metadata"];

/// There is no player to control, or the session bus could not be asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerError(pub String);

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlayerError {}

/// A player as the media card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaState {
    /// Playing, Paused or Stopped.
    pub status: String,
    /// The track.
    pub title: String,
    /// Its artists, joined with ", ".
    pub artist: String,
    /// The player's name.
    pub player: String,
}

/// What the players are asked through: the session bus, or a scripted one in tests.
pub trait Bus {
    /// Call `method` of `interface` on `name`'s object at `path`.
    ///
    /// # Errors
    /// The call failed (no such name, refused, no answer).
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error>;
}

impl<T: Bus + ?Sized> Bus for &T {
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error> {
        (**self).call(name, path, interface, method, args, reply)
    }
}

impl Bus for gio::DBusConnection {
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // a second, in milliseconds
        let timeout = CALL_TIMEOUT.as_millis() as i32;
        self.call_sync(
            Some(name),
            path,
            interface,
            method,
            args,
            reply,
            gio::DBusCallFlags::NONE,
            timeout,
            gio::Cancellable::NONE,
        )
    }
}

/// A D-Bus error's message as the service wrote it (without GDBus's `GDBus.Error:<name>: ` prefix).
#[must_use]
pub fn plain(error: &glib::Error) -> String {
    let message = error.message();
    match gio::DBusError::remote_error(error) {
        Some(name) => message.strip_prefix(&format!("GDBus.Error:{name}: ")).unwrap_or(message).to_owned(),
        None => message.to_owned(),
    }
}

/// Finds the player the media keys control, controls it and reads its state.
pub struct Players<B: Bus> {
    bus: B,
    /// The unique bus name of the player that last reported a change.
    pub recent: Rc<RefCell<Option<String>>>,
}

impl<B: Bus> Players<B> {
    /// Use `bus` (the session bus).
    pub fn new(bus: B) -> Self {
        Self { bus, recent: Rc::default() }
    }

    /// The bus the players are asked through.
    pub fn bus(&self) -> &B {
        &self.bus
    }

    fn call_bus(&self, method: &str, args: Option<&Variant>, reply: &str) -> Result<Variant, glib::Error> {
        self.bus.call(BUS, BUS_PATH, BUS, method, args, Some(VariantTy::new(reply).unwrap_or(VariantTy::ANY)))
    }

    /// A player's property (None: it does not have it or did not answer).
    fn property(&self, name: &str, interface: &str, prop: &str) -> Option<Variant> {
        let args = (interface, prop).to_variant();
        let reply = VariantTy::new("(v)").ok()?;
        let answer = self.bus.call(name, PATH, PROPERTIES, "Get", Some(&args), Some(reply)).ok()?;
        answer.try_child_value(0)?.as_variant()
    }

    fn property_str(&self, name: &str, interface: &str, prop: &str) -> Option<String> {
        self.property(name, interface, prop).and_then(|v| v.str().map(str::to_owned))
    }

    /// The unique bus name behind a player's well-known name (None: it has gone).
    #[must_use]
    pub fn owner(&self, name: &str) -> Option<String> {
        let answer = self.call_bus("GetNameOwner", Some(&(name,).to_variant()), "(s)").ok()?;
        answer.try_child_value(0)?.str().map(str::to_owned)
    }

    /// Every player on the bus, by name.
    ///
    /// # Errors
    /// The bus did not list its names.
    pub fn names(&self) -> Result<Vec<String>, PlayerError> {
        let answer = self
            .call_bus("ListNames", None, "(as)")
            .map_err(|err| PlayerError(format!("the session bus did not list its players: {}", err.message())))?;
        let mut names: Vec<String> = answer
            .try_child_value(0)
            .and_then(|list| list.get::<Vec<String>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n.starts_with(PREFIX) && !PROXIES.contains(&n.as_str()))
            .collect();
        names.sort();
        Ok(names)
    }

    /// The player the keys control (None: there is none).
    ///
    /// # Errors
    /// The bus did not list its names.
    pub fn current(&self) -> Result<Option<String>, PlayerError> {
        let names = self.names()?;
        if names.is_empty() {
            return Ok(None);
        }
        // Every player is asked (as the reference asks them all), the first playing one chosen.
        let playing: Vec<&String> = names
            .iter()
            .filter(|n| self.property_str(n, PLAYER, "PlaybackStatus").as_deref() == Some(PLAYING))
            .collect();
        if let Some(first) = playing.first() {
            return Ok(Some((*first).clone()));
        }
        let recent = self.recent.borrow().clone();
        let reported: Vec<&String> = match recent {
            Some(recent) => names.iter().filter(|n| self.owner(n).as_deref() == Some(recent.as_str())).collect(),
            None => Vec::new(),
        };
        Ok(Some(reported.first().map_or_else(|| names[0].clone(), |n| (*n).clone())))
    }

    /// Send a media key (play-pause, next, previous) to the current player: (its name, its status before).
    ///
    /// (None, None) when there is no player. A player that refuses is logged; its card still shows where it is.
    ///
    /// # Errors
    /// The key is not a media key, or the bus did not list its players.
    pub fn control(&self, key: &str) -> Result<(Option<String>, Option<String>), PlayerError> {
        let method = match key {
            "play-pause" => "PlayPause",
            "next" => "Next",
            "previous" => "Previous",
            "stop" => "Stop",
            _ => return Err(PlayerError(format!("unknown media key {}", neodesk_core::pyrepr::string(key)))),
        };
        let Some(name) = self.current()? else { return Ok((None, None)) };
        let before = self.property_str(&name, PLAYER, "PlaybackStatus");
        if let Err(err) = self.bus.call(&name, PATH, PLAYER, method, None, None) {
            log::warn(&format!("osd: {name} {method}: {}", err.message()));
        }
        Ok((Some(name), before))
    }

    /// A player's status, track, artist and name.
    #[must_use]
    pub fn state(&self, name: &str) -> MediaState {
        let meta = self.property(name, PLAYER, "Metadata");
        let entry = |key: &str| meta.as_ref().and_then(|m| dictionary_value(m, key));
        let artist = match entry("xesam:artist") {
            Some(value) if value.is_container() && value.type_().as_str() == "as" => {
                value.get::<Vec<String>>().unwrap_or_default().join(", ")
            }
            Some(value) => value.str().map_or_else(|| value.print(false).to_string(), str::to_owned),
            None => String::new(),
        };
        let identity = self.property_str(name, ROOT, "Identity").filter(|i| !i.is_empty());
        let status = self.property_str(name, PLAYER, "PlaybackStatus").filter(|s| !s.is_empty());
        let title = entry("xesam:title").and_then(|t| t.str().map(str::to_owned)).unwrap_or_default();
        let fallback = name.strip_prefix(PREFIX).unwrap_or(name).split('.').next().unwrap_or("").to_owned();
        MediaState {
            status: status.unwrap_or_else(|| STOPPED.to_owned()),
            title,
            artist,
            player: identity.unwrap_or(fallback),
        }
    }

    /// A player's properties changed (`PropertiesChanged` from `sender` for `interface` with `props`): remember
    /// which one reported, and say whether it was a player's status or track.
    pub fn note_change(&self, sender: Option<&str>, interface: &str, props: &[String]) -> Option<String> {
        let sender = sender?;
        if interface != PLAYER || !props.iter().any(|p| FOLLOWED.contains(&p.as_str())) {
            return None;
        }
        self.recent.replace(Some(sender.to_owned()));
        Some(sender.to_owned())
    }
}

impl Players<gio::DBusConnection> {
    /// Remember which player reports a change, and tell `on_change` its unique bus name; the subscription lasts as
    /// long as what is returned is kept.
    pub fn follow(&self, on_change: impl Fn(&str) + 'static) -> gio::SignalSubscription {
        let recent = Rc::clone(&self.recent);
        let watcher = Players { bus: Ignore, recent };
        self.bus.subscribe_to_signal(
            None,
            Some(PROPERTIES),
            Some("PropertiesChanged"),
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let params = signal.parameters;
                let interface = params.try_child_value(0).and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
                let props: Vec<String> = params.try_child_value(1).map_or_default(|dict| {
                    (0..dict.n_children())
                        .filter_map(|i| dict.child_value(i).child_value(0).str().map(str::to_owned))
                        .collect()
                });
                if let Some(name) = watcher.note_change(Some(signal.sender_name), &interface, &props) {
                    on_change(&name);
                }
            },
        )
    }
}

/// The value under `key` in an `a{sv}` dictionary.
fn dictionary_value(dictionary: &Variant, key: &str) -> Option<Variant> {
    if !dictionary.is_container() {
        return None;
    }
    (0..dictionary.n_children())
        .map(|i| dictionary.child_value(i))
        .find(|entry| entry.n_children() == 2 && entry.child_value(0).str() == Some(key))
        .and_then(|entry| entry.child_value(1).as_variant())
}

/// A bus that answers nothing: what a watcher, which only remembers changes, is made with.
struct Ignore;

impl Bus for Ignore {
    fn call(
        &self,
        _name: &str,
        _path: &str,
        _interface: &str,
        _method: &str,
        _args: Option<&Variant>,
        _reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error> {
        Err(glib::Error::new(gio::IOErrorEnum::NotSupported, "not a bus"))
    }
}
