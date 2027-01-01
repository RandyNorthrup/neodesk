// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a person reads when their sign-in is refused: one wording for the sign-in screen, the lock screen and the
//! password dialog.
//!
//! PAM has no text for a wrong password ("Permission denied" is its name for the code), and what its modules say comes
//! in pieces while they work: that the account is locked, for how long, that the screen time is over. [`Conversation`]
//! collects the pieces, [`Conversation::refusal`] makes a sentence of them.

/// How `pam_faillock` starts when it refuses an account after too many failed attempts.
const LOCKED_OUT: &str = "The account is locked due to ";
/// Around the minutes that `pam_faillock` adds, if the account unlocks itself.
const MINUTES_LEFT: (&str, &str) = ("(", " left to unlock)");

/// What was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The proof of who it is: the password, the PIN or the finger.
    Proof,
    /// The account: the proof was right, but the account may not sign in (now).
    Account,
    /// Nothing: PAM could not find out.
    Nothing,
}

/// What the person signed in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    /// The password; the account has no PIN.
    Password,
    /// The PIN or the password: one field takes both.
    PinOrPassword,
    /// A finger on the reader.
    Finger,
    /// Nothing, as the guest account without a PIN.
    Nothing,
}

impl Proof {
    /// What a field that was sent says about it.
    #[must_use]
    pub const fn typed(has_pin: bool) -> Self {
        if has_pin { Self::PinOrPassword } else { Self::Password }
    }

    const fn refused(self) -> &'static str {
        match self {
            Self::Password => "Wrong password. Try again.",
            Self::PinOrPassword => "Wrong PIN or password. Try again.",
            Self::Finger => "Fingerprint not recognized. Try again, or type your password.",
            Self::Nothing => ACCOUNT_REFUSED,
        }
    }
}

const ACCOUNT_REFUSED: &str = "This account can't sign in right now.";
const NOT_CHECKED: &str = "The password could not be checked. Try again.";

/// What the PAM modules said while they checked one sign-in.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    said: Vec<String>,
    asked: bool,
}

impl Conversation {
    /// A module said `text` (`PAM_TEXT_INFO` or `PAM_ERROR_MSG`).
    pub fn said(&mut self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.said.push(text.to_owned());
        }
    }

    /// A module asked for the password.
    pub const fn asked(&mut self) {
        self.asked = true;
    }

    /// Whether a module asked for the password.
    #[must_use]
    pub const fn was_asked(&self) -> bool {
        self.asked
    }

    /// The sentence for an account that is locked after too many failed attempts, as soon as a module said so.
    #[must_use]
    pub fn locked_out(&self) -> Option<String> {
        self.said.iter().find(|text| text.starts_with(LOCKED_OUT))?;
        let (before, after) = MINUTES_LEFT;
        let left = self.said.iter().find_map(|text| text.strip_prefix(before)?.strip_suffix(after));
        Some(left.map_or_else(
            || "Too many failed attempts. This account stays locked until an administrator unlocks it.".to_owned(),
            |left| format!("Too many failed attempts. Try again in {left}."),
        ))
    }

    /// Why the sign-in was refused.
    #[must_use]
    pub fn refusal(&self, refused: Refused, proof: Proof) -> String {
        if let Some(locked) = self.locked_out() {
            return locked;
        }
        match refused {
            // Asked for the password, the modules talk about the fingerprint reader next, not about the refusal.
            Refused::Proof if self.asked => proof.refused().to_owned(),
            // One that refuses before says why (`pam_nologin`).
            Refused::Proof => self.said.last().cloned().unwrap_or_else(|| {
                let unread = matches!(proof, Proof::Password | Proof::PinOrPassword);
                if unread { NOT_CHECKED } else { proof.refused() }.to_owned()
            }),
            Refused::Account => self.said.last().cloned().unwrap_or_else(|| ACCOUNT_REFUSED.to_owned()),
            Refused::Nothing => NOT_CHECKED.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation(before: &[&str], after: &[&str]) -> Conversation {
        let mut talk = Conversation::default();
        before.iter().for_each(|text| talk.said(text));
        talk.asked();
        after.iter().for_each(|text| talk.said(text));
        talk
    }

    #[test]
    fn a_wrong_password_is_called_one() {
        let talk = conversation(&[], &[]);
        assert_eq!(talk.refusal(Refused::Proof, Proof::Password), "Wrong password. Try again.");
        assert_eq!(talk.refusal(Refused::Proof, Proof::typed(true)), "Wrong PIN or password. Try again.");
        // The reader gets its turn after a wrong password; that is not why it was refused.
        let talk = conversation(&[], &["Place your finger on the fingerprint reader", "Verification timed out"]);
        assert_eq!(talk.refusal(Refused::Proof, Proof::Password), "Wrong password. Try again.");
        assert!(talk.refusal(Refused::Proof, Proof::Finger).starts_with("Fingerprint not recognized."));
    }

    #[test]
    fn a_locked_account_says_for_how_long() {
        for (left, sentence) in [
            (Some("(10 minutes left to unlock)"), "Too many failed attempts. Try again in 10 minutes."),
            (Some("(1 minute left to unlock)"), "Too many failed attempts. Try again in 1 minute."),
            (None, "Too many failed attempts. This account stays locked until an administrator unlocks it."),
        ] {
            let mut said = vec!["The account is locked due to 3 failed logins."];
            said.extend(left);
            let talk = conversation(&said, &[]);
            assert_eq!(talk.locked_out().as_deref(), Some(sentence));
            // Even the right password is refused then, so nothing may call it wrong.
            assert_eq!(talk.refusal(Refused::Proof, Proof::Password), sentence);
        }
        assert_eq!(conversation(&["Place your finger on the fingerprint reader"], &[]).locked_out(), None);
    }

    #[test]
    fn a_refused_account_gives_its_reason() {
        let talk = conversation(&[], &["Your password will expire in 3 days.", "Daily screen time is used up"]);
        assert_eq!(talk.refusal(Refused::Account, Proof::Password), "Daily screen time is used up");
        let silent = conversation(&[], &[]);
        assert_eq!(silent.refusal(Refused::Account, Proof::Password), "This account can't sign in right now.");
        assert_eq!(silent.refusal(Refused::Proof, Proof::Nothing), "This account can't sign in right now.");
    }

    #[test]
    fn a_refusal_before_the_password_gives_its_reason() {
        let mut talk = Conversation::default();
        talk.said("  The PC is being updated.\n");
        talk.said("  ");
        assert_eq!(talk.refusal(Refused::Proof, Proof::Password), "The PC is being updated.");
        // Without a reason it is not the password, which nobody asked for.
        let silent = Conversation::default();
        assert_eq!(silent.refusal(Refused::Proof, Proof::Password), NOT_CHECKED);
        assert_eq!(silent.refusal(Refused::Proof, Proof::Nothing), ACCOUNT_REFUSED);
    }

    #[test]
    fn a_check_that_failed_does_not_blame_the_password() {
        let talk = conversation(&[], &[]);
        assert_eq!(talk.refusal(Refused::Nothing, Proof::Password), NOT_CHECKED);
    }
}
