// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Centered frosted-glass modal for Polkit administrator authentication.
//!
//! Matches NeoDesk's [`crate::ui::prompt::Prompt`] glass language (`glass::sheet` over `neodesk-scrim`, `Layer::Overlay`,
//! `KeyboardMode::Exclusive`) and supports interactive PAM prompts (`PAM_PROMPT_ECHO_OFF`, `PAM_PROMPT_ECHO_ON`),
//! Touch ID / `fprintd` status messages (`PAM_TEXT_INFO`), error feedback & inline retry, and multi-identity selection.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_services::polkit::{AuthRequest, HelperEvent};

use crate::ui::{a11y, glass, layer};

/// Modal card width in logical pixels (matches `Prompt::WIDTH_PX`).
pub const WIDTH_PX: i32 = 440;

/// Callbacks from the modal back to the Polkit agent.
#[derive(Clone)]
pub struct ModalCallbacks {
    /// User submitted a password / PAM response.
    pub on_submit: Rc<dyn Fn(String)>,
    /// User cancelled via Cancel button or Escape.
    pub on_cancel: Rc<dyn Fn()>,
    /// User selected a different identity index.
    pub on_select_identity: Rc<dyn Fn(usize)>,
}

struct Widgets {
    prompt_label: gtk::Label,
    secret_entry: gtk::PasswordEntry,
    plain_entry: gtk::Entry,
    status_label: gtk::Label,
    confirm: gtk::Button,
    echo_on: Cell<bool>,
}

/// Centered frosted-glass authentication modal.
#[derive(Clone)]
pub struct PolkitModal {
    window: gtk::Window,
    widgets: Rc<RefCell<Option<Widgets>>>,
    callbacks: ModalCallbacks,
}

impl PolkitModal {
    /// Create the hidden Polkit modal surface.
    #[must_use]
    pub fn new(callbacks: ModalCallbacks) -> Self {
        let window = gtk::Window::builder().title("NeoDesk Authentication").build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, "neodesk-polkit", Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);

        let modal = Self { window, widgets: Rc::new(RefCell::new(None)), callbacks };

        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let on_cancel = Rc::clone(&modal.callbacks.on_cancel);
        keys.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                on_cancel();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        modal.window.add_controller(keys);
        let on_cancel = Rc::clone(&modal.callbacks.on_cancel);
        modal.window.connect_close_request(move |_| {
            on_cancel(); // closed with the keyboard, like any window: the surface itself stays for the next request
            glib::Propagation::Stop
        });
        let focus_widgets = Rc::clone(&modal.widgets);
        modal.window.connect_is_active_notify(move |win| {
            if win.is_active()
                && let Some(w) = focus_widgets.borrow().as_ref()
            {
                if w.echo_on.get() {
                    w.plain_entry.grab_focus();
                } else {
                    w.secret_entry.grab_focus();
                }
            }
        });
        modal
    }

    /// Show the modal for `request` with `selected_identity` active.
    pub fn show(&self, request: &AuthRequest, selected_identity: usize) {
        let (sheet, body) = glass::sheet("Authentication required");
        sheet.set_size_request(WIDTH_PX, -1);

        if !request.message.is_empty() {
            let msg = gtk::Label::builder().label(request.message.as_str()).xalign(0.0).wrap(true).build();
            body.append(&msg);
        }

        // Identity row: static label for single admin, DropDown when multiple identities are offered.
        if request.identities.len() == 1 {
            let id = &request.identities[0];
            let label_text = if id.display_name == id.username {
                format!("Authenticating as {}", id.username)
            } else {
                format!("Authenticating as {} ({})", id.display_name, id.username)
            };
            let user_label = gtk::Label::builder().label(&label_text).xalign(0.0).css_classes(["dim-label"]).build();
            body.append(&user_label);
        } else if request.identities.len() > 1 {
            let names: Vec<String> = request
                .identities
                .iter()
                .map(|id| {
                    if id.display_name == id.username {
                        id.username.clone()
                    } else {
                        format!("{} ({})", id.display_name, id.username)
                    }
                })
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let picker = gtk::DropDown::from_strings(&refs);
            let initial = u32::try_from(selected_identity).unwrap_or(0);
            picker.set_selected(initial);
            a11y::name(&picker, "Administrator account", None);
            let on_select = Rc::clone(&self.callbacks.on_select_identity);
            picker.connect_selected_notify(move |dd| {
                on_select(dd.selected() as usize);
            });
            body.append(&picker);
        }

        // Subtle plain-text action detail line so the user always sees what is requesting privilege.
        if let Some(detail_text) = format_details(request) {
            let detail =
                gtk::Label::builder().label(&detail_text).xalign(0.0).wrap(true).css_classes(["dim-label"]).build();
            body.append(&detail);
        }

        let prompt_label = gtk::Label::builder().label("Password:").xalign(0.0).build();
        body.append(&prompt_label);

        let secret_entry = gtk::PasswordEntry::builder().show_peek_icon(true).build();
        a11y::name(&secret_entry, "Password", None);
        let plain_entry = gtk::Entry::new();
        plain_entry.set_visible(false);
        a11y::name(&plain_entry, "Response", None);

        let this = self.clone();
        secret_entry.connect_activate(move |_| this.submit_current());
        let this = self.clone();
        plain_entry.connect_activate(move |_| this.submit_current());
        body.append(&secret_entry);
        body.append(&plain_entry);

        let status_label = gtk::Label::builder().label("").xalign(0.0).wrap(true).visible(false).build();
        body.append(&status_label);

        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label("Cancel");
        let on_cancel = Rc::clone(&self.callbacks.on_cancel);
        cancel.connect_clicked(move |_| on_cancel());
        let confirm = gtk::Button::with_label("Authenticate");
        confirm.add_css_class("suggested-action");
        let this = self.clone();
        confirm.connect_clicked(move |_| this.submit_current());
        buttons.append(&cancel);
        buttons.append(&confirm);
        body.append(&buttons);

        let centre = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        centre.add_css_class("neodesk-scrim");
        sheet.set_halign(gtk::Align::Center);
        sheet.set_valign(gtk::Align::Center);
        sheet.set_vexpand(true);
        centre.append(&sheet);

        self.window.set_default_widget(Some(&confirm));
        self.widgets.replace(Some(Widgets {
            prompt_label,
            secret_entry: secret_entry.clone(),
            plain_entry,
            status_label,
            confirm,
            echo_on: Cell::new(false),
        }));
        self.window.set_child(Some(&centre));
        self.window.present();
        secret_entry.grab_focus();
        let entry_idle = secret_entry;
        glib::idle_add_local_once(move || {
            entry_idle.grab_focus();
        });
    }

    /// Update the modal in response to a live PAM event from `polkit-agent-helper-1`.
    pub fn apply_event(&self, event: &HelperEvent) {
        let borrow = self.widgets.borrow();
        let Some(w) = borrow.as_ref() else { return };
        match event {
            HelperEvent::PromptEchoOff(prompt) => {
                w.echo_on.set(false);
                w.prompt_label.set_text(prompt);
                w.plain_entry.set_visible(false);
                w.secret_entry.set_visible(true);
                w.secret_entry.set_text("");
                w.secret_entry.set_sensitive(true);
                w.confirm.set_sensitive(true);
                w.secret_entry.grab_focus();
            }
            HelperEvent::PromptEchoOn(prompt) => {
                w.echo_on.set(true);
                w.prompt_label.set_text(prompt);
                w.secret_entry.set_visible(false);
                w.plain_entry.set_visible(true);
                w.plain_entry.set_text("");
                w.plain_entry.set_sensitive(true);
                w.confirm.set_sensitive(true);
                w.plain_entry.grab_focus();
            }
            HelperEvent::TextInfo(info) => {
                w.status_label.remove_css_class("error");
                w.status_label.set_text(info);
                w.status_label.set_visible(true);
            }
            HelperEvent::ErrorMsg(err) => {
                w.status_label.add_css_class("error");
                w.status_label.set_text(err);
                w.status_label.set_visible(true);
            }
            HelperEvent::Failure | HelperEvent::Success => {}
        }
    }

    /// Another attempt starts: what the last one said is over.
    pub fn clear_error(&self) {
        if let Some(w) = self.widgets.borrow().as_ref() {
            w.status_label.set_text("");
            w.status_label.set_visible(false);
        }
    }

    /// The attempt was refused because of `why`: an empty field for the next one.
    pub fn refuse(&self, why: &str) {
        self.show_error(why);
        let borrow = self.widgets.borrow();
        let Some(w) = borrow.as_ref() else { return };
        w.secret_entry.set_text("");
        w.plain_entry.set_text("");
        w.secret_entry.set_sensitive(true);
        w.plain_entry.set_sensitive(true);
        w.confirm.set_sensitive(true);
        if w.echo_on.get() {
            w.plain_entry.grab_focus();
        } else {
            w.secret_entry.grab_focus();
        }
    }

    /// Show an error status message directly (e.g. if the helper failed to spawn).
    pub fn show_error(&self, message: &str) {
        let borrow = self.widgets.borrow();
        if let Some(w) = borrow.as_ref() {
            w.status_label.add_css_class("error");
            w.status_label.set_text(message);
            w.status_label.set_visible(true);
        }
    }

    /// Hide and clear the modal.
    pub fn hide(&self) {
        self.widgets.replace(None);
        self.window.set_visible(false);
    }

    /// Underlying layer-shell window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    fn submit_current(&self) {
        let text = {
            let borrow = self.widgets.borrow();
            let Some(w) = borrow.as_ref() else { return };
            let value =
                if w.echo_on.get() { w.plain_entry.text().to_string() } else { w.secret_entry.text().to_string() };
            w.secret_entry.set_sensitive(false);
            w.plain_entry.set_sensitive(false);
            w.confirm.set_sensitive(false);
            value
        };
        (self.callbacks.on_submit)(text);
    }
}

fn format_details(request: &AuthRequest) -> Option<String> {
    let mut parts = Vec::new();
    if !request.action_id.is_empty() {
        parts.push(format!("Action: {}", request.action_id));
    }
    for (k, v) in &request.details {
        if matches!(k.as_str(), "program" | "command_line" | "polkit.message") {
            parts.push(format!("{k}: {v}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}
