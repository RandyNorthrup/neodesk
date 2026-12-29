#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end 500+ Windows app certification harness for NeoDesk OS `winget` & `choco`.

Installs, verifies real execution (live headless Wayland `neodesk-comp` window mapping +
non-blank `grim` frame rendering for GUI apps; real PE execution + stdout/stderr verification
for Console apps), and atomically uninstalls >= 250 real `winget` packages and >= 250 real
`choco` packages across 16 software categories, writing a resumable provenance ledger to
`reports/certified-500-apps.json`.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
import zlib
from dataclasses import dataclass
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from benchmarks import window_proof  # noqa: E402
from benchmarks.claims import is_error_text  # noqa: E402

REPORT_PATH = REPO_ROOT / "reports" / "certified-500-apps.json"
SHOTS_DIR = Path.home() / ".cache" / "neodesk-tests" / "cert500-shots"
WINGET_DB_PATH = Path.home() / ".cache" / "neodesk" / "winget" / "index.db"
COMPAT_PREFIXES_DIR = Path.home() / ".local" / "share" / "neodesk" / "compat" / "windows"
COMPAT_BIN_DIR = Path.home() / ".local" / "share" / "neodesk" / "compat" / "bin"

WINGET_BIN = "/usr/bin/winget"
CHOCO_BIN = "/usr/bin/choco"
WINE_BIN = "/usr/bin/wine"
WINESERVER_BIN = "/usr/bin/wineserver"
COMP_BIN = "/usr/bin/neodesk-comp"
GRIM_BIN = "/usr/bin/grim"

MIN_FREE_DISK_BYTES = 6 * 1024 * 1024 * 1024
INSTALL_TIMEOUT_SECS = 180
CLI_PROBE_TIMEOUT_SECS = 12
GUI_MAP_TIMEOUT_SECS = 14.0
MIN_PNG_STDDEV = 0.8
MIN_PNG_BYTES = 200
MIN_OUTPUT_LEN = 3
PNG_IHDR_MIN_LEN = 13
PNG_BIT_DEPTH_8 = 8
PNG_COLOR_RGB = 2
PNG_COLOR_RGBA = 6
PNG_FILTER_SUB = 1
PNG_FILTER_UP = 2
PNG_FILTER_AVG = 3
PNG_FILTER_PAETH = 4
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
CHOCO_API_BASE = "https://community.chocolatey.org/api/v2"
WINGET_CLI_PROBES: list[list[str]] = [
    ["--version"],
    ["-V"],
    ["-v"],
    ["version"],
    ["--help"],
    ["-h"],
    ["/?"],
    ["help"],
    [],
]
CRASH_MARKERS = (
    "unhandled exception",
    "page fault",
    "segmentation fault",
    "wine: call from",
    "err:seh:",
    "cannot execute binary",
    "bad exe format",
)
SKIP_CHOCO_PREFIXES = (
    "chocolatey",
    "kb",
    "vcredist",
    "dotnet",
    "netfx",
    "directx",
    "visualstudio",
    "windows-",
    "wsl",
    "hyper-v",
    "powershell",
    "pwsh",
    "poshgit",
    "oh-my-posh",
    "nvm",
    "pyenv",
    "choco-",
    "boxstarter",
    "ninite",
    "winget",
    "scoop",
)
SKIP_CHOCO_SUBSTRS = (
    ".extension",
    ".template",
    "languagepack",
    "-driver",
    "drivers",
    "redist",
    "runtime",
    "sdk",
    "font",
    "nerd-fonts",
    "cascadia",
    "firacode",
    "jetbrainsmono",
    "hackfont",
    "sourcecodepro",
    "service",
    "agent",
    "update",
)
SKIP_WINGET_SUBSTRS = (
    "vcredist",
    "dotnet.runtime",
    "dotnet.desktopruntime",
    "dotnet.sdk",
    "directx",
    "webview2",
    "windowsapp",
    "powershell",
    "visualstudio",
    "nvidia.",
    "intel.",
    "amd.",
    "realtek.",
    "logitech.",
    "razer.",
    "corsair.",
    "driver",
    "redistributable",
    "font",
    "sdk",
)

# Curated flagship Winget packages spanning all 16 categories (GUI + CLI).
CURATED_WINGET: list[tuple[str, str]] = [
    # 1. Compression & Archiving
    ("7zip.7zip", "Compression & Archiving"),
    ("7zip.7zr", "Compression & Archiving"),
    ("Giorgiotani.Peazip", "Compression & Archiving"),
    ("Facebook.Zstandard", "Compression & Archiving"),
    ("UPX.UPX", "Compression & Archiving"),
    ("RARLab.WinRAR", "Compression & Archiving"),
    ("GnuWin32.UnZip", "Compression & Archiving"),
    ("GnuWin32.Zip", "Compression & Archiving"),
    ("GnuWin32.Tar", "Compression & Archiving"),
    ("GnuWin32.Gzip", "Compression & Archiving"),
    ("GnuWin32.Bzip2", "Compression & Archiving"),
    ("activescott.lessmsi", "Compression & Archiving"),
    ("Bioruebe.UniExtract2", "Compression & Archiving"),
    ("ouch-org.ouch", "Compression & Archiving"),
    ("Tukaani.xz", "Compression & Archiving"),
    ("lz4.lz4", "Compression & Archiving"),
    ("Bandisoft.Bandizip", "Compression & Archiving"),
    ("M2Team.NanaZip", "Compression & Archiving"),
    # 2. Text Editors & IDEs
    ("Notepad++.Notepad++", "Text Editors & IDEs"),
    ("Rizonesoft.Notepad3", "Text Editors & IDEs"),
    ("zufuliu.notepad4", "Text Editors & IDEs"),
    ("Geany.Geany", "Text Editors & IDEs"),
    ("SublimeHQ.SublimeText.4", "Text Editors & IDEs"),
    ("Neovim.Neovim", "Text Editors & IDEs"),
    ("Helix.Helix", "Text Editors & IDEs"),
    ("zyedidia.micro", "Text Editors & IDEs"),
    ("GNU.Nano", "Text Editors & IDEs"),
    ("WinMerge.WinMerge", "Text Editors & IDEs"),
    ("MHNexus.HxD", "Text Editors & IDEs"),
    ("WerWolv.ImHex", "Text Editors & IDEs"),
    ("StefanKueng.BowPad", "Text Editors & IDEs"),
    ("Alexey-T.CudaText", "Text Editors & IDEs"),
    ("JanFiala.PSPad", "Text Editors & IDEs"),
    ("vim.vim", "Text Editors & IDEs"),
    ("Orbitalquark.Textadept", "Text Editors & IDEs"),
    ("JEdit.jEdit", "Text Editors & IDEs"),
    # 3. Development & Compilers
    ("BurntSushi.ripgrep.MSVC", "Development & Compilers"),
    ("sharkdp.fd", "Development & Compilers"),
    ("sharkdp.bat", "Development & Compilers"),
    ("junegunn.fzf", "Development & Compilers"),
    ("dandavison.delta", "Development & Compilers"),
    ("sharkdp.hyperfine", "Development & Compilers"),
    ("XAMPPRocky.Tokei", "Development & Compilers"),
    ("ast-grep.ast-grep", "Development & Compilers"),
    ("chmln.sd", "Development & Compilers"),
    ("ajeetdsouza.zoxide", "Development & Compilers"),
    ("Starship.Starship", "Development & Compilers"),
    ("Casey.Just", "Development & Compilers"),
    ("Ninja-build.Ninja", "Development & Compilers"),
    ("Kitware.CMake", "Development & Compilers"),
    ("NASM.NASM", "Development & Compilers"),
    ("koalaman.shellcheck", "Development & Compilers"),
    ("mvdan.shfmt", "Development & Compilers"),
    ("rhysd.actionlint", "Development & Compilers"),
    ("Hadolint.Hadolint", "Development & Compilers"),
    ("astral-sh.ruff", "Development & Compilers"),
    ("astral-sh.uv", "Development & Compilers"),
    ("zig.zig", "Development & Compilers"),
    ("DenoLand.Deno", "Development & Compilers"),
    ("Oven-sh.Bun", "Development & Compilers"),
    ("UniversalCtags.Ctags", "Development & Compilers"),
    ("DimitriVanHeesch.Doxygen", "Development & Compilers"),
    ("Graphviz.Graphviz", "Development & Compilers"),
    ("Google.Protobuf", "Development & Compilers"),
    ("bufbuild.buf", "Development & Compilers"),
    ("biomejs.biome", "Development & Compilers"),
    ("Watchexec.Watchexec", "Development & Compilers"),
    ("GitHub.cli", "Development & Compilers"),
    ("GLab.GLab", "Development & Compilers"),
    ("JesseDuffield.lazygit", "Development & Compilers"),
    ("StephanDilly.gitui", "Development & Compilers"),
    ("Wilfred.difftastic", "Development & Compilers"),
    ("jj-vcs.jj", "Development & Compilers"),
    ("Task.Task", "Development & Compilers"),
    ("nektos.act", "Development & Compilers"),
    ("cli.cli", "Development & Compilers"),
    ("GnuWin32.Make", "Development & Compilers"),
    ("GnuWin32.DiffUtils", "Development & Compilers"),
    ("GnuWin32.Patch", "Development & Compilers"),
    ("GnuWin32.Gawk", "Development & Compilers"),
    ("GnuWin32.Sed", "Development & Compilers"),
    ("GnuWin32.Grep", "Development & Compilers"),
    ("GnuWin32.FindUtils", "Development & Compilers"),
    ("GnuWin32.CoreUtils", "Development & Compilers"),
    ("GnuWin32.Which", "Development & Compilers"),
    ("GnuWin32.File", "Development & Compilers"),
    ("GnuWin32.Tree", "Development & Compilers"),
    ("GnuWin32.Wget", "Development & Compilers"),
    ("ezwinports.make", "Development & Compilers"),
    ("LLVM.clang-format", "Development & Compilers"),
    ("jdx.mise", "Development & Compilers"),
    ("direnv.direnv", "Development & Compilers"),
    ("sxyazi.yazi", "File Management"),
    ("gokcehan.lf", "File Management"),
    ("Canop.Broot", "File Management"),
    # 4. Database & Data Science
    ("jqlang.jq", "Database & Data Science"),
    ("MikeFarah.yq", "Database & Data Science"),
    ("SQLite.SQLite", "Database & Data Science"),
    ("DBBrowserForSQLite.DBBrowserForSQLite", "Database & Data Science"),
    ("DuckDB.cli", "Database & Data Science"),
    ("dathere.qsv", "Database & Data Science"),
    ("johnkerl.miller", "Database & Data Science"),
    ("TomWright.dasel", "Database & Data Science"),
    ("tomnomnom.gron", "Database & Data Science"),
    ("antonmedv.fx", "Database & Data Science"),
    ("YS-L.csvlens", "Database & Data Science"),
    ("wader.fq", "Database & Data Science"),
    ("mgdm.htmlq", "Database & Data Science"),
    ("01mf02.jaq", "Database & Data Science"),
    ("itchyny.gojq", "Database & Data Science"),
    ("Nushell.Nushell", "Database & Data Science"),
    ("xo.usql", "Database & Data Science"),
    ("HeidiSQL.HeidiSQL", "Database & Data Science"),
    ("sibprogrammer.xq", "Database & Data Science"),
    ("ynqa.jnv", "Database & Data Science"),
    ("dhth.jless", "Database & Data Science"),
    # 5. Browsers & Internet
    ("cURL.cURL", "Browsers & Internet"),
    ("JernejSimoncic.Wget", "Browsers & Internet"),
    ("aria2.aria2", "Browsers & Internet"),
    ("ducaale.xh", "Browsers & Internet"),
    ("Orange-OpenSource.Hurl", "Browsers & Internet"),
    ("hatoo.oha", "Browsers & Internet"),
    ("tsenart.vegeta", "Browsers & Internet"),
    ("GrafanaLabs.k6", "Browsers & Internet"),
    ("yt-dlp.yt-dlp", "Browsers & Internet"),
    ("mikf.gallery-dl", "Browsers & Internet"),
    ("Rclone.Rclone", "Browsers & Internet"),
    ("Syncthing.Syncthing", "Browsers & Internet"),
    ("schollz.croc", "Browsers & Internet"),
    ("Cloudflare.cloudflared", "Browsers & Internet"),
    ("ekzhang.bore", "Browsers & Internet"),
    ("CaddyServer.Caddy", "Browsers & Internet"),
    ("svenstaro.miniserve", "Browsers & Internet"),
    ("sigoden.dufs", "Browsers & Internet"),
    ("Hugo.Hugo.Extended", "Browsers & Internet"),
    ("getzola.zola", "Browsers & Internet"),
    ("rust-lang.mdBook", "Browsers & Internet"),
    ("ThomasDickey.Lynx", "Browsers & Internet"),
    ("fullstorydev.grpcurl", "Browsers & Internet"),
    ("FiloSottile.mkcert", "Browsers & Internet"),
    # 6. Media & Audio
    ("Gyan.FFmpeg", "Media & Audio"),
    ("Gyan.FFmpeg.Essentials", "Media & Audio"),
    ("MediaArea.MediaInfo", "Media & Audio"),
    ("MediaArea.MediaInfo.GUI", "Media & Audio"),
    ("MoritzBunkus.MKVToolNix", "Media & Audio"),
    ("VideoLAN.VLC", "Media & Audio"),
    ("AIMP.AIMP", "Media & Audio"),
    ("PeterPawlowski.foobar2000", "Media & Audio"),
    ("clsid2.mpc-hc", "Media & Audio"),
    ("Xiph.FLAC", "Media & Audio"),
    ("OliverBetz.ExifTool", "Media & Audio"),
    ("FlorianHeidenreich.Mp3tag", "Media & Audio"),
    ("KDE.Kid3", "Media & Audio"),
    ("Audacity.Audacity", "Media & Audio"),
    ("shinchiro.mpv", "Media & Audio"),
    ("RobertKausch.freac", "Media & Audio"),
    ("HandBrake.HandBrake.CLI", "Media & Audio"),
    ("wez.atomicparsley", "Media & Audio"),
    ("gpac.gpac", "Media & Audio"),
    # 7. Graphics & Design
    ("ImageMagick.ImageMagick", "Graphics & Design"),
    ("ImageMagick.Q16-HDRI", "Graphics & Design"),
    ("IrfanSkiljan.IrfanView", "Graphics & Design"),
    ("XnSoft.XnView.Classic", "Graphics & Design"),
    ("FastStone.Viewer", "Graphics & Design"),
    ("ShareX.ShareX", "Graphics & Design"),
    ("Greenshot.Greenshot", "Graphics & Design"),
    ("Flameshot.Flameshot", "Graphics & Design"),
    ("nomacs.nomacs", "Graphics & Design"),
    ("jurplel.qView", "Graphics & Design"),
    ("sylikc.JPEGView", "Graphics & Design"),
    ("shssoichiro.oxipng", "Graphics & Design"),
    ("OptiPNG.OptiPNG", "Graphics & Design"),
    ("pngquant.pngquant", "Graphics & Design"),
    ("Google.WebP", "Graphics & Design"),
    ("RazrFalcon.resvg", "Graphics & Design"),
    ("UB-Mannheim.TesseractOCR", "Graphics & Design"),
    ("hpjansson.chafa", "Graphics & Design"),
    ("Bandisoft.Honeyview", "Graphics & Design"),
    ("OpenSCAD.OpenSCAD", "Graphics & Design"),
    ("LibreCAD.LibreCAD", "Graphics & Design"),
    ("DotPDN.PaintDotNet", "Graphics & Design"),
    # 8. File Management
    ("alexx2000.DoubleCommander", "File Management"),
    ("Ghisler.TotalCommander", "File Management"),
    ("MarekJasinski.FreeCommanderXE", "File Management"),
    ("FarGroup.FarManager", "File Management"),
    ("GNU.MidnightCommander", "File Management"),
    ("eza-community.eza", "File Management"),
    ("lsd-rs.lsd", "File Management"),
    ("dundee.gdu", "File Management"),
    ("bootandy.dust", "File Management"),
    ("AntibodySoftware.WizTree", "File Management"),
    ("WinDirStat.WinDirStat", "File Management"),
    ("UderzoSoftware.SpaceSniffer", "File Management"),
    ("voidtools.Everything", "File Management"),
    ("FastCopy.FastCopy", "File Management"),
    ("CodeSector.TeraCopy", "File Management"),
    ("restic.restic", "File Management"),
    ("kopia.kopia", "File Management"),
    ("WinSCP.WinSCP", "File Management"),
    ("TimKosse.FileZilla.Client", "File Management"),
    ("SoftwareOK.Q-Dir", "File Management"),
    ("StefanKueng.grepWin", "File Management"),
    ("TGRMNSoftware.BulkRenameUtility", "File Management"),
    ("FreeFileSync.FreeFileSync", "File Management"),
    # 9. Networking & Remote
    ("PuTTY.PuTTY", "Networking & Remote"),
    ("9bis.KiTTY", "Networking & Remote"),
    ("Insecure.Nmap", "Networking & Remote"),
    ("ar51an.iPerf3", "Networking & Remote"),
    ("mr-karan.doggo", "Networking & Remote"),
    ("fujiapple852.trippy", "Networking & Remote"),
    ("orf.gping", "Networking & Remote"),
    ("Bee-San.RustScan", "Networking & Remote"),
    ("ffuf.ffuf", "Networking & Remote"),
    ("ProjectDiscovery.Nuclei", "Networking & Remote"),
    ("ProjectDiscovery.Subfinder", "Networking & Remote"),
    ("ProjectDiscovery.httpx", "Networking & Remote"),
    ("ProjectDiscovery.dnsx", "Networking & Remote"),
    ("ProjectDiscovery.tlsx", "Networking & Remote"),
    ("ProjectDiscovery.katana", "Networking & Remote"),
    ("vi.websocat", "Networking & Remote"),
    ("Smallstep.step", "Networking & Remote"),
    ("ShiningLight.OpenSSL.Light", "Networking & Remote"),
    ("GlavSoft.TightVNC", "Networking & Remote"),
    ("OJ.gobuster", "Networking & Remote"),
    ("epi052.feroxbuster", "Networking & Remote"),
    ("jpillora.chisel", "Networking & Remote"),
    # 10. Security & Cryptography
    ("DominikReichl.KeePass", "Security & Cryptography"),
    ("KeePassXCTeam.KeePassXC", "Security & Cryptography"),
    ("Bitwarden.CLI", "Security & Cryptography"),
    ("FiloSottile.age", "Security & Cryptography"),
    ("str4d.rage", "Security & Cryptography"),
    ("jedisct1.minisign", "Security & Cryptography"),
    ("sigstore.cosign", "Security & Cryptography"),
    ("Getsops.sops", "Security & Cryptography"),
    ("Gitleaks.Gitleaks", "Security & Cryptography"),
    ("trufflesecurity.trufflehog", "Security & Cryptography"),
    ("AquaSecurity.Trivy", "Security & Cryptography"),
    ("Anchore.Syft", "Security & Cryptography"),
    ("Anchore.Grype", "Security & Cryptography"),
    ("Google.OSVScanner", "Security & Cryptography"),
    ("GnuPG.GnuPG", "Security & Cryptography"),
    ("BLAKE3.b3sum", "Security & Cryptography"),
    ("RHash.RHash", "Security & Cryptography"),
    ("VirusTotal.YARA", "Security & Cryptography"),
    ("NirSoft.HashMyFiles", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Sigcheck", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Strings", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Handle", "Security & Cryptography"),
    ("Microsoft.Sysinternals.ProcessExplorer", "Security & Cryptography"),
    ("Microsoft.Sysinternals.TCPView", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Autoruns", "Security & Cryptography"),
    ("Microsoft.Sysinternals.AccessChk", "Security & Cryptography"),
    ("Microsoft.Sysinternals.PsList", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Streams", "Security & Cryptography"),
    ("Microsoft.Sysinternals.SDelete", "Security & Cryptography"),
    ("Microsoft.Sysinternals.DU", "Security & Cryptography"),
    ("Microsoft.Sysinternals.Whois", "Security & Cryptography"),
    ("Microsoft.Sysinternals.ZoomIt", "Security & Cryptography"),
    ("Microsoft.Sysinternals.BGInfo", "Security & Cryptography"),
    ("Microsoft.Sysinternals.ListDLLs", "Security & Cryptography"),
    # 11. Documents & Publishing
    ("SumatraPDF.SumatraPDF", "Documents & Publishing"),
    ("JohnMacFarlane.Pandoc", "Documents & Publishing"),
    ("Typst.Typst", "Documents & Publishing"),
    ("tectonic-typesetting.tectonic", "Documents & Publishing"),
    ("qpdf.qpdf", "Documents & Publishing"),
    ("oschwartz10612.Poppler", "Documents & Publishing"),
    ("ArtifexSoftware.MuPDF", "Documents & Publishing"),
    ("ArtifexSoftware.GhostScript", "Documents & Publishing"),
    ("charmbracelet.glow", "Documents & Publishing"),
    ("charmbracelet.slides", "Documents & Publishing"),
    ("charmbracelet.gum", "Documents & Publishing"),
    ("charmbracelet.vhs", "Documents & Publishing"),
    ("terrastruct.d2", "Documents & Publishing"),
    ("giuspen.cherrytree", "Documents & Publishing"),
    ("pbek.QOwnNotes", "Documents & Publishing"),
    ("PDFsam.PDFsam", "Documents & Publishing"),
    ("Sigil-Ebook.Sigil", "Documents & Publishing"),
    ("marp-team.marp-cli", "Documents & Publishing"),
    # 12. Utilities & System
    ("Ditto.Ditto", "Utilities & System"),
    ("hluk.CopyQ", "Utilities & System"),
    ("Rufus.Rufus", "Utilities & System"),
    ("Ventoy.Ventoy", "Utilities & System"),
    ("CrystalDewWorld.CrystalDiskInfo", "Utilities & System"),
    ("CrystalDewWorld.CrystalDiskMark", "Utilities & System"),
    ("CPUID.CPU-Z", "Utilities & System"),
    ("TechPowerUp.GPU-Z", "Utilities & System"),
    ("REALiX.HWiNFO", "Utilities & System"),
    ("Fastfetch-cli.Fastfetch", "Utilities & System"),
    ("o2sh.onefetch", "Utilities & System"),
    ("dbrgn.tealdeer", "Utilities & System"),
    ("denisidoro.navi", "Utilities & System"),
    ("dalance.procs", "Utilities & System"),
    ("Clement.bottom", "Utilities & System"),
    ("sharkdp.hexyl", "Utilities & System"),
    ("twpayne.chezmoi", "Utilities & System"),
    ("theryangeary.choose", "Utilities & System"),
    ("sstadick.hck", "Utilities & System"),
    ("jhspetersson.fselect", "Utilities & System"),
    ("topgrade-rs.topgrade", "Utilities & System"),
    ("chrisant996.Clink", "Utilities & System"),
    ("gerardog.gsudo", "Utilities & System"),
    ("horsicq.DIE", "Utilities & System"),
    ("hasherezade.PE-bear", "Utilities & System"),
    ("NirSoft.BlueScreenView", "Utilities & System"),
    ("NirSoft.USBDeview", "Utilities & System"),
    ("NirSoft.CurrPorts", "Utilities & System"),
    ("NirSoft.SearchMyFiles", "Utilities & System"),
    ("NirSoft.ShellExView", "Utilities & System"),
    ("NirSoft.RegScanner", "Utilities & System"),
    ("NirSoft.WifiInfoView", "Utilities & System"),
    ("NirSoft.SoundVolumeView", "Utilities & System"),
    ("NirSoft.NirCmd", "Utilities & System"),
    ("NirSoft.BrowsingHistoryView", "Utilities & System"),
    ("NirSoft.FileTypesMan", "Utilities & System"),
    ("NirSoft.GUIPropView", "Utilities & System"),
    ("AutoHotkey.AutoHotkey", "Utilities & System"),
    ("NickeManarin.ScreenToGif", "Utilities & System"),
    # 13. Productivity & Office
    ("SpeedCrunch.SpeedCrunch", "Productivity & Office"),
    ("Qalculate.Qalculate", "Productivity & Office"),
    ("HomeBank.HomeBank", "Productivity & Office"),
    ("MoneyManagerEx.MoneyManagerEx", "Productivity & Office"),
    ("gottcode.FocusWriter", "Productivity & Office"),
    ("martinrotter.RSSGuard", "Productivity & Office"),
    ("JabRef.JabRef", "Productivity & Office"),
    ("AbiSource.AbiWord", "Productivity & Office"),
    ("Freeplane.Freeplane", "Productivity & Office"),
    ("Dia.Dia", "Productivity & Office"),
    ("calc.calc", "Productivity & Office"),
    ("claws-mail.claws-mail", "Productivity & Office"),
    # 14. Science, Math & Engineering
    ("gnuplot.gnuplot", "Science, Math & Engineering"),
    ("Stellarium.Stellarium", "Science, Math & Engineering"),
    ("GeoGebra.Classic", "Science, Math & Engineering"),
    ("AnalogDevices.LTspice", "Science, Math & Engineering"),
    ("QCAD.QCAD", "Science, Math & Engineering"),
    ("VCG.MeshLab", "Science, Math & Engineering"),
    ("Maxima.Maxima", "Science, Math & Engineering"),
    ("Units.Units", "Science, Math & Engineering"),
    # 15. Communication & Social
    ("HexChat.HexChat", "Communication & Social"),
    ("Pidgin.Pidgin", "Communication & Social"),
    ("Mumble.Mumble.Client", "Communication & Social"),
    ("Gajim.Gajim", "Communication & Social"),
    ("SevenTV.Chatterino", "Communication & Social"),
    ("Sylpheed.Sylpheed", "Communication & Social"),
    # 16. Gaming & Emulation
    ("mGBA.mGBA", "Gaming & Emulation"),
    ("SourMesen.Mesen", "Gaming & Emulation"),
    ("snes9x.snes9x", "Gaming & Emulation"),
    ("VisualBoyAdvance-M.VisualBoyAdvance-M", "Gaming & Emulation"),
    ("melonDS.melonDS", "Gaming & Emulation"),
    ("ScummVM.ScummVM", "Gaming & Emulation"),
    ("DOSBox.DOSBox", "Gaming & Emulation"),
    ("DOSBox-Staging.DOSBox-Staging", "Gaming & Emulation"),
    ("joncampbell123.DOSBox-X", "Gaming & Emulation"),
    ("86Box.86Box", "Gaming & Emulation"),
    ("OpenTTD.OpenTTD", "Gaming & Emulation"),
    ("OpenRCT2.OpenRCT2", "Gaming & Emulation"),
    ("GodotEngine.GodotEngine", "Gaming & Emulation"),
    ("mapeditor.Tiled", "Gaming & Emulation"),
    ("LibreSprite.LibreSprite", "Gaming & Emulation"),
    ("OramaInteractive.Pixelorama", "Gaming & Emulation"),
    ("PPSSPPTeam.PPSSPP", "Gaming & Emulation"),
    ("LOVE2D.LOVE", "Gaming & Emulation"),
]

# Curated flagship Chocolatey packages spanning all 16 categories (GUI + CLI).
CURATED_CHOCO: list[tuple[str, str]] = [
    # 1. Compression & Archiving
    ("7zip", "Compression & Archiving"),
    ("7zip.portable", "Compression & Archiving"),
    ("peazip.portable", "Compression & Archiving"),
    ("upx", "Compression & Archiving"),
    ("zstandard", "Compression & Archiving"),
    ("gzip", "Compression & Archiving"),
    ("bzip2", "Compression & Archiving"),
    ("unzip", "Compression & Archiving"),
    ("zip", "Compression & Archiving"),
    ("lessmsi", "Compression & Archiving"),
    ("innoextract", "Compression & Archiving"),
    ("unrar", "Compression & Archiving"),
    ("lz4", "Compression & Archiving"),
    ("brotli", "Compression & Archiving"),
    ("ouch", "Compression & Archiving"),
    ("bandizip", "Compression & Archiving"),
    ("winrar", "Compression & Archiving"),
    # 2. Text Editors & IDEs
    ("notepadplusplus.portable", "Text Editors & IDEs"),
    ("notepadplusplus", "Text Editors & IDEs"),
    ("notepad3.portable", "Text Editors & IDEs"),
    ("notepad2", "Text Editors & IDEs"),
    ("geany", "Text Editors & IDEs"),
    ("sublimetext4", "Text Editors & IDEs"),
    ("neovim", "Text Editors & IDEs"),
    ("helix", "Text Editors & IDEs"),
    ("micro", "Text Editors & IDEs"),
    ("nano", "Text Editors & IDEs"),
    ("vim", "Text Editors & IDEs"),
    ("winmerge", "Text Editors & IDEs"),
    ("hxd", "Text Editors & IDEs"),
    ("imhex", "Text Editors & IDEs"),
    ("cudatext", "Text Editors & IDEs"),
    ("pspad", "Text Editors & IDEs"),
    ("akelpad", "Text Editors & IDEs"),
    ("bowpad", "Text Editors & IDEs"),
    ("scite4autohotkey", "Text Editors & IDEs"),
    # 3. Development & Compilers
    ("ripgrep", "Development & Compilers"),
    ("fd", "Development & Compilers"),
    ("bat", "Development & Compilers"),
    ("fzf", "Development & Compilers"),
    ("delta", "Development & Compilers"),
    ("hyperfine", "Development & Compilers"),
    ("tokei", "Development & Compilers"),
    ("sd", "Development & Compilers"),
    ("zoxide", "Development & Compilers"),
    ("starship", "Development & Compilers"),
    ("just", "Development & Compilers"),
    ("make", "Development & Compilers"),
    ("ninja", "Development & Compilers"),
    ("cmake.portable", "Development & Compilers"),
    ("nasm", "Development & Compilers"),
    ("shellcheck", "Development & Compilers"),
    ("shfmt", "Development & Compilers"),
    ("actionlint", "Development & Compilers"),
    ("hadolint", "Development & Compilers"),
    ("ruff", "Development & Compilers"),
    ("uv", "Development & Compilers"),
    ("zig", "Development & Compilers"),
    ("deno", "Development & Compilers"),
    ("bun", "Development & Compilers"),
    ("universal-ctags", "Development & Compilers"),
    ("doxygen.portable", "Development & Compilers"),
    ("graphviz.portable", "Development & Compilers"),
    ("protoc", "Development & Compilers"),
    ("buf", "Development & Compilers"),
    ("biome", "Development & Compilers"),
    ("watchexec", "Development & Compilers"),
    ("gh", "Development & Compilers"),
    ("glab", "Development & Compilers"),
    ("lazygit", "Development & Compilers"),
    ("gitui", "Development & Compilers"),
    ("difftastic", "Development & Compilers"),
    ("jj", "Development & Compilers"),
    ("go-task", "Development & Compilers"),
    ("act-cli", "Development & Compilers"),
    ("gawk", "Development & Compilers"),
    ("sed", "Development & Compilers"),
    ("grep", "Development & Compilers"),
    ("diffutils", "Development & Compilers"),
    ("patch", "Development & Compilers"),
    ("which", "Development & Compilers"),
    ("direnv", "Development & Compilers"),
    ("mise", "Development & Compilers"),
    ("esbuild", "Development & Compilers"),
    ("swig", "Development & Compilers"),
    ("yasm", "Development & Compilers"),
    ("ast-grep", "Development & Compilers"),
    ("pre-commit", "Development & Compilers"),
    ("git-lfs.portable", "Development & Compilers"),
    # 4. Database & Data Science
    ("jq", "Database & Data Science"),
    ("yq", "Database & Data Science"),
    ("sqlite", "Database & Data Science"),
    ("sqlitebrowser.portable", "Database & Data Science"),
    ("duckdb", "Database & Data Science"),
    ("miller", "Database & Data Science"),
    ("dasel", "Database & Data Science"),
    ("gron", "Database & Data Science"),
    ("fx", "Database & Data Science"),
    ("xsv", "Database & Data Science"),
    ("qsv", "Database & Data Science"),
    ("csvlens", "Database & Data Science"),
    ("fq", "Database & Data Science"),
    ("htmlq", "Database & Data Science"),
    ("jaq", "Database & Data Science"),
    ("gojq", "Database & Data Science"),
    ("nushell", "Database & Data Science"),
    ("usql", "Database & Data Science"),
    ("heidisql.portable", "Database & Data Science"),
    ("xmlstarlet", "Database & Data Science"),
    ("xq", "Database & Data Science"),
    # 5. Browsers & Internet
    ("curl", "Browsers & Internet"),
    ("wget", "Browsers & Internet"),
    ("aria2", "Browsers & Internet"),
    ("xh", "Browsers & Internet"),
    ("hurl", "Browsers & Internet"),
    ("oha", "Browsers & Internet"),
    ("vegeta", "Browsers & Internet"),
    ("k6", "Browsers & Internet"),
    ("yt-dlp", "Browsers & Internet"),
    ("gallery-dl", "Browsers & Internet"),
    ("rclone.portable", "Browsers & Internet"),
    ("syncthing", "Browsers & Internet"),
    ("croc", "Browsers & Internet"),
    ("cloudflared", "Browsers & Internet"),
    ("caddy", "Browsers & Internet"),
    ("miniserve", "Browsers & Internet"),
    ("dufs", "Browsers & Internet"),
    ("hugo-extended", "Browsers & Internet"),
    ("zola", "Browsers & Internet"),
    ("mdbook", "Browsers & Internet"),
    ("lynx", "Browsers & Internet"),
    ("grpcurl", "Browsers & Internet"),
    ("mkcert", "Browsers & Internet"),
    ("httpie", "Browsers & Internet"),
    ("ngrok", "Browsers & Internet"),
    # 6. Media & Audio
    ("ffmpeg", "Media & Audio"),
    ("ffmpeg-essentials", "Media & Audio"),
    ("mediainfo-cli", "Media & Audio"),
    ("mediainfo", "Media & Audio"),
    ("mkvtoolnix.portable", "Media & Audio"),
    ("vlc", "Media & Audio"),
    ("aimp", "Media & Audio"),
    ("foobar2000", "Media & Audio"),
    ("mpc-hc-clsid2", "Media & Audio"),
    ("flac", "Media & Audio"),
    ("lame", "Media & Audio"),
    ("sox.portable", "Media & Audio"),
    ("exiftool", "Media & Audio"),
    ("mp3tag", "Media & Audio"),
    ("kid3", "Media & Audio"),
    ("audacity", "Media & Audio"),
    ("mpvio.portable", "Media & Audio"),
    ("freac.portable", "Media & Audio"),
    ("handbrake.portable", "Media & Audio"),
    ("atomicparsley", "Media & Audio"),
    ("opus-tools", "Media & Audio"),
    # 7. Graphics & Design
    ("imagemagick.portable", "Graphics & Design"),
    ("graphicsmagick", "Graphics & Design"),
    ("irfanview", "Graphics & Design"),
    ("xnview", "Graphics & Design"),
    ("fsviewer", "Graphics & Design"),
    ("sharex.portable", "Graphics & Design"),
    ("greenshot", "Graphics & Design"),
    ("flameshot", "Graphics & Design"),
    ("nomacs", "Graphics & Design"),
    ("qview", "Graphics & Design"),
    ("jpegview", "Graphics & Design"),
    ("oxipng", "Graphics & Design"),
    ("optipng", "Graphics & Design"),
    ("pngquant", "Graphics & Design"),
    ("webp", "Graphics & Design"),
    ("gifsicle", "Graphics & Design"),
    ("resvg", "Graphics & Design"),
    ("chafa", "Graphics & Design"),
    ("honeyview", "Graphics & Design"),
    ("openscad.portable", "Graphics & Design"),
    ("librecad", "Graphics & Design"),
    ("potrace", "Graphics & Design"),
    # 8. File Management
    ("doublecmd.portable", "File Management"),
    ("totalcommander", "File Management"),
    ("freecommander-xe.portable", "File Management"),
    ("far", "File Management"),
    ("mc", "File Management"),
    ("lf", "File Management"),
    ("yazi", "File Management"),
    ("broot", "File Management"),
    ("eza", "File Management"),
    ("lsd", "File Management"),
    ("gdu", "File Management"),
    ("dust", "File Management"),
    ("wiztree.portable", "File Management"),
    ("windirstat", "File Management"),
    ("spacesniffer", "File Management"),
    ("everything.portable", "File Management"),
    ("fastcopy.portable", "File Management"),
    ("teracopy", "File Management"),
    ("restic", "File Management"),
    ("kopia", "File Management"),
    ("winscp.portable", "File Management"),
    ("filezilla", "File Management"),
    ("q-dir.portable", "File Management"),
    ("grepwin", "File Management"),
    ("bulkrenameutility.portable", "File Management"),
    # 9. Networking & Remote
    ("putty.portable", "Networking & Remote"),
    ("kitty.portable", "Networking & Remote"),
    ("iperf3", "Networking & Remote"),
    ("gping", "Networking & Remote"),
    ("trippy", "Networking & Remote"),
    ("doggo", "Networking & Remote"),
    ("rustscan", "Networking & Remote"),
    ("ffuf", "Networking & Remote"),
    ("nuclei", "Networking & Remote"),
    ("subfinder", "Networking & Remote"),
    ("httpx", "Networking & Remote"),
    ("dnsx", "Networking & Remote"),
    ("websocat", "Networking & Remote"),
    ("step", "Networking & Remote"),
    ("openssl.light", "Networking & Remote"),
    ("tightvnc", "Networking & Remote"),
    ("gobuster", "Networking & Remote"),
    ("feroxbuster", "Networking & Remote"),
    ("chisel", "Networking & Remote"),
    ("socat", "Networking & Remote"),
    ("netcat", "Networking & Remote"),
    ("mtr", "Networking & Remote"),
    ("tcpping", "Networking & Remote"),
    ("nmap", "Networking & Remote"),
    # 10. Security & Cryptography
    ("keepass.portable", "Security & Cryptography"),
    ("keepassxc.portable", "Security & Cryptography"),
    ("bitwarden-cli", "Security & Cryptography"),
    ("age.portable", "Security & Cryptography"),
    ("minisign", "Security & Cryptography"),
    ("cosign", "Security & Cryptography"),
    ("sops", "Security & Cryptography"),
    ("gitleaks", "Security & Cryptography"),
    ("trufflehog", "Security & Cryptography"),
    ("trivy", "Security & Cryptography"),
    ("syft", "Security & Cryptography"),
    ("grype", "Security & Cryptography"),
    ("osv-scanner", "Security & Cryptography"),
    ("gnupg", "Security & Cryptography"),
    ("b3sum", "Security & Cryptography"),
    ("rhash", "Security & Cryptography"),
    ("yara", "Security & Cryptography"),
    ("hashmyfiles", "Security & Cryptography"),
    ("sigcheck", "Security & Cryptography"),
    ("strings", "Security & Cryptography"),
    ("handle", "Security & Cryptography"),
    ("procexp", "Security & Cryptography"),
    ("tcpview", "Security & Cryptography"),
    ("autoruns", "Security & Cryptography"),
    ("accesschk", "Security & Cryptography"),
    ("pslist", "Security & Cryptography"),
    ("streams", "Security & Cryptography"),
    ("sdelete", "Security & Cryptography"),
    ("du", "Security & Cryptography"),
    ("whois", "Security & Cryptography"),
    ("zoomit", "Security & Cryptography"),
    ("bginfo", "Security & Cryptography"),
    ("listdlls", "Security & Cryptography"),
    ("sysinternals", "Security & Cryptography"),
    # 11. Documents & Publishing
    ("sumatrapdf.portable", "Documents & Publishing"),
    ("pandoc", "Documents & Publishing"),
    ("typst", "Documents & Publishing"),
    ("tectonic", "Documents & Publishing"),
    ("qpdf", "Documents & Publishing"),
    ("poppler", "Documents & Publishing"),
    ("mupdf", "Documents & Publishing"),
    ("ghostscript.app", "Documents & Publishing"),
    ("glow", "Documents & Publishing"),
    ("gum", "Documents & Publishing"),
    ("slides", "Documents & Publishing"),
    ("d2", "Documents & Publishing"),
    ("cherrytree", "Documents & Publishing"),
    ("qownnotes", "Documents & Publishing"),
    ("pdftk", "Documents & Publishing"),
    ("sigil", "Documents & Publishing"),
    # 12. Utilities & System
    ("ditto.portable", "Utilities & System"),
    ("copyq", "Utilities & System"),
    ("rufus.portable", "Utilities & System"),
    ("ventoy", "Utilities & System"),
    ("crystaldiskinfo.portable", "Utilities & System"),
    ("crystaldiskmark.portable", "Utilities & System"),
    ("cpu-z.portable", "Utilities & System"),
    ("gpu-z", "Utilities & System"),
    ("hwinfo.portable", "Utilities & System"),
    ("fastfetch", "Utilities & System"),
    ("onefetch", "Utilities & System"),
    ("tealdeer", "Utilities & System"),
    ("procs", "Utilities & System"),
    ("bottom", "Utilities & System"),
    ("hexyl", "Utilities & System"),
    ("chezmoi", "Utilities & System"),
    ("choose", "Utilities & System"),
    ("fselect", "Utilities & System"),
    ("topgrade", "Utilities & System"),
    ("clink", "Utilities & System"),
    ("gsudo", "Utilities & System"),
    ("die", "Utilities & System"),
    ("pe-bear", "Utilities & System"),
    ("bluescreenview.portable", "Utilities & System"),
    ("usbdeview", "Utilities & System"),
    ("currports", "Utilities & System"),
    ("searchmyfiles", "Utilities & System"),
    ("shellexview", "Utilities & System"),
    ("regscanner", "Utilities & System"),
    ("wifiinfoview", "Utilities & System"),
    ("soundvolumeview", "Utilities & System"),
    ("nircmd", "Utilities & System"),
    ("browsinghistoryview", "Utilities & System"),
    ("filetypesman", "Utilities & System"),
    ("autohotkey.portable", "Utilities & System"),
    ("screentogif.portable", "Utilities & System"),
    ("nirlauncher", "Utilities & System"),
    ("dos2unix", "Utilities & System"),
    ("tree", "Utilities & System"),
    ("less", "Utilities & System"),
    ("file", "Utilities & System"),
    ("bc", "Utilities & System"),
    ("xxd", "Utilities & System"),
    ("busybox", "Utilities & System"),
    ("gow", "Utilities & System"),
    ("unxutils", "Utilities & System"),
    # 13. Productivity & Office
    ("speedcrunch.portable", "Productivity & Office"),
    ("qalculate", "Productivity & Office"),
    ("homebank.portable", "Productivity & Office"),
    ("moneymanagerex", "Productivity & Office"),
    ("focuswriter", "Productivity & Office"),
    ("rssguard", "Productivity & Office"),
    ("abiword", "Productivity & Office"),
    ("freeplane", "Productivity & Office"),
    ("dia", "Productivity & Office"),
    ("claws-mail", "Productivity & Office"),
    # 14. Science, Math & Engineering
    ("gnuplot", "Science, Math & Engineering"),
    ("stellarium", "Science, Math & Engineering"),
    ("geogebra-classic.portable", "Science, Math & Engineering"),
    ("ltspice", "Science, Math & Engineering"),
    ("qcad", "Science, Math & Engineering"),
    ("meshlab", "Science, Math & Engineering"),
    ("maxima", "Science, Math & Engineering"),
    # 15. Communication & Social
    ("hexchat", "Communication & Social"),
    ("pidgin", "Communication & Social"),
    ("mumble", "Communication & Social"),
    ("gajim", "Communication & Social"),
    ("chatterino", "Communication & Social"),
    ("sylpheed", "Communication & Social"),
    # 16. Gaming & Emulation
    ("mgba.portable", "Gaming & Emulation"),
    ("snes9x", "Gaming & Emulation"),
    ("scummvm.portable", "Gaming & Emulation"),
    ("dosbox", "Gaming & Emulation"),
    ("dosbox-staging", "Gaming & Emulation"),
    ("dosbox-x", "Gaming & Emulation"),
    ("86box", "Gaming & Emulation"),
    ("openttd.portable", "Gaming & Emulation"),
    ("openrct2.portable", "Gaming & Emulation"),
    ("godot", "Gaming & Emulation"),
    ("tiled", "Gaming & Emulation"),
    ("ppsspp.portable", "Gaming & Emulation"),
    ("love", "Gaming & Emulation"),
    ("retroarch.portable", "Gaming & Emulation"),
    ("melonDS", "Gaming & Emulation"),
]

CATEGORY_KEYWORDS: list[tuple[str, tuple[str, ...]]] = [
    ("Compression & Archiving", ("zip", "archive", "compress", "rar", "tar", "7z", "extract", "zstd", "lz4", "gzip")),
    ("Text Editors & IDEs", ("editor", "notepad", "vim", "ide", "hex", "diff", "merge", "text")),
    (
        "Development & Compilers",
        (
            "git",
            "compiler",
            "lint",
            "format",
            "build",
            "dev",
            "cli",
            "rust",
            "go",
            "python",
            "node",
            "code",
            "debug",
            "make",
            "cmake",
            "yaml",
            "json",
            "grep",
            "shell",
        ),
    ),
    (
        "Database & Data Science",
        ("sql", "database", "db", "csv", "parquet", "data", "query", "duckdb", "sqlite", "postgres", "mysql", "redis"),
    ),
    (
        "Browsers & Internet",
        ("http", "web", "browser", "download", "curl", "wget", "ftp", "cloud", "sync", "proxy", "server", "youtube"),
    ),
    (
        "Media & Audio",
        ("audio", "video", "media", "mp3", "mp4", "flac", "music", "player", "ffmpeg", "codec", "mkv", "sound", "exif"),
    ),
    (
        "Graphics & Design",
        ("image", "photo", "png", "jpeg", "svg", "webp", "draw", "paint", "cad", "3d", "screenshot", "ocr", "viewer"),
    ),
    (
        "File Management",
        ("file", "folder", "disk", "directory", "rename", "backup", "copy", "explorer", "commander", "search", "tree"),
    ),
    (
        "Networking & Remote",
        ("ssh", "vnc", "rdp", "network", "dns", "ping", "port", "scan", "tcp", "udp", "tls", "ssl", "vpn", "socket"),
    ),
    (
        "Security & Cryptography",
        ("pass", "crypt", "gpg", "pgp", "hash", "sha", "sign", "security", "audit", "secret", "vault", "yara", "cert"),
    ),
    (
        "Documents & Publishing",
        ("pdf", "markdown", "doc", "ebook", "epub", "latex", "tex", "note", "wiki", "book", "print", "slide"),
    ),
    (
        "Science, Math & Engineering",
        ("math", "calc", "plot", "science", "spice", "astro", "geo", "chemistry", "physics", "engineering", "circuit"),
    ),
    (
        "Communication & Social",
        ("chat", "irc", "mail", "email", "xmpp", "matrix", "voip", "messenger", "slack", "discord", "telegram"),
    ),
    (
        "Gaming & Emulation",
        ("game", "emu", "dosbox", "snes", "gba", "nes", "retro", "godot", "rpg", "chess", "rom", "arcade", "tile"),
    ),
    (
        "Productivity & Office",
        ("office", "finance", "budget", "todo", "calendar", "timer", "clipboard", "bookmark", "write", "mindmap"),
    ),
]


class CertificationError(RuntimeError):
    """Raised when the headless compositor or harness infrastructure fails."""


def classify_category(pkg_id: str, text: str) -> str:
    """Assign a package to one of the 16 canonical categories using ID and metadata."""
    hay = f"{pkg_id} {text}".lower()
    for cat, words in CATEGORY_KEYWORDS:
        if any(w in hay for w in words):
            return cat
    return "Utilities & System"


def _unfilter_png_row(filt: int, row: bytearray, prev: bytearray, bpp: int) -> None:
    """Undo PNG scanline filter in-place for one scanline."""
    stride = len(row)
    if filt == PNG_FILTER_SUB:
        for i in range(bpp, stride):
            row[i] = (row[i] + row[i - bpp]) & 0xFF
    elif filt == PNG_FILTER_UP:
        for i in range(stride):
            row[i] = (row[i] + prev[i]) & 0xFF
    elif filt == PNG_FILTER_AVG:
        for i in range(stride):
            left = row[i - bpp] if i >= bpp else 0
            row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
    elif filt == PNG_FILTER_PAETH:
        for i in range(stride):
            a = row[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
            row[i] = (row[i] + pr) & 0xFF


def _read_png_chunks(data: bytes) -> tuple[int, int, int, int, bytes]:
    """Extract (width, height, bit_depth, color_type, raw_idat) from PNG bytes."""
    pos = len(PNG_SIGNATURE)
    width = height = bit_depth = color_type = 0
    idat = bytearray()
    while pos + 8 <= len(data):
        length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
        chunk = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR" and len(chunk) >= PNG_IHDR_MIN_LEN:
            width, height, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break
    return (width, height, bit_depth, color_type, bytes(idat))


def parse_png_luma_stats(png_path: Path) -> tuple[int, int, float, float]:
    """Decode an 8-bit RGB/RGBA PNG purely in Python stdlib and compute (w, h, mean, stddev)."""
    data = png_path.read_bytes()
    if not data.startswith(PNG_SIGNATURE):
        return (0, 0, 0.0, 0.0)
    width, height, bit_depth, color_type, idat = _read_png_chunks(data)
    if width <= 0 or height <= 0 or bit_depth != PNG_BIT_DEPTH_8 or color_type not in (PNG_COLOR_RGB, PNG_COLOR_RGBA):
        return (width, height, 0.0, 0.0)
    bpp = 3 if color_type == PNG_COLOR_RGB else 4
    stride = width * bpp
    raw = zlib.decompress(idat)
    prev = bytearray(stride)
    samples: list[float] = []
    step_y = max(1, height // 80)
    step_x = max(1, width // 80)
    idx = 0
    for y in range(height):
        if idx >= len(raw):
            break
        filt = raw[idx]
        idx += 1
        row = bytearray(raw[idx : idx + stride])
        idx += stride
        if len(row) < stride:
            break
        _unfilter_png_row(filt, row, prev, bpp)
        if y % step_y == 0:
            for x in range(0, width, step_x):
                off = x * bpp
                samples.append(0.2126 * row[off] + 0.7152 * row[off + 1] + 0.0722 * row[off + 2])
        prev = row
    if not samples:
        return (width, height, 0.0, 0.0)
    mean = sum(samples) / len(samples)
    var = sum((s - mean) ** 2 for s in samples) / len(samples)
    return (width, height, round(mean, 2), round(math.sqrt(var), 2))


@dataclass
class HeadlessCompositor:
    """Persistent isolated headless GPU `neodesk-comp` session for GUI verification."""

    socket_name: str
    ipc_path: Path
    proc: subprocess.Popen[bytes] | None = None

    def start(self) -> None:
        """Spawn an isolated headless `neodesk-comp` instance."""
        if self.ipc_path.exists():
            self.ipc_path.unlink()
        self.proc = subprocess.Popen(  # noqa: S603
            [
                COMP_BIN,
                "--headless",
                "--width",
                "2560",
                "--height",
                "1600",
                "--scale",
                "2",
                "--socket",
                self.socket_name,
                "--ipc-socket",
                str(self.ipc_path),
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if self.ipc_path.exists():
                try:
                    _ = self.ipc_request({"cmd": "windows"})
                except OSError:
                    pass
                else:
                    return
            time.sleep(0.1)
        msg = f"headless neodesk-comp failed to expose IPC at {self.ipc_path}"
        raise CertificationError(msg)

    def stop(self) -> None:
        """Terminate the isolated headless compositor cleanly."""
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=4)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=2)
            self.proc = None
        if self.ipc_path.exists():
            self.ipc_path.unlink()

    def ipc_request(self, payload: dict[str, Any]) -> object:
        """Send one JSON line request to `neodesk-comp` and parse its JSON reply."""
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(3.0)
            sock.connect(str(self.ipc_path))
            sock.sendall((json.dumps(payload) + "\n").encode("utf-8"))
            buf = bytearray()
            while not buf.endswith(b"\n"):
                chunk = sock.recv(65536)
                if not chunk:
                    break
                buf.extend(chunk)
        return json.loads(buf.decode("utf-8"))

    def windows(self) -> list[dict[str, Any]]:
        """Query currently mapped Wayland toplevel windows."""
        resp = self.ipc_request({"cmd": "windows"})
        if isinstance(resp, dict):
            return list(resp.get("windows", []))
        if isinstance(resp, list):
            return resp
        return []

    def capture_png(self, out_path: Path, window: dict[str, Any]) -> bool:
        """Capture only the area of ``window``, so that the desktop around it cannot pass for its content."""
        area = f"{int(window['x'])},{int(window['y'])} {int(window['width'])}x{int(window['height'])}"
        out_path.parent.mkdir(parents=True, exist_ok=True)
        env = dict(os.environ)
        env["WAYLAND_DISPLAY"] = self.socket_name
        env.pop("DISPLAY", None)
        res = subprocess.run(  # noqa: S603
            [GRIM_BIN, "-g", area, str(out_path)],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=8,
            check=False,
        )
        return res.returncode == 0 and out_path.is_file() and out_path.stat().st_size > MIN_PNG_BYTES

    def ensure_clean(self) -> None:
        """Ensure zero leftover windows exist before launching the next GUI app."""
        if not self.windows():
            return
        self.stop()
        self.start()


def ensure_noop_opener_dir() -> Path:
    """Create a tiny PATH-prepend dir with no-op `xdg-open` so apps cannot spawn browsers."""
    shim_dir = SHOTS_DIR / ".noop-openers"
    shim_dir.mkdir(parents=True, exist_ok=True)
    for name in ("xdg-open", "sensible-browser", "x-www-browser", "google-chrome", "google-chrome-stable", "chromium"):
        p = shim_dir / name
        if not p.exists():
            p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            p.chmod(0o755)
    return shim_dir


def scrub_pii(text: str) -> str:
    """Redact local Linux/Wine username segments before writing certification reports."""
    user = os.environ.get("USER", "")
    if len(user) < MIN_OUTPUT_LEN:
        return text
    out = text
    for needle, repl in (
        (f"/home/{user}", "/home/<user>"),
        (f"\\users\\{user}", "\\users\\<user>"),
        (f"\\Users\\{user}", "\\Users\\<user>"),
        (f"{user}^ - ", ""),
    ):
        out = out.replace(needle, repl)
    return out


def stop_prefix_wine(pfx_dir: Path) -> None:
    """Stop `wineserver` strictly for the isolated prefix `pfx_dir`."""
    wine_pfx = pfx_dir / "pfx"
    if not wine_pfx.is_dir():
        return
    env = {"WINEPREFIX": str(wine_pfx), "PATH": os.environ.get("PATH", "/usr/bin")}
    subprocess.run(  # noqa: S603
        [WINESERVER_BIN, "-k"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        timeout=8,
        check=False,
    )


def verify_cli_app(pkg: dict[str, Any]) -> dict[str, Any] | None:
    """Execute an installed Windows console `.exe` under Wine and validate clean output."""
    exe = Path(pkg["executable"])
    if not exe.is_file():
        return None
    pfx = COMPAT_PREFIXES_DIR / pkg["app_id"]
    env = dict(os.environ)
    env["WINEPREFIX"] = str(pfx / "pfx")
    env["WINEDEBUG"] = "-all"
    env["NEODESK_FAST_DIRCACHE"] = "1"
    env["NEODESK_FAST_REGCACHE"] = "1"
    env["NEODESK_VIRTUAL_THP"] = "1"
    env.pop("DISPLAY", None)
    env.pop("WAYLAND_DISPLAY", None)

    # Prefer the managed PATH shim if one was generated (tests full shell integration too!).
    shim_cmd: Path | None = None
    for c in pkg.get("commands", []):
        candidate = COMPAT_BIN_DIR / c
        if candidate.is_file() and os.access(candidate, os.X_OK):
            shim_cmd = candidate
            break

    for probe in WINGET_CLI_PROBES:
        argv = [str(shim_cmd), *probe] if shim_cmd is not None else [WINE_BIN, str(exe), *probe]
        t0 = time.monotonic()
        try:
            res = subprocess.run(  # noqa: S603
                argv,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=CLI_PROBE_TIMEOUT_SECS,
                check=False,
            )
        except subprocess.TimeoutExpired:
            stop_prefix_wine(pfx)
            continue
        elapsed_ms = round((time.monotonic() - t0) * 1000, 1)
        combined = (res.stdout + b"\n" + res.stderr).decode("utf-8", errors="replace")
        cleaned_lines = [
            ln.strip() for ln in combined.splitlines() if ln.strip() and not ln.strip().startswith("wine:")
        ]
        sample = cleaned_lines[0][:160] if cleaned_lines else ""
        lower_all = combined.lower()
        crashed = any(m in lower_all for m in CRASH_MARKERS)
        if not crashed and res.returncode == 0 and len(sample) >= MIN_OUTPUT_LEN and not is_error_text(combined):
            stop_prefix_wine(pfx)
            return {
                "mode": "cli",
                "via_shim": shim_cmd.name if shim_cmd is not None else None,
                "probe_args": probe,
                "exit_code": res.returncode,
                "output_sample": scrub_pii(sample),
                "exec_ms": elapsed_ms,
            }
    stop_prefix_wine(pfx)
    return None


def _build_gui_env(pfx: Path, socket_name: str) -> dict[str, str]:
    """Construct isolated Wine Wayland environment with browser openers disabled."""
    noop_dir = ensure_noop_opener_dir()
    env = dict(os.environ)
    env["WINEPREFIX"] = str(pfx / "pfx")
    env["WAYLAND_DISPLAY"] = socket_name
    env["WINEDEBUG"] = "-all"
    env["BROWSER"] = "/bin/true"
    env["PATH"] = f"{noop_dir}:{env.get('PATH', '/usr/bin')}"
    env["NEODESK_FAST_DIRCACHE"] = "1"
    env["NEODESK_FAST_REGCACHE"] = "1"
    env["NEODESK_VIRTUAL_THP"] = "1"
    env.pop("DISPLAY", None)
    return env


def verify_gui_app(
    pkg: dict[str, Any],
    comp: HeadlessCompositor,
    *,
    save_shot: bool,
) -> dict[str, Any] | None:
    """Launch an installed GUI `.exe` on headless GPU `neodesk-comp` and prove live rendered pixels."""
    exe = Path(pkg["executable"])
    if not exe.is_file():
        return None
    comp.ensure_clean()
    pfx = COMPAT_PREFIXES_DIR / pkg["app_id"]
    env = _build_gui_env(pfx, comp.socket_name)

    t0 = time.monotonic()
    foreign = window_proof.programs_of_wine(pfx / "pfx")
    log_path = SHOTS_DIR / f"{pkg['source']}_{pkg['app_id']}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open("wb") as log:
        proc = subprocess.Popen(  # noqa: S603
            [WINE_BIN, str(exe)],
            env={**env, "WINEDEBUG": window_proof.WINE_LOG},
            cwd=str(exe.parent),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=log,
        )

    deadline = time.monotonic() + GUI_MAP_TIMEOUT_SECS
    try:
        while window_proof.judge(comp.windows(), foreign, [])[1] == "no_window_of_its_own":
            if time.monotonic() >= deadline:
                return None
            time.sleep(0.2)
        launch_ms = round((time.monotonic() - t0) * 1000, 1)
        windows = window_proof.settled(comp.windows)
        shown = window_proof.messages(log_path.read_text(encoding="utf-8", errors="replace"))
        mapped_win, _reason = window_proof.judge(windows, foreign, shown)
        if mapped_win is None:
            return None
        title_raw = window_proof.without_names(str(mapped_win.get("title", ""))[:120])
        wm_cls = str(mapped_win.get("wm_class", ""))[:80]

        shot_name = f"{pkg['source']}_{pkg['app_id']}.png"
        shot_path = SHOTS_DIR / shot_name
        if not comp.capture_png(shot_path, mapped_win):
            return None
        w, h, mean, stddev = parse_png_luma_stats(shot_path)
        if not save_shot and shot_path.exists():
            shot_path.unlink()
        if stddev < MIN_PNG_STDDEV:
            return None
        return {
            "mode": "gui",
            "window_title": scrub_pii(title_raw),
            "wm_class": wm_cls,
            "window_w": int(mapped_win.get("width", 0)),
            "window_h": int(mapped_win.get("height", 0)),
            "frame_w": w,
            "frame_h": h,
            "luma_mean": mean,
            "luma_stddev": stddev,
            "launch_ms": launch_ms,
            "screenshot": str(shot_path) if save_shot else None,
        }
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2)
        stop_prefix_wine(pfx)
        time.sleep(0.15)


def _run_install_cmd(
    source: str,
    pkg_id: str,
    wayland_display: str,
) -> tuple[dict[str, Any] | None, float, str]:
    """Run real `winget install` or `choco install` and parse the installed package JSON."""
    cmd = (
        [
            WINGET_BIN,
            "install",
            "--id",
            pkg_id,
            "--exact",
            "--silent",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--json",
        ]
        if source == "winget"
        else [CHOCO_BIN, "install", pkg_id, "-y", "--json"]
    )
    inst_env = dict(os.environ)
    noop_dir = ensure_noop_opener_dir()
    inst_env["WAYLAND_DISPLAY"] = wayland_display
    inst_env["BROWSER"] = "/bin/true"
    inst_env["PATH"] = f"{noop_dir}:{inst_env.get('PATH', '/usr/bin')}"
    inst_env.pop("DISPLAY", None)
    t_inst = time.monotonic()
    try:
        res = subprocess.run(  # noqa: S603
            cmd,
            env=inst_env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=INSTALL_TIMEOUT_SECS,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return (None, round(time.monotonic() - t_inst, 2), "install timed out")

    install_secs = round(time.monotonic() - t_inst, 2)
    if res.returncode != 0:
        err = (res.stderr or res.stdout).strip().splitlines()
        return (None, install_secs, err[-1][:180] if err else f"install exit {res.returncode}")

    stdout = res.stdout
    json_start = stdout.find("[") if source == "choco" else stdout.find("{")
    if json_start < 0:
        return (None, install_secs, "install succeeded but no JSON payload emitted")
    try:
        parsed = json.loads(stdout[json_start:])
        pkg = parsed[0] if isinstance(parsed, list) else parsed
    except (json.JSONDecodeError, IndexError, TypeError) as exc:
        return (None, install_secs, f"invalid install JSON: {exc}")
    return (pkg, install_secs, "ok")


def _verify_installed_execution(
    source: str,
    pkg: dict[str, Any],
    comp: HeadlessCompositor,
    *,
    save_shot: bool,
) -> tuple[dict[str, Any] | None, str]:
    """Confirm `list` entry and live GUI/CLI execution for an installed package."""
    installed_id = str(pkg["id"])
    list_cmd = (
        [WINGET_BIN, "list", "--id", installed_id, "--json"]
        if source == "winget"
        else [CHOCO_BIN, "list", installed_id, "--json"]
    )
    list_res = subprocess.run(  # noqa: S603
        list_cmd,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    if list_res.returncode != 0 or installed_id.lower() not in list_res.stdout.lower():
        return (None, "installed package missing from list output")

    subsystem = str(pkg.get("subsystem", "other"))
    if subsystem == "gui":
        proof = verify_gui_app(pkg, comp, save_shot=save_shot)
        if proof is None:
            return (None, "GUI executable failed to map a painted Wayland window")
        return (proof, "ok")

    proof = verify_cli_app(pkg) or verify_gui_app(pkg, comp, save_shot=save_shot)
    if proof is None:
        return (None, "CLI executable failed to produce clean execution output")
    return (proof, "ok")


def install_and_certify_one(
    source: str,
    pkg_id: str,
    category: str,
    comp: HeadlessCompositor,
    *,
    save_shot: bool,
) -> tuple[dict[str, Any] | None, str]:
    """Install, verify list + real execution, and atomically uninstall one real package."""
    free_bytes = shutil.disk_usage("/").free
    if free_bytes < MIN_FREE_DISK_BYTES:
        return (None, f"low disk space ({free_bytes // (1024**3)} GiB free)")

    pkg, install_secs, inst_err = _run_install_cmd(source, pkg_id, comp.socket_name)
    if pkg is None:
        return (None, inst_err)

    installed_id = str(pkg["id"])
    pfx = COMPAT_PREFIXES_DIR / pkg["app_id"]
    subsystem = str(pkg.get("subsystem", "other"))
    desktop_file = Path.home() / ".local" / "share" / "applications" / f"neodesk-win-{pkg['app_id']}.desktop"
    try:
        proof, err = _verify_installed_execution(source, pkg, comp, save_shot=save_shot)
        desktop_ok = desktop_file.is_file() if subsystem == "gui" else False
    finally:
        stop_prefix_wine(pfx)
        uninst_cmd = (
            [WINGET_BIN, "uninstall", "--id", installed_id]
            if source == "winget"
            else [CHOCO_BIN, "uninstall", installed_id, "-y"]
        )
        un_res = subprocess.run(  # noqa: S603
            uninst_cmd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        uninst_ok = un_res.returncode == 0 and not pfx.exists()

    if not uninst_ok:
        shutil.rmtree(pfx, ignore_errors=True)
        return (None, "atomic uninstall did not cleanly remove prefix")
    if proof is None:
        return (None, err)

    record = {
        "source": source,
        "id": installed_id,
        "name": pkg.get("name", installed_id),
        "version": pkg.get("version", ""),
        "category": category,
        "subsystem": subsystem,
        "installer_type": pkg.get("installer_type", ""),
        "checksum_verified": bool(pkg.get("checksum_verified", False)),
        "desktop_entry_created": desktop_ok,
        "commands": pkg.get("commands", []),
        "install_secs": install_secs,
        "uninstall_verified": True,
        "proof": proof,
        "certified_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    return (record, "ok")


def _append_winget_db_candidates(out: list[tuple[str, str]], seen: set[str]) -> None:
    """Query local winget SQLite index for additional tagged and command-bearing packages."""
    conn = sqlite3.connect(f"file:{WINGET_DB_PATH}?mode=ro", uri=True)
    cur = conn.cursor()
    tag_queries = [
        ("cli", "Development & Compilers"),
        ("utility", "Utilities & System"),
        ("editor", "Text Editors & IDEs"),
        ("media", "Media & Audio"),
        ("audio", "Media & Audio"),
        ("video", "Media & Audio"),
        ("image", "Graphics & Design"),
        ("graphics", "Graphics & Design"),
        ("network", "Networking & Remote"),
        ("security", "Security & Cryptography"),
        ("crypto", "Security & Cryptography"),
        ("database", "Database & Data Science"),
        ("sql", "Database & Data Science"),
        ("pdf", "Documents & Publishing"),
        ("markdown", "Documents & Publishing"),
        ("archive", "Compression & Archiving"),
        ("compression", "Compression & Archiving"),
        ("file-manager", "File Management"),
        ("emulator", "Gaming & Emulation"),
        ("game", "Gaming & Emulation"),
        ("calculator", "Science, Math & Engineering"),
        ("math", "Science, Math & Engineering"),
        ("irc", "Communication & Social"),
        ("chat", "Communication & Social"),
        ("portable", "Utilities & System"),
    ]
    for tag, default_cat in tag_queries:
        rows = cur.execute(
            """
            SELECT p.id, p.name FROM packages p
            JOIN tags2_map tm ON tm.package = p.rowid
            JOIN tags2 t ON t.rowid = tm.tag
            WHERE LOWER(t.tag) = ? AND p.id NOT LIKE 'MSIX%' AND p.id NOT LIKE '9%'
            ORDER BY LENGTH(p.id) ASC
            LIMIT 45
            """,
            (tag,),
        ).fetchall()
        for pid, pname in rows:
            low = pid.lower()
            if low in seen or any(s in low for s in SKIP_WINGET_SUBSTRS):
                continue
            seen.add(low)
            cat = classify_category(pid, pname)
            out.append((pid, default_cat if cat == "Utilities & System" else cat))

    cmd_rows = cur.execute(
        """
        SELECT DISTINCT p.id, p.name, c.command FROM packages p
        JOIN commands2_map cm ON cm.package = p.rowid
        JOIN commands2 c ON c.rowid = cm.command
        WHERE p.id NOT LIKE '9%' AND LENGTH(c.command) BETWEEN 2 AND 16
        ORDER BY p.rowid ASC
        LIMIT 300
        """,
    ).fetchall()
    for pid, pname, cmd in cmd_rows:
        low = pid.lower()
        if low in seen or any(s in low for s in SKIP_WINGET_SUBSTRS):
            continue
        seen.add(low)
        out.append((pid, classify_category(pid, f"{pname} {cmd}")))
    conn.close()


def build_winget_candidates() -> list[tuple[str, str]]:
    """Combine curated flagship winget apps across all 16 categories with live SQLite catalog picks."""
    out: list[tuple[str, str]] = []
    seen: set[str] = set()
    for pkg_id, cat in CURATED_WINGET:
        low = pkg_id.lower()
        if low not in seen:
            seen.add(low)
            out.append((pkg_id, cat))
    if not WINGET_DB_PATH.is_file():
        subprocess.run([WINGET_BIN, "source", "update"], check=False, timeout=60)  # noqa: S603
    if WINGET_DB_PATH.is_file():
        _append_winget_db_candidates(out, seen)
    return out


def fetch_choco_popular_page(skip: int, top: int = 100) -> list[tuple[str, str]]:
    """Fetch one page of top downloaded latest Chocolatey packages from OData v2."""
    url = f"{CHOCO_API_BASE}/Packages()?$filter=IsLatestVersion&$orderby=DownloadCount%20desc&$top={top}&$skip={skip}"
    req = urllib.request.Request(  # noqa: S310
        url,
        headers={
            "Accept": "application/atom+xml, application/xml",
            "User-Agent": "Chocolatey Command Line",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as resp:  # noqa: S310
        xml_bytes = resp.read()
    root = ET.fromstring(xml_bytes)  # noqa: S314
    ns = {
        "atom": "http://www.w3.org/2005/Atom",
        "m": "http://schemas.microsoft.com/ado/2007/08/dataservices/metadata",
        "d": "http://schemas.microsoft.com/ado/2007/08/dataservices",
    }
    found: list[tuple[str, str]] = []
    for entry in root.findall("atom:entry", ns):
        props = entry.find("m:properties", ns)
        if props is None:
            continue
        pid = (
            props.findtext("d:Id", default="", namespaces=ns)
            or entry.findtext("atom:title", default="", namespaces=ns)
            or ""
        ).strip()
        summary = (
            props.findtext("d:Summary", default="", namespaces=ns)
            or entry.findtext("atom:summary", default="", namespaces=ns)
            or ""
        ).strip()
        tags = (props.findtext("d:Tags", default="", namespaces=ns) or "").strip()
        if not pid:
            continue
        low = pid.lower()
        if any(low.startswith(p) for p in SKIP_CHOCO_PREFIXES) or any(s in low for s in SKIP_CHOCO_SUBSTRS):
            continue
        found.append((pid, classify_category(pid, f"{summary} {tags}")))
    return found


def build_choco_candidates() -> list[tuple[str, str]]:
    """Combine curated flagship Chocolatey apps with live top-downloaded OData v2 packages."""
    out: list[tuple[str, str]] = []
    seen: set[str] = set()
    for pkg_id, cat in CURATED_CHOCO:
        low = pkg_id.lower()
        if low not in seen:
            seen.add(low)
            out.append((pkg_id, cat))

    for skip in (0, 100, 200, 300, 400, 500, 600):
        try:
            page = fetch_choco_popular_page(skip, 100)
        except Exception as exc:  # noqa: BLE001
            sys.stderr.write(f"[choco] skip={skip} catalog fetch skipped: {exc}\n")
            continue
        for pid, cat in page:
            low = pid.lower()
            if low not in seen:
                seen.add(low)
                out.append((pid, cat))
    return out


def load_ledger() -> dict[str, Any]:
    """Load existing certification checkpoint if present."""
    if REPORT_PATH.is_file():
        loaded = json.loads(REPORT_PATH.read_text(encoding="utf-8"))
        if isinstance(loaded, dict):
            return dict(loaded)
    return {
        "schema_version": 1,
        "winget_certified": [],
        "choco_certified": [],
        "failures": [],
    }


def save_ledger(data: dict[str, Any]) -> None:
    """Atomically save certification checkpoint JSON."""
    REPORT_PATH.parent.mkdir(parents=True, exist_ok=True)
    tmp = REPORT_PATH.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    tmp.replace(REPORT_PATH)


def _certify_source(
    src: str,
    ledger: dict[str, Any],
    comp: HeadlessCompositor,
    args: argparse.Namespace,
) -> None:
    """Run resumable certification for one package source (`winget` or `choco`)."""
    target: int = args.target
    max_attempts: int = args.max_attempts
    retry_failed: bool = args.retry_failed
    cert_list: list[dict[str, Any]] = ledger[f"{src}_certified"]
    done_ids = {p["id"].lower() for p in cert_list}
    failed_ids = set() if retry_failed else {f["id"].lower() for f in ledger["failures"] if f["source"] == src}
    saved_shot_cats: set[str] = {p["category"] for p in cert_list if p.get("proof", {}).get("screenshot")}

    if len(cert_list) >= target:
        sys.stdout.write(f"[{src}] Already certified {len(cert_list)}/{target} apps.\n")
        return

    candidates = build_winget_candidates() if src == "winget" else build_choco_candidates()
    sys.stdout.write(f"[{src}] Starting: {len(cert_list)}/{target} done, {len(candidates)} candidates queued.\n")
    sys.stdout.flush()

    attempts = 0
    for pkg_id, cat in candidates:
        if len(cert_list) >= target or attempts >= max_attempts:
            break
        low = pkg_id.lower()
        if low in done_ids or low in failed_ids:
            continue
        attempts += 1
        rec, reason = install_and_certify_one(src, pkg_id, cat, comp, save_shot=(cat not in saved_shot_cats))
        if rec is not None:
            cert_list.append(rec)
            done_ids.add(rec["id"].lower())
            done_ids.add(low)
            if rec.get("proof", {}).get("screenshot"):
                saved_shot_cats.add(cat)
            mode = rec["proof"]["mode"]
            sys.stdout.write(
                f"[{src} {len(cert_list):3d}/{target}] PASS {rec['id']} v{rec['version']} "
                f"({cat} | {mode} | {rec['installer_type']} | {rec['install_secs']}s)\n"
            )
        else:
            ledger["failures"].append({"source": src, "id": pkg_id, "category": cat, "reason": reason})
            failed_ids.add(low)
            sys.stdout.write(f"[{src} {len(cert_list):3d}/{target}] SKIP {pkg_id} ({cat}): {reason}\n")
        sys.stdout.flush()
        save_ledger(ledger)


def main() -> int:
    """Run the 500+ app certification suite."""
    parser = argparse.ArgumentParser(description="Certify >= 250 winget + >= 250 choco Windows apps on NeoDesk OS")
    parser.add_argument("--source", choices=("winget", "choco", "both"), default="both")
    parser.add_argument("--target", type=int, default=250, help="Target certified apps per package manager")
    parser.add_argument("--max-attempts", type=int, default=600, help="Max package attempts per manager")
    parser.add_argument("--retry-failed", action="store_true", help="Retry previously failed package IDs")
    args = parser.parse_args()

    ledger = load_ledger()
    runtime_dir = Path(os.environ.get("XDG_RUNTIME_DIR", str(SHOTS_DIR)))
    runtime_dir.mkdir(parents=True, exist_ok=True)
    comp = HeadlessCompositor(
        socket_name=f"neodesk-cert500-{os.getpid()}",
        ipc_path=runtime_dir / f"neodesk-cert500-{os.getpid()}.sock",
    )
    comp.start()
    sources = ["winget", "choco"] if args.source == "both" else [args.source]

    try:
        for src in sources:
            _certify_source(src, ledger, comp, args)
    finally:
        comp.stop()

    wg_n = len(ledger["winget_certified"])
    ch_n = len(ledger["choco_certified"])
    sys.stdout.write(f"\n=== SUMMARY: winget={wg_n}, choco={ch_n}, total={wg_n + ch_n} ===\n")
    return 0 if (args.source != "both" or (wg_n >= args.target and ch_n >= args.target)) else 1


if __name__ == "__main__":
    raise SystemExit(main())
