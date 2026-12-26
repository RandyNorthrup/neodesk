// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass **NeoDesk Thunderbolt Cluster** UI (`neodesk cluster`, `H188`).
//!
//! Unifies multiple NeoDesk machines chained in series over Thunderbolt / USB4 (`nd-cluster0`
//! L2 STP jumbo-frame bridge + authenticated LAN/Thunderbolt peers) into a single pooled compute
//! supercomputer for:
//! - **Local LLMs (`llama.cpp --rpc`):** pools VRAM and RAM across every chained node.
//! - **Distributed Video & Audio Encoding:** splits and encodes media in parallel across all nodes.
//! - **Thunderbolt GPU Offload & Gaming:** routes rendering/Moonlight streaming to the strongest GPU node.

use std::cell::{Cell, RefCell};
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
};
use neodesk_core::paths::XdgDirs;

const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC: &str = "/usr/bin/pkexec";
const WINDOW_WIDTH: i32 = 760;
const WINDOW_HEIGHT: i32 = 660;

const CSS: &str = "
window.neodesk-cluster {
  background: linear-gradient(168deg, rgba(56, 33, 39, 0.96) 0%, rgba(20, 12, 14, 0.97) 52%, rgba(13, 8, 9, 0.98) 100%);
  color: #f3dfd9;
  border: 1px solid rgba(224, 191, 184, 0.30);
}
.cl-card {
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 14px;
  padding: 14px 16px;
}
.cl-stat-tile {
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid rgba(224, 191, 184, 0.24);
  border-radius: 12px;
  padding: 10px 14px;
}
.cl-stat-val {
  font-size: 20px;
  font-weight: 800;
  color: #ffffff;
}
.cl-stat-lbl {
  font-size: 11px;
  color: rgba(243, 223, 217, 0.68);
}
.cl-title {
  font-size: 18px;
  font-weight: 700;
  color: #fff2ee;
}
.cl-subtitle {
  font-size: 12px;
  color: rgba(243, 223, 217, 0.74);
}
.cl-section {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.6px;
  color: rgba(243, 223, 217, 0.64);
}
.cl-badge-ok {
  background: rgba(74, 181, 118, 0.22);
  border: 1px solid rgba(118, 224, 158, 0.48);
  border-radius: 999px;
  padding: 2px 10px;
  font-size: 11px;
  font-weight: 700;
  color: #d9ffe8;
}
.cl-badge-dim {
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(224, 191, 184, 0.24);
  border-radius: 999px;
  padding: 2px 10px;
  font-size: 11px;
  color: rgba(243, 223, 217, 0.85);
}
.cl-mono {
  font-family: monospace;
  font-size: 12px;
  color: #ffffff;
}
button.cl-btn {
  background: rgba(255, 255, 255, 0.08);
  color: #f3dfd9;
  border: 1px solid rgba(224, 191, 184, 0.26);
  border-radius: 9px;
  padding: 6px 12px;
  box-shadow: none;
}
button.cl-btn:hover {
  background: rgba(183, 110, 121, 0.36);
  color: #ffffff;
}
";

struct Inner {
    dirs: XdgDirs,
    window: gtk::Window,
    config: RefCell<ClusterConfig>,
    fabric_switch: gtk::Switch,
    fabric_pill: gtk::Label,
    stat_nodes: gtk::Label,
    stat_cores: gtk::Label,
    stat_memory: gtk::Label,
    stat_gpu_mem: gtk::Label,
    secret_entry: gtk::Entry,
    peer_entry: gtk::Entry,
    nodes_box: gtk::Box,
    llm_label: gtk::Label,
    gpu_label: gtk::Label,
    status_line: gtk::Label,
    worker_stop: RefCell<Option<Arc<AtomicBool>>>,
    suppress_controls: Cell<bool>,
}

/// Frosted-glass NeoDesk Thunderbolt Supercomputer Cluster window.
#[derive(Clone)]
pub struct ClusterSurface(Rc<Inner>);

impl ClusterSurface {
    /// Construct the hidden NeoDesk Thunderbolt Cluster window, styled in the active theme.
    #[must_use]
    #[allow(clippy::too_many_lines)] // composes unified pool header, fabric controls, node list, and workloads
    pub fn new(dirs: &XdgDirs, display: &gdk::Display) -> Self {
        neodesk_services::theming::install(display, "shell-cluster", CSS, neodesk_services::theming::ABOVE_APPLICATION);

        let cfg_path = ClusterConfig::path(dirs);
        let cfg = ClusterConfig::load_or_default(&cfg_path);

        let window = gtk::Window::builder()
            .title("NeoDesk Thunderbolt Cluster")
            .default_width(WINDOW_WIDTH)
            .default_height(WINDOW_HEIGHT)
            .hide_on_close(true)
            .build();
        window.add_css_class("neodesk-cluster");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(18)
            .margin_end(18)
            .build();

        // Header + Unified Pool Summary Tiles.
        let hdr_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cl-card"]).build();
        let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let title = gtk::Label::builder()
            .label("Thunderbolt Supercomputer Cluster")
            .css_classes(["cl-title"])
            .xalign(0.0)
            .build();
        let sub = gtk::Label::builder()
            .label("Chain multiple NeoDesk devices in series via Thunderbolt / USB4 to pool CPU, RAM & GPUs for Local LLMs, Video/Audio Encoding, and GPU Gaming Offload.")
            .css_classes(["cl-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .build();
        title_col.append(&title);
        title_col.append(&sub);
        let fabric_pill = gtk::Label::builder()
            .label("Fabric Offline")
            .css_classes(["cl-badge-dim"])
            .valign(gtk::Align::Start)
            .build();
        top_row.append(&title_col);
        top_row.append(&fabric_pill);
        hdr_card.append(&top_row);

        let tiles = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
        let make_tile = |lbl: &str| {
            let b = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .css_classes(["cl-stat-tile"])
                .build();
            let v = gtk::Label::builder().label("—").css_classes(["cl-stat-val"]).xalign(0.0).hexpand(true).build();
            let l = gtk::Label::builder().label(lbl).css_classes(["cl-stat-lbl"]).xalign(0.0).hexpand(true).build();
            b.append(&v);
            b.append(&l);
            (b, v)
        };
        let (t_nodes, stat_nodes) = make_tile("Chained Nodes");
        let (t_cores, stat_cores) = make_tile("Pooled CPU Threads");
        let (t_mem, stat_memory) = make_tile("Pooled Memory");
        let (t_gpu, stat_gpu_mem) = make_tile("Pooled GPU VRAM");
        tiles.append(&t_nodes);
        tiles.append(&t_cores);
        tiles.append(&t_mem);
        tiles.append(&t_gpu);
        hdr_card.append(&tiles);
        root.append(&hdr_card);

        // Role & Daisy-Chain Fabric Card.
        let ctrl_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["cl-card"]).build();
        let role_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let role_lbl =
            gtk::Label::builder().label("Node Role").css_classes(["cl-section"]).hexpand(true).xalign(0.0).build();
        let role_model = gtk::StringList::new(&[
            "Standalone (Off)",
            "Coordinator (Pool All Chained Devices)",
            "Worker (Contribute CPU / RAM / GPU)",
        ]);
        let role_dropdown = gtk::DropDown::new(Some(role_model), gtk::Expression::NONE);
        role_dropdown.set_selected(match cfg.role {
            ClusterRole::Off => 0,
            ClusterRole::Coordinator => 1,
            ClusterRole::Worker => 2,
        });
        let rescan_btn = gtk::Button::builder().label("Probe Cluster").css_classes(["cl-btn"]).build();
        role_row.append(&role_lbl);
        role_row.append(&role_dropdown);
        role_row.append(&rescan_btn);
        ctrl_card.append(&role_row);

        let fab_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let local_cidr = cluster::local_fabric_cidr();
        let fab_lbl = gtk::Label::builder()
            .label(format!("Thunderbolt Daisy-Chain Bridge ({CLUSTER_BRIDGE}, MTU {CLUSTER_MTU}, IP {local_cidr})"))
            .css_classes(["cl-subtitle"])
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        let fabric_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        fab_row.append(&fab_lbl);
        fab_row.append(&fabric_switch);
        ctrl_card.append(&fab_row);

        let sec_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let sec_lbl = gtk::Label::builder().label("Cluster Secret:").css_classes(["cl-subtitle"]).build();
        let secret_entry = gtk::Entry::builder().text(&cfg.shared_secret).hexpand(true).visibility(false).build();
        let copy_sec_btn = gtk::Button::builder().label("Copy Token").css_classes(["cl-btn"]).build();
        let save_sec_btn = gtk::Button::builder().label("Save").css_classes(["cl-btn"]).build();
        sec_row.append(&sec_lbl);
        sec_row.append(&secret_entry);
        sec_row.append(&copy_sec_btn);
        sec_row.append(&save_sec_btn);
        ctrl_card.append(&sec_row);

        let peer_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let peer_entry = gtk::Entry::builder()
            .placeholder_text("Add chained peer IP (e.g. 10.240.x.y or 192.168.1.40)")
            .hexpand(true)
            .build();
        let add_peer_btn = gtk::Button::builder().label("Add Peer").css_classes(["cl-btn"]).build();
        peer_row.append(&peer_entry);
        peer_row.append(&add_peer_btn);
        ctrl_card.append(&peer_row);
        root.append(&ctrl_card);

        // Chained Nodes Topology Card.
        let nodes_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["cl-card"]).build();
        nodes_card.append(
            &gtk::Label::builder()
                .label("CHAINED DEVICES & LIVE HARDWARE INVENTORY")
                .css_classes(["cl-section"])
                .xalign(0.0)
                .build(),
        );
        let nodes_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        nodes_card.append(&nodes_box);
        root.append(&nodes_card);

        // Pooled Workloads Card (Local LLMs, Media Encode, GPU Gaming Offload).
        let work_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["cl-card"]).build();
        work_card.append(
            &gtk::Label::builder()
                .label("POOLED WORKLOADS (LLMS • MEDIA ENCODING • GPU OFFLOAD)")
                .css_classes(["cl-section"])
                .xalign(0.0)
                .build(),
        );
        let llm_label = gtk::Label::builder()
            .label("Local LLM Tensor Pool (`llama.cpp --rpc`): start Worker nodes to pool VRAM & RAM.")
            .css_classes(["cl-mono"])
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        let gpu_label = gtk::Label::builder()
            .label("Primary GPU Offload Node: probing…")
            .css_classes(["cl-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .build();
        let work_btns = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let encode_btn = gtk::Button::builder().label("Cluster Encode Media…").css_classes(["cl-btn"]).build();
        let offload_btn =
            gtk::Button::builder().label("Launch GPU Offload (Moonlight)").css_classes(["cl-btn"]).build();
        work_btns.append(&encode_btn);
        work_btns.append(&offload_btn);
        let status_line = gtk::Label::builder().css_classes(["cl-subtitle"]).xalign(0.0).wrap(true).build();
        work_card.append(&llm_label);
        work_card.append(&gpu_label);
        work_card.append(&work_btns);
        work_card.append(&status_line);
        root.append(&work_card);

        let scroller =
            gtk::ScrolledWindow::builder().child(&root).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
        window.set_child(Some(&scroller));

        let surface = Self(Rc::new(Inner {
            dirs: dirs.clone(),
            window,
            config: RefCell::new(cfg),
            fabric_switch: fabric_switch.clone(),
            fabric_pill,
            stat_nodes,
            stat_cores,
            stat_memory,
            stat_gpu_mem,
            secret_entry: secret_entry.clone(),
            peer_entry: peer_entry.clone(),
            nodes_box,
            llm_label,
            gpu_label,
            status_line,
            worker_stop: RefCell::new(None),
            suppress_controls: Cell::new(false),
        }));

        {
            let this = surface.clone();
            rescan_btn.connect_clicked(move |_| this.refresh_topology());
        }
        {
            let this = surface.clone();
            role_dropdown.connect_selected_notify(move |dd| {
                let role = match dd.selected() {
                    1 => ClusterRole::Coordinator,
                    2 => ClusterRole::Worker,
                    _ => ClusterRole::Off,
                };
                this.set_role(role);
            });
        }
        {
            let this = surface.clone();
            fabric_switch.connect_state_set(move |_, want_on| {
                if this.0.suppress_controls.get() {
                    return glib::Propagation::Proceed;
                }
                this.toggle_fabric(want_on);
                glib::Propagation::Stop
            });
        }
        {
            let this = surface.clone();
            copy_sec_btn.connect_clicked(move |_| {
                let txt = this.0.secret_entry.text().to_string();
                this.0.window.clipboard().set_text(&txt);
                this.0.status_line.set_label("Copied cluster authentication token to clipboard.");
            });
        }
        {
            let this = surface.clone();
            save_sec_btn.connect_clicked(move |_| {
                let txt = this.0.secret_entry.text().trim().to_owned();
                if txt.len() < 8 {
                    this.0.status_line.set_label("Cluster secret must be at least 8 characters.");
                    return;
                }
                this.0.config.borrow_mut().shared_secret = txt;
                this.save_config();
                this.0.status_line.set_label("Saved cluster secret (0600) to cluster.toml.");
            });
        }
        {
            let this = surface.clone();
            add_peer_btn.connect_clicked(move |_| {
                let raw = this.0.peer_entry.text().trim().to_owned();
                if raw.is_empty() {
                    return;
                }
                let ep = if raw.contains(':') { raw } else { format!("{raw}:{}", this.0.config.borrow().control_port) };
                {
                    let mut cfg = this.0.config.borrow_mut();
                    if !cfg.peers.contains(&ep) {
                        cfg.peers.push(ep);
                    }
                }
                this.0.peer_entry.set_text("");
                this.save_config();
                this.refresh_topology();
            });
        }
        {
            let this = surface.clone();
            encode_btn.connect_clicked(move |_| this.pick_and_encode_media());
        }
        {
            let this = surface.clone();
            offload_btn.connect_clicked(move |_| {
                if Path::new("/usr/bin/moonlight").is_file() {
                    let _ = Command::new("/usr/bin/moonlight").stdin(Stdio::null()).spawn();
                    this.0.status_line.set_label("Launched Moonlight for Thunderbolt GPU offload streaming.");
                } else {
                    this.0
                        .status_line
                        .set_label("Install `moonlight-qt` (included in NeoDesk OS) for GPU gaming offload.");
                }
            });
        }

        surface.refresh_topology();
        surface
    }

    /// Underlying GTK window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.0.window
    }

    /// Toggle the Thunderbolt Cluster window (`true` = now visible).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.0.window.is_visible() {
            self.0.window.set_visible(false);
            false
        } else {
            self.refresh_topology();
            self.0.window.present();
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
                self.refresh_topology();
                self.0.window.present();
                Ok(serde_json::json!({ "open": true }))
            }
            "close" => {
                self.0.window.set_visible(false);
                Ok(serde_json::json!({ "open": false }))
            }
            "status" => {
                let local = ClusterNodeInfo::probe_local(
                    self.0.config.borrow().control_port,
                    self.0.config.borrow().enable_llm_rpc.then_some(self.0.config.borrow().llm_rpc_port),
                );
                let pool = ClusterPoolSummary::aggregate(std::slice::from_ref(&local));
                Ok(serde_json::json!({ "local": local, "pool": pool }))
            }
            other => Err(format!("cluster: unknown action {other:?} (toggle, open, close, status)")),
        }
    }

    fn save_config(&self) {
        use std::io::Write as _;

        let path = ClusterConfig::path(&self.0.dirs);
        if let Err(err) = self.0.config.borrow().save(&path) {
            let _ =
                writeln!(std::io::stderr(), "neodesk-shell: could not save cluster config {}: {err}", path.display());
            self.0.status_line.set_label(&format!("Warning: could not save cluster settings ({err})."));
        }
    }

    fn set_role(&self, role: ClusterRole) {
        self.0.config.borrow_mut().role = role;
        self.save_config();
        // Stop any running in-process worker thread cleanly when leaving Worker/Coordinator mode.
        if let Some(flag) = self.0.worker_stop.borrow_mut().take() {
            flag.store(true, Ordering::Relaxed);
        }
        if matches!(role, ClusterRole::Worker | ClusterRole::Coordinator) {
            let cfg = self.0.config.borrow().clone();
            let stop = Arc::new(AtomicBool::new(false));
            let bg_stop = Arc::clone(&stop);
            self.0.worker_stop.replace(Some(stop));
            let rpc_port = cfg.enable_llm_rpc.then_some(cfg.llm_rpc_port);
            // Bind to the dedicated Thunderbolt fabric IP (`nd-cluster0`) when up, otherwise loopback
            // (`127.0.0.1`) so the cluster worker never exposes an unrequested wildcard listener.
            let bind_addr = cluster::cluster_fabric_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned());
            let bind_for_label = bind_addr.clone();
            std::thread::spawn(move || {
                use std::io::Write as _;

                if let Err(err) =
                    cluster::run_worker_daemon(&bind_addr, cfg.control_port, rpc_port, &cfg.shared_secret, &bg_stop)
                {
                    let _ = writeln!(
                        std::io::stderr(),
                        "neodesk-shell: cluster worker on {bind_addr}:{} stopped: {err}",
                        cfg.control_port
                    );
                }
            });
            self.0.status_line.set_label(&format!(
                "Active as {:?} listening on {}:{} (LLM RPC {}).",
                role, bind_for_label, cfg.control_port, cfg.llm_rpc_port
            ));
        } else {
            self.0.status_line.set_label("Cluster node switched to Standalone (Off).");
        }
        self.refresh_topology();
    }

    fn toggle_fabric(&self, want_on: bool) {
        let cidr = cluster::local_fabric_cidr();
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || {
            let args: Vec<&str> =
                if want_on { vec![HELPER, "cluster-fabric-up", &cidr] } else { vec![HELPER, "cluster-fabric-down"] };
            let out = Command::new(PKEXEC).args(&args).stdin(Stdio::null()).output();
            let res = match out {
                Ok(o) if o.status.success() => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(res);
        });
        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Ok(res) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            match res {
                Ok(()) => {
                    this.0.status_line.set_label(if want_on {
                        "Thunderbolt daisy-chain bridge (nd-cluster0, 65 KB MTU) is UP."
                    } else {
                        "Thunderbolt cluster fabric shut down cleanly."
                    });
                }
                Err(err) => {
                    this.0.status_line.set_label(&format!("Cluster fabric action failed: {err}"));
                }
            }
            this.refresh_topology();
            glib::ControlFlow::Break
        });
    }

    fn refresh_topology(&self) {
        let cfg = self.0.config.borrow().clone();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<ClusterNodeInfo>>();
        std::thread::spawn(move || {
            let local_rpc = (cfg.role == ClusterRole::Worker && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
            let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
            let mut nodes = vec![local];
            for peer in &cfg.peers {
                if let Ok(info) = cluster::probe_peer(peer, &cfg.shared_secret, Duration::from_secs(2)) {
                    nodes.push(info);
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
        let pool = ClusterPoolSummary::aggregate(nodes);
        let bridge_up = nodes.first().is_some_and(|n| n.fabric_bridge_up);

        self.0.suppress_controls.set(true);
        self.0.fabric_switch.set_active(bridge_up);
        self.0.fabric_switch.set_state(bridge_up);
        self.0.suppress_controls.set(false);

        if bridge_up {
            self.0.fabric_pill.set_label(&format!("{CLUSTER_BRIDGE} Live • {CLUSTER_MTU} MTU"));
            self.0.fabric_pill.remove_css_class("cl-badge-dim");
            self.0.fabric_pill.add_css_class("cl-badge-ok");
        } else {
            self.0.fabric_pill.set_label("Fabric Offline");
            self.0.fabric_pill.remove_css_class("cl-badge-ok");
            self.0.fabric_pill.add_css_class("cl-badge-dim");
        }

        self.0.stat_nodes.set_label(&pool.node_count.to_string());
        self.0.stat_cores.set_label(&pool.total_cpu_cores.to_string());
        #[allow(clippy::cast_precision_loss)]
        let ram_gib = pool.total_ram_mib as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let vram_gib = pool.total_vram_mib as f64 / 1024.0;
        self.0.stat_memory.set_label(&format!("{ram_gib:.1} GiB"));
        self.0.stat_gpu_mem.set_label(&format!("{vram_gib:.1} GiB"));

        if pool.llm_rpc_endpoints.is_empty() {
            self.0.llm_label.set_label("Local LLM Pool: no RPC workers active yet.");
        } else {
            self.0.llm_label.set_label(&format!(
                "Unified LLM Command:  neodesk cluster llm <model.gguf>   (--rpc {})",
                pool.llm_rpc_endpoints.join(",")
            ));
        }
        self.0.gpu_label.set_label(&format!(
            "Strongest GPU Offload Node: {}",
            pool.strongest_gpu_node.as_deref().unwrap_or("Local GPU")
        ));

        while let Some(child) = self.0.nodes_box.first_child() {
            self.0.nodes_box.remove(&child);
        }
        for (idx, node) in nodes.iter().enumerate() {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
            let role_tag = if idx == 0 { "This Device" } else { "Chained Peer" };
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
            let info = gtk::Label::builder()
                .label(format!(
                    "{} ({role_tag})  •  {} threads  •  {node_ram:.1} GiB RAM  •  {gpu_str}  •  {rtt_str}",
                    node.hostname, node.cpu_cores
                ))
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .build();
            let badge = gtk::Label::builder()
                .label(if node.media_encode_ready { "Encode + LLM" } else { "Online" })
                .css_classes(["cl-badge-ok"])
                .build();
            row.append(&info);
            row.append(&badge);
            self.0.nodes_box.append(&row);
        }
    }

    fn pick_and_encode_media(&self) {
        let dialog = gtk::FileDialog::builder().title("Choose Video or Audio File to Encode Across Cluster").build();
        let this = self.clone();
        dialog.open(Some(&self.0.window), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(in_path) = file.path() else { return };
            let stem = in_path.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
            let out_path = in_path.with_file_name(format!("{stem}-neodesk-cluster.mp4"));
            let cfg = this.0.config.borrow().clone();
            let mut peers = cfg.peers.clone();
            if peers.is_empty() {
                peers.push(format!("127.0.0.1:{}", cfg.control_port));
            }
            this.0.status_line.set_label(&format!(
                "Encoding {} across {} cluster worker(s)…",
                in_path.display(),
                peers.len()
            ));
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(cluster::distributed_encode(
                    &in_path,
                    &out_path,
                    ClusterCodec::H264,
                    &peers,
                    &cfg.shared_secret,
                ));
            });
            let ui = this.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                let Ok(report) = rx.try_recv() else {
                    return glib::ControlFlow::Continue;
                };
                match report {
                    Ok(rep) => ui.0.status_line.set_label(&format!(
                        "Cluster encode finished in {} ms ({} parallel chunks) → {}",
                        rep.total_ms, rep.chunks, rep.output
                    )),
                    Err(err) => ui.0.status_line.set_label(&format!("Cluster encode error: {err}")),
                }
                glib::ControlFlow::Break
            });
        });
    }
}
