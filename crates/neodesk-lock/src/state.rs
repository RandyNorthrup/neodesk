//! Pure state machine governing `neodesk-lock` authentication flow, border ring styling and status text.

use crate::fprint::{FprintEvent, T2_SEP_LOCKED_MESSAGE};

/// Visual border ring state around the frosted-glass password field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingState {
    /// Standard theme accent border.
    Normal,
    /// PAM authentication is currently checking in the background.
    Checking,
    /// Caps Lock is active (warn colour).
    CapsLock,
    /// Last password or fingerprint attempt failed (bad/error colour).
    Failed,
}

/// Inputs handled by [`LockState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockEvent {
    /// User pressed Enter with password text.
    SubmitPassword(String),
    /// Background PAM check finished.
    PamFinished(Result<(), String>),
    /// User edited the password field (clears transient error styling).
    InputChanged,
    /// Keyboard Caps Lock modifier changed.
    CapsLockChanged(bool),
    /// Fingerprint reader event.
    Fprint(FprintEvent),
}

/// Side-effect actions requested by [`LockState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockEffect {
    /// Launch PAM verification on a worker thread with this password.
    VerifyPassword(String),
    /// Clear the password entry text.
    ClearInput,
    /// Stop `fprintd` and unlock the Wayland session immediately.
    Unlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthPhase {
    Ready,
    Checking,
    Failed,
    Unlocked,
}

/// Pure lock-screen presentation & authentication state machine.
#[derive(Debug, Clone)]
pub struct LockState {
    phase: AuthPhase,
    caps_lock: bool,
    fprint_ready: bool,
    t2_sep_locked: bool,
    feedback: String,
}

impl LockState {
    /// Initialise a locked session state.
    #[must_use]
    pub const fn new(t2_sep_locked: bool) -> Self {
        Self { phase: AuthPhase::Ready, caps_lock: false, fprint_ready: false, t2_sep_locked, feedback: String::new() }
    }

    /// Whether authentication is currently in progress.
    #[must_use]
    pub fn is_checking(&self) -> bool {
        self.phase == AuthPhase::Checking
    }

    /// Whether unlock has been granted.
    #[must_use]
    pub fn is_unlocked(&self) -> bool {
        self.phase == AuthPhase::Unlocked
    }

    /// Placeholder text inside the password pill.
    #[must_use]
    pub const fn placeholder(&self) -> &'static str {
        if matches!(self.phase, AuthPhase::Checking) {
            "Checking…"
        } else if self.fprint_ready && !self.t2_sep_locked {
            "Touch ID or password"
        } else {
            "Password"
        }
    }

    /// Visual border ring state around the input field.
    #[must_use]
    pub const fn ring_state(&self) -> RingState {
        match self.phase {
            AuthPhase::Checking => RingState::Checking,
            AuthPhase::Failed => RingState::Failed,
            AuthPhase::Ready | AuthPhase::Unlocked => {
                if self.caps_lock {
                    RingState::CapsLock
                } else {
                    RingState::Normal
                }
            }
        }
    }

    /// Plain-text status or error message rendered beneath the input pill.
    #[must_use]
    pub fn status_text(&self) -> String {
        if !self.feedback.is_empty() {
            return self.feedback.clone();
        }
        if self.caps_lock {
            return "Caps Lock is on".to_owned();
        }
        if self.t2_sep_locked {
            return T2_SEP_LOCKED_MESSAGE.to_owned();
        }
        String::new()
    }

    /// Process one [`LockEvent`] and return any [`LockEffect`]s to run.
    pub fn handle(&mut self, event: LockEvent) -> Vec<LockEffect> {
        if self.phase == AuthPhase::Unlocked {
            return Vec::new();
        }
        match event {
            LockEvent::SubmitPassword(password) => {
                if self.phase == AuthPhase::Checking || password.is_empty() {
                    return Vec::new();
                }
                self.phase = AuthPhase::Checking;
                self.feedback.clear();
                vec![LockEffect::VerifyPassword(password)]
            }
            LockEvent::PamFinished(Ok(())) | LockEvent::Fprint(FprintEvent::Matched) => {
                self.phase = AuthPhase::Unlocked;
                self.feedback.clear();
                vec![LockEffect::ClearInput, LockEffect::Unlock]
            }
            LockEvent::PamFinished(Err(msg)) => {
                self.phase = AuthPhase::Failed;
                self.feedback = if msg.trim().is_empty() { "Wrong password".to_owned() } else { msg };
                vec![LockEffect::ClearInput]
            }
            LockEvent::InputChanged => {
                if self.phase == AuthPhase::Failed {
                    self.phase = AuthPhase::Ready;
                    self.feedback.clear();
                }
                Vec::new()
            }
            LockEvent::CapsLockChanged(on) => {
                self.caps_lock = on;
                Vec::new()
            }
            LockEvent::Fprint(FprintEvent::Ready) => {
                self.fprint_ready = true;
                Vec::new()
            }
            LockEvent::Fprint(FprintEvent::Hint(msg)) => {
                self.phase = AuthPhase::Failed;
                self.feedback = msg;
                Vec::new()
            }
            LockEvent::Fprint(FprintEvent::Unavailable(reason)) => {
                self.fprint_ready = false;
                if let Some(msg) = reason {
                    self.feedback = msg;
                }
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_submit_prevents_concurrent_checks_and_unlocks_on_success() {
        let mut state = LockState::new(false);
        assert_eq!(state.placeholder(), "Password");
        assert_eq!(state.handle(LockEvent::SubmitPassword(String::new())), []);

        assert_eq!(
            state.handle(LockEvent::SubmitPassword("secret".to_owned())),
            vec![LockEffect::VerifyPassword("secret".to_owned())]
        );
        assert!(state.is_checking());
        assert_eq!(state.ring_state(), RingState::Checking);
        // Second submit while checking is ignored.
        assert_eq!(state.handle(LockEvent::SubmitPassword("other".to_owned())), []);

        assert_eq!(state.handle(LockEvent::PamFinished(Ok(()))), vec![LockEffect::ClearInput, LockEffect::Unlock]);
        assert!(state.is_unlocked());
    }

    #[test]
    fn failed_pam_shows_error_and_typing_resets_ring() {
        let mut state = LockState::new(false);
        state.handle(LockEvent::SubmitPassword("wrong".to_owned()));
        assert_eq!(
            state.handle(LockEvent::PamFinished(Err("Authentication failure".to_owned()))),
            vec![LockEffect::ClearInput]
        );
        assert_eq!(state.ring_state(), RingState::Failed);
        assert_eq!(state.status_text(), "Authentication failure");

        state.handle(LockEvent::InputChanged);
        assert_eq!(state.ring_state(), RingState::Normal);
        assert_eq!(state.status_text(), "");
    }

    #[test]
    fn touch_id_match_unlocks_even_without_password_and_respects_t2_sep_lock() {
        let mut state = LockState::new(true);
        state.handle(LockEvent::Fprint(FprintEvent::Ready));
        assert_eq!(state.placeholder(), "Password");
        assert_eq!(state.status_text(), T2_SEP_LOCKED_MESSAGE);

        let mut unlocked_t2 = LockState::new(false);
        unlocked_t2.handle(LockEvent::Fprint(FprintEvent::Ready));
        assert_eq!(unlocked_t2.placeholder(), "Touch ID or password");
        assert_eq!(
            unlocked_t2.handle(LockEvent::Fprint(FprintEvent::Matched)),
            vec![LockEffect::ClearInput, LockEffect::Unlock]
        );
        assert!(unlocked_t2.is_unlocked());
    }

    #[test]
    fn caps_lock_shows_warning_ring_and_label() {
        let mut state = LockState::new(false);
        state.handle(LockEvent::CapsLockChanged(true));
        assert_eq!(state.ring_state(), RingState::CapsLock);
        assert_eq!(state.status_text(), "Caps Lock is on");
        state.handle(LockEvent::CapsLockChanged(false));
        assert_eq!(state.ring_state(), RingState::Normal);
        assert_eq!(state.status_text(), "");
    }
}
