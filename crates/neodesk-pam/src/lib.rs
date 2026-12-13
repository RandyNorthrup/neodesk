//! Safe Rust wrapper around Linux-PAM (`libpam.so`) for lock-screen and greeter authentication.
//!
//! Drives a single non-interactive PAM password verification (`pam_start` → `pam_authenticate` → `pam_setcred`
//! → `pam_end`), captures any `PAM_ERROR_MSG` / `PAM_TEXT_INFO` emitted by modules (such as `pam_faillock`),
//! and zeroes sensitive password buffers on completion.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

pub mod pin;

/// Preferred PAM service name installed by NeoDesk (`/etc/pam.d/neodesk-lock`).
pub const DEFAULT_SERVICE: &str = "neodesk-lock";
/// Standard Linux PAM service used if `/etc/pam.d/neodesk-lock` is not installed yet.
pub const FALLBACK_SERVICE: &str = "login";

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;
const PAM_IGNORE: c_int = 25;
const PAM_AUTHTOK: c_int = 6;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_REFRESH_CRED: c_int = 0x0010;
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
    fn pam_start(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const PamConv,
        pamh: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_setcred(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut PamHandle, pam_status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut PamHandle, errnum: c_int) -> *const c_char;
    fn pam_get_user(pamh: *mut PamHandle, user: *mut *const c_char, prompt: *const c_char) -> c_int;
    fn pam_get_authtok(pamh: *mut PamHandle, item: c_int, authtok: *mut *const c_char, prompt: *const c_char) -> c_int;
}

/// Failure returned when PAM authentication does not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PamError {
    /// Human-readable message suitable for display on the lock screen (prefers PAM module messages such as faillock).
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
    error_messages: Vec<String>,
    info_messages: Vec<String>,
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
            unsafe { CStr::from_ptr(message.msg) }.to_string_lossy().trim().to_owned()
        };
        match message.msg_style {
            PAM_PROMPT_ECHO_OFF => {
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
            PAM_ERROR_MSG if !text.is_empty() => state.error_messages.push(text),
            PAM_TEXT_INFO if !text.is_empty() => state.info_messages.push(text),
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

/// Authenticate `username` with `password` against Linux-PAM `service`.
///
/// # Errors
/// Returns [`PamError`] when input contains NUL bytes, PAM cannot start, or authentication fails.
pub fn authenticate(service: &str, username: &str, password: &str) -> Result<(), PamError> {
    if username.is_empty() {
        return Err(PamError { message: "Empty username".to_owned(), code: PAM_CONV_ERR });
    }
    let c_service = CString::new(service)
        .map_err(|_| PamError { message: "Invalid PAM service".to_owned(), code: PAM_CONV_ERR })?;
    let c_user =
        CString::new(username).map_err(|_| PamError { message: "Invalid username".to_owned(), code: PAM_CONV_ERR })?;
    let c_password =
        CString::new(password).map_err(|_| PamError { message: "Invalid password".to_owned(), code: PAM_CONV_ERR })?;

    let mut state =
        ConvState { password: c_password.into_bytes_with_nul(), error_messages: Vec::new(), info_messages: Vec::new() };
    let conv = PamConv { conv: pam_conversation, appdata_ptr: (&raw mut state).cast::<c_void>() };
    let mut handle: *mut PamHandle = ptr::null_mut();

    // SAFETY: All pointers are valid for the duration of `pam_start`.
    let start_rc = unsafe { pam_start(c_service.as_ptr(), c_user.as_ptr(), &raw const conv, &raw mut handle) };
    if start_rc != PAM_SUCCESS || handle.is_null() {
        return Err(PamError { message: "Authentication service unavailable".to_owned(), code: start_rc });
    }

    // SAFETY: `handle` was successfully initialized by `pam_start`.
    let auth_rc = unsafe { pam_authenticate(handle, PAM_SILENT) };
    let final_rc = if auth_rc == PAM_SUCCESS {
        // Refresh credentials (e.g. keyring / Kerberos) silently on unlock; ignore non-fatal errors.
        let _ = unsafe { pam_setcred(handle, PAM_REFRESH_CRED | PAM_SILENT) };
        PAM_SUCCESS
    } else {
        auth_rc
    };

    let err_message = if final_rc == PAM_SUCCESS {
        None
    } else if !state.error_messages.is_empty() {
        Some(state.error_messages.join(" "))
    } else if !state.info_messages.is_empty() {
        Some(state.info_messages.join(" "))
    } else {
        // SAFETY: `pam_strerror` returns a static C string or null for any handle/error code.
        let raw = unsafe { pam_strerror(handle, final_rc) };
        if raw.is_null() {
            Some("Authentication failed".to_owned())
        } else {
            Some(unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned())
        }
    };

    // SAFETY: Always end the PAM transaction before `state` drops.
    unsafe { pam_end(handle, final_rc) };

    match err_message {
        None => Ok(()),
        Some(message) => Err(PamError { message, code: final_rc }),
    }
}

/// Linux-PAM authentication hook (`pam_neodesk_pin.so`) verifying a user's optional NeoDesk PIN.
///
/// Placed as `auth sufficient pam_neodesk_pin.so` ahead of `pam_unix.so try_first_pass` in
/// `/etc/pam.d/greetd` and `/etc/pam.d/neodesk-lock`:
/// - Returns `PAM_IGNORE` immediately when the user has no PIN configured.
/// - Prompts once via `pam_get_authtok` (sharing the entered token with `pam_unix.so try_first_pass`).
/// - Returns `PAM_SUCCESS` when the token matches the salted PBKDF2-HMAC-SHA256 PIN record.
/// - Returns `PAM_IGNORE` on mismatch or lockout so full Linux passwords still authenticate seamlessly.
///
/// # Safety
/// Called by `libpam` with a valid `pamh` handle conforming to the Linux-PAM module ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_authenticate(
    pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    if pamh.is_null() {
        return PAM_IGNORE;
    }
    let mut user_ptr: *const c_char = ptr::null();
    // SAFETY: `pamh` is non-null per PAM contract; `user_ptr` is initialized to null.
    if unsafe { pam_get_user(pamh, &raw mut user_ptr, ptr::null()) } != PAM_SUCCESS || user_ptr.is_null() {
        return PAM_IGNORE;
    }
    // SAFETY: `pam_get_user` returns a NUL-terminated C string when it returns `PAM_SUCCESS`.
    let Ok(username) = unsafe { CStr::from_ptr(user_ptr) }.to_str() else {
        return PAM_IGNORE;
    };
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

    match pin::verify_user_pin(pins_dir, username, token, pin::now_unix_secs()) {
        pin::PinVerifyOutcome::Matched => PAM_SUCCESS,
        pin::PinVerifyOutcome::NoPin
        | pin::PinVerifyOutcome::Mismatch { .. }
        | pin::PinVerifyOutcome::LockedOut { .. } => PAM_IGNORE,
    }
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
        assert!(authenticate("login", "", &sample).is_err());
        assert!(authenticate("login", &with_nul, &sample).is_err());
        assert!(authenticate("login", "randy", &with_nul).is_err());
    }

    #[test]
    fn resolves_known_service_name() {
        let svc = resolve_service();
        assert!(svc == DEFAULT_SERVICE || svc == FALLBACK_SERVICE);
    }
}
