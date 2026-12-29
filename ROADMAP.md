# NeoDesk OS Roadmap (2026–2028)

This roadmap describes what **NeoDesk OS** intends to build and deliver over the next 12–18 months (`v0.2.x` → `v0.3.0` → `v1.0.0`), as well as what the project explicitly does **not** intend to do.

---

## Planned Milestones (Next 12–18 Months)

### `v0.2.x` — Stability, Supply Chain, Native App Stores & Community Readiness (`v0.2.8` Shipped 2026-12-26; `v0.2.9` In Progress)
- **Signed Package Repo & Cryptographic Releases — Completed (`v0.2.8`):** Shipped mandatory Ed25519 PGP + NIST FIPS 204 ML-DSA-87 repository signing (`neodesk-keyring`, `SigLevel = Required DatabaseRequired`, `neodesk.files.sig`, isolated CI signing job, fail-closed R2 immutability) alongside keyless Sigstore `cosign` bundles, SLSA v1.0 provenance, and CycloneDX 1.6 SBOMs.
- **Core Test Coverage (`>= 90%`) — Completed (`90.66%`):** Expanded unit, property, and malformed-input parser test coverage across `neodesk-core`, `neodesk-explorer-core`, and `neodesk-compat-core` past the `90%` floor (`--fail-under-lines 90` enforced in `justfile` and Docker CI), satisfying OpenSSF Best Practices Gold `test_statement_coverage90` (closes `#93`).
- **Native Windows 11 Microsoft Store, Android App Sync, OAuth Calendar & Reminders — Completed (`v0.2.8`–`v0.2.9`):** Shipped standalone Windows 11 Fluent/Mica Microsoft Store (`--msstore-app`, live MSA OAuth, SHA-256 Win32 + CA-pinned MSIX FE3), Android app sync (`522` deduplicated Android apps opened on Waydroid, scheduled to expire as Waydroid is replaced by direct-on-Linux ATL in `#182`; `15,722` unique fleet apps checked across automated window-open/clean-CLI harnesses), OS-wide Google & Microsoft OAuth Calendar + full Reminders lifecycle (create, notify, snooze, complete, dismiss), `neodesk diag` privacy-sanitized diagnostics dumper, and inline horizontal sliding tray chevron drawer (`‹`/`›`).
- **Co-Maintainer Onboarding (`bus_factor >= 2`):** Onboard at least one independent co-maintainer and activate mandatory two-person non-author PR review (`GOVERNANCE.md`) for OpenSSF Best Practices Gold.
- **Expanded Localization & Input Layouts — Completed:** Shipped 6 native UI string bundles (`en`, `es`, `fr`, `de`, `ja`, `ko` in `neodesk-core::i18n`, closes `#92`) and 5 native On-Screen Keyboard layouts (`QWERTY`, `AZERTY`, `QWERTZ`, `Dvorak`, `Colemak` with persistent layout selector in `neodesk-shell`, closes `#91`).

### `v0.3.0` — Multi-Architecture, XR & Desktop Polish (Q2–Q3 2027)
- **First-Class ARM64 / Apple Silicon Hardware Support:** Expand `aarch64` CI packaging and native GPU/audio/power hardware certification alongside `x86_64`.
- **Native Wayland Compositor & HDR Polish:** Refine fractional scaling, 10-bit/HDR output pipelines, multi-GPU hotplug, and zero-flicker XWayland/Wine frame presentation in `neodesk-comp`.
- **Expanded Bare-Metal Windows App & PCVR Matrix:** Keep `winget`, Chocolatey, Office C2R, ClickOnce, and SteamVR/OpenXR hardware passthrough (`neodesk-compat`, `neodesk-vr-bridge`) continuously certified against upstream Wine/DXVK/VKD3D-Proton releases.
- **Native Screenshot Inline Annotate & Crop — Completed:** Shipped native inline frosted-glass crop and markup editor (`Pen`, `Arrow`, `Box`, `Redact` mosaic, `Crop`, 4 color swatches, `Undo`/`Ctrl+Z`, `Copy`, atomic `Save`) directly inside `neodesk-shell`'s screenshot thumbnail flow (`crates/neodesk-shell/src/screenshot/annotate.rs`).

### `v1.0.0` — Long-Term Stable Desktop & OS Release (Q4 2027 – Q1 2028)
- **Frozen IPC & Config Schemas:** Guarantee backwards-compatible `~/.config/neodesk/*.toml` schemas and `neodesk` CLI/IPC contracts with automatic lossless migration.
- **Enterprise & Accessibility Certification:** Complete full AT-SPI screen-reader audits across every native GTK 4 app, declarative fleet provisioning profiles, and reproducible offline/online live ISO pipelines.
- **OpenSSF Best Practices Gold & Scorecard `>= 9.5/10`:** Sustain independent multi-maintainer governance, signed releases/tags, continuous fuzzing, and zero-alert CodeQL/SAST gates.

---

## What NeoDesk Explicitly Does NOT Intend to Do

To preserve simplicity, speed, security, and maintainability, NeoDesk intentionally stays out of scope for the following:

1. **No X11 / Xorg Session Support:** NeoDesk is a pure Wayland compositor (`neodesk-comp`) and desktop shell. Legacy X11 window management will not be added (legacy X11/Windows apps run via rootless `XWayland`).
2. **No VM / Hypervisor Windows Emulation:** NeoDesk runs Windows software natively on bare metal via tuned Wine/Proton/DXVK/VKD3D-Proton and real hardware passthrough — never inside heavyweight Windows VMs or RDP wrappers.
3. **No Telemetry, Tracking, or Mandatory Cloud Accounts:** NeoDesk will never collect usage analytics, phone home without user action, or require an online account to log in or use the OS.
4. **No Electron or Web-Wrapper Core Shell Components:** The compositor, dock, bar, launcher, settings, lock screen, greeter, File Explorer, and core apps remain 100% pure native Rust + GTK 4.
5. **No Custom Cryptographic Primitives:** NeoDesk will never invent custom ciphers, hashes, or TLS stacks; all cryptography delegates to audited OS libraries (OpenSSL/GnuTLS/libsoup3/libsecret/PAM).
6. **No Non-Arch Base OS Forks:** The standalone OS ISO and update repository target Arch Linux (`pacman`/`PKGBUILD`) as a clean rolling foundation rather than maintaining parallel Debian/RPM distro forks.

---

## Tracking & Contributing

- Live development tracking: [`TRACKER.md`](TRACKER.md)
- Release history: [`CHANGELOG.md`](CHANGELOG.md)
- Starter issues for new contributors: [`good first issue`](https://github.com/RandyNorthrup/neodesk/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22)
- Governance & co-maintainer path: [`GOVERNANCE.md`](GOVERNANCE.md) & [`CONTRIBUTING.md`](CONTRIBUTING.md)
