# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable Compatibility Index for ALL apps, platforms, and hardware** — covering bare-metal verified **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`), **Android apps** (`.apk`, `.xapk`, `.apkm`, `.apks` with ARM translation & GApps), **macOS & Apple ecosystem integration** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, iTunes + USB iPhone, Target Drive Mode for Finder/iOS/iPadOS), **Native Linux apps**, **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Submit a Compatibility Report or Problem:** [Open Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml)
- **Full Bare-Metal Visual Showcase:** [Certified Apps Showcase](Certified-Apps-Showcase)
- **500-App `winget` & `choco` Ledger:** [Certified 500 Apps](Certified-500-Apps)

---

## Compatibility Tiers

| Tier | Meaning |
|---|---|
| **Perfect / Certified** | Installs and runs bare-metal natively on NeoDesk OS with full functionality, hardware acceleration, and zero workarounds. |
| **Playable / Works** | Runs reliably for day-to-day use with minor non-blocking UI or optional-feature limitations. |
| **Needs Workaround** | Runs after applying documented configuration or driver toggles (tracked for automatic NeoDesk recipe integration). |
| **Known Issue** | Reproducible bug or crash currently under investigation — click **Report Issue** to attach logs or hardware details. |

---

## How to Submit a New Report or Problem

Click **+ Submit / Report Problem** on the [Compatibility Index](https://randynorthrup.github.io/neodesk/) (or click **Report Issue** on any entry row) to open the pre-filled GitHub Compatibility Report form for any **Windows**, **Android**, **macOS / Apple**, **Native Linux**, **Hardware**, or **Console** title or device.
