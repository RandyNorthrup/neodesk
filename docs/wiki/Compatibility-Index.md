# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable 5-GPU Hardware Fleet Universal Compatibility Index for ALL apps, platforms, and hardware** — covering bare-metal verified **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`, `Scoop` Extras / Games / Main / NirSoft / Nonportable / Java), **Android apps** (signed F-Droid `.apk`s via Waydroid, `.xapk`, `.apkm`, `.apks` with ARM translation & GApps), **macOS & Apple ecosystem integration** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, iTunes + USB iPhone, Target Drive Mode for Finder/iOS/iPadOS), **Native Linux apps** (Arch official Wayland GUI & Flathub GTK4/Qt6/Vulkan Flatpaks), **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

Every entry reports **strict, zero-extrapolation per-device evidence** backed by real execution artifacts on each physical machine across our 5-GPU NeoDesk OS hardware fleet (never extrapolated across GPUs — untested device cells stay explicitly `Pending`):
- **Intel UHD 617** — Apple MacBook Air T2 (`Core i5-8210Y`, `2560×1600@2×` Retina, physical iPhone / Samsung S20 Ultra / Elgato Stream Deck MK.2 / Razer Stream Controller / Razer DeathAdder V2 / Logitech Unifying `046d:c52b` / Jabra Link 380 / Logitech C920): flagship stress & functional entries + **`4,857` bare-metal fleet passes (`2,565` GUI)** (including **`525` bare-metal GPU-verified Android 13 GUI apps** + 10/10 Android Hardware I/O matrix + Google Play Store + Microsoft Store Win32/MSIX)
- **Intel Iris Xe** — Lenovo ThinkPad L14 Gen 2 (`Core i5-1135G7`, `1920×1080`, physical Meta Quest 2 USB 3.20 / Akai MPK mini 3): flagship stress & functional entries + **`17,109` bare-metal fleet passes (`8,900` GUI)** across `winget`, `Scoop` (11 buckets), `choco`, Arch official Wayland, Flathub Flatpaks, AppImages, and signed F-Droid Android APKs
- **NVIDIA GeForce GTX 1650 4 GB & GTX 1080 Ti 11 GB** — Acer Aspire TC-865 (`Core i5-8400`, `16 GiB RAM`, proprietary NVIDIA bare-metal Wayland/Vulkan): **`3,750` bare-metal fleet passes (`1,999` GUI)** on GTX 1650 + GTX 1080 Ti (`nvidia-580xx`) verification *(with `20,041` saved replayable recipes)*
- **NVIDIA L40S 48 GB** — AMD EPYC 9124 (`15 vCPU`, `86 GiB RAM`, `46,068 MiB` CUDA / Vulkan): `48` flagship entries verified (`18` stress + `30` verified; **90** total curated flagship entries across the fleet)
- **Combined Verified Index:** **`20,507` unique bare-metal verified fleet apps** (**`10,759` modern GUI** verified via GPU Wayland pixel/layout audit + `9,748` CLI; **`4,323` multi-GPU verified** across `>= 2` GPUs; **`25,716` verified hardware GPU runs** across 18 real sources: `winget` `7,356`, `Scoop` `6,246`, `Arch` `4,038`, `Flathub` `1,311`, `choco` `601`, `F-Droid` `433`, `AppImage` `426`, `IzzyOnDroid` `96` (`529` total Android apps), plus **`20,041` saved replayable recipes** and flagship stress/functional certifications in [`docs/compat-index/data.json`](https://github.com/RandyNorthrup/neodesk/blob/main/docs/compat-index/data.json)).

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Request an App / Report a Problem / Submit Hardware Info:** [Community Submissions & Diagnostics Hub](https://randynorthrup.github.io/neodesk/#submit) · [App Request Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-app-request.yml) · [Hardware Report Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=hardware-report.yml) · [Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml) · `neodesk diag --markdown --copy` / `neodesk diag --bundle`
- **Full Bare-Metal Visual Showcase:** [Certified Apps Showcase](Certified-Apps-Showcase)
- **500-App `winget` & `choco` Ledger:** [Certified 500 Apps](Certified-500-Apps)

---

## Hardware Fleet & Honest Evidence-Scoped Compatibility Tiers

NeoDesk OS never claims `"Perfect"` unless every button, shortcut, and feature has been exhaustively proven across broad community testing. Every badge reflects strictly what was observed on real hardware:

| Tier / Badge | Meaning |
|---|---|
| **High Confidence · Working** | Installed and passed real functional or production-workload stress testing (e.g., 8K 16-bit Photoshop PSD, 4K60 32-bpc After Effects render, 12K-path Illustrator, 50-page InDesign, FreeCAD STL/STEP, LTspice sim, HandBrake MP4, physical USB/HID hardware passthrough, or 3-node cluster encode). Edge cases may still exist until verified by broader community usage. |
| **Launch & UI Verified** | Installed on real bare-metal hardware, launched cleanly with zero crash/error dialogs, and verified via GPU Wayland pixel/layout audit (client-interior contrast, edge density, non-blank canvas, plus multi-sheet visual QA) or PE CLI execution — not an exhaustive click-through of every feature. |
| **Stress Proven (`★`)** | Passed a multi-minute real production workload stress test on that specific hardware device. |
| **Verified (`✓`)** | Verified bare-metal on that specific hardware device (never extrapolated from another GPU). |
| **Hardware N/A** | Hardware- or kernel-specific feature inapplicable on a headless cloud VM (e.g., physical USB headset/phone ports or stock cloud kernel without `binder_linux`). |
| **Playable / Partial** | Runs reliably for day-to-day use with minor non-blocking UI or optional-feature limitations. |
| **Needs Workaround** | Runs after applying documented configuration or driver toggles (tracked for automatic NeoDesk recipe integration). |
| **Known Issue** | Reproducible bug or crash currently under investigation — click **Report Issue** to attach logs or hardware details. |

---

## How to Submit a New Report or Problem

Click **`+ Request App / Game`**, **`Report Issue`**, **`Hardware Report`**, or **`Dump Diagnostics`** on the [Compatibility Index](https://randynorthrup.github.io/neodesk/#submit) (or click **Report Issue** on any entry row) to generate a privacy-sanitized `neodesk diag` report and open the pre-filled GitHub form for any **Windows**, **Android**, **macOS / Apple**, **Native Linux**, **Hardware**, or **Console** title or device.
