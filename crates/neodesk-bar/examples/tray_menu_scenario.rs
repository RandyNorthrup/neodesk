// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The tray menu's scenario for the native bar, for the UI tests only (never installed): the steps of
//! `tests/ui/tray_menu_behaviour.py`, against the native menu, printing the same lines.
//!
//! The keyboard and pointer reach the menu as GTK delivers them (its key and motion controllers), as the Python
//! scenario delivers them: in the test's Sway a tray menu, the popup of a bar that takes no keyboard, never gets the
//! keyboard, so this part cannot be driven from outside there (`tests/ui/test_bar_outside_in.py` drives the rest).

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use neodesk_bar::traymenu::{self, Entry, Hooks, Icon, Mark, MenuItem, Toggle, TrayMenu};

const MENU_SIZE: (i32, i32) = (121, 139);
const ITEM_TOPS: [i32; 5] = [4, 31, 57, 83, 109];
const LABEL_X: i32 = 33;
const ICON_LABEL_X: i32 = 54;
const ARROW_END: i32 = 109;
const SEPARATOR_TOP: i32 = 30;
const POLL: Duration = Duration::from_millis(50);
const WAIT: Duration = Duration::from_secs(8);
const GIVE_UP: Duration = Duration::from_secs(40);

#[allow(clippy::print_stdout)] // the scenario's results, one per line, as the Python scenario prints them
fn say(label: &str, ok: bool) {
    println!("{label}: {}", if ok { "True" } else { "False" });
}

/// Run `step` once `ready()` holds, or after WAIT if it never does (the step then reports the failure).
fn when(ready: impl Fn() -> bool + 'static, step: impl FnOnce() + 'static) {
    let started = std::time::Instant::now();
    let step = RefCell::new(Some(step));
    glib::timeout_add_local(POLL, move || {
        if !ready() && started.elapsed() < WAIT {
            return glib::ControlFlow::Continue;
        }
        if let Some(step) = step.borrow_mut().take() {
            step();
        }
        glib::ControlFlow::Break
    });
}

/// The test's layout (`tests/unit/test_bar_tray.py` LAYOUT), as the bar reads it: the hidden item left out.
fn layout() -> Vec<Entry> {
    vec![
        Entry::item(1, "Open"),
        Entry::separator(2),
        Entry { enabled: false, ..Entry::item(3, "Quit") },
        Entry { children: Some(vec![Entry::item(6, "Settings")]), ..Entry::item(5, "More") },
        Entry {
            toggle: Toggle::Check,
            mark: Mark::On,
            icon: Some(Icon::Named("audio-volume-muted".to_owned())),
            ..Entry::item(7, "Mute")
        },
        Entry { toggle: Toggle::Radio, ..Entry::item(8, "Away") },
    ]
}

#[derive(Default)]
struct Told {
    chosen: RefCell<Vec<i32>>,
    opened: RefCell<Vec<i32>>,
    closed: RefCell<Vec<i32>>,
}

struct Scenario {
    menu: TrayMenu,
    told: Rc<Told>,
    main: glib::MainLoop,
}

impl Scenario {
    /// Where `widget` is in the menu, counting the menu's padding as GTK 3 did (its items were inside it).
    #[allow(clippy::cast_possible_truncation)] // whole pixels, rounded as the Python rounds them
    fn at(&self, widget: &impl IsA<gtk4::Widget>) -> (i32, i32) {
        let bounds = widget.compute_bounds(self.menu.menu()).unwrap_or_else(gtk4::graphene::Rect::zero);
        (bounds.x().round() as i32, bounds.y().round() as i32 + traymenu::MENU_PADDING_PX)
    }

    fn laid_out(&self) -> bool {
        self.menu.popover().is_visible() && self.menu.menu().width() > 0
    }

    fn key(menu: &TrayMenu, key: gdk::Key) {
        let controller = menu
            .popover()
            .observe_controllers()
            .into_iter()
            .flatten()
            .find_map(|c| c.downcast::<gtk4::EventControllerKey>().ok());
        if let Some(controller) = controller {
            let _: bool =
                controller.emit_by_name("key-pressed", &[&key.into_glib(), &0_u32, &gdk::ModifierType::empty()]);
        }
    }

    /// The pointer as GTK reports it to the menu (its motion controller), over the middle of `line`.
    fn motion(&self, signal: &str, line: Option<&gtk4::Widget>) {
        let menu = self.menu.menu();
        let Some(controller) = menu
            .observe_controllers()
            .into_iter()
            .flatten()
            .find_map(|c| c.downcast::<gtk4::EventControllerMotion>().ok())
        else {
            return;
        };
        let Some(line) = line else {
            controller.emit_by_name::<()>("leave", &[]);
            return;
        };
        let bounds = line.compute_bounds(menu).unwrap_or_else(gtk4::graphene::Rect::zero);
        let (x, y) = (f64::from(bounds.x() + bounds.width() / 2.0), f64::from(bounds.y() + bounds.height() / 2.0));
        controller.emit_by_name::<()>(signal, &[&x, &y]);
    }

    fn selected_is(&self, item: &MenuItem) -> bool {
        self.menu.selected().as_ref() == Some(item)
    }

    fn step_shown(self: &Rc<Self>) {
        let menu = self.menu.menu();
        let size = (menu.width(), menu.height() + 2 * traymenu::MENU_PADDING_PX);
        say("the menu is GTK 3's size for this layout", size == MENU_SIZE);
        let items = menu.items();
        let tops: Vec<i32> = items.iter().map(|item| self.at(item).1).collect();
        say("its items sit where GTK 3 put them", tops == ITEM_TOPS);
        let separator = menu.lines().into_iter().find(ObjectExt::is::<gtk4::Separator>);
        let shown = separator.map(|s| (self.at(&s).1, s.height(), s.width()));
        say("the separator is a 1 px line across the menu", shown == Some((SEPARATOR_TOP, 1, MENU_SIZE.0)));
        let (open, more, mute) = (items[0].clone(), items[2].clone(), items[3].clone());
        let label_x = open.label().map(|label| self.at(&label).0);
        say("labels start after the toggle space", label_x == Some(LABEL_X));
        let icon_label = mute.label().map(|label| self.at(&label).0);
        say("an icon shows before its label", mute.icon().is_some() && icon_label == Some(ICON_LABEL_X));
        let arrow_end = more.arrow().map(|arrow| self.at(&arrow).0 + arrow.width());
        say("a submenu's arrow ends the item", arrow_end == Some(ARROW_END));
        say("nothing is selected when the menu opens", self.menu.selected().is_none());
        Self::key(&self.menu, gdk::Key::Down);
        say("Down selects the first item", self.selected_is(&open));
        Self::key(&self.menu, gdk::Key::Down);
        say("the next Down skips the separator and the disabled item", self.selected_is(&more));
        Self::key(&self.menu, gdk::Key::Up);
        Self::key(&self.menu, gdk::Key::Up);
        say("Up wraps around to the last item", items.last().is_some_and(|last| self.selected_is(last)));
        Self::key(&self.menu, gdk::Key::Down); // wraps to Open
        Self::key(&self.menu, gdk::Key::Down);
        Self::key(&self.menu, gdk::Key::Right);
        let (this, watched) = (Rc::clone(self), more.clone());
        when(move || watched.submenu().is_some_and(|s| s.popover().is_visible()), move || this.step_submenu(&more));
    }

    fn step_submenu(self: &Rc<Self>, more: &MenuItem) {
        let submenu = more.submenu();
        say("Right opens the submenu", submenu.as_ref().is_some_and(|s| s.popover().is_visible()));
        say("and the app is told it opened", *self.told.opened.borrow() == [more.entry().id]);
        let first = submenu.as_ref().and_then(|s| s.menu().items().first().cloned());
        say("its first item is selected", submenu.as_ref().is_some_and(|s| s.selected() == first && first.is_some()));
        say("its item stays selected in the menu", self.selected_is(more));
        if let Some(submenu) = &submenu {
            Self::key(submenu, gdk::Key::Left);
        }
        let (this, watched, more) = (Rc::clone(self), more.clone(), more.clone());
        when(move || watched.submenu().is_none(), move || this.step_back(&more));
    }

    fn step_back(self: &Rc<Self>, more: &MenuItem) {
        say("Left closes the submenu", more.submenu().is_none());
        say("and the app is told it closed", *self.told.closed.borrow() == [more.entry().id]);
        Self::key(&self.menu, gdk::Key::Up);
        Self::key(&self.menu, gdk::Key::Return);
        say("Enter chooses the selected item", *self.told.chosen.borrow() == [1]);
        let (this, watched) = (Rc::clone(self), Rc::clone(self));
        when(move || !watched.menu.popover().is_visible(), move || this.step_chosen());
    }

    fn step_chosen(self: &Rc<Self>) {
        say("and choosing closes the menu", !self.menu.popover().is_visible());
        self.menu.popup_at(4.0, 4.0);
        let (this, watched) = (Rc::clone(self), Rc::clone(self));
        when(move || watched.laid_out(), move || this.step_reopened());
    }

    fn step_reopened(self: &Rc<Self>) {
        let items = self.menu.menu().items();
        let mute = items[3].clone();
        self.menu.choose(&items[1]);
        say("a disabled item cannot be chosen", *self.told.chosen.borrow() == [1] && self.menu.popover().is_visible());
        Self::key(&self.menu, gdk::Key::Escape);
        let (this, watched) = (Rc::clone(self), Rc::clone(self));
        when(move || !watched.menu.popover().is_visible(), move || this.step_escaped(&mute));
    }

    fn step_escaped(self: &Rc<Self>, mute: &MenuItem) {
        let closed = !self.menu.popover().is_visible() && *self.told.chosen.borrow() == [1];
        say("Esc closes the menu without choosing", closed);
        let role = mute.accessible_role() == gtk4::AccessibleRole::MenuItemCheckbox;
        say("a check item is a checkbox menu item for screen readers", role);
        self.menu.popup_at(4.0, 4.0);
        let (this, watched) = (Rc::clone(self), Rc::clone(self));
        when(move || watched.laid_out(), move || this.step_hover());
    }

    fn step_hover(self: &Rc<Self>) {
        let items = self.menu.menu().items();
        let (open, quit, more) = (items[0].clone(), items[1].clone(), items[2].clone());
        self.motion("enter", Some(open.upcast_ref()));
        say("the pointer over an item selects it", self.selected_is(&open));
        self.motion("motion", Some(quit.upcast_ref()));
        say("a disabled item under the pointer selects nothing", self.menu.selected().is_none());
        self.motion("motion", Some(more.upcast_ref()));
        self.motion("leave", None);
        let this = Rc::clone(self);
        glib::timeout_add_local_once(traymenu::SUBMENU_DELAY * 2, move || this.step_left_early(&more));
    }

    fn step_left_early(self: &Rc<Self>, more: &MenuItem) {
        let dropped = more.submenu().is_none() && self.menu.selected().is_none();
        say("leaving before the delay opens no submenu and drops the selection", dropped);
        self.motion("motion", Some(more.upcast_ref()));
        let (this, watched, more) = (Rc::clone(self), more.clone(), more.clone());
        when(move || watched.submenu().is_some_and(|s| s.popover().is_visible()), move || this.step_rested(&more));
    }

    fn step_rested(self: &Rc<Self>, more: &MenuItem) {
        say("resting on an item with a submenu opens it after GTK 3's delay", more.submenu().is_some());
        self.motion("leave", None);
        say("leaving keeps an open submenu's item selected", self.selected_is(more));
        let separator = self.menu.menu().lines().into_iter().find(ObjectExt::is::<gtk4::Separator>);
        self.motion("enter", separator.as_ref());
        let (this, watched) = (Rc::clone(self), more.clone());
        when(move || watched.submenu().is_none(), move || this.step_separator());
    }

    fn step_separator(&self) {
        say("moving onto a separator closes the submenu and selects nothing", self.menu.selected().is_none());
        self.menu.popover().popdown();
        self.main.quit();
    }
}

fn main() -> ExitCode {
    if gtk4::init().is_err() {
        return ExitCode::FAILURE;
    }
    let window = gtk4::Window::builder().title("tray menu").default_width(400).default_height(300).build();
    let parent = gtk4::Box::builder()
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Start)
        .width_request(16)
        .height_request(16)
        .build();
    window.set_child(Some(&parent));
    traymenu::install_css(&WidgetExt::display(&window));
    window.present();
    let told = Rc::new(Told::default());
    let (chosen, opened, closed) = (Rc::clone(&told), Rc::clone(&told), Rc::clone(&told));
    let hooks = Hooks {
        chosen: Box::new(move |id| chosen.chosen.borrow_mut().push(id)),
        opened: Box::new(move |id| opened.opened.borrow_mut().push(id)),
        closed: Box::new(move |id| closed.closed.borrow_mut().push(id)),
    };
    let menu = TrayMenu::new(&layout(), Rc::new(hooks));
    menu.popover().set_parent(&parent);
    let scenario = Rc::new(Scenario { menu, told, main: glib::MainLoop::new(None, false) });
    let (mapped, popup) = (parent.clone(), Rc::clone(&scenario));
    when(move || mapped.is_mapped(), move || popup.menu.popup_at(4.0, 4.0));
    let (mapped, shown, ready) = (parent.clone(), Rc::clone(&scenario), Rc::clone(&scenario));
    when(move || mapped.is_mapped() && ready.laid_out(), move || shown.step_shown());
    let main = scenario.main.clone();
    glib::timeout_add_local_once(GIVE_UP, move || main.quit());
    scenario.main.run();
    ExitCode::SUCCESS
}
