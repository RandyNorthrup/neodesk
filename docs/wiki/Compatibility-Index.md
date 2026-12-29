# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable 4-GPU Hardware Fleet Compatibility Index** — covering **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`, `Scoop`), **Android apps** (re-testing on the new direct-on-Linux Android Translation Layer runtime after retiring Waydroid in [#182](https://github.com/RandyNorthrup/neodesk/issues/182)), **Apple ecosystem utilities & restore** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, Windows iTunes + USB iPhone, Target Drive Mode — native macOS app translation is not yet implemented), **Native Linux apps** (Arch official Wayland GUI & Flathub Flatpaks), **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

Every entry reports **per-device evidence** backed by recorded test artifacts on each tested GPU (never extrapolated across untested GPUs — automated fleet entries run on 3 bare-metal desktop/laptop GPUs, and flagship entries add the NVIDIA L40S 48 GB):
- **Intel UHD 617** — Apple MacBook Air T2 (`Core i5-8210Y`, `2560×1600@2×` Retina)
- **Intel Iris Xe** — Lenovo ThinkPad L14 Gen 2 (`Core i5-1135G7`, `1920×1080`)
- **NVIDIA GeForce GTX 1650 4 GB** — Acer Aspire TC-865 (`Core i5-8400`, `16 GiB RAM`, proprietary NVIDIA driver)
- **NVIDIA L40S 48 GB** — AMD EPYC 9124 (`15 vCPU`, `86 GiB RAM`, `46,068 MiB` CUDA / Vulkan)

<!-- written by benchmarks/claims.py -->
| Checked on | Linux apps open | Commands answer | Flagship apps tried by hand |
|---|---:|---:|---:|
| Intel UHD 617 | 415 | 1,392 | 74 |
| Intel Iris Xe | 1,585 | 5,645 | 68 |
| NVIDIA GTX 1650 | 183 | 1,322 | 4 |
| NVIDIA L40S 48 GB | 0 | 0 | 48 |
| **All, each entry once** | 1,919 | 6,373 | 84 |

The 8,292 automated entries come from: arch-native 2,790, winget 2,041, scoop 1,698, flathub 1,305, appimage 417, choco 41.

Windows apps with a window are being tested again with a stricter window check and will be added here.

Android apps are being re-tested on the new direct Android Translation Layer runtime (Waydroid entries expired on runtime replacement) and will be added here.
<!-- end -->

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Request an App / Report a Problem / Submit Hardware Info:** [Community Submissions & Diagnostics Hub](https://randynorthrup.github.io/neodesk/#submit) · [App Request Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-app-request.yml) · [Hardware Report Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=hardware-report.yml) · [Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml) · `neodesk diag --markdown --copy` / `neodesk diag --bundle`
- **Full Bare-Metal Visual Showcase:** [Certified Apps Showcase](Certified-Apps-Showcase)
- **Windows packages installed with `winget` & `choco`:** [the list](Certified-500-Apps)

---

## Hardware Fleet & Honest Evidence-Scoped Compatibility Tiers

NeoDesk OS never claims `"Perfect"` unless every button, shortcut, and feature has been exhaustively proven across broad community testing. Every badge reflects strictly what was observed on real hardware:

| Tier / Badge | Meaning |
|---|---|
| **High Confidence · Working** | Installed and passed real functional or production-workload stress testing (e.g., 8K 16-bit Photoshop PSD, 4K60 32-bpc After Effects render, 12K-path Illustrator, 50-page InDesign, FreeCAD STL/STEP, LTspice sim, HandBrake MP4, physical USB/HID hardware passthrough, or 2-node cluster encode). Edge cases may still exist until verified by broader community usage. |
| **Opens (Automated Check)** | Automated bare-metal harness confirmed a GUI window `>= 60×40` opened and painted non-blank pixels at `1.2 s`, or a CLI binary exited `0` with clean non-error version/help output. Proves the program starts and opens — **not** that every feature works. |
| **Stress Proven (`★`)** | Passed a multi-minute real production workload stress test on that specific hardware device. |
| **Checked (`✓`)** | Passed the automated check on that specific hardware device (never extrapolated from another GPU). |
| **Playable / Partial** | Runs for day-to-day use with documented non-blocking UI or optional-feature limitations. |
| **Needs Workaround** | Runs after applying documented configuration or driver toggles. |
| **Known Issue** | Reproducible bug or crash currently under investigation — click **Report Issue** to attach logs or hardware details. |

---

## How to Submit a New Report or Problem

Click **`+ Request App / Game`**, **`Report Issue`**, **`Hardware Report`**, or **`Dump Diagnostics`** on the [Compatibility Index](https://randynorthrup.github.io/neodesk/#submit) (or click **Report Issue** on any entry row) to generate a privacy-sanitized `neodesk diag` report and open the pre-filled GitHub form for any **Windows**, **Android**, **Apple Ecosystem**, **Native Linux**, **Hardware**, or **Console** title or device.
