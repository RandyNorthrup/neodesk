// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Sand frosted-glass GTK 4 full-screen installer window for NeoDesk OS (`neodesk-installer`).
//!
//! Styled directly with the canonical Sand theme (`src/neodesk/theme/builtin/sand.toml`):
//! `#110e0a` darkest bg, `#1e1912` surface, `#2c2419` deep tint, `#4a3e2c` frosted glass,
//! `#cdab7e` Sand gold accent, `#f8f1e6` headings, `#ecdcc3` body text.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::crypto::{DESKTOP_RECOVERY_FILENAME, RecoveryKey, render_recovery_key_document, write_recovery_key_file};
use crate::disk::{InstallTarget, TargetKind, build_partition_plan, low_battery_warning};
use crate::engine::{WorkerCommand, start_background_install, valid_username};
use crate::hardware::CURATED_BUNDLES;

const WINDOW_WIDTH: i32 = 900;
const WINDOW_HEIGHT: i32 = 640;

const SAND_CSS: &str = r"
window.neodesk-installer {
  background: radial-gradient(circle at 22% 14%, #2c2419 0%, #110e0a 78%);
  color: #ecdcc3;
}
.inst-shell {
  background: rgba(30, 25, 18, 0.90);
  border: 1px solid rgba(205, 171, 126, 0.34);
  border-radius: 20px;
  padding: 26px 32px;
  margin: 22px;
}
.inst-brand {
  font-size: 10pt;
  font-weight: 700;
  letter-spacing: 0.10em;
  color: #cdab7e;
}
.inst-heading {
  font-size: 21pt;
  font-weight: 700;
  color: #f8f1e6;
}
.inst-sub {
  font-size: 10.5pt;
  color: rgba(236, 220, 195, 0.78);
}
.inst-card {
  background: rgba(74, 62, 44, 0.34);
  border: 1px solid rgba(205, 171, 126, 0.26);
  border-radius: 14px;
  padding: 14px 18px;
  color: #f8f1e6;
}
button.inst-card {
  background: rgba(74, 62, 44, 0.34);
  border: 1px solid rgba(205, 171, 126, 0.26);
  border-radius: 14px;
  padding: 14px 18px;
  color: #f8f1e6;
  box-shadow: none;
}
button.inst-card:hover {
  background: rgba(205, 171, 126, 0.16);
  border-color: rgba(205, 171, 126, 0.55);
}
.inst-card.selected,
button.inst-card.selected {
  background: rgba(205, 171, 126, 0.24);
  border-color: #cdab7e;
  color: #f8f1e6;
}
.inst-card label,
button.inst-card label {
  color: #f8f1e6;
}
.inst-card label.inst-sub,
button.inst-card label.inst-sub {
  color: rgba(236, 220, 195, 0.80);
}
window.neodesk-installer entry {
  background: rgba(17, 14, 10, 0.72);
  color: #f8f1e6;
  border: 1px solid rgba(205, 171, 126, 0.34);
  border-radius: 10px;
  padding: 8px 12px;
}
window.neodesk-installer switch {
  background: rgba(74, 62, 44, 0.65);
  border: 1px solid rgba(205, 171, 126, 0.40);
}
window.neodesk-installer switch:checked {
  background: #cdab7e;
}
.inst-warn {
  background: rgba(186, 118, 56, 0.20);
  border: 1px solid rgba(224, 176, 122, 0.55);
  border-radius: 12px;
  padding: 12px 16px;
  color: #f8f1e6;
}
.inst-key {
  font-family: monospace;
  font-size: 11.5pt;
  font-weight: 700;
  color: #f8f1e6;
  background: rgba(17, 14, 10, 0.75);
  border: 1px solid rgba(205, 171, 126, 0.45);
  border-radius: 10px;
  padding: 10px 14px;
}
button.inst-primary {
  background: #cdab7e;
  color: #110e0a;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
button.inst-primary:hover { background: #e2caaa; }
button.inst-danger {
  background: #c96b54;
  color: #110e0a;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
button.inst-secondary {
  background: rgba(74, 62, 44, 0.45);
  color: #f8f1e6;
  border: 1px solid rgba(205, 171, 126, 0.32);
  border-radius: 11px;
  padding: 9px 18px;
  box-shadow: none;
}
progressbar.inst-progress trough {
  min-height: 8px;
  border-radius: 999px;
  background: rgba(74, 62, 44, 0.55);
}
progressbar.inst-progress progress {
  min-height: 8px;
  border-radius: 999px;
  background: #cdab7e;
}
";

/// Options passed into the Sand GTK 4 installer window.
#[derive(Debug, Clone)]
pub struct WindowOptions {
    /// Synthetic safe demo mode (never touches real host block devices).
    pub demo_mode: bool,
    /// Optional sandbox root where the `0600` Desktop Recovery Key is written in `--demo` mode.
    pub demo_recovery_root: Option<PathBuf>,
    /// Available safe destinations (live USB already excluded).
    pub targets: Vec<InstallTarget>,
}

struct InstallerState {
    window: gtk::ApplicationWindow,
    stack: gtk::Stack,
    targets: Vec<InstallTarget>,
    selected_idx: Cell<usize>,
    encrypt_enabled: Cell<bool>,
    recovery_key: RefCell<Option<RecoveryKey>>,
    worker_tx: RefCell<Option<Sender<WorkerCommand>>>,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    confirm_box: gtk::Box,
    confirm_lbl: gtk::Label,
    recovery_card: gtk::Box,
    recovery_code_lbl: gtk::Label,
    recovery_saved_lbl: gtk::Label,
    done_note_lbl: gtk::Label,
    demo_mode: bool,
    demo_recovery_root: Option<PathBuf>,
}

/// Build and present the Sand frosted-glass NeoDesk OS installer window.
pub fn open_window(app: &gtk::Application, opts: WindowOptions) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(SAND_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Install NeoDesk OS")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .decorated(opts.demo_mode)
        .css_classes(["neodesk-installer"])
        .build();
    if !opts.demo_mode {
        window.fullscreen();
    }

    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
    let progress_bar = gtk::ProgressBar::builder().css_classes(["inst-progress"]).build();
    let progress_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["inst-sub"]).wrap(true).build();
    let confirm_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .visible(false)
        .css_classes(["inst-warn"])
        .build();
    let confirm_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).build();
    let recovery_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .visible(false)
        .css_classes(["inst-warn"])
        .build();
    let recovery_code_lbl =
        gtk::Label::builder().halign(gtk::Align::Start).selectable(true).wrap(true).css_classes(["inst-key"]).build();
    let recovery_saved_lbl =
        gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-sub"]).build();
    let done_note_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-sub"]).build();

    let state = Rc::new(InstallerState {
        window: window.clone(),
        stack: stack.clone(),
        targets: opts.targets,
        selected_idx: Cell::new(0),
        encrypt_enabled: Cell::new(false),
        recovery_key: RefCell::new(None),
        worker_tx: RefCell::new(None),
        progress_bar,
        progress_lbl,
        confirm_box,
        confirm_lbl,
        recovery_card,
        recovery_code_lbl,
        recovery_saved_lbl,
        done_note_lbl,
        demo_mode: opts.demo_mode,
        demo_recovery_root: opts.demo_recovery_root,
    });

    stack.add_named(&build_disk_screen(&state), Some("disk"));
    stack.add_named(&build_setup_while_installing_screen(&state), Some("install"));
    stack.add_named(&build_done_screen(&state), Some("done"));
    stack.set_visible_child_name("disk");

    let shell =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["inst-shell"]).build();
    shell.append(
        &gtk::Label::builder().label("NEODESK OS").halign(gtk::Align::Start).css_classes(["inst-brand"]).build(),
    );
    shell.append(&stack);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&shell)
        .build();
    window.set_child(Some(&scroller));
    window.present();
}

fn build_disk_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    page.append(
        &gtk::Label::builder()
            .label("Choose Where to Install NeoDesk OS")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("Pick any disk or partition below. All partitioning happens automatically in the background.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    if let Some(pct) = low_battery_warning(std::path::Path::new("/sys/class/power_supply")) {
        let warn = gtk::Label::builder()
            .label(format!("Battery is low ({pct}%). Plug in AC power before starting installation."))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-warn"])
            .build();
        page.append(&warn);
    }

    page.append(&build_target_cards(state));
    page.append(&build_encryption_row(state));

    // Inline destructive confirmation gate for disks with data or existing partitions.
    state.confirm_box.append(&state.confirm_lbl);
    let confirm_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let cancel_confirm = gtk::Button::builder().label("Cancel").css_classes(["inst-secondary"]).build();
    let st_cc = Rc::clone(state);
    cancel_confirm.connect_clicked(move |_| st_cc.confirm_box.set_visible(false));
    let confirm_go = gtk::Button::builder().label("Confirm Erase & Start Install").css_classes(["inst-danger"]).build();
    let st_go = Rc::clone(state);
    confirm_go.connect_clicked(move |_| begin_install_now(&st_go));
    confirm_actions.append(&cancel_confirm);
    confirm_actions.append(&confirm_go);
    state.confirm_box.append(&confirm_actions);
    page.append(&state.confirm_box);

    let start_btn = gtk::Button::builder()
        .label("Install NeoDesk OS")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st_start = Rc::clone(state);
    start_btn.connect_clicked(move |_| {
        let Some(target) = st_start.targets.get(st_start.selected_idx.get()) else { return };
        if target.has_data || target.kind == TargetKind::ReplacePartition {
            let action = if target.kind == TargetKind::ReplacePartition {
                format!("Delete partition {} ({}) and replace it with NeoDesk OS? All data on this partition will be permanently erased.", target.display_name, target.data_summary)
            } else {
                format!("Erase all data on {} ({}) and install NeoDesk OS? This cannot be undone.", target.display_name, target.data_summary)
            };
            let extra = if target.has_bitlocker { " Warning: Windows BitLocker was detected on this drive." } else { "" };
            st_start.confirm_lbl.set_label(&format!("{action}{extra}"));
            st_start.confirm_box.set_visible(true);
        } else {
            begin_install_now(&st_start);
        }
    });
    page.append(&start_btn);
    page
}

fn build_target_cards(state: &Rc<InstallerState>) -> gtk::Box {
    let cards_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let card_buttons: Rc<RefCell<Vec<gtk::Button>>> = Rc::new(RefCell::new(Vec::new()));
    for (idx, target) in state.targets.iter().enumerate() {
        let btn_inner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        let kind_tag = if target.kind == TargetKind::WholeDisk { "Whole Disk" } else { "Partition" };
        btn_inner.append(
            &gtk::Label::builder()
                .label(format!("{}  ({kind_tag} · {})", target.display_name, target.transport))
                .halign(gtk::Align::Start)
                .build(),
        );
        btn_inner.append(
            &gtk::Label::builder()
                .label(&target.data_summary)
                .halign(gtk::Align::Start)
                .css_classes(["inst-sub"])
                .build(),
        );

        let btn = gtk::Button::builder().child(&btn_inner).css_classes(["inst-card"]).build();
        if idx == 0 {
            btn.add_css_class("selected");
        }
        card_buttons.borrow_mut().push(btn.clone());
        let st = Rc::clone(state);
        let btns = Rc::clone(&card_buttons);
        btn.connect_clicked(move |_| {
            st.selected_idx.set(idx);
            st.confirm_box.set_visible(false);
            for (i, b) in btns.borrow().iter().enumerate() {
                if i == idx {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
        });
        cards_box.append(&btn);
    }
    cards_box
}

fn build_encryption_row(state: &Rc<InstallerState>) -> gtk::Box {
    let enc_row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["inst-card"]).build();
    let enc_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    enc_col.append(
        &gtk::Label::builder().label("Encrypt Disk (CNSA 2.0 LUKS2 AES-256-XTS)").halign(gtk::Align::Start).build(),
    );
    enc_col.append(
        &gtk::Label::builder()
            .label("Generates a 256-bit Recovery Key automatically so you can never be locked out.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let enc_sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
    enc_sw.update_property(&[gtk::accessible::Property::Label("Encrypt Disk")]);
    let st_enc = Rc::clone(state);
    enc_sw.connect_state_set(move |_, active| {
        st_enc.encrypt_enabled.set(active);
        glib::Propagation::Proceed
    });
    enc_row.append(&enc_col);
    enc_row.append(&enc_sw);
    enc_row
}

fn begin_install_now(state: &Rc<InstallerState>) {
    let Some(target) = state.targets.get(state.selected_idx.get()).cloned() else { return };
    let encrypt = state.encrypt_enabled.get();
    let Ok(plan) = build_partition_plan(&target, encrypt) else {
        state
            .confirm_lbl
            .set_label("Selected partition has no EFI System Partition on its disk — choose Whole Disk instead.");
        state.confirm_box.set_visible(true);
        return;
    };

    let key = if encrypt { RecoveryKey::generate().ok() } else { None };
    if let Some(ref rk) = key {
        state.recovery_code_lbl.set_label(rk.as_str());
        state.recovery_card.set_visible(true);
        state.recovery_saved_lbl.set_label("A copy will also be saved to ~/Desktop/NeoDesk-Recovery-Key.txt (0600) — move it somewhere safe off this device and delete the Desktop copy.");
    } else {
        state.recovery_card.set_visible(false);
    }
    (*state.recovery_key.borrow_mut()).clone_from(&key);

    let (tx, rx) =
        start_background_install(&plan, key, target.display_name, state.demo_mode, state.demo_recovery_root.clone());
    *state.worker_tx.borrow_mut() = Some(tx);

    let st_poll = Rc::clone(state);
    glib::timeout_add_local(Duration::from_millis(80), move || {
        while let Ok(prog) = rx.try_recv() {
            st_poll.progress_bar.set_fraction(prog.fraction);
            st_poll.progress_lbl.set_label(&prog.status);
            if let Some(err) = prog.error {
                st_poll.progress_lbl.set_label(&format!("Install error: {err}"));
                return glib::ControlFlow::Break;
            }
            if prog.finished {
                let note = if st_poll.encrypt_enabled.get() {
                    format!(
                        "Your 256-bit Recovery Key was saved to ~/Desktop/{DESKTOP_RECOVERY_FILENAME} (0600). Move it off this device and delete the Desktop copy after first login."
                    )
                } else {
                    "All mandatory components, gaming optimizations, and CNSA 2.0 Post-Quantum TLS/SSH defaults are active.".to_owned()
                };
                st_poll.done_note_lbl.set_label(&note);
                st_poll.stack.set_visible_child_name("done");
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });

    state.confirm_box.set_visible(false);
    state.stack.set_visible_child_name("install");
}

fn build_setup_while_installing_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    page.append(
        &gtk::Label::builder()
            .label("Installing NeoDesk OS in the Background")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(&state.progress_bar);
    page.append(&state.progress_lbl);

    // 256-bit Recovery Key card (only visible when LUKS2 encryption is enabled).
    state.recovery_card.append(
        &gtk::Label::builder().label("Your 256-Bit Disk Encryption Recovery Key").halign(gtk::Align::Start).build(),
    );
    state.recovery_card.append(&state.recovery_code_lbl);
    state.recovery_card.append(&state.recovery_saved_lbl);
    let rk_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let copy_btn = gtk::Button::builder().label("Copy Recovery Key").css_classes(["inst-secondary"]).build();
    let st_copy = Rc::clone(state);
    copy_btn.connect_clicked(move |_| {
        if let (Some(display), Some(rk)) = (gdk::Display::default(), st_copy.recovery_key.borrow().as_ref()) {
            display.clipboard().set_text(rk.as_str());
            st_copy.recovery_saved_lbl.set_label("Recovery Key copied to clipboard.");
        }
    });
    let save_btn = gtk::Button::builder().label("Save Copy to File").css_classes(["inst-secondary"]).build();
    let st_save = Rc::clone(state);
    save_btn.connect_clicked(move |_| {
        if let Some(rk) = st_save.recovery_key.borrow().as_ref() {
            let dest = st_save
                .demo_recovery_root
                .clone()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(DESKTOP_RECOVERY_FILENAME);
            let doc = render_recovery_key_document(rk, "user", "NeoDesk OS Disk");
            match write_recovery_key_file(&dest, &doc) {
                Ok(()) => st_save.recovery_saved_lbl.set_label(&format!("Saved 0600 copy to {}", dest.display())),
                Err(err) => st_save.recovery_saved_lbl.set_label(&format!("Save error: {err}")),
            }
        }
    });
    rk_actions.append(&copy_btn);
    rk_actions.append(&save_btn);
    state.recovery_card.append(&rk_actions);
    page.append(&state.recovery_card);

    // Optional App Bundles queued in parallel while the base OS unpacks.
    let bundles_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    bundles_card.append(
        &gtk::Label::builder().label("Optional App Bundles (Installed in Parallel)").halign(gtk::Align::Start).build(),
    );
    for bundle in CURATED_BUNDLES {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        col.append(&gtk::Label::builder().label(bundle.title).halign(gtk::Align::Start).build());
        col.append(
            &gtk::Label::builder()
                .label(bundle.summary)
                .halign(gtk::Align::Start)
                .wrap(true)
                .css_classes(["inst-sub"])
                .build(),
        );
        let sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
        sw.update_property(&[gtk::accessible::Property::Label(bundle.title)]);
        let st_b = Rc::clone(state);
        let id = bundle.id.to_owned();
        sw.connect_state_set(move |_, active| {
            if let Some(tx) = st_b.worker_tx.borrow().as_ref() {
                let _ = tx.send(WorkerCommand::SetBundle { id: id.clone(), selected: active });
            }
            glib::Propagation::Proceed
        });
        row.append(&col);
        row.append(&sw);
        bundles_card.append(&row);
    }
    page.append(&bundles_card);

    // Account card.
    page.append(&build_account_card(state));
    page
}

fn build_account_card(state: &Rc<InstallerState>) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    card.append(&gtk::Label::builder().label("Create Your Account").halign(gtk::Align::Start).build());
    let name_entry = gtk::Entry::builder().placeholder_text("Full Name (e.g. Randy Northrup)").build();
    let user_entry = gtk::Entry::builder().placeholder_text("Username (lowercase, e.g. randy)").build();
    let pass_entry = gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).build();
    let err_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["inst-sub"]).build();

    let finish_btn = gtk::Button::builder()
        .label("Finish Setup & Complete Install")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st = Rc::clone(state);
    let n_ref = name_entry.clone();
    let u_ref = user_entry.clone();
    let p_ref = pass_entry.clone();
    let e_ref = err_lbl.clone();
    finish_btn.connect_clicked(move |btn| {
        let username = u_ref.text().trim().to_owned();
        if !valid_username(&username) {
            e_ref.set_label("Enter a valid lowercase username (letters, digits, '_' or '-', not 'root').");
            return;
        }
        let password = p_ref.text().to_string();
        if password.is_empty() {
            e_ref.set_label("Enter a password for your account.");
            return;
        }
        if let Some(tx) = st.worker_tx.borrow().as_ref() {
            let _ =
                tx.send(WorkerCommand::CommitAccount { full_name: n_ref.text().trim().to_owned(), username, password });
            e_ref.set_label("Account saved — finalizing installation…");
            btn.set_sensitive(false);
        }
    });

    card.append(&name_entry);
    card.append(&user_entry);
    card.append(&pass_entry);
    card.append(&err_lbl);
    card.append(&finish_btn);
    card
}

fn build_done_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).build();
    page.append(
        &gtk::Label::builder()
            .label("NeoDesk OS Is Ready")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(&state.done_note_lbl);
    let label = if state.demo_mode { "Close Installer Preview" } else { "Restart Into NeoDesk OS" };
    let btn = gtk::Button::builder().label(label).halign(gtk::Align::End).css_classes(["inst-primary"]).build();
    let win = state.window.clone();
    let demo = state.demo_mode;
    btn.connect_clicked(move |_| {
        if !demo {
            let _ = std::process::Command::new("/usr/bin/systemctl").arg("reboot").spawn();
        }
        win.close();
    });
    page.append(&btn);
    page
}
