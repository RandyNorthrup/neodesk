// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/StatusCenter/StatusCenter.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/StatusCenter/StatusCenter.xaml.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/StatusCenter/StatusCenterItem.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/StatusCenter/StatusCenterHelper.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/StatusCenterViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/NavigationToolbarViewModel.cs (MIT)

//! Running file operations and the status center (OPS-02, OPS-04, OPS-05, STAT-04; Files' `StatusCenter.xaml`,
//! `StatusCenterItem` and `StatusCenterViewModel`): each operation is planned and carried out on a worker thread by
//! `neodesk_explorer_core::operations`; name clashes are answered in the dialog before anything is copied; the
//! status center lists a card for each job, newest first. A running card has its operation's icon, its header
//! ("Copying 5 items to "Documents" (40%)"), a progress bar or (expanded) the speed graph, what is processed, and
//! "More options..." with Cancel; once the job ends its card is replaced by a finished one (a tick, a cross, or the
//! operation's icon greyed for a cancel) with a Clear button. A failure is told in a dialog where Files tells it
//! (not found, already there) and otherwise in "This action cannot be done" with what went wrong. The finished job's
//! record goes on the undo list. The toolbar's button shows the ring and badge (`ring.rs`) and is hidden while
//! nothing is listed when `[explorer] status_center_visibility` says "during-operations".

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::history::{Record, Step, StepResult};
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::{
    self, Cancel, ErrorKind, Operation, Outcome, Plan, Progress, Request, Resolution, Status, Touched,
};
use neodesk_explorer_core::{motion, size};

use crate::archive::{self, ArchiveError, ArchiveFormat};
use crate::dialogs;
use crate::display;
use crate::icons;
use crate::menu;
use crate::menu_popover::MenuPopover;
use crate::ring::{Badge, Ring, View};
use crate::services::{Change, Services};
use crate::speed_graph::SpeedGraph;
use crate::strings;

/// What a job is for: a new operation (its record goes on the undo list), or an undo or redo (the history is told).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The user asked for it.
    New,
    /// Ctrl+Z.
    Undo,
    /// Ctrl+Y.
    Redo,
}

enum Message {
    Planned(Result<Plan, operations::OpError>),
    Progress(Progress),
    Done(Outcome),
}

enum ArchiveMessage {
    Progress(Progress),
    Done(Result<PathBuf, ArchiveError>),
}

/// What kind of status-center job a card represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Transfer(Operation),
    Extract,
    Compress,
}

/// The status center's height at most (NavigationToolbar.xaml: `OngoingTasksControl`'s `MaxHeight="500"`).
const MAX_HEIGHT: i32 = 500;
/// How often a job's figures are taken: its speed (`StatusCenterItemProgressModel`'s `samplerInterval`, 100 ms).
const SAMPLE: Duration = Duration::from_millis(100);
/// Before the first sample the speed is measured from a second before the start (`_previousReportTime`).
const BEFORE_START: Duration = Duration::from_secs(1);
/// An indeterminate bar moves on this often (GTK's pulse stands for `WinUI`'s indeterminate animation).
const PULSE: Duration = Duration::from_millis(100);
/// The state circle's opacity while running or cancelled, and once succeeded or failed
/// (`IconBackgroundCircleBorderOpacity`).
const CIRCLE_FAINT: f64 = 0.1;
const CIRCLE_FULL: f64 = 1.0;
/// The chevron's pixel size (`ExpandCollapseChevron`: 16), the action buttons' glyphs (`FontIcon FontSize="16"`)
/// and the state icon's (`SeverityForegroundPathIcon`: 16).
const GLYPH: i32 = 16;
const PERCENT: f64 = 100.0;
/// The status center's pages.
const ITEMS: &str = "items";
const EMPTY: &str = "empty";
/// `[explorer] status_center_visibility`'s "During file operations" (`StatusCenterVisibility.DuringOngoingFileOperations`).
const DURING_OPERATIONS: &str = "during-operations";

/// The status center: the button's popover and its cards.
pub struct StatusCenter {
    list: gtk::Box,
    button: gtk::MenuButton,
    ring: Rc<Ring>,
    services: Rc<Services>,
    clear: gtk::Button,
    pages: gtk::Stack,
    /// Newest first (`StatusCenterItems`).
    cards: RefCell<Vec<Rc<Card>>>,
    /// `ShowProgressRing`: on while something runs, and after, until the status center is opened.
    show_ring: Cell<bool>,
}

impl StatusCenter {
    /// The status center shown by `button`, with `ring` as its picture.
    pub fn new(button: &gtk::MenuButton, ring: &Rc<Ring>, services: &Rc<Services>) -> Rc<Self> {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("explorer-status-center");
        let clear = gtk::Button::with_label(strings::CLEAR_COMPLETED);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.add_css_class("explorer-status-header");
        let title = gtk::Label::new(Some(strings::STATUS_CENTER));
        title.add_css_class("explorer-status-title");
        clear.add_css_class("explorer-status-clear");
        clear.set_valign(gtk::Align::Center);
        title.set_hexpand(true);
        title.set_xalign(0.0);
        header.append(&title);
        header.append(&clear);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        // NoItemsMessageTextBlock: in the middle of what the list would have
        let empty = gtk::Label::new(Some(strings::NO_FILE_OPERATIONS));
        empty.add_css_class("explorer-status-empty");
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        let pages = gtk::Stack::builder().vhomogeneous(false).hhomogeneous(false).vexpand(true).build();
        pages.add_named(&scroller, Some(ITEMS));
        pages.add_named(&empty, Some(EMPTY));
        pages.set_visible_child_name(EMPTY);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.add_css_class("explorer-status-flyout");
        body.append(&header);
        body.append(&pages);
        // a windowed Flyout (`ShouldConstrainToRootBounds="False"`): its PopupThemeTransition (motion::POPUP)
        let popover: gtk::Popover = MenuPopover::new(Some(motion::POPUP)).upcast();
        popover.set_child(Some(&body));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::End);
        button.set_popover(Some(&popover));
        let center = Rc::new(Self {
            list,
            button: button.clone(),
            ring: Rc::clone(ring),
            services: Rc::clone(services),
            clear: clear.clone(),
            pages,
            cards: RefCell::default(),
            show_ring: Cell::new(false),
        });
        let weak = Rc::downgrade(&center);
        popover.connect_show(move |_| {
            // the whole status center is at most 500 high: the list has what the header leaves
            let (_, natural, _, _) = header.measure(gtk::Orientation::Vertical, -1);
            scroller.set_max_content_height((MAX_HEIGHT - natural).max(0));
            if let Some(center) = weak.upgrade() {
                center.opened();
            }
        });
        let weak = Rc::downgrade(&center);
        clear.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade() {
                center.remove_completed();
            }
        });
        center.notify();
        center
    }

    /// `AddItem`: `card` first in the list.
    fn add(&self, card: &Rc<Card>) {
        self.list.prepend(&card.widget);
        self.cards.borrow_mut().insert(0, Rc::clone(card));
        self.notify();
    }

    /// `RemoveItem`.
    fn remove(&self, card: &Rc<Card>) {
        let had = {
            let mut cards = self.cards.borrow_mut();
            let before = cards.len();
            cards.retain(|c| !Rc::ptr_eq(c, card));
            before != cards.len()
        };
        if had {
            self.list.remove(&card.widget);
            self.notify();
        }
    }

    /// `RemoveAllCompletedItems` ("Clear completed").
    fn remove_completed(&self) {
        let gone: Vec<Rc<Card>> = self.cards.borrow().iter().filter(|c| !c.running()).cloned().collect();
        self.cards.borrow_mut().retain(|c| c.running());
        for card in gone {
            self.list.remove(&card.widget);
        }
        self.notify();
    }

    /// The running cards' progress, and whether a finished one failed or was cancelled.
    fn tally(&self) -> (Vec<u32>, bool) {
        let cards = self.cards.borrow();
        let running = cards.iter().filter(|c| c.running()).map(|c| c.percent()).collect();
        let failed = cards.iter().any(|c| matches!(c.phase, Phase::Failed | Phase::Cancelled));
        (running, failed)
    }

    /// `OnStatusCenterFlyoutOpened`: the ring stays only while something runs or a job failed.
    fn opened(&self) {
        let (running, failed) = self.tally();
        self.show_ring.set(!running.is_empty() || failed);
        self.notify();
    }

    /// `NotifyChanges`: the ring, its badge, Clear completed, the empty text and the button follow the list.
    fn notify(&self) {
        let (running, failed) = self.tally();
        if !running.is_empty() {
            self.show_ring.set(true); // HasAnyItemInProgress
        }
        let badge = match (failed, running.is_empty()) {
            (_, false) => Badge::Running,
            (false, true) => Badge::Succeeded,
            (true, true) => Badge::Failed,
        };
        // AverageOperationProgressValue: the running cards' average percent, truncated as C# casts it
        let count = u32::try_from(running.len()).unwrap_or(u32::MAX);
        let percent = running.iter().sum::<u32>().checked_div(count).unwrap_or(0);
        self.ring.show(View { shown: self.show_ring.get(), percent, count: running.len(), badge });
        let any = !self.cards.borrow().is_empty(); // HasAnyItem
        self.clear.set_sensitive(any);
        self.pages.set_visible_child_name(if any { ITEMS } else { EMPTY });
        self.options_changed();
    }

    /// `ShowStatusCenterButton`: always, or while anything is listed.
    pub fn options_changed(&self) {
        let during = self.services.options().status_center_visibility == DURING_OPERATIONS;
        self.button.set_visible(!during || !self.cards.borrow().is_empty());
    }
}

/// One card (`StatusCenterItem` and its template).
struct Card {
    widget: gtk::Box,
    header: gtk::Label,
    phase: Phase,
    /// A running card's progress parts.
    live: Option<Live>,
}

/// A running card's parts and figures.
struct Live {
    job: Cancel,
    kind: Kind,
    count: usize,
    subject: String,
    place: String,
    expand: gtk::ToggleButton,
    chevron: gtk::Image,
    bar: gtk::ProgressBar,
    graph_frame: gtk::Overlay,
    graph: Rc<SpeedGraph>,
    speed: gtk::Label,
    footer: gtk::Box,
    message: gtk::Label,
    expanded_footer: gtk::Box,
    name: gtk::Label,
    detail: gtk::Label,
    more: gtk::MenuButton,
    state: RefCell<Figures>,
}

/// Where a running card is. Files' flags follow from it: `IsDiscovering` while discovering; `IsCancelable` and
/// `IsSpeedAndProgressAvailable` until cancelled, `IsIndeterminateProgress` once cancelled (every operation of File
/// Explorer reports its progress).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The items are being found ("Discovering items...").
    Discovering,
    /// They are being processed.
    Processing,
    /// Cancel was chosen ("Canceling - …").
    Canceling,
}

/// What a running card shows (`StatusCenterItem`'s properties).
struct Figures {
    percent: u32,
    stage: Stage,
    expanded: bool,
    /// The last speed sample: when, bytes and items done.
    sampled: (Instant, u64, u64),
    bytes_per_second: f64,
    items_per_second: f64,
    /// When the card's figures were last shown (Files reports at most every 100 ms).
    shown: Option<Instant>,
}

fn sized(bytes: u64) -> String {
    size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), display::size_unit())
}

fn count_of(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// `StatusCenterStateToStateIconConverter`: the operation's icon while running or cancelled, a tick, an error mark.
fn state_icon(kind: Kind, phase: Phase) -> &'static str {
    match (phase, kind) {
        (Phase::Done, _) => "PathIcon.ActionSuccess",
        (Phase::Failed, _) => "PathIcon.ActionInfo",
        (_, Kind::Transfer(Operation::Copy)) => "PathIcon.ActionCopy",
        (_, Kind::Transfer(Operation::Move | Operation::Restore)) => "PathIcon.ActionMove",
        (_, Kind::Transfer(Operation::Trash | Operation::DeletePermanently)) => "PathIcon.ActionDelete",
        (_, Kind::Extract) => "Actions.Extracting",
        (_, Kind::Compress) => "Zip",
    }
}

fn phase_class(phase: Phase) -> &'static str {
    match phase {
        Phase::Running => "running",
        Phase::Done => "succeeded",
        Phase::Failed => "failed",
        Phase::Cancelled => "canceled",
    }
}

/// A 32 by 32 button of a card, its 16 px glyph drawn (`Background="Transparent"`).
fn action_button(button: &impl IsA<gtk::Widget>, glyph: &gtk::Image) {
    glyph.set_pixel_size(GLYPH);
    button.add_css_class("explorer-job-action");
    button.set_valign(gtk::Align::Start);
}

/// A caption line of a card: one line, cut with an ellipsis.
fn line(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_single_line_mode(true);
    label.set_max_width_chars(1); // as wide as the card lets it be, never wider
    label.set_hexpand(true);
    label
}

impl Card {
    /// A card for `kind` in `phase` saying `text`; a running one is cancelled through `job`.
    fn new(
        center: &Rc<StatusCenter>,
        kind: Kind,
        phase: Phase,
        text: &str,
        running: Option<(Cancel, usize, String, String)>,
    ) -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("explorer-job");
        widget.add_css_class(phase_class(phase));
        if phase != Phase::Running {
            widget.add_css_class("finished");
        }
        // the header row: the state icon, the header, the actions
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        circle.add_css_class("explorer-job-state");
        circle.set_opacity(if matches!(phase, Phase::Running | Phase::Cancelled) { CIRCLE_FAINT } else { CIRCLE_FULL });
        let glyph = gtk::Image::from_icon_name(&icons::name(state_icon(kind, phase)));
        glyph.set_pixel_size(GLYPH);
        glyph.add_css_class("explorer-job-state-glyph");
        glyph.set_accessible_role(gtk::AccessibleRole::Presentation);
        let state = gtk::Overlay::builder().child(&circle).valign(gtk::Align::Center).build();
        state.add_overlay(&glyph);
        row.append(&state);
        let header = gtk::Label::new(None);
        header.add_css_class("explorer-job-header");
        header.set_xalign(0.0);
        header.set_wrap(true);
        header.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        header.set_lines(2); // MaxLines="2", TextTrimming="CharacterEllipsis"
        header.set_ellipsize(gtk::pango::EllipsizeMode::End);
        header.set_max_width_chars(1); // a long header wraps: the status center keeps its width
        header.set_hexpand(true);
        header.set_valign(gtk::Align::Center);
        row.append(&header);
        let actions = gtk::Box::new(gtk::Orientation::Vertical, 0);
        actions.set_valign(gtk::Align::Center);
        row.append(&actions);
        widget.append(&row);
        let live =
            running.map(|(job, count, subject, place)| Self::live(&widget, &actions, job, kind, count, subject, place));
        let card = Rc::new(Self { widget, header, phase, live });
        if card.live.is_none() {
            // CloseItemButton: a finished card's Clear
            let glyph = gtk::Image::from_icon_name(&icons::name("glyph.cancel"));
            let clear = gtk::Button::builder().child(&glyph).build();
            action_button(&clear, &glyph);
            clear.set_valign(gtk::Align::Center);
            clear.set_tooltip_text(Some(strings::CLEAR));
            clear.update_property(&[gtk::accessible::Property::Label(strings::CLEAR)]);
            let (center, weak) = (Rc::downgrade(center), Rc::downgrade(&card));
            clear.connect_clicked(move |_| {
                if let (Some(center), Some(card)) = (center.upgrade(), weak.upgrade()) {
                    center.remove(&card);
                }
            });
            actions.append(&clear);
        }
        card.set_header(text);
        if let Some(live) = &card.live {
            let (weak, center_weak) = (Rc::downgrade(&card), Rc::downgrade(center));
            live.expand.connect_toggled(move |toggle| {
                if let Some(card) = weak.upgrade() {
                    card.expanded(toggle.is_active());
                }
            });
            let cancel = gio::SimpleAction::new("cancel", None);
            let weak = Rc::downgrade(&card);
            cancel.connect_activate(move |_, _| {
                if let (Some(card), Some(center)) = (weak.upgrade(), center_weak.upgrade()) {
                    card.cancel(&center);
                }
            });
            let group = gio::SimpleActionGroup::new();
            group.add_action(&cancel);
            card.widget.insert_action_group("job", Some(&group));
            card.refresh();
        }
        card
    }

    /// The parts only a running card has: the chevron, and the progress panel with its More options.
    #[allow(clippy::too_many_lines)] // StatusCenter.xaml's progress panel, part by part
    fn live(
        widget: &gtk::Box,
        actions: &gtk::Box,
        job: Cancel,
        kind: Kind,
        count: usize,
        subject: String,
        place: String,
    ) -> Live {
        // ExpandCollapseChevronItemButton
        let chevron = gtk::Image::from_icon_name(&icons::name("glyph.chevrondown"));
        let expand = gtk::ToggleButton::builder().child(&chevron).build();
        action_button(&expand, &chevron);
        expand.set_valign(gtk::Align::Center);
        expand.update_property(&[gtk::accessible::Property::Label(strings::SPEED_GRAPH)]);
        actions.append(&expand);
        // StatusCenterItemRichProgressDisplayPanel
        let panel = gtk::Grid::new();
        panel.add_css_class("explorer-job-progress");
        let shown = gtk::Box::new(gtk::Orientation::Vertical, 0);
        shown.set_hexpand(true);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("explorer-job-bar");
        bar.set_valign(gtk::Align::Start);
        shown.append(&bar);
        let graph = SpeedGraph::new();
        let graph_frame = gtk::Overlay::builder().child(&graph.area).build();
        graph_frame.add_css_class("explorer-job-graph");
        graph_frame.set_overflow(gtk::Overflow::Hidden);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
        words.add_css_class("explorer-job-speed-box");
        words.set_halign(gtk::Align::End);
        words.set_valign(gtk::Align::Start);
        let title = gtk::Label::new(Some(strings::SPEED));
        title.add_css_class("explorer-job-speed-title");
        title.set_xalign(1.0);
        let speed = gtk::Label::new(None);
        speed.add_css_class("explorer-job-speed");
        speed.set_xalign(1.0);
        words.append(&title);
        words.append(&speed);
        graph_frame.add_overlay(&words);
        shown.append(&graph_frame);
        panel.attach(&shown, 0, 0, 1, 1);
        // the footer: the message alone, or (expanded) the item's name over it
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.add_css_class("explorer-job-footer");
        footer.set_valign(gtk::Align::Start);
        let message = line("explorer-card-detail");
        footer.append(&message);
        let expanded_footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        expanded_footer.add_css_class("explorer-job-details");
        let name = line("explorer-job-name");
        let detail = line("explorer-card-detail");
        expanded_footer.append(&name);
        expanded_footer.append(&detail);
        footer.append(&expanded_footer);
        panel.attach(&footer, 0, 1, 1, 1);
        // MoreOptionsButton and its menu's Cancel
        let glyph = gtk::Image::from_icon_name(&icons::name("glyph.more"));
        let more = gtk::MenuButton::builder().child(&glyph).build();
        action_button(&more, &glyph);
        more.set_tooltip_text(Some(strings::MORE_OPTIONS));
        more.update_property(&[gtk::accessible::Property::Label(strings::MORE_OPTIONS)]);
        let items = gio::Menu::new();
        let item = gio::MenuItem::new(Some(strings::CANCEL), Some("job.cancel"));
        item.set_attribute_value(menu::ICON, Some(&icons::name("glyph.cancel").to_variant()));
        items.append_item(&item);
        // StatusCenter.xaml's "More options" Button.Flyout: a MenuFlyout, unrolled
        more.set_popover(Some(&menu::popover(&items, crate::window::menu_keys, menu::Opening::Unrolled)));
        panel.attach(&more, 1, 0, 1, 2);
        widget.append(&panel);
        let start = Instant::now();
        Live {
            job,
            kind,
            count,
            subject,
            place,
            expand,
            chevron,
            bar,
            graph_frame,
            graph,
            speed,
            footer,
            message,
            expanded_footer,
            name,
            detail,
            more,
            state: RefCell::new(Figures {
                percent: 0,
                stage: Stage::Discovering,
                expanded: false,
                sampled: (start.checked_sub(BEFORE_START).unwrap_or(start), 0, 0),
                bytes_per_second: 0.0,
                items_per_second: 0.0,
                shown: None,
            }),
        }
    }

    fn running(&self) -> bool {
        self.phase == Phase::Running
    }

    fn percent(&self) -> u32 {
        self.live.as_ref().map_or(0, |live| live.state.borrow().percent)
    }

    fn set_header(&self, text: &str) {
        self.header.set_text(text);
        self.header.set_tooltip_text(Some(text)); // HeaderTooltip
        self.widget.update_property(&[gtk::accessible::Property::Label(text)]);
    }

    /// Show what the figures say (the template's bindings).
    fn refresh(&self) {
        let Some(live) = &self.live else { return };
        let figures = live.state.borrow();
        let canceling = figures.stage == Stage::Canceling;
        live.expand.set_visible(!canceling); // IsSpeedAndProgressAvailable
        live.more.set_visible(!canceling); // IsCancelable
        live.bar.set_visible(!figures.expanded);
        live.graph_frame.set_visible(figures.expanded);
        live.footer.set_visible(!canceling); // IsIndeterminateProgress
        live.message.set_visible(!figures.expanded);
        live.expanded_footer.set_visible(figures.expanded);
        live.chevron.set_icon_name(Some(&icons::name(if figures.expanded {
            "glyph.chevronup"
        } else {
            "glyph.chevrondown"
        })));
        if !canceling {
            live.bar.set_fraction(f64::from(figures.percent) / PERCENT);
        }
        let expanded = figures.expanded;
        drop(figures); // the toggle's handler reads them
        if live.expand.is_active() != expanded {
            live.expand.set_active(expanded);
        }
    }

    fn expanded(&self, expanded: bool) {
        let Some(live) = &self.live else { return };
        live.state.borrow_mut().expanded = expanded;
        self.refresh();
    }

    fn set_message(live: &Live, text: &str) {
        live.message.set_text(text);
        live.message.set_tooltip_text(Some(text));
        live.detail.set_text(text);
    }

    /// `ReportProgress`: `progress` (or none, only the enumeration's end) and whether the items are all found.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)] // percents
    fn report(&self, center: &StatusCenter, progress: &Progress, enumerated: bool, last: bool) {
        let Some(live) = &self.live else { return };
        if live.job.is_cancelled() {
            return; // "The operation has been canceled. Do update neither progress value nor text."
        }
        let now = Instant::now();
        {
            let mut figures = live.state.borrow_mut();
            // the figures are shown at most every 100 ms (`_sampler`), the enumeration's end at once
            if !last && !enumerated && figures.shown.is_some_and(|shown| now.duration_since(shown) < SAMPLE) {
                return;
            }
            figures.shown = Some(now);
            let message = match live.kind {
                Kind::Transfer(Operation::Trash | Operation::DeletePermanently) => strings::format(
                    strings::PROCESSED_ITEMS,
                    &[count_of(progress.done_items), count_of(progress.total_items)],
                ),
                _ => strings::with_texts(
                    strings::PROCESSED_SIZE,
                    &[&sized(progress.done_bytes), &sized(progress.total_bytes)],
                ),
            };
            let name = progress.current.clone().unwrap_or_default();
            live.name.set_text(&format!("{} {name}", strings::NAME_WITH_COLON));
            live.name.set_tooltip_text(Some(&name));
            let message = if enumerated && figures.stage == Stage::Discovering {
                figures.stage = Stage::Processing;
                strings::PROCESSING_ITEMS.to_owned()
            } else {
                message
            };
            if figures.stage != Stage::Discovering {
                Self::set_message(live, &message);
            }
            // the speed, from the last sample (`_sampler2`)
            let (then, bytes, items) = figures.sampled;
            let seconds = now.duration_since(then).as_secs_f64();
            if now.duration_since(then) >= SAMPLE && seconds > 0.0 {
                figures.bytes_per_second = progress.done_bytes.saturating_sub(bytes) as f64 / seconds;
                figures.items_per_second = progress.done_items.saturating_sub(items) as f64 / seconds;
                figures.sampled = (now, progress.done_bytes, progress.done_items);
            }
            let share = |done: u64, total: u64| done as f64 * PERCENT / total as f64;
            let (text, point) = match (progress.total_bytes, progress.total_items) {
                (0, 0) => {
                    let text = match (progress.done_bytes, progress.done_items) {
                        (0, 0) => strings::NO_SPEED.to_owned(),
                        (0, _) => strings::with_texts(
                            strings::ITEMS_PER_SECOND,
                            &[&format!("{:.0}", figures.items_per_second)],
                        ),
                        _ => strings::with_texts(strings::SIZE_PER_SECOND, &[&sized(figures.bytes_per_second as u64)]),
                    };
                    (text, (f64::from(figures.percent), figures.items_per_second))
                }
                (0, total) => {
                    let done = share(progress.done_items, total);
                    figures.percent = done.clamp(0.0, PERCENT) as u32;
                    let speed = format!("{:.0}", figures.items_per_second);
                    (strings::with_texts(strings::ITEMS_PER_SECOND, &[&speed]), (done, figures.items_per_second))
                }
                (total, _) => {
                    let done = share(progress.done_bytes, total);
                    figures.percent = done.clamp(0.0, PERCENT) as u32;
                    let speed = sized(figures.bytes_per_second as u64);
                    (strings::with_texts(strings::SIZE_PER_SECOND, &[&speed]), (done, figures.bytes_per_second))
                }
            };
            live.speed.set_text(&text);
            live.graph.add(point.0, point.1);
            // the header, with the percent once every item is found
            let mut header = if figures.stage == Stage::Discovering
                && live.count > 0
                && !matches!(live.kind, Kind::Transfer(Operation::Trash) | Kind::Extract)
            {
                strings::format(strings::DISCOVERED, &[count_of(live.count as u64)])
            } else {
                card_header(live.kind, Phase::Running, live.count, &live.subject, &live.place)
            };
            if figures.stage == Stage::Processing {
                header = format!("{header} ({}%)", figures.percent);
            }
            self.set_header(&header);
        }
        self.refresh();
        center.notify();
    }

    /// The card as it is first shown: "Discovered N items", "Discovering items...".
    fn discovering(&self) {
        let Some(live) = &self.live else { return };
        Self::set_message(live, strings::DISCOVERING_ITEMS);
        if live.count > 0 && !matches!(live.kind, Kind::Transfer(Operation::Trash) | Kind::Extract) {
            self.set_header(&strings::format(strings::DISCOVERED, &[count_of(live.count as u64)]));
        }
    }

    /// `ExecuteCancelCommand`: the job is cancelled; the card says "Canceling - …", its bar indeterminate.
    fn cancel(&self, center: &StatusCenter) {
        let Some(live) = &self.live else { return };
        {
            let mut figures = live.state.borrow_mut();
            if figures.stage == Stage::Canceling {
                return;
            }
            live.job.cancel();
            figures.stage = Stage::Canceling;
            figures.expanded = false;
        }
        self.set_header(&format!("{} - {}", strings::CANCELING, self.header.text()));
        self.refresh();
        let bar = live.bar.downgrade();
        glib::timeout_add_local(PULSE, move || {
            let Some(bar) = bar.upgrade().filter(|bar| bar.root().is_some()) else { return glib::ControlFlow::Break };
            bar.pulse();
            glib::ControlFlow::Continue
        });
        center.notify();
    }
}

fn card_header(kind: Kind, phase: Phase, count: usize, subject: &str, place: &str) -> String {
    use strings as s;
    match kind {
        Kind::Transfer(operation) => header(operation, phase, count, place),
        Kind::Extract => {
            let template = match phase {
                Phase::Running => s::DECOMPRESS_IN_PROGRESS,
                Phase::Done => s::DECOMPRESS_COMPLETE,
                Phase::Cancelled => s::DECOMPRESS_CANCELED,
                Phase::Failed => s::DECOMPRESS_FAILED,
            };
            strings::with_texts(template, &[subject, place])
        }
        Kind::Compress => {
            let template = match phase {
                Phase::Running => s::COMPRESS_IN_PROGRESS,
                Phase::Done => s::COMPRESS_COMPLETE,
                Phase::Cancelled => s::COMPRESS_CANCELED,
                Phase::Failed => s::COMPRESS_FAILED,
            };
            strings::with_texts(&strings::format(template, &[i64::try_from(count).unwrap_or(i64::MAX)]), &["", place])
        }
    }
}

/// The status center's header for a job (Files' `StatusCenter_*_Header` strings).
#[must_use]
pub fn header(operation: Operation, phase: Phase, count: usize, place: &str) -> String {
    use strings as s;
    let template = match (operation, phase) {
        (Operation::Copy, Phase::Running) => s::COPY_IN_PROGRESS,
        (Operation::Copy, Phase::Done) => s::COPY_COMPLETE,
        (Operation::Copy, Phase::Cancelled) => s::COPY_CANCELED,
        (Operation::Copy, Phase::Failed) => s::COPY_FAILED,
        (Operation::Move | Operation::Restore, Phase::Running) => s::MOVE_IN_PROGRESS,
        (Operation::Move | Operation::Restore, Phase::Done) => s::MOVE_COMPLETE,
        (Operation::Move | Operation::Restore, Phase::Cancelled) => s::MOVE_CANCELED,
        (Operation::Move | Operation::Restore, Phase::Failed) => s::MOVE_FAILED,
        (Operation::Trash | Operation::DeletePermanently, Phase::Running) => s::DELETE_IN_PROGRESS,
        (Operation::Trash | Operation::DeletePermanently, Phase::Done) => s::DELETE_COMPLETE,
        (Operation::Trash | Operation::DeletePermanently, Phase::Cancelled) => s::DELETE_CANCELED,
        (Operation::Trash | Operation::DeletePermanently, Phase::Failed) => s::DELETE_FAILED,
    };
    strings::with_texts(&strings::format(template, &[i64::try_from(count).unwrap_or(i64::MAX)]), &["", place])
}

/// Where a job stands, for its header (`StatusCenterItemKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Under way.
    Running,
    /// Finished.
    Done,
    /// Cancelled.
    Cancelled,
    /// Ended by a failure.
    Failed,
}

fn place_name(request: &Request) -> String {
    let folder = match request.operation {
        Operation::Copy | Operation::Move => {
            request.destination.clone().or_else(|| request.targets.first().and_then(Location::parent))
        }
        Operation::Restore => request.targets.first().and_then(Location::parent),
        Operation::Trash | Operation::DeletePermanently => request.sources.first().and_then(Location::parent),
    };
    folder.map_or_else(String::new, |f| {
        let name = f.name();
        if name.is_empty() || name == "/" { f.file().parse_name().to_string() } else { name }
    })
}

/// The running card of a job is replaced by its finished card (Files removes the one and adds the other).
fn replace(center: &Rc<StatusCenter>, running: &Rc<Card>, phase: Phase, text: &str) {
    let kind = running.live.as_ref().map_or(Kind::Transfer(Operation::Copy), |live| live.kind);
    center.remove(running);
    neodesk_core::memory::settle(); // what the operation planned is done with
    center.add(&Card::new(center, kind, phase, text, None));
}

/// A failure, told where Files tells it: a missing item and a name taken in Files' own dialogs
/// (`ShellFilesystemOperations`: `FileNotFoundDialog…`, `ItemAlreadyExistsDialog…`), anything else as "This action
/// cannot be done" with what went wrong (Files' message for a folder moved into itself; the card says no more).
fn tell_failure(window: &glib::WeakRef<gtk::Window>, kind: ErrorKind, message: &str) {
    let Some(parent) = window.upgrade() else { return };
    match kind {
        ErrorKind::Cancelled => {}
        ErrorKind::NotFound => dialogs::tell(&parent, strings::FILE_NOT_FOUND_TITLE, strings::FILE_NOT_FOUND_TEXT),
        ErrorKind::Exists => dialogs::tell(&parent, strings::ITEM_EXISTS_TITLE, strings::ITEM_EXISTS_TEXT),
        _ => dialogs::tell(&parent, strings::CANNOT_BE_DONE, message),
    }
}

/// Run `request` from `window`: plan, ask about clashes, carry out, show it in `center`, record it for undo.
pub fn run(
    window: &gtk::Window,
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    request: Request,
    purpose: Purpose,
) {
    let job = Cancel::new();
    let operation = request.operation;
    let count = request.sources.len();
    let place = place_name(&request);
    let card = Card::new(
        center,
        Kind::Transfer(operation),
        Phase::Running,
        &header(operation, Phase::Running, count, &place),
        Some((job.clone(), count, String::new(), place.clone())),
    );
    card.discovering();
    center.add(&card);
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Message>();
    let (resolve_send, resolve_receive) = std::sync::mpsc::channel::<Option<Vec<Resolution>>>();
    let worker_job = job;
    std::thread::spawn(move || {
        let plan = operations::plan(request, &worker_job);
        let Ok(plan) = plan else {
            let _ = sender.unbounded_send(Message::Planned(plan)); // the window went: nobody to tell
            return;
        };
        let _ = sender.unbounded_send(Message::Planned(Ok(plan.clone())));
        let Ok(Some(resolutions)) = resolve_receive.recv() else { return }; // cancelled at the clash dialog
        let progress_sender = sender.clone();
        let report = move |progress: &Progress| {
            let _ = progress_sender.unbounded_send(Message::Progress(progress.clone()));
        };
        let outcome = operations::execute(&plan, &resolutions, &worker_job, &report);
        let _ = sender.unbounded_send(Message::Done(outcome));
    });
    let (window, center, services) = (window.downgrade(), Rc::clone(center), Rc::clone(services));
    glib::spawn_future_local(async move {
        let mut planned: Option<Plan> = None;
        while let Some(message) = receiver.next().await {
            match message {
                Message::Planned(Err(err)) => {
                    let phase = if err.kind == ErrorKind::Cancelled { Phase::Cancelled } else { Phase::Failed };
                    replace(&center, &card, phase, &header(operation, phase, count, &place));
                    tell_failure(&window, err.kind, &err.message);
                    finish_history(&services, purpose, StepResult::Gone);
                    return;
                }
                Message::Planned(Ok(plan)) => {
                    planned = Some(plan.clone());
                    if plan.conflicts.is_empty() {
                        let _ = resolve_send.send(Some(Vec::new()));
                    } else if let Some(parent) = window.upgrade() {
                        let answer = resolve_send.clone();
                        dialogs::conflicts(&parent, &plan.conflicts, move |choice| {
                            let _ = answer.send(choice); // the worker ended: nothing waits
                        });
                    } else {
                        let _ = resolve_send.send(None);
                    }
                    let progress = Progress {
                        done_bytes: 0,
                        total_bytes: plan.total_bytes,
                        done_items: 0,
                        total_items: plan.total_items,
                        current: None,
                    };
                    card.report(&center, &progress, true, false);
                }
                Message::Progress(progress) => card.report(&center, &progress, false, false),
                Message::Done(outcome) => {
                    if let Some(plan) = &planned {
                        touched(&services, &Touched::of_job(plan, &outcome));
                    }
                    finished(&window, &center, &services, &card, &outcome, operation, count, &place, purpose);
                    return;
                }
            }
        }
        // the worker stopped without an outcome: the clash dialog was cancelled, and Files takes the card away
        center.remove(&card);
        finish_history(&services, purpose, StepResult::Cancelled);
    });
}

#[allow(clippy::too_many_arguments)] // one job's parts, handed on once
fn finished(
    window: &glib::WeakRef<gtk::Window>,
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    card: &Rc<Card>,
    outcome: &Outcome,
    operation: Operation,
    count: usize,
    place: &str,
    purpose: Purpose,
) {
    let phase = match &outcome.status {
        Status::Finished if outcome.failures.is_empty() => Phase::Done,
        Status::Finished | Status::Failed(_) => Phase::Failed,
        Status::Cancelled => Phase::Cancelled,
    };
    replace(center, card, phase, &header(operation, phase, count, place));
    services.notify(Change::DriveUsage);
    if let Status::Failed(err) = &outcome.status {
        tell_failure(window, err.kind, &err.message);
    } else if outcome.too_large.is_empty()
        && let Some((what, why)) = outcome.failures.first()
    {
        // what is too large for the drive is listed below instead (Files tells one kind of failure: the first of its
        // `else if`s that matches)
        tell_failure(window, ErrorKind::Other, &format!("{}: {why}", what.name()));
    }
    match purpose {
        Purpose::New => {
            if let Some(record) = outcome.undo.clone() {
                services.history.borrow_mut().push(record);
                services.notify(Change::History);
            }
        }
        Purpose::Undo | Purpose::Redo => finish_history(services, purpose, StepResult::of(outcome)),
    }
    // ShellFilesystemOperations.CopyItemsAsync: files too large for the drive are listed (OPS-14)
    if !outcome.too_large.is_empty()
        && let Some(parent) = window.upgrade()
    {
        let paths: Vec<String> = outcome.too_large.iter().map(|l| l.file().parse_name().to_string()).collect();
        dialogs::tell_paths(&parent, strings::FILE_TOO_LARGE, &paths);
    }
    if !outcome.not_trashable.is_empty()
        && let Some(parent) = window.upgrade()
    {
        let items = outcome.not_trashable.clone();
        let (center, services) = (Rc::clone(center), Rc::clone(services));
        let weak = parent.downgrade();
        dialogs::ask(&parent, strings::DELETE_PERMANENTLY, strings::CANNOT_RECYCLE, move |yes| {
            if yes && let Some(parent) = weak.upgrade() {
                run(
                    &parent,
                    &center,
                    &services,
                    Request::new(Operation::DeletePermanently, items.clone(), None),
                    Purpose::New,
                );
            }
        });
    }
}

fn finish_history(services: &Services, purpose: Purpose, result: StepResult) {
    match purpose {
        Purpose::New => {}
        Purpose::Undo => services.history.borrow_mut().finish_undo(result),
        Purpose::Redo => services.history.borrow_mut().finish_redo(result),
    }
    services.notify(Change::History);
}

/// Tell every open folder what an operation changed (`Touched`): the items it lists that this covers are read again,
/// as Windows reports a subfolder's last write to the folder it is in.
pub fn touched(services: &Services, touched: &Touched) {
    if !touched.is_empty() {
        services.touched(touched);
    }
}

/// Record a simple operation done on the main thread (rename, new folder), and tell the open folders what it changed.
pub fn record(services: &Services, record: Record) {
    touched(services, &Touched::of_record(&record));
    services.history.borrow_mut().push(record);
    services.notify(Change::History);
}

/// Ctrl+Z / Ctrl+Y: carry out the history's step (a permanent delete is always asked first, as Files asks).
pub fn step(window: &gtk::Window, center: &Rc<StatusCenter>, services: &Rc<Services>, purpose: Purpose) {
    let step = match purpose {
        Purpose::Undo => services.history.borrow().undo(),
        Purpose::Redo => services.history.borrow_mut().redo(),
        Purpose::New => None,
    };
    let Some(step) = step else { return };
    match step {
        Step::Nothing => finish_history(services, purpose, StepResult::Done(None)),
        Step::Rename(items) => {
            let mut result = StepResult::Done(None);
            for (item, name) in items {
                match operations::rename_unique(&item, &name) {
                    Ok((_, renamed)) => touched(services, &Touched::of_record(&renamed)),
                    Err(err) => {
                        result =
                            if err.kind == ErrorKind::NotFound { StepResult::Gone } else { StepResult::Done(None) };
                    }
                }
            }
            finish_history(services, purpose, result);
        }
        Step::DeletePermanently(items) => {
            let names: Vec<String> = items.iter().map(Location::name).collect();
            let (window_weak, center, services) = (window.downgrade(), Rc::clone(center), Rc::clone(services));
            let deleted = items.clone();
            dialogs::confirm_delete(window, &names, items.first(), true, move |answer| {
                let Some(parent) = window_weak.upgrade() else { return };
                let Some(permanently) = answer else {
                    finish_history(&services, purpose, StepResult::Cancelled);
                    return;
                };
                let operation = if permanently { Operation::DeletePermanently } else { Operation::Trash };
                run(&parent, &center, &services, Request::new(operation, deleted.clone(), None), purpose);
            });
        }
        Step::Transfer(request) => run(window, center, services, request, purpose),
    }
}

fn folder_label(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.is_empty() || name == "/" { path.display().to_string() } else { name.to_owned() }
}

/// Extract `archive_path` into `dest_dir` as a live cancelable Status Center job (`#233`).
///
/// Password-required responses dismiss the card cleanly so the caller can prompt and retry without leaving a
/// spurious failure card behind.
pub fn run_extract(
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    archive_path: PathBuf,
    dest_dir: PathBuf,
    password: Option<String>,
    on_done: impl FnOnce(Result<PathBuf, ArchiveError>) + 'static,
) {
    let job = Cancel::new();
    let subject = archive_path.file_name().and_then(|n| n.to_str()).unwrap_or("Archive").to_owned();
    let place = folder_label(&dest_dir);
    let card = Card::new(
        center,
        Kind::Extract,
        Phase::Running,
        &card_header(Kind::Extract, Phase::Running, 0, &subject, &place),
        Some((job.clone(), 0, subject.clone(), place.clone())),
    );
    card.discovering();
    center.add(&card);

    let dest_loc = Location::from_path(&dest_dir);
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<ArchiveMessage>();
    let worker_job = job;
    let worker_archive = archive_path;
    let worker_dest = dest_dir;
    std::thread::spawn(move || {
        let progress_sender = sender.clone();
        let mut report = |progress: &Progress| {
            let _ = progress_sender.unbounded_send(ArchiveMessage::Progress(progress.clone()));
        };
        let result = archive::extract_archive_with_progress(
            &worker_archive,
            &worker_dest,
            password.as_deref(),
            &worker_job,
            &mut report,
        );
        let _ = sender.unbounded_send(ArchiveMessage::Done(result));
    });

    let (center, services) = (Rc::clone(center), Rc::clone(services));
    glib::spawn_future_local(async move {
        let mut enumerated = false;
        while let Some(message) = receiver.next().await {
            match message {
                ArchiveMessage::Progress(progress) => {
                    card.report(&center, &progress, !enumerated, false);
                    enumerated = true;
                }
                ArchiveMessage::Done(result) => {
                    match &result {
                        Ok(_) => {
                            touched(&services, &Touched::in_folder(&dest_loc));
                            replace(
                                &center,
                                &card,
                                Phase::Done,
                                &card_header(Kind::Extract, Phase::Done, 0, &subject, &place),
                            );
                            services.notify(Change::DriveUsage);
                        }
                        Err(ArchiveError::Cancelled) => {
                            replace(
                                &center,
                                &card,
                                Phase::Cancelled,
                                &card_header(Kind::Extract, Phase::Cancelled, 0, &subject, &place),
                            );
                        }
                        Err(ArchiveError::PasswordNeeded | ArchiveError::WrongPassword) => {
                            center.remove(&card);
                        }
                        Err(ArchiveError::Failed(_)) => {
                            replace(
                                &center,
                                &card,
                                Phase::Failed,
                                &card_header(Kind::Extract, Phase::Failed, 0, &subject, &place),
                            );
                        }
                    }
                    on_done(result);
                    return;
                }
            }
        }
        center.remove(&card);
    });
}

/// Compress `sources` inside `output_dir` into `format` as a live cancelable Status Center job (`#233`).
pub fn run_compress(
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    sources: Vec<PathBuf>,
    output_dir: PathBuf,
    format: ArchiveFormat,
    on_done: impl FnOnce(Result<PathBuf, ArchiveError>) + 'static,
) {
    let job = Cancel::new();
    let count = sources.len();
    let place = folder_label(&output_dir);
    let card = Card::new(
        center,
        Kind::Compress,
        Phase::Running,
        &card_header(Kind::Compress, Phase::Running, count, "", &place),
        Some((job.clone(), count, String::new(), place.clone())),
    );
    card.discovering();
    center.add(&card);

    let out_loc = Location::from_path(&output_dir);
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<ArchiveMessage>();
    let worker_job = job;
    std::thread::spawn(move || {
        let progress_sender = sender.clone();
        let mut report = |progress: &Progress| {
            let _ = progress_sender.unbounded_send(ArchiveMessage::Progress(progress.clone()));
        };
        let result = archive::compress_paths_with_progress(&sources, &output_dir, format, &worker_job, &mut report);
        let _ = sender.unbounded_send(ArchiveMessage::Done(result));
    });

    let (center, services) = (Rc::clone(center), Rc::clone(services));
    glib::spawn_future_local(async move {
        let mut enumerated = false;
        while let Some(message) = receiver.next().await {
            match message {
                ArchiveMessage::Progress(progress) => {
                    card.report(&center, &progress, !enumerated, false);
                    enumerated = true;
                }
                ArchiveMessage::Done(result) => {
                    let phase = match &result {
                        Ok(_) => Phase::Done,
                        Err(ArchiveError::Cancelled) => Phase::Cancelled,
                        Err(_) => Phase::Failed,
                    };
                    if result.is_ok() {
                        touched(&services, &Touched::in_folder(&out_loc));
                    }
                    replace(&center, &card, phase, &card_header(Kind::Compress, phase, count, "", &place));
                    if result.is_ok() {
                        services.notify(Change::DriveUsage);
                    }
                    on_done(result);
                    return;
                }
            }
        }
        center.remove(&card);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_files_status_center_strings() {
        assert_eq!(header(Operation::Copy, Phase::Running, 5, "Documents"), "Copying 5 items to \"Documents\"");
        assert_eq!(header(Operation::Move, Phase::Done, 1, "Music"), "Moved 1 item to \"Music\"");
        assert_eq!(header(Operation::Trash, Phase::Cancelled, 2, "Home"), "Canceled deleting 2 items from \"Home\"");
        assert_eq!(
            card_header(Kind::Extract, Phase::Running, 0, "photos.zip", "Downloads"),
            "Extracting \"photos.zip\" to \"Downloads\""
        );
        assert_eq!(
            card_header(Kind::Extract, Phase::Cancelled, 0, "photos.zip", "Downloads"),
            "Canceled extracting \"photos.zip\" to \"Downloads\""
        );
        assert_eq!(
            card_header(Kind::Compress, Phase::Running, 3, "", "Documents"),
            "Compressing 3 items to \"Documents\""
        );
        assert_eq!(card_header(Kind::Compress, Phase::Done, 1, "", "Documents"), "Compressed 1 item to \"Documents\"");
        assert_eq!(
            card_header(Kind::Compress, Phase::Cancelled, 3, "", "Documents"),
            "Canceled compressing 3 items to \"Documents\""
        );
        let request = Request::new(
            Operation::Copy,
            vec![Location::from_path(Path::new("/a/b"))],
            Some(Location::from_path(Path::new("/srv/Photos"))),
        );
        assert_eq!(place_name(&request), "Photos");
    }

    #[test]
    fn state_icons_are_files_converters() {
        // StatusCenterStateToStateIconConverter: the operation's while running or cancelled, else the outcome's
        assert_eq!(state_icon(Kind::Transfer(Operation::Copy), Phase::Running), "PathIcon.ActionCopy");
        assert_eq!(state_icon(Kind::Transfer(Operation::Restore), Phase::Cancelled), "PathIcon.ActionMove");
        assert_eq!(state_icon(Kind::Transfer(Operation::Trash), Phase::Running), "PathIcon.ActionDelete");
        assert_eq!(state_icon(Kind::Extract, Phase::Running), "Actions.Extracting");
        assert_eq!(state_icon(Kind::Extract, Phase::Cancelled), "Actions.Extracting");
        assert_eq!(state_icon(Kind::Compress, Phase::Running), "Zip");
        assert_eq!(state_icon(Kind::Transfer(Operation::Move), Phase::Done), "PathIcon.ActionSuccess");
        assert_eq!(state_icon(Kind::Extract, Phase::Done), "PathIcon.ActionSuccess");
        assert_eq!(state_icon(Kind::Compress, Phase::Failed), "PathIcon.ActionInfo");
        assert_eq!(state_icon(Kind::Transfer(Operation::DeletePermanently), Phase::Failed), "PathIcon.ActionInfo");
    }
}
