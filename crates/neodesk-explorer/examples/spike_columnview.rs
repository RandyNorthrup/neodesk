// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::print_stdout)] // a spike: it reports its measurements to its driver on standard output

//! Spike (File Explorer, Phase 0): a Details-like `GtkColumnView` over 10 000 to 100 000 items.
//!
//! Run by `tests/spikes/columnview.py` in the headless test compositor, never on the owner's screen:
//! `spike_columnview MODEL COUNT CHUNK`, where MODEL is `store` (a `gio::ListStore` holding one `GObject` per item,
//! created up front) or `lazy` (a list model over a plain `Vec` of entries, handing out a `GObject` only for the item
//! asked for). The items arrive in chunks of CHUNK (as a folder's enumeration delivers them) after the window is
//! shown. It measures the first frame with items, the frame with all of them, memory, a continuous scroll's frame
//! rate, sorting (a `GtkSortListModel` with a custom sorter for `store`; sorting the `Vec` and replacing the items for
//! `lazy`) and 1 000 single inserts in sorted position, and prints one JSON object.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

const NAME_WORDS: [&str; 8] = ["Report", "photo", "Invoice", "notes", "Budget", "IMG", "draft", "Résumé"];
const EXTENSIONS: [(&str, &str); 6] = [
    ("txt", "Text Document"),
    ("jpg", "JPEG image"),
    ("pdf", "PDF Document"),
    ("docx", "Microsoft Word Document"),
    ("png", "PNG image"),
    ("", "File folder"),
];
const SCROLL_PIXELS_PER_FRAME: f64 = 40.0;
const SCROLL_FRAMES: usize = 240;
const INSERTS: usize = 1000;
const LCG_MUL: u64 = 6_364_136_223_846_793_005;
const LCG_ADD: u64 = 1_442_695_040_888_963_407;
const BASE_TIME: i64 = 1_700_000_000;
const YEAR_S: u64 = 3600 * 24 * 365 * 3;

/// One item of the folder: what the Details columns show.
#[derive(Debug, Clone)]
struct Entry {
    name: String,
    lower: String,
    size: u64,
    modified: i64,
    kind: &'static str,
    icon: &'static str,
}

/// A deterministic stream of names, sizes and dates.
struct Names(u64);

impl Names {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(LCG_MUL).wrapping_add(LCG_ADD);
        self.0 >> 33
    }

    fn entry(&mut self, index: usize) -> Rc<Entry> {
        let word = NAME_WORDS[usize::try_from(self.next_u64()).unwrap_or(0) % NAME_WORDS.len()];
        let (extension, kind) = EXTENSIONS[usize::try_from(self.next_u64()).unwrap_or(0) % EXTENSIONS.len()];
        let name = if extension.is_empty() {
            format!("{word} {index}")
        } else {
            format!("{word} {index} ({}).{extension}", self.next_u64() % 100)
        };
        let icon = if extension.is_empty() { "folder" } else { "text-x-generic" };
        Rc::new(Entry {
            lower: name.to_lowercase(),
            name,
            size: self.next_u64() % 50_000_000,
            modified: BASE_TIME + i64::try_from(self.next_u64() % YEAR_S).unwrap_or(0),
            kind,
            icon,
        })
    }
}

fn compare(a: &Entry, b: &Entry) -> Ordering {
    a.lower.cmp(&b.lower)
}

mod imp {
    use super::{Entry, Rc, RefCell};
    use gtk::subclass::prelude::*;
    use gtk::{gio, glib, prelude::*};

    /// The light model: entries in a `Vec`, a `GObject` made only for an item GTK asks for.
    #[derive(Default)]
    pub struct LazyModel {
        pub(crate) entries: RefCell<Vec<Rc<Entry>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LazyModel {
        const NAME: &'static str = "NeodeskSpikeLazyModel";
        type Type = super::LazyModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for LazyModel {}

    impl ListModelImpl for LazyModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            u32::try_from(self.entries.borrow().len()).unwrap_or(u32::MAX)
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let entries = self.entries.borrow();
            let entry = entries.get(usize::try_from(position).ok()?)?;
            Some(glib::BoxedAnyObject::new(Rc::clone(entry)).upcast())
        }
    }
}

glib::wrapper! {
    /// The light model (see `imp::LazyModel`).
    pub struct LazyModel(ObjectSubclass<imp::LazyModel>) @implements gio::ListModel;
}

impl LazyModel {
    fn new() -> Self {
        glib::Object::new()
    }

    fn append(&self, chunk: Vec<Rc<Entry>>) {
        let at = self.imp().entries.borrow().len();
        let added = chunk.len();
        self.imp().entries.borrow_mut().extend(chunk);
        self.items_changed(to_u32(at), 0, to_u32(added));
    }

    fn sort(&self) {
        let count = self.imp().entries.borrow().len();
        self.imp().entries.borrow_mut().sort_by(|a, b| compare(b, a));
        self.items_changed(0, to_u32(count), to_u32(count));
    }

    fn insert_sorted(&self, entry: Rc<Entry>) {
        let at = {
            let entries = self.imp().entries.borrow();
            entries.partition_point(|e| compare(&entry, e) == Ordering::Less)
        };
        self.imp().entries.borrow_mut().insert(at, entry);
        self.items_changed(to_u32(at), 0, 1);
    }
}

/// A span of microseconds (frame times) as a float; spans here are seconds, far inside `i32`.
fn micros(span: i64) -> f64 {
    f64::from(i32::try_from(span).unwrap_or(i32::MAX))
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn entry_of(object: &glib::Object) -> Option<Rc<Entry>> {
    let boxed = object.downcast_ref::<glib::BoxedAnyObject>()?;
    let entry = boxed.borrow::<Rc<Entry>>();
    Some(Rc::clone(&entry))
}

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| line.strip_prefix("VmRSS:")?.trim().strip_suffix("kB")?.trim().parse().ok())
        })
        .unwrap_or(0)
}

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 100_000.0).round() / 100.0
}

/// A Details column: a label (or an icon) filled from the item's entry when the row is bound.
fn column(title: &str, text: fn(&Entry) -> String, icon: bool) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if icon {
            item.set_child(Some(&gtk::Image::new()));
        } else {
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let Some(entry) = item.item().as_ref().and_then(entry_of) else { return };
        if let Some(image) = item.child().and_downcast::<gtk::Image>() {
            image.set_icon_name(Some(entry.icon));
        } else if let Some(label) = item.child().and_downcast::<gtk::Label>() {
            label.set_label(&text(&entry));
        }
    });
    let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    column.set_resizable(true);
    column
}

fn date(entry: &Entry) -> String {
    glib::DateTime::from_unix_local(entry.modified)
        .and_then(|time| time.format("%d/%m/%Y %H:%M"))
        .map(String::from)
        .unwrap_or_default()
}

fn size(entry: &Entry) -> String {
    format!("{} KB", entry.size.div_ceil(1024))
}

/// What the run measured, filled in as it goes.
#[derive(Default)]
struct Report {
    fields: RefCell<Vec<(String, serde_json::Value)>>,
}

impl Report {
    fn put(&self, key: &str, value: impl Into<serde_json::Value>) {
        self.fields.borrow_mut().push((key.to_owned(), value.into()));
    }

    fn print(&self) {
        let map: serde_json::Map<String, serde_json::Value> = self.fields.borrow().iter().cloned().collect();
        println!("{}", serde_json::Value::Object(map));
    }
}

/// The model under test, either kind.
#[derive(Clone)]
enum Model {
    Store(gio::ListStore),
    Lazy(LazyModel),
}

impl Model {
    fn list(&self) -> gio::ListModel {
        match self {
            Self::Store(store) => store.clone().upcast(),
            Self::Lazy(lazy) => lazy.clone().upcast(),
        }
    }

    fn append(&self, chunk: Vec<Rc<Entry>>) {
        match self {
            Self::Store(store) => {
                let objects: Vec<glib::Object> =
                    chunk.into_iter().map(|entry| glib::BoxedAnyObject::new(entry).upcast()).collect();
                store.extend_from_slice(&objects);
            }
            Self::Lazy(lazy) => lazy.append(chunk),
        }
    }
}

struct Run {
    started: Instant,
    report: Report,
    names: RefCell<Names>,
    total: usize,
    chunk: usize,
    loaded: Cell<usize>,
    model: Model,
    sorter: gtk::CustomSorter,
    sort_model: Option<gtk::SortListModel>,
    scroller: gtk::ScrolledWindow,
    window: gtk::ApplicationWindow,
    phase: RefCell<Phase>,
    frame_times: RefCell<Vec<i64>>,
}

/// Where the run is: each frame painted moves it on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Loading,
    Scrolling(usize),
    Sorting(Instant),
    Inserting(Instant, usize),
    Done,
}

impl Run {
    fn load_next_chunk(self: &Rc<Self>) {
        let start = self.loaded.get();
        let end = (start + self.chunk).min(self.total);
        let chunk: Vec<Rc<Entry>> = {
            let mut names = self.names.borrow_mut();
            (start..end).map(|index| names.entry(index)).collect()
        };
        self.model.append(chunk);
        self.loaded.set(end);
        if start == 0 {
            self.report.put("first_chunk_added_ms", ms(self.started.elapsed()));
        }
    }

    /// Called after every painted frame.
    fn after_paint(self: &Rc<Self>, frame_time: i64) {
        let phase = *self.phase.borrow();
        match phase {
            Phase::Loading => self.after_loading_frame(),
            Phase::Scrolling(done) => self.scroll_frame(done, frame_time),
            Phase::Sorting(started) => {
                self.report.put("sort_to_frame_ms", ms(started.elapsed()));
                self.start_inserting();
            }
            Phase::Inserting(started, done) if done >= INSERTS => {
                self.report.put("inserts_to_frame_ms", ms(started.elapsed()));
                self.report.put("rss_kib_end", rss_kib());
                *self.phase.borrow_mut() = Phase::Done;
                self.report.print();
                self.window.close();
            }
            Phase::Inserting(..) | Phase::Done => {}
        }
    }

    fn after_loading_frame(self: &Rc<Self>) {
        let loaded = self.loaded.get();
        if loaded == 0 {
            return;
        }
        let elapsed = ms(self.started.elapsed());
        if !self.report.fields.borrow().iter().any(|(key, _)| key == "first_screen_ms") {
            self.report.put("first_screen_ms", elapsed);
            self.report.put("first_screen_items", loaded);
        }
        if loaded < self.total {
            let run = Rc::clone(self);
            glib::idle_add_local_once(move || run.load_next_chunk());
            self.window.queue_draw();
        } else {
            self.report.put("all_items_on_screen_ms", elapsed);
            self.report.put("rss_kib_loaded", rss_kib());
            *self.phase.borrow_mut() = Phase::Scrolling(0);
            self.window.queue_draw();
        }
    }

    fn scroll_frame(self: &Rc<Self>, done: usize, frame_time: i64) {
        self.frame_times.borrow_mut().push(frame_time);
        if done < SCROLL_FRAMES {
            let adjustment = self.scroller.vadjustment();
            adjustment.set_value(adjustment.value() + SCROLL_PIXELS_PER_FRAME);
            *self.phase.borrow_mut() = Phase::Scrolling(done + 1);
            return;
        }
        let times = self.frame_times.borrow();
        let mut gaps: Vec<f64> = times.windows(2).map(|pair| micros(pair[1] - pair[0]) / 1000.0).collect();
        gaps.sort_by(f64::total_cmp);
        let span_s = micros(times.last().copied().unwrap_or(0) - times.first().copied().unwrap_or(0)) / 1e6;
        self.report.put("scroll_frames", gaps.len());
        self.report.put("scroll_fps", ((f64::from(to_u32(gaps.len())) / span_s) * 10.0).round() / 10.0);
        self.report.put("scroll_frame_ms_median", gaps.get(gaps.len() / 2).copied().unwrap_or(0.0));
        self.report.put("scroll_frame_ms_p95", gaps.get(gaps.len() * 95 / 100).copied().unwrap_or(0.0));
        self.report.put("scroll_frame_ms_max", gaps.last().copied().unwrap_or(0.0));
        self.report.put("scroll_reached_px", self.scroller.vadjustment().value());
        drop(times);
        let started = Instant::now();
        match &self.model {
            Model::Store(_) => {
                if let Some(sort_model) = &self.sort_model {
                    sort_model.set_sorter(Some(&self.sorter));
                }
            }
            Model::Lazy(lazy) => lazy.sort(),
        }
        self.report.put("sort_call_ms", ms(started.elapsed()));
        *self.phase.borrow_mut() = Phase::Sorting(started);
        self.window.queue_draw();
    }

    fn start_inserting(self: &Rc<Self>) {
        let started = Instant::now();
        *self.phase.borrow_mut() = Phase::Inserting(started, 0);
        let run = Rc::clone(self);
        glib::idle_add_local(move || {
            let Phase::Inserting(started, done) = *run.phase.borrow() else { return glib::ControlFlow::Break };
            let entry = run.names.borrow_mut().entry(run.total + done);
            match &run.model {
                Model::Store(store) => {
                    let object = glib::BoxedAnyObject::new(entry);
                    store.append(&object);
                }
                Model::Lazy(lazy) => lazy.insert_sorted(entry),
            }
            *run.phase.borrow_mut() = Phase::Inserting(started, done + 1);
            if done + 1 >= INSERTS {
                run.report.put("inserts_ms", ms(started.elapsed()));
                run.window.queue_draw();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}

fn build(app: &gtk::Application, kind: &str, total: usize, chunk: usize) {
    let started = Instant::now();
    let model = if kind == "lazy" {
        Model::Lazy(LazyModel::new())
    } else {
        Model::Store(gio::ListStore::new::<glib::BoxedAnyObject>())
    };
    let sorter = gtk::CustomSorter::new(|a, b| match (entry_of(a), entry_of(b)) {
        (Some(a), Some(b)) => compare(&b, &a).into(),
        _ => gtk::Ordering::Equal,
    });
    let shown: gio::ListModel = match &model {
        // The store is sorted by GTK, once the sorter is set (in the sort phase).
        Model::Store(_) => gtk::SortListModel::new(Some(model.list()), None::<gtk::Sorter>).upcast(),
        Model::Lazy(_) => model.list(),
    };
    let selection = gtk::MultiSelection::new(Some(shown.clone()));
    let view = gtk::ColumnView::new(Some(selection));
    view.append_column(&column("", |_| String::new(), true));
    let name = column("Name", |e| e.name.clone(), false);
    name.set_expand(true);
    view.append_column(&name);
    view.append_column(&column("Date modified", date, false));
    view.append_column(&column("Type", |e| e.kind.to_owned(), false));
    view.append_column(&column("Size", size, false));
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_child(Some(&view));
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("Column view spike"));
    window.set_default_size(1200, 760);
    window.set_child(Some(&scroller));
    let sort_model = shown.downcast::<gtk::SortListModel>().ok();
    let run = Rc::new(Run {
        started,
        report: Report::default(),
        names: RefCell::new(Names(1)),
        total,
        chunk,
        loaded: Cell::new(0),
        model,
        sorter,
        sort_model,
        scroller,
        window: window.clone(),
        phase: RefCell::new(Phase::Loading),
        frame_times: RefCell::new(Vec::new()),
    });
    run.report.put("model", kind);
    run.report.put("items", total);
    run.report.put("chunk", chunk);
    run.report.put("rss_kib_start", rss_kib());
    let painter = Rc::clone(&run);
    window.connect_realize(move |window| {
        let Some(clock) = window.frame_clock() else { return };
        let run = Rc::clone(&painter);
        clock.connect_after_paint(move |clock| run.after_paint(clock.frame_time()));
    });
    window.present();
    let first = Rc::clone(&run);
    glib::idle_add_local_once(move || first.load_next_chunk());
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let kind = args.get(1).cloned().unwrap_or_else(|| "lazy".to_owned());
    let total = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(100_000);
    let chunk = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(total);
    let app = gtk::Application::new(Some("org.neodesk.SpikeColumnView"), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| build(app, &kind, total, chunk));
    app.run_with_args::<&str>(&[])
}
