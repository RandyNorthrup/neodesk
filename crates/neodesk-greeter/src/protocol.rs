// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native `greetd` IPC client over `$GREETD_SOCK` (little-endian `u32` length-prefixed JSON per `greetd-ipc(7)`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use neodesk_pam::refusal::{Conversation, Proof, Refused};
use serde::{Deserialize, Serialize};

/// Upper bound on an incoming `greetd` IPC JSON frame (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

/// Request sent from the greeter to `greetd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Start an authentication session for `username`.
    CreateSession {
        /// UNIX login name.
        username: String,
    },
    /// Reply to a PAM [`AuthMessageType`] prompt (`None` for info/error acknowledgements).
    PostAuthMessageResponse {
        /// Secret/visible user reply, or `None`.
        #[serde(skip_serializing_if = "Option::is_none")]
        response: Option<String>,
    },
    /// Launch the authenticated user session with `cmd` and optional environment variables.
    StartSession {
        /// Command vector (`["Hyprland"]`, etc.).
        cmd: Vec<String>,
        /// Extra `KEY=VALUE` environment variables.
        #[serde(default)]
        env: Vec<String>,
    },
    /// Abort the in-progress authentication session.
    CancelSession,
}

/// Kind of PAM prompt forwarded by `greetd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    /// Visible input prompt (e.g. OTP / username).
    Visible,
    /// Masked secret prompt (e.g. password).
    Secret,
    /// Informational banner (e.g. Touch ID prompt or MOTD).
    Info,
    /// Error message from PAM (e.g. lockout warning).
    Error,
}

/// Error class reported by `greetd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorType {
    /// Authentication failed (wrong password / PAM denied).
    AuthError,
    /// Protocol or internal `greetd` error.
    Error,
}

/// Response sent from `greetd` back to the greeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Request succeeded (auth completed or session started).
    Success,
    /// Request failed with `error_type` and `description`.
    Error {
        /// Failure category.
        error_type: ErrorType,
        /// Human-readable error detail.
        description: String,
    },
    /// PAM requires a prompt answer or acknowledgement.
    AuthMessage {
        /// Prompt style.
        auth_message_type: AuthMessageType,
        /// Prompt text.
        auth_message: String,
    },
}

/// Write a single length-prefixed JSON frame to `stream`.
///
/// # Errors
/// Serialization or socket write failure.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, payload: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(payload).map_err(|err| format!("encode greetd request: {err}"))?;
    let len = u32::try_from(bytes.len()).map_err(|_| "greetd frame exceeds u32 length".to_owned())?;
    writer.write_all(&len.to_ne_bytes()).map_err(|err| format!("write greetd length: {err}"))?;
    writer.write_all(&bytes).map_err(|err| format!("write greetd body: {err}"))?;
    writer.flush().map_err(|err| format!("flush greetd socket: {err}"))
}

/// Read a single length-prefixed JSON frame from `reader`, rejecting frames larger than [`MAX_FRAME_BYTES`].
///
/// # Errors
/// Oversized frame, EOF, I/O error, or malformed JSON.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T, String> {
    let mut len_buf = [0_u8; 4];
    reader.read_exact(&mut len_buf).map_err(|err| format!("read greetd length: {err}"))?;
    let len = usize::try_from(u32::from_ne_bytes(len_buf)).unwrap_or(usize::MAX);
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!("invalid greetd frame length: {len}"));
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body).map_err(|err| format!("read greetd body: {err}"))?;
    serde_json::from_slice(&body).map_err(|err| format!("decode greetd response: {err}"))
}

/// What `greetd` refused. Its `description` is the PAM call that failed and the name of the code
/// (`pam_authenticate: PERM_DENIED`), which is for this and not for people.
fn refused_by(error_type: ErrorType, description: &str) -> Refused {
    if description.contains("pam_acct_mgmt") {
        Refused::Account
    } else if error_type == ErrorType::AuthError && !description.contains("SERVICE_ERR") {
        Refused::Proof
    } else {
        Refused::Nothing
    }
}

/// Connected client to a `greetd` Unix domain socket.
pub struct GreetdClient {
    stream: UnixStream,
}

impl GreetdClient {
    /// Connect to `socket_path` (normally `$GREETD_SOCK`).
    ///
    /// # Errors
    /// Socket does not exist or connection refused.
    pub fn connect(socket_path: &Path) -> Result<Self, String> {
        let stream = UnixStream::connect(socket_path)
            .map_err(|err| format!("connect greetd socket {}: {err}", socket_path.display()))?;
        let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
        let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
        Ok(Self { stream })
    }

    /// Send one [`Request`] and read its [`Response`].
    ///
    /// # Errors
    /// Transport or protocol failure.
    pub fn roundtrip(&mut self, request: &Request) -> Result<Response, String> {
        write_frame(&mut self.stream, request)?;
        read_frame(&mut self.stream)
    }

    /// Perform full single-shot password authentication and launch `cmd` with `env`. `proof` is what the person
    /// signs in with.
    ///
    /// What the PAM modules say is acknowledged and kept: `greetd` alone decides whether the sign-in failed, and then
    /// it is the reason ([`Conversation::refusal`]). [`Request::CancelSession`] is sent before every error.
    ///
    /// # Errors
    /// Returns why the sign-in was refused, or the `greetd` error message on launch failure.
    pub fn authenticate_and_start(
        socket_path: &Path,
        username: &str,
        password: &str,
        proof: Proof,
        cmd: Vec<String>,
        env: Vec<String>,
    ) -> Result<(), String> {
        let mut client = Self::connect(socket_path)?;
        let mut response = client.roundtrip(&Request::CreateSession { username: username.to_owned() })?;
        let mut talk = Conversation::default();
        let mut sent_password = false;

        loop {
            let answer = match response {
                Response::Success => break,
                Response::Error { error_type, description } => {
                    let _ = client.roundtrip(&Request::CancelSession);
                    let refused = refused_by(error_type, &description);
                    if refused == Refused::Nothing {
                        glib::g_warning!("neodesk-greeter", "greetd could not check the sign-in: {description}");
                    }
                    return Err(talk.refusal(refused, proof));
                }
                Response::AuthMessage { auth_message_type, auth_message } => match auth_message_type {
                    AuthMessageType::Secret | AuthMessageType::Visible if sent_password => {
                        let _ = client.roundtrip(&Request::CancelSession);
                        return Err(talk.refusal(Refused::Proof, proof));
                    }
                    AuthMessageType::Secret | AuthMessageType::Visible => {
                        sent_password = true;
                        talk.asked();
                        Some(password.to_owned())
                    }
                    AuthMessageType::Info | AuthMessageType::Error => {
                        talk.said(&auth_message);
                        None
                    }
                },
            };
            response = client.roundtrip(&Request::PostAuthMessageResponse { response: answer })?;
        }

        match client.roundtrip(&Request::StartSession { cmd, env })? {
            Response::Success => Ok(()),
            Response::Error { description, .. } => {
                let _ = client.roundtrip(&Request::CancelSession);
                Err(if description.is_empty() { "Could not start desktop session".to_owned() } else { description })
            }
            Response::AuthMessage { auth_message, .. } => {
                let _ = client.roundtrip(&Request::CancelSession);
                Err(auth_message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;

    #[test]
    fn greetd_ipc_handles_auth_success_info_banner_and_start_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("greetd.sock");
        let listener = UnixListener::bind(&sock).expect("bind");

        let expected_secret = String::from_utf8(vec![b'o', b'k', b'-', b't', b'o', b'k', b'e', b'n']).expect("utf8");
        let server_secret = expected_secret.clone();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let req1: Request = read_frame(&mut conn).expect("req1");
            assert_eq!(req1, Request::CreateSession { username: "alice".to_owned() });
            write_frame(
                &mut conn,
                &Response::AuthMessage {
                    auth_message_type: AuthMessageType::Info,
                    auth_message: "Touch ID ready".to_owned(),
                },
            )
            .expect("info");

            let req2: Request = read_frame(&mut conn).expect("req2");
            assert_eq!(req2, Request::PostAuthMessageResponse { response: None });
            write_frame(
                &mut conn,
                &Response::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password:".to_owned(),
                },
            )
            .expect("secret");

            let req3: Request = read_frame(&mut conn).expect("req3");
            assert_eq!(req3, Request::PostAuthMessageResponse { response: Some(server_secret) });
            write_frame(&mut conn, &Response::Success).expect("ok");

            let req4: Request = read_frame(&mut conn).expect("req4");
            assert_eq!(
                req4,
                Request::StartSession {
                    cmd: vec!["Hyprland".to_owned()],
                    env: vec!["XDG_SESSION_TYPE=wayland".to_owned()],
                }
            );
            write_frame(&mut conn, &Response::Success).expect("started");
        });

        GreetdClient::authenticate_and_start(
            &sock,
            "alice",
            &expected_secret,
            Proof::Password,
            vec!["Hyprland".to_owned()],
            vec!["XDG_SESSION_TYPE=wayland".to_owned()],
        )
        .expect("auth should succeed");
        server.join().expect("server thread");
    }

    /// Sign in with `proof` while greetd says `script`, which ends with an error; what the sign-in screen shows.
    fn refused(proof: Proof, script: &[(AuthMessageType, &str)], error_type: ErrorType, description: &str) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("greetd.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let mut answers: Vec<Response> = script
            .iter()
            .map(|(kind, text)| Response::AuthMessage { auth_message_type: *kind, auth_message: (*text).to_owned() })
            .collect();
        answers.push(Response::Error { error_type, description: description.to_owned() });
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            for answer in &answers {
                let _: Request = read_frame(&mut conn).expect("request");
                write_frame(&mut conn, answer).expect("answer");
            }
            assert_eq!(read_frame::<_, Request>(&mut conn).expect("cancel"), Request::CancelSession);
            write_frame(&mut conn, &Response::Success).expect("canceled");
        });
        let outcome = GreetdClient::authenticate_and_start(&sock, "alice", "typed", proof, Vec::new(), Vec::new());
        server.join().expect("every message is acknowledged, and then the sign-in is canceled");
        outcome.expect_err("refused")
    }

    #[test]
    fn a_refused_sign_in_says_why() {
        use AuthMessageType::{Error, Info, Secret};
        let denied = "pam_authenticate: PERM_DENIED";
        let ask = (Secret, "Password: ");
        assert_eq!(refused(Proof::Password, &[ask], ErrorType::AuthError, denied), "Wrong password. Try again.");
        // pam_faillock speaks before the password is asked for.
        let locked =
            [(Info, "The account is locked due to 3 failed logins."), (Info, "(10 minutes left to unlock)"), ask];
        assert_eq!(
            refused(Proof::Password, &locked, ErrorType::AuthError, "pam_authenticate: AUTH_ERR"),
            "Too many failed attempts. Try again in 10 minutes."
        );
        // What a module calls an error doesn't end the sign-in: after it, pam_faillock counts the failed attempt.
        let reader = [ask, (Info, "Place your finger on the reader"), (Error, "Verification timed out")];
        assert_eq!(refused(Proof::Password, &reader, ErrorType::AuthError, denied), "Wrong password. Try again.");
        assert_eq!(
            refused(Proof::Finger, &reader, ErrorType::AuthError, denied),
            "Fingerprint not recognized. Try again, or type your password."
        );
        let screen_time = [ask, (Info, "Daily screen time is used up")];
        assert_eq!(
            refused(Proof::Password, &screen_time, ErrorType::AuthError, "pam_acct_mgmt: PERM_DENIED"),
            "Daily screen time is used up"
        );
        assert_eq!(
            refused(Proof::Password, &[ask], ErrorType::Error, "pam_authenticate: AUTHINFO_UNAVAIL"),
            "The password could not be checked. Try again."
        );
    }

    #[test]
    fn greetd_ipc_rejects_oversized_frame() {
        let oversized = u32::try_from(MAX_FRAME_BYTES + 1).expect("u32").to_ne_bytes();
        let mut cursor = std::io::Cursor::new(oversized.as_slice());
        let err = read_frame::<_, Response>(&mut cursor).expect_err("must reject > 1 MiB frame");
        assert!(err.contains("invalid greetd frame length"));
    }
}
