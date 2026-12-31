# Security & Enterprise Hardening

NeoDesk is built with strict memory safety, privilege separation, and zero-trust boundary validation across the entire Rust workspace.

---

## Memory & Code Safety

- **`unsafe_code = "deny"`** enforced at the Cargo workspace level across all primary Rust crates (`neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-explorer-core`, `neodesk-core`, `neodesk-services`, `neodesk-indexer`, `neodesk-helper`, `neodesk-lock`, `neodesk-greeter`, etc.).
- **Zero `unwrap` / `expect` / `panic`** linted as warnings/errors in production code (`clippy::pedantic`, `-D warnings`).
- **Audited Minimal FFI:** C libraries (`libwireplumber`, Linux PAM, `ext-session-lock-v1`) live in tiny, dedicated boundary crates (`wp-sys`, `neodesk-pam`, `gtk4-session-lock`).
- **Untrusted Text Is Plain Text:** Window titles, file names, notifications, SSIDs, and Bluetooth device names are never interpreted as markup or passed into shell commands.

---

## NSA CNSA 2.0 & Post-Quantum Cryptography

NeoDesk OS ships compliant with **NSA CNSA 2.0** and **NIST FIPS 203–205** post-quantum cryptography defaults out of the box:

- **TLS 1.3 & SSH:** OpenSSL (`X25519MLKEM768` / `ML-KEM-1024`) and OpenSSH (`mlkem768x25519-sha256` + `sntrup761x25519-sha512`, `aes256-gcm`, `chacha20-poly1305`) hybrid post-quantum key exchange enabled by default.
- **Full-Disk Encryption + Non-Lockout Recovery Keys:** Optional **LUKS2 AES-256-XTS (512-bit key) + SHA-512 + Argon2id** in `neodesk-installer`, automatically enrolling a cryptographically random **256-bit Recovery Key** saved `0600` to `~/Desktop/NeoDesk-Recovery-Key.txt` with a clear disclaimer to move it off-device.
- **Signed Package Repositories & ISO Checksums:** `[neodesk]` packages, `neodesk.db`, and `neodesk.files` are signed with Ed25519 PGP + NIST FIPS 204 ML-DSA-87 (`neodesk-keyring`, enforced via `SigLevel = Required DatabaseRequired` with fail-closed R2 immutability and an isolated CI signing job), Microsoft Store MSIX payloads are verified against the pinned Microsoft Root Certificate Authority 2011 (`microsoft-root-2011.pem`) + SHA-256 digests, and ISO builds emit `SHA512SUMS`.
- **Guest Account Isolation:** Optional Guest sessions run without `wheel`/`sudo` privileges and wipe `/home/guest` automatically on boot via `/etc/tmpfiles.d/neodesk-guest.conf`.

---

## Privilege Separation & Sandboxing

| Boundary | Protection Mechanism |
|---|---|
| **Thumbnail Generation** | Runs external thumbnailers exclusively inside **`bubblewrap` + `libseccomp`** (no network, read-only input, isolated filesystem). |
| **Privileged System Writes** | All root-level operations go through `/usr/lib/neodesk/neodesk-helper` gated by **Polkit** (`org.neodesk.helper.policy`) with strict argument validation — never raw shell interpolation. |
| **Lock & Login Authentication (`neodesk-lock`, `neodesk-greeter`, `pam_neodesk_pin.so`)** | Isolated native Wayland **`ext-session-lock-v1`** lock screen and silent `neodesk-comp --greeter --quiet` login screen backed by Linux **PAM**, `faillock` rate-limiting, optional **`fprintd`** Touch ID, optional **Login & Lock PIN** (`4-digit`, `6-digit`, or `alphanumeric` with letters) hashed with pure-Rust FIPS 180-4 SHA-256 + RFC 2898 PBKDF2-HMAC-SHA256 (`600,000` rounds, 5-attempt lockout, stdin-only secret transfer, `0640` hash storage), and `systemd-creds` sealed automatic login keyring unlock for Touch ID & PIN logins. |
| **Encrypted Drive Restore (`neodesk-helper migrate-*`)** | BitLocker (`cryptsetup --type bitlk --readonly`), FileVault 2, and LUKS/LUKS2 recovery keys or passphrases are piped strictly over **stdin** (never argv or logs), source drives are always mounted strictly **read-only (`ro,nosuid,nodev`)**, symlinks are skipped to prevent symlink-escape reads, and restored `.ssh` / `.gnupg` folders receive strict `0700` / `0600` permissions automatically. |
| **Archive Safety** | Native `.zip` and `.tar.zst` helpers in `neodesk-explorer-core` reject zip-slip path traversal (`..` and absolute target paths). |
| **Private IPC & Data** | Unix sockets (`neodesk-warm.sock`, `neodesk-indexer.sock`, `neodesk-explorer.sock`) live in `$XDG_RUNTIME_DIR` with **`0600`** permissions. Clipboard history (`clipboard.db`) and Notes SQLite stores are created **`0600`**. |
| **Secrets & Credentials** | Wi-Fi and VPN passwords stay strictly in your Secret Service login keyring (`libsecret`), never in plaintext config files. |

---

## Privacy Guarantees

- **Zero Telemetry:** NeoDesk sends zero analytics, crash pings, or update checks.
- **Opt-Out Web Features:** Spotlight Launcher web suggestions (`web_suggestions = false`), Chromium local history lookup (`browser_history = false`), and captive-portal browser popups (`open_login_pages = false`) can all be disabled in `config.toml` or Settings → Search & Privacy.
- **Local-Only Captures:** Screenshots and screen recordings are written owner-only to `~/Pictures/Screenshots` and never leave your machine.

---

## Ad Blocker

NeoDesk blocks ads and trackers by name for the whole system: browsers, Linux apps, Windows apps, Android apps, and devices on the hotspot. Switch it on or off in the Top Bar's network flyout or in **Settings → Network**; it is off until then, needs no password for administrators, and takes effect at once.

- **How it works:** `neodesk-adblock.service` answers `systemd-resolved` before every lookup. A name on the block list does not resolve; every other name goes to the network's own DNS servers, or to the encrypted DNS provider chosen in Settings, as before. `systemd-resolved`'s own fallback servers (Quad9, Cloudflare, Google) and LLMNR are off.
- **It cannot take the network down:** the service runs without rights and without network access. If it stops or hangs, it is started again, and lookups go on without it in the meantime.
- **The block list** is [AdGuard's DNS filter](https://github.com/AdguardTeam/AdGuardSDNSFilter) (GPL-3.0). NeoDesk comes with a copy, so it works from the first start, and `neodesk-adblock-update.timer` fetches a new one every week while the ad blocker is on. A list that is broken, much shorter, or that blocks names people need is refused.
- **Allowed sites:** a site that does not work with the ad blocker can be allowed in Settings, with everything below its name (`www.` in front of a site's name is left out). The names are in `/etc/neodesk/adblock-allowed`.
- **What it cannot block:** ads that come from the same name as the content, such as YouTube's video ads, and apps that bring their own encrypted DNS. Firefox brings its own in some countries, but uses the computer's DNS in NeoDesk (`/etc/firefox/defaults/pref/neodesk.js`), unless a provider is chosen in Firefox's settings.

From a terminal:

```sh
sudo /usr/lib/neodesk/neodesk-helper adblock on                         # or: off
sudo /usr/lib/neodesk/neodesk-helper adblock-allow shop.example.com     # or: adblock-disallow
systemctl status neodesk-adblock.service
```

---

## Automated Security Gates & OpenSSF Best Practices

Every push and pull request runs:
- **Rust:** `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, full workspace `cargo test` (`1,500+` Rust tests), and `cargo llvm-cov` statement coverage tracking (`just coverage-rust`, `90.66%` core line coverage)
- **Static & Supply Chain:** GitHub `CodeQL` (`0` open alerts), `semgrep`, `gitleaks`, `osv-scanner`, `pip-audit --require-hashes`, `actionlint`, `zizmor --offline --min-severity=low`, `shellcheck`, `ruff` (`ALL`), `mypy --strict`, `vulture`, and workspace-wide `cargo-deny check` (`just deny`)
- **Dynamic Analysis & Continuous Fuzzing:** C AddressSanitizer + UndefinedBehaviorSanitizer + `-D_FORTIFY_SOURCE=2` + `-fstack-protector-strong` (`just sanitizers` & CI `sanitizers` job), deterministic adversarial parser mutation fuzzing (`just fuzz-smoke` / [`.github/workflows/fuzz.yml`](https://github.com/RandyNorthrup/neodesk/blob/main/.github/workflows/fuzz.yml)), and 6 dedicated `libFuzzer` + ASan targets in [`fuzz/`](https://github.com/RandyNorthrup/neodesk/tree/main/fuzz)
- **OpenSSF Scorecard & Signed Releases:** Continuous SARIF Scorecard publishing ([`.github/workflows/scorecard.yml`](https://github.com/RandyNorthrup/neodesk/blob/main/.github/workflows/scorecard.yml)), reproducible `SOURCE_DATE_EPOCH` builds, SLSA v1.0 provenance attestations, and CycloneDX 1.6 SBOMs
- **Red Drills:** Automated defect-injection suite (`362/362` green) proving every acceptance gate fails when its invariant is broken
- **Isolated Testing:** Every test and drill runs in a private PID namespace (`packaging/test-scope.sh`) with private `HOME`, `XDG_RUNTIME_DIR`, headless `neodesk-comp`, and private D-Bus so tests can never touch the host desktop session.

### Security & Governance Documentation
- **Vulnerability Disclosure:** [`SECURITY.md`](https://github.com/RandyNorthrup/neodesk/blob/main/SECURITY.md) (GitHub Private Vulnerability Reporting, `<= 48h` acknowledgment SLA)
- **Formal Security Assurance Case & Threat Model:** [`docs/security/assurance-case.md`](https://github.com/RandyNorthrup/neodesk/blob/main/docs/security/assurance-case.md)
- **OpenSSF Best Practices (Passing / Silver / Gold) & Scorecard Evidence:** [`docs/openssf-gold-checklist.md`](https://github.com/RandyNorthrup/neodesk/blob/main/docs/openssf-gold-checklist.md)
- **Governance, Maintainers, Contributing (DCO 1.1) & Code of Conduct:** [`GOVERNANCE.md`](https://github.com/RandyNorthrup/neodesk/blob/main/GOVERNANCE.md), [`MAINTAINERS.md`](https://github.com/RandyNorthrup/neodesk/blob/main/MAINTAINERS.md), [`CONTRIBUTING.md`](https://github.com/RandyNorthrup/neodesk/blob/main/CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](https://github.com/RandyNorthrup/neodesk/blob/main/CODE_OF_CONDUCT.md)
