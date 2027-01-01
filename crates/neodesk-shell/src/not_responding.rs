// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! An app that hangs when it is asked to close: the user decides whether to wait for it or to end it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::rc::Rc;

use neodesk_core::compositor::Window;
use neodesk_core::compositor::neodesk::{Event, Request};
use neodesk_core::desktop_entries::WindowApp;
use neodesk_services::compositor::NeoDeskClient;

use crate::apps::Apps;
use crate::session_end::SessionEnd;
use crate::switcher::model;
use crate::ui::prompt::{Prompt, Question};

/// The longest window title in a question, in characters.
const TITLE_CHARS: usize = 60;

/// A question that waits for its answer, and the process it is about.
struct Asked {
    pid: Option<u32>,
    question: Rc<Question>,
}

/// What the user knows the program of `window` as: the app's name, or the window's title if no installed app has it
/// (its class is an internal name such as `python3`).
pub(crate) fn name_of<S: BuildHasher>(window: &Window, apps: &HashMap<String, WindowApp, S>) -> String {
    let app = model::lookup(apps, window);
    let title = window.title.trim();
    if !app.id.is_empty() || title.is_empty() {
        return app.name;
    }
    if title.chars().count() <= TITLE_CHARS {
        return title.to_owned();
    }
    let start: String = title.chars().take(TITLE_CHARS - 1).collect();
    format!("{}\u{2026}", start.trim_end())
}

/// Ask with `prompt` about every app that `comp` says hangs. The question goes away when the app runs again or ends.
/// While the session ends, the list of `session_end` says it.
pub fn follow(comp: &NeoDeskClient, prompt: &Prompt, apps: &Apps, session_end: &SessionEnd) {
    let (backend, prompt, apps, session_end) =
        (comp.backend().clone(), prompt.clone(), apps.clone(), session_end.clone());
    let open: Rc<RefCell<HashMap<String, Asked>>> = Rc::default();
    comp.listen(Rc::new(move |event| match event {
        Event::WindowNotResponding { window } => {
            let asked = |a: &Asked| window.pid.is_some() && a.pid == window.pid; // one question for all of its windows
            let known = open.borrow().contains_key(&window.address) || open.borrow().values().any(asked);
            if known || session_end.is_under_way() {
                return;
            }
            let name = name_of(&window.clone().into(), &apps.current().by_window_class);
            let (backend, answered, address) = (backend.clone(), Rc::downgrade(&open), window.address.clone());
            let question = Rc::new(Question {
                title: format!("\u{201c}{name}\u{201d} is not responding"),
                message: "You can wait for it, or close it now. What is not saved in it will be lost.".to_owned(),
                fields: Vec::new(),
                confirm_label: "Close Now".to_owned(),
                cancel_label: "Wait".to_owned(),
                danger: true,
                remember_label: None,
                on_answer: Box::new(move |answer| {
                    if let Some(open) = answered.upgrade() {
                        open.borrow_mut().remove(&address);
                    }
                    if answer.is_some()
                        && let Err(err) = backend.send(&Request::EndProgram { address: address.clone() })
                    {
                        glib::g_warning!("neodesk-shell", "could not end the program of window {address}: {err}");
                    }
                }),
            });
            let asked = Asked { pid: window.pid, question: Rc::clone(&question) };
            open.borrow_mut().insert(window.address.clone(), asked);
            prompt.ask(question);
        }
        Event::WindowResponding { address } | Event::WindowClosed { address } => {
            let asked = open.borrow_mut().remove(address);
            if let Some(Asked { question, .. }) = asked {
                prompt.withdraw(&question);
            }
        }
        _ => {}
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(class: &str, title: &str) -> Window {
        Window {
            address: "0x1".to_owned(),
            stable_id: String::new(),
            wm_class: class.to_owned(),
            initial_class: class.to_owned(),
            title: title.to_owned(),
            workspace: "1".to_owned(),
            blocked: false,
        }
    }

    #[test]
    fn a_program_is_called_what_the_user_knows_it_as() {
        let installed = WindowApp { id: "org.gimp.GIMP.desktop".to_owned(), name: "GIMP".to_owned(), icon: None };
        let apps = HashMap::from([("gimp".to_owned(), installed)]);
        assert_eq!(name_of(&window("Gimp", "photo.png"), &apps), "GIMP");
        assert_eq!(name_of(&window("python3", "Photo sorter"), &apps), "Photo sorter");
        assert_eq!(name_of(&window("python3", " "), &apps), "python3");
        let long = name_of(&window("python3", &"word ".repeat(40)), &apps);
        assert!(long.ends_with("word\u{2026}") && long.chars().count() <= TITLE_CHARS, "{long}");
    }
}
