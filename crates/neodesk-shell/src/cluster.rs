// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified first-party **NeoDesk Compute Cluster** UI (`neodesk cluster`, `H188` / `H293` / `H294`).
//!
//! Provides a sleek, zero-clipping resource pooling dashboard styled with NeoDesk's unified
//! `32px` application chrome (`window.neodesk-app`) and theme custom properties:
//! - **Physical Thunderbolt / USB4 (`nd-cluster0`, `65520` MTU):** direct cables auto-link inside
//!   `firewalld`'s `trusted` zone without exposing Wi-Fi or Ethernet.
//! - **Wired Ethernet / LAN:** never auto-connected — requires an explicit 6-digit single-use
//!   pairing code (`120 s` TTL) with 1-click **Unpair** revocation.
//! - **1-Click Pooling Controls:** Distributed Compilation (`sccache-dist`), Kernel Pooled Remote
//!   RAM Tier (`nvme-tcp` / `nvmet-tcp`), Distributed Local LLMs (`llama-server --rpc`), Parallel
//!   Media Encoding (`ffmpeg`), and GPU Offload (`Moonlight`).

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use neodesk_core::cluster::{
    self, CLUSTER_BRIDGE, CLUSTER_MTU, ClusterCodec, ClusterConfig, ClusterNodeInfo, ClusterPoolSummary, ClusterRole,
    ClusterRuntimeState, ClusterTransport, PairedLanPeer, PairingOffer,
};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::render::neodesk_css::APP_CHROME_CLASS;

const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC: &str = "/usr/bin/pkexec";
const WINDOW_WIDTH: i32 = 640;
const WINDOW_HEIGHT: i32 = 660;
const NARROW_WIDTH: i32 = 520;
const COMPACT_WIDTH: i32 = 480;

const CSS: &str = "
window.neodesk-cluster {
  background: linear-gradient(168deg, var(--neodesk-glass) 0%, var(--neodesk-deep) 52%, var(--neodesk-bg) 100%);
  color: var(--neodesk-light);
}
window.neodesk-cluster flowboxchild {
  padding: 0;
  background: transparent;
}
window.neodesk-cluster .cl-card {
  background: color-mix(in srgb, var(--neodesk-light) 5%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 20%, transparent);
  border-radius: 12px;
  padding: 12px 14px;
}
window.neodesk-cluster.cl-compact .cl-card {
  padding: 10px 11px;
}
window.neodesk-cluster .cl-stat-tile {
  background: color-mix(in srgb, var(--neodesk-light) 6%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 20%, transparent);
  border-radius: 10px;
  padding: 9px 11px;
}
window.neodesk-cluster .cl-stat-val {
  font-size: 16px;
  font-weight: 800;
  color: var(--neodesk-hi);
  font-feature-settings: \"tnum\";
}
window.neodesk-cluster .cl-stat-sub {
  font-size: 10.5px;
  font-weight: 700;
  color: var(--nd-ok);
}
window.neodesk-cluster .cl-stat-lbl {
  font-size: 10.5px;
  color: color-mix(in srgb, var(--neodesk-light) 70%, transparent);
}
window.neodesk-cluster .cl-title {
  font-size: 15px;
  font-weight: 700;
  color: var(--neodesk-hi);
}
window.neodesk-cluster .cl-subtitle {
  font-size: 11.5px;
  color: color-mix(in srgb, var(--neodesk-light) 76%, transparent);
}
window.neodesk-cluster .cl-row-title {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--neodesk-hi);
}
window.neodesk-cluster .cl-section {
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.6px;
  color: color-mix(in srgb, var(--neodesk-light) 66%, transparent);
}
window.neodesk-cluster .cl-pill-ok {
  background: color-mix(in srgb, var(--nd-ok) 18%, transparent);
  border: 1px solid color-mix(in srgb, var(--nd-ok) 48%, transparent);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 10.5px;
  font-weight: 700;
  color: var(--nd-ok);
}
window.neodesk-cluster .cl-pill-warn {
  background: color-mix(in srgb, var(--nd-warn) 18%, transparent);
  border: 1px solid color-mix(in srgb, var(--nd-warn) 48%, transparent);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 10.5px;
  font-weight: 700;
  color: var(--nd-warn);
}
window.neodesk-cluster .cl-pill-accent {
  background: color-mix(in srgb, var(--neodesk-accent) 22%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-accent) 52%, transparent);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 10.5px;
  font-weight: 700;
  color: var(--neodesk-hi);
}
window.neodesk-cluster .cl-pill-dim {
  background: color-mix(in srgb, var(--neodesk-light) 8%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 24%, transparent);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 10.5px;
  font-weight: 600;
  color: color-mix(in srgb, var(--neodesk-light) 84%, transparent);
}
window.neodesk-cluster .cl-mono {
  font-family: monospace;
  font-size: 11.5px;
  color: var(--neodesk-hi);
}
window.neodesk-cluster .cl-pair-code-box {
  background: color-mix(in srgb, var(--neodesk-base) 92%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-accent) 52%, transparent);
  border-radius: 10px;
  padding: 10px 14px;
}
window.neodesk-cluster .cl-pair-code {
  font-family: monospace;
  font-size: 24px;
  font-weight: 800;
  letter-spacing: 5px;
  color: var(--neodesk-hi);
  font-feature-settings: \"tnum\";
}
window.neodesk-cluster .cl-device-row {
  background: color-mix(in srgb, var(--neodesk-light) 4%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 14%, transparent);
  border-radius: 9px;
  padding: 8px 10px;
}
window.neodesk-cluster .cl-status-bar {
  background: color-mix(in srgb, var(--neodesk-light) 5%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 18%, transparent);
  border-radius: 9px;
  padding: 7px 10px;
  font-size: 11.5px;
  color: var(--neodesk-light);
}
window.neodesk-cluster button.cl-compact-btn {
  min-height: 24px;
  padding: 2px 9px;
  font-size: 11px;
}
window.neodesk-cluster expander > title {
  color: color-mix(in srgb, var(--neodesk-light) 78%, transparent);
  font-size: 11.5px;
  font-weight: 600;
  padding: 4px 2px;
}
window.neodesk-cluster expander > title:hover {
  color: var(--neodesk-hi);
}
";

struct SummaryWidgets {
    card: gtk::Box,
    header_top: gtk::Box,
    fabric_pill: gtk::Label,
    stat_nodes: gtk::Label,
    stat_cores: gtk::Label,
    stat_memory: gtk::Label,
    stat_remote_ram: gtk::Label,
    stat_gpu_mem: gtk::Label,
}

struct PoolingWidgets {
    card: gtk::Box,
    role_row: gtk::Box,
    role_dropdown: gtk::DropDown,
    fabric_switch: gtk::Switch,
    build_switch: gtk::Switch,
    build_caption: gtk::Label,
    ram_row: gtk::Box,
    ram_gib_spin: gtk::SpinButton,
    ram_switch: gtk::Switch,
    ram_caption: gtk::Label,
}

struct PairingWidgets {
    card: gtk::Box,
    gen_code_btn: gtk::Button,
    pair_offer_box: gtk::Box,
    pair_code_label: gtk::Label,
    pair_expiry_label: gtk::Label,
    pair_ip_entry: gtk::Entry,
    pair_code_entry: gtk::Entry,
    pair_btn: gtk::Button,
    secret_entry: gtk::Entry,
    copy_sec_btn: gtk::Button,
    save_sec_btn: gtk::Button,
}

struct WorkloadWidgets {
    card: gtk::Box,
    llm_label: gtk::Label,
    gpu_label: gtk::Label,
    encode_btn: gtk::Button,
    offload_btn: gtk::Button,
}

struct ResponsiveTargets {
    window: gtk::Window,
    root: gtk::Box,
    header_top: gtk::Box,
    fabric_pill: gtk::Label,
    role_row: gtk::Box,
    ram_row: gtk::Box,
}

struct BuildUpSpec {
    as_worker: bool,
    sched_ip: String,
    local_ip: String,
    control_port: u16,
    secret: String,
}

enum RamAttachOp {
    Attach(Vec<String>),
    Detach { ips: Vec<String>, also_unexport: bool },
}

struct RevokeCleanupReport {
    warnings: Vec<String>,
    ram_unexported: bool,
    build_stopped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RevokedDisplayEntry {
    target: String,
    title: String,
    subtitle: String,
}

struct ControlSync<'a> {
    role: ClusterRole,
    shared_secret: &'a str,
    bridge_up: bool,
    build_active: bool,
    ram_active: bool,
    exported_gib: u32,
}

struct Inner {
    dirs: XdgDirs,
    window: gtk::Window,
    config: RefCell<ClusterConfig>,
    last_nodes: RefCell<Vec<ClusterNodeInfo>>,
    fabric_pill: gtk::Label,
    stat_nodes: gtk::Label,
    stat_cores: gtk::Label,
    stat_memory: gtk::Label,
    stat_remote_ram: gtk::Label,
    stat_gpu_mem: gtk::Label,
    role_dropdown: gtk::DropDown,
    fabric_switch: gtk::Switch,
    build_switch: gtk::Switch,
    build_caption: gtk::Label,
    ram_gib_spin: gtk::SpinButton,
    ram_switch: gtk::Switch,
    ram_caption: gtk::Label,
    nodes_box: gtk::Box,
    pair_offer_box: gtk::Box,
    pair_code_label: gtk::Label,
    pair_expiry_label: gtk::Label,
    pair_ip_entry: gtk::Entry,
    pair_code_entry: gtk::Entry,
    pair_btn: gtk::Button,
    secret_entry: gtk::Entry,
    llm_label: gtk::Label,
    gpu_label: gtk::Label,
    status_line: gtk::Label,
    worker_stop: RefCell<Option<Arc<AtomicBool>>>,
    worker_handle: RefCell<Option<std::thread::JoinHandle<()>>>,
    runtime_state: RefCell<Option<Arc<ClusterRuntimeState>>>,
    daemon_bind_error: RefCell<Option<String>>,
    config_corrupt: Cell<bool>,
    pairing_gen: Cell<u64>,
    suppress_controls: Cell<bool>,
    fabric_busy: Cell<bool>,
    build_busy: Cell<bool>,
    ram_busy: Cell<bool>,
}

/// Unified first-party NeoDesk Compute Cluster window (`H188` / `H293` / `H294`).
#[derive(Clone)]
pub struct ClusterSurface(Rc<Inner>);

impl ClusterSurface {
    /// Construct the hidden NeoDesk Compute Cluster window, styled in the active theme.
    #[must_use]
    pub fn new(dirs: &XdgDirs, display: &gdk::Display) -> Self {
        neodesk_services::theming::install_app_chrome(display);
        neodesk_services::theming::install(display, "shell-cluster", CSS, neodesk_services::theming::ABOVE_APPLICATION);

        let cfg_path = ClusterConfig::path(dirs);
        let (cfg, initial_cfg_err) = match ClusterConfig::load(&cfg_path) {
            Ok(cfg) => (cfg, None),
            Err(err) => (ClusterConfig::default(), Some(err)),
        };

        let window = gtk::Window::builder()
            .title("Compute Cluster")
            .default_width(WINDOW_WIDTH)
            .default_height(WINDOW_HEIGHT)
            .hide_on_close(true)
            .build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("neodesk-cluster");

        let (header, refresh_btn) = build_header_bar();
        window.set_titlebar(Some(&header));

        let summary = build_summary_card();
        let pooling = build_pooling_card(&cfg);
        let (nodes_card, nodes_box) = build_devices_card();
        let pairing = build_pairing_card(&cfg);
        let workloads = build_workloads_card();
        let status_line = wrap_label("", "cl-status-bar");
        status_line.set_visible(false);

        let root = build_root_container(
            &[&summary.card, &pooling.card, &nodes_card, &pairing.card, &workloads.card],
            &status_line,
        );
        let overlay = build_scrolled_overlay(
            &root,
            ResponsiveTargets {
                window: window.clone(),
                root: root.clone(),
                header_top: summary.header_top,
                fabric_pill: summary.fabric_pill.clone(),
                role_row: pooling.role_row,
                ram_row: pooling.ram_row,
            },
        );
        window.set_child(Some(&overlay));

        let surface = Self(Rc::new(Inner {
            dirs: dirs.clone(),
            window,
            config: RefCell::new(cfg),
            last_nodes: RefCell::new(Vec::new()),
            fabric_pill: summary.fabric_pill,
            stat_nodes: summary.stat_nodes,
            stat_cores: summary.stat_cores,
            stat_memory: summary.stat_memory,
            stat_remote_ram: summary.stat_remote_ram,
            stat_gpu_mem: summary.stat_gpu_mem,
            role_dropdown: pooling.role_dropdown,
            fabric_switch: pooling.fabric_switch,
            build_switch: pooling.build_switch,
            build_caption: pooling.build_caption,
            ram_gib_spin: pooling.ram_gib_spin,
            ram_switch: pooling.ram_switch,
            ram_caption: pooling.ram_caption,
            nodes_box,
            pair_offer_box: pairing.pair_offer_box,
            pair_code_label: pairing.pair_code_label,
            pair_expiry_label: pairing.pair_expiry_label,
            pair_ip_entry: pairing.pair_ip_entry,
            pair_code_entry: pairing.pair_code_entry,
            pair_btn: pairing.pair_btn,
            secret_entry: pairing.secret_entry,
            llm_label: workloads.llm_label,
            gpu_label: workloads.gpu_label,
            status_line,
            worker_stop: RefCell::new(None),
            worker_handle: RefCell::new(None),
            runtime_state: RefCell::new(None),
            daemon_bind_error: RefCell::new(None),
            config_corrupt: Cell::new(initial_cfg_err.is_some()),
            pairing_gen: Cell::new(0),
            suppress_controls: Cell::new(false),
            fabric_busy: Cell::new(false),
            build_busy: Cell::new(false),
            ram_busy: Cell::new(false),
        }));

        surface.wire_pooling_signals(&refresh_btn);
        surface.wire_pairing_signals(&pairing.gen_code_btn, &pairing.copy_sec_btn, &pairing.save_sec_btn);
        surface.wire_workload_signals(&workloads.encode_btn, &workloads.offload_btn);
        if let Some(err) = initial_cfg_err {
            surface.set_status(&format!("Warning: cluster.toml could not be parsed ({err}); file left untouched."));
        } else {
            let needs_lan_port = !surface.0.config.borrow().paired_lan_peers.is_empty()
                || PairingOffer::load_valid(&PairingOffer::path(dirs)).is_some();
            if needs_lan_port {
                spawn_helper_best_effort(&["cluster-lan-port-open"]);
            }
            if surface.0.config.borrow().role != ClusterRole::Off {
                surface.start_worker_daemon();
            }
        }
        surface.sync_existing_pairing_offer();
        surface.refresh_topology();
        surface
    }

    /// Underlying GTK window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.0.window
    }

    /// Present the Compute Cluster window and probe live node topology.
    pub fn open(&self) {
        self.sync_existing_pairing_offer();
        self.refresh_topology();
        self.0.window.present();
    }

    /// Hide the Compute Cluster window.
    pub fn close(&self) {
        self.0.window.set_visible(false);
    }

    /// Toggle the Compute Cluster window (`true` = now visible).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.0.window.is_visible() {
            self.close();
            false
        } else {
            self.open();
            true
        }
    }

    /// Handle warm-socket `cluster` requests (`toggle`, `open`, `close`, `status`).
    ///
    /// # Errors
    /// Returns an error if `action` is unrecognized.
    pub fn handle_request(&self, action: &str) -> Result<serde_json::Value, String> {
        match action {
            "" | "toggle" => Ok(serde_json::json!({ "open": self.toggle() })),
            "open" => {
                self.open();
                Ok(serde_json::json!({ "open": true }))
            }
            "close" => {
                self.close();
                Ok(serde_json::json!({ "open": false }))
            }
            "reload" => {
                let cfg_path = ClusterConfig::path(&self.0.dirs);
                if let Ok(disk_cfg) = ClusterConfig::load(&cfg_path) {
                    self.0.config_corrupt.set(false);
                    if let Some(state) = self.0.runtime_state.borrow().as_ref() {
                        state.sync_config(&disk_cfg);
                    }
                    self.0.config.replace(disk_cfg);
                }
                self.refresh_topology();
                Ok(serde_json::json!({ "reloaded": true }))
            }
            "status" => {
                let cfg = self.0.config.borrow();
                let local_rpc = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
                let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
                let pool = ClusterPoolSummary::aggregate(std::slice::from_ref(&local));
                Ok(serde_json::json!({
                    "local": local,
                    "pool": pool,
                    "role": cfg.role,
                    "fabric_ipv4": cluster::cluster_fabric_ipv4(),
                    "ram_export_gib": cluster::local_ram_export_gib(),
                    "attached_ram_pools": cluster::local_attached_ram_pools(),
                    "build_pool": cluster::local_build_pool_status(),
                    "daemon_bind_error": *self.0.daemon_bind_error.borrow(),
                }))
            }
            other => Err(format!("cluster: unknown action {other:?} (toggle, open, close, status, reload)")),
        }
    }

    fn wire_pooling_signals(&self, refresh_btn: &gtk::Button) {
        {
            let this = self.clone();
            refresh_btn.connect_clicked(move |_| this.refresh_topology());
        }
        {
            let this = self.clone();
            self.0.role_dropdown.connect_selected_notify(move |dd| {
                if this.0.suppress_controls.get() {
                    return;
                }
                let role = match dd.selected() {
                    1 => ClusterRole::Coordinator,
                    2 => ClusterRole::Worker,
                    _ => ClusterRole::Off,
                };
                this.set_role(role);
            });
        }
        {
            let this = self.clone();
            self.0.fabric_switch.connect_state_set(move |_, want_on| {
                if this.0.suppress_controls.get() {
                    return glib::Propagation::Proceed;
                }
                if !this.0.fabric_busy.get() {
                    this.toggle_fabric(want_on);
                }
                glib::Propagation::Stop
            });
        }
        {
            let this = self.clone();
            self.0.build_switch.connect_state_set(move |_, want_on| {
                if this.0.suppress_controls.get() {
                    return glib::Propagation::Proceed;
                }
                if !this.0.build_busy.get() {
                    this.toggle_build_pool(want_on);
                }
                glib::Propagation::Stop
            });
        }
        {
            let this = self.clone();
            self.0.ram_switch.connect_state_set(move |_, want_on| {
                if this.0.suppress_controls.get() {
                    return glib::Propagation::Proceed;
                }
                if !this.0.ram_busy.get() {
                    this.toggle_ram_pool(want_on);
                }
                glib::Propagation::Stop
            });
        }
    }

    fn wire_pairing_signals(&self, gen_code_btn: &gtk::Button, copy_sec_btn: &gtk::Button, save_sec_btn: &gtk::Button) {
        {
            let this = self.clone();
            gen_code_btn.connect_clicked(move |_| this.generate_pairing_code());
        }
        {
            let this = self.clone();
            self.0.pair_btn.connect_clicked(move |_| this.submit_lan_pairing());
        }
        {
            let this = self.clone();
            self.0.pair_code_entry.connect_activate(move |_| this.submit_lan_pairing());
        }
        {
            let this = self.clone();
            copy_sec_btn.connect_clicked(move |_| {
                let txt = this.0.secret_entry.text().to_string();
                this.0.window.clipboard().set_text(&txt);
                this.set_status("Copied Thunderbolt cluster secret to clipboard.");
            });
        }
        {
            let this = self.clone();
            save_sec_btn.connect_clicked(move |_| {
                let txt = this.0.secret_entry.text().trim().to_owned();
                if txt.len() < 16 {
                    this.set_status("Cluster secret must be at least 16 characters.");
                    return;
                }
                if this.update_config(|c| {
                    c.shared_secret = txt;
                    Ok(())
                }) {
                    this.set_status("Saved Thunderbolt cluster secret (0600) to cluster.toml.");
                }
            });
        }
    }

    fn wire_workload_signals(&self, encode_btn: &gtk::Button, offload_btn: &gtk::Button) {
        {
            let this = self.clone();
            encode_btn.connect_clicked(move |_| this.pick_and_encode_media());
        }
        {
            let this = self.clone();
            offload_btn.connect_clicked(move |_| {
                if Path::new("/usr/bin/moonlight").is_file() {
                    let _ = Command::new("/usr/bin/moonlight").stdin(Stdio::null()).spawn();
                    this.set_status("Launched Moonlight for Thunderbolt GPU offload streaming.");
                } else {
                    this.set_status("Install `moonlight-qt` (included in NeoDesk OS) for GPU gaming offload.");
                }
            });
        }
    }

    fn set_status(&self, msg: &str) {
        self.0.status_line.set_label(msg);
        self.0.status_line.set_visible(!msg.is_empty());
    }

    /// M10: Atomically read-modify-write `cluster.toml` under `cluster.toml.lock` so UI edits
    /// NEVER clobber concurrent daemon pairing, Thunderbolt bootstrap, or revocation updates.
    fn update_config<F>(&self, mutate: F) -> bool
    where
        F: FnOnce(&mut ClusterConfig) -> Result<(), String>,
    {
        if self.0.config_corrupt.get() {
            self.set_status("Refusing to overwrite corrupt cluster.toml — fix or remove it first.");
            return false;
        }
        let path = ClusterConfig::path(&self.0.dirs);
        match ClusterConfig::update(&path, mutate) {
            Ok(updated) => {
                self.0.config_corrupt.set(false);
                if let Some(state) = self.0.runtime_state.borrow().as_ref() {
                    state.sync_config(&updated);
                }
                self.0.config.replace(updated);
                true
            }
            Err(err) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-shell: could not update cluster config {}: {err}",
                    path.display()
                );
                self.set_status(&format!("Warning: could not save cluster settings ({err})."));
                false
            }
        }
    }

    fn sync_existing_pairing_offer(&self) {
        let path = PairingOffer::path(&self.0.dirs);
        if let Some(offer) = PairingOffer::load_valid(&path) {
            if self.0.pair_code_label.label().as_str() != offer.code || !self.0.pair_offer_box.is_visible() {
                self.show_pairing_offer(offer, true);
            }
        } else {
            self.0.pair_offer_box.set_visible(false);
        }
    }

    fn generate_pairing_code(&self) {
        let offer = match PairingOffer::generate() {
            Ok(offer) => offer,
            Err(err) => {
                self.set_status(&format!("Could not generate pairing code ({err})."));
                return;
            }
        };
        let path = PairingOffer::path(&self.0.dirs);
        let saved = match offer.save(&path) {
            Ok(()) => true,
            Err(err) => {
                self.set_status(&format!("Could not save pairing offer ({err})."));
                false
            }
        };
        // H1: Ensure the authenticated control RPC listener is reachable on 0.0.0.0:44710 AND open
        // firewalld TCP :44710 on the LAN zone best-effort while a pairing offer is open.
        spawn_helper_best_effort(&["cluster-lan-port-open"]);
        if self.0.worker_stop.borrow().is_none() {
            self.start_worker_daemon();
        }
        if let Some(state) = self.0.runtime_state.borrow().as_ref() {
            state.set_pairing_offer(offer.clone());
        }
        self.show_pairing_offer(offer, saved);
        if saved {
            self.set_status("Generated single-use 6-digit pairing code (valid for 120 seconds, max 5 attempts).");
        }
    }

    fn show_pairing_offer(&self, offer: PairingOffer, saved_to_disk: bool) {
        let generation = self.0.pairing_gen.get().wrapping_add(1);
        self.0.pairing_gen.set(generation);
        self.0.pair_code_label.set_label(&offer.code);
        self.0.pair_expiry_label.set_label(&format!(
            "Expires in {}s — enter this code on the other NeoDesk device",
            offer.remaining_secs()
        ));
        self.0.pair_offer_box.set_visible(true);

        let cfg_path = ClusterConfig::path(&self.0.dirs);
        let baseline_peers: Vec<(String, String)> = ClusterConfig::load(&cfg_path)
            .map_or_else(|_| self.0.config.borrow().paired_lan_peers.clone(), |c| c.paired_lan_peers)
            .into_iter()
            .map(|p| (p.address, p.peer_token))
            .collect();

        let this = self.clone();
        let offer_path = PairingOffer::path(&self.0.dirs);
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if this.0.pairing_gen.get() != generation {
                return glib::ControlFlow::Break;
            }
            let remaining = offer.remaining_secs();
            if remaining == 0 {
                let _ = PairingOffer::load_valid(&offer_path);
                this.0.pair_offer_box.set_visible(false);
                this.set_status("Pairing code expired — generate a new one whenever you want to pair a device.");
                if this.0.config.borrow().paired_lan_peers.is_empty() {
                    spawn_helper_best_effort(&["cluster-lan-port-close"]);
                }
                return glib::ControlFlow::Break;
            }
            if saved_to_disk && PairingOffer::load_valid(&offer_path).is_none() {
                this.0.pair_offer_box.set_visible(false);
                let current_peers = ClusterConfig::load(&cfg_path)
                    .map(|c| c.paired_lan_peers)
                    .or_else(|_| this.0.runtime_state.borrow().as_ref().map(|st| st.paired_lan_peers()).ok_or(()))
                    .unwrap_or_else(|()| this.0.config.borrow().paired_lan_peers.clone());
                let (accepted, status_msg) = pairing_offer_disappeared_status(&baseline_peers, &current_peers);
                this.set_status(status_msg);
                if accepted {
                    this.refresh_topology();
                } else if current_peers.is_empty() {
                    spawn_helper_best_effort(&["cluster-lan-port-close"]);
                }
                return glib::ControlFlow::Break;
            }
            this.0
                .pair_expiry_label
                .set_label(&format!("Expires in {remaining}s — enter this code on the other NeoDesk device"));
            glib::ControlFlow::Continue
        });
    }

    fn submit_lan_pairing(&self) {
        let raw_ip = self.0.pair_ip_entry.text().trim().to_owned();
        let code = self.0.pair_code_entry.text().trim().to_owned();
        if raw_ip.is_empty() {
            self.set_status("Enter the other Ethernet device's IP address first.");
            return;
        }
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            self.set_status("Enter the 6-digit numeric pairing code shown on the other device.");
            return;
        }
        let control_port = self.0.config.borrow().control_port;
        let endpoint = if raw_ip.contains(':') { raw_ip } else { format!("{raw_ip}:{control_port}") };

        self.0.pair_btn.set_sensitive(false);
        self.set_status(&format!("Pairing with {endpoint}…"));

        let (tx, rx) = std::sync::mpsc::channel();
        let ep_bg = endpoint.clone();
        std::thread::spawn(move || {
            let _ = tx.send(cluster::pair_with_lan_peer(&ep_bg, &code, control_port, Duration::from_secs(5)));
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.pair_btn.set_sensitive(true);
            match res {
                Ok(paired) => {
                    let host = paired.hostname.clone();
                    let addr = paired.address.clone();
                    let cfg_path = ClusterConfig::path(&this.0.dirs);
                    match ClusterConfig::update(&cfg_path, |c| {
                        c.add_paired_lan_peer(paired.clone());
                        Ok(())
                    }) {
                        Ok(updated) => {
                            this.0.config_corrupt.set(false);
                            // H1: Immediately sync live running daemon config so bidirectional calls work at once!
                            if let Some(state) = this.0.runtime_state.borrow().as_ref() {
                                state.sync_config(&updated);
                            }
                            this.0.config.replace(updated);
                        }
                        Err(err) => {
                            this.0.config.borrow_mut().add_paired_lan_peer(paired);
                            if let Some(state) = this.0.runtime_state.borrow().as_ref() {
                                state.sync_config(&this.0.config.borrow());
                            }
                            let _ = writeln!(std::io::stderr(), "neodesk-shell: cluster.toml update failed: {err}");
                        }
                    }
                    let _ = cluster::notify_daemon_reload(None);
                    spawn_helper_best_effort(&["cluster-lan-port-open"]);
                    this.0.pair_ip_entry.set_text("");
                    this.0.pair_code_entry.set_text("");
                    this.set_status(&format!("Paired Ethernet device {host} ({addr}) — saved securely (0600)."));
                    this.refresh_topology();
                }
                Err(err) => {
                    this.set_status(&format!("Pairing with {endpoint} failed: {err}"));
                }
            }
            glib::ControlFlow::Break
        });
    }

    #[allow(clippy::too_many_lines)] // coordinates atomic disk/live revocation and surfaces helper cleanup warnings
    fn unpair_peer(&self, address: &str, hostname: &str) {
        let cfg_path = ClusterConfig::path(&self.0.dirs);
        let offer_path = PairingOffer::path(&self.0.dirs);
        let mut rotated_secret = false;
        let mut revoked_tb = false;
        let mut revoked_lan = false;
        let mut revoked_ips: Vec<String> = Vec::new();
        let (revoked_disk, lan_now_empty) = match ClusterConfig::update(&cfg_path, |c| {
            let outcome = c.revoke_peer_detailed(address)?;
            rotated_secret = outcome.rotated_secret;
            revoked_tb = outcome.revoked_thunderbolt;
            revoked_lan = outcome.revoked_lan;
            revoked_ips = outcome.revoked_ips;
            Ok(())
        }) {
            Ok(updated) => {
                let empty = updated.paired_lan_peers.is_empty();
                self.0.config_corrupt.set(false);
                if let Some(state) = self.0.runtime_state.borrow().as_ref() {
                    state.sync_config(&updated);
                }
                self.0.config.replace(updated);
                (true, empty)
            }
            Err(err) if err.contains("ambiguous hostname") => {
                self.set_status(&err);
                return;
            }
            Err(err) => {
                // Still revoke live in-memory and daemon sessions immediately even when cluster.toml cannot be written!
                let live_evicted = self.0.runtime_state.borrow().as_ref().is_some_and(|st| st.revoke_peer(address))
                    | cluster::notify_daemon_revoke(address, None);
                self.0.config_corrupt.set(true);
                if live_evicted {
                    self.set_status(&format!(
                        "Live access revoked, but failed to persist to cluster.toml: {err} — peer may reconnect after restart."
                    ));
                } else {
                    self.set_status(&format!(
                        "Failed to persist revocation to cluster.toml: {err} — live access could not be confirmed revoked."
                    ));
                }
                return;
            }
        };
        let revoked_live = self.0.runtime_state.borrow().as_ref().is_some_and(|st| st.revoke_peer(address));
        let revoked_sock = cluster::notify_daemon_revoke(address, None);
        if revoked_disk || revoked_live || revoked_sock {
            // H1: Close LAN firewall port best-effort when unpairing the last LAN peer with no active offer.
            if revoked_lan && lan_now_empty && PairingOffer::load_valid(&offer_path).is_none() {
                spawn_helper_best_effort(&["cluster-lan-port-close"]);
            }
            // H3 + Should-Fix #4: Clean up active Thunderbolt RAM exports/attachments and rotate build-pool keys
            // on TB revocation, surfacing any refusal (e.g. active peer on port 4420) explicitly in the UI status bar!
            if revoked_tb {
                let dirs = self.0.dirs.clone();
                let ips_bg = revoked_ips;
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let mut detach_errors: Vec<(String, String)> = Vec::new();
                    for (attached_ip, _) in cluster::local_attached_ram_pools() {
                        if ips_bg.contains(&attached_ip)
                            && let Err(err) = run_pkexec_helper(&["cluster-ram-detach", &attached_ip], None)
                        {
                            detach_errors.push((attached_ip, err));
                        }
                    }
                    let mut ram_unexported = false;
                    let mut unexport_error: Option<String> = None;
                    if cluster::local_ram_export_gib() > 0 {
                        match run_pkexec_helper(&["cluster-ram-unexport"], None) {
                            Ok(_) => ram_unexported = true,
                            Err(err) => unexport_error = Some(err),
                        }
                    }
                    let mut build_stopped = false;
                    let mut build_error: Option<String> = None;
                    if cluster::local_build_pool_status().is_some() {
                        match run_pkexec_helper(&["cluster-build-down"], None) {
                            Ok(_) => {
                                build_stopped = true;
                                let _ = cluster::restore_user_sccache_config(&dirs);
                            }
                            Err(err) => build_error = Some(err),
                        }
                    }
                    let warnings = format_revocation_cleanup_warnings(
                        &detach_errors,
                        unexport_error.as_deref(),
                        build_error.as_deref(),
                    );
                    let _ = tx.send(RevokeCleanupReport { warnings, ram_unexported, build_stopped });
                });

                let ui = self.clone();
                glib::timeout_add_local(Duration::from_millis(60), move || {
                    let Ok(report) = rx.try_recv() else {
                        return glib::ControlFlow::Continue;
                    };
                    if report.ram_unexported || report.build_stopped {
                        let _ = ui.update_config(|c| {
                            if report.ram_unexported {
                                c.ram_pool_export_gib = 0;
                            }
                            if report.build_stopped {
                                c.build_pool_role = None;
                            }
                            Ok(())
                        });
                    }
                    if !report.warnings.is_empty() {
                        ui.set_status(&report.warnings.join(" "));
                    }
                    ui.refresh_topology();
                    glib::ControlFlow::Break
                });
            }
            if rotated_secret {
                self.set_status(&format!(
                    "Revoked Thunderbolt peer {hostname} ({address}), rotated cluster secret, and blocked auto-rejoin."
                ));
            } else if revoked_tb {
                self.set_status(&format!(
                    "Revoked Thunderbolt peer {hostname} ({address}) — invalidated its per-peer token and blocked its node ID and IP from rejoining."
                ));
            } else {
                self.set_status(&format!("Unpaired {hostname} ({address}) and revoked its access token immediately."));
            }
            self.refresh_topology();
        }
    }

    fn unrevoke_peer(&self, target: &str, label: &str) {
        let cfg_path = ClusterConfig::path(&self.0.dirs);
        let mut removed_disk = false;
        if let Ok(updated) = ClusterConfig::update(&cfg_path, |c| {
            removed_disk = c.unrevoke_peer(target);
            Ok(())
        }) {
            self.0.config_corrupt.set(false);
            if let Some(state) = self.0.runtime_state.borrow().as_ref() {
                state.sync_config(&updated);
            }
            self.0.config.replace(updated);
        } else {
            removed_disk = self.0.config.borrow_mut().unrevoke_peer(target);
        }
        let removed_live = self.0.runtime_state.borrow().as_ref().is_some_and(|st| st.unrevoke_peer(target));
        let removed_sock = cluster::notify_daemon_unrevoke(target, None);
        let _ = cluster::notify_daemon_reload(None);
        if removed_disk || removed_live || removed_sock {
            self.set_status(&format!("Allowed {label} again — it can now rejoin over Thunderbolt or be paired again."));
            self.refresh_topology();
        }
    }

    fn set_role(&self, role: ClusterRole) {
        let _ = self.update_config(|c| {
            c.role = role;
            Ok(())
        });
        self.stop_worker_daemon();
        if matches!(role, ClusterRole::Worker | ClusterRole::Coordinator) {
            self.start_worker_daemon();
        } else {
            self.0.daemon_bind_error.replace(None);
            self.set_status("Cluster node switched to Off (Standalone).");
        }
        self.refresh_topology();
    }

    fn stop_worker_daemon(&self) {
        if let Some(flag) = self.0.worker_stop.borrow_mut().take() {
            flag.store(true, Ordering::Relaxed);
        }
        // H7: Join the old daemon thread cleanly so its TcpListener socket is closed before rebinding.
        if let Some(handle) = self.0.worker_handle.borrow_mut().take() {
            let _ = handle.join();
        }
        self.0.runtime_state.borrow_mut().take();
    }

    fn start_worker_daemon(&self) {
        self.stop_worker_daemon();
        let cfg = self.0.config.borrow().clone();
        let cfg_path = ClusterConfig::path(&self.0.dirs);
        let offer_path = PairingOffer::path(&self.0.dirs);
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, Some(cfg_path), Some(offer_path)));
        state.set_control_socket_path(cluster::daemon_control_socket_path());
        let stop = Arc::new(AtomicBool::new(false));
        let bg_stop = Arc::clone(&stop);
        let bg_state = Arc::clone(&state);
        self.0.worker_stop.replace(Some(stop));
        self.0.runtime_state.replace(Some(state));
        self.0.daemon_bind_error.replace(None);

        // H1 + B5: Bind the authenticated control RPC listener on 0.0.0.0:44710 so BOTH Thunderbolt
        // and explicit Ethernet LAN pairing/paired peers can connect, while ggml-rpc-server,
        // nvmet-tcp, sccache-dist, and UDP :44711 remain 100% locked to nd-cluster0 (10.240.x.y).
        let rpc_port = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
        let control_port = cfg.control_port;
        let role_name = match cfg.role {
            ClusterRole::Coordinator => "Coordinator",
            ClusterRole::Worker => "Worker",
            ClusterRole::Off => "Pairing Listener",
        };
        let (bound_tx, bound_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            if let Err(err) = cluster::run_worker_daemon_with_notify(
                "0.0.0.0",
                control_port,
                rpc_port,
                &bg_state,
                &bg_stop,
                Some(bound_tx),
            ) {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-shell: cluster daemon on 0.0.0.0:{control_port} stopped: {err}"
                );
            }
        });
        self.0.worker_handle.replace(Some(handle));
        self.set_status(&format!("Starting {role_name} on 0.0.0.0:{control_port}…"));

        // H7: Wait for actual TcpListener::bind result and surface bind errors visibly in the UI badge.
        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(25), move || match bound_rx.try_recv() {
            Ok(Ok(addr)) => {
                this.0.daemon_bind_error.replace(None);
                this.set_status(&format!("Active as {role_name} on {addr} (authenticated control RPC)."));
                this.refresh_topology();
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                this.0.daemon_bind_error.replace(Some(err.clone()));
                this.0.fabric_pill.set_label("Bind Error");
                this.0.fabric_pill.set_tooltip_text(Some(&err));
                this.0.fabric_pill.remove_css_class("cl-pill-ok");
                this.0.fabric_pill.remove_css_class("cl-pill-dim");
                this.0.fabric_pill.add_css_class("cl-pill-warn");
                this.set_status(&format!("Cluster daemon failed to bind port {control_port}: {err}"));
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }

    fn toggle_fabric(&self, want_on: bool) {
        self.0.fabric_busy.set(true);
        self.0.fabric_switch.set_sensitive(false);
        self.set_status(if want_on {
            "Bringing up Thunderbolt direct fabric (nd-cluster0, 65520 MTU)…"
        } else {
            "Shutting down Thunderbolt direct fabric…"
        });

        let cidr = cluster::local_fabric_cidr();
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let res = if want_on {
                run_pkexec_helper(&["cluster-fabric-up", &cidr], None)
            } else {
                run_pkexec_helper(&["cluster-fabric-down"], None)
            };
            let _ = tx.send(res);
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.fabric_busy.set(false);
            this.0.fabric_switch.set_sensitive(true);
            match res {
                Ok(_) => {
                    this.set_status(if want_on {
                        "Thunderbolt fabric (nd-cluster0, 65520 MTU) is live — direct cables auto-link."
                    } else {
                        "Thunderbolt direct fabric shut down cleanly."
                    });
                    if this.0.worker_stop.borrow().is_some() {
                        this.stop_worker_daemon();
                        this.start_worker_daemon();
                    }
                }
                Err(err) => {
                    this.set_status(&format!("Thunderbolt fabric action failed: {err}"));
                }
            }
            this.refresh_topology();
            glib::ControlFlow::Break
        });
    }

    fn toggle_build_pool(&self, want_on: bool) {
        let cfg = self.0.config.borrow().clone();
        if !want_on {
            self.run_build_pool_action(false, None);
            return;
        }
        let Some(local_ip) = cluster::cluster_fabric_ipv4() else {
            self.set_status("Enable the Thunderbolt Direct Fabric first to start Distributed Builds.");
            self.refresh_topology();
            return;
        };
        if cfg.role == ClusterRole::Worker {
            let Some(sched_ip) = find_coordinator_scheduler_ip(&self.0.last_nodes.borrow()) else {
                self.set_status(
                    "Enable Distributed Builds on your Coordinator first, or switch this device to Coordinator.",
                );
                self.refresh_topology();
                return;
            };
            let coord_ep = format!("{sched_ip}:{}", cfg.control_port);
            let join_secret = cfg.secret_for_endpoint(&coord_ep).unwrap_or(&cfg.shared_secret).to_owned();
            self.run_build_pool_action(
                true,
                Some(BuildUpSpec {
                    as_worker: true,
                    sched_ip,
                    local_ip,
                    control_port: cfg.control_port,
                    secret: join_secret,
                }),
            );
        } else {
            self.run_build_pool_action(
                true,
                Some(BuildUpSpec {
                    as_worker: false,
                    sched_ip: local_ip.clone(),
                    local_ip,
                    control_port: cfg.control_port,
                    secret: String::new(),
                }),
            );
        }
    }

    fn run_build_pool_action(&self, want_on: bool, up_spec: Option<BuildUpSpec>) {
        self.0.build_busy.set(true);
        self.0.build_switch.set_sensitive(false);
        self.set_status(if want_on {
            "Starting unified distributed builds (sccache-dist)…"
        } else {
            "Stopping distributed builds…"
        });

        let dirs = self.0.dirs.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<Option<String>, String>>();
        std::thread::spawn(move || {
            let res = if let Some(spec) = up_spec {
                if spec.as_worker {
                    let coord_ep = format!("{}:{}", spec.sched_ip, spec.control_port);
                    cluster::request_build_pool_join(&coord_ep, &spec.secret, &spec.local_ip, Duration::from_secs(5))
                        .and_then(|creds| {
                            let stdin = format!(
                                "server_jwt_token={}\nclient_token={}\n",
                                creds.server_jwt_token, creds.client_token
                            );
                            run_pkexec_helper(
                                &["cluster-build-up", "worker", &spec.sched_ip, &spec.local_ip],
                                Some(&stdin),
                            )
                            .and_then(|stdout| {
                                let tok = cluster::parse_helper_client_token(&stdout).unwrap_or(creds.client_token);
                                cluster::install_user_sccache_config(&dirs, &spec.sched_ip, &tok)?;
                                Ok(Some("worker".to_owned()))
                            })
                        })
                } else {
                    run_pkexec_helper(&["cluster-build-up", "coordinator", &spec.sched_ip, &spec.local_ip], None)
                        .and_then(|stdout| {
                            // M5: Write ~/.config/sccache/config as the unprivileged user with 0600 atomic create + backup.
                            if let Some(tok) = cluster::parse_helper_client_token(&stdout) {
                                cluster::install_user_sccache_config(&dirs, &spec.local_ip, &tok)?;
                            }
                            Ok(Some("coordinator".to_owned()))
                        })
                }
            } else {
                run_pkexec_helper(&["cluster-build-down"], None).and_then(|_| {
                    cluster::restore_user_sccache_config(&dirs)?;
                    Ok(None)
                })
            };
            let _ = tx.send(res);
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.build_busy.set(false);
            this.0.build_switch.set_sensitive(true);
            match res {
                Ok(new_role) => {
                    let msg = match new_role.as_deref() {
                        Some("coordinator") => {
                            "Distributed builds live as Coordinator — linked nodes share build slots."
                        }
                        Some(_) => "Joined Coordinator's distributed build pool — contributing CPU build slots.",
                        None => "Distributed builds stopped and runtime build keys cleared.",
                    };
                    let _ = this.update_config(|c| {
                        c.build_pool_role = new_role;
                        Ok(())
                    });
                    this.set_status(msg);
                }
                Err(err) => {
                    this.set_status(&format!("Distributed builds action failed: {err}"));
                }
            }
            this.refresh_topology();
            glib::ControlFlow::Break
        });
    }

    fn toggle_ram_pool(&self, want_on: bool) {
        let role = self.0.config.borrow().role;
        if role == ClusterRole::Coordinator {
            self.toggle_coordinator_ram_attach(want_on);
        } else {
            self.toggle_worker_ram_export(want_on);
        }
    }

    fn toggle_worker_ram_export(&self, want_on: bool) {
        let requested_gib = if want_on {
            let host_max = cluster::max_ram_export_gib_for_host();
            if host_max == 0 {
                self.set_status("Not enough free RAM available right now to safely export a remote RAM tier.");
                self.refresh_topology();
                return;
            }
            if cluster::cluster_fabric_ipv4().is_none() {
                self.set_status("Enable the Thunderbolt Direct Fabric first to pool Remote RAM.");
                self.refresh_topology();
                return;
            }
            u32::try_from(self.0.ram_gib_spin.value_as_int()).unwrap_or(1).clamp(1, host_max)
        } else {
            0
        };

        // BLOCKER #2: NEVER invoke `cluster-ram-export` without a single verified peer `nvme_hostnqn`!
        let allowed_hostnqn = if want_on {
            match find_export_target_hostnqn(&self.0.last_nodes.borrow()) {
                Ok(nqn) => Some(nqn),
                Err(msg) => {
                    self.set_status(&msg);
                    self.refresh_topology();
                    return;
                }
            }
        } else {
            None
        };

        self.0.ram_busy.set(true);
        self.0.ram_switch.set_sensitive(false);
        let pending_msg = if want_on {
            format!("Exporting {requested_gib} GiB spare RAM over Thunderbolt…")
        } else {
            "Releasing exported remote RAM tier…".to_owned()
        };
        self.set_status(&pending_msg);

        let (tx, rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        std::thread::spawn(move || {
            let res = if want_on {
                let gib_str = requested_gib.to_string();
                let nqn = allowed_hostnqn.as_deref().unwrap_or("");
                run_pkexec_helper(&["cluster-ram-export", &gib_str, nqn], None).map(|_| requested_gib)
            } else {
                run_pkexec_helper(&["cluster-ram-unexport"], None).map(|_| 0)
            };
            let _ = tx.send(res);
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.ram_busy.set(false);
            this.0.ram_switch.set_sensitive(true);
            match res {
                Ok(gib) => {
                    let _ = this.update_config(|c| {
                        c.ram_pool_export_gib = gib;
                        Ok(())
                    });
                    let done_msg = if gib > 0 {
                        format!("Exporting {gib} GiB kernel RAM tier over Thunderbolt (nd-cluster0).")
                    } else {
                        "Remote RAM export stopped — host memory released.".to_owned()
                    };
                    this.set_status(&done_msg);
                }
                Err(err) => {
                    this.set_status(&format!("Remote RAM pool action failed: {err}"));
                }
            }
            this.refresh_topology();
            glib::ControlFlow::Break
        });
    }

    fn toggle_coordinator_ram_attach(&self, want_on: bool) {
        // M1: Track and attach ALL linked Thunderbolt peers exporting RAM (1..N linear scaling),
        // and cleanly detach EVERY attached peer on toggle-off.
        let op = if want_on {
            let already_attached: Vec<String> =
                cluster::local_attached_ram_pools().into_iter().map(|(ip, _)| ip).collect();
            let all_exporters = find_all_ram_peer_ips(&self.0.last_nodes.borrow());
            let pending: Vec<String> = all_exporters.into_iter().filter(|ip| !already_attached.contains(ip)).collect();
            if pending.is_empty() {
                if already_attached.is_empty() {
                    self.set_status(
                        "No Thunderbolt worker exporting RAM found yet. Turn on Pooled Remote RAM on a linked worker first.",
                    );
                } else {
                    self.set_status(&format!(
                        "All {} exporting peer RAM tier(s) are already attached.",
                        already_attached.len()
                    ));
                }
                self.refresh_topology();
                return;
            }
            RamAttachOp::Attach(pending)
        } else {
            let ips: Vec<String> = cluster::local_attached_ram_pools().into_iter().map(|(ip, _)| ip).collect();
            let also_unexport = cluster::local_ram_export_gib() > 0;
            if ips.is_empty() && !also_unexport {
                self.refresh_topology();
                return;
            }
            RamAttachOp::Detach { ips, also_unexport }
        };

        self.0.ram_busy.set(true);
        self.0.ram_switch.set_sensitive(false);
        self.set_status(if want_on {
            "Attaching peer remote RAM tier(s) over Thunderbolt…"
        } else {
            "Detaching all remote RAM tiers…"
        });

        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let res = match op {
                RamAttachOp::Attach(ips) => {
                    let mut attached = Vec::new();
                    let mut errors = Vec::new();
                    for ip in &ips {
                        match run_pkexec_helper(&["cluster-ram-attach", ip], None) {
                            Ok(_) => attached.push(ip.clone()),
                            Err(err) => errors.push(format!("{ip}: {err}")),
                        }
                    }
                    if errors.is_empty() {
                        Ok(format!(
                            "Attached {} remote RAM tier(s) ({}) over Thunderbolt.",
                            attached.len(),
                            attached.join(", ")
                        ))
                    } else if attached.is_empty() {
                        Err(errors.join("; "))
                    } else {
                        Ok(format!(
                            "Attached {} ({}); failed: {}",
                            attached.len(),
                            attached.join(", "),
                            errors.join("; ")
                        ))
                    }
                }
                RamAttachOp::Detach { ips, also_unexport } => {
                    let mut errors = Vec::new();
                    for ip in &ips {
                        if let Err(err) = run_pkexec_helper(&["cluster-ram-detach", ip], None) {
                            errors.push(format!("{ip}: {err}"));
                        }
                    }
                    if also_unexport && let Err(err) = run_pkexec_helper(&["cluster-ram-unexport"], None) {
                        errors.push(err);
                    }
                    if errors.is_empty() {
                        Ok(format!("Detached {} remote RAM tier(s) cleanly.", ips.len()))
                    } else {
                        Err(errors.join("; "))
                    }
                }
            };
            let _ = tx.send(res);
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.ram_busy.set(false);
            this.0.ram_switch.set_sensitive(true);
            match res {
                Ok(msg) => this.set_status(&msg),
                Err(err) => this.set_status(&format!("Remote RAM tier action failed: {err}")),
            }
            this.refresh_topology();
            glib::ControlFlow::Break
        });
    }

    fn refresh_topology(&self) {
        let cfg_path = ClusterConfig::path(&self.0.dirs);
        if cfg_path.is_file() {
            match ClusterConfig::load(&cfg_path) {
                Ok(disk_cfg) => {
                    self.0.config_corrupt.set(false);
                    // H1: Keep live running daemon in sync with any newly accepted LAN peers on disk.
                    if let Some(state) = self.0.runtime_state.borrow().as_ref() {
                        state.sync_config(&disk_cfg);
                    }
                    self.0.config.replace(disk_cfg);
                }
                Err(err) => {
                    self.0.config_corrupt.set(true);
                    self.set_status(&format!("Warning: cluster.toml parse error ({err}) — file kept untouched."));
                }
            }
        }
        let cfg = self.0.config.borrow().clone();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<ClusterNodeInfo>>();
        std::thread::spawn(move || {
            let local_rpc = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
            let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
            let mut nodes = vec![local];
            let mut seen_ips: Vec<String> = Vec::new();
            for (ep, sec, _transport) in cfg.trusted_pool_endpoints() {
                if let Ok(info) = cluster::probe_peer(&ep, &sec, Duration::from_secs(2))
                    && !seen_ips.contains(&info.address)
                {
                    seen_ips.push(info.address.clone());
                    nodes.push(info);
                }
            }
            if cluster::cluster_fabric_ipv4().is_some() {
                for disc in cluster::discover_thunderbolt_peers(&cfg, Duration::from_millis(250)) {
                    if !seen_ips.contains(&disc.address) {
                        let ep = format!("{}:{}", disc.address, disc.control_port);
                        let tok = cfg.secret_for_endpoint(&ep).unwrap_or(&cfg.shared_secret);
                        if let Ok(info) = cluster::probe_peer(&ep, tok, Duration::from_secs(1)) {
                            seen_ips.push(info.address.clone());
                            nodes.push(info);
                        }
                    }
                }
            }
            let _ = tx.send(nodes);
        });

        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            let Ok(nodes) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.apply_topology(&nodes);
            glib::ControlFlow::Break
        });
    }

    fn apply_topology(&self, nodes: &[ClusterNodeInfo]) {
        self.0.last_nodes.replace(nodes.to_vec());
        let pool = ClusterPoolSummary::aggregate(nodes);
        let bridge_up = nodes.first().is_some_and(|n| n.fabric_bridge_up);
        let build_status = cluster::local_build_pool_status();
        let exported_gib = cluster::local_ram_export_gib();
        let attached_ram = cluster::local_attached_ram_pools();
        let (role, shared_secret) = {
            let cfg = self.0.config.borrow();
            (cfg.role, cfg.shared_secret.clone())
        };
        let ram_active = if role == ClusterRole::Coordinator { !attached_ram.is_empty() } else { exported_gib > 0 };

        self.sync_pooling_controls(&ControlSync {
            role,
            shared_secret: &shared_secret,
            bridge_up,
            build_active: build_status.is_some(),
            ram_active,
            exported_gib,
        });

        if let Some(bind_err) = self.0.daemon_bind_error.borrow().as_deref() {
            self.0.fabric_pill.set_label("Bind Error");
            self.0.fabric_pill.set_tooltip_text(Some(bind_err));
            self.0.fabric_pill.remove_css_class("cl-pill-ok");
            self.0.fabric_pill.remove_css_class("cl-pill-dim");
            self.0.fabric_pill.add_css_class("cl-pill-warn");
        } else if bridge_up {
            self.0.fabric_pill.set_label(&format!("{CLUSTER_BRIDGE} · 64K MTU"));
            self.0.fabric_pill.set_tooltip_text(Some(&format!("{CLUSTER_BRIDGE} Live ({CLUSTER_MTU} MTU)")));
            self.0.fabric_pill.remove_css_class("cl-pill-dim");
            self.0.fabric_pill.remove_css_class("cl-pill-warn");
            self.0.fabric_pill.add_css_class("cl-pill-ok");
        } else {
            self.0.fabric_pill.set_label("Standalone");
            self.0.fabric_pill.remove_css_class("cl-pill-ok");
            self.0.fabric_pill.remove_css_class("cl-pill-warn");
            self.0.fabric_pill.add_css_class("cl-pill-dim");
        }

        if let Some(status) = build_status {
            self.0.build_caption.set_label(&format!(
                "Active ({}) · {} local slots · scheduler {}",
                status.role, status.build_slots, status.scheduler
            ));
        } else {
            self.0.build_caption.set_label("Split a single build across all linked nodes' CPU cores simultaneously");
        }

        let host_max = cluster::max_ram_export_gib_for_host().max(1);
        let ram_text = if role == ClusterRole::Coordinator {
            if attached_ram.is_empty() {
                "Attach spare RAM exported by linked Thunderbolt workers as a fast memory tier".to_owned()
            } else {
                let ips: Vec<&str> = attached_ram.iter().map(|(ip, _)| ip.as_str()).collect();
                format!("Attached remote RAM tier from {} over Thunderbolt", ips.join(", "))
            }
        } else if exported_gib > 0 {
            format!("Exporting {exported_gib} GiB over Thunderbolt (max {host_max} GiB for this host)")
        } else {
            format!("Share spare RAM over 40 Gbps Thunderbolt (up to {host_max} GiB on this host)")
        };
        self.0.ram_caption.set_label(&ram_text);

        self.apply_pool_stats(&pool);
        self.render_devices(nodes);
    }

    fn sync_pooling_controls(&self, sync: &ControlSync<'_>) {
        self.0.suppress_controls.set(true);
        self.0.role_dropdown.set_selected(role_index(sync.role));
        self.0.fabric_switch.set_active(sync.bridge_up);
        self.0.fabric_switch.set_state(sync.bridge_up);
        self.0.build_switch.set_active(sync.build_active);
        self.0.build_switch.set_state(sync.build_active);
        self.0.ram_switch.set_active(sync.ram_active);
        self.0.ram_switch.set_state(sync.ram_active);
        let host_max = cluster::max_ram_export_gib_for_host().max(1);
        self.0.ram_gib_spin.set_range(1.0, f64::from(host_max));
        if sync.exported_gib > 0 && !self.0.ram_gib_spin.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            self.0.ram_gib_spin.set_value(f64::from(sync.exported_gib.min(host_max)));
        }
        self.0.ram_gib_spin.set_sensitive(sync.role != ClusterRole::Coordinator);
        if !self.0.secret_entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
            && self.0.secret_entry.text().as_str() != sync.shared_secret
        {
            self.0.secret_entry.set_text(sync.shared_secret);
        }
        self.0.suppress_controls.set(false);
    }

    fn apply_pool_stats(&self, pool: &ClusterPoolSummary) {
        self.0.stat_nodes.set_label(&pool.node_count.to_string());
        self.0.stat_cores.set_label(&format!("{} / {}", pool.total_cpu_cores, pool.total_build_slots));

        #[allow(clippy::cast_precision_loss)]
        let ram_gib = pool.total_ram_mib as f64 / 1024.0;
        self.0.stat_memory.set_label(&format!("{ram_gib:.1} GiB"));
        if pool.pooled_remote_ram_gib > 0 {
            self.0.stat_remote_ram.set_label(&format!("+ {} GiB Remote RAM", pool.pooled_remote_ram_gib));
            self.0.stat_remote_ram.set_visible(true);
        } else {
            self.0.stat_remote_ram.set_visible(false);
        }

        let vram_str = if pool.total_vram_mib > 0 && pool.total_vram_mib < 1024 {
            format!("{} MiB", pool.total_vram_mib)
        } else {
            #[allow(clippy::cast_precision_loss)]
            let vram_gib = pool.total_vram_mib as f64 / 1024.0;
            format!("{vram_gib:.1} GiB")
        };
        self.0.stat_gpu_mem.set_label(&vram_str);

        if pool.node_count <= 1 && pool.llm_rpc_endpoints.is_empty() {
            self.0
                .llm_label
                .set_label("Unified LLM Pool: enable Worker or Coordinator mode to combine GPUs (`neodesk cluster llm <model.gguf>`).");
        } else {
            let fastest = pool.strongest_gpu_node.as_deref().unwrap_or("Local GPU");
            self.0.llm_label.set_label(&format!(
                "Unified LLM Pool: {} node(s) · {} VRAM · Fastest: {fastest} (`neodesk cluster llm <model.gguf>`)",
                pool.node_count, vram_str
            ));
        }
        self.0.gpu_label.set_label(&format!(
            "Strongest GPU Offload Node: {}",
            pool.strongest_gpu_node.as_deref().unwrap_or("Local GPU")
        ));
    }

    fn render_devices(&self, nodes: &[ClusterNodeInfo]) {
        while let Some(child) = self.0.nodes_box.first_child() {
            self.0.nodes_box.remove(&child);
        }
        let mut online_addrs: Vec<&str> = Vec::with_capacity(nodes.len());
        for (idx, node) in nodes.iter().enumerate() {
            online_addrs.push(node.address.as_str());
            self.0.nodes_box.append(&self.build_online_device_row(idx, node));
        }

        let (paired_lan, revoked_entries) = {
            let cfg = self.0.config.borrow();
            (cfg.paired_lan_peers.clone(), collect_revoked_display_entries(&cfg))
        };
        for peer in &paired_lan {
            if !online_addrs.iter().any(|&addr| addr == peer.address) {
                self.0.nodes_box.append(&self.build_offline_lan_row(peer));
            }
        }
        if !revoked_entries.is_empty() {
            self.0.nodes_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            self.0.nodes_box.append(&wrap_label("REVOKED DEVICES", "cl-section"));
            for entry in &revoked_entries {
                self.0.nodes_box.append(&self.build_revoked_device_row(entry));
            }
        }
    }

    fn build_online_device_row(&self, idx: usize, node: &ClusterNodeInfo) -> gtk::Box {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["cl-device-row"])
            .build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        let name = wrap_label(&node.hostname, "cl-row-title");
        name.set_hexpand(true);
        top.append(&name);

        let badges =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).valign(gtk::Align::Center).build();
        if idx == 0 {
            badges.append(&gtk::Label::builder().label("This Device").css_classes(["cl-pill-accent"]).build());
            if node.fabric_bridge_up {
                badges.append(&gtk::Label::builder().label("Thunderbolt").css_classes(["cl-pill-ok"]).build());
            }
        } else if node.transport == ClusterTransport::Thunderbolt {
            let pill = gtk::Label::builder()
                .label("Thunderbolt")
                .css_classes(["cl-pill-ok"])
                .tooltip_text("Auto-linked over physical Thunderbolt cable")
                .build();
            let revoke_btn = gtk::Button::builder()
                .label("Unpair")
                .css_classes(["destructive-action", "cl-compact-btn"])
                .tooltip_text(
                    "Immediately revoke this Thunderbolt peer's token and block its IP and node ID from auto-rejoining",
                )
                .build();
            let this = self.clone();
            let addr = node.address.clone();
            let host = node.hostname.clone();
            revoke_btn.connect_clicked(move |_| this.unpair_peer(&addr, &host));
            badges.append(&pill);
            badges.append(&revoke_btn);
        } else {
            let pill = gtk::Label::builder()
                .label("Ethernet · Paired")
                .css_classes(["cl-pill-warn"])
                .tooltip_text("Explicitly paired over Ethernet/LAN")
                .build();
            let unpair_btn = gtk::Button::builder()
                .label("Unpair")
                .css_classes(["destructive-action", "cl-compact-btn"])
                .tooltip_text("Immediately revoke this Ethernet device's cluster access")
                .build();
            let this = self.clone();
            let addr = node.address.clone();
            let host = node.hostname.clone();
            unpair_btn.connect_clicked(move |_| this.unpair_peer(&addr, &host));
            badges.append(&pill);
            badges.append(&unpair_btn);
        }
        top.append(&badges);

        let gpu_str = node.gpus.first().map_or_else(|| "CPU only".to_owned(), |g| g.name.clone());
        let rtt_str = if node.rtt_us == 0 {
            "local".to_owned()
        } else {
            #[allow(clippy::cast_precision_loss)]
            let ms = node.rtt_us as f64 / 1000.0;
            format!("{ms:.2} ms")
        };
        #[allow(clippy::cast_precision_loss)]
        let node_ram = node.ram_total_mib as f64 / 1024.0;
        let mut details = vec![format!("{} CPU", node.cpu_cores), format!("{node_ram:.1} GiB RAM"), gpu_str, rtt_str];
        if node.build_slots > 0 {
            details.push(format!("{} build slots", node.build_slots));
        }
        if node.ram_pool_export_gib > 0 {
            details.push(format!("+{} GiB RAM pool", node.ram_pool_export_gib));
        }
        let hw = wrap_label(&details.join(" · "), "cl-subtitle");

        row.append(&top);
        row.append(&hw);
        row
    }

    fn build_offline_lan_row(&self, peer: &PairedLanPeer) -> gtk::Box {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["cl-device-row"])
            .build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        let name = wrap_label(&peer.hostname, "cl-row-title");
        name.set_hexpand(true);
        top.append(&name);

        let badges =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).valign(gtk::Align::Center).build();
        badges.append(&gtk::Label::builder().label("Ethernet · Paired").css_classes(["cl-pill-dim"]).build());
        let unpair_btn = gtk::Button::builder()
            .label("Unpair")
            .css_classes(["destructive-action", "cl-compact-btn"])
            .tooltip_text("Revoke this Ethernet device's cluster access")
            .build();
        let this = self.clone();
        let addr = peer.address.clone();
        let host = peer.hostname.clone();
        unpair_btn.connect_clicked(move |_| this.unpair_peer(&addr, &host));
        badges.append(&unpair_btn);
        top.append(&badges);

        let hw = wrap_label(&format!("{} · Offline (paired)", peer.endpoint()), "cl-subtitle");
        row.append(&top);
        row.append(&hw);
        row
    }

    fn build_revoked_device_row(&self, entry: &RevokedDisplayEntry) -> gtk::Box {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["cl-device-row"])
            .build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        let name = wrap_label(&entry.title, "cl-row-title");
        name.set_hexpand(true);
        top.append(&name);

        let badges =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).valign(gtk::Align::Center).build();
        badges.append(&gtk::Label::builder().label("Revoked").css_classes(["cl-pill-dim"]).build());
        let allow_btn = gtk::Button::builder()
            .label("Allow again")
            .css_classes(["cl-compact-btn"])
            .tooltip_text("Remove this peer from the revoked list so it can rejoin over Thunderbolt or be re-paired")
            .build();
        let this = self.clone();
        let target = entry.target.clone();
        let title = entry.title.clone();
        allow_btn.connect_clicked(move |_| this.unrevoke_peer(&target, &title));
        badges.append(&allow_btn);
        top.append(&badges);

        let sub = wrap_label(&entry.subtitle, "cl-subtitle");
        row.append(&top);
        row.append(&sub);
        row
    }

    fn pick_and_encode_media(&self) {
        let dialog = gtk::FileDialog::builder().title("Choose Media File to Encode Across Cluster").build();
        let this = self.clone();
        dialog.open(Some(&self.0.window), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(in_path) = file.path() else { return };
            let stem = in_path.file_stem().and_then(OsStr::to_str).unwrap_or("output");
            let out_path = in_path.with_file_name(format!("{stem}-neodesk-cluster.mp4"));
            let cfg = this.0.config.borrow().clone();
            let mut targets: Vec<(String, String)> =
                cfg.trusted_pool_endpoints().into_iter().map(|(ep, sec, _)| (ep, sec)).collect();
            if targets.is_empty() {
                targets.push((format!("127.0.0.1:{}", cfg.control_port), cfg.shared_secret));
            }
            this.set_status(&format!("Encoding {} across {} cluster worker(s)…", in_path.display(), targets.len()));
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ =
                    tx.send(cluster::distributed_encode_with_tokens(&in_path, &out_path, ClusterCodec::H264, &targets));
            });
            let ui = this.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                let Ok(report) = rx.try_recv() else {
                    return glib::ControlFlow::Continue;
                };
                match report {
                    Ok(rep) => ui.set_status(&format!(
                        "Cluster encode finished in {} ms ({} parallel chunks) → {}",
                        rep.total_ms, rep.chunks, rep.output
                    )),
                    Err(err) => ui.set_status(&format!("Cluster encode error: {err}")),
                }
                glib::ControlFlow::Break
            });
        });
    }
}

fn build_header_bar() -> (gtk::HeaderBar, gtk::Button) {
    let header = gtk::HeaderBar::new();
    let title = gtk::Label::builder()
        .label("Compute Cluster")
        .css_classes(["title"])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .build();
    header.set_title_widget(Some(&title));
    let refresh_btn =
        gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Refresh & probe cluster nodes").build();
    refresh_btn.update_property(&[gtk::accessible::Property::Label("Refresh cluster topology")]);
    header.pack_start(&refresh_btn);
    (header, refresh_btn)
}

fn build_summary_card() -> SummaryWidgets {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cl-card"]).build();
    let header_top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let title = wrap_label("Unified Multi-Node Compute Pool", "cl-title");
    let sub = wrap_label(
        "Pool CPU build slots, kernel remote RAM, and GPU VRAM across Thunderbolt cables or paired Ethernet.",
        "cl-subtitle",
    );
    title_col.append(&title);
    title_col.append(&sub);

    let fabric_pill = gtk::Label::builder()
        .label("Standalone")
        .css_classes(["cl-pill-dim"])
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    header_top.append(&title_col);
    header_top.append(&fabric_pill);
    card.append(&header_top);

    let grid = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    let (t_nodes, stat_nodes, _) = build_stat_tile("Linked Nodes", false);
    let (t_cores, stat_cores, _) = build_stat_tile("CPU / Build Slots", false);
    t_cores.set_tooltip_text(Some("Combined CPU threads / active sccache-dist compilation slots"));
    let (t_mem, stat_memory, stat_remote_ram_opt) = build_stat_tile("Unified RAM", true);
    let (t_gpu, stat_gpu_mem, _) = build_stat_tile("Pooled GPU VRAM", false);
    for tile in [&t_nodes, &t_cores, &t_mem, &t_gpu] {
        grid.insert(tile, -1);
    }
    card.append(&grid);

    let stat_remote_ram = stat_remote_ram_opt.unwrap_or_else(|| wrap_label("", "cl-stat-sub"));
    SummaryWidgets { card, header_top, fabric_pill, stat_nodes, stat_cores, stat_memory, stat_remote_ram, stat_gpu_mem }
}

fn build_stat_tile(label: &str, with_sub: bool) -> (gtk::Box, gtk::Label, Option<gtk::Label>) {
    let tile =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["cl-stat-tile"]).build();
    let val = gtk::Label::builder()
        .label("—")
        .css_classes(["cl-stat-val"])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .hexpand(true)
        .build();
    tile.append(&val);
    let sub = if with_sub {
        let s = wrap_label("", "cl-stat-sub");
        s.set_visible(false);
        tile.append(&s);
        Some(s)
    } else {
        None
    };
    let lbl = wrap_label(label, "cl-stat-lbl");
    lbl.set_hexpand(true);
    tile.append(&lbl);
    (tile, val, sub)
}

fn build_pooling_card(cfg: &ClusterConfig) -> PoolingWidgets {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cl-card"]).build();
    card.append(&wrap_label("RESOURCE POOLING", "cl-section"));

    // 1. Node Role row (responsive horizontal -> vertical when narrow).
    let role_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let role_text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let role_title = wrap_label("Node Role", "cl-row-title");
    role_text.append(&role_title);
    role_text.append(&wrap_label("Choose whether this device coordinates or contributes hardware", "cl-subtitle"));
    let role_dropdown = build_role_dropdown(cfg.role);
    crate::ui::a11y::dropdown_labelled_by(
        &role_dropdown,
        &role_title,
        Some("Choose whether this device coordinates or contributes hardware"),
    );
    role_dropdown.set_valign(gtk::Align::Center);
    role_row.append(&role_text);
    role_row.append(&role_dropdown);
    card.append(&role_row);
    card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // 2. Physical Thunderbolt Direct Fabric (`nd-cluster0`).
    let fab_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let fab_text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    fab_text.append(&wrap_label(&format!("Thunderbolt Direct Fabric ({CLUSTER_BRIDGE})"), "cl-row-title"));
    fab_text
        .append(&wrap_label("Direct Thunderbolt cables link automatically (isolated from Wi-Fi/LAN)", "cl-subtitle"));
    let fabric_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    fabric_switch.update_property(&[gtk::accessible::Property::Label("Enable Thunderbolt Direct Fabric")]);
    fab_row.append(&fab_text);
    fab_row.append(&fabric_switch);
    card.append(&fab_row);
    card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // 3. Unified Distributed Builds (`sccache-dist`).
    let build_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let build_text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    build_text.append(&wrap_label("Unified Distributed Builds", "cl-row-title"));
    let build_caption =
        wrap_label("Split a single build across all linked nodes' CPU cores simultaneously", "cl-subtitle");
    build_text.append(&build_caption);
    let build_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    build_switch.update_property(&[gtk::accessible::Property::Label("Enable Unified Distributed Builds")]);
    build_row.append(&build_text);
    build_row.append(&build_switch);
    card.append(&build_row);
    card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // 4. Kernel Pooled Remote RAM Tier (`nvme-tcp`).
    let (ram_row, ram_gib_spin, ram_switch, ram_caption) = build_ram_pool_row(cfg);
    card.append(&ram_row);

    PoolingWidgets {
        card,
        role_row,
        role_dropdown,
        fabric_switch,
        build_switch,
        build_caption,
        ram_row,
        ram_gib_spin,
        ram_switch,
        ram_caption,
    }
}

fn build_ram_pool_row(cfg: &ClusterConfig) -> (gtk::Box, gtk::SpinButton, gtk::Switch, gtk::Label) {
    let ram_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let ram_text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    ram_text.append(&wrap_label("Pooled Remote RAM Tier", "cl-row-title"));
    let host_max = cluster::max_ram_export_gib_for_host().max(1);
    let ram_caption =
        wrap_label(&format!("Share spare RAM over 40 Gbps Thunderbolt (up to {host_max} GiB)"), "cl-subtitle");
    ram_text.append(&ram_caption);

    let ram_controls =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
    let initial_gib = if cfg.ram_pool_export_gib > 0 { cfg.ram_pool_export_gib } else { 4 }.clamp(1, host_max);
    let ram_gib_spin = gtk::SpinButton::with_range(1.0, f64::from(host_max), 1.0);
    ram_gib_spin.set_value(f64::from(initial_gib));
    ram_gib_spin.set_digits(0);
    ram_gib_spin.set_numeric(true);
    ram_gib_spin.set_width_chars(3);
    ram_gib_spin.set_tooltip_text(Some("GiB of spare RAM to export (capped at 50% of available host RAM)"));
    ram_gib_spin.set_sensitive(cfg.role != ClusterRole::Coordinator);
    let gib_lbl = gtk::Label::builder().label("GiB").css_classes(["cl-subtitle"]).valign(gtk::Align::Center).build();
    let ram_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    ram_switch.update_property(&[gtk::accessible::Property::Label("Enable Pooled Remote RAM Tier")]);
    ram_controls.append(&ram_gib_spin);
    ram_controls.append(&gib_lbl);
    ram_controls.append(&ram_switch);

    ram_row.append(&ram_text);
    ram_row.append(&ram_controls);
    (ram_row, ram_gib_spin, ram_switch, ram_caption)
}

fn build_devices_card() -> (gtk::Box, gtk::Box) {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["cl-card"]).build();
    card.append(&wrap_label("LINKED DEVICES", "cl-section"));
    let nodes_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    card.append(&nodes_box);
    (card, nodes_box)
}

fn build_pairing_card(cfg: &ClusterConfig) -> PairingWidgets {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cl-card"]).build();
    card.append(&wrap_label("PAIR AN ETHERNET / LAN DEVICE", "cl-section"));
    card.append(&wrap_label(
        "Ethernet devices never auto-connect. Confirm the 6-digit pairing code shown on the other device.",
        "cl-subtitle",
    ));

    // On this device: generate a 6-digit single-use pairing code (120 s TTL).
    let gen_code_btn = gtk::Button::builder().label("Generate 6-Digit Pairing Code").halign(gtk::Align::Start).build();
    let pair_offer_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["cl-pair-code-box"])
        .visible(false)
        .build();
    let pair_code_label =
        gtk::Label::builder().label("000000").css_classes(["cl-pair-code"]).xalign(0.0).selectable(true).build();
    let pair_expiry_label = wrap_label("", "cl-subtitle");
    pair_offer_box.append(&pair_code_label);
    pair_offer_box.append(&pair_expiry_label);
    card.append(&gen_code_btn);
    card.append(&pair_offer_box);
    card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // Connect to another Ethernet device.
    card.append(&wrap_label("Connect to another Ethernet device", "cl-row-title"));
    let pair_flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    let pair_ip_entry =
        gtk::Entry::builder().placeholder_text("IP (e.g. 192.0.2.20)").width_chars(10).hexpand(true).build();
    let pair_code_entry = gtk::Entry::builder().placeholder_text("6-digit code").width_chars(6).max_length(6).build();
    let pair_btn = gtk::Button::builder().label("Pair Device").css_classes(["suggested-action"]).build();
    pair_flow.insert(&pair_ip_entry, -1);
    pair_flow.insert(&pair_code_entry, -1);
    pair_flow.insert(&pair_btn, -1);
    card.append(&pair_flow);
    card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // Advanced expander (collapsed by default) for raw Thunderbolt cluster secret.
    let (expander, secret_entry, copy_sec_btn, save_sec_btn) = build_advanced_secret_expander(cfg);
    card.append(&expander);

    PairingWidgets {
        card,
        gen_code_btn,
        pair_offer_box,
        pair_code_label,
        pair_expiry_label,
        pair_ip_entry,
        pair_code_entry,
        pair_btn,
        secret_entry,
        copy_sec_btn,
        save_sec_btn,
    }
}

fn build_advanced_secret_expander(cfg: &ClusterConfig) -> (gtk::Expander, gtk::Entry, gtk::Button, gtk::Button) {
    let adv_body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(6).build();
    adv_body.append(&wrap_label(
        "Thunderbolt cables share this secret automatically. Copy or edit only for manual cluster setup.",
        "cl-subtitle",
    ));
    let sec_flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .build();
    let secret_entry =
        gtk::Entry::builder().text(&cfg.shared_secret).visibility(false).width_chars(10).hexpand(true).build();
    let copy_sec_btn = gtk::Button::builder().label("Copy Token").build();
    let save_sec_btn = gtk::Button::builder().label("Save").build();
    sec_flow.insert(&secret_entry, -1);
    sec_flow.insert(&copy_sec_btn, -1);
    sec_flow.insert(&save_sec_btn, -1);
    adv_body.append(&sec_flow);
    let expander = gtk::Expander::builder()
        .label("Advanced — Thunderbolt Cluster Secret")
        .expanded(false)
        .child(&adv_body)
        .build();
    (expander, secret_entry, copy_sec_btn, save_sec_btn)
}

fn build_workloads_card() -> WorkloadWidgets {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["cl-card"]).build();
    card.append(&wrap_label("POOLED WORKLOADS", "cl-section"));

    let llm_label = wrap_label(
        "Unified LLM Pool: enable Worker or Coordinator mode to combine GPUs (`neodesk cluster llm <model.gguf>`).",
        "cl-mono",
    );
    llm_label.set_selectable(true);
    let gpu_label = wrap_label("Strongest GPU Offload Node: probing…", "cl-subtitle");

    let actions = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    let encode_btn = gtk::Button::builder().label("Encode Media Across Cluster…").build();
    let offload_btn = gtk::Button::builder().label("Launch GPU Offload (Moonlight)").build();
    actions.insert(&encode_btn, -1);
    actions.insert(&offload_btn, -1);

    card.append(&llm_label);
    card.append(&gpu_label);
    card.append(&actions);

    WorkloadWidgets { card, llm_label, gpu_label, encode_btn, offload_btn }
}

fn make_role_factory(wrap: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let label = if wrap {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(32)
                .build()
        } else {
            gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .max_width_chars(32)
                .hexpand(true)
                .build()
        };
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(label), Some(option)) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>())
        {
            label.set_label(&option.string());
        }
    });
    factory
}

const fn role_index(role: ClusterRole) -> u32 {
    match role {
        ClusterRole::Off => 0,
        ClusterRole::Coordinator => 1,
        ClusterRole::Worker => 2,
    }
}

fn build_root_container(cards: &[&gtk::Box], status_line: &gtk::Label) -> gtk::Box {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();
    for card in cards {
        root.append(*card);
    }
    root.append(status_line);
    root
}

fn build_scrolled_overlay(root: &gtk::Box, targets: ResponsiveTargets) -> gtk::Overlay {
    let scroller = gtk::ScrolledWindow::builder()
        .child(root)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(false)
        .vexpand(true)
        .build();
    let overlay = gtk::Overlay::builder().child(&scroller).build();
    wire_responsive(&overlay, targets);
    overlay
}

fn build_role_dropdown(role: ClusterRole) -> gtk::DropDown {
    let model = gtk::StringList::new(&["Off (Standalone)", "Coordinator (Primary)", "Worker (Contribute Resources)"]);
    let dropdown = gtk::DropDown::new(Some(model), gtk::Expression::NONE);
    dropdown.set_hexpand(true);
    dropdown.set_factory(Some(&make_role_factory(false)));
    dropdown.set_list_factory(Some(&make_role_factory(true)));
    dropdown.set_selected(role_index(role));
    dropdown
}

fn wrap_label(text: &str, css_class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([css_class])
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .width_chars(1)
        .build()
}

fn wire_responsive(overlay: &gtk::Overlay, targets: ResponsiveTargets) {
    let sizer = gtk::DrawingArea::builder().can_target(false).accessible_role(gtk::AccessibleRole::None).build();
    let last_state: Cell<Option<(bool, bool)>> = Cell::new(None);
    sizer.connect_resize(move |_, width, _| {
        if width <= 0 {
            return;
        }
        let state = (width < NARROW_WIDTH, width < COMPACT_WIDTH);
        if last_state.replace(Some(state)) == Some(state) {
            return;
        }
        let (narrow, compact) = state;
        let win = targets.window.clone();
        let root = targets.root.clone();
        let header_top = targets.header_top.clone();
        let fabric_pill = targets.fabric_pill.clone();
        let role_row = targets.role_row.clone();
        let ram_row = targets.ram_row.clone();
        glib::idle_add_local_once(move || {
            let orient = if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
            let gap = if narrow { 6 } else { 10 };
            for row in [&header_top, &role_row, &ram_row] {
                row.set_orientation(orient);
                row.set_spacing(gap);
            }
            fabric_pill.set_halign(if narrow { gtk::Align::Start } else { gtk::Align::End });

            if compact {
                win.add_css_class("cl-compact");
                root.set_margin_start(10);
                root.set_margin_end(10);
                root.set_margin_top(10);
                root.set_margin_bottom(10);
                root.set_spacing(10);
            } else {
                win.remove_css_class("cl-compact");
                root.set_margin_start(14);
                root.set_margin_end(14);
                root.set_margin_top(14);
                root.set_margin_bottom(14);
                root.set_spacing(12);
            }
        });
    });
    overlay.add_overlay(&sizer);
}

fn run_pkexec_helper(args: &[&str], stdin_payload: Option<&str>) -> Result<String, String> {
    if !Path::new(HELPER).is_file() {
        return Err(format!("{HELPER} is not installed"));
    }
    let mut cmd = Command::new(PKEXEC);
    cmd.arg(HELPER).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().map_err(|err| format!("failed to launch {HELPER}: {err}"))?;
    if let Some(payload) = stdin_payload
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(payload.as_bytes());
        let _ = stdin.flush();
    }
    let out = child.wait_with_output().map_err(|err| format!("helper wait failed: {err}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() { "privileged action was canceled or failed".to_owned() } else { err })
    }
}

fn spawn_helper_best_effort(args: &'static [&'static str]) {
    if !Path::new(HELPER).is_file() {
        return;
    }
    std::thread::spawn(move || {
        if let Err(err) = run_pkexec_helper(args, None) {
            glib::g_warning!("neodesk-shell", "cluster helper {args:?} warning: {err}");
        }
    });
}

fn pairing_offer_disappeared_status(
    baseline_peers: &[(String, String)],
    current_peers: &[PairedLanPeer],
) -> (bool, &'static str) {
    let newly_paired = current_peers
        .iter()
        .any(|p| !baseline_peers.iter().any(|(addr, tok)| addr == &p.address && tok == &p.peer_token));
    if newly_paired {
        (true, "Pairing code accepted — refreshing linked devices.")
    } else {
        (false, "Pairing code expired or canceled — generate a new code whenever you want to pair a device.")
    }
}

fn find_coordinator_scheduler_ip(nodes: &[ClusterNodeInfo]) -> Option<String> {
    for node in nodes.iter().skip(1) {
        if let Some(sched) = node.build_scheduler.as_deref() {
            let host = strip_host_port(sched);
            if cluster::is_valid_cluster_ip(host) {
                return Some(host.to_owned());
            }
        }
    }
    nodes.iter().skip(1).find(|n| cluster::is_valid_cluster_ip(&n.address)).map(|n| n.address.clone())
}

fn find_all_ram_peer_ips(nodes: &[ClusterNodeInfo]) -> Vec<String> {
    let mut out = Vec::new();
    for node in nodes.iter().skip(1) {
        if node.ram_pool_export_gib > 0 && cluster::is_valid_cluster_ip(&node.address) && !out.contains(&node.address) {
            out.push(node.address.clone());
        }
    }
    out
}

fn find_export_target_hostnqn(nodes: &[ClusterNodeInfo]) -> Result<String, String> {
    cluster::resolve_ram_export_target_hostnqn(nodes)
}

fn collect_revoked_display_entries(cfg: &ClusterConfig) -> Vec<RevokedDisplayEntry> {
    let mut entries = Vec::new();
    let mut covered: Vec<String> = Vec::new();

    for rec in &cfg.revoked_peer_records {
        let ip_active = rec.ip.as_deref().filter(|ip| cfg.revoked_peers.iter().any(|r| r == ip));
        let nid_active = rec.node_id.as_deref().filter(|nid| cfg.revoked_peers.iter().any(|r| r == nid));
        match (ip_active, nid_active) {
            (Some(ip), Some(nid)) => {
                covered.push(ip.to_owned());
                covered.push(nid.to_owned());
                let short_nid: String = nid.chars().take(12).collect();
                entries.push(RevokedDisplayEntry {
                    target: ip.to_owned(),
                    title: ip.to_owned(),
                    subtitle: format!("Revoked Thunderbolt peer · node {short_nid}…"),
                });
            }
            (Some(ip), None) => {
                covered.push(ip.to_owned());
                entries.push(RevokedDisplayEntry {
                    target: ip.to_owned(),
                    title: ip.to_owned(),
                    subtitle: "Revoked peer IP".to_owned(),
                });
            }
            (None, Some(nid)) => {
                covered.push(nid.to_owned());
                let short_nid: String = nid.chars().take(16).collect();
                entries.push(RevokedDisplayEntry {
                    target: nid.to_owned(),
                    title: format!("node {short_nid}…"),
                    subtitle: "Revoked peer node ID".to_owned(),
                });
            }
            (None, None) => {}
        }
    }

    for id in &cfg.revoked_peers {
        if covered.iter().any(|c| c == id) {
            continue;
        }
        covered.push(id.clone());
        let is_ip = id.parse::<std::net::IpAddr>().is_ok();
        let title = if is_ip || id.len() <= 20 {
            id.clone()
        } else {
            let short: String = id.chars().take(16).collect();
            format!("node {short}…")
        };
        let subtitle = if is_ip { "Revoked peer IP" } else { "Revoked peer node ID" }.to_owned();
        entries.push(RevokedDisplayEntry { target: id.clone(), title, subtitle });
    }
    entries
}

fn format_revocation_cleanup_warnings(
    detach_errors: &[(String, String)],
    unexport_error: Option<&str>,
    build_error: Option<&str>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (ip, err) in detach_errors {
        warnings.push(format!(
            "Peer revoked, but detaching remote RAM from {ip} failed ({err}) — detach once swap is free."
        ));
    }
    if let Some(err) = unexport_error {
        warnings.push(format!(
            "Peer revoked, but RAM export is still in use on port 4420 — detach the remote peer first ({err})"
        ));
    }
    if let Some(err) = build_error {
        warnings.push(format!("Peer revoked, but stopping build pool to rotate sccache-dist keys failed ({err})."));
    }
    warnings
}

fn strip_host_port(raw: &str) -> &str {
    let trimmed = raw.trim();
    match trimmed.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => trimmed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(addr: &str, ram_export_gib: u32, nqn: Option<&str>, role: ClusterRole) -> ClusterNodeInfo {
        ClusterNodeInfo {
            hostname: format!("node-{addr}"),
            address: addr.to_owned(),
            control_port: 44_710,
            llm_rpc_port: None,
            media_encode_ready: true,
            gpu_offload_ready: false,
            cpu_model: "CPU".to_owned(),
            cpu_cores: 4,
            ram_total_mib: 16_384,
            ram_available_mib: 12_000,
            gpus: Vec::new(),
            thunderbolt_ifaces: Vec::new(),
            fabric_bridge_up: true,
            rtt_us: 100,
            build_slots: 4,
            ram_pool_export_gib: ram_export_gib,
            transport: ClusterTransport::Thunderbolt,
            paired: true,
            build_scheduler: None,
            nvme_hostnqn: nqn.map(str::to_owned),
            node_id: cluster::node_id_from_seed(addr),
            role,
        }
    }

    #[test]
    fn find_all_ram_peer_ips_and_export_target_hostnqn_enforce_verified_target() {
        let nodes = vec![
            node("10.240.10.1", 8, Some("nqn.2014-08.org.nvmexpress:uuid:local"), ClusterRole::Worker), // local node (index 0, skipped)
            node("10.240.10.2", 4, Some("nqn.2014-08.org.nvmexpress:uuid:w2"), ClusterRole::Worker),
            node("10.240.10.3", 0, None, ClusterRole::Worker), // not exporting
            node("10.240.10.4", 8, Some("nqn.2014-08.org.nvmexpress:uuid:w4"), ClusterRole::Worker),
            node("192.168.1.50", 16, Some("nqn.2014-08.org.nvmexpress:uuid:lan"), ClusterRole::Coordinator), // LAN IP must be excluded
            node("10.240.10.2", 4, None, ClusterRole::Worker), // duplicate IP deduplicated
        ];
        assert_eq!(find_all_ram_peer_ips(&nodes), vec!["10.240.10.2", "10.240.10.4"]);

        // Single Thunderbolt peer -> resolves its verified NQN.
        let single_peer = vec![
            node("10.240.10.2", 0, None, ClusterRole::Worker),
            node("10.240.10.1", 0, Some("nqn.2014-08.org.nvmexpress:uuid:coord"), ClusterRole::Worker),
        ];
        assert_eq!(find_export_target_hostnqn(&single_peer), Ok("nqn.2014-08.org.nvmexpress:uuid:coord".to_owned()));

        // Multiple peers with NO Coordinator -> strictly refused (never opens RAM to any host!).
        assert!(find_export_target_hostnqn(&nodes).is_err());

        // Multiple peers WITH a single Coordinator -> resolves Coordinator's verified NQN cleanly!
        let multi_with_coord = vec![
            node("10.240.10.2", 0, None, ClusterRole::Worker),
            node("10.240.10.1", 0, Some("nqn.2014-08.org.nvmexpress:uuid:coord"), ClusterRole::Coordinator),
            node("10.240.10.3", 0, Some("nqn.2014-08.org.nvmexpress:uuid:w3"), ClusterRole::Worker),
        ];
        assert_eq!(
            find_export_target_hostnqn(&multi_with_coord),
            Ok("nqn.2014-08.org.nvmexpress:uuid:coord".to_owned())
        );

        // No peer NQN known -> strictly refused!
        assert!(find_export_target_hostnqn(&[node("10.240.10.2", 0, None, ClusterRole::Worker)]).is_err());
    }

    #[test]
    fn pairing_offer_disappeared_distinguishes_accepted_from_burned_or_cancelled() {
        let existing = PairedLanPeer {
            address: "192.168.1.40".to_owned(),
            control_port: 44_710,
            hostname: "old-peer".to_owned(),
            peer_token: "token_old_1111111111111111".to_owned(),
            paired_unix: 1_700_000_000,
        };
        let baseline = vec![(existing.address.clone(), existing.peer_token.clone())];

        // Burnt or cancelled offer (no new peer joined) -> NEVER falsely says "accepted"!
        let (accepted_burn, msg_burn) = pairing_offer_disappeared_status(&baseline, std::slice::from_ref(&existing));
        assert!(!accepted_burn);
        assert!(msg_burn.contains("expired or canceled"), "got: {msg_burn}");

        // Genuine new peer joined -> reports accepted!
        let new_peer = PairedLanPeer {
            address: "192.168.1.55".to_owned(),
            control_port: 44_710,
            hostname: "new-peer".to_owned(),
            peer_token: "token_new_2222222222222222".to_owned(),
            paired_unix: 1_700_000_100,
        };
        let (accepted_new, msg_new) = pairing_offer_disappeared_status(&baseline, &[existing, new_peer]);
        assert!(accepted_new);
        assert!(msg_new.contains("accepted"), "got: {msg_new}");

        // Existing peer re-paired with a fresh token -> reports accepted!
        let repaired = PairedLanPeer {
            address: "192.168.1.40".to_owned(),
            control_port: 44_710,
            hostname: "old-peer".to_owned(),
            peer_token: "token_rotated_333333333333".to_owned(),
            paired_unix: 1_700_000_200,
        };
        let (accepted_re, _) = pairing_offer_disappeared_status(&baseline, &[repaired]);
        assert!(accepted_re);
    }

    #[test]
    fn revoked_display_entries_and_cleanup_warnings_surface_ram_unexport_refusal() {
        let nid_b = cluster::node_id_from_seed("worker-b-hostnqn");
        let mut cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        cfg.add_trusted_tb_peer(cluster::TrustedTbPeer {
            node_id: nid_b.clone(),
            ip: "10.240.10.2".to_owned(),
            control_port: 44_710,
            hostname: "neodesk".to_owned(),
            peer_token: "a".repeat(64),
            nvme_hostnqn: None,
        });
        assert!(cfg.revoke_peer("10.240.10.2"));
        let entries = collect_revoked_display_entries(&cfg);
        assert_eq!(entries.len(), 1, "linked IP + node_id should appear as a single clean 1-click Allow row");
        assert_eq!(entries[0].target, "10.240.10.2");
        assert_eq!(entries[0].title, "10.240.10.2");
        assert!(entries[0].subtitle.contains(&nid_b[..12]));

        // Unrevoking via the row's target clears BOTH IP and node_id -> zero entries remain!
        assert!(cfg.unrevoke_peer(&entries[0].target));
        assert_eq!(collect_revoked_display_entries(&cfg), Vec::<RevokedDisplayEntry>::new());

        // Cleanup warnings must surface RAM unexport refusal on port 4420 (never silently swallow!).
        let warnings = format_revocation_cleanup_warnings(
            &[("10.240.10.2".to_owned(), "swapoff failed".to_owned())],
            Some("active remote peer connected on port 4420"),
            None,
        );
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("detaching remote RAM from 10.240.10.2 failed"));
        assert!(warnings[1].contains("RAM export is still in use on port 4420"));
    }
}
