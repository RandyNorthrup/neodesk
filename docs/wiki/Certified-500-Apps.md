# Windows Packages Installed with `winget` & `choco`

NeoDesk OS comes with its own **`winget`** (`/usr/bin/winget`) and **`choco`** (`/usr/bin/choco`) commands. They use the same package sources as on Windows, and `winget.exe` and `choco.exe` are there for Windows scripts too.

Every package below was downloaded from the Microsoft `winget-pkgs` or the Chocolatey Community Repository, installed, started and removed again on NeoDesk OS. For an app with a window, the list shows the title of the window; for a command, the first words of its answer. Some programs ask about their license first. That shows that the program starts, not that every feature works.

<!-- written by benchmarks/claims.py -->
| | `winget` | `choco` | Together |
|---|---:|---:|---:|
| Installed and removed again | 250 | 250 | 500 |
| Opens a window of its own | 80 | 79 | 159 |
| Command answers without an error | 151 | 145 | 296 |
| Not shown to work: error, installer or message | 19 | 26 | 45 |

## `winget`

| Package | Version | Category | What was seen |
|---|---|---|---|
| `7zip.7zip` | 26.06 | Compression & Archiving | Answer: 7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 20 |
| `7zip.7zr` | 26.06 | Compression & Archiving | Answer: 7-Zip (r) 26.06 (x86) : Igor Pavlov : Public domain : 2026-1 |
| `Giorgiotani.Peazip` | 11.5.0 | Compression & Archiving | Window: Computer's root |
| `UPX.UPX` | 5.3.1 | Compression & Archiving | Answer: upx 5.3.1 |
| `RARLab.WinRAR` | 7.30.0 | Compression & Archiving | Window: WinRAR (evaluation copy) |
| `GnuWin32.UnZip` | 5.51-1 | Compression & Archiving | Answer: UnZip 5.51 of 22 May 2004, by Info-ZIP.  Maintained by C. Sp |
| `GnuWin32.Zip` | 3.0 | Compression & Archiving | Answer: Copyright (c) 1990-2008 Info-ZIP - Type 'zip "-L"' for softw |
| `GnuWin32.Tar` | 1.13-1 | Compression & Archiving | Answer: tar (GNU tar) 1.13 |
| `GnuWin32.Gzip` | 1.3.12-1 | Compression & Archiving | Answer: gzip 1.3.12 |
| `Bandisoft.Bandizip` | 8.02 | Compression & Archiving | Window: Bandizip (Standard) |
| `Notepad++.Notepad++` | 8.9.9.1 | Text Editors & IDEs | Window: new 1 - Notepad++ [Administrator] |
| `Rizonesoft.Notepad3` | 7.26.602.1 | Text Editors & IDEs | Window: Notepad3 |
| `zufuliu.notepad4` | 26.12r6496 | Text Editors & IDEs | Window: Untitled - Notepad4 |
| `Geany.Geany` | 2.1.0 | Text Editors & IDEs | Window: untitled - Geany |
| `SublimeHQ.SublimeText.4` | 4.0.0.421500 | Text Editors & IDEs | Window: untitled • - Sublime Text (UNREGISTERED) |
| `Neovim.Neovim` | 0.13.0 | Text Editors & IDEs | Answer: NVIM v0.13.0 |
| `Helix.Helix` | 25.07.1 | Text Editors & IDEs | Answer: helix 25.07.1 (a05c151b) |
| `zyedidia.micro` | 2.0.15 | Text Editors & IDEs | Answer: Version: 2.0.15 |
| `GNU.Nano` | 2.7.5 | Text Editors & IDEs | Answer: GNU nano, version 2.7.5 |
| `WinMerge.WinMerge` | 2.16.60.2 | Text Editors & IDEs | Window: WinMerge |
| `MHNexus.HxD` | 2.5 | Text Editors & IDEs | Window: HxD |
| `WerWolv.ImHex` | 1.38.1 | Text Editors & IDEs | Answer:  [1mImHex Hex Editor [0m |
| `vim.vim` | 9.2.1470 | Text Editors & IDEs | Answer: diff - GNU diffutils version 2.7 |
| `jEdit.jEdit` | 5.7.0 | Text Editors & IDEs | Window: jEdit |
| `BurntSushi.ripgrep.MSVC` | 16.0.0 | Development & Compilers | Answer: ripgrep 16.0.0 (rev 669cb4c755) |
| `sharkdp.fd` | 10.5.2 | Development & Compilers | Answer: fd 10.5.2 |
| `sharkdp.bat` | 0.27.0 | Development & Compilers | Answer: bat 0.27.0 (a1a7917) |
| `junegunn.fzf` | 0.76.0 | Development & Compilers | Answer: 0.76.0 (96b2a980) |
| `dandavison.delta` | 0.25.0 | Development & Compilers | Answer: delta 0.25.0 |
| `sharkdp.hyperfine` | 2.0.0 | Development & Compilers | Answer: hyperfine 2.0.0 |
| `XAMPPRocky.Tokei` | 12.1.2 | Development & Compilers | Answer: tokei 12.1.2 compiled with serialization support: json, cbor |
| `ast-grep.ast-grep` | 0.51.4 | Development & Compilers | Answer: ast-grep 0.51.4 |
| `chmln.sd` | 1.1.0 | Development & Compilers | Answer: sd 1.0.0 |
| `ajeetdsouza.zoxide` | 0.11.0 | Development & Compilers | Answer: zoxide 0.11.0 |
| `Starship.Starship` | 1.28.1 | Development & Compilers | Answer: starship 1.28.1 |
| `Casey.Just` | 1.59.0 | Development & Compilers | Answer: just 1.59.0 |
| `Ninja-build.Ninja` | 1.13.2 | Development & Compilers | Answer: 1.13.2 |
| `Kitware.CMake` | 4.4.4 | Development & Compilers | Answer: cmake version 4.4.4 |
| `NASM.NASM` | 3.02 | Development & Compilers | Answer: NASM version 3.02 compiled on Jun 28 2026 |
| `koalaman.shellcheck` | 0.12.0 | Development & Compilers | Answer: ShellCheck - shell script analysis tool |
| `mvdan.shfmt` | 3.15.0 | Development & Compilers | Answer: v3.15.0 |
| `rhysd.actionlint` | 1.7.12 | Development & Compilers | Answer: 1.7.12 |
| `hadolint.hadolint` | 2.17.0 | Development & Compilers | Answer: Haskell Dockerfile Linter 2.17.0 |
| `astral-sh.ruff` | 0.17.8 | Development & Compilers | Answer: ruff 0.17.8 |
| `astral-sh.uv` | 0.14.0 | Development & Compilers | Answer: uv 0.14.0 (5fa93ac02 2026-12-17 x86_64-pc-windows-msvc) |
| `DenoLand.Deno` | 2.9.9 | Development & Compilers | Answer: deno 2.9.9 (stable, release, x86_64-pc-windows-msvc) |
| `Oven-sh.Bun` | 1.5.0 | Development & Compilers | Answer: 1.5.0 |
| `UniversalCtags.Ctags` | 6.1.0 | Development & Compilers | Answer: Universal Ctags 6.1.0(v6.1.0), Copyright (C) 2015-2023 Unive |
| `DimitriVanHeesch.Doxygen` | 1.18.0 | Development & Compilers | Answer: 1.18.0 (8e760943e5d9581a444cf327f43a0b4d20d29482) |
| `Google.Protobuf` | 36.2 | Development & Compilers | Answer: libprotoc 36.2 |
| `bufbuild.buf` | 1.76.0 | Development & Compilers | Answer: 1.76.0 |
| `BiomeJS.Biome` | 2.6.11 | Development & Compilers | Answer: Version: 2.6.11 |
| `watchexec.watchexec` | 2.9.1 | Development & Compilers | Answer: watchexec 2.9.1 (2987087c 2026-12-10) +pid1 |
| `GitHub.cli` | 2.108.0 | Development & Compilers | Answer: gh version 2.108.0 (2026-12-16) |
| `GLab.GLab` | 1.140.0 | Development & Compilers | Answer: glab 1.140.0 (4f7fcdc) |
| `JesseDuffield.lazygit` | 0.68.0 | Development & Compilers | Answer: commit=3cabfd90fd2eef7dac055785277f80218f880cd4, build date= |
| `StephanDilly.gitui` | 0.28.1 | Development & Compilers | Answer: gitui 0.28.1 |
| `Wilfred.difftastic` | 0.72.0 | Development & Compilers | Answer: Difftastic 0.72.0 |
| `jj-vcs.jj` | 0.48.0 | Development & Compilers | Answer: jj 0.48.0-7c41378fabc3603d72c4b77fc3ab77cc0aab1412 |
| `Task.Task` | 3.55.0 | Development & Compilers | Answer: 3.55.0 |
| `nektos.act` | 0.2.99 | Development & Compilers | Answer: act version 0.2.99 |
| `GnuWin32.Make` | 3.81 | Development & Compilers | Answer: GNU Make 3.81 |
| `GnuWin32.DiffUtils` | 2.8.7-1 | Development & Compilers | Answer: diff (GNU diffutils) 2.8.7 |
| `GnuWin32.Patch` | 2.5.9-7 | Development & Compilers | Answer: patch 2.5.9 |
| `GnuWin32.Grep` | 2.5.4 | Development & Compilers | Answer: GNU grep 2.5.4 |
| `GnuWin32.FindUtils` | 4.2.20-2 | Development & Compilers | Answer: GNU find version 4.2.20 |
| `GnuWin32.Which` | 2.20 | Development & Compilers | Answer: GNU which v2.20, Copyright (C) 1999 - 2008 Carlo Wood. |
| `GnuWin32.Tree` | 1.5.2.2 | Development & Compilers | Answer: tree v1.5.2.2 (c) 1996 - 2009 by Steve Baker, Thomas Moore, |
| `ezwinports.make` | 4.4.1 | Development & Compilers | Answer: GNU Make 4.4.1 |
| `jdx.mise` | 2026.12.10 | Development & Compilers | Answer: 2026.12.10 windows-x64 (2026-12-16) |
| `direnv.direnv` | 2.38.2 | Development & Compilers | Answer: 2.38.2 |
| `gokcehan.lf` | r42 | File Management | Answer: r42 |
| `jqlang.jq` | 1.8.2 | Database & Data Science | Answer: jq-1.8.2 |
| `MikeFarah.yq` | 4.55.1 | Database & Data Science | Answer: yq (https://github.com/mikefarah/yq/) version v4.55.1 |
| `DBBrowserForSQLite.DBBrowserForSQLite` | 3.13.1 | Database & Data Science | Window: DB Browser for SQLite |
| `DuckDB.cli` | 2.0.1 | Database & Data Science | Answer: v2.0.1 (Cyanoptera) 8d78114e90 |
| `YS-L.csvlens` | 0.15.1 | Database & Data Science | Answer: csvlens 0.15.1 |
| `Nushell.Nushell` | 0.118.0 | Database & Data Science | Answer: 0.118.0 |
| `cURL.cURL` | 8.24.0.2 | Browsers & Internet | Answer: curl 8.24.0 (x86_64-w64-mingw32) libcurl/8.24.0 LibreSSL/4.4 |
| `JernejSimoncic.Wget` | 1.25.0 | Browsers & Internet | Answer: GNU Wget 1.25.0 built on mingw32. |
| `aria2.aria2` | 1.37.0 | Browsers & Internet | Answer: aria2 version 1.37.0 |
| `ducaale.xh` | 0.26.3 | Browsers & Internet | Answer: xh 0.26.3 |
| `Orange-OpenSource.Hurl` | 8.1.0 | Browsers & Internet | Answer: hurl 8.1.0 (Windows) libcurl/8.23.0 Schannel zlib/1.3.2 nght |
| `hatoo.oha` | 1.17.0 | Browsers & Internet | Answer: oha 1.17.0 |
| `GrafanaLabs.k6` | 2.4.0 | Browsers & Internet | Answer: k6.exe v2.4.0 (commit/dd9395906d, go1.26.11, windows/amd64) |
| `mikf.gallery-dl` | 1.32.22 | Browsers & Internet | Answer: 1.32.22 |
| `Rclone.Rclone` | 1.76.1 | Browsers & Internet | Answer: rclone v1.76.1 |
| `Syncthing.Syncthing` | 2.2.0 | Browsers & Internet | Answer: syncthing v2.2.0 "Hafnium Hornet" (go1.27.4 windows-amd64) b |
| `schollz.croc` | 11.6.0 | Browsers & Internet | Answer: croc version 11.6.0 |
| `Cloudflare.cloudflared` | 2026.12.2 | Browsers & Internet | Answer: cloudflared version 2026.12.2 (built 2026-12-17T05:15 UTC) |
| `CaddyServer.Caddy` | 2.11.9 | Browsers & Internet | Answer: v2.11.9 h1:bhZtcRKQOq0fuLvEgCdPYvUxXyGn9kzjG4lh2332DTE= |
| `svenstaro.miniserve` | 0.35.0 | Browsers & Internet | Answer: miniserve 0.35.0 |
| `sigoden.Dufs` | 0.47.0 | Browsers & Internet | Answer: dufs 0.47.0 |
| `getzola.zola` | 0.23.6 | Browsers & Internet | Answer: zola 0.23.6 |
| `fullstorydev.grpcurl` | 1.9.4 | Browsers & Internet | Answer: grpcurl.exe v1.9.4 |
| `FiloSottile.mkcert` | 1.4.4 | Browsers & Internet | Answer: v1.4.4 |
| `Gyan.FFmpeg` | 9.1 | Media & Audio | Answer: Universal media converter |
| `Gyan.FFmpeg.Essentials` | 9.0.2 | Media & Audio | Answer: Universal media converter |
| `MediaArea.MediaInfo` | 26.12 | Media & Audio | Answer: MediaInfo Command line, |
| `MediaArea.MediaInfo.GUI` | 26.12 | Media & Audio | Window: Preferences |
| `MoritzBunkus.MKVToolNix` | 103.0.0 | Media & Audio | Answer: mkvextract v103.0 ('The Darkness') 64-bit |
| `VideoLAN.VLC` | 3.0.24 | Media & Audio | Window: VLC media player |
| `PeterPawlowski.foobar2000` | 2.26.4 | Media & Audio | Window: foobar2000 v2.26.4 |
| `clsid2.mpc-hc` | 2.8.7 | Media & Audio | Window: Media Player Classic Home Cinema |
| `Xiph.FLAC` | 1.5.0 | Media & Audio | Answer: flac 1.5.0 |
| `OliverBetz.ExifTool` | 13.69 | Media & Audio | Answer: NAME |
| `FlorianHeidenreich.Mp3tag` | 3.37.1 | Media & Audio | Window: Mp3tag v3.37.1  -  C:\users\ user \AppData\Local\Temp\Mp3tag v3.37.1\ |
| `Audacity.Audacity` | 4.0.2.263060742 | Media & Audio | Window: Audacity4 |
| `HandBrake.HandBrake.CLI` | 1.11.2 | Media & Audio | Answer: HandBrake 1.11.2 |
| `wez.atomicparsley` | 20240608.083822.1ed9031 | Media & Audio | Answer: AtomicParsley version: 20240608.083822.0 1ed9031faaea5c75f88 |
| `ImageMagick.ImageMagick` | 7.1.2.38 | Graphics & Design | Answer: Version: ImageMagick 7.1.2-38 Q16-HDRI x64 66f4398:20261213 |
| `IrfanSkiljan.IrfanView` | 4.76 | Graphics & Design | Window: IrfanView |
| `XnSoft.XnView.Classic` | 2.52.7 | Graphics & Design | Window: XnView - Configuration wizard |
| `FastStone.Viewer` | 8.5 | Graphics & Design | Window: FastStone Image Viewer 8.5 |
| `nomacs.nomacs` | 3.22.6 | Graphics & Design | Window: nomacs   Image Lounge |
| `jurplel.qView` | 7.1 | Graphics & Design | Window: qView |
| `sylikc.JPEGView` | 1.3.46.0 | Graphics & Design | Window: JPEGView |
| `Shssoichiro.Oxipng` | 10.2.1 | Graphics & Design | Answer: oxipng 10.2.1 |
| `OptiPNG.OptiPNG` | 7.9.1 | Graphics & Design | Answer: OptiPNG version 7.9.1 |
| `UB-Mannheim.TesseractOCR` | 5.4.0.20240606 | Graphics & Design | Answer: v5.4.0.20240606 |
| `hpjansson.Chafa` | 1.18.3 | Graphics & Design | Answer: Chafa version 1.18.3 |
| `Bandisoft.Honeyview` | 5.53 | Graphics & Design | Window: Honeyview 5.53 |
| `OpenSCAD.OpenSCAD` | 2021.01 | Graphics & Design | Window: Welcome to OpenSCAD |
| `LibreCAD.LibreCAD` | 2.2.1.6 | Graphics & Design | Window: Welcome |
| `Ghisler.TotalCommander` | 11.58.1 | File Management | Window: Total Commander |
| `MarekJasinski.FreeCommanderXE` | 2026.0.0.941 | File Management | Window: FreeCommander |
| `GNU.MidnightCommander` | 4.8.33.236 | File Management | Answer: BusyBox v1.37.0-FRP-5301-gda71f7c57 (2024-02-20 13:56:32 GMT |
| `eza-community.eza` | 0.23.5 | File Management | Answer: eza eza - A modern, maintained replacement for ls |
| `lsd-rs.lsd` | 1.2.0 | File Management | Answer: lsd 1.2.0 |
| `bootandy.dust` | 1.2.8 | File Management | Answer: Dust 1.2.8 |
| `AntibodySoftware.WizTree` | 4.35 | File Management | Window: [C:]  - WizTree |
| `WinDirStat.WinDirStat` | 2.9.3 | File Management | Window: WinDirStat 2.9.3 |
| `UderzoSoftware.SpaceSniffer` | 2.2.0.27 | File Management | Window: SpaceSniffer 2.2.0.27 - www.uderzo.it |
| `voidtools.Everything` | 1.4.1.1032 | File Management | Window: Everything |
| `FastCopy.FastCopy` | 5.12.1 | File Management | Window: FastCopy ver5.12.1 (Admin) |
| `CodeSector.TeraCopy` | 4.0.5 | File Management | Window: TeraCopy |
| `TGRMNSoftware.BulkRenameUtility` | 4.1.0.1 | File Management | Window: Bulk Rename Utility |
| `PuTTY.PuTTY` | 0.85.0.0 | Networking & Remote | Window: PuTTY Configuration |
| `Insecure.Nmap` | 7.80 | Networking & Remote | Answer: Nmap version 7.80 ( https://nmap.org ) |
| `ar51an.iPerf3` | 3.22.2 | Networking & Remote | Answer: iperf 3.22.2 (cJSON 1.7.15) |
| `orf.gping` | 1.21.0 | Networking & Remote | Answer: gping 1.21.0 |
| `bee-san.RustScan` | 2.4.1 | Networking & Remote | Answer: rustscan 2.4.1 |
| `Smallstep.step` | 0.31.1 | Networking & Remote | Answer: Smallstep CLI/0.31.1 (windows/amd64) |
| `ShiningLight.OpenSSL.Light` | 4.1.1 | Networking & Remote | Answer: OpenSSL 4.1.1 1 Dec 2026 (Library: OpenSSL 4.1.1 1 Dec 2026) |
| `epi052.feroxbuster` | 2.13.1 | Networking & Remote | Answer: feroxbuster 2.13.1 |
| `KeePassXCTeam.KeePassXC` | 2.8.0 | Security & Cryptography | Window: KeePassXC |
| `FiloSottile.age` | 1.4.0 | Security & Cryptography | Answer: v1.4.0 |
| `str4d.rage` | 0.13.0 | Security & Cryptography | Answer: rage 0.13.0 |
| `Gitleaks.Gitleaks` | 8.30.1 | Security & Cryptography | Answer: gitleaks version 8.30.1 |
| `AquaSecurity.Trivy` | 0.77.0 | Security & Cryptography | Answer: Version: 0.77.0 |
| `Anchore.Syft` | 1.58.0 | Security & Cryptography | Answer: syft 1.58.0 |
| `Anchore.Grype` | 0.124.0 | Security & Cryptography | Answer: grype 0.124.0 |
| `Google.OSVScanner` | 2.8.0 | Security & Cryptography | Answer: osv-scanner version: 2.8.0 |
| `GnuPG.GnuPG` | 2.5.24 | Security & Cryptography | Answer: dirmngr (GnuPG) 2.5.24 |
| `RHash.RHash` | 1.4.6 | Security & Cryptography | Answer: RHash v1.4.6 |
| `VirusTotal.YARA` | 4.6.0 | Security & Cryptography | Answer: 4.6.0 |
| `NirSoft.HashMyFiles` | 2.52 | Security & Cryptography | Window: HashMyFiles |
| `Microsoft.Sysinternals.Sigcheck` | 2.93 | Security & Cryptography | Window: sigcheck License Agreement |
| `Microsoft.Sysinternals.Handle` | 5.0 | Security & Cryptography | Answer: Nthandle v5.0 - Handle viewer |
| `Microsoft.Sysinternals.TCPView` | 4.19 | Security & Cryptography | Window: TcpView License Agreement |
| `Microsoft.Sysinternals.Autoruns` | 14.31 | Security & Cryptography | Window: Autoruns License Agreement |
| `Microsoft.Sysinternals.SDelete` | 2.06 | Security & Cryptography | Window: SDelete License Agreement |
| `Microsoft.Sysinternals.ZoomIt` | 12.33 | Security & Cryptography | Window: ZoomIt License Agreement |
| `Microsoft.Sysinternals.BGInfo` | 4.34 | Security & Cryptography | Window: BGInfo License Agreement |
| `JohnMacFarlane.Pandoc` | 3.15 | Documents & Publishing | Answer: pandoc 3.15 |
| `Typst.Typst` | 0.15.1 | Documents & Publishing | Answer: typst 0.15.1 (9dfd3a08) |
| `QPDF.QPDF` | 12.4.3 | Documents & Publishing | Answer: qpdf version 12.4.3 |
| `charmbracelet.glow` | 3.1.0 | Documents & Publishing | Answer: glow version 3.1.0 (6ede681) |
| `charmbracelet.gum` | 2.0.2 | Documents & Publishing | Answer: gum version v2.0.2 (879f048) |
| `charmbracelet.vhs` | 2.0.1 | Documents & Publishing | Answer: vhs version v2.0.1 (7952ba1) |
| `Giuspen.Cherrytree` | 1.7.4 | Documents & Publishing | Window: CherryTree 1.7.4 |
| `pbek.QOwnNotes` | 26.12.10 | Documents & Publishing | Window: Welcome to QOwnNotes |
| `Sigil-Ebook.Sigil` | 2.8.7 | Documents & Publishing | Window: untitled.epub - epub3.0 - Sigil [std] |
| `Ventoy.Ventoy` | 1.1.18 | Utilities & System | Window: Vlnk |
| `CrystalDewWorld.CrystalDiskInfo` | 9.9.5 | Utilities & System | Window:  CrystalDiskInfo 9.9.5 x86 |
| `CrystalDewWorld.CrystalDiskMark` | 9.0.3 | Utilities & System | Window:  CrystalDiskMark 9.0.3 x86 [Admin] |
| `CPUID.CPU-Z` | 3.02.1 | Utilities & System | Window: (no title) |
| `Fastfetch-cli.Fastfetch` | 2.73.1 | Utilities & System | Answer: fastfetch 2.73.1 (x86_64) |
| `dbrgn.tealdeer` | 1.9.1 | Utilities & System | Answer: tealdeer 1.9.1 |
| `dalance.procs` | 0.14.12 | Utilities & System | Answer: procs "0.14.12 ( rev: 8ad5da5, rustc: 1.96.0, build at: 2026 |
| `Clement.bottom` | 0.15.0 | Utilities & System | Answer: bottom 0.15.0 |
| `sharkdp.hexyl` | 0.17.0 | Utilities & System | Answer: hexyl 0.17.0 |
| `twpayne.chezmoi` | 2.75.0 | Utilities & System | Answer: chezmoi version v2.75.0, commit 2db10fbbe519c47a6dededc29389 |
| `topgrade-rs.topgrade` | 18.0.0 | Utilities & System | Answer: topgrade 18.0.0 |
| `chrisant996.Clink` | 1.9.37 | Utilities & System | Answer: 1.9.37.7ac257 |
| `gerardog.gsudo` | 2.6.1 | Utilities & System | Answer: gsudo v2.6.1 (Branch.tags-v2.6.1.Sha.b7376285a6bb7b180f8a28b |
| `hasherezade.PE-bear` | 0.7.2 | Utilities & System | Window: PE-bear v0.7.2 |
| `NirSoft.BlueScreenView` | 1.55 | Utilities & System | Window: BlueScreenView |
| `NirSoft.USBDeview` | 3.10 | Utilities & System | Window: USBDeview |
| `NirSoft.SearchMyFiles` | 3.36 | Utilities & System | Window: Search Options |
| `NirSoft.ShellExView` | 2.01 | Utilities & System | Window: ShellExView |
| `NirSoft.SoundVolumeView` | 2.53 | Utilities & System | Window: SoundVolumeView |
| `NirSoft.GUIPropView` | 1.34 | Utilities & System | Window: GUIPropView |
| `SpeedCrunch.SpeedCrunch` | 1.2.0 | Productivity & Office | Window: SpeedCrunch - Untitled-1 |
| `Qalculate.Qalculate` | 5.13.2 | Productivity & Office | Window: Qalculate! |
| `moneymanagerex.moneymanagerex` | 1.9.5 | Productivity & Office | Window: License agreement |
| `GottCode.FocusWriter` | 1.9.1 | Productivity & Office | Window: FocusWriter |
| `gnuplot.gnuplot` | 6.0 patchlevel 4 | Science, Math & Engineering | Answer: gnuplot 6.0 patchlevel 4 |
| `martinrotter.RSSGuard` | 4.8.6 | Productivity & Office | Window: RSS Guard 4.8.6 |
| `JabRef.JabRef` | 6.0.60000 | Productivity & Office | Window: (no title) |
| `Stellarium.Stellarium` | 26.3 | Science, Math & Engineering | Window: stellarium |
| `AnalogDevices.LTspice` | 26.2.1.3 | Science, Math & Engineering | Window: Share usage data with Analog Devices? |
| `HexChat.HexChat` | 2.16.2 | Communication & Social | Window: Network List - HexChat |
| `Pidgin.Pidgin` | 2.14.14 | Communication & Social | Window: Accounts |
| `Mumble.Mumble.Client` | 1.5.939 | Communication & Social | Window: Mumble |
| `Sylpheed.Sylpheed` | 3.7 | Communication & Social | Window: Sylpheed 3.7.0 |
| `VisualBoyAdvance-M.VisualBoyAdvance-M` | 2.2.3 | Gaming & Emulation | Window: VisualBoyAdvance-M 2.2.3 |
| `melonDS.melonDS` | 1.1 | Gaming & Emulation | Window: melonDS 1.1 |
| `ScummVM.ScummVM` | 2026.4.0 | Gaming & Emulation | Answer: Default configuration file missing, creating a new one |
| `DOSBox.DOSBox` | 0.74-3 | Gaming & Emulation | Window: DOSBox Status Window |
| `joncampbell123.DOSBox-X` | 2026.12.01 | Gaming & Emulation | Window: DOSBox-X |
| `OpenTTD.OpenTTD` | 16.0 | Gaming & Emulation | Window: OpenTTD 16.0 |
| `OpenRCT2.OpenRCT2` | 0.5.8 | Gaming & Emulation | Window: OpenRCT2 |
| `GodotEngine.GodotEngine` | 4.8 | Gaming & Emulation | Window: (no title) |
| `OramaInteractive.Pixelorama` | 1.2.4 | Gaming & Emulation | Window: (no title) |
| `PPSSPPTeam.PPSSPP` | 2.0.1 | Gaming & Emulation | Window: PPSSPP v2.0.1 |
| `Git.Git` | 2.56.1.2 | Development & Compilers | Answer: git version 2.56.1.windows.2 |
| `SAP.btp` | 2.124.0 | Development & Compilers | Answer: SAP BTP command line interface (client v2.124.0) |
| `VSS.VSS` | 3.5.0 | Development & Compilers | Answer:  [1;35mVSS Programming Language [0m |
| `DoiT.dci` | 2.9.1 | Development & Compilers | Answer: dci.exe version 2.9.1 |
| `GeoD.CLI` | 0.1.1 | Development & Compilers | Answer: geod 0.1.1 |
| `Gnit.Bbl` | 2.0 | Development & Compilers | Answer: bbl version v2.0 |
| `Kado.Cin` | 0.1.6 | Development & Compilers | Answer: 0.1.6 |
| `XBOX.cli` | 0.8.1 | Development & Compilers | Answer: 0.8.1 |
| `AudD.CLI` | 0.2.0 | Development & Compilers | Answer: audd 0.2.0 (commit 41ea865096613ca0049ba54127913621ec81e9e9, |
| `Ahoy.Ahoy` | 3.1.0 | Development & Compilers | Answer: v3.1.0 |
| `AndVl1.gw` | 0.2.14 | Development & Compilers | Answer: gw 0.2.14 |
| `cvfile.cv` | 0.3.1 | File Management | Answer: cv 0.3.1 (sdk 0.3.1, spec 1.0) |
| `MDZip.Cli` | 2.2.0 | Compression & Archiving | Answer: 2.2.0 |
| `Objz.Rmcl` | 0.6.4 | Development & Compilers | Answer: rmcl 0.6.4 |
| `PortX.ptx` | 1.0.31 | Networking & Remote | Answer: _________________________  ___ |

## `choco`

| Package | Version | Category | What was seen |
|---|---|---|---|
| `7zip` | 26.6.0 | Compression & Archiving | Answer: 7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 20 |
| `7zip.portable` | 26.6.0 | Compression & Archiving | Answer: 7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 20 |
| `peazip.portable` | 10.5.0 | Compression & Archiving | Window: Computer's root |
| `upx` | 5.3.1 | Compression & Archiving | Answer: upx 5.3.1 |
| `zstandard` | 1.6.0.20261206 | Compression & Archiving | Answer: *** Zstandard CLI (64-bit) v1.6.0, by Yann Collet *** |
| `gzip` | 1.3.12 | Compression & Archiving | Answer: gzip 1.3.12 |
| `zip` | 3.0.0.20251001 | Compression & Archiving | Answer: Copyright (c) 1990-2008 Info-ZIP - Type 'zip "-L"' for softw |
| `innoextract` | 1.9 | Compression & Archiving | Answer: innoextract 1.9 |
| `unrar` | 5.30 | Compression & Archiving | Answer: UNRAR 6.24 x86 freeware      Copyright (c) 1993-2023 Alexand |
| `winrar` | 7.23.0 | Compression & Archiving | Window: WinRAR (evaluation copy) |
| `geany` | 2.1.0 | Text Editors & IDEs | Window: untitled - Geany |
| `sublimetext4` | 4.0.0.421500 | Text Editors & IDEs | Window: untitled • - Sublime Text (UNREGISTERED) |
| `neovim` | 0.13.1-beta | Text Editors & IDEs | Answer: NVIM v0.14.0-dev-81+gbd1947bf2d |
| `helix` | 25.7.1 | Text Editors & IDEs | Answer: helix 25.07.1 (a05c151b) |
| `micro` | 2.0.11 | Text Editors & IDEs | Answer: Version: 2.0.11 |
| `vim` | 9.2.1536 | Text Editors & IDEs | Answer: VIM - Vi IMproved 9.2 (2026 Feb 14, compiled Dec 17 2026 01: |
| `winmerge` | 2.16.60.2 | Text Editors & IDEs | Window: WinMerge |
| `hxd` | 2.5.0.0 | Text Editors & IDEs | Window: HxD |
| `imhex` | 1.38.1 | Text Editors & IDEs | Answer:  [1mImHex Hex Editor [0m |
| `cudatext` | 1.242.1.5 | Text Editors & IDEs | Window: Welcome - CudaText |
| `pspad` | 5.5.3.895 | Text Editors & IDEs | Window: (no title) |
| `bowpad` | 2.9.6 | Text Editors & IDEs | Window: (no title) |
| `ripgrep` | 16.0.0 | Development & Compilers | Answer: ripgrep 16.0.0 (rev 669cb4c755) |
| `fd` | 10.5.2 | Development & Compilers | Answer: fd 10.5.2 |
| `bat` | 0.27.0 | Development & Compilers | Answer: bat 0.27.0 (a1a7917) |
| `fzf` | 0.76.0 | Development & Compilers | Answer: 0.76.0 (96b2a980) |
| `delta` | 0.25.0 | Development & Compilers | Answer: delta 0.25.0 |
| `hyperfine` | 1.21.0 | Development & Compilers | Answer: hyperfine 1.21.0 |
| `tokei` | 13.0.0-alpha0 | Development & Compilers | Answer: tokei 13.0.0-alpha.0 compiled with serialization support: js |
| `zoxide` | 0.9.2 | Development & Compilers | Answer: zoxide 0.9.2 |
| `starship` | 1.28.1 | Development & Compilers | Answer: starship 1.28.1 |
| `just` | 1.59.0 | Development & Compilers | Answer: just 1.59.0 |
| `make` | 4.4.1 | Development & Compilers | Answer: GNU Make 4.4.1 |
| `ninja` | 1.13.2 | Development & Compilers | Answer: 1.13.2 |
| `cmake.portable` | 4.5.2 | Development & Compilers | Answer: cmake version 4.5.2 |
| `nasm` | 3.2.0 | Development & Compilers | Answer: NASM version 3.02 compiled on Jun 28 2026 |
| `shellcheck` | 0.9.0 | Development & Compilers | Answer: ShellCheck - shell script analysis tool |
| `shfmt` | 3.15.0 | Development & Compilers | Answer: v3.15.0 |
| `actionlint` | 1.7.12 | Development & Compilers | Answer: 1.7.12 |
| `hadolint` | 2.15.1 | Development & Compilers | Answer: Haskell Dockerfile Linter 2.15.1 |
| `ruff` | 0.17.4 | Development & Compilers | Answer: ruff 0.17.4 |
| `uv` | 0.14.0 | Development & Compilers | Answer: uv 0.14.0 (5fa93ac02 2026-12-17 x86_64-pc-windows-msvc) |
| `universal-ctags` | 2022.06.05 | Development & Compilers | Answer: Universal Ctags 5.9.0(80ee839), Copyright (C) 2015-2022 Univ |
| `doxygen.portable` | 1.14.0 | Development & Compilers | Answer: 1.14.0 (cbe58f6237b2238c9af7f51c6b7afb8bbf52c866) |
| `protoc` | 37.1.0 | Development & Compilers | Answer: libprotoc 37.1 |
| `biome` | 1.5.75 | Development & Compilers | Answer: bio 1.5.75/20200324190528 |
| `watchexec` | 2.9.1 | Development & Compilers | Answer: watchexec 2.9.1 (2987087c 2026-12-10) +pid1 |
| `gh` | 2.108.0 | Development & Compilers | Answer: gh version 2.108.0 (2026-12-16) |
| `glab` | 1.140.0 | Development & Compilers | Answer: glab 1.140.0 (4f7fcdcd0) |
| `lazygit` | 0.66.0 | Development & Compilers | Answer: commit=c5f7158154602d23b0750d4304c73e2aead8df5b, build date= |
| `gitui` | 0.28.1 | Development & Compilers | Answer: gitui 0.28.1 |
| `difftastic` | 0.70.0 | Development & Compilers | Answer: Difftastic 0.70.0 |
| `go-task` | 3.54.0 | Development & Compilers | Answer: 3.54.0 |
| `act-cli` | 0.2.99 | Development & Compilers | Answer: act version 0.2.99 |
| `gawk` | 5.3.2 | Development & Compilers | Answer: GNU Awk 5.3.2, API 4.0, (GNU MPFR 4.0.2, GNU MP 6.1.2) |
| `sed` | 4.9.0.20260603 | Development & Compilers | Answer: C:\tools\sed\tools\sed.exe (GNU sed) 4.9 |
| `grep` | 3.11.0 | Development & Compilers | Answer: grep.exe (GNU grep) 3.11 |
| `diffutils` | 2.8.7 | Development & Compilers | Answer: cmp (GNU diffutils) 2.8.7 |
| `patch` | 2.5.9 | Development & Compilers | Answer: patch 2.5.9 |
| `direnv` | 2.38.2 | Development & Compilers | Answer: 2.38.2 |
| `yasm` | 1.2.0 | Development & Compilers | Answer: yasm 1.2.0 |
| `jq` | 1.8.2 | Database & Data Science | Answer: jq-1.8.2 |
| `yq` | 4.54.3 | Database & Data Science | Answer: yq (https://github.com/mikefarah/yq/) version v4.54.3 |
| `sqlitebrowser.portable` | 3.13.1 | Database & Data Science | Window: DB Browser for SQLite |
| `duckdb` | 2.0.1 | Database & Data Science | Answer: v2.0.1 (Cyanoptera) 8d78114e90 |
| `miller` | 6.24.0 | Database & Data Science | Answer: mlr 6.24.0 |
| `dasel` | 3.2.1 | Database & Data Science | Answer: v3.2.1 |
| `gron` | 0.7.1 | Database & Data Science | Answer: gron version dev |
| `fx` | 24.0.0 | Database & Data Science | Answer: 24.0.0 |
| `xsv` | 0.13.0 | Database & Data Science | Answer: 0.13.0 |
| `nushell` | 0.117.0.20261114 | Database & Data Science | Answer: 0.117.0 |
| `usql` | 0.21.6 | Database & Data Science | Answer: usql 0.21.6 |
| `curl` | 8.23.0 | Browsers & Internet | Answer: curl 8.23.0 (x86_64-w64-mingw32) libcurl/8.23.0 LibreSSL/4.3 |
| `Wget` | 1.25.0 | Browsers & Internet | Answer: GNU Wget 1.25.0 built on mingw32. |
| `aria2` | 1.37.0 | Browsers & Internet | Answer: aria2 version 1.37.0 |
| `xh` | 0.26.3 | Browsers & Internet | Answer: xh 0.26.3 |
| `hurl` | 8.1.0 | Browsers & Internet | Answer: hurl 8.1.0 (Windows) libcurl/8.23.0 Schannel zlib/1.3.2 nght |
| `k6` | 2.4.0 | Browsers & Internet | Answer: k6.exe v2.4.0 (commit/dd9395906d, go1.26.11, windows/amd64) |
| `yt-dlp` | 2026.12.18.232715-nightly | Browsers & Internet | Answer: 2026.12.18.232715 |
| `gallery-dl` | 1.32.20-dev20261106 | Browsers & Internet | Answer: 1.33.0-dev:2026.11.06 |
| `rclone.portable` | 1.76.1 | Browsers & Internet | Answer: rclone v1.76.1 |
| `syncthing` | 2.2.0 | Browsers & Internet | Answer: syncthing v2.2.0 "Hafnium Hornet" (go1.27.4 windows-amd64) b |
| `croc` | 11.7.4 | Browsers & Internet | Answer: croc version 11.7.4 |
| `cloudflared` | 2026.12.2 | Browsers & Internet | Answer: cloudflared version 2026.12.2 (built 2026-12-17T05:15 UTC) |
| `caddy` | 2.11.9 | Browsers & Internet | Answer: v2.11.9 h1:bhZtcRKQOq0fuLvEgCdPYvUxXyGn9kzjG4lh2332DTE= |
| `zola` | 0.23.6 | Browsers & Internet | Answer: zola 0.23.6 |
| `mkcert` | 1.4.4 | Browsers & Internet | Answer: v1.4.4 |
| `ngrok` | 3.39.16 | Browsers & Internet | Answer: ngrok version 3.39.16 |
| `ffmpeg` | 9.1.0 | Media & Audio | Answer: Universal media converter |
| `mediainfo-cli` | 26.12.0 | Media & Audio | Answer: MediaInfo Command line, |
| `mediainfo` | 26.12.0 | Media & Audio | Window: Preferences |
| `mkvtoolnix.portable` | 71.1.0 | Media & Audio | Answer: bluray_dump v71.1.0 ('Fortitude') 64-bit |
| `vlc` | 3.0.24 | Media & Audio | Window: VLC media player |
| `foobar2000` | 2.26.4 | Media & Audio | Window: foobar2000 v2.26.4 |
| `mpc-hc-clsid2` | 2.8.7 | Media & Audio | Window: Media Player Classic Home Cinema |
| `flac` | 1.3.4 | Media & Audio | Answer: flac 1.3.4 |
| `lame` | 3.100.20200409 | Media & Audio | Answer: LAME 64bits version 3.100.1 (http://lame.sf.net) |
| `sox.portable` | 14.4.1 | Media & Audio | Answer: C:\tools\sox-portable\lib\sox.exe:      SoX v14.4.1 |
| `mp3tag` | 3.37.1 | Media & Audio | Window: Mp3tag v3.37.1  -  C:\users\ user \AppData\Local\Temp\Mp3tag v3.37.1\ |
| `kid3` | 3.10.2 | Media & Audio | Window: Kid3 |
| `audacity` | 3.7.9 | Media & Audio | Window: Searching for plugins |
| `freac.portable` | 1.1.7 | Media & Audio | Window: fre:ac - free audio converter v1.1.7 |
| `atomicparsley` | 20240608.83822.1 | Media & Audio | Answer: AtomicParsley version: 20240608.083822.0 1ed9031faaea5c75f88 |
| `opus-tools` | 0.2.0.20221010 | Media & Audio | Answer: opusdec opus-tools 0.2 (using libopus 1.3-rc2) |
| `irfanview` | 4.76.0 | Graphics & Design | Window: IrfanView |
| `fsviewer` | 8.5.0 | Graphics & Design | Window: FastStone Image Viewer 8.5 |
| `jpegview` | 1.3.46 | Graphics & Design | Window: JPEGView |
| `oxipng` | 9.1.5 | Graphics & Design | Answer: oxipng 9.1.5 |
| `OptiPNG` | 7.9.1 | Graphics & Design | Answer: OptiPNG version 7.9.1 |
| `pngquant` | 3.0.3 | Graphics & Design | Answer: 2.17.0 (September 2021) |
| `webp` | 1.0.0 | Graphics & Design | Answer: Usage: anim_diff  image1   image2  [options] |
| `gifsicle` | 1.97.0 | Graphics & Design | Answer: gifdiff (LCDF Gifsicle) 1.97 |
| `librecad` | 2.2.1.5 | Graphics & Design | Window: Welcome |
| `totalcommander` | 11.58.1 | File Management | Window: Total Commander |
| `freecommander-xe.portable` | 2016.715 | File Management | Window: FreeCommander |
| `mc` | 4.8.33.236 | File Management | Answer: GNU Midnight Commander 4.8.33, build:236 |
| `lf` | 0.26 | File Management | Answer: r26 |
| `eza` | 0.23.5 | File Management | Answer: eza eza - A modern, maintained replacement for ls |
| `lsd` | 1.2.0 | File Management | Answer: lsd 1.2.0 |
| `dust` | 1.2.5 | File Management | Answer: Dust 1.2.5 |
| `WinDirStat` | 2.9.3 | File Management | Window: WinDirStat 2.9.3 |
| `spacesniffer` | 1.3.0.2 | File Management | Window: SpaceSniffer 1.3.0.2 - www.uderzo.it |
| `fastcopy.portable` | 5.12.0 | File Management | Window: FastCopy ver5.12.0 (Admin) |
| `teracopy` | 4.0.5 | File Management | Window: TeraCopy |
| `filezilla` | 3.72.1 | File Management | Window: FileZilla |
| `grepwin` | 2.1.12 | File Management | Window: grepWin : |
| `putty.portable` | 0.85.0 | Networking & Remote | Window: PuTTY Configuration |
| `kitty.portable` | 0.67.0.0 | Networking & Remote | Answer: �� �� �� �� �� ��' |
| `gping` | 1.17.3 | Networking & Remote | Answer: gping 1.17.3 |
| `trippy` | 0.13.0 | Networking & Remote | Answer: trip 0.13.0 |
| `rustscan` | 2.4.1 | Networking & Remote | Answer: rustscan 2.4.1 |
| `websocat` | 1.14.2 | Networking & Remote | Answer: websocat 1.14.2 |
| `feroxbuster` | 2.8.0 | Networking & Remote | Answer: feroxbuster 2.8.0 |
| `minisign` | 0.8.0 | Security & Cryptography | Answer: minisign 0.8 |
| `sops` | 3.13.3 | Security & Cryptography | Answer: sops 3.13.3 (latest) |
| `gitleaks` | 8.30.1 | Security & Cryptography | Answer: gitleaks version 8.30.1 |
| `trufflehog` | 3.100.2 | Security & Cryptography | Answer: trufflehog 3.100.2 |
| `trivy` | 0.77.0 | Security & Cryptography | Answer: Version: 0.77.0 |
| `syft` | 1.58.0 | Security & Cryptography | Answer: syft 1.58.0 |
| `grype` | 0.124.0 | Security & Cryptography | Answer: grype 0.124.0 |
| `osv-scanner` | 1.6.2 | Security & Cryptography | Answer: osv-scanner version: 1.6.2 |
| `rhash` | 1.3.8 | Security & Cryptography | Answer: RHash v1.3.8 |
| `yara` | 4.6.0 | Security & Cryptography | Answer: 4.6.0 |
| `hashmyfiles` | 2.52.0 | Security & Cryptography | Window: HashMyFiles |
| `sigcheck` | 2.93.0 | Security & Cryptography | Window: sigcheck License Agreement |
| `handle` | 5.0 | Security & Cryptography | Answer: Nthandle v5.0 - Handle viewer |
| `procexp` | 17.22.0 | Security & Cryptography | Window: Process Explorer License Agreement |
| `TcpView` | 4.19 | Security & Cryptography | Window: TcpView License Agreement |
| `autoruns` | 14.31.0 | Security & Cryptography | Window: Autoruns License Agreement |
| `sdelete` | 2.6.0 | Security & Cryptography | Window: SDelete License Agreement |
| `zoomit` | 12.33.0 | Security & Cryptography | Window: ZoomIt License Agreement |
| `bginfo` | 4.34.0 | Security & Cryptography | Window: BGInfo License Agreement |
| `sumatrapdf.portable` | 3.6.1 | Documents & Publishing | Window: SumatraPDF |
| `pandoc` | 3.15.0 | Documents & Publishing | Answer: pandoc 3.15 |
| `typst` | 0.15.1 | Documents & Publishing | Answer: typst 0.15.1 (9dfd3a08) |
| `tectonic` | 0.3.2 | Documents & Publishing | Answer: Tectonic 0.3.2 |
| `qpdf` | 12.4.3 | Documents & Publishing | Answer: fix-qdf from qpdf version 12.4.3 |
| `mupdf` | 1.28.5 | Documents & Publishing | Window: MuPDF: Open PDF file |
| `glow` | 3.1.0 | Documents & Publishing | Answer: glow version 3.1.0 (6ede681) |
| `gum` | 2.0.2 | Documents & Publishing | Answer: gum version v2.0.2 (879f048) |
| `d2` | 0.11.0 | Documents & Publishing | Answer: v0.11.0 |
| `cherrytree` | 1.7.4 | Documents & Publishing | Window: CherryTree 1.7.4 |
| `qownnotes` | 26.12.10 | Documents & Publishing | Window: Welcome to QOwnNotes |
| `sigil` | 2.8.6 | Documents & Publishing | Window: Sigil |
| `ventoy` | 1.1.19 | Utilities & System | Window: Ventoy2Disk  X86 |
| `crystaldiskinfo.portable` | 9.9.5 | Utilities & System | Window:  CrystalDiskInfo 9.9.5 x86 |
| `crystaldiskmark.portable` | 9.0.3 | Utilities & System | Window:  CrystalDiskMark 9.0.3 x86 [Admin] |
| `cpu-z.portable` | 3.2.1 | Utilities & System | Window: (no title) |
| `hwinfo.portable` | 8.30.0 | Utilities & System | Window: HWiNFO® 32 |
| `fastfetch` | 2.68.1 | Utilities & System | Answer: fastfetch 2.68.1 (x86_64) |
| `tealdeer` | 1.9.1 | Utilities & System | Answer: tealdeer 1.9.1 |
| `procs` | 0.14.12 | Utilities & System | Answer: procs "0.14.12 ( rev: 8ad5da5, rustc: 1.96.0, build at: 2026 |
| `bottom` | 0.15.0 | Utilities & System | Answer: bottom 0.15.0 |
| `hexyl` | 0.17.0 | Utilities & System | Answer: hexyl 0.17.0 |
| `chezmoi` | 2.75.0 | Utilities & System | Answer: chezmoi version v2.75.0, commit 2db10fbbe519c47a6dededc29389 |
| `choose` | 1.3.7 | Utilities & System | Answer: choose 1.3.7 |
| `fselect` | 0.10.4 | Utilities & System | Answer: fselect 0.10.4 |
| `topgrade` | 18.0.0 | Utilities & System | Answer: topgrade 18.0.0 |
| `bluescreenview.portable` | 1.55 | Utilities & System | Window: BlueScreenView |
| `usbdeview` | 3.10.0 | Utilities & System | Window: USBDeview |
| `searchmyfiles` | 3.36.0 | Utilities & System | Window: Search Options |
| `wifiinfoview` | 3.0.0 | Utilities & System | Window: WifiInfoView   -  Full Details Mode |
| `soundvolumeview` | 2.53.0 | Utilities & System | Window: SoundVolumeView |
| `nircmd` | 2.86 | Utilities & System | Window: NirCmd |
| `nirlauncher` | 1.30.5 | Utilities & System | Window: NirLauncher |
| `dos2unix` | 7.5.8 | Utilities & System | Answer: dos2unix 7.5.8 (2026-12-09) |
| `tree` | 1.5.2.2 | Utilities & System | Answer: tree v1.5.2.2 (c) 1996 - 2009 by Steve Baker, Thomas Moore, |
| `less` | 679.0 | Utilities & System | Answer: less 679 (Spencer V8 regular expressions) |
| `file` | 5.45 | Utilities & System | Answer: C:\tools\file\tools\x64\file.exe-5.45 |
| `xxd` | 1.11 | Utilities & System | Answer: xxd v1.11, 8 jun 2013 by Juergen Weigert et al. (Win32) |
| `busybox` | 6354.0.0 | Utilities & System | Answer: BusyBox v1.39.0-FRP-6354-g5f09fb446 (2026-10-27 09:12:06 UTC |
| `speedcrunch.portable` | 1.2.0 | Productivity & Office | Window: SpeedCrunch - Untitled-1 |
| `qalculate` | 5.13.2 | Productivity & Office | Answer: 5.13.0 |
| `focuswriter` | 1.5.1 | Productivity & Office | Window: FocusWriter |
| `RssGuard` | 4.8.1 | Productivity & Office | Window: RSS Guard 4.8.1 |
| `dia` | 0.97.2.2 | Productivity & Office | Answer: Dia version 0.97.2, compiled 19:41:55 Dec 22 2011 |
| `gnuplot` | 6.0.4 | Science, Math & Engineering | Answer: gnuplot 6.0 patchlevel 4 |
| `stellarium` | 26.3.0 | Science, Math & Engineering | Window: stellarium |
| `ltspice` | 26.2.1.3 | Science, Math & Engineering | Window: Share usage data with Analog Devices? |
| `qcad` | 27.1.0 | Science, Math & Engineering | Window: QCAD Professional Trial First Start |
| `meshlab` | 2025.7.0 | Science, Math & Engineering | Window: Send Anonymous Statistics |
| `hexchat` | 2.16.2 | Communication & Social | Window: Network List - HexChat |
| `mumble` | 1.5.735 | Communication & Social | Window: Mumble |
| `chatterino` | 2.5.5 | Communication & Social | Window: Chatterino 2.5.5 |
| `sylpheed` | 3.7.0 | Communication & Social | Window: Sylpheed 3.7.0 |
| `snes9x` | 1.63.0 | Gaming & Emulation | Window: Snes9x 1.63 |
| `dosbox` | 0.74.3.0 | Gaming & Emulation | Window: DOSBox Status Window |
| `dosbox-x` | 2026.12.1 | Gaming & Emulation | Window: DOSBox-X 2026.12.01: DOSBOX-X - 3000 cycles/ms |
| `godot` | 4.8.0 | Gaming & Emulation | Window: (no title) |
| `tiled` | 1.12.1 | Gaming & Emulation | Window: Tiled |
| `zoom` | 7.2.5.51704 | Communication & Social | Window: Zoom Workplace |
| `python3` | 3.15.3 | Development & Compilers | Answer: Python 3.15.3 |
| `notepadplusplus.install` | 8.9.9.1 | Text Editors & IDEs | Window: new 1 - Notepad++ [Administrator] |
| `7zip.install` | 26.6.0 | Compression & Archiving | Answer: 7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 20 |
| `python` | 3.15.3 | Development & Compilers | Answer: Python 3.15.3 |
| `k-litecodecpackfull` | 20.2.0 | Media & Audio | Window: K-Lite Codec Pack 20.2.0 Full       Codec Tweak Tool 6.7.7 |
| `Everything` | 1.4.11032 | File Management | Window: Everything |
| `python311` | 3.11.9 | Development & Compilers | Answer: Python 3.11.9 |
| `cmake.install` | 4.5.2 | Development & Compilers | Answer: cmake version 4.5.2 |
| `cmake` | 4.5.2 | Development & Compilers | Answer: cmake version 4.5.2 |
| `openssl` | 4.1.1 | Networking & Remote | Answer: OpenSSL 4.1.1 1 Dec 2026 (Library: OpenSSL 4.1.1 1 Dec 2026) |
| `crystaldiskinfo` | 9.9.5 | Utilities & System | Window:  CrystalDiskInfo 9.9.5 x86 |
| `gotomeeting` | 10.19.19950 | Communication & Social | Window: (no title) |
| `libreoffice-still` | 26.8.3 | Productivity & Office | Window: (no title) |
<!-- end -->

## Quick Usage

```bash
# Microsoft Windows Package Manager (17,400+ live packages from Microsoft CDN source2.msix)
winget search notepad
winget show Notepad++.Notepad++
winget install Notepad++.Notepad++ --silent
winget list
winget upgrade --all
winget uninstall Notepad++.Notepad++

# Chocolatey Community Repository (live OData v2 API + native PowerShell 7 chocolateyInstall.ps1)
choco search 7zip
choco info 7zip
choco install 7zip -y
choco list
choco upgrade all -y
choco uninstall 7zip -y
```

CLI tools installed by `winget` or `choco` automatically gain executable shims in `$XDG_DATA_HOME/neodesk/compat/bin` (on `PATH` in Bash, Zsh, Fish, and PowerShell 7), and GUI apps automatically get Freedesktop `.desktop` entries with extracted PE icons. Windows scripts running inside Wine can also invoke `winget.exe` and `choco.exe` natively from `C:\Windows\System32\`.

## The records

All records, with sizes, times and exit codes, are in [`reports/certified-500-apps.json`](../../reports/certified-500-apps.json), written by [`benchmarks/certify_500_apps.py`](../../benchmarks/certify_500_apps.py).
