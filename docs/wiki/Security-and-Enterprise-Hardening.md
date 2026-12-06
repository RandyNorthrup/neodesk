# Security & Enterprise Hardening

NeoDesk is built with strict memory safety, privilege separation, and zero-trust boundary validation across the entire Rust workspace.

---

## Memory & Code Safety

- **`unsafe_code = "deny"`** enforced at the Cargo workspace level across all primary Rust crates (`neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-explorer-core`, `neodesk-core`, `neodesk-services`, `neodesk-indexer`, `neodesk-helper`, `neodesk-lock`, `neodesk-greeter`, etc.).
- **Zero `unwrap` / `expect` / `panic`** linted as warnings/errors in production code (`clippy::pedantic`, `-D warnings`).
- **Audited Minimal FFI:** C libraries (`libwireplumber`, Linux PAM, `ext-session-lock-v1`) live in tiny, dedicated boundary crates (`wp-sys`, `neodesk-pam`, `gtk4-session-lock`).
- **Untrusted Text Is Plain Text:** Window titles, file names, notifications, SSIDs, and Bluetooth device names are never interpreted as markup or passed into shell commands.

---

## Privilege Separation & Sandboxing

| Boundary | Protection Mechanism |
|---|---|
| **Thumbnail Generation** | Runs external thumbnailers exclusively inside **`bubblewrap` + `libseccomp`** (no network, read-only input, isolated filesystem). |
| **Privileged System Writes** | All root-level operations go through `/usr/lib/neodesk/neodesk-helper` gated by **Polkit** (`org.neodesk.helper.policy`) with strict argument validation — never raw shell interpolation. |
| **Lock Screen (`neodesk-lock`)** | Isolated native process using Wayland **`ext-session-lock-v1`**, Linux **PAM** (`/etc/pam.d/neodesk-lock`), `faillock` rate-limiting, and optional **`fprintd`** Touch ID. |
| **Archive Safety** | Native `.zip` and `.tar.zst` helpers in `neodesk-explorer-core` reject zip-slip path traversal (`..` and absolute target paths). |
| **Private IPC & Data** | Unix sockets (`neodesk-warm.sock`, `neodesk-indexer.sock`, `neodesk-explorer.sock`) live in `$XDG_RUNTIME_DIR` with **`0600`** permissions. Clipboard history (`clipboard.db`) and Notes SQLite stores are created **`0600`**. |
| **Secrets & Credentials** | Wi-Fi and VPN passwords stay strictly in your Secret Service login keyring (`libsecret`), never in plaintext config files. |

---

## Privacy Guarantees

- **Zero Telemetry:** NeoDesk sends zero analytics, crash pings, or update checks.
- **Opt-Out Web Features:** Spotlight Launcher web suggestions (`web_suggestions = false`), Chromium local history lookup (`browser_history = false`), and captive-portal browser popups (`open_login_pages = false`) can all be disabled in `config.toml` or Settings → Search & Privacy.
- **Local-Only Captures:** Screenshots and screen recordings are written owner-only to `~/Pictures/Screenshots` and never leave your machine.

---

## Automated Security Gates (CI)

Every pull request runs:
- **Rust:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (914 Rust tests)
- **Static & Supply Chain:** `bandit`, `semgrep`, `gitleaks`, `osv-scanner`, `pip-audit`, `actionlint`, `zizmor`, `shellcheck`, `ruff` (`ALL`), `mypy --strict`, `vulture`, `deptry`
- **Red Drills:** Automated defect-injection suite proving every acceptance gate fails when its invariant is broken
- **Isolated Testing:** Every test and drill runs in a private PID namespace (`packaging/test-scope.sh`) with private `HOME`, `XDG_RUNTIME_DIR`, headless Sway, and private D-Bus so tests can never touch the host desktop session.

To report a security vulnerability, see [SECURITY.md](https://github.com/RandyNorthrup/neodesk/blob/main/SECURITY.md).
