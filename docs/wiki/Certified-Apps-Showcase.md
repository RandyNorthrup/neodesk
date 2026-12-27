# Certified Windows, Cloud & Pro Apps Showcase

Every application below was installed and visually verified **bare-metal natively on NeoDesk OS** (`neodesk-comp` pure-Rust Wayland compositor at `2560×1600@2×` Retina HiDPI — **zero VMs, zero RDP, zero simulated drivers**), using NeoDesk's native compatibility stack (`wine-neodesk`, pure-Rust Click-to-Run & ClickOnce deployers, `neodesk-usbmux-bridge`, and real `$HOME` folder & hardware passthrough).

---

## Microsoft 365, Office & Native OneDrive Cloud Integration

NeoDesk OS includes a pure-Rust Microsoft Click-to-Run engine (`.img`/`.exe` offline & online install + background auto-updates), native Entra ID / Microsoft Account OneAuth sign-in, 2× Retina DirectWrite typography, and built-in **Microsoft OneDrive** Known Folder backup (`Desktop`, `Documents`, `Pictures` + custom folders) integrated natively into File Explorer and the Top Bar.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/microsoft-365-word.png" alt="Microsoft 365 Word on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft 365 Word</strong> — Genuine OneAuth sign-in, crisp 2× Retina fonts &amp; native Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/microsoft-365-excel.png" alt="Microsoft 365 Excel on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft 365 Excel</strong> — Full workbook recalculation, ribbon &amp; cloud sync</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/microsoft-365-powerpoint.png" alt="Microsoft 365 PowerPoint on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft 365 PowerPoint</strong> — Hardware-accelerated slides &amp; clean borderless rendering</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/office-2019-word.png" alt="Microsoft Office 2019 on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft Office Pro Plus 2019</strong> — Deployed directly from retail <code>.img</code> via NeoDesk's pure-Rust C2R engine</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/microsoft-office-2021.png" alt="Microsoft Office ProPlus 2021 on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft Office ProPlus 2021</strong> — Zero-touch pure-Rust <code>udisks2</code> loop-mount + C2R deployment (all 7 Office apps) on 2× Retina Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/samsung-smart-switch.png" alt="Samsung Smart Switch PC on NeoDesk OS" width="100%"><br>
      <sub><strong>Samsung Smart Switch PC</strong> — Native 2× Retina Wayland, live USB enumeration, self-updater &amp; real <code>~/Documents</code> backup folder</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/explorer-cloud-drives.png" alt="Unified Cloud Drives in NeoDesk File Explorer" width="100%"><br>
      <sub><strong>Native File Explorer Cloud Drives</strong> — Built-in <code>OneDrive</code> &amp; <code>iCloud Drive</code> in Sidebar and Home → Drives</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/settings-onedrive.png" alt="NeoDesk Settings OneDrive Known Folder Backup" width="100%"><br>
      <sub><strong>Settings → OneDrive Backup</strong> — Known Folders (Desktop, Documents, Pictures) &amp; selective folder backup</sub>
    </td>
  </tr>
</table>

---

## Pro Audio, Live Visuals &amp; PCVR / Spatial Hardware Passthrough

Certified bare-metal against live physical hardware attached directly to NeoDesk OS: **Akai MPK mini 3** USB MIDI controller, **Logitech HD Pro Webcam C920**, **Apple FaceTime HD Camera**, **Jabra Link 380**, **Apple iPhone**, and **Meta Quest 2** over 5 Gbps USB 3.20 Link.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/ableton-live-12.png" alt="Ableton Live 12.3.5 Lite with PipeWire-JACK WineASIO and Akai MPK mini 3 on NeoDesk OS" width="100%"><br>
      <sub><strong>Ableton Live 12.3.5 Lite</strong> — Live PipeWire-JACK <code>WineASIO 1.3.0</code> (48 kHz / 128 samples / 10.0 ms overall latency) &amp; live Akai MPK mini 3 MIDI</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/resolume-arena-7.png" alt="Resolume Arena 7.21.3 with OpenGL 4.6 DXV 3.0 and Logitech C920 on NeoDesk OS" width="100%"><br>
      <sub><strong>Resolume Arena 7.21.3</strong> — Live OpenGL 4.6 DXV 3.0 compositing, DirectShow <code>HD Pro Webcam C920</code> + FaceTime HD capture &amp; MIDI</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/vr-quest2-pcvr.png" alt="NeoDesk Games VR and Spatial Link with Connected Meta Quest 2 USB 3.20" width="100%"><br>
      <sub><strong>NeoDesk VR &amp; Spatial Link</strong> — Live connected <code>Meta Quest 2 (2833:5010, USB 3.20 5 Gbps)</code> with WiVRn OpenXR, ALVR SteamVR &amp; RiftLift</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/riftlift-oculus.png" alt="RiftLift Oculus and Meta Rift PCVR Library on NeoDesk OS" width="100%"><br>
      <sub><strong>RiftLift (Oculus / Meta Rift PCVR)</strong> — SHA-256 verified native Linux runner for Oculus Rift games over OpenXR &amp; SteamVR</sub>
    </td>
  </tr>
</table>

---

## Resident Background Apps, Inline Sliding Tray Overflow & Updaters

Always-running backup clients and background updaters (Microsoft OneDrive, Office C2R, Adobe Creative Cloud, Apple USB Bridge, OS updates) run under resource-capped systemd units and integrate into the Top Bar's **inline horizontal sliding chevron drawer (`‹` / `›`)** positioned to the left of Bluetooth (clicking slides hidden background icons out/in horizontally right inside the bar with full click/right-click menus and discreet hover/long-press pinning) alongside the cascading **Background Services & Updaters** submenu.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/bar-tray-overflow.png" alt="NeoDesk Bar Inline Sliding Tray Overflow" width="100%"><br>
      <sub><strong>Inline Sliding <code>‹</code>/<code>›</code> Tray Drawer</strong> — Hidden background icons slide horizontally out and in beside Bluetooth with discreet hover pinning</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/bar-onedrive-services.png" alt="NeoDesk OneDrive Dropdown and Background Updaters Submenu" width="100%"><br>
      <sub><strong>OneDrive Dropdown &amp; Background Updaters</strong> — Live sync controls + Office, Adobe, Apple USB &amp; OS update actions</sub>
    </td>
  </tr>
</table>

---

## Business, Accounting, Apple USB Hardware & Communications

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/apple-itunes.png" alt="Apple iTunes with Live USB iPhone on NeoDesk OS" width="100%"><br>
      <sub><strong>Apple iTunes (64-bit)</strong> — Real physical USB iPhone detected live via NeoDesk's pure-Rust <code>neodesk-usbmux-bridge</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/quickbooks-desktop.png" alt="Intuit QuickBooks Desktop Pro on NeoDesk OS" width="100%"><br>
      <sub><strong>Intuit QuickBooks Desktop Pro</strong> — Full <code>.NET 4.8</code>, native MSXML6, live SQL Anywhere 17 company file &amp; 2× Retina Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/ost-teams.png" alt="Open Source Teams on NeoDesk OS" width="100%"><br>
      <sub><strong>Open Source Teams</strong> — Enterprise Microsoft Teams with PipeWire &amp; Jabra UC headset hardware support</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/elevate.png" alt="Elevate UC Business Phone on NeoDesk OS" width="100%"><br>
      <sub><strong>Elevate UC</strong> — Native business VoIP softphone &amp; real USB headset audio passthrough</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/mtgo.png" alt="Magic: The Gathering Online (MTGO) Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Magic: The Gathering Online (MTGO)</strong> — Pure-Rust ClickOnce engine (1,042 SHA-256 verified files), <code>.NET 4.8</code> WPF &amp; DXVK 2× Retina Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/settings-system-updates.png" alt="NeoDesk One-Click Unified System Updates" width="100%"><br>
      <sub><strong>One-Click Unified OS &amp; App Updates</strong> — Cloudflare R2/Workers signed repo, Btrfs pre-update snapshots &amp; zero-CLI upgrades</sub>
    </td>
  </tr>
</table>

---

## Adobe Creative Cloud Suite (Visually Verified Bare-Metal Native)

Installed from genuine Creative Cloud Desktop licensing using NeoDesk's 100% clean-room `mspatcha` PA19 engine, Mesa Rusticl Intel OpenCL 3.1, DXVK/VKD3D-Proton DX12, and Intel VPL hardware video decode/encode — running natively on 2× Retina Wayland. Every capture below is visually audited error-free.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-creative-cloud.png" alt="Adobe Creative Cloud Desktop on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Creative Cloud Desktop</strong> — Genuine sign-in, app installs &amp; background updates</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-photoshop.png" alt="Adobe Photoshop 2027 on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Photoshop 2027</strong> — DX12 VKD3D-Proton canvas, GPU brush &amp; file export</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-illustrator.png" alt="Adobe Illustrator 2026 on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Illustrator 2026</strong> — GPU vector canvas &amp; crisp 2× Retina UI</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-premiere-pro.png" alt="Adobe Premiere Pro 2027 on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Premiere Pro 2027</strong> — Hardware H.264/HEVC playback, audio meters &amp; verified MP4 export</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-after-effects.png" alt="Adobe After Effects 2026 on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe After Effects 2026</strong> — Timeline compositing &amp; GPU preview</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-acrobat.png" alt="Adobe Acrobat Pro on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Acrobat Pro</strong> — Clean-room PA19 install, PDF annotations &amp; on-disk save</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-lightroom.png" alt="Adobe Lightroom on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Lightroom</strong> — Direct2D color-managed cloud photo editing</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-lightroom-classic.png" alt="Adobe Lightroom Classic on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Lightroom Classic</strong> — Full local catalog &amp; Develop workflow</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-indesign.png" alt="Adobe InDesign on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe InDesign</strong> — Print &amp; digital page layout</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-incopy.png" alt="Adobe InCopy on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe InCopy</strong> — Editorial copy &amp; InDesign collaboration</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-audition.png" alt="Adobe Audition on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Audition</strong> — Multitrack PipeWire audio editing &amp; spectral display</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-media-encoder.png" alt="Adobe Media Encoder on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Media Encoder</strong> — Batch hardware-accelerated video encoding</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-animate.png" alt="Adobe Animate on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Animate</strong> — 2D vector animation &amp; stage timeline</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-character-animator.png" alt="Adobe Character Animator on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Character Animator</strong> — Live puppet rigging &amp; webcam/mic capture</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-bridge.png" alt="Adobe Bridge on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Bridge</strong> — Creative asset browsing &amp; metadata management</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-dreamweaver.png" alt="Adobe Dreamweaver on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Dreamweaver</strong> — Visual &amp; code web authoring</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-dimension.png" alt="Adobe Dimension on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Dimension</strong> — 3D product staging &amp; material rendering</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/adobe-substance-modeler.png" alt="Adobe Substance 3D Modeler on NeoDesk OS" width="100%"><br>
      <sub><strong>Substance 3D Modeler</strong> — Signed-distance-field 3D sculpting</sub>
    </td>
  </tr>
</table>

---

## Multi-Hardware Desktop, Studio, Engineering &amp; Package Manager Showcase (`winget` + `choco` on Intel Iris Xe)

Installed directly via NeoDesk OS's native **`winget`** and **`choco` (PowerShell 7.7.1)** package managers on a second bare-metal test laptop (**Lenovo ThinkPad L14 Gen 2 — Intel Core i5-1135G7 / Intel TigerLake Iris Xe**), with zero manual runtime setup and every capture visually audited error-free:

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/audacity-4.png" alt="Audacity 4.0 Qt6 Quick Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Audacity 4.0</strong> — Full Qt6 Quick GPU studio UI via native <code>QSG_RHI_BACKEND=opengl</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/reaper-daw.png" alt="REAPER v7.86 DAW Native on NeoDesk OS" width="100%"><br>
      <sub><strong>REAPER v7.86 DAW</strong> — Multitrack audio studio running bare-metal on Intel Iris Xe Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/handbrake.png" alt="HandBrake .NET 10 WPF Native on NeoDesk OS" width="100%"><br>
      <sub><strong>HandBrake (<code>.NET 10.0</code> WPF)</strong> — Zero-config auto-provisioned Microsoft <code>.NET 10</code> Desktop Runtime via <code>winget</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/ltspice.png" alt="Analog Devices LTspice 26.2.1 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Analog Devices LTspice 26.2.1</strong> — Electronic circuit simulator &amp; waveform engine</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/qbittorrent.png" alt="qBittorrent v5.3.1 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>qBittorrent v5.3.1</strong> — Native Qt6 client with live DHT peer discovery</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/db-browser-sqlite.png" alt="DB Browser for SQLite Native on NeoDesk OS" width="100%"><br>
      <sub><strong>DB Browser for SQLite</strong> — Crisp Qt6 database studio with zero <code>EnableNonClientDpiScaling</code> dialogs</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/sublime-text-4.png" alt="Sublime Text 4 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Sublime Text 4</strong> — Hardware-accelerated code editor on pure native Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/heidisql.png" alt="HeidiSQL 12.23 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>HeidiSQL 12.23</strong> — Full SQL client with compositor-clamped Delphi dialogs</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/hxd-hex-editor.png" alt="HxD Hex Editor Native on NeoDesk OS" width="100%"><br>
      <sub><strong>HxD Hex Editor</strong> — Binary &amp; disk inspector with live Data Inspector panel</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/foobar2000.png" alt="foobar2000 v2.26.4 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>foobar2000 v2.26.4</strong> — Audiophile music library &amp; playback suite</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/sumatrapdf.png" alt="SumatraPDF 3.6.1 x64 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>SumatraPDF 3.6.1 x64</strong> — Automatic portable-ZIP extraction &amp; native icon wiring via <code>winget</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/7zip-fm.png" alt="7-Zip File Manager Native on NeoDesk OS" width="100%"><br>
      <sub><strong>7-Zip File Manager</strong> — Automatic GUI primary entry (<code>7zFM.exe</code>) alongside <code>7z</code> CLI shim</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/peazip.png" alt="PeaZip via Chocolatey showing real C: NVMe and D: USB flash drive on NeoDesk OS" width="100%"><br>
      <sub><strong>PeaZip (<code>choco</code> + PowerShell 7.7.1)</strong> — Live <code>C:</code> NVMe &amp; real automounted <code>D:</code> USB drive visible natively</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/hwmonitor.png" alt="CPUID HWMonitor reading real ThinkPad hardware telemetry on NeoDesk OS" width="100%"><br>
      <sub><strong>CPUID HWMonitor</strong> — Live <code>Intel Core i5-1135G7</code>, RAM, NVMe &amp; network interface telemetry</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/vscode.png" alt="Microsoft Visual Studio Code Native on NeoDesk OS via Zero-Override Auto-DXVK" width="100%"><br>
      <sub><strong>Visual Studio Code (Electron/Chromium)</strong> — Crisp GPU rendering via automatic bundled DirectComposition DXVK (zero Chromium flags)</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/obsidian.png" alt="Obsidian 1.15.1 Native on NeoDesk OS via Zero-Override Auto-DXVK" width="100%"><br>
      <sub><strong>Obsidian 1.15.1 (Electron/Chromium)</strong> — Full dark vault launcher via automatic bundled DirectComposition DXVK</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/freecad.png" alt="FreeCAD 26.3.0 3D CAD Native on NeoDesk OS" width="100%"><br>
      <sub><strong>FreeCAD 26.3.0 (Qt6 / Coin3D)</strong> — Parametric 3D CAD studio running natively on Intel Iris Xe Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/kicad-10.png" alt="KiCad 10.0 EDA Suite Native on NeoDesk OS" width="100%"><br>
      <sub><strong>KiCad 10.0 (wxWidgets EDA)</strong> — Schematic, PCB, Footprint &amp; Gerber suite running natively via <code>winget</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/musescore-4.png" alt="MuseScore Studio 4 Qt6 Quick Native on NeoDesk OS" width="100%"><br>
      <sub><strong>MuseScore Studio 4.7.8 (Qt6 Quick)</strong> — Full notation studio rendered via default <code>QSG_RHI_BACKEND=opengl</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/inkscape.png" alt="Inkscape 1.4.4 GTK3 Vector Editor Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Inkscape 1.4.4 (GTK3)</strong> — Native dark vector graphics studio installed via <code>winget</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/localsend.png" alt="LocalSend 1.19.1 Flutter ANGLE App Native on NeoDesk OS" width="100%"><br>
      <sub><strong>LocalSend 1.19.1 (Flutter / ANGLE)</strong> — Hardware-accelerated Flutter LAN file transfer running natively on Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/bleachbit.png" alt="BleachBit 6.0.6 GTK3 System Cleaner Native on NeoDesk OS" width="100%"><br>
      <sub><strong>BleachBit 6.0.6 (GTK3)</strong> — Crisp dark-themed Windows utility installed cleanly via <code>winget</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/reason-13-daw.png" alt="Reason 13 DAW with Live ASIO WineASIO Driver on NeoDesk OS" width="100%"><br>
      <sub><strong>Reason 13 DAW</strong> — Full Rack, Mixer &amp; Sequencer with live <code>ASIO WineASIO Driver</code> over PipeWire-JACK</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/q-sys-designer-910.png" alt="QSC Q-SYS Designer 9.10.0 WPF Schematic Studio Native on NeoDesk OS" width="100%"><br>
      <sub><strong>QSC Q-SYS Designer 9.10.0</strong> — Full-screen <code>.NET 4.8</code> WPF audio/DSP schematic studio on native Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/quicken-2016.png" alt="Quicken 2016 Home and Business Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Quicken 2016 Home &amp; Business</strong> — Full <code>.NET 4.8</code> ledger app &amp; native <code>.QDF</code> file dialog on Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/obs-studio-windows.png" alt="OBS Studio 31.0.1 Windows Edition Running at 30 FPS via Vulkan DXVK on NeoDesk OS" width="100%"><br>
      <sub><strong>OBS Studio 31.0.1 (Windows)</strong> — Full studio canvas &amp; audio mixer at <code>30.00 / 30.00 FPS</code> (<code>CPU: 2.4%</code>) on Iris Xe Vulkan</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/3utools-v3.png" alt="3uTools V3.20 Qt5 WebEngine iOS Manager Native on NeoDesk OS" width="100%"><br>
      <sub><strong>3uTools V3.20 (x64)</strong> — Crisp Qt5 + WebEngine iOS device manager paired with NeoDesk's Apple USB bridge</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/cpu-z-211.png" alt="CPUID CPU-Z 2.11.2 Reading Bare-Metal Tiger Lake CPU Telemetry on NeoDesk OS" width="100%"><br>
      <sub><strong>CPUID CPU-Z 2.11.2 (x64)</strong> — Real bare-metal Tiger Lake-U CPU, AVX-512, and L1/L2/L3 cache telemetry</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/drug-wars-underworld.png" alt="Drug Wars Underworld 1.31 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Drug Wars: Underworld 1.31</strong> — Classic Win32 strategy game running natively on NeoDesk Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/novalct-570.png" alt="NovaStar NovaLCT V5.7.0 LED Wall Controller Native on NeoDesk OS" width="100%"><br>
      <sub><strong>NovaStar NovaLCT V5.7.0</strong> — Full <code>.NET 4.8</code> LED wall controller &amp; live <code>MarsServerProvider</code> on <code>wine-neodesk</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/vectric-vcarve-pro-13.png" alt="Vectric VCarve Pro 13.006 2D and 3D CNC CAD CAM Studio Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Vectric VCarve Pro 13.006 (x64)</strong> — Full 2D/3D CNC CAD/CAM workspace, vector/3D modeling &amp; toolpath engine on native Wayland</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/vectric-aspire-13.png" alt="Vectric Aspire 13.006 3D Relief Sculpting and CNC Studio Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Vectric Aspire 13.006 (x64)</strong> — Full 3D relief sculpting, modeling tools &amp; hardware OpenGL CNC canvas on native Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/transmac-104.png" alt="Acute Systems TransMac v10.4 Browsing Live Apple HFS+ Volume on NeoDesk OS" width="100%"><br>
      <sub><strong>Acute Systems TransMac v10.4</strong> — Live Apple HFS+ disk image volume &amp; file browser running cleanly on <code>wine-neodesk 11.10.256-14</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/logitech-unifying-252.png" alt="Logitech Unifying Software 2.52.33 Communicating With Real Physical USB Receiver on NeoDesk OS" width="100%"><br>
      <sub><strong>Logitech Unifying Software 2.52.33</strong> — Real bare-metal USB HID++ passthrough to physical <code>046d:c52b</code> receiver (firmware <code>024.001.00023</code>, paired K330 &amp; M215, live pairing mode)</sub>
    </td>
  </tr>
</table>

---

## Blackmagic Design &amp; Elgato Creator Suite (`wine-neodesk 11.10.270-1` + Native Linux)

Verified bare-metal across Intel TigerLake Iris Xe and NVIDIA GTX 1650 with permanent OS-level fixes built into NeoDesk OS (`neodesk-davinci-compat` + systemd `.path` watcher, `70-neodesk-hardware.rules` Blackmagic/Elgato USB HID &amp; V4L2 permissions, and `wine-neodesk 11.10.270-1` `hnetcfg` / `dnsapi` mDNS / MSIX AppModel patches).

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/elgato-stream-deck-8.png" alt="Elgato Stream Deck 8.0.0 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Elgato Stream Deck 8.0.0 (Windows)</strong> — Full Qt6 deck editor, plugin store &amp; HID passthrough on <code>wine-neodesk 11.10.270-1</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/streamcontroller-linux.png" alt="StreamController Native Linux Elgato Stream Deck Manager on NeoDesk OS" width="100%"><br>
      <sub><strong>StreamController (Native Linux)</strong> — 1-click Flathub native Elgato Stream Deck controller with built-in udev rules</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/elgato-camera-hub.png" alt="Elgato Camera Hub 2.3.0 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Elgato Camera Hub 2.3.0 (Windows)</strong> — Full Qt6 camera &amp; virtual lens UI running cleanly on <code>wine-neodesk</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/blackmagic-atem-control.png" alt="Blackmagic ATEM Software Control Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Blackmagic ATEM Software Control</strong> — Live broadcast switcher control desk with full mDNS/Bonjour discovery (Patch 72)</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/showcase/blackmagic-disk-speed-test.png" alt="Blackmagic Disk Speed Test Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Blackmagic Disk Speed Test</strong> — Real NVMe write/read throughput gauges &amp; broadcast codec matrix on Intel Iris Xe</sub>
    </td>
    <td width="50%" align="center"></td>
  </tr>
</table>
