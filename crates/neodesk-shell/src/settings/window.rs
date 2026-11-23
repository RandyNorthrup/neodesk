//! The Settings overlay: a sidebar of pages and the selected page, as a centred glass sheet
//! (`neodesk.settings.window`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;

use super::page::{self, Page};
use super::view::{Command, Effect, QuestionId, QuestionView};
use super::{PAGES, PageInfo};
use crate::ui::{a11y, overlay::Overlay, prompt};

/// The sheet's size.
pub const WIDTH_PX: i32 = 940;
/// The sheet's height.
pub const HEIGHT_PX: i32 = 640;
/// The sidebar's width.
pub const SIDEBAR_PX: i32 = 230;
/// The sidebar, the page and the close button each stand apart.
pub const COLUMN_GAP_PX: i32 = 20;
/// Settings' own styles, over the desktop's stylesheet.
pub const CSS: &str = "
.settings-sidebar row { border-radius: 10px; padding: 6px 10px; }
.settings-sidebar row:selected { background: rgba(255, 255, 255, 0.14); }
.settings-section { font-size: 8.5pt; font-weight: bold; letter-spacing: 1px; margin-top: 8px; }
.settings-row { padding: 8px 12px; border-radius: 12px; background: rgba(255, 255, 255, 0.04); }
.settings-detail { font-size: 9pt; opacity: 0.75; }
.settings-message { padding: 8px 12px; border-radius: 12px; background: rgba(232, 115, 124, 0.14); }
.settings-danger { background: #e8737c; color: #1a0f12; }
";

/// What the window does with what Settings' thread saved or chose (the running surfaces follow).
pub struct Hooks {
    /// The config was saved by Settings.
    pub config_saved: Box<dyn Fn(neodesk_core::config::Config)>,
    /// A theme or glass look was chosen.
    pub restyle: Box<dyn Fn(neodesk_core::theme::model::Theme, neodesk_core::config::AppearanceConfig)>,
}

struct Inner {
    surface: Overlay,
    list: gtk::ListBox,
    stack: gtk::Stack,
    pages: RefCell<HashMap<String, Page>>,
    send: page::Send,
    prompt: prompt::Prompt,
    questions: RefCell<HashMap<QuestionId, Rc<prompt::Question>>>,
    hooks: Hooks,
    /// Pages are being prepared.
    preparing: Cell<bool>,
    /// A page has been shown (the first one appears without the stack's fade).
    shown_once: Cell<bool>,
    _css: gtk::CssProvider,
}

/// The overlay; [`Settings::toggle`] opens or closes it on a page.
#[derive(Clone)]
pub struct Settings {
    inner: Rc<Inner>,
}

/// The reply to a request for a page that does not exist (`neodesk.settings.window.Settings.page`'s message).
#[must_use]
pub fn unknown_page(page_id: &str) -> String {
    let ids: Vec<&str> = PAGES.iter().map(|p| p.id).collect();
    format!("no Settings page {} (pages: {})", neodesk_core::pyrepr::string(page_id), ids.join(", "))
}

impl Settings {
    /// Build the overlay with the sidebar of [`PAGES`]; pages are built when first shown (or prepared).
    #[must_use]
    pub fn new(send: page::Send, prompt: prompt::Prompt, hooks: Hooks) -> Self {
        let surface = Overlay::new("neodesk-settings", "Settings", true);
        let css = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let sheet = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_GAP_PX);
        sheet.add_css_class("neodesk-glass");
        sheet.add_css_class("neodesk-sheet");
        sheet.set_size_request(WIDTH_PX, HEIGHT_PX);
        let sidebar =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).width_request(SIDEBAR_PX).build();
        let title = gtk::Label::builder().label("Settings").xalign(0.0).build();
        title.add_css_class("heading");
        sidebar.append(&title);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
        list.add_css_class("settings-sidebar");
        a11y::name(&list, "Settings pages", None);
        for info in PAGES {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.append(&gtk::Image::from_icon_name(info.icon));
            row.append(&gtk::Label::builder().label(info.title).xalign(0.0).build());
            list.append(&row);
            if let Some(list_row) = list.last_child().and_downcast::<gtk::ListBoxRow>() {
                a11y::name(&list_row, info.title, None);
            }
        }
        sidebar.append(&list);
        sheet.append(&sidebar);
        // Each page as tall as itself: a stack is as tall as its tallest page by default, so a short page scrolled
        // on into empty space.
        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&stack)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        sheet.append(&scroller);
        let close = gtk::Button::builder().icon_name("window-close-symbolic").valign(gtk::Align::Start).build();
        a11y::name(&close, "Close Settings", None);
        sheet.append(&close);
        surface.set_child(&sheet);
        let settings = Self {
            inner: Rc::new(Inner {
                surface,
                list,
                stack,
                pages: RefCell::new(HashMap::new()),
                send,
                prompt,
                questions: RefCell::new(HashMap::new()),
                hooks,
                preparing: Cell::new(false),
                shown_once: Cell::new(false),
                _css: css,
            }),
        };
        let weak = Rc::downgrade(&settings.inner);
        close.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.surface.close();
            }
        });
        let weak = Rc::downgrade(&settings.inner);
        settings.inner.surface.set_on_closed(move || {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.closed();
            }
        });
        let weak = Rc::downgrade(&settings.inner);
        settings.inner.list.connect_row_selected(move |_, row| {
            if let (Some(inner), Some(row)) = (weak.upgrade(), row) {
                Self { inner }.selected(row);
            }
        });
        settings
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Whether Settings is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.surface.is_open()
    }

    /// The id of the page on show.
    #[must_use]
    pub fn current(&self) -> String {
        self.inner.stack.visible_child_name().map_or_else(|| PAGES[0].id.to_owned(), |n| n.to_string())
    }

    fn info(page_id: &str) -> Option<(usize, &'static PageInfo)> {
        PAGES.iter().enumerate().find(|(_, p)| p.id == page_id)
    }

    /// The page with `page_id`, created on first use (its widgets follow once Settings' thread has built it).
    fn page(&self, page_id: &str) -> Option<Page> {
        Self::info(page_id)?;
        if let Some(page) = self.inner.pages.borrow().get(page_id) {
            return Some(page.clone());
        }
        let page = Page::new(page_id, Rc::clone(&self.inner.send));
        self.inner.stack.add_named(page.root(), Some(page_id));
        self.inner.pages.borrow_mut().insert(page_id.to_owned(), page.clone());
        Some(page)
    }

    /// Build every page while nothing waits, one at a time in idle moments (each page's widgets and first
    /// reading), so no opening and no page switch builds one: the Python window built a page on its first showing,
    /// within that key's time.
    pub fn prepare(&self) {
        self.inner.preparing.set(true);
        self.prepare_next();
    }

    fn prepare_next(&self) {
        if !self.inner.preparing.get() {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let settings = Self { inner };
            let next = PAGES.iter().find(|p| !settings.inner.pages.borrow().contains_key(p.id));
            match next {
                Some(info) => drop(settings.page(info.id)), // built: its layout's arrival prepares the next
                None => settings.inner.preparing.set(false),
            }
            glib::ControlFlow::Break
        });
    }

    /// Show `page_id` (values re-read) and select it in the sidebar.
    fn show_page(&self, page_id: &str) {
        let Some(shown) = self.page(page_id) else { return };
        shown.refresh();
        let previous = self.inner.stack.visible_child_name().map(|n| n.to_string());
        if let Some(previous) = previous.filter(|p| p != page_id)
            && let Some(page) = self.inner.pages.borrow().get(&previous)
        {
            page.set_shown(false);
        }
        if self.inner.shown_once.replace(true) {
            self.inner.stack.set_visible_child_name(page_id);
        } else {
            // The first page shown appears at once, as the Python window's first page did (its stack had no other
            // page to fade from; here the prepared pages are already in it).
            self.inner.stack.set_transition_type(gtk::StackTransitionType::None);
            self.inner.stack.set_visible_child_name(page_id);
            self.inner.stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        }
        shown.set_shown(self.is_open());
        let Some((index, _)) = Self::info(page_id) else { return };
        let row = i32::try_from(index).ok().and_then(|i| self.inner.list.row_at_index(i));
        if let Some(row) = row
            && self.inner.list.selected_row().as_ref() != Some(&row)
        {
            self.inner.list.select_row(Some(&row));
        }
    }

    /// Open Settings on `page_id` (default: the page shown last, or the first).
    fn open(&self, page_id: Option<&str>) {
        self.inner.surface.open();
        let page = page_id.map_or_else(|| self.current(), str::to_owned);
        self.show_page(&page);
    }

    /// Open (on `page_id`) or close; returns whether it is now open.
    ///
    /// # Errors
    /// There is no page `page_id` (nothing is opened).
    pub fn toggle(&self, page_id: Option<&str>) -> Result<bool, String> {
        if let Some(page_id) = page_id
            && Self::info(page_id).is_none()
        {
            return Err(unknown_page(page_id));
        }
        if self.is_open() && page_id.is_none_or(|p| p == self.current()) {
            self.inner.surface.close();
            return Ok(false);
        }
        self.open(page_id);
        Ok(true)
    }

    /// Show `text` on the page on show (an operation that finished later).
    fn show_message(&self, text: &str) {
        if let Some(page) = self.inner.pages.borrow().get(&self.current()) {
            page.show_message(Some(text));
        }
    }

    /// Re-read the page on show (the system changed under it).
    fn refresh_current(&self) {
        if self.is_open()
            && let Some(page) = self.inner.pages.borrow().get(&self.current())
        {
            page.refresh();
        }
    }

    fn closed(&self) {
        if let Some(page) = self.inner.pages.borrow().get(&self.current()) {
            page.set_shown(false);
        }
    }

    fn selected(&self, row: &gtk::ListBoxRow) {
        let Some(info) = usize::try_from(row.index()).ok().and_then(|i| PAGES.get(i)) else { return };
        if self.inner.stack.visible_child_name().as_deref() != Some(info.id) {
            self.show_page(info.id);
        }
    }

    /// Do what Settings' thread asked.
    pub fn effect(&self, effect: Effect) {
        match effect {
            Effect::Page(view) => {
                let page = self.inner.pages.borrow().get(&view.id).cloned();
                if let Some(page) = page {
                    page.fill(&view);
                }
                self.prepare_next();
            }
            Effect::Readings { page, message, readings } => {
                if let Some(page) = self.inner.pages.borrow().get(&page) {
                    page.apply(message, readings);
                }
            }
            Effect::PageMessage(page, message) => {
                if let Some(page) = self.inner.pages.borrow().get(&page) {
                    page.show_message(message.as_deref());
                }
            }
            Effect::Notify(message) => self.show_message(&message),
            Effect::Changed => self.refresh_current(),
            Effect::ConfigSaved(config) => (self.inner.hooks.config_saved)(*config),
            Effect::Restyle(theme, look) => (self.inner.hooks.restyle)(*theme, *look),
            Effect::Ask(id, question) => self.ask(id, question),
            Effect::Withdraw(id) => {
                let question = self.inner.questions.borrow_mut().remove(&id);
                if let Some(question) = question {
                    self.inner.prompt.withdraw(&question);
                }
            }
        }
    }

    fn ask(&self, id: QuestionId, view: QuestionView) {
        let (send, weak) = (Rc::clone(&self.inner.send), Rc::downgrade(&self.inner));
        let question = Rc::new(prompt::Question {
            title: view.title,
            message: view.message,
            fields: view
                .fields
                .into_iter()
                .map(|f| prompt::Field { key: f.key, label: f.label, secret: f.secret, value: f.value })
                .collect(),
            confirm_label: view.confirm_label,
            remember_label: view.remember_label,
            on_answer: Box::new(move |answer| {
                if let Some(inner) = weak.upgrade() {
                    inner.questions.borrow_mut().remove(&id);
                }
                let answer = answer.map(|a| super::view::Answer { values: a.values, remember: a.remember });
                send(Command::Answer { question: id, answer });
            }),
        });
        self.inner.questions.borrow_mut().insert(id, Rc::clone(&question));
        self.inner.prompt.ask(question);
    }
}
