// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Safe Rust wrapper around Linux-PAM (`libpam.so`) for lock-screen and greeter authentication.
//!
//! Drives a single non-interactive PAM password verification (`pam_start` → `pam_authenticate` → `pam_setcred`
//! → `pam_end`), makes a sentence of what the modules say when they refuse (such as `pam_faillock`, [`refusal`]),
//! and zeroes sensitive password buffers on completion.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

pub mod keyring_control;
pub mod keyring_seal;
pub mod pin;
pub mod refusal;

use refusal::{Conversation, Proof, Refused};

/// Preferred PAM service name installed by NeoDesk (`/etc/pam.d/neodesk-lock`).
pub const DEFAULT_SERVICE: &str = "neodesk-lock";
/// Standard Linux PAM service used if `/etc/pam.d/neodesk-lock` is not installed yet.
pub const FALLBACK_SERVICE: &str = "login";

const PAM_SUCCESS: c_int = 0;
const PAM_PERM_DENIED: c_int = 6;
const PAM_AUTH_ERR: c_int = 7;
const PAM_CRED_INSUFFICIENT: c_int = 8;
const PAM_USER_UNKNOWN: c_int = 10;
const PAM_MAXTRIES: c_int = 11;
const PAM_CONV_ERR: c_int = 19;
const PAM_IGNORE: c_int = 25;
const PAM_AUTHTOK: c_int = 6;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_REFRESH_CRED: c_int = 0x0010;
const PAM_UPDATE_AUTHTOK: c_int = 0x2000;
const PAM_SILENT: c_int = 0x8000;

/// Opaque Linux-PAM transaction handle (`pam_handle_t`).
#[repr(C)]
pub struct PamHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type PamConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conv: PamConvFn,
    appdata_ptr: *mut c_void,
}

unsafe extern "C" {
    fn pam_start_confdir(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const PamConv,
        confdir: *const c_char,
        pamh: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_setcred(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut PamHandle, pam_status: c_int) -> c_int;
    fn pam_get_user(pamh: *mut PamHandle, user: *mut *const c_char, prompt: *const c_char) -> c_int;
    fn pam_get_authtok(pamh: *mut PamHandle, item: c_int, authtok: *mut *const c_char, prompt: *const c_char) -> c_int;
    fn pam_get_item(pamh: *const PamHandle, item_type: c_int, item: *mut *const c_void) -> c_int;
    fn pam_set_item(pamh: *mut PamHandle, item_type: c_int, item: *const c_void) -> c_int;
}

/// Failure returned when PAM authentication does not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PamError {
    /// Why it was refused, as the lock screen shows it ([`Conversation::refusal`]).
    pub message: String,
    /// Raw Linux-PAM return code.
    pub code: i32,
}

impl std::fmt::Display for PamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PamError {}

struct ConvState {
    password: Vec<u8>,
    talk: Conversation,
}

impl Drop for ConvState {
    fn drop(&mut self) {
        for byte in &mut self.password {
            // SAFETY: Volatile write prevents dead-store elimination of the secret bytes.
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}

unsafe extern "C" fn pam_conversation(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PAM_CONV_ERR;
    }
    let Ok(count) = usize::try_from(num_msg) else { return PAM_CONV_ERR };
    // SAFETY: Caller passes pointer to a live `ConvState` for the duration of the PAM call.
    let state = unsafe { &mut *appdata_ptr.cast::<ConvState>() };
    // SAFETY: Linux-PAM requires `resp` to be allocated with `calloc`/`malloc` so PAM can `free()` it.
    let responses = unsafe { libc::calloc(count, size_of::<PamResponse>()).cast::<PamResponse>() };
    if responses.is_null() {
        return PAM_CONV_ERR;
    }

    for i in 0..count {
        // SAFETY: `msg` points to an array of `count` valid `*const PamMessage` pointers per PAM contract.
        let message_ptr = unsafe { *msg.add(i) };
        if message_ptr.is_null() {
            continue;
        }
        // SAFETY: Non-null PAM message pointer.
        let message = unsafe { &*message_ptr };
        let text = if message.msg.is_null() {
            String::new()
        } else {
            // SAFETY: PAM guarantees NUL-terminated C string when `msg` is non-null.
            unsafe { CStr::from_ptr(message.msg) }.to_string_lossy().into_owned()
        };
        match message.msg_style {
            PAM_PROMPT_ECHO_OFF => {
                state.talk.asked();
                // SAFETY: `state.password` is NUL-terminated; `strdup` allocates with libc `malloc` for PAM to free.
                let dup = unsafe { libc::strdup(state.password.as_ptr().cast::<c_char>()) };
                if dup.is_null() {
                    // SAFETY: Free any responses allocated before failing.
                    unsafe {
                        for j in 0..i {
                            libc::free((*responses.add(j)).resp.cast::<c_void>());
                        }
                        libc::free(responses.cast::<c_void>());
                    }
                    return PAM_CONV_ERR;
                }
                // SAFETY: `i < count` within the calloc'd array.
                unsafe { (*responses.add(i)).resp = dup };
            }
            PAM_PROMPT_ECHO_ON => {
                // Empty response for unexpected echo-on prompts.
                let dup = unsafe { libc::strdup(c"".as_ptr()) };
                unsafe { (*responses.add(i)).resp = dup };
            }
            PAM_ERROR_MSG | PAM_TEXT_INFO => state.talk.said(&text),
            _ => {}
        }
    }

    // SAFETY: `resp` is non-null and receives ownership of the allocated response array.
    unsafe { *resp = responses };
    PAM_SUCCESS
}

/// Choose the PAM service name: [`DEFAULT_SERVICE`] if `/etc/pam.d/neodesk-lock` exists, otherwise [`FALLBACK_SERVICE`].
#[must_use]
pub fn resolve_service() -> &'static str {
    if Path::new("/etc/pam.d").join(DEFAULT_SERVICE).is_file() { DEFAULT_SERVICE } else { FALLBACK_SERVICE }
}

/// Strictly verify `username`'s Linux account password against `/etc/shadow` via `pam_unix.so`
/// (rejecting PINs and biometrics). Used by `neodesk-helper keyring-seal` before sealing credentials.
///
/// # Errors
/// Returns [`PamError`] when `/etc/pam.d/neodesk-passwd-check` is missing or `pam_unix.so` rejects `password`.
pub fn verify_unix_password(username: &str, password: &str) -> Result<(), PamError> {
    let svc = keyring_control::PASSWD_CHECK_SERVICE;
    if !Path::new("/etc/pam.d").join(svc).is_file() {
        return Err(PamError { message: format!("PAM service /etc/pam.d/{svc} is not installed"), code: PAM_CONV_ERR });
    }
    authenticate(svc, username, password, Proof::Password)
}

/// Runs `check` with the C library's messages in English on this thread, whatever the language of the session is:
/// [`Conversation`] reads what the modules say, and they translate it.
fn in_english<T>(check: impl FnOnce() -> T) -> T {
    // SAFETY: a valid category mask and name; there is no locale to build on.
    let english = unsafe { libc::newlocale(libc::LC_MESSAGES_MASK, c"C".as_ptr(), ptr::null_mut()) };
    if english.is_null() {
        return check();
    }
    // SAFETY: `english` is a locale of `newlocale`.
    let before = unsafe { libc::uselocale(english) };
    let outcome = check();
    // SAFETY: `before` is what this thread used; `english` is not in use after that.
    unsafe {
        libc::uselocale(before);
        libc::freelocale(english);
    }
    outcome
}

/// Whether `code` of `pam_authenticate` says that the password was refused, or that it could not be checked.
const fn refused_by(code: c_int) -> Refused {
    match code {
        PAM_PERM_DENIED | PAM_AUTH_ERR | PAM_CRED_INSUFFICIENT | PAM_USER_UNKNOWN | PAM_MAXTRIES => Refused::Proof,
        _ => Refused::Nothing,
    }
}

/// Authenticate `username` with `password` against Linux-PAM `service`. `proof` is what the field takes, for the
/// message of a refusal.
///
/// # Errors
/// Returns [`PamError`] when input contains NUL bytes, PAM cannot start, or authentication fails.
pub fn authenticate(service: &str, username: &str, password: &str, proof: Proof) -> Result<(), PamError> {
    authenticate_with(None, service, username, password, proof)
}

/// [`authenticate`] with the service files of `folder` in place of the system's.
fn authenticate_with(
    folder: Option<&CStr>,
    service: &str,
    username: &str,
    password: &str,
    proof: Proof,
) -> Result<(), PamError> {
    if username.is_empty() {
        return Err(PamError { message: "Empty username".to_owned(), code: PAM_CONV_ERR });
    }
    let c_service = CString::new(service)
        .map_err(|_| PamError { message: "Invalid PAM service".to_owned(), code: PAM_CONV_ERR })?;
    let c_user =
        CString::new(username).map_err(|_| PamError { message: "Invalid username".to_owned(), code: PAM_CONV_ERR })?;
    let c_password =
        CString::new(password).map_err(|_| PamError { message: "Invalid password".to_owned(), code: PAM_CONV_ERR })?;

    let mut state = ConvState { password: c_password.into_bytes_with_nul(), talk: Conversation::default() };
    let conv = PamConv { conv: pam_conversation, appdata_ptr: (&raw mut state).cast::<c_void>() };
    let mut handle: *mut PamHandle = ptr::null_mut();

    let folder = folder.map_or(ptr::null(), CStr::as_ptr);
    // SAFETY: All pointers are valid for the duration of the call; without a folder it is `pam_start`.
    let start_rc =
        unsafe { pam_start_confdir(c_service.as_ptr(), c_user.as_ptr(), &raw const conv, folder, &raw mut handle) };
    if start_rc != PAM_SUCCESS || handle.is_null() {
        return Err(PamError { message: "Authentication service unavailable".to_owned(), code: start_rc });
    }

    // Without `PAM_SILENT`: `pam_faillock` would not say that the account is locked.
    // SAFETY: `handle` was successfully initialized.
    let code = in_english(|| unsafe { pam_authenticate(handle, 0) });
    if code == PAM_SUCCESS {
        // Refresh credentials (e.g. keyring / Kerberos) silently on unlock; ignore non-fatal errors.
        let _ = unsafe { pam_setcred(handle, PAM_REFRESH_CRED | PAM_SILENT) };
    }
    // SAFETY: Always end the PAM transaction before `state` drops.
    unsafe { pam_end(handle, code) };

    if code == PAM_SUCCESS {
        return Ok(());
    }
    Err(PamError { message: state.talk.refusal(refused_by(code), proof), code })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PamModuleMode {
    PinVerify,
    KeyringSave,
    KeyringLoad,
}

unsafe fn parse_module_mode(argc: c_int, argv: *const *const c_char) -> PamModuleMode {
    if argc <= 0 || argv.is_null() {
        return PamModuleMode::PinVerify;
    }
    let Ok(count) = usize::try_from(argc) else {
        return PamModuleMode::PinVerify;
    };
    for i in 0..count {
        // SAFETY: Linux-PAM guarantees `argv` has `argc` valid C-string pointers.
        let arg_ptr = unsafe { *argv.add(i) };
        if arg_ptr.is_null() {
            continue;
        }
        // SAFETY: Non-null NUL-terminated argument from PAM configuration.
        if let Ok(arg) = unsafe { CStr::from_ptr(arg_ptr) }.to_str() {
            match arg {
                "keyring_save" => return PamModuleMode::KeyringSave,
                "keyring_load" => return PamModuleMode::KeyringLoad,
                _ => {}
            }
        }
    }
    PamModuleMode::PinVerify
}

unsafe fn pam_username<'a>(pamh: *mut PamHandle) -> Option<&'a str> {
    let mut user_ptr: *const c_char = ptr::null();
    // SAFETY: `pamh` is non-null per caller; `user_ptr` is initialized to null.
    if unsafe { pam_get_user(pamh, &raw mut user_ptr, ptr::null()) } != PAM_SUCCESS || user_ptr.is_null() {
        return None;
    }
    // SAFETY: `pam_get_user` returns a NUL-terminated C string on `PAM_SUCCESS`.
    unsafe { CStr::from_ptr(user_ptr) }.to_str().ok()
}

unsafe fn pam_existing_authtok<'a>(pamh: *mut PamHandle) -> Option<&'a str> {
    let mut item_ptr: *const c_void = ptr::null();
    // SAFETY: `pam_get_item` never prompts; it only returns already-stashed `PAM_AUTHTOK`.
    if unsafe { pam_get_item(pamh, PAM_AUTHTOK, &raw mut item_ptr) } != PAM_SUCCESS || item_ptr.is_null() {
        return None;
    }
    // SAFETY: `PAM_AUTHTOK` is a NUL-terminated C string when non-null.
    unsafe { CStr::from_ptr(item_ptr.cast::<c_char>()) }.to_str().ok()
}

/// Linux-PAM authentication hook (`pam_neodesk_pin.so`) supporting three modes via PAM `argv`:
///
/// - Default (no args): verifies a user's optional NeoDesk PIN (`auth [success=N default=ignore] pam_neodesk_pin.so`).
///   Returns `PAM_IGNORE` immediately when no PIN is configured or the entered token is empty (e.g. Touch ID),
///   prompts once via `pam_get_authtok` (shared with `pam_unix.so try_first_pass`), and returns `PAM_SUCCESS` on match.
/// - `keyring_save`: runs right after a verified `pam_unix.so` password login; seals `PAM_AUTHTOK` with
///   `systemd-creds` (`0600 root:root`) under `/var/lib/neodesk/keyring-seal/<user>.cred` and returns `PAM_SUCCESS`.
/// - `keyring_load`: runs right after a passwordless login (`pam_neodesk_pin.so` PIN or `pam_fprintd.so` Touch ID);
///   unseals the saved login password into `PAM_AUTHTOK` so `pam_gnome_keyring.so` unlocks `login.keyring` silently,
///   or clears `PAM_AUTHTOK` to `NULL` if none is sealed yet so `pam_gnome_keyring.so` never tries `""` or the PIN.
///
/// # Safety
/// Called by `libpam` with a valid `pamh` handle conforming to the Linux-PAM module ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_authenticate(
    pamh: *mut PamHandle,
    _flags: c_int,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    if pamh.is_null() {
        return PAM_IGNORE;
    }
    // SAFETY: `pamh`, `argc`, and `argv` follow the Linux-PAM module ABI.
    let mode = unsafe { parse_module_mode(argc, argv) };
    // SAFETY: `pamh` is non-null.
    let Some(username) = (unsafe { pam_username(pamh) }) else {
        return if mode == PamModuleMode::KeyringSave { PAM_SUCCESS } else { PAM_IGNORE };
    };

    match mode {
        PamModuleMode::KeyringSave => {
            // SAFETY: Non-null `pamh`.
            if let Some(authtok) = unsafe { pam_existing_authtok(pamh) }
                && !authtok.is_empty()
            {
                let _ = keyring_seal::seal_password(Path::new(keyring_seal::SYSTEM_SEAL_DIR), username, authtok);
            }
            return PAM_SUCCESS;
        }
        PamModuleMode::KeyringLoad => {
            let seal_dir = Path::new(keyring_seal::SYSTEM_SEAL_DIR);
            if let Ok(Some(secret)) = keyring_seal::unseal_password(seal_dir, username)
                && let Ok(c_secret) = CString::new(secret.as_bytes())
            {
                // SAFETY: `pam_set_item` copies the NUL-terminated string internally before we zero `c_secret`.
                let _ = unsafe { pam_set_item(pamh, PAM_AUTHTOK, c_secret.as_ptr().cast::<c_void>()) };
                let mut raw = c_secret.into_bytes_with_nul();
                for byte in &mut raw {
                    unsafe { ptr::write_volatile(byte, 0) };
                }
            } else {
                // Clear any empty "" or PIN token so pam_gnome_keyring never fails with a bogus mismatch prompt.
                // SAFETY: Passing NULL to `pam_set_item(PAM_AUTHTOK)` is documented Linux-PAM behaviour to clear it.
                let _ = unsafe { pam_set_item(pamh, PAM_AUTHTOK, ptr::null()) };
            }
            return PAM_IGNORE;
        }
        PamModuleMode::PinVerify => {}
    }

    let pins_dir = Path::new(pin::SYSTEM_PINS_DIR);
    let Some(record_file) = pin::record_path(pins_dir, username) else {
        return PAM_IGNORE;
    };
    if !record_file.is_file() {
        return PAM_IGNORE;
    }

    let mut tok_ptr: *const c_char = ptr::null();
    // SAFETY: `pam_get_authtok` prompts once and caches `PAM_AUTHTOK` for `pam_unix.so try_first_pass`.
    let tok_rc = unsafe { pam_get_authtok(pamh, PAM_AUTHTOK, &raw mut tok_ptr, c"PIN or password: ".as_ptr()) };
    if tok_rc != PAM_SUCCESS || tok_ptr.is_null() {
        return PAM_IGNORE;
    }
    // SAFETY: `pam_get_authtok` returns a NUL-terminated C string on `PAM_SUCCESS`.
    let Ok(token) = unsafe { CStr::from_ptr(tok_ptr) }.to_str() else {
        return PAM_IGNORE;
    };
    if token.is_empty() {
        return PAM_IGNORE;
    }

    match pin::verify_user_pin(pins_dir, username, token, pin::now_unix_secs()) {
        pin::PinVerifyOutcome::Matched => PAM_SUCCESS,
        pin::PinVerifyOutcome::NoPin
        | pin::PinVerifyOutcome::Mismatch { .. }
        | pin::PinVerifyOutcome::LockedOut { .. } => PAM_IGNORE,
    }
}

/// Linux-PAM password-update hook keeping the sealed keyring credential in sync on password changes.
///
/// # Safety
/// Called by `libpam` per the Linux-PAM module ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_chauthtok(
    pamh: *mut PamHandle,
    flags: c_int,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    if pamh.is_null() || (flags & PAM_UPDATE_AUTHTOK) == 0 {
        return PAM_IGNORE;
    }
    // SAFETY: `pamh`, `argc`, and `argv` follow the Linux-PAM module ABI.
    if unsafe { parse_module_mode(argc, argv) } != PamModuleMode::KeyringSave {
        return PAM_IGNORE;
    }
    // SAFETY: Non-null `pamh`.
    if let (Some(username), Some(authtok)) = (unsafe { pam_username(pamh) }, unsafe { pam_existing_authtok(pamh) })
        && !authtok.is_empty()
    {
        let _ = keyring_seal::seal_password(Path::new(keyring_seal::SYSTEM_SEAL_DIR), username, authtok);
    }
    PAM_IGNORE
}

/// Linux-PAM credential hook required alongside [`pam_sm_authenticate`].
///
/// # Safety
/// Called by `libpam` per the Linux-PAM module ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_setcred(
    _pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    PAM_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_username_and_nul_bytes_without_calling_pam() {
        let sample = String::from_utf8(vec![b'a'; 4]).unwrap_or_default();
        let with_nul = format!("{sample}\0{sample}");
        for (user, password) in [("", &sample), (with_nul.as_str(), &sample), ("alex", &with_nul)] {
            assert!(authenticate("login", user, password, Proof::Password).is_err());
        }
    }

    /// With PAM's own modules: one that asks for the password and refuses it, and `pam_faillock` with a folder of its
    /// own, which locks the account after two failed attempts.
    #[test]
    fn a_locked_account_is_called_locked_and_a_wrong_password_wrong() {
        let dir = tempfile::tempdir().expect("a folder");
        let home = dir.path().display();
        let lock =
            format!("pam_faillock.so dir={home}/failed deny=2 unlock_time=600 even_deny_root root_unlock_time=600");
        let stack = format!(
            "auth required {lock} preauth\nauth [success=1 default=ignore] pam_exec.so quiet expose_authtok \
             /usr/bin/false\nauth [default=die] {lock} authfail\nauth required pam_permit.so\n"
        );
        std::fs::create_dir(dir.path().join("failed")).expect("the folder of pam_faillock");
        std::fs::write(dir.path().join("sign-in"), stack).expect("the service file");
        let folder = CString::new(dir.path().to_str().expect("UTF-8")).expect("no NUL");
        // SAFETY: `getpwuid` gives a static record or null, and only this test asks for one.
        let me = unsafe { libc::getpwuid(libc::getuid()).as_ref().map(|me| CStr::from_ptr(me.pw_name)) };
        let me = me.and_then(|name| name.to_str().ok()).expect("the account of the test").to_owned();
        let said: Vec<String> = (0..3)
            .map(|_| authenticate_with(Some(&folder), "sign-in", &me, "typed", Proof::Password))
            .map(|refused| refused.expect_err("refused").message)
            .collect();
        assert_eq!(
            said,
            [
                "Wrong password. Try again.",
                "Wrong password. Try again.",
                "Too many failed attempts. Try again in 10 minutes."
            ]
        );
    }

    #[test]
    fn resolves_known_service_name() {
        let svc = resolve_service();
        assert!(svc == DEFAULT_SERVICE || svc == FALLBACK_SERVICE);
    }
}
