// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The centered frosted-glass Task Manager overlay (`neodesk task-manager`).
//!
//! Built on [`Overlay`] with the same dark frosted-glass sheet language as Settings (`neodesk-glass neodesk-sheet`),
//! featuring six Windows Task Manager views: **Processes**, **Performance** (live Cairo graphs & per-core bars),
//! **Startup apps**, **Users**, **Details**, and **Services**.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use neodesk_core::paths::XdgDirs;
use neodesk_services::{disks, security};
use nix::sys::signal::Signal;

use super::charts;
use super::system::{
    Collector, History, ProcessInfo, ServiceAction, ServiceScope, ServiceUnit, StartupApp, SystemSnapshot,
    control_service, format_bytes, format_rate, format_uptime, list_services, list_startup_apps, renice_process,
    set_startup_enabled, signal_process,
};
use crate::ui::{a11y, overlay::Overlay};

/// Overlay sheet width in logical pixels.
pub const WIDTH_PX: i32 = 1040;
/// Overlay sheet height in logical pixels.
pub const HEIGHT_PX: i32 = 680;
/// Left sidebar width in logical pixels.
pub const SIDEBAR_PX: i32 = 195;
/// Refresh interval while the overlay is open (0 CPU used while closed).
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// How often the window polls a worker thread for loaded data.
const RESULT_POLL: Duration = Duration::from_millis(60);
/// Maximum process rows rendered in one pass to keep GTK frame times under 4 ms.
const MAX_VISIBLE_ROWS: usize = 80;
/// Maximum service rows rendered in one pass.
const MAX_VISIBLE_SERVICES: usize = 100;
/// System XDG autostart folder.
const SYSTEM_AUTOSTART: &str = "/etc/xdg/autostart";

/// Task Manager's own styles, layered over NeoDesk's shared glass stylesheet.
pub const CSS: &str = "
.tm-sidebar row { border-radius: 10px; padding: 7px 10px; }
.tm-sidebar row:selected { background: rgba(255, 255, 255, 0.14); }
.tm-card { padding: 8px 12px; border-radius: 12px; background: rgba(255, 255, 255, 0.05); }
.tm-row { padding: 6px 10px; border-radius: 10px; background: rgba(255, 255, 255, 0.035); }
.tm-row:hover { background: rgba(255, 255, 255, 0.08); }
.tm-heading { font-size: 13pt; font-weight: bold; }
.tm-section { font-size: 8.5pt; font-weight: bold; letter-spacing: 1px; opacity: 0.7; }
.tm-mono { font-family: monospace; font-size: 9pt; }
.tm-dim { font-size: 8.5pt; opacity: 0.72; }
.tm-metric-value { font-size: 13pt; font-weight: bold; }
.tm-status-active { color: #9be5a8; font-weight: bold; font-size: 8.5pt; }
.tm-status-failed { color: #e8737c; font-weight: bold; font-size: 8.5pt; }
.tm-status-inactive { opacity: 0.6; font-size: 8.5pt; }
.tm-banner { padding: 7px 12px; border-radius: 10px; background: rgba(232, 115, 124, 0.16); font-size: 9pt; }
.tm-danger { background: rgba(232, 115, 124, 0.22); }
.tm-perf-tile { padding: 6px 8px; border-radius: 10px; }
.tm-perf-list row { border-radius: 10px; padding: 2px; }
.tm-perf-list row:selected { background: rgba(255, 255, 255, 0.13); }
.tm-row-btn { padding: 2px 8px; min-height: 24px; min-width: 0; font-size: 8.5pt; }
.tm-compact-btn { padding: 3px 9px; min-height: 26px; min-width: 0; font-size: 8.5pt; }
.tm-compact { padding: 12px; }
.tm-compact .tm-row { padding: 6px 8px; }
.tm-compact .tm-card { padding: 6px 10px; }
";

/// Sidebar tabs in Windows Task Manager order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Running apps & background processes with search, sort, End task & Force kill.
    Processes,
    /// Live Cairo graphs for CPU, Memory, Disk, Network, and GPU.
    Performance,
    /// XDG autostart applications with enable/disable switches.
    StartupApps,
    /// Per-user process, CPU, and memory totals.
    Users,
    /// Detailed technical process table with nice/priority & signal controls.
    Details,
    /// Systemd user and system services with start/stop/restart controls.
    Services,
    /// On-demand Security posture (firewall, Secure Boot, lockdown, LUKS) & Disks/SMART/Snapshots.
    Health,
}

impl Tab {
    /// All tabs in sidebar order.
    pub const ALL: [Self; 7] = [
        Self::Processes,
        Self::Performance,
        Self::StartupApps,
        Self::Users,
        Self::Details,
        Self::Services,
        Self::Health,
    ];

    /// Stack child ID.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Processes => "processes",
            Self::Performance => "performance",
            Self::StartupApps => "startup",
            Self::Users => "users",
            Self::Details => "details",
            Self::Services => "services",
            Self::Health => "health",
        }
    }

    /// Parse a tab ID passed from IPC/CLI.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "processes" => Some(Self::Processes),
            "performance" => Some(Self::Performance),
            "startup" | "startup-apps" => Some(Self::StartupApps),
            "users" => Some(Self::Users),
            "details" => Some(Self::Details),
            "services" => Some(Self::Services),
            "health" | "security" | "disks" => Some(Self::Health),
            _ => None,
        }
    }

    /// Sidebar label.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::StartupApps => "Startup Apps",
            Self::Users => "Users",
            Self::Details => "Details",
            Self::Services => "Services",
            Self::Health => "Health & Security",
        }
    }

    /// Symbolic icon name.
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Processes => "view-list-symbolic",
            Self::Performance => "computer-symbolic",
            Self::StartupApps => "system-run-symbolic",
            Self::Users => "system-users-symbolic",
            Self::Details => "view-more-symbolic",
            Self::Services => "preferences-system-symbolic",
            Self::Health => "security-high-symbolic",
        }
    }
}

/// Process table sort key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    /// Highest CPU % first.
    Cpu,
    /// Highest resident memory first.
    Memory,
    /// Alphabetical process name.
    Name,
    /// Numeric PID ascending.
    Pid,
}

/// Selected resource in the Performance tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfResource {
    /// CPU total & per-core utilization.
    Cpu,
    /// RAM & Swap utilization.
    Memory,
    /// Physical disk read/write throughput.
    Disk,
    /// Network receive/send throughput.
    Network,
    /// DRM GPU utilization & VRAM.
    Gpu,
}

impl PerfResource {
    /// All resource tiles in order.
    pub const ALL: [Self; 5] = [Self::Cpu, Self::Memory, Self::Disk, Self::Network, Self::Gpu];

    /// Display label.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk",
            Self::Network => "Network",
            Self::Gpu => "GPU",
        }
    }
}

/// Filter and sort processes according to search query and sort mode.
#[must_use]
pub fn filter_and_sort_processes(processes: &[ProcessInfo], query: &str, sort: SortBy) -> Vec<ProcessInfo> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<ProcessInfo> = processes
        .iter()
        .filter(|p| {
            q.is_empty()
                || p.name.to_lowercase().contains(&q)
                || p.cmdline.to_lowercase().contains(&q)
                || p.user.to_lowercase().contains(&q)
                || p.pid.to_string().contains(&q)
        })
        .cloned()
        .collect();
    match sort {
        SortBy::Cpu => out.sort_by(|a, b| {
            b.cpu_pct.total_cmp(&a.cpu_pct).then_with(|| b.rss_bytes.cmp(&a.rss_bytes)).then_with(|| a.pid.cmp(&b.pid))
        }),
        SortBy::Memory => out.sort_by(|a, b| {
            b.rss_bytes.cmp(&a.rss_bytes).then_with(|| b.cpu_pct.total_cmp(&a.cpu_pct)).then_with(|| a.pid.cmp(&b.pid))
        }),
        SortBy::Name => {
            out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.pid.cmp(&b.pid)));
        }
        SortBy::Pid => out.sort_by_key(|p| p.pid),
    }
    out
}

struct PerfWidgets {
    mini_areas: [gtk::DrawingArea; 5],
    mini_values: [gtk::Label; 5],
    detail_title: gtk::Label,
    detail_subtitle: gtk::Label,
    main_chart: gtk::DrawingArea,
    core_chart: gtk::DrawingArea,
    stats_grid: gtk::Box,
}

struct Inner {
    surface: Overlay,
    _css: gtk::CssProvider,
    user_autostart: PathBuf,
    collector: RefCell<Collector>,
    snapshot: RefCell<SystemSnapshot>,
    active_tab: Cell<Tab>,
    sort_by: Cell<SortBy>,
    perf_selected: Cell<PerfResource>,
    service_scope: Cell<ServiceScope>,
    proc_filter: RefCell<String>,
    details_filter: RefCell<String>,
    service_filter: RefCell<String>,
    services: RefCell<Vec<ServiceUnit>>,
    startup_apps: RefCell<Vec<StartupApp>>,
    timer: RefCell<Option<glib::SourceId>>,
    sidebar: gtk::ListBox,
    compact_tab_drop: gtk::DropDown,
    suppress_tab_drop: Cell<bool>,
    compact: Cell<bool>,
    stack: gtk::Stack,
    banner: gtk::Label,
    // Processes tab widgets
    summary_cpu: gtk::Label,
    summary_mem: gtk::Label,
    summary_disk: gtk::Label,
    summary_net: gtk::Label,
    proc_list: gtk::Box,
    proc_search: gtk::SearchEntry,
    // Performance tab widgets
    perf: PerfWidgets,
    // Startup apps widgets
    startup_list: gtk::Box,
    // Users tab widgets
    users_list: gtk::Box,
    // Details tab widgets
    details_list: gtk::Box,
    details_search: gtk::SearchEntry,
    // Services tab widgets
    services_list: gtk::Box,
    svc_search: gtk::SearchEntry,
    // Health & Security tab widgets
    health_list: gtk::Box,
}

#[allow(clippy::too_many_arguments)]
fn wire_responsive_sheet(
    surface: &Overlay,
    sheet: &gtk::Box,
    sidebar: &gtk::Box,
    compact_tab_drop: &gtk::DropDown,
    summary_strip: &gtk::FlowBox,
    proc_toolbar: &gtk::Box,
    svc_toolbar: &gtk::Box,
    perf_page: &gtk::Box,
    perf_list: &gtk::ListBox,
    weak: Weak<Inner>,
) {
    let sheet_ref = sheet.clone();
    let side_ref = sidebar.clone();
    let drop_ref = compact_tab_drop.clone();
    let strip_ref = summary_strip.clone();
    let proc_tb = proc_toolbar.clone();
    let svc_tb = svc_toolbar.clone();
    let perf_box = perf_page.clone();
    let perf_side = perf_list.clone();
    surface.connect_viewport_resize(move |w, h| {
        let (sw, sh) = neodesk_core::responsive::overlay_sheet_size(w, h, WIDTH_PX, HEIGHT_PX, 320, 320);
        let portrait = neodesk_core::responsive::Orientation::for_size(w, h)
            == neodesk_core::responsive::Orientation::Portrait
            || neodesk_core::responsive::Orientation::for_size(sw, sh)
                == neodesk_core::responsive::Orientation::Portrait;
        let compact = sw < 760 || sh < 480 || (portrait && sw < 960);
        sheet_ref.set_size_request(sw, sh);
        if compact {
            sheet_ref.add_css_class("tm-compact");
            side_ref.set_visible(false);
            drop_ref.set_visible(true);
            strip_ref.set_min_children_per_line(2);
            strip_ref.set_max_children_per_line(2);
            proc_tb.set_orientation(gtk::Orientation::Vertical);
            svc_tb.set_orientation(gtk::Orientation::Vertical);
            perf_box.set_orientation(gtk::Orientation::Vertical);
            perf_side.set_width_request(-1);
        } else {
            sheet_ref.remove_css_class("tm-compact");
            side_ref.set_width_request(SIDEBAR_PX);
            side_ref.set_visible(true);
            drop_ref.set_visible(false);
            strip_ref.set_min_children_per_line(4);
            strip_ref.set_max_children_per_line(4);
            proc_tb.set_orientation(gtk::Orientation::Horizontal);
            svc_tb.set_orientation(gtk::Orientation::Horizontal);
            perf_box.set_orientation(gtk::Orientation::Horizontal);
            perf_side.set_width_request(185);
        }
        if let Some(inner) = weak.upgrade()
            && inner.compact.replace(compact) != compact
        {
            let weak_rerender = Rc::downgrade(&inner);
            glib::idle_add_local_once(move || {
                TaskManager::with(&weak_rerender, TaskManager::rerender_active_tab);
            });
        }
    });
}

struct SheetPages {
    stack: gtk::Stack,
    summary_strip: gtk::FlowBox,
    proc_toolbar: gtk::Box,
    svc_toolbar: gtk::Box,
    perf_page: gtk::Box,
    perf_list: gtk::ListBox,
    perf: PerfWidgets,
    summary_cpu: gtk::Label,
    summary_mem: gtk::Label,
    summary_disk: gtk::Label,
    summary_net: gtk::Label,
    proc_list: gtk::Box,
    proc_search: gtk::SearchEntry,
    sort_buttons: Vec<(SortBy, gtk::Button)>,
    startup_list: gtk::Box,
    startup_refresh: gtk::Button,
    users_list: gtk::Box,
    details_list: gtk::Box,
    details_search: gtk::SearchEntry,
    services_list: gtk::Box,
    svc_search: gtk::SearchEntry,
    svc_user_btn: gtk::Button,
    svc_sys_btn: gtk::Button,
    svc_refresh: gtk::Button,
    health_list: gtk::Box,
    health_refresh: gtk::Button,
}

fn build_sheet_pages() -> SheetPages {
    let stack = gtk::Stack::builder()
        .hexpand(true)
        .vexpand(true)
        .vhomogeneous(false)
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(120)
        .build();
    let (
        proc_page,
        summary_strip,
        proc_toolbar,
        summary_cpu,
        summary_mem,
        summary_disk,
        summary_net,
        proc_list,
        proc_search,
        sort_buttons,
    ) = build_processes_page();
    let (perf_page, perf, perf_list) = build_performance_page();
    let (startup_page, startup_list, startup_refresh) = build_startup_page();
    let (users_page, users_list) = build_users_page();
    let (details_page, details_list, details_search) = build_details_page();
    let (services_page, svc_toolbar, services_list, svc_search, svc_user_btn, svc_sys_btn, svc_refresh) =
        build_services_page();
    let (health_page, health_list, health_refresh) = build_health_page();
    let perf_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .hexpand(true)
        .vexpand(true)
        .focusable(false)
        .child(&perf_page)
        .build();
    if let Some(vp) = perf_scroll.child() {
        vp.set_focusable(false);
    }
    perf_page.set_margin_top(6);
    perf_page.set_margin_bottom(6);
    perf_page.set_margin_start(6);
    perf_page.set_margin_end(6);
    for (page, tab) in [
        (proc_page.upcast_ref::<gtk::Widget>(), Tab::Processes),
        (perf_scroll.upcast_ref::<gtk::Widget>(), Tab::Performance),
        (startup_page.upcast_ref::<gtk::Widget>(), Tab::StartupApps),
        (users_page.upcast_ref::<gtk::Widget>(), Tab::Users),
        (details_page.upcast_ref::<gtk::Widget>(), Tab::Details),
        (services_page.upcast_ref::<gtk::Widget>(), Tab::Services),
        (health_page.upcast_ref::<gtk::Widget>(), Tab::Health),
    ] {
        // Leave room inside GtkStack's clipping bounds for 2 px focus outlines + 2 px offset (including HiDPI/fractional scales).
        page.set_margin_top(6);
        page.set_margin_bottom(6);
        page.set_margin_start(6);
        page.set_margin_end(6);
        stack.add_named(page, Some(tab.id()));
    }
    SheetPages {
        stack,
        summary_strip,
        proc_toolbar,
        svc_toolbar,
        perf_page,
        perf_list,
        perf,
        summary_cpu,
        summary_mem,
        summary_disk,
        summary_net,
        proc_list,
        proc_search,
        sort_buttons,
        startup_list,
        startup_refresh,
        users_list,
        details_list,
        details_search,
        services_list,
        svc_search,
        svc_user_btn,
        svc_sys_btn,
        svc_refresh,
        health_list,
        health_refresh,
    }
}

/// The built-in Task Manager overlay.
#[derive(Clone)]
pub struct TaskManager {
    inner: Rc<Inner>,
}

impl TaskManager {
    /// Build the centered frosted-glass Task Manager overlay (hidden until opened).
    #[must_use]
    pub fn new(dirs: &XdgDirs) -> Self {
        let surface = Overlay::new("neodesk-task-manager", "Task Manager", true);
        // Keep open if a polkit authentication prompt takes focus when controlling a system service.
        surface.set_close_on_focus_loss(false);
        let css = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);

        let sheet = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        sheet.add_css_class("neodesk-glass");
        sheet.add_css_class("neodesk-sheet");
        sheet.set_size_request(WIDTH_PX, HEIGHT_PX);

        let (sidebar_box, sidebar) = build_sidebar();
        sheet.append(&sidebar_box);

        // Right column: top close bar + status banner + view stack.
        let right =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).hexpand(true).vexpand(true).build();
        let (top_bar, compact_tab_drop, banner, close_btn) = build_top_bar();
        right.append(&top_bar);

        let pages = build_sheet_pages();
        right.append(&pages.stack);
        sheet.append(&right);
        wire_keyboard_navigation(&sidebar, &pages.stack, &pages.perf_list, &close_btn);
        surface.set_child(&sheet);

        let inner = Rc::new(Inner {
            surface: surface.clone(),
            _css: css,
            user_autostart: dirs.config_home.join("autostart"),
            collector: RefCell::new(Collector::default()),
            snapshot: RefCell::new(SystemSnapshot::default()),
            active_tab: Cell::new(Tab::Processes),
            sort_by: Cell::new(SortBy::Cpu),
            perf_selected: Cell::new(PerfResource::Cpu),
            service_scope: Cell::new(ServiceScope::User),
            proc_filter: RefCell::new(String::new()),
            details_filter: RefCell::new(String::new()),
            service_filter: RefCell::new(String::new()),
            services: RefCell::new(Vec::new()),
            startup_apps: RefCell::new(Vec::new()),
            timer: RefCell::new(None),
            sidebar,
            compact_tab_drop: compact_tab_drop.clone(),
            suppress_tab_drop: Cell::new(false),
            compact: Cell::new(false),
            stack: pages.stack,
            banner,
            summary_cpu: pages.summary_cpu,
            summary_mem: pages.summary_mem,
            summary_disk: pages.summary_disk,
            summary_net: pages.summary_net,
            proc_list: pages.proc_list,
            proc_search: pages.proc_search.clone(),
            perf: pages.perf,
            startup_list: pages.startup_list,
            users_list: pages.users_list,
            details_list: pages.details_list,
            details_search: pages.details_search.clone(),
            services_list: pages.services_list,
            svc_search: pages.svc_search.clone(),
            health_list: pages.health_list,
        });
        let tm = Self { inner };
        wire_responsive_sheet(
            &surface,
            &sheet,
            &sidebar_box,
            &compact_tab_drop,
            &pages.summary_strip,
            &pages.proc_toolbar,
            &pages.svc_toolbar,
            &pages.perf_page,
            &pages.perf_list,
            tm.weak(),
        );
        tm.wire(
            &close_btn,
            &pages.proc_search,
            &pages.sort_buttons,
            &pages.perf_list,
            &pages.startup_refresh,
            &pages.details_search,
            &pages.svc_search,
            &pages.svc_user_btn,
            &pages.svc_sys_btn,
            &pages.svc_refresh,
            &pages.health_refresh,
        );
        if let Some(first) = tm.inner.sidebar.row_at_index(0) {
            tm.inner.sidebar.select_row(Some(&first));
        }
        if let Some(first) = pages.perf_list.row_at_index(0) {
            pages.perf_list.select_row(Some(&first));
        }
        tm
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wire(
        &self,
        close_btn: &gtk::Button,
        proc_search: &gtk::SearchEntry,
        sort_buttons: &[(SortBy, gtk::Button)],
        perf_list: &gtk::ListBox,
        startup_refresh: &gtk::Button,
        details_search: &gtk::SearchEntry,
        svc_search: &gtk::SearchEntry,
        svc_user_btn: &gtk::Button,
        svc_sys_btn: &gtk::Button,
        svc_refresh: &gtk::Button,
        health_refresh: &gtk::Button,
    ) {
        let weak = self.weak();
        self.inner.surface.set_on_closed(move || Self::with(&weak, Self::stopped));

        self.inner.surface.bind_search(proc_search);
        self.inner.surface.bind_search(details_search);
        self.inner.surface.bind_search(svc_search);

        let weak = self.weak();
        close_btn.connect_clicked(move |_| Self::with(&weak, Self::close));

        let weak = self.weak();
        self.inner.sidebar.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let Ok(idx) = usize::try_from(row.index()) else { return };
            if let Some(&tab) = Tab::ALL.get(idx) {
                Self::with(&weak, |tm| tm.switch_tab(tab));
            }
        });

        let weak = self.weak();
        self.inner.compact_tab_drop.connect_selected_notify(move |dd| {
            if let Ok(idx) = usize::try_from(dd.selected())
                && let Some(&tab) = Tab::ALL.get(idx)
            {
                Self::with(&weak, |tm| {
                    if !tm.inner.suppress_tab_drop.get() {
                        tm.select_tab(tab);
                    }
                });
            }
        });

        let weak = self.weak();
        proc_search.connect_search_changed(move |entry| {
            let q = entry.text().to_string();
            Self::with(&weak, |tm| {
                tm.inner.proc_filter.replace(q);
                tm.render_processes();
            });
        });

        for (mode, button) in sort_buttons {
            let mode = *mode;
            let weak = self.weak();
            button.connect_clicked(move |_| {
                Self::with(&weak, |tm| {
                    tm.inner.sort_by.set(mode);
                    tm.render_processes();
                });
            });
        }

        self.wire_performance(perf_list);

        let weak = self.weak();
        startup_refresh.connect_clicked(move |_| Self::with(&weak, Self::reload_startup_apps));

        let weak = self.weak();
        details_search.connect_search_changed(move |entry| {
            let q = entry.text().to_string();
            Self::with(&weak, |tm| {
                tm.inner.details_filter.replace(q);
                tm.render_details();
            });
        });

        let weak = self.weak();
        svc_search.connect_search_changed(move |entry| {
            let q = entry.text().to_string();
            Self::with(&weak, |tm| {
                tm.inner.service_filter.replace(q);
                tm.render_services();
            });
        });

        let weak = self.weak();
        svc_user_btn.connect_clicked(move |_| {
            Self::with(&weak, |tm| {
                tm.inner.service_scope.set(ServiceScope::User);
                tm.reload_services();
            });
        });
        let weak = self.weak();
        svc_sys_btn.connect_clicked(move |_| {
            Self::with(&weak, |tm| {
                tm.inner.service_scope.set(ServiceScope::System);
                tm.reload_services();
            });
        });
        let weak = self.weak();
        svc_refresh.connect_clicked(move |_| Self::with(&weak, Self::reload_services));
        let weak = self.weak();
        health_refresh.connect_clicked(move |_| Self::with(&weak, Self::reload_health));
    }

    fn wire_performance(&self, perf_list: &gtk::ListBox) {
        let weak = self.weak();
        perf_list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let Ok(idx) = usize::try_from(row.index()) else { return };
            if let Some(&res) = PerfResource::ALL.get(idx) {
                Self::with(&weak, |tm| {
                    tm.inner.perf_selected.set(res);
                    tm.render_performance();
                });
            }
        });
        for (idx, res) in PerfResource::ALL.into_iter().enumerate() {
            let weak = self.weak();
            self.inner.perf.mini_areas[idx].set_draw_func(move |_, cr, w, h| {
                if let Some(inner) = weak.upgrade() {
                    let hist = &inner.collector.borrow().history;
                    let accent = charts::theme_accent();
                    let (series, max) = mini_series(hist, res);
                    charts::draw_mini_sparkline(cr, f64::from(w), f64::from(h), &series, max, accent);
                }
            });
        }
        let weak = self.weak();
        self.inner.perf.main_chart.set_draw_func(move |_, cr, w, h| {
            if let Some(inner) = weak.upgrade() {
                let hist = &inner.collector.borrow().history;
                let res = inner.perf_selected.get();
                let accent = charts::theme_accent();
                let (primary, secondary, max) = detail_series(hist, res);
                charts::draw_area_chart(cr, f64::from(w), f64::from(h), &primary, secondary.as_deref(), max, accent);
            }
        });
        let weak = self.weak();
        self.inner.perf.core_chart.set_draw_func(move |_, cr, w, h| {
            if let Some(inner) = weak.upgrade() {
                let cores = &inner.snapshot.borrow().per_core_pct;
                charts::draw_core_bars(cr, f64::from(w), f64::from(h), cores, charts::theme_accent());
            }
        });
    }

    /// The underlying GTK window (for latency tracking and tests).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Whether the overlay is currently visible.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.surface.is_open()
    }

    /// Toggle visibility (or jump to `tab` / move onto the active monitor & workspace when open elsewhere).
    #[must_use]
    pub fn toggle(&self, tab: Option<Tab>) -> bool {
        if self.is_open() && !self.inner.surface.is_open_on_other_target() {
            if let Some(wanted) = tab
                && wanted != self.inner.active_tab.get()
            {
                self.select_tab(wanted);
                return true;
            }
            self.close();
            false
        } else {
            if let Some(wanted) = tab {
                self.select_tab(wanted);
            }
            self.open();
            true
        }
    }

    /// Open the overlay and start the 1-second live telemetry timer.
    pub fn open(&self) {
        self.clear_banner();
        self.tick();
        if self.inner.active_tab.get() == Tab::StartupApps {
            self.reload_startup_apps();
        } else if self.inner.active_tab.get() == Tab::Services {
            self.reload_services();
        } else if self.inner.active_tab.get() == Tab::Health {
            self.reload_health();
        }
        self.start_timer();
        self.inner.surface.open();
        if self.inner.sidebar.is_visible()
            && let Some(row) = self.inner.sidebar.selected_row()
        {
            row.grab_focus();
        }
    }

    /// Close the overlay and stop background polling.
    pub fn close(&self) {
        self.inner.surface.close();
    }

    fn stop_timer(&self) {
        if let Some(id) = self.inner.timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn stopped(&self) {
        self.stop_timer();
        for search in [&self.inner.proc_search, &self.inner.details_search, &self.inner.svc_search] {
            if !search.text().is_empty() {
                search.set_text("");
            }
        }
        self.inner.proc_filter.borrow_mut().clear();
        self.inner.details_filter.borrow_mut().clear();
        self.inner.service_filter.borrow_mut().clear();
        // Release heavy process/service/detail/health row widget trees on close so resident RSS returns to baseline.
        clear_box(&self.inner.proc_list);
        clear_box(&self.inner.details_list);
        clear_box(&self.inner.services_list);
        clear_box(&self.inner.users_list);
        clear_box(&self.inner.startup_list);
        clear_box(&self.inner.health_list);
        crate::memory::settle();
    }

    fn start_timer(&self) {
        self.stop_timer();
        let weak = self.weak();
        let id = glib::timeout_add_local(REFRESH_INTERVAL, move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let tm = Self { inner };
            if !tm.is_open() {
                tm.inner.timer.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            tm.tick();
            glib::ControlFlow::Continue
        });
        self.inner.timer.replace(Some(id));
    }

    fn select_tab(&self, tab: Tab) {
        if let Some(idx) = Tab::ALL.iter().position(|t| *t == tab)
            && let Ok(i) = i32::try_from(idx)
            && let Some(row) = self.inner.sidebar.row_at_index(i)
        {
            self.inner.sidebar.select_row(Some(&row));
            if self.is_open() && self.inner.sidebar.is_visible() {
                row.grab_focus();
            }
        }
        if self.inner.active_tab.get() != tab {
            self.switch_tab(tab);
        }
    }

    fn switch_tab(&self, tab: Tab) {
        self.inner.active_tab.set(tab);
        if let Some(idx) = Tab::ALL.iter().position(|t| *t == tab).and_then(|i| u32::try_from(i).ok())
            && self.inner.compact_tab_drop.selected() != idx
        {
            self.inner.suppress_tab_drop.set(true);
            self.inner.compact_tab_drop.set_selected(idx);
            self.inner.suppress_tab_drop.set(false);
        }
        self.inner.stack.set_visible_child_name(tab.id());
        match tab {
            Tab::Processes => self.render_processes(),
            Tab::Performance => self.render_performance(),
            Tab::StartupApps => self.reload_startup_apps(),
            Tab::Users => self.render_users(),
            Tab::Details => self.render_details(),
            Tab::Services => self.reload_services(),
            Tab::Health => self.reload_health(),
        }
    }

    fn rerender_active_tab(&self) {
        if !self.is_open() {
            return;
        }
        match self.inner.active_tab.get() {
            Tab::Processes => self.render_processes(),
            Tab::Users => self.render_users(),
            Tab::Details => self.render_details(),
            Tab::Services => self.render_services(),
            Tab::Performance | Tab::StartupApps | Tab::Health => {}
        }
    }

    fn tick(&self) {
        let snap = self.inner.collector.borrow_mut().sample();
        self.inner.snapshot.replace(snap);
        match self.inner.active_tab.get() {
            Tab::Processes => self.render_processes(),
            Tab::Performance => self.render_performance(),
            Tab::Users => self.render_users(),
            Tab::Details => self.render_details(),
            Tab::StartupApps | Tab::Services | Tab::Health => {}
        }
    }

    fn reload_health(&self) {
        clear_box(&self.inner.health_list);
        self.inner.health_list.append(&label("Scanning security posture, disks, and snapshots…", &["tm-dim"], 0.0));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let posture = security::audit_posture();
            let block_devs = disks::list_block_devices();
            let snapshots = disks::list_snapshots();
            let _ = tx.send((posture, block_devs, snapshots));
        });
        let weak = self.weak();
        glib::timeout_add_local(RESULT_POLL, move || {
            let Ok((posture, block_devs, snapshots)) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            Self::with(&weak, |tm| tm.render_health(&posture, block_devs, snapshots));
            glib::ControlFlow::Break
        });
    }

    fn render_health(
        &self,
        posture: &security::SecurityPosture,
        block_devs: Result<Vec<disks::BlockDevice>, String>,
        snapshots: Result<Vec<disks::SnapshotInfo>, String>,
    ) {
        clear_box(&self.inner.health_list);
        self.inner.health_list.append(&label("SECURITY POSTURE", &["tm-section"], 0.0));
        let score = posture.score();
        let fw_text = match &posture.firewall {
            security::FirewallState::Active { backend } => format!("Active ({backend})"),
            security::FirewallState::Inactive { backend } => format!("Inactive ({backend})"),
            security::FirewallState::Unknown => "Unconfirmed".to_owned(),
        };
        let sb_text = match posture.secure_boot {
            security::SecureBootState::Enabled => "Enabled",
            security::SecureBootState::Disabled => "Disabled",
            security::SecureBootState::Unsupported => "Not supported",
        };
        let lock_text = match posture.lockdown {
            security::LockdownMode::Integrity => "Integrity",
            security::LockdownMode::Confidentiality => "Confidentiality",
            security::LockdownMode::None => "Disabled",
            security::LockdownMode::Unknown => "Unavailable",
        };
        let luks_text = if posture.luks_encrypted { "LUKS detected" } else { "Not detected" };
        let ssh_text = if posture.sshd_active { "Running" } else { "Stopped" };
        self.inner.health_list.append(&health_card(
            &format!("Enterprise Security Score: {score} / 100"),
            &format!(
                "Firewall: {fw_text}  ·  Secure Boot: {sb_text}  ·  Lockdown: {lock_text}  ·  Disk Encryption: {luks_text}  ·  SSH: {ssh_text}"
            ),
            score >= 60,
        ));
        for warn in posture.warnings() {
            let warn_lbl = label(&format!("• {warn}"), &["tm-dim"], 0.0);
            warn_lbl.set_wrap(true);
            warn_lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            warn_lbl.set_width_chars(1);
            self.inner.health_list.append(&warn_lbl);
        }

        self.inner.health_list.append(&label("DISKS & PARTITIONS", &["tm-section"], 0.0));
        match block_devs {
            Ok(devs) if !devs.is_empty() => {
                for dev in devs {
                    let media = dev.media_label();
                    let model = dev.model.as_deref().unwrap_or_else(|| {
                        if dev.is_zram() || dev.is_optical() || dev.is_loop() { media } else { "Block device" }
                    });
                    let omit_partitions =
                        dev.children.is_empty() && (dev.is_optical() || dev.is_zram() || dev.is_loop());
                    let detail = if omit_partitions {
                        format!("{}  ·  {}  ·  {}", dev.path, format_bytes(dev.size_bytes), media)
                    } else {
                        format!(
                            "{}  ·  {}  ·  {}  ·  {} partitions",
                            dev.path,
                            format_bytes(dev.size_bytes),
                            media,
                            dev.children.len()
                        )
                    };
                    self.inner.health_list.append(&health_card(&format!("{} — {model}", dev.name), &detail, true));
                }
            }
            Ok(_) => self.inner.health_list.append(&label("No block devices reported.", &["tm-dim"], 0.0)),
            Err(err) => {
                self.inner.health_list.append(&label(&format!("Disk scan unavailable: {err}"), &["tm-dim"], 0.0));
            }
        }

        self.inner.health_list.append(&label("SYSTEM SNAPSHOTS", &["tm-section"], 0.0));
        match snapshots {
            Ok(list) if !list.is_empty() => {
                for snap in list.into_iter().take(12) {
                    let when = snap.timestamp.as_deref().unwrap_or("Snapshot");
                    self.inner.health_list.append(&health_card(
                        &format!("#{} — {}", snap.id, snap.description),
                        &format!("{when}  ·  {}", snap.target),
                        true,
                    ));
                }
            }
            Ok(_) => self.inner.health_list.append(&label("No Btrfs / Snapper snapshots found.", &["tm-dim"], 0.0)),
            Err(err) => self.inner.health_list.append(&label(&err, &["tm-dim"], 0.0)),
        }
    }

    fn show_banner(&self, message: &str) {
        self.inner.banner.set_label(message);
        self.inner.banner.set_visible(!message.is_empty());
    }

    fn clear_banner(&self) {
        self.inner.banner.set_visible(false);
    }

    fn render_processes(&self) {
        let snap = self.inner.snapshot.borrow();
        self.inner.summary_cpu.set_label(&format!("CPU {:.0}%", snap.cpu_pct));
        self.inner.summary_mem.set_label(&format!(
            "Memory {:.0}% ({}/{})",
            snap.memory.used_pct(),
            format_bytes(snap.memory.used),
            format_bytes(snap.memory.total)
        ));
        self.inner.summary_disk.set_label(&format!(
            "Disk R {} · W {}",
            format_rate(snap.disk_read_bps),
            format_rate(snap.disk_write_bps)
        ));
        self.inner.summary_net.set_label(&format!(
            "Net \u{2193} {} · \u{2191} {}",
            format_rate(snap.net_rx_bps),
            format_rate(snap.net_tx_bps)
        ));

        let query = self.inner.proc_filter.borrow().clone();
        let all_rows = filter_and_sort_processes(&snap.processes, &query, self.inner.sort_by.get());
        drop(snap);

        let (app_rows, bg_rows) = partition_and_collapse_processes(all_rows);

        clear_box(&self.inner.proc_list);
        let compact = self.inner.compact.get();
        // Keep the action column identical width across Protected and actionable rows so CPU &
        // Memory columns align cleanly on every row (#168).
        let action_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let mut rendered = 0_usize;

        if !app_rows.is_empty() {
            self.inner.proc_list.append(&label(&format!("APPS ({})", app_rows.len()), &["tm-section"], 0.0));
            for proc in app_rows {
                if rendered >= MAX_VISIBLE_ROWS {
                    break;
                }
                self.append_process_row(&proc, compact, &action_group);
                rendered += 1;
            }
        }
        if !bg_rows.is_empty() && rendered < MAX_VISIBLE_ROWS {
            self.inner.proc_list.append(&label(
                &format!("BACKGROUND PROCESSES ({})", bg_rows.len()),
                &["tm-section"],
                0.0,
            ));
            for proc in bg_rows {
                if rendered >= MAX_VISIBLE_ROWS {
                    break;
                }
                self.append_process_row(&proc, compact, &action_group);
                rendered += 1;
            }
        }
        if rendered == 0 && !query.trim().is_empty() {
            let empty = label(&format!("No results for \u{201c}{}\u{201d}", query.trim()), &["tm-dim"], 0.5);
            empty.set_margin_top(24);
            self.inner.proc_list.append(&empty);
        }
    }

    fn append_process_row(&self, proc: &ProcessInfo, compact: bool, action_group: &gtk::SizeGroup) {
        let title = label(&proc.name, &[], 0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_width_chars(1);
        let kind = if proc.is_app { "App" } else { "Background" };
        let sub_text = if proc.pid > 0 {
            format!("{kind} \u{00b7} PID {} \u{00b7} {}", proc.pid, proc.user)
        } else {
            format!("{kind} \u{00b7} {}", proc.user)
        };
        let sub = label(&sub_text, &["tm-dim"], 0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub.set_width_chars(1);

        let cpu_lbl = label(&format!("{:5.1}%", proc.cpu_pct), &["tm-mono"], 1.0);
        let mem_lbl = label(&format_bytes(proc.rss_bytes), &["tm-mono"], 1.0);

        let action_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        // Prevent child hexpand from propagating to action_box so SizeGroup enforces exact button-column width (#168).
        action_box.set_hexpand(false);
        action_box.set_halign(gtk::Align::End);
        if proc.protected {
            let badge = label("Protected", &["tm-dim"], 1.0);
            badge.set_hexpand(true);
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Center);
            action_box.append(&badge);
        } else {
            let end_btn = gtk::Button::with_label("End task");
            end_btn.add_css_class("flat");
            end_btn.add_css_class("tm-row-btn");
            let kill_btn = gtk::Button::with_label("Kill");
            kill_btn.add_css_class("flat");
            kill_btn.add_css_class("tm-row-btn");
            kill_btn.add_css_class("tm-danger");

            let pid = proc.pid;
            let weak = self.weak();
            end_btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.send_signal(pid, Signal::SIGTERM)));
            let weak = self.weak();
            kill_btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.send_signal(pid, Signal::SIGKILL)));
            action_box.append(&end_btn);
            action_box.append(&kill_btn);
        }
        action_group.add_widget(&action_box);

        let icon_px = if compact { 16 } else { 18 };
        let icon_img =
            proc.icon.as_deref().and_then(|spec| crate::ui::image_from_icon(spec, icon_px)).unwrap_or_else(|| {
                let fallback = gtk::Image::from_icon_name("application-x-executable");
                fallback.set_pixel_size(icon_px);
                fallback
            });
        icon_img.set_valign(gtk::Align::Center);

        if compact {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
            row.add_css_class("tm-row");
            title.set_hexpand(true);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            top.append(&icon_img);
            top.append(&title);
            top.append(&cpu_lbl);
            top.append(&mem_lbl);
            sub.set_hexpand(true);
            sub.set_valign(gtk::Align::Center);
            let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            bottom.append(&sub);
            bottom.append(&action_box);
            row.append(&top);
            row.append(&bottom);
            self.inner.proc_list.append(&row);
        } else {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("tm-row");
            row.append(&icon_img);
            let name_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
            name_col.append(&title);
            name_col.append(&sub);
            cpu_lbl.set_width_request(62);
            mem_lbl.set_width_request(78);
            row.append(&name_col);
            row.append(&cpu_lbl);
            row.append(&mem_lbl);
            row.append(&action_box);
            self.inner.proc_list.append(&row);
        }
    }

    fn send_signal(&self, pid: i32, sig: Signal) {
        match signal_process(pid, sig) {
            Ok(()) => {
                self.show_banner(&format!("Sent {sig} to PID {pid}"));
                self.tick();
            }
            Err(err) => self.show_banner(&err),
        }
    }

    fn adjust_nice(&self, pid: i32, target: i32) {
        match renice_process(pid, target) {
            Ok(()) => {
                self.show_banner(&format!("Set PID {pid} nice priority to {}", target.clamp(-20, 19)));
                self.tick();
            }
            Err(err) => self.show_banner(&err),
        }
    }

    fn render_performance(&self) {
        let snap = self.inner.snapshot.borrow();
        let perf = &self.inner.perf;

        perf.mini_values[0].set_label(&format!("{:.0}%", snap.cpu_pct));
        perf.mini_values[1].set_label(&format!("{:.0}%", snap.memory.used_pct()));
        perf.mini_values[2].set_label(&format_rate(snap.disk_read_bps + snap.disk_write_bps));
        perf.mini_values[3].set_label(&format_rate(snap.net_rx_bps + snap.net_tx_bps));
        perf.mini_values[4].set_label(&if snap.gpu.available {
            format!("{:.0}%", snap.gpu.busy_pct)
        } else {
            "N/A".to_owned()
        });
        for area in &perf.mini_areas {
            area.queue_draw();
        }

        let res = self.inner.perf_selected.get();
        perf.detail_title.set_label(res.title());
        perf.core_chart.set_visible(res == PerfResource::Cpu && !snap.per_core_pct.is_empty());
        clear_box(&perf.stats_grid);

        match res {
            PerfResource::Cpu => {
                perf.detail_subtitle.set_label(&snap.cpu_model);
                let freq = if snap.cpu_freq_mhz > 0 {
                    format!("{}.{:02} GHz", snap.cpu_freq_mhz / 1000, (snap.cpu_freq_mhz % 1000) / 10)
                } else {
                    "N/A".to_owned()
                };
                add_stat_pairs(
                    &perf.stats_grid,
                    &[
                        ("Utilization", format!("{:.1}%", snap.cpu_pct)),
                        ("Speed", freq),
                        ("Logical cores", snap.per_core_pct.len().to_string()),
                        ("Processes", snap.processes.len().to_string()),
                        ("Threads", snap.total_threads.to_string()),
                        ("Uptime", format_uptime(snap.uptime_secs)),
                    ],
                );
            }
            PerfResource::Memory => {
                perf.detail_subtitle.set_label(&format!("{} physical RAM", format_bytes(snap.memory.total)));
                add_stat_pairs(
                    &perf.stats_grid,
                    &[
                        ("In use", format!("{} ({:.1}%)", format_bytes(snap.memory.used), snap.memory.used_pct())),
                        ("Available", format_bytes(snap.memory.available)),
                        ("Cached", format_bytes(snap.memory.cached)),
                        (
                            "Swap",
                            format!(
                                "{} / {}",
                                format_bytes(snap.memory.swap_used),
                                format_bytes(snap.memory.swap_total)
                            ),
                        ),
                    ],
                );
            }
            PerfResource::Disk => {
                perf.detail_subtitle.set_label("Physical block devices (solid: Read, dashed: Write)");
                add_stat_pairs(
                    &perf.stats_grid,
                    &[
                        ("Read speed", format_rate(snap.disk_read_bps)),
                        ("Write speed", format_rate(snap.disk_write_bps)),
                        ("Combined", format_rate(snap.disk_read_bps + snap.disk_write_bps)),
                    ],
                );
            }
            PerfResource::Network => {
                perf.detail_subtitle.set_label("Active non-loopback interfaces (solid: Receive, dashed: Send)");
                add_stat_pairs(
                    &perf.stats_grid,
                    &[
                        ("Receive", format_rate(snap.net_rx_bps)),
                        ("Send", format_rate(snap.net_tx_bps)),
                        ("Combined", format_rate(snap.net_rx_bps + snap.net_tx_bps)),
                    ],
                );
            }
            PerfResource::Gpu => {
                let subtitle = if snap.gpu.available {
                    snap.gpu.name.clone()
                } else {
                    "No DRM GPU busy telemetry exposed by current driver".to_owned()
                };
                perf.detail_subtitle.set_label(&subtitle);
                let vram = if snap.gpu.vram_total > 0 {
                    format!("{} / {}", format_bytes(snap.gpu.vram_used), format_bytes(snap.gpu.vram_total))
                } else {
                    "Shared / N/A".to_owned()
                };
                add_stat_pairs(
                    &perf.stats_grid,
                    &[("GPU utilization", format!("{:.1}%", snap.gpu.busy_pct)), ("Dedicated VRAM", vram)],
                );
            }
        }
        perf.main_chart.queue_draw();
        perf.core_chart.queue_draw();
    }

    fn reload_startup_apps(&self) {
        let apps = list_startup_apps(Path::new(SYSTEM_AUTOSTART), &self.inner.user_autostart);
        self.inner.startup_apps.replace(apps);
        self.render_startup_apps();
    }

    fn render_startup_apps(&self) {
        clear_box(&self.inner.startup_list);
        let apps = self.inner.startup_apps.borrow().clone();
        if apps.is_empty() {
            self.inner.startup_list.append(&label("No XDG autostart applications found", &["tm-dim"], 0.0));
            return;
        }
        for app in apps {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("tm-row");
            let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
            let name_lbl = label(&app.name, &[], 0.0);
            name_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            name_lbl.set_width_chars(1);
            text_col.append(&name_lbl);
            let detail = if app.comment.is_empty() { &app.command } else { &app.comment };
            let sub = label(detail, &["tm-dim"], 0.0);
            sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
            sub.set_width_chars(1);
            text_col.append(&sub);

            let sw = gtk::Switch::builder().active(app.enabled).valign(gtk::Align::Center).build();
            a11y::name(&sw, &format!("Enable {} at login", app.name), None);
            let app_clone = app.clone();
            let weak = self.weak();
            sw.connect_state_set(move |_, active| {
                Self::with(&weak, |tm| match set_startup_enabled(&tm.inner.user_autostart, &app_clone, active) {
                    Ok(()) => tm.show_banner(&format!(
                        "{} {} at login",
                        if active { "Enabled" } else { "Disabled" },
                        app_clone.name
                    )),
                    Err(err) => tm.show_banner(&err),
                });
                glib::Propagation::Proceed
            });
            row.append(&text_col);
            row.append(&sw);
            self.inner.startup_list.append(&row);
        }
    }

    fn render_users(&self) {
        clear_box(&self.inner.users_list);
        let compact = self.inner.compact.get();
        let snap = self.inner.snapshot.borrow();
        for user in &snap.users {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, if compact { 6 } else { 10 });
            row.add_css_class("tm-row");
            let name_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
            let user_lbl = label(&user.user, &[], 0.0);
            user_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            user_lbl.set_width_chars(1);
            let sub_lbl = label(&format_user_summary(user.uid, user.processes), &["tm-dim"], 0.0);
            sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            sub_lbl.set_width_chars(1);
            name_col.append(&user_lbl);
            name_col.append(&sub_lbl);
            let cpu = label(&format!("{:5.1}% CPU", user.cpu_pct), &["tm-mono"], 1.0);
            let mem = label(&format_bytes(user.rss_bytes), &["tm-mono"], 1.0);
            if !compact {
                cpu.set_width_request(95);
                mem.set_width_request(90);
            }
            row.append(&name_col);
            row.append(&cpu);
            row.append(&mem);
            self.inner.users_list.append(&row);
        }
    }

    fn render_details(&self) {
        let snap = self.inner.snapshot.borrow();
        let query = self.inner.details_filter.borrow().clone();
        let rows: Vec<ProcessInfo> = filter_and_sort_processes(&snap.processes, &query, SortBy::Pid)
            .into_iter()
            .filter(|proc| proc.group_key.as_deref() != Some("System"))
            .collect();
        drop(snap);

        clear_box(&self.inner.details_list);
        if rows.is_empty() && !query.trim().is_empty() {
            let empty = label(&format!("No results for \u{201c}{}\u{201d}", query.trim()), &["tm-dim"], 0.5);
            empty.set_margin_top(24);
            self.inner.details_list.append(&empty);
            return;
        }
        let compact = self.inner.compact.get();
        let action_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        for proc in rows.into_iter().take(MAX_VISIBLE_ROWS) {
            let pid_lbl = label(&proc.pid.to_string(), &["tm-mono"], 1.0);
            let top = label(
                &format!(
                    "{}  [{} \u{00b7} {} \u{00b7} {} thr \u{00b7} nice {}]",
                    proc.name, proc.user, proc.state, proc.threads, proc.nice
                ),
                &[],
                0.0,
            );
            top.set_ellipsize(gtk::pango::EllipsizeMode::End);
            top.set_width_chars(1);
            let cmd = label(&proc.cmdline, &["tm-dim", "tm-mono"], 0.0);
            cmd.set_ellipsize(gtk::pango::EllipsizeMode::End);
            cmd.set_width_chars(1);

            let rss = label(&format_bytes(proc.rss_bytes), &["tm-mono"], 1.0);

            let (pid, cur_nice) = (proc.pid, proc.nice);
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            actions.set_hexpand(false);
            actions.set_halign(gtk::Align::End);
            actions.set_valign(gtk::Align::Center);
            if proc.protected {
                let badge = label("Protected", &["tm-dim"], 1.0);
                badge.set_hexpand(true);
                badge.set_halign(gtk::Align::End);
                badge.set_valign(gtk::Align::Center);
                actions.append(&badge);
            } else {
                let lower_btn = gtk::Button::with_label("Nice+");
                lower_btn.add_css_class("flat");
                lower_btn.add_css_class("tm-row-btn");
                lower_btn.set_tooltip_text(Some("Lower scheduling priority (higher nice)"));
                let raise_btn = gtk::Button::with_label("Nice-");
                raise_btn.add_css_class("flat");
                raise_btn.add_css_class("tm-row-btn");
                raise_btn.set_tooltip_text(Some("Raise scheduling priority (lower nice)"));
                let weak = self.weak();
                lower_btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.adjust_nice(pid, cur_nice + 5)));
                let weak = self.weak();
                raise_btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.adjust_nice(pid, cur_nice - 5)));

                let kill_btn = gtk::Button::with_label("End");
                kill_btn.add_css_class("flat");
                kill_btn.add_css_class("tm-row-btn");
                kill_btn.add_css_class("tm-danger");
                let weak = self.weak();
                kill_btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.send_signal(pid, Signal::SIGTERM)));

                actions.append(&lower_btn);
                actions.append(&raise_btn);
                actions.append(&kill_btn);
            }
            if !compact {
                action_group.add_widget(&actions);
            }

            if compact {
                let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
                row.add_css_class("tm-row");
                top.set_hexpand(true);
                let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                top_row.append(&pid_lbl);
                top_row.append(&top);
                top_row.append(&rss);
                cmd.set_hexpand(true);
                cmd.set_valign(gtk::Align::Center);
                let bottom_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                bottom_row.append(&cmd);
                bottom_row.append(&actions);
                row.append(&top_row);
                row.append(&bottom_row);
                self.inner.details_list.append(&row);
            } else {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("tm-row");
                pid_lbl.set_width_request(54);
                rss.set_width_request(76);
                let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
                col.append(&top);
                col.append(&cmd);
                row.append(&pid_lbl);
                row.append(&col);
                row.append(&rss);
                row.append(&actions);
                self.inner.details_list.append(&row);
            }
        }
    }

    fn reload_services(&self) {
        let scope = self.inner.service_scope.get();
        let (tx, rx) = std::sync::mpsc::channel::<(ServiceScope, Vec<ServiceUnit>)>();
        std::thread::spawn(move || {
            let _ = tx.send((scope, list_services(scope)));
        });
        let weak = self.weak();
        glib::timeout_add_local(RESULT_POLL, move || {
            let Ok((loaded_scope, units)) = rx.try_recv() else { return glib::ControlFlow::Continue };
            Self::with(&weak, |tm| {
                if tm.inner.service_scope.get() == loaded_scope {
                    tm.inner.services.replace(units);
                    tm.render_services();
                }
            });
            glib::ControlFlow::Break
        });
    }

    fn render_services(&self) {
        clear_box(&self.inner.services_list);
        let raw_query = self.inner.service_filter.borrow().clone();
        let trimmed_query = raw_query.trim();
        let q = trimmed_query.to_lowercase();
        let units: Vec<ServiceUnit> = self
            .inner
            .services
            .borrow()
            .iter()
            .filter(|u| {
                q.is_empty()
                    || u.display_name().to_lowercase().contains(&q)
                    || u.unit.to_lowercase().contains(&q)
                    || u.description.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        if units.is_empty() {
            let msg = if trimmed_query.is_empty() {
                "No matching services".to_owned()
            } else {
                format!("No results for \u{201c}{trimmed_query}\u{201d}")
            };
            let empty = label(&msg, &["tm-dim"], 0.5);
            empty.set_margin_top(24);
            self.inner.services_list.append(&empty);
            return;
        }
        let compact = self.inner.compact.get();
        for svc in units.into_iter().take(MAX_VISIBLE_SERVICES) {
            let display = svc.display_name();
            let title = label(&display, &[], 0.0);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_width_chars(1);
            let desc = label(&svc.unit, &["tm-dim", "tm-mono"], 0.0);
            desc.set_ellipsize(gtk::pango::EllipsizeMode::End);
            desc.set_width_chars(1);

            let status_css = match svc.active.as_str() {
                "active" => "tm-status-active",
                "failed" => "tm-status-failed",
                _ => "tm-status-inactive",
            };
            let status = label(&format!("{} ({})", svc.active, svc.sub), &[status_css], 1.0);
            status.set_ellipsize(gtk::pango::EllipsizeMode::End);

            let start_btn = gtk::Button::with_label("Start");
            start_btn.add_css_class("flat");
            start_btn.add_css_class("tm-row-btn");
            let stop_btn = gtk::Button::with_label("Stop");
            stop_btn.add_css_class("flat");
            stop_btn.add_css_class("tm-row-btn");
            let restart_btn = gtk::Button::with_label("Restart");
            restart_btn.add_css_class("flat");
            restart_btn.add_css_class("tm-row-btn");

            for (btn, act) in [
                (&start_btn, ServiceAction::Start),
                (&stop_btn, ServiceAction::Stop),
                (&restart_btn, ServiceAction::Restart),
            ] {
                let unit = svc.unit.clone();
                let scope = svc.scope;
                let weak = self.weak();
                btn.connect_clicked(move |_| Self::with(&weak, |tm| tm.run_service_action(scope, act, &unit)));
            }

            if compact {
                let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
                row.add_css_class("tm-row");
                title.set_hexpand(true);
                let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                top_row.append(&title);
                top_row.append(&status);
                desc.set_hexpand(true);
                desc.set_valign(gtk::Align::Center);
                let bottom_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                bottom_row.append(&desc);
                bottom_row.append(&start_btn);
                bottom_row.append(&stop_btn);
                bottom_row.append(&restart_btn);
                row.append(&top_row);
                row.append(&bottom_row);
                self.inner.services_list.append(&row);
            } else {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("tm-row");
                let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
                col.append(&title);
                col.append(&desc);
                status.set_width_request(118);
                row.append(&col);
                row.append(&status);
                row.append(&start_btn);
                row.append(&stop_btn);
                row.append(&restart_btn);
                self.inner.services_list.append(&row);
            }
        }
    }

    fn run_service_action(&self, scope: ServiceScope, action: ServiceAction, unit: &str) {
        let unit = unit.to_owned();
        self.show_banner(&format!("Running {} on {unit}...", action.as_str()));
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let _ = tx.send(control_service(scope, action, &unit));
        });
        let weak = self.weak();
        glib::timeout_add_local(Duration::from_millis(80), move || {
            let Ok(result) = rx.try_recv() else { return glib::ControlFlow::Continue };
            Self::with(&weak, |tm| {
                match result {
                    Ok(msg) => tm.show_banner(&msg),
                    Err(err) => tm.show_banner(&err),
                }
                tm.reload_services();
            });
            glib::ControlFlow::Break
        });
    }
}

// Widget builders & helpers -------------------------------------------------------------------------------------------

fn build_sidebar() -> (gtk::Box, gtk::ListBox) {
    let sidebar_box =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).width_request(SIDEBAR_PX).build();
    sidebar_box.append(&label("Task Manager", &["heading"], 0.0));
    let sidebar = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
    sidebar.add_css_class("tm-sidebar");
    a11y::name(&sidebar, "Task Manager views", None);
    for tab in Tab::ALL {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_icon_name(tab.icon()));
        row.append(&label(tab.title(), &[], 0.0));
        sidebar.append(&row);
        if let Some(list_row) = sidebar.last_child().and_downcast::<gtk::ListBoxRow>() {
            a11y::name(&list_row, tab.title(), None);
        }
    }
    sidebar_box.append(&sidebar);
    (sidebar_box, sidebar)
}

fn ellipsizing_dropdown_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let lbl =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).width_chars(1).build();
            item.set_child(Some(&lbl));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(lbl), Some(option)) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>())
        {
            lbl.set_label(&option.string());
        }
    });
    factory
}

fn wire_keyboard_navigation(
    sidebar: &gtk::ListBox,
    stack: &gtk::Stack,
    perf_list: &gtk::ListBox,
    close_btn: &gtk::Button,
) {
    // Tab / Shift+Tab cycle cleanly: sidebar (selected row) -> active page widgets -> Close -> sidebar.
    // Up/Down/Home/End switch sidebar tabs without Tab stepping through other sidebar rows (matching
    // Settings' `sidebar_keys`).
    let sidebar_keys = gtk::EventControllerKey::new();
    sidebar_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let stack_for_tab = stack.clone();
    let close_for_tab = close_btn.clone();
    sidebar_keys.connect_key_pressed(move |_, key, _, state| {
        let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
        if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
            close_for_tab.grab_focus();
            return glib::Propagation::Stop;
        }
        if key == gtk::gdk::Key::Tab {
            if !stack_for_tab.child_focus(gtk::DirectionType::TabForward) {
                close_for_tab.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    sidebar.add_controller(sidebar_keys);

    // Tab exiting the end of the active page moves to the close button; Shift+Tab exiting the start
    // of the active page returns to the selected sidebar row instead of the last sidebar row.
    // Bubble phase lets inner widgets like `perf_list` handle Tab/Shift+Tab in Capture first, while
    // still running before `GtkWindow`'s default focus cycle.
    let stack_keys = gtk::EventControllerKey::new();
    stack_keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let stack_for_nav = stack.clone();
    let sidebar_for_nav = sidebar.clone();
    let close_for_nav = close_btn.clone();
    stack_keys.connect_key_pressed(move |_, key, _, state| {
        if !sidebar_for_nav.is_visible() {
            return glib::Propagation::Proceed;
        }
        let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
        if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
            if !stack_for_nav.child_focus(gtk::DirectionType::TabBackward)
                && let Some(row) = sidebar_for_nav.selected_row()
            {
                row.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        if key == gtk::gdk::Key::Tab {
            if !stack_for_nav.child_focus(gtk::DirectionType::TabForward) {
                close_for_nav.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    stack.add_controller(stack_keys);

    let perf_keys = gtk::EventControllerKey::new();
    perf_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let sidebar_for_perf = sidebar.clone();
    let close_for_perf = close_btn.clone();
    perf_keys.connect_key_pressed(move |_, key, _, state| {
        let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
        if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
            if sidebar_for_perf.is_visible()
                && let Some(row) = sidebar_for_perf.selected_row()
            {
                row.grab_focus();
                return glib::Propagation::Stop;
            }
        } else if key == gtk::gdk::Key::Tab {
            close_for_perf.grab_focus();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    perf_list.add_controller(perf_keys);

    let close_keys = gtk::EventControllerKey::new();
    close_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let sidebar_for_close = sidebar.clone();
    let stack_for_close = stack.clone();
    close_keys.connect_key_pressed(move |_, key, _, state| {
        if !sidebar_for_close.is_visible() {
            return glib::Propagation::Proceed;
        }
        let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
        if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
            if !stack_for_close.child_focus(gtk::DirectionType::TabBackward)
                && let Some(row) = sidebar_for_close.selected_row()
            {
                row.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        if key == gtk::gdk::Key::Tab {
            if let Some(row) = sidebar_for_close.selected_row() {
                row.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    close_btn.add_controller(close_keys);
}

fn build_top_bar() -> (gtk::Box, gtk::DropDown, gtk::Label, gtk::Button) {
    let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let titles: Vec<&str> = Tab::ALL.iter().map(|t| t.title()).collect();
    let compact_tab_drop = gtk::DropDown::new(Some(gtk::StringList::new(&titles)), gtk::Expression::NONE);
    compact_tab_drop.set_list_factory(compact_tab_drop.factory().as_ref());
    compact_tab_drop.set_factory(Some(&ellipsizing_dropdown_factory()));
    compact_tab_drop.set_valign(gtk::Align::Center);
    compact_tab_drop.set_visible(false);
    a11y::name(&compact_tab_drop, "Task Manager views", None);
    let banner = label("", &["tm-banner"], 0.0);
    banner.set_ellipsize(gtk::pango::EllipsizeMode::End);
    banner.set_width_chars(1);
    banner.set_hexpand(true);
    banner.set_visible(false);
    let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.set_valign(gtk::Align::Center);
    a11y::name(&close_btn, "Close Task Manager", None);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&compact_tab_drop);
    top_bar.append(&banner);
    top_bar.append(&spacer);
    top_bar.append(&close_btn);
    (top_bar, compact_tab_drop, banner, close_btn)
}

fn label(text: &str, css: &[&str], xalign: f32) -> gtk::Label {
    let w = gtk::Label::builder().label(text).xalign(xalign).build();
    for class in css {
        w.add_css_class(class);
    }
    w
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn format_user_summary(uid: u32, processes: usize) -> String {
    let noun = if processes == 1 { "process" } else { "processes" };
    format!("UID {uid} \u{00b7} {processes} {noun}")
}

fn scrolled_list() -> (gtk::ScrolledWindow, gtk::Box) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);
    let scroll = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .propagate_natural_width(false)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .focusable(false)
        .child(&list)
        .build();
    if let Some(vp) = scroll.child() {
        vp.set_focusable(false);
    }
    (scroll, list)
}

fn add_stat_pairs(container: &gtk::Box, pairs: &[(&str, String)]) {
    let grid = gtk::Grid::builder().column_spacing(10).row_spacing(8).column_homogeneous(true).build();
    for (idx, (k, v)) in pairs.iter().enumerate() {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
        card.add_css_class("tm-card");
        let key_lbl = label(k, &["tm-dim"], 0.0);
        key_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        key_lbl.set_width_chars(1);
        let val_lbl = label(v, &["tm-mono"], 0.0);
        val_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        val_lbl.set_width_chars(1);
        val_lbl.set_tooltip_text(Some(v));
        card.append(&key_lbl);
        card.append(&val_lbl);
        let col = i32::try_from(idx % 2).unwrap_or(0);
        let row = i32::try_from(idx / 2).unwrap_or(0);
        grid.attach(&card, col, row, 1, 1);
    }
    container.append(&grid);
}

#[allow(clippy::type_complexity)]
fn build_processes_page() -> (
    gtk::Box,
    gtk::FlowBox,
    gtk::Box,
    gtk::Label,
    gtk::Label,
    gtk::Label,
    gtk::Label,
    gtk::Box,
    gtk::SearchEntry,
    Vec<(SortBy, gtk::Button)>,
) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let strip = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .can_focus(false)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(6)
        .build();
    let summary_cpu = label("CPU 0%", &["tm-card", "tm-mono"], 0.0);
    let summary_mem = label("Memory 0%", &["tm-card", "tm-mono"], 0.0);
    let summary_disk = label("Disk 0 B/s", &["tm-card", "tm-mono"], 0.0);
    let summary_net = label("Net 0 B/s", &["tm-card", "tm-mono"], 0.0);
    for lbl in [&summary_cpu, &summary_mem, &summary_disk, &summary_net] {
        lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        strip.insert(lbl, -1);
        if let Some(child) = lbl.parent() {
            child.set_focusable(false);
        }
    }
    page.append(&strip);

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let search =
        gtk::SearchEntry::builder().placeholder_text("Filter Processes by Name, PID, or User…").hexpand(true).build();
    a11y::name(&search, "Filter Processes", None);
    toolbar.append(&search);
    let sort_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(4)
        .row_spacing(4)
        .build();
    let mut sort_buttons = Vec::new();
    for (mode, text) in
        [(SortBy::Cpu, "Sort: CPU"), (SortBy::Memory, "Memory"), (SortBy::Name, "Name"), (SortBy::Pid, "PID")]
    {
        let btn = gtk::Button::with_label(text);
        btn.add_css_class("flat");
        btn.add_css_class("tm-compact-btn");
        sort_row.insert(&btn, -1);
        if let Some(child) = btn.parent() {
            child.set_focusable(false);
        }
        sort_buttons.push((mode, btn));
    }
    toolbar.append(&sort_row);
    page.append(&toolbar);

    let (scroll, list) = scrolled_list();
    page.append(&scroll);
    (page, strip, toolbar, summary_cpu, summary_mem, summary_disk, summary_net, list, search, sort_buttons)
}

fn build_performance_page() -> (gtk::Box, PerfWidgets, gtk::ListBox) {
    let page = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    let left_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).width_request(185).build();
    left_list.add_css_class("tm-perf-list");
    a11y::name(&left_list, "Performance resources", None);

    let mut mini_areas_vec: Vec<Option<gtk::DrawingArea>> = Vec::with_capacity(5);
    let mut mini_values_vec: Vec<Option<gtk::Label>> = Vec::with_capacity(5);
    for res in PerfResource::ALL {
        let tile = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tile.add_css_class("tm-perf-tile");
        let area = gtk::DrawingArea::builder().content_width(54).content_height(32).build();
        let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).hexpand(true).build();
        text_col.append(&label(res.title(), &["tm-section"], 0.0));
        let val = label("0%", &["tm-mono"], 0.0);
        val.set_ellipsize(gtk::pango::EllipsizeMode::End);
        val.set_width_chars(1);
        text_col.append(&val);
        tile.append(&area);
        tile.append(&text_col);
        left_list.append(&tile);
        if let Some(row) = left_list.last_child().and_downcast::<gtk::ListBoxRow>() {
            a11y::name(&row, res.title(), None);
        }
        mini_areas_vec.push(Some(area));
        mini_values_vec.push(Some(val));
    }
    page.append(&left_list);

    let right =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).hexpand(true).vexpand(true).build();
    let detail_title = label("CPU", &["tm-heading"], 0.0);
    detail_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    detail_title.set_width_chars(1);
    let detail_subtitle = label("", &["tm-dim"], 0.0);
    detail_subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
    detail_subtitle.set_width_chars(1);
    let main_chart = gtk::DrawingArea::builder().hexpand(true).content_height(210).build();
    let core_chart = gtk::DrawingArea::builder().hexpand(true).content_height(56).build();
    let stats_grid = gtk::Box::new(gtk::Orientation::Vertical, 6);
    right.append(&detail_title);
    right.append(&detail_subtitle);
    right.append(&main_chart);
    right.append(&core_chart);
    right.append(&stats_grid);
    page.append(&right);

    let mini_areas: [gtk::DrawingArea; 5] = std::array::from_fn(|i| mini_areas_vec[i].take().unwrap_or_default());
    let mini_values: [gtk::Label; 5] =
        std::array::from_fn(|i| mini_values_vec[i].take().unwrap_or_else(|| label("0%", &["tm-mono"], 0.0)));
    let widgets =
        PerfWidgets { mini_areas, mini_values, detail_title, detail_subtitle, main_chart, core_chart, stats_grid };
    (page, widgets, left_list)
}

fn build_startup_page() -> (gtk::Box, gtk::Box, gtk::Button) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let heading = label("Startup Apps (XDG Autostart)", &["tm-heading"], 0.0);
    heading.set_hexpand(true);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    heading.set_width_chars(1);
    let refresh = gtk::Button::with_label("Refresh");
    refresh.add_css_class("flat");
    refresh.add_css_class("tm-compact-btn");
    top.append(&heading);
    top.append(&refresh);
    page.append(&top);
    let (scroll, list) = scrolled_list();
    page.append(&scroll);
    (page, list, refresh)
}

fn build_users_page() -> (gtk::Box, gtk::Box) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    // Users displays read-only totals with no interactive controls; keep the page and its scroller
    // out of keyboard focus traversal so Tab moves straight from the Users sidebar row to Close.
    page.set_can_focus(false);
    let heading = label("Users & Resource Totals", &["tm-heading"], 0.0);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    heading.set_width_chars(1);
    page.append(&heading);
    let (scroll, list) = scrolled_list();
    scroll.set_can_focus(false);
    page.append(&scroll);
    (page, list)
}

fn build_details_page() -> (gtk::Box, gtk::Box, gtk::SearchEntry) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let search =
        gtk::SearchEntry::builder().placeholder_text("Filter Details by PID, Command, or User…").hexpand(true).build();
    a11y::name(&search, "Filter Details", None);
    page.append(&search);
    let (scroll, list) = scrolled_list();
    page.append(&scroll);
    (page, list, search)
}

#[allow(clippy::type_complexity)]
fn build_services_page() -> (gtk::Box, gtk::Box, gtk::Box, gtk::SearchEntry, gtk::Button, gtk::Button, gtk::Button) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let scope_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(4)
        .row_spacing(4)
        .build();
    let user_btn = gtk::Button::with_label("User Services");
    user_btn.add_css_class("flat");
    user_btn.add_css_class("tm-compact-btn");
    let sys_btn = gtk::Button::with_label("System Services");
    sys_btn.add_css_class("flat");
    sys_btn.add_css_class("tm-compact-btn");
    let refresh = gtk::Button::with_label("Refresh");
    refresh.add_css_class("flat");
    refresh.add_css_class("tm-compact-btn");
    for btn in [&user_btn, &sys_btn, &refresh] {
        scope_row.insert(btn, -1);
        if let Some(child) = btn.parent() {
            child.set_focusable(false);
        }
    }
    let search = gtk::SearchEntry::builder().placeholder_text("Filter Services…").hexpand(true).build();
    a11y::name(&search, "Filter Services", None);
    toolbar.append(&scope_row);
    toolbar.append(&search);
    page.append(&toolbar);
    let (scroll, list) = scrolled_list();
    page.append(&scroll);
    (page, toolbar, list, search, user_btn, sys_btn, refresh)
}

fn build_health_page() -> (gtk::Box, gtk::Box, gtk::Button) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let heading = label("Health, Disks & Security", &["tm-heading"], 0.0);
    heading.set_hexpand(true);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    heading.set_width_chars(1);
    let refresh = gtk::Button::with_label("Refresh");
    refresh.add_css_class("flat");
    refresh.add_css_class("tm-compact-btn");
    toolbar.append(&heading);
    toolbar.append(&refresh);
    page.append(&toolbar);
    let (scroll, list) = scrolled_list();
    page.append(&scroll);
    (page, list, refresh)
}

fn health_card(title: &str, detail: &str, ok: bool) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 3);
    card.add_css_class("tm-card");
    let head = label(title, &[if ok { "tm-status-active" } else { "tm-status-failed" }], 0.0);
    head.set_wrap(true);
    head.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    head.set_width_chars(1);
    let body = label(detail, &["tm-dim"], 0.0);
    body.set_wrap(true);
    body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    body.set_width_chars(1);
    card.append(&head);
    card.append(&body);
    card
}

fn mini_series(history: &History, res: PerfResource) -> (Vec<f64>, f64) {
    match res {
        PerfResource::Cpu => (History::as_vec(&history.cpu), 100.0),
        PerfResource::Memory => (History::as_vec(&history.mem), 100.0),
        PerfResource::Disk => {
            let r = History::as_vec(&history.disk_read);
            let w = History::as_vec(&history.disk_write);
            let combined: Vec<f64> = r.iter().zip(&w).map(|(a, b)| a + b).collect();
            let max = charts::auto_scale_max(&combined, None, 64.0 * 1024.0);
            (combined, max)
        }
        PerfResource::Network => {
            let rx = History::as_vec(&history.net_rx);
            let tx = History::as_vec(&history.net_tx);
            let combined: Vec<f64> = rx.iter().zip(&tx).map(|(a, b)| a + b).collect();
            let max = charts::auto_scale_max(&combined, None, 16.0 * 1024.0);
            (combined, max)
        }
        PerfResource::Gpu => (History::as_vec(&history.gpu), 100.0),
    }
}

fn detail_series(history: &History, res: PerfResource) -> (Vec<f64>, Option<Vec<f64>>, f64) {
    match res {
        PerfResource::Cpu => (History::as_vec(&history.cpu), None, 100.0),
        PerfResource::Memory => (History::as_vec(&history.mem), None, 100.0),
        PerfResource::Disk => {
            let r = History::as_vec(&history.disk_read);
            let w = History::as_vec(&history.disk_write);
            let max = charts::auto_scale_max(&r, Some(&w), 64.0 * 1024.0);
            (r, Some(w), max)
        }
        PerfResource::Network => {
            let rx = History::as_vec(&history.net_rx);
            let tx = History::as_vec(&history.net_tx);
            let max = charts::auto_scale_max(&rx, Some(&tx), 16.0 * 1024.0);
            (rx, Some(tx), max)
        }
        PerfResource::Gpu => (History::as_vec(&history.gpu), None, 100.0),
    }
}

/// Partition processes into Apps and Background Processes, collapsing Windows helper daemons into
/// one `"Windows app support"` row (`#131`) and kernel threads (`PF_KTHREAD`) into one `"System"`
/// row (`#168`).
fn partition_and_collapse_processes(all_rows: Vec<ProcessInfo>) -> (Vec<ProcessInfo>, Vec<ProcessInfo>) {
    let mut app_rows = Vec::new();
    let mut bg_rows = Vec::new();
    let mut helper_count = 0_usize;
    let mut helper_cpu = 0.0_f64;
    let mut helper_rss = 0_u64;
    let mut helper_user = String::new();
    let mut sys_count = 0_usize;
    let mut sys_cpu = 0.0_f64;
    let mut sys_rss = 0_u64;
    let mut sys_threads = 0_u32;

    for p in all_rows {
        if p.group_key.as_deref() == Some("System") {
            sys_count += 1;
            sys_cpu += p.cpu_pct;
            sys_rss = sys_rss.saturating_add(p.rss_bytes);
            sys_threads = sys_threads.saturating_add(p.threads);
        } else if p.group_key.as_deref() == Some("Windows app support") {
            helper_count += 1;
            helper_cpu += p.cpu_pct;
            helper_rss = helper_rss.saturating_add(p.rss_bytes);
            if helper_user.is_empty() {
                helper_user = p.user;
            }
        } else if p.is_app {
            app_rows.push(p);
        } else {
            bg_rows.push(p);
        }
    }

    if helper_count > 0 {
        bg_rows.insert(
            0,
            ProcessInfo {
                pid: 0,
                ppid: 0,
                name: format!("Windows app support ({helper_count})"),
                cmdline: String::new(),
                icon: Some("applications-system-symbolic".to_owned()),
                user: helper_user,
                uid: 0,
                state: 'S',
                cpu_pct: helper_cpu,
                rss_bytes: helper_rss,
                vsize_bytes: 0,
                threads: 0,
                nice: 0,
                raw_jiffies: 0,
                is_app: false,
                protected: true,
                group_key: Some("Windows app support".to_owned()),
            },
        );
    }

    if sys_count > 0 {
        bg_rows.push(ProcessInfo {
            pid: 0,
            ppid: 0,
            name: "System".to_owned(),
            cmdline: String::new(),
            icon: Some("computer-symbolic".to_owned()),
            user: format!("root \u{00b7} {sys_count} kernel threads"),
            uid: 0,
            state: 'S',
            cpu_pct: sys_cpu,
            rss_bytes: sys_rss,
            vsize_bytes: 0,
            threads: sys_threads,
            nice: 0,
            raw_jiffies: 0,
            is_app: false,
            protected: true,
            group_key: Some("System".to_owned()),
        });
    }

    (app_rows, bg_rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_fixture(pid: i32, name: &str, cpu: f64, rss: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            ppid: 1,
            name: name.to_owned(),
            cmdline: format!("/usr/bin/{name}"),
            icon: None,
            user: "alex".to_owned(),
            uid: 1000,
            state: 'S',
            cpu_pct: cpu,
            rss_bytes: rss,
            vsize_bytes: rss * 2,
            threads: 2,
            nice: 0,
            raw_jiffies: 0,
            is_app: true,
            protected: false,
            group_key: None,
        }
    }

    #[test]
    fn process_filter_and_sort_modes_order_and_match_accurately() {
        let items = vec![
            proc_fixture(200, "firefox", 12.5, 900_000),
            proc_fixture(100, "alacritty", 40.0, 200_000),
            proc_fixture(300, "code", 2.0, 1_500_000),
        ];
        let by_cpu = filter_and_sort_processes(&items, "", SortBy::Cpu);
        assert_eq!(by_cpu.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![100, 200, 300]);
        let by_mem = filter_and_sort_processes(&items, "", SortBy::Memory);
        assert_eq!(by_mem.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![300, 200, 100]);
        let by_name = filter_and_sort_processes(&items, "", SortBy::Name);
        assert_eq!(by_name.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["alacritty", "code", "firefox"]);
        let filtered = filter_and_sort_processes(&items, "200", SortBy::Pid);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "firefox");
    }

    #[test]
    fn tab_parser_recognises_all_six_windows_task_manager_tabs() {
        assert_eq!(Tab::parse("processes"), Some(Tab::Processes));
        assert_eq!(Tab::parse("performance"), Some(Tab::Performance));
        assert_eq!(Tab::parse("startup"), Some(Tab::StartupApps));
        assert_eq!(Tab::parse("startup-apps"), Some(Tab::StartupApps));
        assert_eq!(Tab::parse("users"), Some(Tab::Users));
        assert_eq!(Tab::parse("details"), Some(Tab::Details));
        assert_eq!(Tab::parse("services"), Some(Tab::Services));
        assert_eq!(Tab::parse("health"), Some(Tab::Health));
        assert_eq!(Tab::parse("security"), Some(Tab::Health));
        assert_eq!(Tab::parse("disks"), Some(Tab::Health));
        assert_eq!(Tab::parse("unknown"), None);
    }

    #[test]
    fn user_summary_uses_singular_for_one_process() {
        assert_eq!(format_user_summary(1000, 0), "UID 1000 \u{00b7} 0 processes");
        assert_eq!(format_user_summary(1000, 1), "UID 1000 \u{00b7} 1 process");
        assert_eq!(format_user_summary(1000, 2), "UID 1000 \u{00b7} 2 processes");
    }

    #[test]
    fn kernel_threads_collapse_into_single_protected_system_row() {
        let mut k1 = proc_fixture(10, "kworker/0:1", 0.1, 0);
        k1.is_app = false;
        k1.protected = true;
        k1.group_key = Some("System".to_owned());
        let mut k2 = proc_fixture(11, "ksoftirqd/0", 0.2, 0);
        k2.is_app = false;
        k2.protected = true;
        k2.group_key = Some("System".to_owned());
        let app = proc_fixture(500, "Notepad++", 1.5, 40_000);

        let (apps, bg) = partition_and_collapse_processes(vec![k1, app, k2]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Notepad++");
        assert_eq!(bg.len(), 1);
        assert_eq!(bg[0].name, "System");
        assert!(bg[0].protected);
        assert!(bg[0].user.contains("2 kernel threads"));
    }
}
