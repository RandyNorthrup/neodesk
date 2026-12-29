# NeoDesk OS Compatibility Index & Issue Reporting

NeoDesk OS maintains an **interactive, searchable 4-GPU Hardware Fleet Compatibility Index** — covering **Windows applications** (`.exe`, `.msi`, ClickOnce, `winget`, `choco`, `Scoop`), **Android apps** (tested on Waydroid; scheduled to expire when Waydroid is replaced by direct-on-Linux Android Translation Layer in [#182](https://github.com/RandyNorthrup/neodesk/issues/182)), **Apple ecosystem utilities & restore** (APFS/FileVault/Time Machine restore, iCloud Drive, HFS+ volumes, Windows iTunes + USB iPhone, Target Drive Mode — native macOS app translation is not yet implemented), **Native Linux apps** (Arch official Wayland GUI & Flathub Flatpaks), **USB / Thunderbolt / Audio / VR hardware**, and **43 Console & Handheld systems**.

Every entry reports **per-device evidence** backed by recorded test artifacts on each tested GPU (never extrapolated across untested GPUs — automated fleet entries run on 3 bare-metal desktop/laptop GPUs, and flagship entries add the NVIDIA L40S 48 GB):
- **Intel UHD 617** — Apple MacBook Air T2 (`Core i5-8210Y`, `2560×1600@2×` Retina): `80` flagship entries + **`3,793` catalog entries (`2,401` GUI window-open, `1,392` clean exit-0 CLI; including `518` Android entries opened on Waydroid)**
- **Intel Iris Xe** — Lenovo ThinkPad L14 Gen 2 (`Core i5-1135G7`, `1920×1080`): `69` flagship entries + **`13,398` catalog entries (`7,753` GUI window-open, `5,645` clean exit-0 CLI; including `51` Android entries opened on Waydroid)**
- **NVIDIA GeForce GTX 1650 4 GB** — Acer Aspire TC-865 (`Core i5-8400`, `16 GiB RAM`, proprietary NVIDIA bare-metal Wayland/Vulkan): `4` flagship entries + **`3,313` catalog entries (`1,991` GUI window-open, `1,322` clean exit-0 CLI)**
- **NVIDIA L40S 48 GB** — AMD EPYC 9124 (`15 vCPU`, `86 GiB RAM`, `46,068 MiB` CUDA / Vulkan): `48` flagship entries (`90` total curated flagship entries across the 4 GPUs: **`62`** deep-certified `High Confidence · Working`, `26` launch/open-checked, `1` playable/partial, `1` known issue)
- **Combined Catalog:** **`15,618` total fleet catalog entries** (**`9,245` GUI** checked by automated window-open & non-blank pixel capture + **`6,373` CLI** checked by clean `rc=0`/`exit=0` non-error execution; **`3,908` multi-GPU tested** across `>= 2` GPUs; **`20,504` hardware GPU runs** across 18 sources: `winget` `6,273`, `Scoop` `4,074`, `Arch` `2,790`, `Flathub` `1,305`, `F-Droid` `431`, `AppImage` `417`, `choco` `237`, `IzzyOnDroid` `91` — `522` total Android apps on Waydroid — plus curated flagship entries in [`docs/compat-index/data.json`](https://github.com/RandyNorthrup/neodesk/blob/main/docs/compat-index/data.json)).

- **Launch Interactive Compatibility Index:** [randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/) *(source in [`docs/compat-index/`](https://github.com/RandyNorthrup/neodesk/tree/main/docs/compat-index))*
- **Request an App / Report a Problem / Submit Hardware Info:** [Community Submissions & Diagnostics Hub](https://randynorthrup.github.io/neodesk/#submit) · [App Request Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-app-request.yml) · [Hardware Report Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=hardware-report.yml) · [Compatibility Issue Form](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml) · `neodesk diag --markdown --copy` / `neodesk diag --bundle`
- **Full Bare-Metal Visual Showcase:** [Certified Apps Showcase](Certified-Apps-Showcase)
- **500-App `winget` & `choco` Ledger:** [Certified 500 Apps](Certified-500-Apps)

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
