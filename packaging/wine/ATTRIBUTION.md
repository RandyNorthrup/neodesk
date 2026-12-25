# NeoDesk Wine Runtime (`wine-neodesk`) — Upstream Attribution & Licenses

`wine-neodesk` is NeoDesk OS's unified Windows compatibility runtime combining upstream
**Wine**, **Wine-Staging**, clean **Neutron Wine** (`Nico-LaFoucate/neutron-wine`) patches and
open-source graphics/video translation bridges, curated upstream **Wine / GE-Proton** hotfixes,
and **NeoDesk OS** original patches.

## Component & License Matrix

| Component | Upstream Project | License | Notes |
| --- | --- | --- | --- |
| Wine `11.10` | [WineHQ](https://gitlab.winehq.org/wine/wine) | LGPL-2.1-or-later | Base Win32/WoW64/Wayland/NTsync runtime |
| Wine-Staging `v11.10` | [wine-staging](https://gitlab.winehq.org/wine/wine-staging) | LGPL-2.1-or-later | Staging patchset (excluding `dcomp-DCompositionCreateDevice2` in favor of Neutron's full DComp bridge) |
| Neutron Wine `11.10-272` | [Nico-LaFoucate/neutron-wine](https://github.com/Nico-LaFoucate/neutron-wine) (Nico LaFoucate & Ficus Media Group) | LGPL-2.1-or-later | Clean upstream patches (`dcomp`, `winewayland`, `dwrite`, `d2d1`, `riched20`, `comdlg32`, `dxcore`, `dxdiagn` DX12 + dynamic driver date, HKCR WOW64 inheritance, Lightroom Classic long-session GDI/resource leak fix, `NEUTRON_CLIPBOARD_ONE_PROCESS`, `NEUTRON_NATIVE_FILE_MANAGER`, `NEUTRON_FILES_TO_DESKTOP`, `NEUTRON_CXX_MS_UNWIND`, `NEUTRON_WINMM_ID_SIZE`, `NEUTRON_PULSE_CATCHUP`, `NEUTRON_DISABLE_CL_GL_SHARING`, `NEUTRON_CL_EVENT_CALLBACK`, `NEUTRON_GL_SHARE_SYNCS`, `NEUTRON_CRASH_EXIT`, `NEUTRON_CLIENT_PARK`, `NEUTRON_FRESH_SURFACE`, `NEUTRON_UNMINIMIZE_CHECK`, `NEUTRON_HIDDEN_PACE`, `NEUTRON_WINMM_PLAYED_POSITION`, non-CUDA Premiere OpenGL fix, plus NeoDesk's upstreamed clean-room `mspatcha` PA19, `winhttp`, `taskschd`, `advapi32`, `mshtml`, Intel OpenCL Rusticl, `msi`, and `windows.web` JSON collections) — **strictly excluding** `173-mspatcha-pa19-lindobe-0097` |
| DXVK + `dxvk-dxgi` | [doitsujin/dxvk](https://github.com/doitsujin/dxvk) + Neutron DXGI DirectComposition patches | zlib | Direct3D 8/9/10/11 → Vulkan + DirectComposition swapchain bridge + upstream `069a0ce158` (`CreateDeviceContextState` `ID3D11Device2–5` WebView2 `#6089`), `736e80bede` (deferred queue thread init `#6092`), `6e41ebf323` (Blackwell descriptor-heap guard `#6067`), PR `#6101` (`OpenSharedResourceByName`), PR `#6100` (shared keyed-mutex D3D11 buffers), and PR `#6109` (Win11 24H2 parameter validation) |
| VKD3D-Proton | [HansKristian-Work/vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) + `D3D_FEATURE_LEVEL_1_0_CORE` DirectML patch | LGPL-2.1 | Direct3D 12 → Vulkan + DirectML compute-only device support (Photoshop on-device AI) + upstream PR `#3571` (`D3D12Serialize*RootSignature` NULL-desc guard & `D3D12GetDebugInterface` validation) and PR `#3574` (avoid redundant compute descriptor binds) |
| `libmfx64-gen` | `neutron-wine` (`external/libmfx64-gen`) | LGPL-2.1-or-later | Intel Quick Sync / oneVPL → VA-API bridge (built against MIT oneVPL headers; no Intel binary code) |
| `amfrt64` | `neutron-wine` (`external/amfrt64`) | LGPL-2.1-or-later | AMD AMF → VA-API bridge |
| `dxvk-nvapi` | [jp7677/dxvk-nvapi](https://github.com/jp7677/dxvk-nvapi) | MIT | NVIDIA NVAPI / NVOFAPI translation |
| `nvcuda` / `nvenc` / `wine-nvoptix` | [SveSop](https://github.com/SveSop) | LGPL-2.1 / MIT | NVIDIA CUDA, NVENC/NVDEC, and OptiX bridges |
| `Selawik 1.01` | Microsoft Selawik | SIL OFL 1.1 | Metric-compatible Segoe UI replacement |
| `EmojiOneColor.otf` | [adobe-fonts/emojione-color](https://github.com/adobe-fonts/emojione-color) | CC-BY 4.0 / MIT | Scalable OpenType-SVG color emoji font (satisfies Adobe CoolType script `0x21`) |
| NeoDesk OS Patches (`06`–`40`, `67`–`76`) | [RandyNorthrup/neodesk](https://github.com/RandyNorthrup/neodesk) | LGPL-2.1-or-later / MIT | `mshtml` `X-UA-Compatible` (`06`), XWayland WebView2 focus/flush/clipping (`07`/`08`), `wow64` `TokenLinkedToken` (`12`), `MSO_BORDEREFFECT_WINDOW_CLASS` shadow suppression (`28`), opt-in perf caches/THP/AVX2 (`29`–`32`), Wayland DirectComposition overlap/sync (`33`), `wow64` `PS_ATTRIBUTE_GROUP_AFFINITY` (`34`), Logitech HID reference-string resolution (`37`), `hnetcfg` empty `IEnumVARIANT` (`38`), `i386` `kernel32` no-SSE export compatibility (`39`), `winebuild` standard PE DOS header (`40`), `win32u` `dummy_surface` layered-visibility guard (`67`, fixes Tauri/`tao`/`winit` hidden helper windows), `dcomp` `IDCompositionDevice3` (`68`) paired with `IDCompositionVisualDebug` + `IDCompositionVisual3` (`76`, satisfies Chromium >= 120 / Electron >= 28 / WebView2 `CheckedCastToVisual3` + `SetVisible` subtree filtering), `hnetcfg` in-memory `INetFwRule`/`INetFwRules` collection (`69`, fixes Windows Firewall MSI custom actions such as Elgato Stream Deck 8.0), `kernelbase` AppModel MSIX package identity from `AppxManifest.xml` (`70`, implements `GetCurrentPackageFullName`/`FamilyName`/`Path`/`Id`/`Info`/AUMID with FIPS-180-4 SHA-256 PublisherId), `kernelbase`/`kernel32` AppModel formatting/parsing/lookup APIs (`71`, `PackageFamilyNameFromId`/`PackageFullNameFromId`/`PackageFamilyNameFromFullName`/`FindPackagesByPackageFamily`/`FormatApplicationUserModelId`/`ParseApplicationUserModelId`), `dnsapi` Windows 10/11 async mDNS/DNS-SD service APIs (`72`, `DnsServiceConstructInstance`/`CopyInstance`/`FreeInstance`/`Register`/`DeRegister`/`Resolve`/`BrowseCancel`), `winebus.sys` USB/Bluetooth HID `CompatibleIDs` (`73`, zero-config `hidapi >= 0.14` auto-detection), `winebus.sys` exact `IOCTL_HID_WRITE_REPORT` byte-count reporting (`74`, fixes numbered-report LCD JPEG uploads on physical Elgato Stream Deck hardware), `win32u` `NtUserSendInput` → `neodesk-comp` Wayland input bridge (`75`, drives native Wayland apps, Unicode/emoji surrogate pairs, and global media/volume shortcuts with session-lock safety), and DXVK DirectComposition default swapchain bridges |
| Upstream Wine / GE-Proton Hotfixes (`41`–`66`) | [GloriousEggroll/proton-ge-custom](https://github.com/GloriousEggroll/proton-ge-custom) & WineHQ contributors | LGPL-2.1-or-later | `wintrust` RFC 3161 Authenticode timestamps (`41`) & `CryptSIPVerifyIndirectData` (`53`), `server` owned `/dev/ntsync` mutex abandonment (`42`, Wine-Bug 60417) & in-process close (`59`), `ntdll` exiting-`wineserver` reconnect (`43`), `wininet` `Max-Age` cookies (`44`), `ntdll` `RtlWaitOnAddress` timeout alert (`45`), PerfOS Processor `"238"` (`46`, `#1156`), `win32u` layered-window alpha/color-key click-through hit-test (`47`, `#1140`), `cmd` time hundredths & `CMDEXTVERSION`/`CMDCMDLINE` (`48`–`49`, `#1157`/`#1161`), `ncrypt` `NCryptDecrypt` (`50`), `crypt32` double-close & CNG key fixes (`51`–`52`), `kernel32`/`kernelbase` INI `[]`, async power status & `CheckTokenMembershipEx` (`54`–`56`), `opengl32` thread-exit context release (`57`), `server` handle/fd/session fixes (`58`, `60`–`61`), `urlmon` sync-bind message pump (`62`), `user32` accelerator cache (`63`), `ws2_32` connect validation (`64`), `xinput` loader-lock deadlock fix (`65`), and Bluetooth LE all-radio search (`66`, `#1143`) |

## Clean-Room Policy (`mspatcha.dll`)

NeoDesk strictly excludes Neutron patch `173-mspatcha-pa19-lindobe-0097` (and `LinDobe` patch
`0097`) from both source preparation and binary distribution. Every byte of PA19 PE32 and
>32 MiB delta patching in `wine-neodesk` comes exclusively from NeoDesk's independent
clean-room implementation (upstreamed into Neutron `11.10-260+` as `NEUTRON_MSPATCHA_PA19`,
authored solely from public Microsoft PatchAPI/PE-COFF documentation, MIT-licensed
`jlevere/msdelta` `src/pe/lock_prefixes.rs` — Copyright (c) 2025 Jackson Leverett — and
black-box delta/CRC-32 verification across 3,967 real Adobe Acrobat DC 26.003.22210 patches).

## Trademark Notice

Adobe, Microsoft, Apple, Intel, AMD, and NVIDIA and their respective product names are
trademarks of their respective owners. NeoDesk OS is an independent open-source project and is
not affiliated with or endorsed by any of those companies.
