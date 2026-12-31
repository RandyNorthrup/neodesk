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

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0_u8; len];
    if len > 0 {
        let mut f = fs::File::open("/dev/urandom").expect("open /dev/urandom");
        f.read_exact(&mut buf).expect("read /dev/urandom");
    }
    buf
}

fn random_digits(len: usize) -> String {
    random_bytes(len).into_iter().map(|b| char::from(b'0' + (b % 10))).collect()
}

fn different_digits(existing: &str) -> String {
    existing.bytes().map(|b| char::from(b'0' + (((b - b'0') + 1) % 10))).collect()
}

fn random_ascii_secret(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!@#";
    random_bytes(len).into_iter().map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()])).collect()
}

#[test]
fn sha256_and_pbkdf2_match_official_test_vectors() {
    // NIST FIPS 180-4 SHA-256("abc")
    assert_eq!(hex_encode(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    // Official RFC 6070 / RFC 7914 PBKDF2-HMAC-SHA256 vectors loaded from fixture data.
    let fixture_path = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("tests/rfc6070_vectors.txt");
    let raw = fs::read_to_string(&fixture_path).expect("read rfc6070_vectors.txt");
    let mut count = 0_usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        assert_eq!(parts.len(), 4, "malformed vector line: {trimmed}");
        let iters: u32 = parts[2].parse().expect("iterations");
        let mut dk = [0_u8; 32];
        pbkdf2_hmac_sha256(parts[0].as_bytes(), parts[1].as_bytes(), iters, &mut dk);
        assert_eq!(hex_encode(&dk), parts[3]);
        count += 1;
    }
    assert_eq!(count, 3);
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
    assert!(is_valid_username("alex"));
    assert!(is_valid_username("dev_user-1"));

    let valid_pin = random_digits(4);
    let wrong_pin = different_digits(&valid_pin);

    let dir = tempfile::tempdir().unwrap();
    let rec = create_record(PinKind::Pin4, &valid_pin, 1000).unwrap();
    let rec_path = record_path(dir.path(), "alex").unwrap();
    let m_path = meta_path(dir.path(), "alex").unwrap();
    fs::write(&rec_path, render_record(&rec)).unwrap();
    fs::write(&m_path, render_meta(PinMeta { enabled: true, kind: PinKind::Pin4 })).unwrap();

    assert_eq!(read_pin_meta(dir.path(), "alex"), Some(PinMeta { enabled: true, kind: PinKind::Pin4 }));
    assert_eq!(verify_user_pin(dir.path(), "nobody", &valid_pin, 100), PinVerifyOutcome::NoPin);
    assert_eq!(verify_user_pin(dir.path(), "../alex", &valid_pin, 100), PinVerifyOutcome::NoPin);

    // 4 mismatches leave 1 attempt; 5th triggers 300s lockout.
    for attempt in 1..MAX_FAILED_ATTEMPTS {
        assert_eq!(
            verify_user_pin(dir.path(), "alex", &wrong_pin, 1000),
            PinVerifyOutcome::Mismatch { remaining_attempts: MAX_FAILED_ATTEMPTS - attempt }
        );
    }
    assert_eq!(
        verify_user_pin(dir.path(), "alex", &wrong_pin, 1000),
        PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS }
    );
    // Even the right PIN is blocked during the lockout window.
    assert_eq!(
        verify_user_pin(dir.path(), "alex", &valid_pin, 1100),
        PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS - 100 }
    );
    // After cooldown expires, the correct PIN matches and resets counters.
    assert_eq!(verify_user_pin(dir.path(), "alex", &valid_pin, 1000 + LOCKOUT_SECONDS + 1), PinVerifyOutcome::Matched);
    let after = parse_record(&fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!((after.failed_attempts, after.locked_until_unix), (0, 0));
}

#[test]
fn unlock_gnome_keyring_speaks_exact_wire_protocol_for_ok_and_denied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock = dir.path().join("control");
    let listener = UnixListener::bind(&sock).expect("bind unix socket");

    let good_secret = random_ascii_secret(12);
    let bad_secret = format!("{good_secret}x");
    let expected_secret = good_secret.clone();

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

            let rc = if pw == expected_secret { GKD_CONTROL_RESULT_OK } else { GKD_CONTROL_RESULT_DENIED };
            assert_eq!(rc, expected_rc);
            let mut reply = Vec::with_capacity(8);
            reply.extend_from_slice(&8u32.to_be_bytes());
            reply.extend_from_slice(&rc.to_be_bytes());
            conn.write_all(&reply).expect("reply");
        }
    });

    assert_eq!(unlock_gnome_keyring(&sock, &good_secret).expect("ok"), UnlockOutcome::Unlocked);
    assert_eq!(unlock_gnome_keyring(&sock, &bad_secret).expect("denied"), UnlockOutcome::Denied);
    server.join().expect("server thread");
}

#[test]
fn refuses_symlink_and_handles_missing_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-control");
    let sample_secret = random_ascii_secret(10);
    assert_eq!(unlock_gnome_keyring(&missing, &sample_secret).expect("missing"), UnlockOutcome::Unavailable);

    let target = dir.path().join("real");
    let _listener = UnixListener::bind(&target).expect("bind");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    assert!(unlock_gnome_keyring(&link, &sample_secret).is_err());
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

    let valid_secret = random_ascii_secret(10);
    let empty_secret = random_ascii_secret(0);
    let mut nul_secret = random_ascii_secret(4);
    nul_secret.push('\0');
    nul_secret.push_str(&random_ascii_secret(4));

    assert!(cred_path(&seal_dir, "../root").is_none());
    assert!(cred_path(&seal_dir, "BadUser").is_none());
    assert!(seal_password_with_bin(&mock, &seal_dir, "../root", &valid_secret).is_err());
    assert!(seal_password_with_bin(&mock, &seal_dir, "alex", &empty_secret).is_err());
    assert!(seal_password_with_bin(&mock, &seal_dir, "alex", &nul_secret).is_err());
}

#[test]
fn seals_with_strict_permissions_falls_back_to_host_key_and_unseals_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mock = write_mock_systemd_creds(dir.path(), true);
    let seal_dir = dir.path().join("seal");

    assert_eq!(unseal_password_with_bin(&mock, &seal_dir, "alex").unwrap(), None);

    let secret = random_ascii_secret(14);
    seal_password_with_bin(&mock, &seal_dir, "alex", &secret).unwrap();

    let dir_mode = fs::metadata(&seal_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    let cred = cred_path(&seal_dir, "alex").unwrap();
    let file_mode = fs::metadata(&cred).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);

    let restored = unseal_password_with_bin(&mock, &seal_dir, "alex").unwrap().unwrap();
    assert_eq!(restored.as_str(), Some(secret.as_str()));
}

#[test]
fn refuses_symlink_credential_file() {
    let dir = tempfile::tempdir().unwrap();
    let mock = write_mock_systemd_creds(dir.path(), false);
    let seal_dir = dir.path().join("seal");
    fs::create_dir_all(&seal_dir).unwrap();
    let decoy = dir.path().join("decoy");
    fs::write(&decoy, b"--name=neodesk-keyring-alex\nsecret").unwrap();
    std::os::unix::fs::symlink(&decoy, cred_path(&seal_dir, "alex").unwrap()).unwrap();

    assert!(unseal_password_with_bin(&mock, &seal_dir, "alex").is_err());
}
