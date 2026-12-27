# NeoDesk OS Security Assurance Case

This document provides the formal security assurance case and threat model for **NeoDesk OS** in accordance with OpenSSF Best Practices (Silver & Gold `assurance_case` criteria).

## 1. Security Objectives & Top-Level Claims

NeoDesk OS is a pure-Rust + GTK 4 Wayland desktop environment and Arch-based operating system. Its security architecture is anchored on six top-level claims:

| ID | Security Claim | Enforcement Mechanism |
| :--- | :--- | :--- |
| **C1** | **Memory Safety by Construction** | `#![forbid]` / `[workspace.lints.rust] unsafe_code = "deny"` across all 25 core and application crates; minimal audited FFI wrappers isolated in 4 boundary crates (`neodesk-pam`, `wp-sys`, `wp`, `gtk4-session-lock`). |
| **C2** | **Strict Privilege Separation** | The compositor, shell, bar, explorer, store, and compatibility engines run strictly as the unprivileged user. Privileged OS operations execute exclusively through `neodesk-helper` via Polkit with fixed subcommands, strict argument allowlists, and zero shell interpolation. |
| **C3** | **Sandboxed & Memory-Safe Untrusted Input Handling** | File Explorer thumbnailers execute inside `bubblewrap` + `libseccomp` (`bwrap --unshare-all --clearenv`); archives enforce zip-slip path containment; PE/MSI/LNK/ROM/APK/ClickOnce/Office C2R/winget/choco parsers run in safe Rust verified by continuous mutation & libFuzzer fuzzing. |
| **C4** | **Cryptographic & Post-Quantum Integrity** | Zero custom crypto primitives; TLS 1.3 + NSA CNSA 2.0 / NIST FIPS 203 ML-KEM hybrid key exchange inherited from system OpenSSL/GnuTLS/OpenSSH; SHA-256/SHA-512 verification on downloaded packages, runtimes, ClickOnce manifests, and `[neodesk]` Pacman repos; constant-time PBKDF2-SHA256 login PIN verification with OS `/dev/urandom` salts. |
| **C5** | **Secret & Runtime Socket Hygiene** | Runtime IPC and bridge sockets live exclusively under `$XDG_RUNTIME_DIR` with `0600` permissions; sensitive ledgers (`packages.toml`, `network-drives.toml`, `clipboard.db`, `tray-visibility.toml`) use `0600` permissions; user credentials live in the OS login keyring (`libsecret`), never plaintext config files. |
| **C6** | **Verifiable Supply Chain & Reproducible Releases** | Pinned GitHub Actions (40-char commit SHAs), locked dependencies (`Cargo.lock`, `uv.lock`), pinned container digests (`@sha256:...`), `cargo-deny` + `osv-scanner` + `pip-audit` + `gitleaks` + `semgrep` + `CodeQL` + `zizmor`, CycloneDX 1.6 SBOMs, and SLSA v1.0 build-provenance attestations. |

---

## 2. Trust Boundaries & Attack Surfaces

```mermaid
flowchart LR
    Untrusted["Untrusted Files & Network\n(.exe, .msi, .apk, .rom, .zip,\nwinget/choco feeds, thumbnails)"]
    Parsers["Safe-Rust Parsers\n(unsafe_code = deny)\n+ bwrap/seccomp sandbox"]
    UserSession["Unprivileged User Session\n(neodesk-comp, shell, bar,\nexplorer, compat, 0600 IPC)"]
    Helper["Privileged Helper\n(/usr/lib/neodesk/neodesk-helper\nPolkit + strict arg validation)"]
    PAM["PAM & Keyring\n(pam_neodesk_pin.so\nPBKDF2-SHA256 + libsecret)"]

    Untrusted --> Parsers
    Parsers --> UserSession
    UserSession -- "Polkit auth / validated argv" --> Helper
    UserSession -- "gkd-control / libsecret" --> PAM
```

### Boundary-by-Boundary Analysis

1. **Untrusted Media & Executable Thumbnailing (`neodesk-explorer`, `neodesk-compat`):**
   - *Threat:* Malicious images, videos, `.exe`, or `.apk` files triggering memory corruption or host file exfiltration during thumbnail generation.
   - *Controls:* All thumbnailers execute inside `bubblewrap` (`--unshare-all`, `--clearenv`, read-only `/usr`, private empty `$HOME`, `--die-with-parent`) combined with a `libseccomp` syscall filter (`crates/neodesk-explorer-core`). Stateless `--thumbnail` / `--thumbnail-apk` paths run without touching user XDG directories.
   - *Verification:* `sandbox_probe` integration tests + `test_explorer_*` UI/integration suite + `362/362` red drills.

2. **Untrusted Binary & Package Format Parsers (`neodesk-compat-core`):**
   - *Threat:* Crafted PE32/PE32+ `.exe`, OLE2 `.msi`, `.lnk` (`MS-SHLLINK`), console ROM headers, Android `AXML`, Office C2R binary manifests / `regf` hives, ClickOnce XML, `winget` YAML, or Chocolatey Atom/NuSpec XML triggering panics, OOM, integer overflow, or path traversal.
   - *Controls:* Pure safe Rust (`unsafe_code = "deny"`), checked integer arithmetic, bounded file reads (`FULL_READ_LIMIT = 32 MiB`), strict path-traversal rejection (`sanitize_relative_path`, `sanitize_c2r_db_path`, `sanitize_app_id`, `sanitize_shim_name`), SHA-256 verification before execution, and isolated per-app Wine prefixes.
   - *Verification:* Unit tests (`82/82` in `neodesk-compat-core`), mutation parser fuzz tests (`crates/neodesk-compat-core/tests/fuzz_parsers.rs`), and continuous libFuzzer targets (`fuzz/`, `.github/workflows/fuzz.yml`).

3. **Archive Extraction & File Operations (`neodesk-explorer-core`):**
   - *Threat:* Zip-slip (`../../etc/cron.d/...`) or symlink escape during archive extraction.
   - *Controls:* Canonical path containment verification rejecting parent traversal (`..`), absolute paths, and symlink escapes before writing any byte.
   - *Verification:* Dedicated zip-slip & containment unit tests + red drills.

4. **Privileged System Mutations (`neodesk-helper` + Polkit):**
   - *Threat:* Command injection, arbitrary package/disk/path manipulation, or privilege escalation from a compromised unprivileged session.
   - *Controls:* Zero shell execution (`Command::new` with static executable paths and validated argv only); strict regex/character-class allowlists on package names, hostnames, themes, disk block devices (explicitly refusing the running root disk), and user names; Polkit policy actions (`org.neodesk.helper.policy` + scoped `50-neodesk-trusted.rules`).
   - *Verification:* Unit tests + clean-container check (`packaging/arch/check-in-container.sh` asserts `neodesk-helper remove-package "x; rm -rf /"` exits `2`).

5. **Authentication & Credential Storage (`neodesk-pam`, `neodesk-lock`, `neodesk-services`):**
   - *Threat:* Weak PIN hashing, timing side channels, brute-force attacks, or plaintext password leakage.
   - *Controls:* OS CSPRNG `/dev/urandom` per-user salt, PBKDF2-SHA256 key derivation, constant-time MAC comparison, `pam_faillock` lockout (5 failed attempts), `systemd-creds` TPM/host sealing for seamless keyring unlock, and `libsecret` keyring storage for Wi-Fi/VPN/SMB/calendar secrets.
   - *Verification:* `crates/neodesk-pam/tests/pam_crypto.rs` + live `libpam.so.0` verification + CodeQL zero-alert enforcement + `gitleaks` secret scanning.

6. **Compositor, IPC & Hardware Bridges (`neodesk-comp`, `neodesk-shell`, `neodesk-ble-bridge`, `neodesk-usbmux-bridge`):**
   - *Threat:* Unauthorized cross-user IPC access or denial of service via malformed socket messages.
   - *Controls:* All Unix domain sockets live inside user-private `$XDG_RUNTIME_DIR` (`0700`) with explicit `0600` socket permissions; bounded JSON frame reads; zero arbitrary command execution over IPC.
   - *Verification:* Headless compositor integration tests, chaos recovery suite (`tests/integration/test_chaos_recovery.py`), and `semgrep` rules (`semgrep/rules.yml`).

7. **OS Update Repository & Release Supply Chain (`packaging/repo/cloudflare-worker/`, `.github/workflows/release.yml`):**
   - *Threat:* Path traversal on update CDN, tampered packages, compromised GitHub Actions, or vulnerable transitive dependencies.
   - *Controls:* Strict filename/path validation in Cloudflare Worker (9/9 security unit tests), signed Pacman databases & `SHA256SUMS`/`SHA512SUMS`, 40-char SHA-pinned GitHub Actions audited by `zizmor`, Dependabot weekly updates with 7-day cooldown, CycloneDX 1.6 SBOMs, and SLSA v1.0 provenance attestations.
   - *Verification:* `just security-audit`, `just deny`, `CodeQL`, and `OpenSSF Scorecard`.

---

## 3. Continuous Verification Matrix

| Security Verification Layer | Tooling / Location | Cadence |
| :--- | :--- | :--- |
| **Static Analysis (Rust)** | `cargo clippy --workspace --all-targets --locked -- -D warnings`, `unsafe_code = "deny"` | Every push & PR |
| **Static Analysis (Python/Shell/CI)** | `ruff`, `mypy --strict`, `vulture`, `shellcheck`, `shfmt`, `actionlint`, `zizmor`, `semgrep`, `CodeQL` | Every push & PR |
| **Supply-Chain & Secrets** | `cargo-deny`, `osv-scanner`, `pip-audit --require-hashes`, `gitleaks`, `OpenSSF Scorecard` | Every push, PR & weekly |
| **Dynamic Analysis (Sanitizers)** | `clang -fsanitize=address,undefined -D_FORTIFY_SOURCE=2 -fstack-protector-strong` (`just sanitizers`) | Every push & PR |
| **Continuous Fuzzing** | `crates/neodesk-compat-core/tests/fuzz_parsers.rs` + `fuzz/` libFuzzer + `.github/workflows/fuzz.yml` | Every push, PR & weekly |
| **Fault-Injection Red Drills** | `tests/red/drills.py` (362 mutation/defect verification drills) | Every push & PR |
| **Packaging Verification** | `packaging/arch/check-in-container.sh` + `namcap` clean-container build & install | Every push & PR |

---

## 4. 2026 Security Review Record

- **Review Date:** December 2026 (initial 7-boundary audit prior to `v0.2.0`; multi-pass security hardening audit completed for `v0.2.8` / `H259`–`H260`).
- **Reviewer(s):** Lead Maintainer (`@RandyNorthrup`) with automated SAST/DAST/supply-chain verification (`CodeQL` security-extended, `semgrep`, `zizmor`, `cargo-deny`, `osv-scanner`, `pip-audit`, `gitleaks`, `ASan`/`UBSan`, and `libFuzzer`).
- **Scope:** All 7 trust boundaries documented in Section 2 — (1) `bwrap+seccomp` thumbnailer sandboxing, (2) pure-Rust PE/MSI/LNK/ROM/APK/ClickOnce/Office C2R/winget/Chocolatey parsers, (3) archive zip-slip extraction containment, (4) `neodesk-helper` Polkit privilege separation and command-injection allowlists, (5) `neodesk-pam` PBKDF2-SHA256 / `libsecret` / `systemd-creds` authentication and `0600` socket/ledger permissions, (6) Wayland compositor & hardware bridges, and (7) Cloudflare Worker update CDN and GitHub Actions release supply chain.
- **Key Findings Remediated During Review:**
  - Enforced `[workspace.lints.rust] unsafe_code = "deny"` across all 25 core/application crates and isolated C FFI bindings into 4 audited boundary crates.
  - Added path-traversal sanitization (`sanitize_relative_path`, `sanitize_c2r_db_path`, `sanitize_app_id`, `sanitize_shim_name`) and bounded `32 MiB` parser reads in `neodesk-compat-core`, backed by 6 `libFuzzer` targets and continuous mutation fuzzing.
  - Hardened `packaging/repo/cloudflare-worker/` against path traversal with 9 dedicated security unit tests.
  - Eliminated all `zizmor` workflow-injection / excessive-permission findings, pinned every GitHub Action to 40-char commit SHAs, added keyless Sigstore `cosign` + SLSA v1.0 provenance + CycloneDX 1.6 SBOM generation, and brought CodeQL (`actions`, `python`, `rust`, `c-cpp`, `javascript-typescript`, `security-extended`) to `0` open alerts.
  - Added automated `ASan` + `UBSan` + `-D_FORTIFY_SOURCE=2 -fstack-protector-strong` sanitizer testing (`just sanitizers`) and `362` fault-injection red drills (`tests/red/drills.py`).
  - Completed `v0.2.8` multi-pass hardening (`H259`/`H260`): fail-closed all-bus HID keyboard isolation (`71-neodesk-rgb-peripherals.rules`), descriptor-bound Android shared mounts & `O_NOFOLLOW` split-APK staging, Microsoft Root CA 2011 pinned MSIX FE3 SHA-256 verification, UTF-8-safe diagnostics redaction (`neodesk diag`), mandatory Ed25519 PGP + NIST FIPS 204 ML-DSA-87 `[neodesk]` repo signing (`SigLevel = Required DatabaseRequired`, `neodesk.files.sig`, isolated CI signing job, and fail-closed R2 immutability).
- **Outcome:** All security requirements (C1–C6) verified with `0` open Critical/High/Medium findings; next formal review scheduled for `v0.3.0` (or immediately upon any trust-boundary architectural change).
