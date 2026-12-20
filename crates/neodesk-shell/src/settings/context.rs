// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What Settings pages share: where files are, config access, and hooks to tell running surfaces about changes
//! (`neodesk.settings.context`).
//!
//! It lives on Settings' thread; what it tells the running surfaces goes to GTK's thread as [`Effect`]s.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures_channel::mpsc::UnboundedSender;
use neodesk_core::config::{self, AppearanceConfig, Config, Value as ConfigValue};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model::Theme;

use super::controls::{Get, Res, Set, SettingError};
use super::view::{Answer, Effect, QuestionId, QuestionView};

/// Sends effects to GTK's thread from any thread (a theme applied in the background reports through it).
#[derive(Clone)]
pub struct Outbox(UnboundedSender<Effect>);

impl Outbox {
    /// Send to `effects`.
    #[must_use]
    pub fn new(effects: UnboundedSender<Effect>) -> Self {
        Self(effects)
    }

    /// Send `effect` (dropped when GTK's thread has gone: the process is ending).
    pub fn send(&self, effect: Effect) {
        let _ = self.0.unbounded_send(effect);
    }

    /// Show `message` on the open Settings page.
    pub fn notify(&self, message: &str) {
        self.send(Effect::Notify(message.to_owned()));
    }
}

/// What to do with a prompt's answer (None: dismissed).
pub type OnAnswer = Box<dyn FnOnce(Option<Answer>)>;

/// The running desktop as Settings sees it.
pub struct Desktop {
    /// Where NeoDesk's files are.
    pub dirs: XdgDirs,
    out: Outbox,
    questions: RefCell<HashMap<QuestionId, OnAnswer>>,
    next_question: Cell<QuestionId>,
}

impl Desktop {
    /// The desktop of `dirs`, telling GTK's thread through `out`.
    #[must_use]
    pub fn new(dirs: XdgDirs, out: Outbox) -> Rc<Self> {
        Rc::new(Self { dirs, out, questions: RefCell::new(HashMap::new()), next_question: Cell::new(1) })
    }

    /// Where effects go (for work done on another thread).
    #[must_use]
    pub fn outbox(&self) -> Outbox {
        self.out.clone()
    }

    /// Show `message` on the open Settings page (results of operations that finish later).
    pub fn notify(&self, message: &str) {
        self.out.notify(message);
    }

    /// System state changed (a network appeared, a device connected): re-read the open page.
    pub fn changed(&self) {
        self.out.send(Effect::Changed);
    }

    /// Restyle NeoDesk's surfaces in `theme` with the glass `look`.
    pub fn restyle(&self, theme: Theme, look: AppearanceConfig) {
        self.out.send(Effect::Restyle(Box::new(theme), Box::new(look)));
    }

    /// The current config (read fresh: another program may have changed it).
    ///
    /// # Errors
    /// The file is not valid.
    pub fn load(&self) -> Res<Config> {
        config::load(&self.dirs.config_file()).map_err(|err| SettingError(err.to_string()))
    }

    /// Change one config value, save it, and tell the running surfaces.
    ///
    /// # Errors
    /// The value is not valid, or the file is not valid or cannot be written.
    pub fn set_config(&self, section: &str, key: &str, value: &ConfigValue) -> Res<()> {
        let changed = self.load()?.with_value(section, key, value).map_err(|err| SettingError(err.to_string()))?;
        let path = self.dirs.config_file();
        config::write(&changed, &path).map_err(|err| {
            SettingError(format!("{}: cannot write config: {}", path.display(), config::strerror(&err)))
        })?;
        self.out.send(Effect::ConfigSaved(Box::new(changed)));
        Ok(())
    }

    /// A function returning the current value of section.key.
    pub fn getter(self: &Rc<Self>, section: &'static str, key: &'static str) -> Get<ConfigValue> {
        let desktop = Rc::clone(self);
        Rc::new(move || {
            desktop.load()?.get(section, key).ok_or_else(|| SettingError(format!("no setting {section}.{key}")))
        })
    }

    /// A function saving a new value of section.key.
    pub fn setter(self: &Rc<Self>, section: &'static str, key: &'static str) -> Set<ConfigValue> {
        let desktop = Rc::clone(self);
        Rc::new(move |value| desktop.set_config(section, key, &value))
    }

    /// A function saving a new boolean section.key (a switch).
    pub fn bool_setter(self: &Rc<Self>, section: &'static str, key: &'static str) -> Set<bool> {
        let desktop = Rc::clone(self);
        Rc::new(move |value| desktop.set_config(section, key, &ConfigValue::Bool(value)))
    }

    /// A function saving a new text section.key (a menu).
    pub fn text_setter(self: &Rc<Self>, section: &'static str, key: &'static str) -> Set<String> {
        let desktop = Rc::clone(self);
        Rc::new(move |value| desktop.set_config(section, key, &ConfigValue::Str(value)))
    }

    /// Show `question`; `on_answer` gets the answer (None: dismissed). Returns its number, for [`Self::withdraw`].
    pub fn ask(&self, question: QuestionView, on_answer: OnAnswer) -> QuestionId {
        let id = self.next_question.get();
        self.next_question.set(id + 1);
        self.questions.borrow_mut().insert(id, on_answer);
        self.out.send(Effect::Ask(id, question));
        id
    }

    /// Drop the question `id` without answering (the asker gave up).
    pub fn withdraw(&self, id: QuestionId) {
        if self.questions.borrow_mut().remove(&id).is_some() {
            self.out.send(Effect::Withdraw(id));
        }
    }

    /// The user answered the question `id` (a question withdrawn meanwhile is not answered).
    pub fn answered(&self, id: QuestionId, answer: Option<Answer>) {
        let on_answer = self.questions.borrow_mut().remove(&id);
        if let Some(on_answer) = on_answer {
            on_answer(answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_config_that_cannot_be_written_is_a_setting_error_and_nothing_is_told() {
        let home = tempfile::tempdir().unwrap();
        let environ: HashMap<String, String> =
            [("HOME".to_owned(), home.path().display().to_string())].into_iter().collect();
        let dirs = neodesk_core::paths::resolve_from(&environ).unwrap();
        let (effects, mut received) = futures_channel::mpsc::unbounded();
        let desktop = Desktop::new(dirs.clone(), Outbox::new(effects));
        desktop.load().unwrap(); // writes the documented defaults
        let folder = dirs.config_file().parent().unwrap().to_path_buf();
        let before = std::fs::read_to_string(dirs.config_file()).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = desktop.set_config("dock", "magnify", &ConfigValue::Bool(false));
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let message = refused.unwrap_err().0;
        assert!(message.ends_with("config.toml: cannot write config: Permission denied"), "{message}");
        assert_eq!(std::fs::read_to_string(dirs.config_file()).unwrap(), before, "nothing changed");
        assert!(received.try_recv().is_err(), "the running surfaces were told nothing");
    }
}
