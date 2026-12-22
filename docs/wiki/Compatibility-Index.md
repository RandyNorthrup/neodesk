# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable 3-Device Hardware Fleet Compatibility Index for ALL apps, platforms, and hardware** — covering bare-metal verified **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`), **Android apps** (`.apk`, `.xapk`, `.apkm`, `.apks` with ARM translation & GApps), **macOS & Apple ecosystem integration** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, iTunes + USB iPhone, Target Drive Mode for Finder/iOS/iPadOS), **Native Linux apps**, **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

Every featured entry reports **strict, zero-extrapolation per-device certification** backed by concrete execution artifacts on each physical machine across our 3-machine NeoDesk OS hardware fleet (never extrapolated across GPUs — untested device cells stay explicitly `Pending`):
- **Intel UHD 617** (`60/60` verified: `24` stress + `36` certified — `100%`) — Apple MacBook Air T2 (`Core i5-8210Y`, `2560×1600@2×` Retina, physical iPhone / Samsung S20 Ultra / Logitech Unifying `046d:c52b` / Jabra Link 380 / Logitech C920)
- **Intel Iris Xe** (`59/60` verified: `23` stress + `36` certified; `1` pending commercial Intuit key) — Lenovo ThinkPad L14 Gen 2 (`Core i5-1135G7`, `1920×1080`, physical Meta Quest 2 USB 3.20 / Akai MPK mini 3)
- **NVIDIA L40S 48 GB** (`48/60` verified: `18` stress + `30` certified, `4` hardware/kernel N/A, `8` pending) — AMD EPYC 9124 (`15 vCPU`, `86 GiB RAM`, `46,068 MiB` CUDA / Vulkan)
- **Full-Fleet Applicable:** `52/60` entries verified across every applicable device in the 3-machine fleet (`+ 500` certified `winget` & `choco` Windows packages).

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Submit a Compatibility Report or Problem:** [Open Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml)
- **Full Bare-Metal Visual Showcase:** [Certified Apps Showcase](Certified-Apps-Showcase)
- **500-App `winget` & `choco` Ledger:** [Certified 500 Apps](Certified-500-Apps)

---

## Hardware Fleet & Compatibility Tiers

| Tier / Badge | Meaning |
|---|---|
| **Perfect / Certified** | Installs and runs bare-metal natively on NeoDesk OS with full functionality, hardware acceleration, and zero workarounds. |
| **Stress Proven (`★`)** | Passed real production workload stress (8K 16-bit Photoshop PSD, 4K60 32-bpc After Effects render, 12K-path Illustrator, 50-page InDesign, 120-shape Animate JSFL, FreeCAD 3D boolean STL/STEP, LTspice transient sim, HandBrake MP4, real hardware passthrough, or 3-node cluster encode). |
| **Verified (`✓`)** | Installed and visually + functionally verified bare-metal on that hardware device. |
| **Hardware N/A** | Hardware- or kernel-specific feature inapplicable on a headless cloud VM (e.g., physical USB headset/phone ports or stock cloud kernel without `binder_linux`). |
| **Playable / Works** | Runs reliably for day-to-day use with minor non-blocking UI or optional-feature limitations. |
| **Needs Workaround** | Runs after applying documented configuration or driver toggles (tracked for automatic NeoDesk recipe integration). |
| **Known Issue** | Reproducible bug or crash currently under investigation — click **Report Issue** to attach logs or hardware details. |

---

## How to Submit a New Report or Problem

Click **+ Submit / Report Problem** on the [Compatibility Index](https://randynorthrup.github.io/neodesk/) (or click **Report Issue** on any entry row) to open the pre-filled GitHub Compatibility Report form for any **Windows**, **Android**, **macOS / Apple**, **Native Linux**, **Hardware**, or **Console** title or device.
