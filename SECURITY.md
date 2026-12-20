# Security Policy

## Supported Versions

Security updates and patches are actively released for the current minor release line and `main`:

| Version | Supported |
| :--- | :---: |
| `0.2.x` / `main` | Yes |
| `< 0.2.0` | No (upgrade to latest `0.2.x`) |

## Reporting a Vulnerability

Please report suspected security vulnerabilities **privately** using GitHub Private Vulnerability Reporting:

- **Private Advisory Portal:** https://github.com/RandyNorthrup/neodesk/security/advisories/new

**Do not open a public GitHub issue, pull request, or discussion for an undisclosed security vulnerability.**

Include:
1. Affected NeoDesk version (`neodesk --version` or commit hash).
2. Component affected (e.g., `neodesk-comp`, `neodesk-helper`, `neodesk-pam`, `neodesk-explorer`, `neodesk-compat`).
3. Step-by-step reproduction or minimal proof of concept.
4. Impact assessment (local privilege escalation, sandbox escape, memory corruption, secret leak, etc.).

## Response & Disclosure Timeline (SLA)

- **Acknowledgment:** Within **48 hours** of receipt.
- **Triage & Severity Assessment:** Within **7 calendar days**, including confirmation of reproducibility and CVSS severity.
- **Remediation & Coordinated Disclosure:** Target patch release within **30 days** for Critical/High findings and **90 days** maximum coordinated disclosure window, published with a GitHub Security Advisory (GHSA / CVE where applicable), a `CHANGELOG.md` security entry, and credit to the reporter unless anonymity is requested.

## Verifying Official Releases

All official tagged releases (`vX.Y.Z`) published via `.github/workflows/release.yml` include:
- `SHA256SUMS` for source tarballs, `.pkg.tar.zst` Arch packages, `PKGBUILD`, and `release-manifest.json`.
- A **CycloneDX 1.6 SBOM** (`neodesk-<version>.cdx.json`) generated directly from `Cargo.lock`.
- **SLSA v1.0 Build Provenance** and **SBOM Attestations** signed via GitHub Actions OIDC (`actions/attest-build-provenance` + `actions/attest`).

Verify any downloaded release artifact before installing:

```bash
sha256sum -c SHA256SUMS
gh attestation verify neodesk-<version>-1-x86_64.pkg.tar.zst --repo RandyNorthrup/neodesk
```

## Security Architecture & Scope Notes

### What Users Can Expect

- **Memory Safety (`unsafe_code = "deny"`):** All 25 application & core Rust crates deny `unsafe` at compile time (`Cargo.toml`); minimal FFI boundary crates (`neodesk-pam`, `wp-sys`, `wp`, `gtk4-session-lock`) isolate C ABI bindings and are audited separately.
- **Strict Privilege Separation:** NeoDesk runs entirely as the unprivileged user. The sole privileged binary, `neodesk-helper`, executes via Polkit with strictly validated subcommands and zero shell interpolation.
- **Socket & Secret Hygiene:** Runtime IPC sockets live in `$XDG_RUNTIME_DIR` with `0600` permissions. Sensitive ledgers/configs use `0600` permissions; Wi-Fi, VPN, SMB, and calendar credentials are stored in the system login keyring via `libsecret` (never plaintext files).
- **Sandboxed Untrusted Parsing:** File Explorer thumbnailers execute inside `bubblewrap` + `libseccomp` (`bwrap --unshare-all --clearenv`); archives enforce strict zip-slip/path-traversal containment; Windows/ROM/APK/package-manager parsers run in pure safe Rust with continuous mutation fuzzing.
- **Cryptography & Post-Quantum Agility:** NeoDesk implements zero custom cryptographic primitives and vendors no private TLS stack. All HTTPS traffic delegates to system `libsoup3` / `glib-networking` / `gnutls` / `OpenSSL` (TLS 1.3 + NSA CNSA 2.0 / NIST FIPS 203 ML-KEM hybrid key exchange); local login/lock PINs use OS CSPRNG `/dev/urandom` salts with PBKDF2-SHA256 and constant-time comparison.
- **Network Transparency & Privacy:** Zero telemetry or hidden background phone-home. Optional web search suggestions in Spotlight query the configured suggestion provider only when explicitly enabled. Captive portal sign-in opens `http://neverssl.com/` only when NetworkManager reports a captive portal.

### What Users Cannot Expect (Out of Scope / Residual Risk)

- **Untrusted Native or Windows Executables:** When a user intentionally runs an untrusted third-party Linux binary or Windows `.exe`/`.msi` installer, that application executes in user space with the user's normal file-access privileges (required for real file/hardware compatibility) unless explicitly launched inside an external sandbox or container.
- **Unprotected Physical or Firmware Access:** NeoDesk's lock screen (`neodesk-lock`) and PAM PIN protect an active session, but cannot prevent offline disk extraction or evil-maid tampering unless the user enables hardware Secure Boot and LUKS full-disk encryption during installation.
- **Upstream Kernel, Driver & Proprietary App Vulnerabilities:** NeoDesk ships timely OS updates via `[neodesk]` and Arch repositories, but cannot guarantee immunity against undisclosed zero-day flaws in the Linux kernel, GPU drivers, Wayland/GTK dependencies, Wine/Proton, or closed-source third-party apps.
- **Compromised Root Account:** Any process that already holds `root` or `CAP_SYS_ADMIN` privileges on the host can bypass user-space desktop controls.

See [`docs/security/assurance-case.md`](docs/security/assurance-case.md) for the complete formal security assurance case and threat model.
