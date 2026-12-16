// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Integration tests for `neodesk-pam` PIN hashing/lockout, `systemd-creds` keyring sealing,
//! and GNOME Keyring control socket unlock wire protocol.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;

use neodesk_pam::keyring_control::{
    GKD_CONTROL_OP_UNLOCK, GKD_CONTROL_RESULT_DENIED, GKD_CONTROL_RESULT_OK, UnlockOutcome, unlock_gnome_keyring,
};
use neodesk_pam::keyring_seal::{cred_path, seal_password_with_bin, unseal_password_with_bin};
use neodesk_pam::pin::{
    LOCKOUT_SECONDS, MAX_FAILED_ATTEMPTS, PinKind, PinMeta, PinVerifyOutcome, create_record, hex_encode,
    is_valid_username, meta_path, parse_record, pbkdf2_hmac_sha256, read_pin_meta, record_path, render_meta,
    render_record, sha256, should_auto_submit, validate_pin, verify_user_pin,
};

#[test]
fn sha256_and_pbkdf2_match_official_test_vectors() {
    // NIST FIPS 180-4 SHA-256("abc")
    assert_eq!(hex_encode(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    // RFC 6070 / RFC 7914 PBKDF2-HMAC-SHA256("password", "salt", 1, 32)
    let mut dk1 = [0_u8; 32];
    pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut dk1);
    assert_eq!(hex_encode(&dk1), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");

    // PBKDF2-HMAC-SHA256("password", "salt", 2, 32)
    let mut dk2 = [0_u8; 32];
    pbkdf2_hmac_sha256(b"password", b"salt", 2, &mut dk2);
    assert_eq!(hex_encode(&dk2), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");

    // PBKDF2-HMAC-SHA256("password", "salt", 4096, 32)
    let mut dk4096 = [0_u8; 32];
    pbkdf2_hmac_sha256(b"password", b"salt", 4096, &mut dk4096);
    assert_eq!(hex_encode(&dk4096), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
}

#[test]
fn validates_pin4_pin6_and_alphanumeric_policies() {
    assert!(validate_pin(PinKind::Pin4, "4829").is_ok());
    assert!(validate_pin(PinKind::Pin4, "482").is_err());
    assert!(validate_pin(PinKind::Pin4, "48290").is_err());
    assert!(validate_pin(PinKind::Pin4, "48a9").is_err());

    assert!(validate_pin(PinKind::Pin6, "482910").is_ok());
    assert!(validate_pin(PinKind::Pin6, "4829").is_err());
    assert!(validate_pin(PinKind::Pin6, "48291a").is_err());

    assert!(validate_pin(PinKind::Alphanumeric, "neo7").is_ok());
    assert!(validate_pin(PinKind::Alphanumeric, "Alpha99!").is_ok());
    assert!(validate_pin(PinKind::Alphanumeric, "123456").is_err(), "alphanumeric requires a letter");
    assert!(validate_pin(PinKind::Alphanumeric, "a1b").is_err(), "too short");
    assert!(validate_pin(PinKind::Alphanumeric, "bad\0pin").is_err(), "rejects NUL");
}

#[test]
fn auto_submit_only_fires_on_fixed_digit_pin_in_pin_mode() {
    let p4 = Some(PinMeta { enabled: true, kind: PinKind::Pin4 });
    let p6 = Some(PinMeta { enabled: true, kind: PinKind::Pin6 });
    let alpha = Some(PinMeta { enabled: true, kind: PinKind::Alphanumeric });

    assert!(should_auto_submit(p4, false, "1234"));
    assert!(!should_auto_submit(p4, false, "123"));
    assert!(!should_auto_submit(p4, false, "pass"), "typing a password must not auto-submit at 4 chars");
    assert!(!should_auto_submit(p4, true, "1234"), "password mode suppresses auto-submit");
    assert!(should_auto_submit(p6, false, "123456"));
    assert!(!should_auto_submit(p6, false, "1234"));
    assert!(!should_auto_submit(alpha, false, "neo7"));
    assert!(!should_auto_submit(None, false, "1234"));
}

#[test]
fn round_trip_verification_lockout_and_path_traversal_rejection() {
    assert!(!is_valid_username("../root"));
    assert!(!is_valid_username("Alice"));
    assert!(is_valid_username("randy"));
    assert!(is_valid_username("dev_user-1"));

    let dir = tempfile::tempdir().unwrap();
    let rec = create_record(PinKind::Pin4, "4829", 1000).unwrap();
    let rec_path = record_path(dir.path(), "randy").unwrap();
    let m_path = meta_path(dir.path(), "randy").unwrap();
    fs::write(&rec_path, render_record(&rec)).unwrap();
    fs::write(&m_path, render_meta(PinMeta { enabled: true, kind: PinKind::Pin4 })).unwrap();

    assert_eq!(read_pin_meta(dir.path(), "randy"), Some(PinMeta { enabled: true, kind: PinKind::Pin4 }));
    assert_eq!(verify_user_pin(dir.path(), "nobody", "4829", 100), PinVerifyOutcome::NoPin);
    assert_eq!(verify_user_pin(dir.path(), "../randy", "4829", 100), PinVerifyOutcome::NoPin);

    // 4 mismatches leave 1 attempt; 5th triggers 300s lockout.
    for attempt in 1..MAX_FAILED_ATTEMPTS {
        assert_eq!(
            verify_user_pin(dir.path(), "randy", "0000", 1000),
            PinVerifyOutcome::Mismatch { remaining_attempts: MAX_FAILED_ATTEMPTS - attempt }
        );
    }
    assert_eq!(
        verify_user_pin(dir.path(), "randy", "0000", 1000),
        PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS }
    );
    // Even the right PIN is blocked during the lockout window.
    assert_eq!(
        verify_user_pin(dir.path(), "randy", "4829", 1100),
        PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS - 100 }
    );
    // After cooldown expires, the correct PIN matches and resets counters.
    assert_eq!(verify_user_pin(dir.path(), "randy", "4829", 1000 + LOCKOUT_SECONDS + 1), PinVerifyOutcome::Matched);
    let after = parse_record(&fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!((after.failed_attempts, after.locked_until_unix), (0, 0));
}

#[test]
fn unlock_gnome_keyring_speaks_exact_wire_protocol_for_ok_and_denied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock = dir.path().join("control");
    let listener = UnixListener::bind(&sock).expect("bind unix socket");

    let server = thread::spawn(move || {
        for expected_rc in [GKD_CONTROL_RESULT_OK, GKD_CONTROL_RESULT_DENIED] {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut cred_byte = [0xFFu8; 1];
            conn.read_exact(&mut cred_byte).expect("cred byte");
            assert_eq!(cred_byte[0], 0);

            let mut len_buf = [0u8; 4];
            conn.read_exact(&mut len_buf).expect("len");
            let total_len = usize::try_from(u32::from_be_bytes(len_buf)).expect("usize");
            let mut payload = vec![0u8; total_len - 4];
            conn.read_exact(&mut payload).expect("payload");

            let op = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let pw_len =
                usize::try_from(u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]])).expect("pw_len");
            assert_eq!(op, GKD_CONTROL_OP_UNLOCK);
            assert_eq!(pw_len, payload.len() - 8);
            let pw = std::str::from_utf8(&payload[8..]).expect("utf8");

            let rc = if pw == "hunter2" { GKD_CONTROL_RESULT_OK } else { GKD_CONTROL_RESULT_DENIED };
            assert_eq!(rc, expected_rc);
            let mut reply = Vec::with_capacity(8);
            reply.extend_from_slice(&8u32.to_be_bytes());
            reply.extend_from_slice(&rc.to_be_bytes());
            conn.write_all(&reply).expect("reply");
        }
    });

    assert_eq!(unlock_gnome_keyring(&sock, "hunter2").expect("ok"), UnlockOutcome::Unlocked);
    assert_eq!(unlock_gnome_keyring(&sock, "wrong").expect("denied"), UnlockOutcome::Denied);
    server.join().expect("server thread");
}

#[test]
fn refuses_symlink_and_handles_missing_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-control");
    assert_eq!(unlock_gnome_keyring(&missing, "secret").expect("missing"), UnlockOutcome::Unavailable);

    let target = dir.path().join("real");
    let _listener = UnixListener::bind(&target).expect("bind");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    assert!(unlock_gnome_keyring(&link, "secret").is_err());
}

fn write_mock_systemd_creds(dir: &Path, fail_auto: bool) -> PathBuf {
    let script = dir.join("mock-systemd-creds");
    let fail_clause = if fail_auto { "if [ \"$key\" = \"--with-key=auto\" ]; then exit 1; fi\n" } else { "" };
    let body = format!(
        "#!/bin/sh\n\
         mode=\"$1\"\n\
         if [ \"$mode\" = \"encrypt\" ]; then\n\
           key=\"$2\"\n\
           name=\"$3\"\n\
           out=\"$5\"\n\
           {fail_clause}\
           printf '%s\\n' \"$name\" > \"$out\"\n\
           cat >> \"$out\"\n\
           exit 0\n\
         elif [ \"$mode\" = \"decrypt\" ]; then\n\
           name=\"$2\"\n\
           inp=\"$3\"\n\
           hdr=$(head -n1 \"$inp\")\n\
           if [ \"$hdr\" != \"$name\" ]; then exit 1; fi\n\
           tail -n +2 \"$inp\"\n\
           exit 0\n\
         fi\n\
         exit 2\n"
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[test]
fn rejects_invalid_usernames_and_empty_or_nul_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let mock = write_mock_systemd_creds(dir.path(), false);
    let seal_dir = dir.path().join("seal");

    assert!(cred_path(&seal_dir, "../root").is_none());
    assert!(cred_path(&seal_dir, "BadUser").is_none());
    assert!(seal_password_with_bin(&mock, &seal_dir, "../root", "secret").is_err());
    assert!(seal_password_with_bin(&mock, &seal_dir, "randy", "").is_err());
    assert!(seal_password_with_bin(&mock, &seal_dir, "randy", "bad\0pass").is_err());
}

#[test]
fn seals_with_strict_permissions_falls_back_to_host_key_and_unseals_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mock = write_mock_systemd_creds(dir.path(), true);
    let seal_dir = dir.path().join("seal");

    assert_eq!(unseal_password_with_bin(&mock, &seal_dir, "randy").unwrap(), None);

    seal_password_with_bin(&mock, &seal_dir, "randy", "s3cr3t-pass!").unwrap();

    let dir_mode = fs::metadata(&seal_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    let cred = cred_path(&seal_dir, "randy").unwrap();
    let file_mode = fs::metadata(&cred).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);

    let restored = unseal_password_with_bin(&mock, &seal_dir, "randy").unwrap().unwrap();
    assert_eq!(restored.as_str(), Some("s3cr3t-pass!"));
}

#[test]
fn refuses_symlink_credential_file() {
    let dir = tempfile::tempdir().unwrap();
    let mock = write_mock_systemd_creds(dir.path(), false);
    let seal_dir = dir.path().join("seal");
    fs::create_dir_all(&seal_dir).unwrap();
    let decoy = dir.path().join("decoy");
    fs::write(&decoy, b"--name=neodesk-keyring-randy\nsecret").unwrap();
    std::os::unix::fs::symlink(&decoy, cred_path(&seal_dir, "randy").unwrap()).unwrap();

    assert!(unseal_password_with_bin(&mock, &seal_dir, "randy").is_err());
}
