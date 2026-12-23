# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable 4-GPU Hardware Fleet Universal Compatibility Index for ALL apps, platforms, and hardware** — covering bare-metal verified **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`, `Scoop` Extras / Games / Main / NirSoft / Nonportable / Java), **Android apps** (signed F-Droid `.apk`s via Waydroid, `.xapk`, `.apkm`, `.apks` with ARM translation & GApps), **macOS & Apple ecosystem integration** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, iTunes + USB iPhone, Target Drive Mode for Finder/iOS/iPadOS), **Native Linux apps** (Arch official Wayland GUI & Flathub GTK4/Qt6/Vulkan Flatpaks), **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

Every entry reports **strict, zero-extrapolation per-device evidence** backed by real execution artifacts on each physical machine across our 4-GPU NeoDesk OS hardware fleet (never extrapolated across GPUs — untested device cells stay explicitly `Pending`):
- **Intel UHD 617** — Apple MacBook Air T2 (`Core i5-8210Y`, `2560×1600@2×` Retina, physical iPhone / Samsung S20 Ultra / Logitech Unifying `046d:c52b` / Jabra Link 380 / Logitech C920): `60/60` flagship entries (`24` stress + `36` verified) + `1,153` fleet passes (`1,950` tested)
- **Intel Iris Xe** — Lenovo ThinkPad L14 Gen 2 (`Core i5-1135G7`, `1920×1080`, physical Meta Quest 2 USB 3.20 / Akai MPK mini 3): `59/60` flagship entries (`23` stress + `36` verified; `1` pending commercial Intuit key) + `3,136` fleet passes (`5,512` tested, including `51` signed F-Droid Android Waydroid APKs & Flathub Wayland Flatpaks)
- **NVIDIA GeForce GTX 1650 4 GB** — Acer Aspire TC-865 (`Core i5-8400`, `16 GiB RAM`, proprietary NVIDIA `620.85.02` bare-metal Wayland/Vulkan): `3,987` fleet passes (`6,570` tested across Windows, `winget`, Scoop, Arch Wayland & Flathub Flatpaks)
- **NVIDIA L40S 48 GB** — AMD EPYC 9124 (`15 vCPU`, `86 GiB RAM`, `46,068 MiB` CUDA / Vulkan): `48/60` flagship entries (`18` stress + `30` verified, `4` hardware/kernel N/A, `8` pending)
- **Combined Verified Index:** **`4,416` deduplicated verified apps** (`60` flagship stress/functional entries + `4,360` bare-metal fleet entries: **`2,329` modern GUI** + `2,087` CLI; **`2,943` multi-GPU verified**, **`886` verified across all 3 bare-metal GPUs**, **`8,292` verified hardware GPU runs** across 4 GPUs from **`14,032`** overnight bare-metal executions).

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Submit a Compatibility Report or Problem:** [Open Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml)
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

Click **+ Submit / Report Problem** on the [Compatibility Index](https://randynorthrup.github.io/neodesk/) (or click **Report Issue** on any entry row) to open the pre-filled GitHub Compatibility Report form for any **Windows**, **Android**, **macOS / Apple**, **Native Linux**, **Hardware**, or **Console** title or device.
