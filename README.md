<p align="center">
  <img src="docs/media/banner.png" alt="NeoDesk OS" width="100%">
</p>

<h1 align="center">NeoDesk</h1>

<p align="center">
  <strong>A Linux desktop that runs your Windows and Android apps with one click.</strong><br>
  Its own Wayland compositor and desktop, written in Rust and GTK 4. Install it as a full OS or on top of Arch Linux.
</p>

<p align="center">
  <a href="https://github.com/RandyNorthrup/neodesk/releases"><img src="https://img.shields.io/github/v/release/RandyNorthrup/neodesk?include_prereleases&style=flat-square&color=d48c9c&label=release" alt="Release"></a>
  <a href="https://github.com/RandyNorthrup/neodesk"><img src="https://img.shields.io/github/stars/RandyNorthrup/neodesk?style=flat-square&color=e0a4b2&label=stars" alt="Stars"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/actions"><img src="https://img.shields.io/github/actions/workflow/status/RandyNorthrup/neodesk/ci.yml?branch=main&style=flat-square&label=CI" alt="CI status"></a>
  <a href="https://securityscorecards.dev/viewer/?uri=github.com/RandyNorthrup/neodesk"><img src="https://img.shields.io/ossf-scorecard/github.com/RandyNorthrup/neodesk?style=flat-square&label=OpenSSF%20Scorecard" alt="OpenSSF Scorecard"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2ea44f?style=flat-square" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a> ·
  <a href="#testers-wanted"><strong>Testers wanted</strong></a> ·
  <a href="#status">Where it stands</a> ·
  <a href="https://randynorthrup.github.io/neodesk/">App compatibility</a> ·
  <a href="docs/features.md">All features</a> ·
  <a href="docs/wiki/Home.md">Wiki</a>
</p>

<p align="center">
  <img src="docs/media/showcase/adobe-photoshop.png" alt="Adobe Photoshop 2027 open on the NeoDesk desktop, with the NeoDesk top bar above it" width="100%"><br>
  <sub>Photoshop 2027 on NeoDesk, running on a MacBook Air with Intel graphics. No virtual machine.</sub>
</p>

## What it is

Double-click an `.exe`, `.msi` or `.apk` and NeoDesk sets up what the app needs, installs it and adds it to your
app menu. Windows apps run through Wine and Proton, and Android apps through Waydroid, so there is no virtual machine
to manage.

Around that is a complete desktop: a dock, launcher, file explorer, settings, app store, games hub, task manager,
lock screen and login screen, all written for NeoDesk.

**The goal:** any app from any platform, one click, on real hardware, and the best Linux desktop for games.
It isn't there yet. [Where it stands](#status) says what works today, and [testers](#testers-wanted) are how it gets there.

If you want this to exist, a star helps other people find it.

<a id="status"></a>
## Where it stands

NeoDesk is young and changes almost daily. Use a spare PC or a spare drive, and back up first.

| Area | Today |
|---|---|
| **Creative apps** | Photoshop, Premiere Pro, After Effects and Illustrator tested with real editing and export work. DaVinci Resolve starts |
| **Office and business** | Word, Excel, PowerPoint, Acrobat Pro and QuickBooks Desktop tested. Outlook opens a real mailbox, but sending is untested. Project crashes on startup |
| **Music** | REAPER and Ableton Live 12 Lite tested. Ableton ran through ASIO at 48 kHz, 128 samples, 10 ms |
| **Android** | Runs apps from Google Play and F-Droid, or `.apk` files you add yourself |
| **Many more apps** | The [compatibility index](https://randynorthrup.github.io/neodesk/) lists over 20,000. For most of them, only installing and starting was checked |
| **Intel and NVIDIA graphics** | Tested on Intel UHD 617 and Iris Xe, and NVIDIA GTX 1650, GTX 1080 Ti and L40S |
| **AMD graphics** | Drivers are included, but **nobody has tested it on an AMD card yet** |
| **PC games** | Steam, Epic, GOG and Amazon launchers and Proton are set up for you. **Few games have been tested so far** |
| **Games with kernel anti-cheat** | Riot Vanguard, FACEIT and EA Javelin need a Windows driver, so their online games won't work |
| **Corsair iCUE 5** | Doesn't work yet |
| **Secure Boot** | Not supported. Turn it off before you boot the ISO |

<a id="testers-wanted"></a>
## Testers wanted

So far NeoDesk has been tested on five graphics chips. Your PC is probably different, and that makes your report useful,
even if it only says "it booted" or "it didn't".

**Most needed:**

- Any AMD graphics card, or an AMD laptop
- Your Steam library: which games start, and how they run
- Two or more monitors, high refresh rates and VRR
- Laptops: sleep and wake, Wi-Fi, touchpad, brightness keys
- That one Windows app keeping you on Windows

**How to report:**

1. [Install NeoDesk](#install) on a spare PC or drive.
2. Open the terminal and run the command below. It copies your hardware details, with your username, network addresses and tokens removed.
   ```sh
   neodesk diag --hardware --markdown --copy
   ```
3. Paste it into a [hardware report](https://github.com/RandyNorthrup/neodesk/issues/new?template=hardware-report.yml)
   or an [app report](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml), and say what worked and what didn't.

If it won't boot at all, a photo of the screen in a [bug report](https://github.com/RandyNorthrup/neodesk/issues/new?template=bug_report.yml) is enough.

<a id="install"></a>
## Install

### As a full OS

| ISO | Size | Notes |
|---|---:|---|
| [**Online installer**](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/neodesk-os-online-0.2.0-x86_64.iso) | 1.6 GiB | Downloads packages during setup |
| [**Offline installer**](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.0/neodesk-os-0.2.0-x86_64.iso) | 4.2 GiB | Drivers, Steam, Wine and emulators included |

These ISOs are v0.2.0 from December 14, 2026, and later releases fixed problems found when installing on real PCs.
Check [Releases](https://github.com/RandyNorthrup/neodesk/releases) for a newer ISO before you start.

1. Check the download against [`SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/SHA512SUMS): `sha512sum -c --ignore-missing SHA512SUMS`
2. Write it to a USB stick with Rufus, Ventoy, balenaEtcher or `dd`.
3. Turn off Secure Boot, boot from the stick and follow the installer. Read the disk page carefully: it can erase a whole drive
   or install next to another OS.

### On Arch Linux

```sh
curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
```

This builds and installs the desktop, sets up its login screen and adds the gaming and Windows app packages. Read
[`install.sh`](install.sh) first if you like to know what a script does. Then log out and choose **NeoDesk**.

The [install guide](docs/install.md) covers building from source, configuration and [removing NeoDesk](docs/install.md#removing-neodesk).

## Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/adobe-premiere-pro.png" alt="Adobe Premiere Pro 2027 with a clip on the timeline" width="100%"><br>
      <sub>Premiere Pro 2027</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/ableton-live-12.png" alt="Ableton Live 12 Lite audio settings showing the WineASIO driver" width="100%"><br>
      <sub>Ableton Live 12 Lite using ASIO</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/quickbooks-desktop.png" alt="QuickBooks Desktop Pro with the sample company open" width="100%"><br>
      <sub>QuickBooks Desktop Pro</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/vr-quest2-pcvr.png" alt="The VR page of NeoDesk Games with a Meta Quest 2 connected" width="100%"><br>
      <sub>NeoDesk Games with a Quest 2 plugged in</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/file-explorer.png" alt="NeoDesk File Explorer" width="100%"><br>
      <sub>File Explorer</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/theme-powder-blue-performance.png" alt="NeoDesk Task Manager performance page in the Powder Blue theme" width="100%"><br>
      <sub>Task Manager, Powder Blue theme</sub>
    </td>
  </tr>
</table>

More in the [full showcase](docs/features.md#showcase) and the [app showcase](docs/wiki/Certified-Apps-Showcase.md).

## Highlights

- **Its own compositor.** `neodesk-comp` is a Wayland compositor built on Smithay, with XWayland for older apps.
- **Game Mode.** `Super+G` turns on variable refresh rate, direct scanout and a low-latency scheduler.
- **Familiar tools.** `winget` and `choco` work in the terminal and install real Windows apps.
- **Bring your files.** Setup can copy files and settings from a Windows drive, a Mac drive or a Time Machine backup.
- **No telemetry.**
- **Five themes,** live wallpapers, snap zones and an on-screen keyboard.

[Every feature in detail](docs/features.md#highlights)

### Speed

In the project's own benchmarks on a MacBook Air (Core i5-8210Y, UHD 617), NeoDesk's compositor drew about as fast as the
others and used the least memory at idle:

| Compositor | Vulkan score (vkmark) | Idle memory |
|---|---:|---:|
| **NeoDesk** | 3821 | 7.2 MiB |
| Weston | 3785 | 9.4 MiB |
| Labwc | 3744 | 34.8 MiB |
| Sway | 3549 | 23.0 MiB |

That is the compositor alone; a full NeoDesk session uses about 128 MiB. [Method and raw numbers](docs/wiki/Performance-and-Benchmarks.md)

### Handy shortcuts

| Keys | Action |
|---|---|
| `Super+Space` | Search apps, files and windows, or do math |
| `Super` | Open the dock |
| `Super+E` | File Explorer |
| `Super+Return` | Terminal |
| `Super+Alt+S` | Snap the window |
| `Super+G` | Game Mode |
| `Super+H` | Show every shortcut |

[All shortcuts and commands](docs/features.md#shortcuts--commands)

## Contributing

Bug reports, test reports and pull requests are all welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md);
the [architecture guide](docs/wiki/Architecture.md) explains how the 29 crates fit together.

```sh
just setup      # development tools and the pre-commit hook
just rust       # format, lint and test the workspace
just quality    # every check
just iso-online # build the online ISO
```

NeoDesk is built by [Randy Northrup](https://github.com/RandyNorthrup) with the help of AI coding agents. The rules they
work under are in [AGENTS.md](AGENTS.md).

Found a security problem? Please report it privately: [SECURITY.md](SECURITY.md).

<a id="sponsor--donate"></a>
## Support the project

NeoDesk is free and open source under the [MIT License](LICENSE). You can help by testing it, starring it, or
[sponsoring on GitHub](https://github.com/sponsors/RandyNorthrup) or [PayPal](https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82).

[Changelog](CHANGELOG.md) · [Roadmap](ROADMAP.md) · [Governance](GOVERNANCE.md) · [Code of Conduct](CODE_OF_CONDUCT.md)
