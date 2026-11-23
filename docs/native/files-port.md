# File Explorer for NeoDesk: porting Files

## The goal

The owner, 2026-11-23: *"we are porting files because files is basically windows explorer and my goal is to use
that as the sole file explorer built into our system with the same indexing etc … I like the windows file explorer
and this is my way of getting it into linux as our system file manager so our system appears as and is the same as
windows explorer."*

So NeoDesk gets **Windows File Explorer, through Files** (files-community/Files, C#/WinUI 3, MIT + MPL-2.0), as
its **only** file manager:

1. **A real port.** Files' features, views, settings and Windows 11 Fluent look are recreated faithfully as a native
   Rust + GTK 4 program, the way NeoDesk ported its own Python code to Rust. Files' C# is the specification and is
   translated; it is never run in the product.
2. **Windows behaviour is emulated, not dropped.** Every Windows feature gets its closest real Linux meaning, so it
   behaves as a Windows user expects (Libraries are virtual folders over several folders, Run as administrator goes
   through polkit, Send to lists drives and "Compressed (zipped) folder", Pin to Start pins to NeoDesk's dock …). A
   feature is dropped only when it has no possible meaning on Linux, with the reason given.
3. **It looks like Explorer.** Files' Windows 11 look and layout, as faithfully as possible; not restyled as
   NeoDesk.
4. **It is the system's file manager.** Thunar is removed entirely. Files opens every folder, answers "show in
   folder" (`org.freedesktop.FileManager1`), is the system Open/Save dialog (as Explorer is on Windows), searches
   NeoDesk's file index (the same index the launcher uses), and shares thumbnails and the trash with the rest of
   the desktop.

Owner decisions so far (kept):

- 2026-11-23: a native port inside NeoDesk; the goal above.
- 2026-11-23: **no git integration** (listed as dropped, with no mapping, phase or question; libgit2 is not used).
- 2026-11-23: dropped WIN-07 (splash screen), WIN-09 (keep running in the background / tray icon / start at login)
  and WIN-13 (F1 help); kept WIN-14 (jump list), emulated on the dock.
- 2026-11-23: "pin to start = pin to dock" (OPS-36): Windows' Start and taskbar concepts map to NeoDesk's dock,
  launcher and All applications wherever there is a natural match.
- 2026-11-23: "pin to favorites as well": pinning to the sidebar's favourites (Quick access) stays a core feature
  next to Pin to dock, both in the context menu, as on Windows.

Everything else that needs the owner is in [Decisions needed](#decisions-needed) (Q1 to Q28).

## Contents

1. [Reference source](#reference-source)
2. [How to read the inventory](#how-to-read-the-inventory)
3. [Inventory and mapping](#inventory-and-mapping), grouped by area
4. [Keyboard shortcuts](#keyboard-shortcuts)
5. [Windows concepts and their NeoDesk counterparts](#windows-concepts-and-their-neodesk-counterparts)
6. [Back-end map](#back-end-map)
7. [Decisions needed](#decisions-needed)
8. [What is still dropped, and why](#what-is-still-dropped-and-why)
9. [Look and verification](#look-and-verification)
10. [Licensing and attribution](#licensing-and-attribution)
11. [Architecture and crate layout](#architecture-and-crate-layout)
12. [Phases](#phases), including Thunar's removal
13. [Optional extras: the pruning checklist](#optional-extras-the-pruning-checklist)

## Reference source

- Repository `https://github.com/files-community/Files`, commit `802ee6831f6882880c5d0613ddab67bd17d3965f`
  (2026-11-23; package version 4.3.3.0). Paths below are relative to that commit's `src/`; `App/` means
  `Files.App/`, `Controls/` means `Files.App.Controls/`, `Server/` means `Files.App.Server/`.
- Size: 1 205 C# files (about 147 500 lines), 94 XAML files (about 30 200 lines), 1 530 English strings in
  `App/Strings/en-US/Resources.resw`, 199 commands generated from `App/Actions/`. Much of the C# is Windows
  interop (Win32, COM, the Shell, an out-of-process WinRT server) that is re-implemented on Linux, not translated.
- The reference copy is not kept in the repository or on disk. Each phase fetches the pinned commit, read-only:

  ```sh
  mkdir -p ~/.cache/neodesk-tests/files-src
  curl -sL https://codeload.github.com/files-community/Files/tar.gz/802ee6831f6882880c5d0613ddab67bd17d3965f \
    | tar -xz -C ~/.cache/neodesk-tests/files-src --strip-components=1
  ```

  Moving the pin to a newer Files commit is deliberate: diff the commits, update this inventory, port the changes.

## How to read the inventory

- **ID**: area prefix and number; stable (a dropped item keeps its id).
- **What it is**: one plain-English line.
- **Tier**: **Core** (the file manager does not work without it, or the owner made it core; Phase 1) or
  **Optional** (an extra that can be cut on its own; all optional rows are in the
  [pruning checklist](#optional-extras-the-pruning-checklist)).
- **Files source**: where it lives in Files.
- **On Linux / in NeoDesk**: what the port does.
- **Class**:
  - **Direct**: the same behaviour exists natively.
  - **Adapted**: Linux has an equivalent that behaves slightly differently; the row says how.
  - **Emulated**: Windows-only in Files; given its closest real Linux meaning so it behaves as a Windows user
    expects. The row says what it becomes.
  - **No meaning**: no possible meaning on Linux; dropped, with the reason
    ([list](#what-is-still-dropped-and-why)).
  - **Dropped (owner)** / **Dropped (brief)**: removed by an owner decision or by a rule of `PROJECT_BRIEF.md`.

## Inventory and mapping

### 1. Window and app lifetime (WIN)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| WIN-01 | The main window, with tabs drawn in the title bar and empty title-bar space for dragging the window | Core | `App/MainWindow.xaml(.cs)`, `App/Views/MainPage.xaml` | GTK 4 client-side title bar: the tab strip inside a `GtkWindowHandle` | Direct |
| WIN-02 | Minimise, maximise and close buttons, drawn the Windows 11 way | Core | `App/MainWindow.xaml.cs` | Close and maximise work under Hyprland; minimise moves the window to a hidden special workspace and the dock or the switcher brings it back (→ Q17) | Emulated |
| WIN-03 | Only one Files runs; opening a folder from elsewhere adds a tab to the open window (setting) | Core | `App/Program.cs`, `GeneralSettingsService.OpenTabInExistingInstance` | `GtkApplication` single instance over D-Bus | Direct |
| WIN-04 | New window (Ctrl+N) | Core | `Actions/Navigation/NewWindowAction.cs` | Same | Direct |
| WIN-05 | Full screen (F11) | Optional | `Actions/Global/ToggleFullScreenAction.cs` | `gtk_window_fullscreen` | Direct |
| WIN-06 | Compact overlay: a small window that stays on top (Ctrl+Alt+Up / Ctrl+Alt+Down / F12) | Optional | `Actions/Global/{Enter,Exit,Toggle}CompactOverlayAction.cs` | Float, pin and resize the window through `neodesk-services::compositor` | Adapted |
| WIN-07 | Splash screen while starting | — | `App/Views/SplashScreenPage.xaml` | Dropped by the owner (2026-11-23) | Dropped (owner) |
| WIN-08 | Reopens last session's tabs, and recovers tabs after a crash | Core | `GeneralSettingsService.{ContinueLastSessionOnStartUp,LastSessionTabList,LastCrashedTabList}` | Same, under `$XDG_STATE_HOME/neodesk/files/` | Direct |
| WIN-09 | Keep running after the last window closes; tray icon; "still running" notification; start at login | — | `GeneralSettingsService.{CloseToBackground,ShowSystemTrayIcon}`, `Server/Tray/` | Dropped by the owner (2026-11-23). The process itself stays part of the desktop, as `explorer.exe` does on Windows (→ Q18) | Dropped (owner) |
| WIN-10 | The system's file manager: every folder opens in Files | Core | `App/Views/Settings/AdvancedPage.xaml`, `Files.App.Launcher/` | `inode/directory` default, `org.freedesktop.FileManager1` (ShowFolders, ShowItems, ShowItemProperties), Super+F and Super+E (Windows' key), set by `neodesk migrate --files`; Thunar removed (Phase 1) | Adapted |
| WIN-11 | The Open and Save dialog of every other app (on Windows, Explorer *is* the file dialog) | Core | `Files.App.OpenDialog/`, `Files.App.SaveDialog/` | An `xdg-desktop-portal` FileChooser back end (`org.freedesktop.impl.portal.FileChooser`) drawn by Files; apps that do not use the portal are pointed at it (→ Q21) | Adapted |
| WIN-12 | Log file and commands to open it (Ctrl+. / Ctrl+Shift+.) | Optional | `Actions/Open/OpenLogFile{,Location}Action.cs` | Log under `$XDG_STATE_HOME/neodesk/files/` and in the journal | Adapted |
| WIN-13 | Help (F1) opens Files' online documentation | — | `Actions/Global/OpenHelpAction.cs` | Dropped by the owner (2026-11-23) | Dropped (owner) |
| WIN-14 | Jump list: recent and pinned folders on the taskbar icon's menu | Optional | `Server/Catalogs/JumpListCatalog.cs`, `Server/Services/JumpListService.cs` | The Files icon on the dock gets a right-click menu with pinned and recent folders, "New window" and "Unpin from dock" (→ Q16) | Emulated |

### 2. Tabs (TAB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TAB-01 | Tab strip: icon, name and close button per tab; a + button | Core | `App/UserControls/TabBar/TabBar.xaml`, `App/Styles/TabBarStyles.xaml` | Translated | Direct |
| TAB-02 | New tab (Ctrl+T), close tab (Ctrl+W, Ctrl+F4, middle click) | Core | `Actions/Navigation/{NewTab,CloseSelectedTab}Action.cs` | Same | Direct |
| TAB-03 | Next/previous tab (Ctrl+Tab, Ctrl+Shift+Tab); Ctrl+1…9 | Core | `{Next,Previous}TabAction.cs`, `App/ViewModels/MainPageViewModel.cs` | Same | Direct |
| TAB-04 | Reopen closed tab (Ctrl+Shift+T) | Core | `ReopenClosedTabAction.cs` | Same | Direct |
| TAB-05 | Duplicate tab (Ctrl+Shift+K) | Optional | `DuplicateSelectedTabAction.cs` | Same | Direct |
| TAB-06 | Tab menu: close others / to the left / to the right, move to new window | Optional | `TabBar.xaml`, `Close*SelectedAction.cs` | Same | Direct |
| TAB-07 | Close all tabs (Ctrl+Shift+W) | Optional | `CloseAllTabsAction.cs` | Same | Direct |
| TAB-08 | Drag tabs to reorder; tear a tab off into a new window; drop it on another window | Optional | `TabBar.xaml.cs` | GTK 4 drag and drop; all windows share one process | Adapted |
| TAB-09 | Hold dragged files over a tab to switch to it | Optional | `TabBar.xaml.cs` | Drop target with a hover timer | Direct |
| TAB-10 | Tab actions "…" menu (new window, compact overlay, split pane, arrange panes, close pane) | Optional | `TabBar.xaml`, `AppearanceSettingsService.ShowTabActions` | Same | Direct |
| TAB-11 | Scroll over the tabs to switch; "reverse direction" setting | Optional | `GeneralSettingsService.ReverseTabScrollDirection` | Same | Direct |

### 3. Navigation bar and Omnibar (NAV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| NAV-01 | Back and Forward, with the history list on right-click | Core | `App/UserControls/NavigationToolbar.xaml`, `Navigate{Back,Forward}Action.cs` | Same | Direct |
| NAV-02 | Up (Alt+Up) and Refresh (F5, Ctrl+R) | Core | `NavigateUpAction.cs`, `RefreshItemsAction.cs` | Same | Direct |
| NAV-03 | Mouse back/forward buttons and Backspace | Core | same | GTK buttons 8/9 | Direct |
| NAV-04 | Address bar as clickable steps (breadcrumbs), a chevron per step listing subfolders, "…" for long paths | Core | `Controls/BreadcrumbBar/`, `Controls/Omnibar/` | Translated | Direct |
| NAV-05 | Click the bar or Ctrl+L / Alt+D to type a path, with folder suggestions and history | Core | `EditPathAction.cs`, `App/ViewModels/UserControls/NavigationToolbarViewModel.cs` | Same; Linux paths and URIs (`~`, `smb://`, `sftp://`, `ftp://`, `trash:///`) | Adapted |
| NAV-06 | Folder aliases ("downloads" goes to the folder) and special pages (Home, Settings) | Optional | `GoToFolderAliasAction.cs` | Same; default aliases from the XDG user folders | Direct |
| NAV-07 | Command palette (Ctrl+Shift+P) | Optional | `OpenCommandPaletteAction.cs` | Same | Direct |
| NAV-08 | Search in the address bar (see SRCH) | Core | Omnibar search mode | See SRCH | Direct |
| NAV-09 | Status center button with a progress ring (see STAT) | Core | `NavigationToolbar.xaml` | See STAT | Direct |
| NAV-10 | Shelf button in the address bar (setting) | Optional | `AppearanceSettingsService.ShowShelfPaneToggleButton` | Same | Direct |
| NAV-11 | "Update Files" button | — | `App/Services/App/AppUpdate*Service.cs` | Updates come from the package manager; the brief allows no update checks | Dropped (brief) |
| NAV-12 | Show-sidebar button when the sidebar is collapsed | Core | `NavigationToolbar.xaml` | Same | Direct |
| NAV-13 | Drive letters: drives shown as "Local Disk (C:)", "USB (E:)"; `C:\…` and `\\server\share` accepted in the address bar | Core | `NavigationToolbarViewModel.cs`, drive items | The system drive is C:, other drives get D:, E: … in order of first sight, remembered by filesystem UUID; typed letters and `\\server\share` (→ `smb://`) are understood; Linux paths stay real (→ Q13) | Emulated |

### 4. Command toolbar (TB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TB-01 | "New" menu: folder, file types (Text Document, Compressed (zipped) Folder, …), shortcut (Ctrl+Shift+I) | Core | `AddItemAction.cs`, `App/Dialogs/AddItemDialog.xaml`, `Server/Caching/ShellNewRegistryMonitor.cs` | Windows' "ShellNew" list becomes built-in Text Document and Compressed (zipped) Folder plus everything in `~/Templates` (the XDG templates folder) | Emulated |
| TB-02 | Cut, Copy, Paste, Rename, Share, Delete, Properties buttons | Core | `App/UserControls/Toolbar.xaml`, `App/Data/Items/ToolbarSections.cs` | Same (Share: OPS-34) | Direct |
| TB-03 | Buttons for the selection type: extract (archives), rotate and set as background (pictures), play all (media), install (fonts, certificates), run (scripts), empty/restore (Recycle Bin) | Optional | `ToolbarSections.cs` | Same contexts; "PowerShell files" become scripts (`.sh`, and `.ps1` if PowerShell is installed); "driver files" have no context (OPS-30) | Emulated |
| TB-04 | Sort menu (by, direction, folders first / files first / mixed) | Core | `Toolbar.xaml`, `Actions/Display/Sort*.cs` | Same | Direct |
| TB-05 | Group menu | Optional | `GroupAction.cs` | Same | Direct |
| TB-06 | Layout menu with a size slider | Core | `LayoutAction.cs` | Same | Direct |
| TB-07 | Selection menu (select all, invert, clear) | Core | `Actions/Content/Selection/` | Same | Direct |
| TB-08 | Filter button | Optional | `ToggleFilterHeaderAction.cs` | Same | Direct |
| TB-09 | Details/preview pane button | Optional | `ToggleInfoPaneAction.cs` | Same | Direct |
| TB-10 | Customise the toolbar per selection type; icons only or with labels | Optional | `App/Views/Settings/ToolbarCustomizationPage.xaml`, `CustomizeToolbarAction.cs` | Same | Direct |
| TB-11 | Hide/show the toolbar (Ctrl+Shift+B) | Optional | `ToggleToolbarAction.cs` | Same | Direct |
| TB-12 | Alt shows key tips on toolbar and address-bar buttons | Optional | `AccessKey` in `Toolbar.xaml`, `NavigationToolbar.xaml` | Files' key-tip overlay drawn by the port (GTK has mnemonics, not key tips) | Adapted |

### 5. Sidebar (SB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SB-01 | Sidebar with sections; resizable 180–500 px; Ctrl+B hides it | Core | `Controls/Sidebar/`, `App/ViewModels/UserControls/SidebarViewModel.cs` | Translated | Direct |
| SB-02 | Icons-only or pop-over sidebar when the window is narrow | Core | `Controls/Sidebar/SidebarDisplayMode.cs` | Same breakpoints | Direct |
| SB-03 | "Home" at the top | Core | `SidebarViewModel.cs` | Same | Direct |
| SB-04 | Pinned folders (Quick access): "Pin to Sidebar" / "Unpin", drag to reorder | Core | `App/Utils/Global/QuickAccessManager.cs`, `Actions/Sidebar/{Pin,Unpin}FolderToSidebarAction.cs`, `Server/Services/PinnedFoldersService.cs` | GTK bookmarks (`$XDG_CONFIG_HOME/gtk-3.0/bookmarks`), so other apps' dialogs show them too, as Quick access shows in Windows' dialogs (→ Q9) | Adapted |
| SB-17 | Pinned files (Favorites): "Add to Favorites" / "Remove from Favorites" on files, shown after the pinned folders | Core | not in Files (Files pins folders only; Windows 11 Explorer has Favorites) | Files' own list `$XDG_DATA_HOME/neodesk/files/favorites` (one URI per line) (→ Q9) | Emulated |
| SB-05 | Recycle Bin pinned on first run | Core | `QuickAccessManager.cs` (`IsFirstRun`) | The shared trash, shown as "Recycle Bin" | Adapted |
| SB-06 | Libraries section: Documents, Music, Pictures, Videos, and your own; create and restore libraries | Optional | `SidebarViewModel.cs`, `App/Utils/Library/LibraryManager.cs` | Virtual folders over several folders (TOML files in `$XDG_DATA_HOME/neodesk/files/libraries/`), defaults built on the XDG user folders; a library shows its folders' items together and saves into its default folder | Emulated |
| SB-07 | Drives section: disks, USB sticks, phones, cameras and network drives with eject (Explorer's "This PC") | Core | `Server/Catalogs/DriveCatalog.cs`, `Server/Services/DriveService.cs` | GIO volume monitor (udisks2, plus GVfs MTP/PTP for phones and cameras: → Q14), with drive letters (NAV-13) | Adapted |
| SB-08 | Cloud drives section | Optional | `SidebarViewModel.cs` | See CLOUD | Emulated |
| SB-09 | Network section | Optional | `SidebarViewModel.cs` | See NET | Adapted |
| SB-10 | WSL section | — | `SidebarViewModel.cs`, `App/Utils/Global/WSLDistroManager.cs` | WSL shows Linux systems installed inside Windows; here the system itself is Linux | No meaning |
| SB-11 | Tags section | Optional | `SidebarViewModel.cs` | See TAG | Adapted |
| SB-12 | Hide a section from its menu; sections remember expanded/collapsed | Core | `GeneralSettingsService.{Show,Is…Expanded}*Section` | Same | Direct |
| SB-13 | Item menus: open in new tab/window/pane, copy, pin/unpin, pin to dock, properties, eject, open in terminal, format, cleanup, manage tags, empty/restore Recycle Bin | Core | `SidebarViewModel.cs`, `Actions/*FromSidebar*` | Same, each entry per its OPS row | Adapted |
| SB-14 | Drop files on sidebar items to move/copy/link; drop a folder on Pinned to pin it | Optional | `SidebarViewModel.cs` | GTK drop targets | Direct |
| SB-15 | Settings button at the bottom | Core | `App/Views/MainPage.xaml` | Same | Direct |
| SB-16 | Middle click / Ctrl+click opens in a new tab | Core | `SidebarViewModel.cs` | Same | Direct |

### 6. Home page (HOME)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| HOME-01 | Home made of widgets, each shown/hidden and folded | Core | `App/Views/HomePage.xaml`, `Show*Widget` | Same | Direct |
| HOME-02 | Quick access widget: pinned folders as cards | Core | `QuickAccessWidget.xaml` | Same data as SB-04 | Adapted |
| HOME-03 | Drives widget: each drive with a capacity bar, red above 90 % | Core | `DrivesWidget.xaml` | GIO filesystem info; drive letters (NAV-13) | Direct |
| HOME-04 | Network locations widget with "Map network drive" | Optional | `NetworkLocationsWidget.xaml` | See NET-02, NET-03 | Emulated |
| HOME-05 | Tags widget | Optional | `FileTagsWidget.xaml` | See TAG | Adapted |
| HOME-06 | Recent files widget (remove one, clear all) | Optional | `RecentFilesWidget.xaml` | GTK recent files (`recently-used.xbel`), shared with every GTK app, as Windows' Recent is shared | Adapted |
| HOME-07 | Widget card menus (open in tab/window/pane, pin, pin to dock, properties, eject, open file location) | Core | `App/ViewModels/UserControls/Widgets/*.cs` | Same | Adapted |
| HOME-08 | Favorites widget: pinned files (as Windows 11 Home shows them) | Core | not in Files | Same data as SB-17 | Emulated |

### 7. Layouts (VIEW)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| VIEW-01 | Details layout with column headers | Core | `App/Views/Layouts/DetailsLayoutPage.xaml`, `DetailsLayoutRowPanel.cs` | `GtkColumnView` styled from the XAML | Direct |
| VIEW-02 | Details sizes: compact, small, medium, large, extra large (icons 16/16/20/24/32 px) | Core | `App/Helpers/Layout/LayoutSizeKindHelper.cs` | Same | Direct |
| VIEW-03 | List layout, five sizes | Optional | `GridLayoutPage.xaml` | `GtkGridView` | Direct |
| VIEW-04 | Cards layout, four sizes | Optional | `GridLayoutPage.xaml` | `GtkGridView` | Direct |
| VIEW-05 | Grid layout (icons), twelve sizes | Core | `GridLayoutPage.xaml`, `Controls/AdaptiveGridView/` | `GtkGridView` | Direct |
| VIEW-06 | Columns layout (each folder opens in a new column) | Optional | `ColumnsLayoutPage.xaml`, `ColumnLayoutPage.xaml`, `Controls/BladeView/` | A row of `GtkListView`s | Direct |
| VIEW-07 | Adaptive layout: grid for folders mostly pictures/videos (over 60 % of the first 200), details otherwise; honours a folder's `desktop.ini` view hint | Optional | `App/Helpers/Layout/AdaptiveLayoutHelpers.cs` | Same rule; `desktop.ini` honoured where present (Windows drives) | Direct |
| VIEW-08 | Ctrl+Shift+1…6 switch layouts; Ctrl+plus/minus and Ctrl+wheel resize | Core | `LayoutAction.cs` | Same | Direct |
| VIEW-09 | Layout, sort and grouping per folder, or one for all (setting) | Core | `LayoutPreferencesManager.cs` | SQLite under `$XDG_STATE_HOME/neodesk/files/` | Adapted |
| VIEW-10 | "Gallery" layout | — | not present | Files has no gallery at the pinned commit (Tiles became Cards); nothing to port | — |
| VIEW-11 | Messages for an empty folder, no results, an unreachable location | Core | `FolderEmptyIndicator.xaml`, `LocationUnavailableIndicator.xaml` | Same | Direct |
| VIEW-12 | Thumbnails for pictures, videos, documents (setting) | Core | `StorageCacheService.cs`, `IconCacheService.cs` | The shared freedesktop thumbnail cache (`~/.cache/thumbnails`) and thumbnailers (glycin, Papers; video needs `ffmpegthumbnailer`: → Q14) | Adapted |
| VIEW-13 | Tick boxes on items (setting) | Optional | `ShowCheckboxesWhenSelectingItems` | Same | Direct |
| VIEW-14 | Hidden items drawn faded (40 %) | Core | `Constants.UI.DimItemOpacity` | Same | Direct |
| VIEW-15 | Cloud sync status icons on items (synced, syncing, online only) | Optional | `App/Utils/Cloud/CloudDriveSyncStatus*.cs` | From sync apps that publish it: Nextcloud and ownCloud (their local socket, as their Dolphin/Nautilus plug-ins use) and Dropbox (its command socket); none for others (→ Q14) | Emulated |
| VIEW-16 | Type a name to jump to it | Core | `BaseLayoutPage.cs` | Same | Direct |
| VIEW-17 | Keyboard/mouse selection, ranges, Ctrl+Space, rubber band | Core | `BaseGroupableLayoutPage.cs` | Same | Direct |
| VIEW-18 | Rename in place (F2 or click), with the extension-change warning | Core | `RenameAction.cs` | Same | Direct |
| VIEW-19 | One or two clicks to open (files, folders; mouse, touch) | Core | `SingleClickOpenMode` settings | GTK tells pointer types apart | Direct |
| VIEW-20 | Select on hover | Optional | `SelectFilesOnHover` | Same | Direct |
| VIEW-21 | Double-click empty space goes up | Optional | `DoubleClickToGoUp` | Same | Direct |
| VIEW-22 | Going up selects the folder you came from | Core | `ScrollToPreviousFolderWhenNavigatingUp` | Same | Direct |
| VIEW-23 | Smooth scrolling (setting) | Optional | `EnableSmoothScrolling` | GTK kinetic scrolling | Adapted |
| VIEW-24 | Middle click opens a folder in a new tab; middle-drag scrolls | Optional | `ScrollViewerMiddleClickExtensions.cs` | Same | Direct |
| VIEW-25 | Shortcut arrows on link icons | Core | Windows shell overlay | Symlinks and shortcut launchers (OPS-08) get the arrow overlay | Emulated |

### 8. Details columns (COL)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| COL-01 | Name, Date modified, Type, Size | Core | `DetailsLayoutPage.xaml` | GIO file info | Direct |
| COL-02 | Date created and Tags columns | Optional | same | `statx` birth time; TAG | Direct |
| COL-03 | Show/hide, resize, reorder columns; "Size all columns to fit"; "Set as default" | Core | `AutoFitColumnsAction.cs`, `DataGridHeader.xaml` | Same | Direct |
| COL-04 | Recycle Bin columns: Original location, Date deleted | Core | same | `trash::orig-path`, `trash::deletion-date` | Direct |
| COL-05 | Search results: Path column | Core | same | Same | Direct |
| COL-06 | Sync status column | Optional | same | As VIEW-15 | Emulated |
| COL-07 | "More columns" from file properties (dimensions, duration, artist, camera …) | Optional | `App/Utils/Shell/ShellFolderColumns.cs`, `ShellPropertyCatalog.cs` | The properties Linux can read (GStreamer discoverer for media, EXIF for pictures, audio tags, PDF info) under Windows' column names | Emulated |
| COL-08 | Auto-size columns setting | Optional | `AutoSizeColumnsInDetailsLayout` | Same | Direct |
| COL-09 | Git columns | — | `LayoutSettingsService.Git*` | Dropped by the owner | Dropped (owner) |

### 9. Sorting and grouping (SORT)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SORT-01 | Sort by name, modified, size, type, with natural number order | Core | `SortingHelper.cs`, `App/Helpers/NaturalStringComparer.cs` | Translated | Direct |
| SORT-02 | Sort by created, tag, original folder, date deleted, path, property | Optional | `SortOption` | Same | Direct |
| SORT-03 | Folders first / files first / mixed | Core | `Sort{Folders,Files}First*.cs` | Same | Direct |
| SORT-04 | Group by name, dates (year/month/day), size, type, tag, original folder, date deleted, folder path, property | Optional | `GroupingHelper.cs`, `GroupAction.cs` | Translated | Direct |
| SORT-05 | Defaults from Settings › Layout | Core | `LayoutSettingsService.Default*` | Same | Direct |

### 10. Panes (PANE)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| PANE-01 | Dual pane, side by side or stacked (Alt+Shift+V/H, Ctrl+Shift+S), from 750 px wide | Optional | `App/Views/ShellPanesPage.xaml(.cs)` | `GtkPaned` | Direct |
| PANE-02 | Arrange panes; close pane (Ctrl+Alt+W); other pane (Ctrl+Shift+Right) | Optional | `ArrangePanes*`, `CloseActivePane`, `FocusOtherPane` | Same | Direct |
| PANE-03 | Open in other pane / new pane; current folder in other pane | Optional | `OpenIn{Other,New}Pane/` | Same | Direct |
| PANE-04 | Settings: dual pane in new tabs; split direction | Optional | `AlwaysOpenDualPaneInNewTab`, `ShellPaneArrangementOption` | Same | Direct |

### 11. Details and preview pane (INFO, PREV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| INFO-01 | Right or bottom pane with Details and Preview tabs (Ctrl+Alt+I) | Optional | `App/UserControls/Pane/InfoPane.xaml` | Same | Direct |
| INFO-02 | Details tab: thumbnail, name, type, size, dates, properties, tags, drive space, Properties button | Optional | `InfoPaneViewModel.cs`, `PreviewPanePropertiesInformation.json` | GIO plus COL-07's properties; a download's origin address (browsers record it) shown | Adapted |
| PREV-01 | Pictures | Optional | `ImagePreview.xaml` | glycin / `GdkTexture` | Direct |
| PREV-02 | Video and audio with controls; volume remembered | Optional | `MediaPreview.xaml` | `GtkMediaFile` (GStreamer) | Direct |
| PREV-03 | Text (first 10 000 characters; files ≤ 500 KB tried as text) | Optional | `TextPreview.xaml` | Same | Direct |
| PREV-04 | Code with syntax colours | Optional | `CodePreview.xaml` | GtkSourceView 5 (installed) | Adapted |
| PREV-05 | Markdown | Optional | `MarkdownPreview.xaml` | Markdown rendered into a GTK text view | Adapted |
| PREV-06 | PDF (first 10 pages) | Optional | `PDFPreview.xaml` | poppler-glib (installed) | Direct |
| PREV-07 | HTML in a web view | Optional | `HtmlPreview.xaml` | WebKitGTK 6 (139 MiB, not installed) (→ Q19) | Adapted |
| PREV-08 | Rich text (RTF) | Optional | `RichTextPreview.xaml` | An RTF reader rendering bold/italic/size/colour into a text view | Emulated |
| PREV-09 | Folder preview | Optional | `FolderPreview.xaml` | Same | Direct |
| PREV-10 | Previews from installed preview handlers (Office documents and others) | Optional | `ShellPreview.xaml`, `App/Utils/Shell/PreviewHandler.cs` | The freedesktop thumbnailers play the preview handlers' role: the largest thumbnail is shown; Office files need a thumbnailer (→ Q19) | Emulated |
| PREV-11 | "Download to preview" for online-only cloud files | Optional | `InfoPane.xaml` | Asks the sync app to make the file available (Nextcloud/ownCloud virtual files) where VIEW-15 applies | Emulated |
| PREV-12 | Space opens quick look (QuickLook / PowerToys Peek / Seer on Windows) | Optional | `LaunchPreviewPopupAction.cs`, `App/Services/PreviewPopupProviders/` | A quick-look window built from PREV-01…10; pictures through NeoDesk's viewer | Emulated |

### 12. Shelf (SHELF)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SHELF-01 | Collect files from several folders by dropping them on the Shelf; copy, cut, delete or clear them | Optional | `ShelfPane.xaml`, `Actions/Shelf/` | Same | Direct |

### 13. Status bar and status center (STAT)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| STAT-01 | Item count (total or files/folders) and selection count and size | Core | `StatusBar.xaml` | Same | Direct |
| STAT-02 | Zip name-encoding picker | Optional | `StatusBar.xaml` | Same (ARC) | Direct |
| STAT-03 | Git branch, pull, push, sync | — | `StatusBar.xaml` | Dropped by the owner | Dropped (owner) |
| STAT-04 | Status center: jobs with progress, speed graph, cancel, clear completed; badge; always or only while jobs run | Core | `StatusCenter.xaml`, `App/Utils/StatusCenter/` | Same, fed by the operations engine | Direct |
| STAT-05 | First-time status-center tip | Optional | `ShowStatusCenterTeachingTip` | Same | Direct |

### 14. File operations (OPS)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| OPS-01 | Cut, copy, paste; paste into the selected folder (Ctrl+Shift+V) | Core | `Actions/FileSystem/Transfer/`, `PasteItem*Action.cs` | GTK clipboard with `text/uri-list` and `x-special/gnome-copied-files`, so every other app understands it | Adapted |
| OPS-02 | Copy/move with progress and cancel; on a name clash: new name, replace, skip, apply to all | Core | `FilesystemOperations.cs`, `FilesystemHelpers.cs`, `FilesystemOperationDialog.xaml` | GIO per-file copy with progress; our own tree walk; the dialog translated | Adapted |
| OPS-03 | Default name-clash answer (setting) | Optional | `ConflictsResolveOption` | Same | Direct |
| OPS-04 | Delete to the Recycle Bin; Shift+Delete for good; confirmation policy | Core | `Delete*.cs`, `DeleteConfirmationPolicy` | The shared freedesktop trash through GIO | Adapted |
| OPS-05 | Undo/redo file operations (Ctrl+Z, Ctrl+Y) | Core | `App/Utils/Storage/History/` | Translated | Direct |
| OPS-06 | New folder (Ctrl+Shift+N), new file | Core | `Create{Folder,File}Action.cs` | Same | Direct |
| OPS-07 | New folder from selection | Optional | `CreateFolderWithSelectionAction.cs` | Same | Direct |
| OPS-08 | Shortcuts: create, paste as shortcut, "new shortcut" dialog, "X - Shortcut" names | Optional | `CreateShortcut*Action.cs`, `PasteItemAsShortcutAction.cs`, `CreateShortcutDialog.xaml` | A shortcut to a file or folder is a symbolic link; to a program (with arguments and start folder) a launcher `.desktop` file; to a web address a `.desktop` link; Windows `.lnk` files on Windows drives are followed (→ Q15) | Emulated |
| OPS-09 | Copy path, with or without quotes (Ctrl+Shift+C, Ctrl+Alt+C) | Core | `Copy*PathAction.cs` | Same | Direct |
| OPS-10 | Flatten folder | Optional | `FlattenFolderAction.cs` | Same | Direct |
| OPS-11 | Bulk rename | Optional | `BulkRenameDialog.xaml` | Same | Direct |
| OPS-12 | Names checked before renaming or creating | Core | `FilesystemHelpers.cs` | Linux forbids `/` and NUL; Windows' rules kept on FAT/exFAT/NTFS drives | Adapted |
| OPS-13 | "You need administrator permission" when an operation needs it, then continue elevated | Optional | `ElevateConfirmDialog.xaml` | The same dialog, then the operation continues through GVfs `admin://` (polkit asks for the password) | Emulated |
| OPS-14 | "File too large for the destination" (FAT32) | Core | `FileTooLargeDialog.xaml` | Same | Direct |
| OPS-15 | Folder sizes (setting) | Optional | `CalculateFolderSizes`, `FileSizeCalculator.cs` | Same | Direct |
| OPS-16 | Drag and drop everywhere; Shift moves, Ctrl copies, Alt links; hover 1.3 s opens a folder | Core | `BaseLayoutPage.cs` | GTK 4 drag and drop (`text/uri-list`) | Adapted |
| OPS-17 | Alternate data streams: show them, create one | Optional | `CreateAlternateDataStreamAction.cs`, `AreAlternateStreamsVisible` | Their Linux meaning is extended attributes (named data attached to a file): shown as `file:name` entries, created as `user.` attributes (NeoDesk's own attributes hidden) | Emulated |
| OPS-18 | Open (Enter, double click) with the default app; programs run | Core | `OpenItemAction.cs` | GIO default app, launched in a systemd scope (`neodesk-core::launching`) | Adapted |
| OPS-19 | "Open with" list and "Choose another app" | Core | `App/Utils/Shell/OpenWithMenu.cs` | Desktop entries (`neodesk-core::desktop_entries`) in Files' picker; choosing "always" writes `mimeapps.list` | Adapted |
| OPS-20 | Open file location | Core | `OpenFileLocationAction.cs` | Same | Direct |
| OPS-21 | Open in new tab / new window (Ctrl+Alt+Enter) | Core | `OpenInNew{Tab,Window}/` | Same | Direct |
| OPS-22 | Open in Terminal here (Ctrl+`) | Core | `OpenTerminalAction.cs` | The default terminal (kitty) | Adapted |
| OPS-23 | Open in Terminal as administrator (Ctrl+Shift+`) | Optional | `OpenTerminalAsAdminAction.cs` | Kitty in this folder with a root shell (`sudo -s`, which asks for the password) | Emulated |
| OPS-24 | Edit in Notepad | Optional | `EditInNotepadAction.cs` | The default text editor | Adapted |
| OPS-25 | Open in code editor (Settings › Dev tools) | Optional | `OpenInIDEAction.cs` | Same; shown in every folder (the git-only option went with git) | Adapted |
| OPS-26 | Play all | Optional | `PlayAllAction.cs` | Same | Direct |
| OPS-27 | Rotate pictures left/right | Optional | `Actions/Content/ImageManipulation/` | Rewrites the file; JPEGs losslessly where possible | Adapted |
| OPS-28 | Set as desktop background / lock screen / slideshow / Files background | Optional | `Actions/Content/Background/` | NeoDesk `[wallpaper]` (`image`, `slideshow_folder`), hyprlock's background, Files' background setting | Adapted |
| OPS-29 | Install font (for me / for all users) | Optional | `InstallFontAction.cs` | `$XDG_DATA_HOME/fonts`, or `/usr/local/share/fonts` through `neodesk-helper` (polkit); then `fc-cache` | Emulated |
| OPS-30 | Install driver (`.inf`) | — | `InstallInfDriverAction.cs` | `.inf` files describe Windows drivers; Linux drivers come with the kernel and packages | No meaning |
| OPS-31 | Install certificate | Optional | `InstallCertificateAction.cs` | Adds the certificate to the system's trust store (`trust anchor`) through `neodesk-helper` (polkit), as Windows imports it into its store | Emulated |
| OPS-32 | Run as administrator; run as another user | Optional | `Actions/Content/Run/RunAs*.cs` | Polkit: programs and scripts run as root (or the chosen user) in a terminal after the password prompt; files open in their app through `admin://` ("open as administrator"). Graphical programs are not run as root (Wayland does not allow it safely) (→ Q20) | Emulated |
| OPS-33 | Run with PowerShell | Optional | `RunWithPowershellAction.cs` | "Run in Terminal": shell scripts run in kitty; `.ps1` with PowerShell if installed | Emulated |
| OPS-34 | Share (the Windows share sheet) | Optional | `ShareItemAction.cs` | A share flyout: send to nearby devices with LocalSend if installed (not installed now), and email with the default mail app (→ Q22) | Emulated |
| OPS-35 | Send to: Compressed (zipped) folder, Desktop (create shortcut), Documents, Mail recipient, removable drives, plus your own entries | Optional | `ContentPageContextFlyoutFactory.cs` (`SendTo`) | The same default entries, and a Send To folder (`$XDG_DATA_HOME/neodesk/files/SendTo`) for your own, as Windows' `shell:sendto` | Emulated |
| OPS-36 | Pin to Start / Unpin from Start (and Pin to taskbar) | Core | `Actions/Start/{PinToStart,UnpinFromStart}Action.cs` | "Pin to dock" / "Unpin from dock" for folders, files and apps, through the dock's pins (`dock/pins.py`, `crates/neodesk-shell/src/dock/pins.rs`), the same as Settings › Dock and All applications' Pin (→ Q16) | Emulated |
| OPS-37 | Classic Properties (Alt+Shift+Enter): Windows' tabbed property sheet | Optional | `OpenClassicPropertiesAction.cs` | A classic tabbed Properties window (General, Security, Details, and Shortcut/Customize where they apply) drawn like Windows' property sheet, over the same data as PROP | Emulated |
| OPS-38 | Format a drive | Optional | `FormatDrive*.cs` | Windows' Format dialog (capacity, file system: exFAT, FAT32, NTFS, ext4; allocation size, label, quick format) through udisks2 `Format` (polkit) | Emulated |
| OPS-39 | Storage Sense / Disk Cleanup | Optional | `OpenStorageSense*.cs`, drive "Clean up" | A Cleanup page: emptying the Recycle Bin, the thumbnail cache, temporary and cache files, old Downloads, the package cache (through `neodesk-helper`), each with its size | Emulated |
| OPS-40 | Turn on / manage BitLocker | — | `ContentPageContextFlyoutFactory.cs` | Turning encryption on in place has no safe Linux equivalent (LUKS encrypts by reformatting or by a risky offline re-encryption); unlocking encrypted drives stays (DRV-03) | No meaning |
| OPS-41 | Select all (Ctrl+A), invert, clear, toggle (Ctrl+Space) | Core | `Actions/Content/Selection/` | Same | Direct |
| OPS-42 | Pin to Sidebar / Unpin; Add to Favorites / Remove (files) | Core | `{Pin,Unpin}FolderToSidebarAction.cs` | SB-04, SB-17 | Adapted |

### 15. Context menus (CTX)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| CTX-01 | On empty space: Layout, Sort by, Group by, Refresh, New, Paste, Open in Terminal, Properties, Empty/restore Recycle Bin, close pane | Core | `App/Data/Factories/ContentPageContextFlyoutFactory.cs` | Same | Adapted |
| CTX-02 | On items: Open, Open with, Open file location, Open in new tab/window/pane, Set as, Rotate, Run as administrator, Cut, Copy, Paste, Paste as shortcut, Copy path, New folder with selection, Create shortcut, Rename, Share, Delete, Properties, Pin to Sidebar / Add to Favorites, Pin to dock, Edit tags, Compress, Extract, Flatten, Send to, Edit in text editor, Open in Terminal | Core | same | Each per its row | Adapted |
| CTX-03 | Entries added by other programs (shell extensions), and "Show more options" / Shift+right-click | Optional | `ShellContextFlyoutHelper.cs`, `App/Utils/Shell/ContextMenu.cs` | Linux's nearest form is the "service menu": `.desktop` files with a file-type filter and a command (KDE's format, `$XDG_DATA_HOME/kio/servicemenus`, `/usr/share/kio/servicemenus`); shown under "Show more options" as Windows 11 does | Emulated |
| CTX-04 | Settings to show/hide 14 entries | Optional | `GeneralSettingsService.Show*` | Same ("Pin to Start" becomes "Pin to dock") | Direct |

### 16. Search (SRCH)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SRCH-01 | Search box (Ctrl+F, F3) over this folder and its subfolders; results with a Path column, updating live; fast in indexed places through Windows Search | Core | `SearchAction.cs`, `App/Utils/Storage/Search/FolderSearch.cs` | NeoDesk's file index (`neodesk-indexer`, the launcher's index) answers for the indexed folders at once; outside them, and for hidden items, a live walk, as Windows does for non-indexed places | Adapted |
| SRCH-02 | Suggestions and earlier searches | Optional | `PreviousSearchQueriesList` | Same | Direct |
| SRCH-03 | Search filters (Windows' query syntax): `kind:`, `ext:`, `date:`, `datemodified:`, `size:` … | Optional | `FolderSearch.cs` (AQS) | A parser for the same syntax, answered by the index once it stores size, kind and dates (Phase 3) | Emulated |
| SRCH-04 | `tag:` searches with AND/OR/NOT | Optional | `TagTerm.cs`, `TagQueryExpression.cs` | Translated; answered by the index's tag table | Direct |
| SRCH-05 | Natural-language search ("pdfs from last month over 5 MB") with Windows' on-device AI | Optional | `NaturalLanguageSearch.cs` | A rule-based English reader for the same filters Files asks its model for (kinds, extensions, name words, modified/created periods and ranges, sizes), producing the same query; no AI model | Emulated |
| SRCH-06 | Filter box (Ctrl+Shift+F) | Optional | `ToggleFilterHeaderAction.cs` | Same | Direct |
| SRCH-07 | Search in Settings | Optional | `SettingsSearchIndexer.cs` | Same | Direct |
| SRCH-08 | File contents are searched (Windows Search indexes document text) | Optional | Windows Search | Full-text index of text, PDF and office documents inside `neodesk-indexer`, also used by the launcher (→ Q23) | Emulated |
| SRCH-09 | Which folders are indexed (Windows' Indexing Options) | Core | Windows Control Panel | NeoDesk's `indexed_folders` / `excluded_folders` (Settings › Search & privacy); one index for the whole system | Adapted |

### 17. Tags (TAG)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TAG-01 | Tags with name and colour (Home, Work, Photos, Important to start); manage in Settings › Tags | Optional | `FileTagsSettingsService.cs`, `TagsPage.xaml` | Same | Direct |
| TAG-02 | Add/remove tags on files | Optional | menus, `InfoPane.xaml`, `RemoveTagsAction.cs` | Same | Direct |
| TAG-03 | Stored on the file (an NTFS stream `files` with tag ids) plus a database by path and file id | Optional | `App/Utils/FileTags/FileTagsHelper.cs`, `FileTagsDatabase.cs`, `Server/Tags/TagCatalog.cs` | An extended attribute on the file (→ Q10) and a tag table in `neodesk-indexer` | Adapted |
| TAG-04 | Tags column; sort/group by tag | Optional | COL/SORT | Same | Direct |
| TAG-05 | Tags in sidebar and Home; a tag lists its files | Optional | `SidebarViewModel.cs`, `FileTagsWidget.xaml` | Answered by the index | Adapted |
| TAG-06 | Open all tagged items | Optional | `OpenAllTaggedActions.cs` | Same | Direct |
| TAG-07 | Tags in settings export/import | Optional | `FileTagsDatabase.{Import,Export}` | Same | Direct |

### 18. Archives (ARC)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| ARC-01 | Compress to .zip / .7z | Optional | `Actions/Content/Archives/Compress/` | libarchive (installed) | Adapted |
| ARC-02 | Create-archive dialog: name, format (zip, 7z, tar, gzip), level, split size, dictionary, word size, threads, password | Optional | `CreateArchiveDialog.xaml`, `StorageArchiveService.cs` | libarchive for name, formats, level, zip passwords; the rest need 7-Zip's engine (→ Q11) | Adapted |
| ARC-03 | Extract dialog (destination, password, encoding, open when done), Extract here, Extract here (smart), Extract to "name/" | Optional | `Actions/Content/Archives/Decompress/`, `DecompressArchiveDialog.xaml` | libarchive | Direct |
| ARC-04 | Open zip files like folders (as Explorer does) | Optional | `ZipStorageFolder.cs` | libarchive, as a virtual folder | Adapted |
| ARC-05 | Skipped-items dialog | Optional | `CompressSkippedItemsDialog.xaml` | Same | Direct |
| ARC-06 | Recent extraction places | Optional | `PreviousArchiveExtractionLocations` | Same | Direct |

### 19. Git (GIT): dropped by the owner

| ID | What it is | Files source | Class |
|---|---|---|---|
| GIT-01 | Git columns | `LayoutSettingsService.Git*` | Dropped (owner) |
| GIT-02 | Branch picker in the status bar | `StatusBar.xaml`, `AddBranchDialog.xaml` | Dropped (owner) |
| GIT-03 | Pull, push, sync, fetch | `Actions/Git/` | Dropped (owner) |
| GIT-04 | Init and clone | `Git{Init,Clone}Action.cs`, `CloneRepoDialog.xaml` | Dropped (owner) |
| GIT-05 | GitHub sign-in | `GitHubLoginDialog.xaml`, `DevToolsPage.xaml` | Dropped (owner) |
| GIT-06 | Open repository in code editor; git-only option | `OpenRepoInIDEAction.cs` | Dropped (owner) |
| GIT-07 | Git status-center jobs and icons | `App/Utils/Git/`, `Icons.Git.xaml` | Dropped (owner) |

### 20. Cloud drives (CLOUD)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| CLOUD-01 | Folders of 25 sync apps (OneDrive, Google Drive, Dropbox, iCloud, Box, MEGA, Nextcloud, pCloud, Proton Drive, Synology …) under "Cloud drives" | Optional | `App/Utils/Cloud/`, `Server/Cloud/*CloudDetector.cs` | The Linux clients' sync folders (Nextcloud, ownCloud, Dropbox, MEGA, pCloud, Synology Drive, Seafile …) from their config files; Google Drive and OneDrive through GNOME Online Accounts mounts or rclone mounts (→ Q14) | Emulated |
| CLOUD-02 | Sync status | Optional | `CloudDriveSyncStatus*.cs` | VIEW-15 | Emulated |

### 21. Network (NET)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| NET-01 | Network: computers and shares nearby | Optional | `SidebarViewModel.cs` | GVfs `network:///` with `gvfs-smb` and `gvfs-wsdd` (finds Windows PCs as Windows does) (→ Q14) | Adapted |
| NET-02 | Map network drive (with a drive letter) / Disconnect | Optional | widgets | Windows' Map Network Drive dialog: folder (`\\server\share` or a URI), drive letter (NAV-13), reconnect at sign-in, other credentials; mounted through GVfs | Emulated |
| NET-03 | Network locations | Optional | `NetworkLocationsWidget.xaml` | GTK bookmarks with remote addresses | Adapted |
| NET-04 | FTP/FTPS in the address bar with a login dialog (or anonymous) | Optional | `FtpHelpers.cs`, `FtpManager.cs`, `CredentialDialog.xaml` | GVfs `ftp`/`ftps` with Files' credential dialog | Adapted |
| NET-05 | Remembered passwords (Windows Credential Manager) | Optional | `App/Helpers/CredentialsHelpers.cs` | The keyring through libsecret | Adapted |
| NET-06 | SFTP, SMB, WebDAV | Optional | not in Files | GVfs; beyond Files (→ Q15) | Adapted |

### 22. Recycle Bin (TRASH)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TRASH-01 | Recycle Bin: deleted items with original location and date | Core | `RecycleBinCatalog.cs`, `RecycleBinService.cs` | The shared freedesktop trash (`trash:///`, home and each drive's `.Trash-UID`), named "Recycle Bin" | Adapted |
| TRASH-02 | Restore selected / restore all | Core | `Restore{,All}RecycleBinAction.cs` | Move back to `trash::orig-path`, with the clash dialog | Adapted |
| TRASH-03 | Empty, with confirmation | Core | `EmptyRecycleBinAction.cs` | GIO | Direct |
| TRASH-04 | Size and item count; sidebar menu | Optional | `RecycleBinInfo` | From the trash folders | Adapted |
| TRASH-05 | Updates when something is deleted elsewhere | Core | `RecycleBinCatalog.cs` | `GFileMonitor` on `trash:///` | Direct |
| TRASH-06 | Items that cannot go to the bin are offered permanent deletion | Core | `FilesystemOperations.cs` | GIO's "not supported" error | Adapted |
| TRASH-07 | Recycle Bin properties: maximum size per drive, "don't move files to the bin" | Optional | Windows Recycle Bin properties | A size limit enforced by Files when it deletes (oldest items removed first) and a per-drive "delete immediately" choice | Emulated |

### 23. Drives and devices (DRV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| DRV-01 | Eject / safely remove | Core | `DriveService.cs` | GIO eject/unmount (udisks2) | Adapted |
| DRV-02 | A plugged-in drive opens on click | Core | — | GIO mounts on demand (Windows mounts everything) | Adapted |
| DRV-03 | Encrypted drives ask for their password | Optional | BitLocker unlock | LUKS through GIO, in a Windows-styled dialog | Emulated |
| DRV-04 | Drives come and go live | Core | `DeviceRemovalMonitor.cs` | GIO volume monitor | Direct |
| DRV-05 | Phones and cameras appear as devices | Optional | Windows portable devices | GVfs MTP and PTP (`gvfs-mtp`, `gvfs-gphoto2`) (→ Q14) | Adapted |

### 24. Properties (PROP)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| PROP-01 | Properties window (Alt+Enter): page list, multiple items combined, Save/Cancel | Core | `App/Views/Properties/MainPropertiesPage.xaml` | Separate GTK window | Direct |
| PROP-02 | General: name, type, location, size, size on disk, contents, created/modified/accessed | Core | `GeneralPage.xaml` | GIO file info | Direct |
| PROP-03 | General: Read-only and Hidden attributes | Core | `GeneralPage.xaml` | Read-only = no write permission; Hidden = the folder's `.hidden` list (and the real attribute on NTFS/FAT drives) (→ Q12) | Emulated |
| PROP-04 | General for drives: used/free chart, capacity, file system, Clean up, Format | Core | `GeneralPage.xaml`, `DriveProperties.cs` | GIO; buttons per OPS-38, OPS-39 | Adapted |
| PROP-05 | General: "Unblock" a downloaded file | — | `GeneralPage.xaml` | Linux does not block downloaded files; the origin address browsers record is shown in Details instead | No meaning |
| PROP-06 | General: "Compress contents" | Optional | `GeneralPage.xaml` | Transparent compression where the filesystem has it (btrfs `chattr +c`, NTFS drives); hidden on ext4 (this machine's system drive) | Emulated |
| PROP-07 | Change/remove album cover | Optional | `GeneralPage.xaml` | An audio-tag library writes it | Adapted |
| PROP-08 | Shortcut page: target, arguments, start in, run, run as administrator, open file location | Optional | `ShortcutPage.xaml` | Edits the OPS-08 shortcut (link target, or launcher command, start folder, terminal/root) | Emulated |
| PROP-09 | Library page: folders, default save folder, add/remove | Optional | `LibraryPage.xaml` | Edits the SB-06 library | Emulated |
| PROP-10 | Details page: every property, editable; "Remove properties and personal information" | Optional | `DetailsPage.xaml`, `PropertiesInformation.json` | COL-07's properties; editing → Q24 | Emulated |
| PROP-11 | Security page and Advanced security: owner, users and groups, allow/deny, inheritance | Optional | `SecurityPage.xaml`, `SecurityAdvancedPage.xaml`, `WindowsSecurityService.cs` | Windows' pages over Linux permissions and ACLs: owner, group, "Everyone" (others) and named users/groups (POSIX ACLs), Full control/Modify/Read & execute/Read/Write mapped to rwx; inheritance = a folder's default ACL; changing the owner through `neodesk-helper`. Deny entries have no Linux form and are shown as unavailable | Emulated |
| PROP-12 | Customise: folder picture and folder icon | Optional | `CustomizationPage.xaml` | GVfs metadata (`metadata::custom-icon`); `desktop.ini` honoured on Windows drives | Adapted |
| PROP-13 | Compatibility page | — | `CompatibilityPage.xaml` | Compatibility modes make old Windows programs run on newer Windows; Linux programs have no such layer | No meaning |
| PROP-14 | Hashes page (CRC32, MD5, SHA1, SHA256, SHA384, SHA512; compare) | Optional | `HashesPage.xaml`, `HashesViewModel.cs` | Same | Direct |
| PROP-15 | Digital signatures page (Authenticode) | — | `SignaturesPage.xaml` | Authenticode signs Windows programs; Linux programs are not signed per file (pacman signs packages) | No meaning |

### 25. Settings (SET)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SET-00 | Settings in a tab: pages, search, Ctrl+, | Core | `App/Views/Settings/SettingsPage.xaml` | Same | Direct |
| SET-GEN-01 | Language | — | `GeneralPage.xaml` | English only (brief) | Dropped (brief) |
| SET-GEN-02 | Date format (Files', system, universal) | Core | `DateTimeFormat` | "System" = the locale | Adapted |
| SET-GEN-03 | Start-up: new tab, continue, or specific pages | Core | `OpenNewTabOnStartup` etc. | Same | Direct |
| SET-GEN-04 | Open folders as tabs in the existing window | Core | `OpenTabInExistingInstance` | Same | Direct |
| SET-GEN-05 | Switch to newly opened tabs | Optional | `AlwaysSwitchToNewlyOpenedTab` | Same | Direct |
| SET-GEN-06 | Home widgets to show | Core | `Show*Widget` | Same, plus Favorites | Direct |
| SET-GEN-07 | Dual-pane settings | Optional | PANE-04 | Same | Direct |
| SET-GEN-08 | Context-menu entries to show | Optional | CTX-04 | Same | Direct |
| SET-GEN-09 | Smooth scrolling; reverse tab scrolling | Optional | | Same | Direct |
| SET-APP-01 | Theme: system default, light, dark | Core | `AppThemeMode` | Light and dark Fluent palettes; "default" follows the desktop's colour-scheme preference (→ Q2) | Adapted |
| SET-APP-02 | Backdrop: Solid, Mica, Mica Alt, Acrylic, Thin Acrylic | Core | `AppThemeBackdropMaterial` | Mica drawn by Files from the wallpaper; Acrylic through the compositor's blur (→ Q4) | Emulated |
| SET-APP-03 | Background colour | Optional | `AppThemeBackgroundColor` | Same | Direct |
| SET-APP-04 | Background picture (opacity, fit, alignment) | Optional | `AppThemeBackgroundImage*` | Same | Direct |
| SET-APP-05 | Font | Optional | `AppThemeFontFamily` | Same; default per Q5 | Adapted |
| SET-APP-06 | Show tab actions | Optional | | Same | Direct |
| SET-APP-07 | Show shelf button | Optional | | Same | Direct |
| SET-APP-08 | Status-center button visibility | Optional | | Same | Direct |
| SET-APP-09 | Toolbar visibility and customisation | Optional | | Same | Direct |
| SET-APP-10 | Status bar; item-count format | Core | | Same | Direct |
| SET-APP-11 | Per-area colours (settings file only) | Optional | `AppTheme*BackgroundColor` | Same | Direct |
| SET-LAY-01 | One layout for all folders, or per folder | Core | | Same | Direct |
| SET-LAY-02 | Default layout (Adaptive) | Core | `DefaultLayoutMode` | Same | Direct |
| SET-LAY-03 | Default sort | Core | | Same | Direct |
| SET-LAY-04 | Default grouping | Optional | | Same | Direct |
| SET-LAY-05 | Details: auto-size; default columns | Core | | Same | Direct |
| SET-FLD-01 | Show hidden items (Ctrl+H) | Core | `ShowHiddenItems` | Items with the emulated Hidden attribute (PROP-03) (→ Q12) | Emulated |
| SET-FLD-02 | Show dot files (separately) | Core | `ShowDotFiles` | Names starting with a dot (→ Q12) | Direct |
| SET-FLD-03 | Show protected operating-system files | Optional | `ShowProtectedSystemFiles` | The system's own entries are hidden unless this is on: `lost+found`, `.Trash-*`, and at `/` the kernel and runtime folders (`proc`, `sys`, `dev`, `run`, `boot` …), as Windows hides `$Recycle.Bin` and `System Volume Information` | Emulated |
| SET-FLD-04 | Show alternate data streams | Optional | | OPS-17 | Emulated |
| SET-FLD-05 | Show file extensions | Core | | Same | Direct |
| SET-FLD-06 | Show thumbnails | Core | | Same | Direct |
| SET-FLD-07 | Tick boxes | Optional | | Same | Direct |
| SET-FLD-08 | One-click open | Core | | Same | Direct |
| SET-FLD-09 | Open folders in a new tab | Optional | | Same | Direct |
| SET-FLD-10 | Delete confirmation | Core | | Same | Direct |
| SET-FLD-11 | Extension-change warning | Core | | Same | Direct |
| SET-FLD-12 | Hover select; double-click up; previous folder | Optional | | Same | Direct |
| SET-FLD-13 | Binary or decimal sizes | Core | | Same | Direct |
| SET-FLD-14 | Folder sizes | Optional | | Same | Direct |
| SET-FLD-15 | Natural-language search | Optional | | SRCH-05 | Emulated |
| SET-FLD-16 | Folder aliases | Optional | | Same | Direct |
| SET-ACT-01 | Actions page: commands and shortcuts, add/edit/delete/restore | Optional | `ActionsPage.xaml`, `KeyBindingEditorDialog.xaml` | Same | Direct |
| SET-TAG-01 | Tags page | Optional | `TagsPage.xaml` | Same | Direct |
| SET-DEV-01 | Code editor name and path | Optional | `DevToolsPage.xaml` | Same, without GitHub sign-in | Adapted |
| SET-ADV-01 | Export/import settings; edit settings file | Optional | `AdvancedPage.xaml` | Files' JSON format for export/import (→ Q8) | Adapted |
| SET-ADV-02 | Start at login, keep running, tray | — | WIN-09 | Dropped by the owner | Dropped (owner) |
| SET-ADV-03 | Default file manager | Core | WIN-10 | Shows the state; done by `neodesk migrate --files` | Adapted |
| SET-ADV-04 | Files as Open/Save dialog | Core | WIN-11 | Shows the state; done by `neodesk migrate --files` (→ Q21) | Adapted |
| SET-ADV-05 | Thumbnail cache on/off, limit, size, clear | Optional | `ThumbnailCacheSizeLimit` | The shared cache; the limit prunes the oldest entries | Adapted |
| SET-ADV-06 | Show flatten options | Optional | | Same | Direct |
| SET-ABT-01 | About: version, links, licences | Optional | `AboutPage.xaml` | Version, licences and Files' attribution; links to Files' site; no user id | Adapted |

### 26. Look (THEME)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| THEME-01 | Windows 11 Fluent look: WinUI 3 controls, radii, spacing, typography, states | Core | `App/App.xaml`, `App/Styles/`, `Controls/Themes/Generic.xaml`, WinUI | GTK CSS generated from the XAML and WinUI resources; not NeoDesk's style | Adapted |
| THEME-02 | Light, dark, follow system; Ctrl+Alt+T; set light/dark/default commands | Core | `Set*ThemeAction.cs`, `ToggleAppThemeAction.cs` | Both palettes (→ Q2) | Adapted |
| THEME-03 | Mica and Acrylic backdrops | Core | `AppSystemBackdrop.cs` | SET-APP-02 (→ Q4) | Emulated |
| THEME-04 | System accent colour, live | Core | WinUI `SystemAccentColor*` | → Q3 | Adapted |
| THEME-05 | Files' own icons (outline, filled, layered, accent-tinted) | Core | `Controls/ThemedIcon/` (path data, MIT) | Converted to SVG | Direct |
| THEME-06 | Segoe Fluent Icons glyphs (caption buttons, some commands) | Core | `RichGlyph`, `SymbolThemeFontFamily` | Fluent UI System Icons (MIT), same design family (→ Q5) | Adapted |
| THEME-07 | Windows file and folder icons (yellow folders …) | Core | `IconCacheService.cs`, `Server/Caching/IconCache.cs` | A Windows 11-style icon theme (→ Q6) | Emulated |
| THEME-08 | Animations | Core | WinUI | GTK transitions with WinUI's timings; reduced motion honoured | Adapted |
| THEME-09 | High contrast | Optional | `App.xaml` (HighContrast) | GTK's contrast preference | Adapted |
| THEME-10 | Segoe UI Variable text | Core | `Constants.Appearance.StandardFont` | → Q5 | Adapted |

### 27. First run and what's new (FIRST)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| FIRST-01 | First run: Recycle Bin pinned; default pins | Core | `QuickAccessManager.cs` | Same; existing GTK bookmarks kept | Adapted |
| FIRST-02 | What's new after an update; "Release notes" command | Optional | `ReleaseNotesPage.xaml`, `OpenReleaseNotesAction.cs` | After a NeoDesk update, a tab with the Files entries of NeoDesk's changelog (offline) (→ Q25) | Emulated |
| FIRST-03 | Store-review and sponsor banners | — | `MainPage.xaml` (`RateUs`, `Sponsor`) | They ask for Microsoft Store reviews and sponsorship of Files Community; nothing here to review or sponsor | No meaning |
| FIRST-04 | Warning when running as administrator; data-streams prompt | Optional | `ShowRunningAsAdminPrompt`, `ShowDataStreamsAreHiddenPrompt` | Warn when Files runs as root; warn that extended attributes (tags, OPS-17) are lost when copying to a drive without them, as Windows warns about streams on FAT | Emulated |
| FIRST-05 | Automatic updates | — | `Files.App.BackgroundTasks/UpdateTask.cs` | Updates come from the package manager (brief: no update checks) | Dropped (brief) |
| FIRST-06 | Crash reports and user id (Sentry) | — | `GeneralSettingsService.UserId` | Brief: no telemetry | Dropped (brief) |

### 28. Accessibility (A11Y)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| A11Y-01 | Screen-reader names on every control (~430) | Core | XAML | GTK accessible labels over AT-SPI, tested | Direct |
| A11Y-02 | Full keyboard use, visible focus | Core | WinUI | Same | Direct |
| A11Y-03 | Text size follows the system | Core | WinUI | GTK font scaling | Adapted |
| A11Y-04 | Animations off on request | Core | WinUI | NeoDesk reduced motion | Adapted |
| A11Y-05 | 49 languages | — | `App/Strings/*/` | English only (brief); strings in one table | Dropped (brief) |

## Keyboard shortcuts

Files' default bindings (`App/Actions/**` `HotKey`s) plus those handled outside commands; all changeable in
Settings › Actions. None clashes with the owner's Hyprland binds (Super and media keys). Super+E (Windows' Explorer
key) is free; it sits next to Super+Shift+E, which exits Hyprland. `hid_apple fnmode` is 3 on the reference
MacBook, so F-key bindings are checked on the real keyboard in Phase 1.

| ID | Keys | Does | Tier | Class |
|---|---|---|---|---|
| KEY-01 | Enter | Open | Core | Direct |
| KEY-02 | Ctrl+Alt+Enter | Open in new window | Core | Direct |
| KEY-03 | F2 | Rename | Core | Direct |
| KEY-04 | Ctrl+C / X / V | Copy / cut / paste | Core | Direct |
| KEY-05 | Ctrl+Shift+V | Paste into selected folder | Optional | Direct |
| KEY-06 | Ctrl+Shift+C / Ctrl+Alt+C | Copy path / with quotes | Core | Direct |
| KEY-07 | Delete, Ctrl+D / Shift+Delete | Delete / for good | Core | Direct |
| KEY-08 | Ctrl+Z / Ctrl+Y | Undo / redo | Core | Direct |
| KEY-09 | Ctrl+A / Ctrl+Space | Select all / toggle | Core | Direct |
| KEY-10 | Ctrl+Shift+N / Ctrl+Shift+I | New folder / New menu | Core | Direct |
| KEY-11 | Alt+Enter | Properties | Core | Direct |
| KEY-12 | Alt+Shift+Enter | Classic properties | Optional | Emulated |
| KEY-13 | Ctrl+F, F3 | Search | Core | Direct |
| KEY-14 | Ctrl+Shift+F | Filter | Optional | Direct |
| KEY-15 | Ctrl+L, Alt+D | Edit path | Core | Direct |
| KEY-16 | Ctrl+Shift+P | Command palette | Optional | Direct |
| KEY-17 | Alt+Left, Backspace, mouse back / Alt+Right, mouse forward | Back / forward | Core | Direct |
| KEY-18 | Alt+Up | Up | Core | Direct |
| KEY-19 | F5, Ctrl+R | Refresh | Core | Direct |
| KEY-20 | Ctrl+T / Ctrl+W, Ctrl+F4 / Ctrl+Shift+W | New tab / close / close all | Core | Direct |
| KEY-21 | Ctrl+Tab / Ctrl+Shift+Tab; Ctrl+1…9 | Tabs | Core | Direct |
| KEY-22 | Ctrl+Shift+T / Ctrl+Shift+K | Reopen / duplicate tab | Core / Optional | Direct |
| KEY-23 | Ctrl+N | New window | Core | Direct |
| KEY-24 | Ctrl+Shift+1…6 | Details, List, Cards, Grid, Columns, Adaptive | Core / Optional | Direct |
| KEY-25 | Ctrl+plus/minus, Ctrl+wheel | Item size | Core | Direct |
| KEY-26 | Ctrl+H | Hidden items | Core | Direct |
| KEY-27 | Ctrl+B / Ctrl+Shift+B | Sidebar / toolbar | Core / Optional | Direct |
| KEY-28 | Ctrl+Alt+I | Details/preview pane | Optional | Direct |
| KEY-29 | Ctrl+Shift+S; Alt+Shift+V/H | Dual pane; split | Optional | Direct |
| KEY-30 | Ctrl+Alt+W / Ctrl+Shift+Right | Close pane / other pane | Optional | Direct |
| KEY-31 | Space | Quick look | Optional | Emulated |
| KEY-32 | Ctrl+E / Ctrl+Shift+E | Extract / extract here (smart) | Optional | Direct |
| KEY-33 | Ctrl+` / Ctrl+Shift+` | Terminal here / as administrator | Core / Optional | Adapted / Emulated |
| KEY-34 | Ctrl+, / Ctrl+Shift+, | Settings / settings file | Core / Optional | Direct |
| KEY-35 | Ctrl+. / Ctrl+Shift+. | Log / log folder | Optional | Adapted |
| KEY-36 | Ctrl+Alt+T | Toggle light/dark | Core | Direct |
| KEY-37 | F11 | Full screen | Optional | Direct |
| KEY-38 | F12; Ctrl+Alt+Up/Down | Compact overlay | Optional | Adapted |
| KEY-39 | F1 | Help | — | Dropped (owner) |
| KEY-40 | Typing, arrows, Home/End, Page keys, Shift/Ctrl ranges, Esc, Menu key / Shift+F10 | Navigation and menus | Core | Direct |
| KEY-41 | Super+E, Super+F | Open File Explorer (system binds) | Core | Emulated |

## Windows concepts and their NeoDesk counterparts

| Windows | NeoDesk | Where |
|---|---|---|
| File Explorer (`explorer.exe`, always running) | Files, resident as part of the desktop | WIN-09, WIN-10, Q18 |
| The Open/Save dialog of every app | Files through the FileChooser portal | WIN-11, Q21 |
| Start menu: All apps | All applications | — |
| Pin to Start / Pin to taskbar | Pin to dock (folders, files, apps) | OPS-36, Q16 |
| Taskbar jump list | The dock icon's right-click menu | WIN-14, Q16 |
| Minimise to the taskbar | A hidden workspace; restored from the dock or the switcher | WIN-02, Q17 |
| Windows Search (Start and Explorer) | `neodesk-indexer`, shared by the launcher and Files | SRCH-01, SRCH-08 |
| Indexing Options | Settings › Search & privacy | SRCH-09 |
| Quick access (pinned folders) | GTK bookmarks, also in other apps' dialogs | SB-04, Q9 |
| Favorites (pinned files) | Files' favourites list | SB-17, Q9 |
| Recent files | `recently-used.xbel`, shared by GTK apps | HOME-06 |
| Recycle Bin | freedesktop trash, shared | TRASH |
| Libraries | Files' libraries (virtual folders) | SB-06 |
| This PC, drive letters | Drives section and widget with emulated letters | SB-07, NAV-13, Q13 |
| UAC elevation | polkit | OPS-13, OPS-32 |
| Windows Terminal | kitty | OPS-22 |
| Notepad | the default text editor | OPS-24 |
| Default apps / Open with | `mimeapps.list`, desktop entries; Settings › Default apps | OPS-19 |
| Desktop background, lock screen | NeoDesk wallpaper, hyprlock | OPS-28 |
| Shell extensions | service menus | CTX-03 |
| `shell:sendto` | Files' SendTo folder | OPS-35 |
| ShellNew | `~/Templates` and built-ins | TB-01 |
| `.lnk` shortcuts | symlinks and `.desktop` launchers | OPS-08 |
| NTFS streams | extended attributes | OPS-17 |
| ACLs | POSIX permissions and ACLs | PROP-11 |
| Thumbnail cache, preview handlers | freedesktop thumbnails and thumbnailers, shared | VIEW-12, PREV-10 |

## Back-end map

| Need | Linux / NeoDesk | State today |
|---|---|---|
| Listing, file info, copy/move/delete, monitors, mounts | GIO (`gio` 0.22, already a workspace dependency) | GVfs 1.62 running (`gvfs-daemon`, `gvfs-metadata`, `gvfs-udisks2-volume-monitor`) |
| Recycle Bin | GIO `trash:///` | Installed |
| Remote and devices | GVfs back ends | Installed: `ftp`, `ftps`, `sftp`, `network`, `admin`, `http`, `recent`, `computer`, `cdda`. Missing: `smb`, `wsdd`, `mtp`, `gphoto2`, `dav`, `google`/`onedrive` (→ Q14) |
| Drives, format | udisks2 (GIO; `Format` over D-Bus with polkit) | Installed |
| Elevation | polkit (`admin://`, `pkexec`, `neodesk-helper`) | Installed |
| Thumbnails | freedesktop spec, `/usr/share/thumbnailers` | glycin, Papers; no video or Office thumbnailer |
| Open with, launching | `neodesk-core::desktop_entries`, `::launching` | Native |
| Search, tags, contents | `neodesk-indexer` (SQLite: `entries(path, name, lname, is_dir, mtime, depth)`) | Native; to be extended with size, kind, created, tags (Phase 3) and contents (Q23) |
| Tags, streams | user extended attributes | Kernel; not on FAT/exFAT |
| Archives | libarchive 3.8 | Installed; `7z` 26.06 too |
| Theme accent, light/dark preference | `neodesk-core::theme`, `neodesk-services::theming`, the portal Settings `color-scheme` | Native |
| Mica | the NeoDesk wallpaper (`[wallpaper]`) and window position (`neodesk-services::compositor`) | Native |
| Acrylic | CSS `backdrop-filter` → `ext-background-effect` (GTK ≥ 4.24) | Native |
| Dock pins and menu | `dock/pins.py`, `crates/neodesk-shell/src/dock/pins.rs`; `pinned` in `config.toml` (desktop ids or role tokens, at most 16) | Pins hold apps only; tiles have no right-click menu (→ Q16) |
| File dialog | `xdg-desktop-portal` 1.x with `-hyprland` and `-gtk` back ends; `gtk` is the default FileChooser today | Installed |
| Media, PDF, code preview | GStreamer, poppler-glib, GtkSourceView 5 | Installed |
| Thunar | `inode/directory` default, Super+F, Hyprland rule `thunar-glass`, NeoDesk's GTK 3 glass variant for it, one custom action (Open Terminal Here); depends on exo, libxfce4ui, libxfce4util, xfconf | Removed in Phase 1 |

## Decisions needed

| # | Question | Recommendation |
|---|---|---|
| Q1 | The brief needs amending before Phase 1 (`AGENTS.md`): add "Files: File Explorer for NeoDesk, the system's only file manager, replacing Thunar"; allow its light theme (the brief's "no light themes" is about NeoDesk's own themes); and say that for Files the reference is Files/Explorer, not NeoDesk's look. Keep English only, no telemetry, no update checks? | Yes, amend; keep the three rules (they drop only Language, update checks and telemetry). |
| Q2 | Files follows Windows' light or dark mode. Port both palettes, with "System default" following the desktop's colour-scheme preference, default dark? | Yes. Both, exactly from WinUI's light and dark resources; default dark (the desktop is dark); Ctrl+Alt+T toggles as in Files. |
| Q3 | Accent colour: Windows apps take the user's Windows accent. Use the NeoDesk theme's accent as the "system accent" (rose gold now), or Windows' default blue (#0078D4) always? | The NeoDesk theme's accent. That is what Explorer does: it follows the system accent, and on this system the theme is where the accent is set. Everything else stays Fluent's neutral greys. |
| Q4 | Backdrop: Files' default is Mica Alt. Windows' Mica is the desktop wallpaper, blurred and tinted, seen at the window's position, not the windows behind. Files can draw exactly that itself from NeoDesk's wallpaper and its window position (no compositor trick needed); Acrylic uses the compositor's blur. Default Mica Alt? | Yes: Mica Alt by default, drawn by Files from the wallpaper; all five options kept. |
| Q5 | Fonts: Segoe UI Variable and Segoe Fluent Icons are licensed for Windows only. Default to Selawik (Microsoft's open-licence font with Segoe UI's measurements) and Fluent UI System Icons (MIT, the same design family)? If you copy Segoe UI Variable from your own Windows installation, Files' font setting can use it; that is your licence call. | Selawik and Fluent UI System Icons by default. |
| Q6 | File and folder icons: Explorer shows Windows' icons (yellow folders, Office icons), which cannot be copied. Use a Windows 11-style icon theme for Linux (e.g. Win11 or Fluent icon themes, GPL-3, installed as themes, not built into the code) in Files, or NeoDesk's rose-gold Papirus icons? And for the whole desktop too? | A Windows 11-style icon theme for Files. Whether the rest of the desktop follows is your call; it would change the dock, launcher and All applications icons too. |
| Q7 | Name: what do the dock, launcher and window title call it? "File Explorer" (what Windows calls it), "Files", or another? Files' logo belongs to Files Community and is not used. | "File Explorer", with "Based on Files by Files Community" and the licences on its About page. Revisit only if the repository is ever published (both names are others' trademarks). |
| Q8 | Settings storage: user options in `config.toml` under `[files]` (the brief's single config file), state in `$XDG_STATE_HOME/neodesk/files/`, export/import in Files' JSON format? | Yes. |
| Q9 | Pin to Sidebar and Favorites: which store? | Pinned **folders** in GTK bookmarks: other apps' file dialogs show them, as Quick access shows in Windows' dialogs. Pinned **files** (Favorites) in Files' own list (`$XDG_DATA_HOME/neodesk/files/favorites`, same line format): GTK bookmarks are defined for folders, and a file there breaks other apps' dialogs (choosing it tries to open it as a folder). Files' sidebar shows folders, then files; Home shows Quick access and Favorites, as Windows 11 does. Files itself pins folders only, so pinning files is an Explorer feature added on top. |
| Q10 | Tags on Linux: tag ids in an extended attribute `user.neodesk.tags` (as Files stores ids), indexed by `neodesk-indexer`? | Yes. |
| Q11 | Archives: libarchive lacks four Files options (split, dictionary size, word size, 7z passwords), which need 7-Zip's engine, and a password must not appear on its command line. Drop the four, or add 7-Zip after a spike? | Drop the four unless you use them (Explorer itself has none of them). |
| Q12 | Hidden items: Windows has a Hidden attribute, and Files has a separate "Show dot files" setting (on by default). Emulate the attribute with the folder's `.hidden` list (and the real attribute on Windows drives), keep both settings, but default dot files **off**? A Linux home has dozens of dot folders a Windows user never sees in their profile. | Yes. |
| Q13 | Drive letters: show drives as "Local Disk (C:)", "USB Drive (E:)", accept `C:\…` in the address bar, letters remembered per drive, with paths staying real Linux paths underneath? | Yes; C: is the system drive. |
| Q14 | Packages: `gvfs-smb` and `gvfs-wsdd` (network, Map network drive), `gvfs-mtp` and `gvfs-gphoto2` (phones, cameras), `ffmpegthumbnailer` (video thumbnails), and for Google Drive/OneDrive GNOME Online Accounts with `gvfs-google`/`gvfs-onedrive`. Which cloud services do you use, and may these be installed with `pacman -S` (no `-Syu`)? | Install the first five when their phase starts; cloud support for the services you name. |
| Q15 | Shortcuts: symlinks for files and folders, `.desktop` launchers for programs and web addresses, arrow overlays, "X - Shortcut" names, and following `.lnk` files on Windows drives? Also allow SFTP, SMB, WebDAV beyond Files' FTP? | Yes to both. |
| Q16 | The dock: pins hold apps only and tiles have no menu. Pin to dock for folders and files needs `pinned` to accept paths (in the Python and native docks, config docs and conformance cases), and the jump list needs a right-click menu on dock tiles (the brief rejected Shift+click quick-action menus; this is a right-click menu). Agree both dock changes, with the menu showing recent and pinned folders, "New window" and "Unpin from dock"? | Yes to both; the menu's look is agreed with you before it is built, as the brief asks for new designs. |
| Q17 | Minimise: Hyprland has none. Emulate it (the window goes to a hidden special workspace; the dock tile or the switcher brings it back), or show only maximise and close? | Emulate it; Windows users expect three buttons. |
| Q18 | WIN-09 is dropped (no tray, setting or notification). May the process still stay resident as part of the desktop, as `explorer.exe` does, so folders and file dialogs open in well under 50 ms? | Yes; it is not visible as "running in the background". |
| Q19 | Previews: HTML needs WebKitGTK 6 (139 MiB); Office previews need a thumbnailer for Office files (none installed; LibreOffice-based ones are large). Install WebKitGTK; Office previews via an Office thumbnailer? | Install WebKitGTK 6 when Phase 2 starts (Files shows HTML rendered). Office previews only if you use Office files; otherwise their icon. |
| Q20 | Run as administrator: graphical programs cannot safely run as root under Wayland. Emulate it as: programs and scripts run as root in a terminal after polkit's password prompt; documents open in their app through `admin://` (the app saves with elevation)? | Yes. |
| Q21 | Files as the system Open/Save dialog: on Windows, Explorer is the file dialog. Register Files as the FileChooser portal back end, and have `neodesk migrate --files` point GTK 3, Qt, Chrome and Firefox at the portal (a session variable, Chrome/Firefox settings), with rollback? | Yes, as Phase 5; it is how the whole system gets Explorer's dialog. |
| Q22 | Share: LocalSend is not installed. Install it (from AUR) for "nearby sharing", and offer email through the default mail app; or hide Share? | Hide Share until LocalSend is installed; it appears by itself once it is. |
| Q23 | Windows Search indexes file contents. Add a full-text index of text, PDF and office documents to `neodesk-indexer` (also making the launcher search contents)? | Yes, in Phase 4, for the indexed folders; size and speed measured first. |
| Q24 | Details page: Explorer lets you edit title, tags, rating, authors, comments and remove personal information. Allow editing for audio files (tags, cover) and pictures (EXIF title/comment/rating, remove location and camera data)? | Yes for audio and pictures; other types read-only. |
| Q25 | What's new: show the Files entries of NeoDesk's changelog in a tab after a NeoDesk update (offline)? | Yes, small. |
| Q26 | Thunar: once Phase 1 passes on the reference machine and Files has taken over, uninstall Thunar (`pacman -Rns thunar`, which also removes exo, libxfce4ui, libxfce4util and xfconf if nothing else needs them) and retire NeoDesk's Thunar-only parts (the GTK 3 glass variant, the `thunar-glass` rule)? | Yes, at the end of Phase 1, after a day of use; the switch-over keeps a rollback that reinstalls it from the package cache. |
| Q27 | Verification: no Windows machine, and a VM is impractical (8 GB RAM, 4 cores). Install `dotnet-sdk` (development only) so Files' own neutral C# generates conformance cases? If you have access to any Windows PC, a one-off scripted capture of Files' screens would sharpen the look checks. | Yes to `dotnet-sdk`. A Windows capture if one is available. |
| Q28 | "This PC": Files (on Windows too) calls it "Drives" in the sidebar and on Home. Keep Files' wording, or rename it "This PC" as Explorer does? | Keep Files' wording ("Drives"); it is the program being ported, and it holds the same drives and devices. |

## What is still dropped, and why

No possible meaning on Linux:

| ID | Item | Reason |
|---|---|---|
| SB-10 | WSL section | It lists Linux systems installed inside Windows; here the system itself is Linux. |
| OPS-30 | Install driver (`.inf`) | `.inf` files describe Windows drivers; Linux drivers come with the kernel and packages. |
| OPS-40 | Turn on / manage BitLocker | Encrypting a drive in place has no safe Linux equivalent (LUKS needs a reformat or a risky offline re-encryption). Unlocking encrypted drives is kept (DRV-03). |
| PROP-05 | Unblock downloaded file | Linux does not block downloaded files; the origin address browsers record is shown in Details instead. |
| PROP-13 | Compatibility page | Compatibility modes let old Windows programs run on newer Windows; Linux has no such layer. |
| PROP-15 | Digital signatures page | Authenticode signs Windows programs; Linux programs are not signed per file (pacman signs whole packages). |
| FIRST-03 | Store-review and sponsor banners | They ask for Microsoft Store reviews and sponsorship of Files Community; nothing here to review or sponsor. |

Dropped by the brief (Q1 keeps them): SET-GEN-01 and A11Y-05 (languages: English only), NAV-11 and FIRST-05
(update checks), FIRST-06 (telemetry). Dropped by the owner: WIN-07, WIN-09 (and SET-ADV-02), WIN-13 (and
KEY-39), and git (GIT-01…07, COL-09, STAT-03). Not present in Files: VIEW-10 (gallery).

Two items first expected to be dropped are emulated instead, because they do have a Linux
meaning: **Install certificate** (OPS-31: the system trust store) and **Pin to Start** (OPS-36: the dock, as the
owner then decided).

## Look and verification

### Reproducing Explorer's look in GTK 4

The look is derived from sources, not eyeballed, and is Files' Windows 11 look, not NeoDesk's:

- **Control metrics and colours** come from WinUI 3's `generic.xaml` and theme resources
  (`microsoft/microsoft-ui-xaml`, MIT): sizes, corner radii (about 4 px for controls, 8 px for overlays and cards),
  the typography ramp (Caption 12, Body 14, Subtitle 20, Title 28), and the light and dark colour resources. Files'
  overrides are in `App/App.xaml`, `App/Styles/` and `Controls/*/*.xaml`. A Phase 0 script reads both into
  `tests/conformance/files_look_spec.json` (every named element's size, margins, padding, radius, font and colours
  per state, in light and dark); a generator turns it into the stylesheet, so values are copied, never retyped.
  The values above are to be confirmed by that script.
- **Layout**: each XAML page becomes GTK widgets with the same structure, star sizes, limits and breakpoints (750 px
  dual pane, 180–500 px sidebar).
- **Icons**: Files' ThemedIcon path data (MIT) as SVG with its layers and accent tint; Fluent UI System Icons for
  Segoe glyphs (caption buttons included); a Windows 11-style icon theme for files and folders (Q6).
- **Text**: Selawik, measured like Segoe UI (Q5).
- **Backdrops**: Mica and Mica Alt drawn by Files: the wallpaper from `[wallpaper]`, blurred and tinted with WinUI's
  Mica values, offset by the window's position (read from the compositor and updated on move); Acrylic and Thin
  Acrylic through `backdrop-filter` (`ext-background-effect`) with WinUI's tint and luminosity; Solid opaque (Q4).
- **Accent**: the NeoDesk theme's accent with Fluent's light/dark accent shades derived from it (Q3), live.
- **Motion**: WinUI's durations and easing; reduced motion turns them off.

### Certifying it against Files without Windows

1. **Spec tests (exact).** The headless Sway harness renders every surface at 1× and 2×, light and dark; tests read
   allocations and computed styles (AT-SPI extents and the app's test socket) and compare them with
   `files_look_spec.json`: sizes, spacing, radii, colours exact; text-dependent sizes within 1 px. Red drills alter
   a spec value and see the test fail.
2. **Behaviour conformance (exact).** Files' platform-neutral C# (`NaturalStringComparer`, `SortingHelper`,
   `GroupingHelper`, unique names in `FilesystemHelpers`, size strings, the tag-query parser, the adaptive-layout
   rule, Omnibar path parsing) runs under .NET on Linux (Q27) to write `tests/conformance/files_*_cases.json`;
   Rust reproduces every case, as with NeoDesk's Python.
3. **Reference images (judged).** Files' own screenshots (`.github/assets/FilesScreenshot.png`, files.community and
   its docs, the Microsoft Store listing) and the control pages of `tests/Files.App.UITests` (Omnibar,
   BreadcrumbBar, Sidebar, ThemedIcon gallery, Toolbar), plus Windows 11 Explorer screenshots for the emulated
   parts (classic properties, Map Network Drive, Format, Send to). Not pixel goldens; proportions are measured and
   the owner judges side by side.
4. **Behaviour scenarios (outside-in).** AT-SPI, simulated input, temporary homes with fixture trees, a private
   D-Bus with its own `gvfsd`, local FTP/SFTP/SMB servers, a trash on a temporary filesystem, the portal driven by
   a test client, failure injection (`gvfsd` killed, network dropped mid-copy, disk full, drive pulled mid-copy).
5. **Pixel goldens and the owner's side-by-side.** Once a surface is accepted (`manual` AC), its rendering with
   staged neutral content is frozen in `tests/golden/files/`. Every affected surface and state is screenshotted
   and inspected before a phase is called done.

If a Windows PC becomes available, one scripted capture of Files at 100 % scale in light and dark, in each listed
state, turns layer 3 into exact geometry references.

## Licensing and attribution

Files' repository has `LICENSE-MIT` ("Copyright (c) 2018 - present Files Community") and `LICENSE-MPL` (Mozilla
Public License 2.0); each file says which applies.

- **MPL-2.0**: 266 files under `src/` (`SPDX-License-Identifier: MPL-2.0`). Largest groups: `App/Data/Enums` (37),
  `App/Data/Contracts` (18), `App/Data/Items` (17), `App/Actions/Open` (11), `Files.Storage/Windows/Managers` (9),
  `App/Views/Settings` (8), `Controls/BreadcrumbBar` (8), `Controls/Omnibar` (7), `App/Utils/Shell` (7),
  `App/Actions/Global` (6), `App/ViewModels/Settings` (5), `App/Actions/Navigation` (5 plus 13 in subfolders),
  `App/Dialogs` (5). Port-relevant: Omnibar and BreadcrumbBar, `ThemedIconMarkup.cs`, `FlatSidebarItem.cs`,
  `DetailsLayoutRowPanel.cs`, `ShellPanesPage.xaml`, `SettingsPage.xaml(.cs)`, `ToolbarCustomizationPage.xaml(.cs)`,
  `TextBlockStyles.xaml`, `StatusCenterStyles.xaml`, `TagTerm.cs`, `ColumnValueHelper.cs`,
  `GroupableBulkConcurrentObservableCollection.cs`, `FileTypesHelper.cs`, `ArchiveEntryHelpers.cs`,
  `StorageArchiveService.cs`, `FolderAliasesViewModel.cs`, `SettingsSearchIndexer.cs`, `NaturalLanguageSearch.cs`
  (whose filter set SRCH-05 follows), `ShellFolderColumns.cs`, `ShellPropertyCatalog.cs`, `OpenWithMenu.cs`.
- **MIT**: 1 045 files ("Licensed under the MIT License"), including all ThemedIcon path data.
- **No header**: 62 files (mostly the Windows Community Toolkit's GridSplitter, MIT); treated as MIT.
- **Third-party code inside Files** (`.github/NOTICE.md`) that a translation carries: NaturalStringComparer (MIT,
  Mohammad Babayi), ByteSize (MIT, Omar Khudeira). 7-Zip, FluentFTP, SevenZipSharp, LiteDB, DiscUtils and
  libgit2sharp are not ported.

What a translation carries:

- **MPL-2.0 is file-level copyleft.** A Rust file translating any part of an MPL file is MPL-2.0 as a whole: MPL
  notice (Exhibit A), Files Community's copyright, the source path at the pinned commit; its source must be
  available to anyone the program is distributed to. New NeoDesk code in separate files stays MIT (MPL permits the
  combination as a "Larger Work"). MPL-derived code is never mixed into an MIT file.
- **MIT files** keep "Copyright (c) Files Community" and refer to the MIT text.
- **Every port file** starts with an SPDX line, the copyright line(s) and
  `Translated from files-community/Files 802ee68: src/<path>` per source. `crates/neodesk-files/PROVENANCE.toml`
  (Rust file → sources and licences) is generated and checked by a test (a file with an MPL source must be
  MPL-2.0), with a red drill.
- **Crate licence files**: `LICENSE-MIT` (Files Community), `LICENSE-MPL` (full text), `NOTICE.md`
  (NaturalStringComparer, ByteSize, Fluent UI System Icons MIT, Selawik OFL-1.1). `license = "MIT AND MPL-2.0"`;
  cargo-deny allows MPL-2.0 for this crate.
- **Assets**: ThemedIcon SVGs (MIT). Not used: Files' logo and tiles, Windows' icons, Segoe fonts (Windows-only
  licences). The Windows 11-style icon theme (Q6) is installed as a separate theme package, never copied into the
  code.
- **Names**: neither licence grants trademark rights (MPL-2.0 §2.3). "File Explorer" and "Files" belong to others;
  for personal, private use this is low risk (Q7).
- **Distribution**: while the repository and package stay private, MPL's source duty is not triggered; headers and
  notices are kept anyway.

## Architecture and crate layout

```
crates/neodesk-files-core   (lib, no GTK)  model, enumeration over GIO, sorting/grouping, drive letters, search
                                           query parsers (AQS subset, tags, natural language), index client,
                                           tags, libraries, favourites, operations engine (copy, move, delete,
                                           trash, restore, conflicts, progress, undo, elevation), archives,
                                           shortcuts, permissions/ACLs, settings and state, per-folder layouts,
                                           cloud detection, Send To, cleanup
crates/neodesk-files        (bin + lib)    the GTK 4 program: windows, tabs, panes, layouts, sidebar, Home,
                                           toolbar, Omnibar, dialogs, Properties (modern and classic), Settings,
                                           generated styles, icons, Mica; the FileManager1 service; the
                                           FileChooser portal back end; `neodesk files`
```

- Shared code stays shared: paths, config, theme tokens, desktop entries, launching (`neodesk-core`); theme
  following, D-Bus helpers, compositor (`neodesk-services`); the index, extended with size, kind, created, tags and
  contents (`neodesk-indexer`, keeping the launcher's reads working); dock pins and the dock menu
  (`neodesk-shell::dock`, and the Python dock while it is the reference); privileged steps (`neodesk-helper`).
- One resident process (systemd user unit), single instance, all windows and dialogs in it; heavy work off the GTK
  thread, as Settings does in `neodesk-shell`.
- Porting method: platform-neutral logic translated file by file; the platform layer re-implemented on
  GIO/udisks/polkit/xattr with the same observable behaviour; emulations specified here; every difference from
  Files recorded in this document.
- Gates: `just rust` (rustfmt, clippy pedantic `-D warnings`, `cargo test`), cargo-deny, cargo-mutants on the core
  crate, the provenance check, AT-SPI and pixel suites. Budgets (confirmed in Phase 0): Super+E to a drawn window
  ≤ 50 ms; a file dialog ≤ 50 ms after the app asks; a 10 000-item folder's first screen ≤ 100 ms, complete ≤ 1 s;
  an indexed search's first results ≤ 50 ms after a keystroke; 60 fps scrolling; no wake-ups at idle.

## Phases

Sizes are rough: S ≈ 2 000 lines of Rust, M ≈ 5 000, L ≈ 10 000, XL ≈ 20 000 (tests included). Acceptance criteria
use the ledger's given/when/then form and are proposed for `PLAN.md` as `REQ-FILES` / `AC-FILES-*` (this document
does not edit `PLAN.md`). Every phase also meets the common checklist (gates green, red drills, documentation of
only what exists) and the certification standard for what it ships.

### Phase 0: foundations and spikes (size M)

Scope: brief amendment (Q1); the two crates, gated; licence files, headers, provenance check; look-spec extractor
and stylesheet generator (light and dark); ThemedIcon → SVG; conformance generator under .NET (Q27); spikes: Mica
from the wallpaper following window moves, GIO copy progress/cancel on large trees, xattrs across
copy/move/trash and filesystems, trash restore across devices, `GtkColumnView` with 100 000 rows, the portal back
end with GTK 3/GTK 4/Qt/Chrome/Firefox, minimise to a special workspace, drive letters by UUID.

- AC-FILES-0-1: given the pinned commit, when the extractor runs, then `files_look_spec.json` covers MainPage,
  TabBar, NavigationToolbar, Toolbar, Sidebar, StatusBar and DetailsLayoutPage in light and dark, and a second run
  is byte-identical (checks: integration).
- AC-FILES-0-2: given a port file translating an MPL file but marked MIT, when the provenance check runs, then it
  fails naming the file (checks: unit, red drill).
- AC-FILES-0-3: given Files' neutral helpers, when the generator runs under .NET, then cases for natural sort,
  grouping, size strings and unique names are written, and a test fails if the committed cases differ from a fresh
  run (checks: integration).
- AC-FILES-0-4: each spike's result is recorded in `reports/` with the decision it settles.

Risks: WinUI resources spread over many dictionaries; .NET may not build some helpers without Windows types; some
apps may ignore the portal.

### Phase 1: the core, Files takes over, Thunar removed (size XL)

Scope: every Core row except WIN-11/SET-ADV-04 (Phase 5), OPS-36/WIN-14's dock work (Phase 5), SRCH-08 and the
Phase 3/4 search extensions. Includes: windows, tabs, Omnibar, toolbar, sidebar with Pinned and Favorites, Home,
Details and Grid, sorting, status bar and center, copy/move/delete with undo, Recycle Bin, drives with letters,
search through `neodesk-indexer`, Properties (General, drives), Settings' core rows, light/dark, Mica, accent,
icons, accessibility; `FileManager1`; `neodesk migrate --files` (default folder handler, Super+E and Super+F,
D-Bus service, rollback); Thunar removal (Q26).

- AC-FILES-1-1: given the reference machine, when Super+E is pressed, then File Explorer shows Home in ≤ 50 ms (p95
  of 50 presses, built-in timing).
- AC-FILES-1-2: given 10 000 files, when opened in Details and Grid, then the first screen ≤ 100 ms, complete ≤ 1 s,
  and every core sort matches the conformance cases (checks: integration, benchmark).
- AC-FILES-1-3: given 2 GB in 5 000 files, when copied to a folder and a USB stick, then the status center shows
  progress and speed, cancel leaves no partial file, a clash offers new name/replace/skip with "apply to all", and
  Ctrl+Z undoes it (checks: integration, ui).
- AC-FILES-1-4: given selected files, when Delete is pressed, then they are in the shared trash with original path
  and date (visible to `gio trash --list`); Restore puts them back; Shift+Delete asks and deletes; a drive without
  trash support offers permanent deletion (checks: integration).
- AC-FILES-1-5: given a name typed in the search box, when the folder is indexed, then results come from
  `neodesk-indexer` (the launcher's index) within 50 ms; outside indexed folders the live walk finds them; a file
  created meanwhile appears in ≤ 1 s (checks: integration, benchmark).
- AC-FILES-1-6: given every Core surface, light and dark, when compared with `files_look_spec.json` at 1× and 2×,
  then every value matches (checks: ui, red drill); side by side with Files' references the owner accepts it
  (checks: manual).
- AC-FILES-1-7: given the launcher's Ctrl+Enter, the viewer's "show in folder" and `xdg-open` on a folder, when
  used, then File Explorer opens it (with the item selected) through `FileManager1` (checks: integration).
- AC-FILES-1-8: given `neodesk migrate --files`, when run and rolled back, then the folder handler, Super+E/Super+F
  and the D-Bus service point to Files and then back, byte for byte (checks: integration).
- AC-FILES-1-9: given a folder pinned with "Pin to Sidebar" and a file with "Add to Favorites", when another GTK
  app's file dialog opens, then the folder is in its sidebar and the file is not; both show in Files' sidebar and
  Home (checks: integration, ui).
- AC-FILES-1-10: every interactive element has an accessible name; every Core action works from the keyboard
  (checks: ui).
- AC-FILES-1-11: `gvfsd` killed, a drive pulled mid-copy, a full disk and a corrupted state file are each survived
  without a crash or a frozen window (checks: failure injection).
- AC-FILES-1-12: after a day of use, Thunar is uninstalled and no folder, "show in folder" or key reaches it;
  NeoDesk's Thunar-only theme parts are gone from both implementations with their tests updated (checks:
  integration, manual).

Risks: the copy engine (tree walk, exact cancellation); huge or slow folders; Fluent detail in column headers;
the title-bar tab strip under Hyprland; Mica tracking window moves cheaply.

### Phase 2: views, panes and previews (size L)

Scope: VIEW-03/04/06/07/13/20/21/23/24; COL-02/08; SORT-02/04; TB-03/05/08…12; TAB-05…11; PANE-*; INFO-*;
PREV-01…09, 12 (Q19); SHELF-01; SRCH-02/06/07; NAV-06/07/10; OPS-07/10/11/15; CTX-04; STAT-05; WIN-05/06.

- AC-FILES-2-1: every layout and size matches the look spec; Ctrl+Shift+1…6 and Ctrl+wheel switch them (ui).
- AC-FILES-2-2: a folder 70 % pictures opens in Grid under Adaptive, 50 % in Details (conformance).
- AC-FILES-2-3: dragging between panes: Shift moves, Ctrl copies, Alt links; hovering 1.3 s opens a folder (ui).
- AC-FILES-2-4: pictures, video, PDF, Markdown, HTML, RTF and code preview within 200 ms of selection without
  blocking scrolling; Space opens quick look (ui, benchmark).

Risks: Columns layout focus; preview memory.

### Phase 3: Explorer's file features (size L)

Scope: TAG-* (Q10, tag table in the index); SRCH-03/04/05 (index stores size, kind, created); ARC-* (Q11);
SB-06/PROP-09 libraries; OPS-08/PROP-08 shortcuts (Q15); PROP-03/06/07/10 (Q24)/11/12/14; COL-07; OPS-13
(`admin://`), OPS-17/SET-FLD-04 streams; SET-FLD-03; FIRST-04; OPS-37 classic properties.

- AC-FILES-3-1: a tagged file keeps its tags through copy, move, rename, trash and restore, and the Tags section
  lists it within 1 s of each change (integration).
- AC-FILES-3-2: `tag:Work OR tag:Home NOT tag:Photos`, `kind:picture datemodified:lastweek size:>5MB` and "pdfs from
  last month over 5 mb" give the same results as Files' parser cases and the equivalent filters (conformance,
  integration).
- AC-FILES-3-3: archives in every kept format and option round-trip byte for byte; a wrong password is reported
  (integration).
- AC-FILES-3-4: a library over two folders lists both folders' items; saving into it lands in its default folder
  (integration).
- AC-FILES-3-5: the Security page shows and changes owner, group, others and ACL entries; `getfacl` agrees
  (integration).
- AC-FILES-3-6: a shortcut to a folder, a program with arguments and a web address each open their target; the
  Shortcut page edits them (integration).

Risks: xattr loss in tools that drop them; index schema changes while the launcher reads it; ACL edge cases.

### Phase 4: network, cloud, devices and system care (size L)

Scope: SB-08/09; HOME-04; NET-* (Q14, Q15); CLOUD-*, VIEW-15, COL-06, PREV-11; DRV-03/05; NAV-13 for network
drives; OPS-38 Format, OPS-39 Cleanup, TRASH-04/07; OPS-29, OPS-31; SRCH-08 contents (Q23).

- AC-FILES-4-1: local FTP and SFTP servers: login dialog, anonymous and password logins, remembered passwords,
  copies both ways (integration).
- AC-FILES-4-2: an SMB share (a test container) is found under Network, mapped as a drive letter, listed,
  disconnected (integration).
- AC-FILES-4-3: a LUKS stick asks for its password and mounts; a phone appears under Drives (manual, reference
  machine).
- AC-FILES-4-4: a Nextcloud folder shows sync states from the client's socket (integration with a fake socket).
- AC-FILES-4-5: Format on a loop device produces the chosen file system and label; Cleanup reports and frees the
  sizes it shows (integration).
- AC-FILES-4-6: a word inside an indexed document finds it in Files and in the launcher (integration).
- AC-FILES-4-7: a network folder that stops answering leaves the window responsive with the "unavailable" message
  (failure injection).

Risks: GVfs mount questions; slow networks; package installs; content-index size.

### Phase 5: Explorer across the system (size L)

Scope: WIN-11/SET-ADV-04 the FileChooser portal (Q21); OPS-36 and WIN-14 dock pins and dock menu (Q16); WIN-02
minimise (Q17); OPS-32/33/23 run as administrator, scripts, admin terminal (Q20); OPS-34 Share (Q22); OPS-35 Send
To; CTX-03 service menus; FIRST-02 what's new (Q25); OPS-24…28.

- AC-FILES-5-1: given GTK 3, GTK 4, Qt, Chrome and Firefox test apps, when each opens an Open and a Save dialog, then
  Files' dialog appears in ≤ 50 ms with Pinned, Favorites, Libraries and drives, and returns the chosen paths
  (integration).
- AC-FILES-5-2: "Pin to dock" on a folder, a file and an app adds a dock tile that opens it; "Unpin from dock"
  removes it; the dock's pins in Settings › Dock agree (integration, both docks while the Python one is the
  reference).
- AC-FILES-5-3: the dock's Files tile menu lists pinned and recent folders and opens them (ui).
- AC-FILES-5-4: Run as administrator on a script asks polkit and runs it as root in kitty; Open as administrator on
  a root-owned text file saves through `admin://` (integration with a polkit test agent).
- AC-FILES-5-5: Send to › Compressed (zipped) folder, Desktop (create shortcut) and a USB stick each do what
  Windows does (integration).

Risks: apps that ignore the portal; dock changes touching certified dock code; polkit flows in tests.

### Phase 6: settings and appearance parity (size M)

Scope: every remaining SET row; SET-APP-03…11; SET-ACT-01; SET-ADV-01/05/06; SET-ABT-01; THEME-09; WIN-12.

- AC-FILES-6-1: each option takes effect at once, survives a restart, and is stored as Q8 says (integration, red
  drill per page).
- AC-FILES-6-2: a settings file exported from Files on Windows imports every option the port has and reports the
  rest (integration).
- AC-FILES-6-3: each backdrop over a bright and a dark wallpaper keeps text contrast ≥ 4.5:1 (ui, measurement).
- AC-FILES-6-4: a binding changed in Settings › Actions runs the new command; the old one no longer does (ui).

### Phase 7: certification (size M)

Scope: the definition of done for the whole program: 24-hour soak, every failure injection, performance with
margin, mutation score ≥ 0.80 on `neodesk-files-core`, independent review, the certification report, the owner's
side-by-side sign-off of every surface.

- AC-FILES-7-1: a 24-hour soak (folders open, copies running, drives plugged and pulled, dialogs opened by other
  apps) shows no memory growth, no rising CPU or wake-ups, and no Files errors in the journal (soak report).
- AC-FILES-7-2: the certification report lists every AC-FILES result, measurement and failure-injection outcome.
- AC-FILES-7-3: the owner signs off the side-by-side comparison (manual).

### Thunar's removal

At the end of Phase 1, once its criteria pass on the reference machine (Q26): `neodesk migrate --files` makes
Files the folder handler, registers `FileManager1`, binds Super+E and Super+F to it, and keeps a rollback. After a
day of use Thunar is uninstalled with its now-unused Xfce libraries, and NeoDesk's Thunar-only parts are retired in
both implementations: the GTK 3 glass variant made for it (the GTK 3 theme itself stays for other GTK 3 apps) and
the Hyprland `thunar-glass` rule. Thunar's one custom action ("Open Terminal Here") is OPS-22. From then on Files
is the only file manager; the file dialog follows in Phase 5.

## Optional extras: the pruning checklist

Every **Optional** row, grouped by area. Untick what is not wanted; dropping an item removes it from the phases.
Keyboard shortcuts follow the feature they trigger. Items already dropped (owner, brief, no meaning) are listed in
[What is still dropped](#what-is-still-dropped-and-why) instead.

**Window**
- [ ] WIN-05 Full screen
- [ ] WIN-06 Compact always-on-top window
- [ ] WIN-12 Log file commands
- [ ] WIN-14 Jump list on the dock icon (owner: kept)

**Tabs**
- [ ] TAB-05 Duplicate tab
- [ ] TAB-06 Tab menu
- [ ] TAB-07 Close all tabs
- [ ] TAB-08 Drag, tear off and move tabs
- [ ] TAB-09 Hover a drag over a tab to switch
- [ ] TAB-10 Tab actions "…" menu
- [ ] TAB-11 Scroll over tabs

**Navigation**
- [ ] NAV-06 Folder aliases
- [ ] NAV-07 Command palette
- [ ] NAV-10 Shelf button

**Toolbar**
- [ ] TB-03 Buttons for the selection type
- [ ] TB-05 Group menu
- [ ] TB-08 Filter button
- [ ] TB-09 Pane button
- [ ] TB-10 Customise toolbar
- [ ] TB-11 Hide toolbar
- [ ] TB-12 Alt key tips

**Sidebar and Home**
- [ ] SB-06 Libraries
- [ ] SB-08 Cloud drives
- [ ] SB-09 Network
- [ ] SB-11 Tags section
- [ ] SB-14 Drop files on sidebar items
- [ ] HOME-04 Network locations widget
- [ ] HOME-05 Tags widget
- [ ] HOME-06 Recent files widget

**Layouts and columns**
- [ ] VIEW-03 List
- [ ] VIEW-04 Cards
- [ ] VIEW-06 Columns
- [ ] VIEW-07 Adaptive
- [ ] VIEW-13 Tick boxes
- [ ] VIEW-15 Cloud sync icons
- [ ] VIEW-20 Select on hover
- [ ] VIEW-21 Double-click empty space goes up
- [ ] VIEW-23 Smooth-scrolling switch
- [ ] VIEW-24 Middle-click actions
- [ ] COL-02 Date created and Tags columns
- [ ] COL-06 Sync status column
- [ ] COL-07 Property columns
- [ ] COL-08 Auto-size columns
- [ ] SORT-02 Extra sort keys
- [ ] SORT-04 Grouping

**Panes and previews**
- [ ] PANE-01 Dual pane
- [ ] PANE-02 Arrange/close/switch panes
- [ ] PANE-03 Open in other or new pane
- [ ] PANE-04 Dual-pane settings
- [ ] INFO-01 Details/preview pane
- [ ] INFO-02 Details tab
- [ ] PREV-01 Pictures
- [ ] PREV-02 Video and audio
- [ ] PREV-03 Text
- [ ] PREV-04 Code
- [ ] PREV-05 Markdown
- [ ] PREV-06 PDF
- [ ] PREV-07 HTML
- [ ] PREV-08 Rich text
- [ ] PREV-09 Folder preview
- [ ] PREV-10 Office and other previews
- [ ] PREV-11 Download cloud file to preview
- [ ] PREV-12 Quick look (Space)
- [ ] SHELF-01 Shelf

**Status**
- [ ] STAT-02 Zip name-encoding picker
- [ ] STAT-05 First-time status-center tip

**File operations**
- [ ] OPS-03 Default clash answer
- [ ] OPS-07 New folder from selection
- [ ] OPS-08 Shortcuts
- [ ] OPS-10 Flatten folder
- [ ] OPS-11 Bulk rename
- [ ] OPS-13 Continue with administrator permission
- [ ] OPS-15 Folder sizes
- [ ] OPS-17 Alternate data streams (extended attributes)
- [ ] OPS-23 Terminal as administrator
- [ ] OPS-24 Edit in text editor
- [ ] OPS-25 Open in code editor
- [ ] OPS-26 Play all
- [ ] OPS-27 Rotate pictures
- [ ] OPS-28 Set as background / lock screen / slideshow
- [ ] OPS-29 Install font
- [ ] OPS-31 Install certificate
- [ ] OPS-32 Run as administrator / another user
- [ ] OPS-33 Run in terminal (PowerShell)
- [ ] OPS-34 Share
- [ ] OPS-35 Send to
- [ ] OPS-37 Classic properties
- [ ] OPS-38 Format drive
- [ ] OPS-39 Cleanup (Storage Sense)
- [ ] CTX-03 Other programs' menu entries (Show more options)
- [ ] CTX-04 Switches to hide menu entries

**Search**
- [ ] SRCH-02 Suggestions and earlier searches
- [ ] SRCH-03 Search filters
- [ ] SRCH-04 Tag search
- [ ] SRCH-05 Natural-language search (rule-based)
- [ ] SRCH-06 Filter box
- [ ] SRCH-07 Search in Settings
- [ ] SRCH-08 Search inside files

**Tags**
- [ ] TAG-01 Tags and the Tags page
- [ ] TAG-02 Edit tags
- [ ] TAG-03 Tags stored on files and indexed
- [ ] TAG-04 Tags column, sort, group
- [ ] TAG-05 Tags in sidebar and Home
- [ ] TAG-06 Open all tagged
- [ ] TAG-07 Tags in settings export

**Archives**
- [ ] ARC-01 Quick compress
- [ ] ARC-02 Create-archive dialog
- [ ] ARC-03 Extract commands
- [ ] ARC-04 Browse zip files as folders
- [ ] ARC-05 Skipped-items dialog
- [ ] ARC-06 Recent extraction places

**Cloud, network, devices**
- [ ] CLOUD-01 Cloud drives
- [ ] CLOUD-02 Sync status
- [ ] NET-01 Network browsing
- [ ] NET-02 Map network drive / disconnect
- [ ] NET-03 Network locations
- [ ] NET-04 FTP/FTPS
- [ ] NET-05 Remembered passwords
- [ ] NET-06 SFTP, SMB, WebDAV
- [ ] DRV-03 Unlock encrypted drives
- [ ] DRV-05 Phones and cameras
- [ ] TRASH-04 Recycle Bin size and menu
- [ ] TRASH-07 Recycle Bin properties (size limit)

**Properties**
- [ ] PROP-06 Compress contents (where supported)
- [ ] PROP-07 Album cover
- [ ] PROP-08 Shortcut page
- [ ] PROP-09 Library page
- [ ] PROP-10 Details page (all properties, editing)
- [ ] PROP-11 Security page (permissions and ACLs)
- [ ] PROP-12 Custom folder icon
- [ ] PROP-14 Hashes page

**Settings**
- [ ] SET-GEN-05 Switch to new tabs
- [ ] SET-GEN-07 Dual-pane settings
- [ ] SET-GEN-08 Context-menu switches
- [ ] SET-GEN-09 Scrolling options
- [ ] SET-APP-03 Background colour
- [ ] SET-APP-04 Background picture
- [ ] SET-APP-05 Font choice
- [ ] SET-APP-06 Tab actions
- [ ] SET-APP-07 Shelf button
- [ ] SET-APP-08 Status-center button visibility
- [ ] SET-APP-09 Toolbar visibility and customisation
- [ ] SET-APP-11 Per-area colours
- [ ] SET-LAY-04 Default grouping
- [ ] SET-FLD-03 Protected operating-system files
- [ ] SET-FLD-04 Show alternate streams
- [ ] SET-FLD-07 Tick boxes
- [ ] SET-FLD-09 Open folders in new tab
- [ ] SET-FLD-12 Hover select, double-click up, previous folder
- [ ] SET-FLD-14 Folder sizes
- [ ] SET-FLD-15 Natural-language search
- [ ] SET-FLD-16 Folder aliases
- [ ] SET-ACT-01 Change shortcuts
- [ ] SET-TAG-01 Tags page
- [ ] SET-DEV-01 Code-editor settings
- [ ] SET-ADV-01 Export/import, edit settings file
- [ ] SET-ADV-05 Thumbnail cache settings
- [ ] SET-ADV-06 Show flatten options
- [ ] SET-ABT-01 About page

**Look and first run**
- [ ] THEME-09 High contrast
- [ ] FIRST-02 What's new after updates
- [ ] FIRST-04 Running-as-root and lost-attributes warnings
