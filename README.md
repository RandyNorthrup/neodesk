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
  <a href="#what-runs">What runs</a> ·
  <a href="https://randynorthrup.github.io/neodesk/">App compatibility</a> ·
  <a href="docs/features.md">All features</a> ·
  <a href="docs/wiki/Home.md">Wiki</a>
</p>

<p align="center">
  <img src="docs/media/hero-slideshow.webp" alt="Slideshow of apps running on NeoDesk: Photoshop, Premiere Pro, Illustrator, Word, Google Play, Magic: The Gathering Online, Resolume Arena, QuickBooks and NeoDesk Games" width="100%"><br>
  <sub>Real apps running on NeoDesk. No virtual machine.</sub>
</p>

## What it is

Double-click an `.exe`, `.msi` or `.apk` and NeoDesk sets up what the app needs, installs it and adds it to your
app menu. Windows apps run through Wine and Proton, and Android apps through Waydroid, so there is no virtual machine
to manage.

Around that is a complete desktop: a dock, launcher, file explorer, settings, app store, games hub, task manager,
lock screen and login screen, all written for NeoDesk.

**The goal:** any app from any platform, one click, on real hardware, and the best Linux desktop for games.

If you want that too, a star helps other people find it.

## What runs

| For | Runs on NeoDesk |
|---|---|
| **Creative** | Photoshop, Premiere Pro, After Effects, Illustrator, InDesign, DaVinci Resolve |
| **Office and business** | Word, Excel, PowerPoint, Outlook, Acrobat Pro, QuickBooks Desktop |
| **Music** | Ableton Live 12 Lite and REAPER, with ASIO audio (Ableton at 48 kHz, 128 samples, 10 ms) |
| **Games** | Steam, Epic, GOG and Amazon in one library, with Proton and Game Mode ready to go |
| **Android** | Google Play, F-Droid, or any `.apk` you double-click |
| **And the rest** | More than 20,000 apps installed and started on real PCs. [Search for yours](https://randynorthrup.github.io/neodesk/) |

<a id="testers-wanted"></a>
## Testers wanted

NeoDesk already runs on Intel and NVIDIA graphics, from a MacBook Air to a workstation. Help put your hardware on the list.

**Most wanted:**

- **AMD graphics.** Drivers are included, and nobody has sent in a result yet. Be the first.
- **Your Steam library.** Which games do you play, and how do they run?
- **Your setup.** Several monitors, high refresh rates, laptops, docks, controllers.
- **That one Windows app** keeping you on Windows.

**Sending a report takes a minute:**

1. Run this in the terminal. It copies your hardware details and leaves out your username, network addresses and tokens.
   ```sh
   neodesk diag --hardware --markdown --copy
   ```
2. Paste it into a [hardware report](https://github.com/RandyNorthrup/neodesk/issues/new?template=hardware-report.yml)
   or an [app report](https://github.com/RandyNorthrup/neodesk/issues/new?template=compat-report.yml) and say how it went.

"Everything works" is a great report too.

<a id="install"></a>
## Install

Works on 64-bit PCs with an Intel Core (4th gen or newer) or AMD Ryzen processor. Any other processor needs AVX2.

### As a full OS

| ISO | Size | Notes |
|---|---:|---|
| [**Online installer**](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.10/neodesk-os-online-0.2.10-x86_64.iso) | 1.7 GiB | Downloads packages during setup |
| [**Offline installer**](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.0/neodesk-os-0.2.0-x86_64.iso) | 4.2 GiB | Drivers, Steam, Wine and emulators included |

1. Write the ISO to a USB stick with Rufus, Ventoy, balenaEtcher or `dd`.
2. Turn off Secure Boot, start from the stick and follow the installer. Replace what is on the drive, or keep Windows and install next to it.

To check a download, put its checksum file next to it ([online](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.10/ISO-SHA512SUMS), [offline](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/SHA512SUMS)) and run
`sha512sum -c --ignore-missing ISO-SHA512SUMS` or `sha512sum -c --ignore-missing SHA512SUMS`.
Every release is on the [Releases](https://github.com/RandyNorthrup/neodesk/releases) page.

### On Arch Linux

```sh
curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
```

This installs the desktop, its login screen and everything needed for games and Windows apps.
When it finishes, log out and choose **NeoDesk**.

The [install guide](docs/install.md) covers building from source, configuration and [removing NeoDesk](docs/install.md#removing-neodesk).

## Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/app-store-gaming.png" alt="App Store with Steam and other launchers" width="100%"><br>
      <sub>App Store: Steam and the other launchers</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/theme-slate-settings.png" alt="Settings in the Slate theme" width="100%"><br>
      <sub>Settings, Slate theme</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/file-explorer.png" alt="File Explorer" width="100%"><br>
      <sub>File Explorer</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/theme-powder-blue-performance.png" alt="Task Manager in the Powder Blue theme" width="100%"><br>
      <sub>Task Manager, Powder Blue theme</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/ableton-live-12.png" alt="Ableton Live 12 Lite audio settings with the ASIO driver" width="100%"><br>
      <sub>Ableton Live 12 Lite using ASIO</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/terminal.png" alt="NeoDesk Terminal" width="100%"><br>
      <sub>Terminal</sub>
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

On a MacBook Air (Core i5-8210Y, UHD 617), NeoDesk's compositor had the top Vulkan score of the four we tested and used
the least memory at idle:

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
