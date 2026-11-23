# Files on Linux: the inventory and porting plan

The owner chose this on 2026-11-23: NeoDesk ports the Windows file manager **Files** (files-community/Files,
C#/WinUI 3, MIT + MPL-2.0) to a **native Rust + GTK 4 program**. It is a real port, not a look-alike. Files'
features, views, settings and Fluent look are recreated faithfully, the way NeoDesk ported its own Python code to
Rust: Files' C# is the specification and is translated; it is never run in the product. Read
[`BRIEF.md`](BRIEF.md), `PLAN.md` ("Definition of done: the certification standard", "Native rewrite") and
`AGENTS.md` first. This document is research and planning only; no port code exists yet.

Owner decisions already made:

- 2026-11-23: a native port inside NeoDesk.
- 2026-11-23: **no git integration.** Files' git features appear in the inventory as "dropped by the owner", with
  no mapping, no phase and no questions about them. libgit2 is not part of the plan.

Everything else that needs the owner is in [Decisions needed](#decisions-needed) (Q1 to Q24).

## Contents

1. [Reference source](#reference-source)
2. [How to read the inventory](#how-to-read-the-inventory)
3. [Inventory and mapping](#inventory-and-mapping), grouped by area
4. [Keyboard shortcuts](#keyboard-shortcuts)
5. [Back-end map](#back-end-map): Linux and NeoDesk building blocks
6. [Decisions needed](#decisions-needed)
7. [Look and verification](#look-and-verification)
8. [Licensing and attribution](#licensing-and-attribution)
9. [Architecture and crate layout](#architecture-and-crate-layout)
10. [Phases](#phases), including when Thunar is replaced
11. [Optional extras: the pruning checklist](#optional-extras-the-pruning-checklist)

## Reference source

- Repository: `https://github.com/files-community/Files`, default branch, commit
  `802ee6831f6882880c5d0613ddab67bd17d3965f` (2026-11-23; package version 4.3.3.0). Every path below is relative
  to that commit's `src/`.
- Size: 1 205 C# files (about 147 500 lines) and 94 XAML files (about 30 200 lines); 1 530 English strings in
  `Files.App/Strings/en-US/Resources.resw`; 199 commands generated from `Files.App/Actions/`. Much of the C# is
  Windows interop (Win32, COM, the Shell, WinRT out-of-process servers) that is replaced, not translated.
- Projects: `Files.App` (the app), `Files.App.Controls` (Omnibar, BreadcrumbBar, Sidebar, ThemedIcon,
  AdaptiveGridView, Toolbar, GridSplitter), `Files.Storage` (Win32 storage interop), `Files.App.Server`
  (out-of-process server: drives, recycle bin, cloud detection, tags database, tray, icons), `Files.Shared`,
  `Files.App.BackgroundTasks` (store update task), `Files.App.Launcher` and `Files.App.OpenDialog`/`SaveDialog`
  (C++ hooks that replace Explorer and the Windows file pickers), `Files.SourceGenerators`.
- The reference copy is **not kept** (it was fetched to `~/.cache/neodesk-tests/files-src` for this inventory and
  deleted afterwards). Each phase fetches the same pinned commit again, read-only, outside the repository:

  ```sh
  mkdir -p ~/.cache/neodesk-tests/files-src
  curl -sL https://codeload.github.com/files-community/Files/tar.gz/802ee6831f6882880c5d0613ddab67bd17d3965f \
    | tar -xz -C ~/.cache/neodesk-tests/files-src --strip-components=1
  ```

  Moving the pin to a newer Files commit is a deliberate step: diff the two commits, update this inventory, then
  port the differences.

## How to read the inventory

Each row is one thing a user can see or do.

- **ID**: area prefix and number. Ids are stable; a dropped feature keeps its id.
- **What it is**: one plain-English line a non-developer can judge.
- **Tier**:
  - **Core**: the file manager does not work without it. Phase 1 delivers it.
  - **Optional**: an extra that can be cut without breaking anything else. Everything optional is also listed in
    the [pruning checklist](#optional-extras-the-pruning-checklist), so the owner can cut in one pass.
- **Files source**: where it lives in Files (relative to `src/`; `App/` means `Files.App/`, `Controls/` means
  `Files.App.Controls/`, `Server/` means `Files.App.Server/`).
- **On Linux / in NeoDesk**: what the port uses.
- **Class**:
  - **Direct**: the same behaviour is available natively.
  - **Adapted**: Linux has an equivalent that behaves slightly differently; the row says how.
  - **Windows-only**: no meaningful Linux counterpart. The row proposes drop, substitute or emulate, and points to
    the owner's question (`→ Qn`).
  - **Dropped (owner)**: the owner has already removed it.

## Inventory and mapping

### 1. Window and app lifetime (WIN)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| WIN-01 | The main window, with tabs drawn in the title bar and empty title-bar space for dragging the window | Core | `App/MainWindow.xaml(.cs)`, `App/Views/MainPage.xaml` | GTK 4 client-side title bar: the tab strip inside a `GtkWindowHandle` | Direct |
| WIN-02 | Minimise, maximise and close buttons at the top right | Core | `App/MainWindow.xaml.cs` (WinUI caption buttons) | Close and maximise work under Hyprland; Hyprland has no minimise (→ Q19) | Adapted |
| WIN-03 | Only one copy of Files runs; opening a folder from elsewhere adds a tab to the open window (setting) | Core | `App/Program.cs`, `GeneralSettingsService.OpenTabInExistingInstance` | `GtkApplication` single instance over D-Bus; the setting chooses tab or window | Direct |
| WIN-04 | Open a new window (Ctrl+N) | Core | `Actions/Navigation/NewWindowAction.cs` | Same | Direct |
| WIN-05 | Full screen (F11) | Optional | `Actions/Global/ToggleFullScreenAction.cs` | `gtk_window_fullscreen`; Hyprland honours it | Direct |
| WIN-06 | Compact overlay: a small window that stays on top of others (Ctrl+Alt+Up / Ctrl+Alt+Down / F12) | Optional | `Actions/Global/{Enter,Exit,Toggle}CompactOverlayAction.cs` | Float, pin and resize the window through NeoDesk's compositor backend (`neodesk-services::compositor`) | Adapted |
| WIN-07 | Splash screen while Files starts | Optional | `App/Views/SplashScreenPage.xaml` | Not needed with a resident process (opens in milliseconds); propose drop | Adapted |
| WIN-08 | Reopens the tabs from last time, and recovers tabs after a crash | Core | `GeneralSettingsService.{ContinueLastSessionOnStartUp,LastSessionTabList,LastCrashedTabList}` | Same, stored under `$XDG_STATE_HOME/neodesk/files/` | Direct |
| WIN-09 | Keeps running after the last window closes, with a tray icon and a "still running" notification; can start at login | Optional | `GeneralSettingsService.{CloseToBackground,ShowSystemTrayIcon}`, `Server/Tray/`, `AppSettingsService.ShowBackgroundRunningNotification` | A resident process started by a systemd user unit (NeoDesk's warm-start model); the tray icon through StatusNotifierItem, shown by NeoDesk's bar; the notification through mako (→ Q20) | Adapted |
| WIN-10 | Becomes the default file manager instead of Explorer | Core | `App/Views/Settings/AdvancedPage.xaml`, `Files.App.Launcher/` | `inode/directory` default in `mimeapps.list`, the `org.freedesktop.FileManager1` D-Bus service and the Super+F bind, set by `neodesk migrate` (see Phase 1 switch-over) | Adapted |
| WIN-11 | Replaces the Windows Open and Save dialogs in other apps (experimental) | Optional | `Files.App.OpenDialog/`, `Files.App.SaveDialog/`, `AdvancedPage.xaml` | An `xdg-desktop-portal` FileChooser back end (`org.freedesktop.impl.portal.FileChooser`) drawn with the Files look; large (→ Q21) | Adapted |
| WIN-12 | Log file, and commands to open it or its folder (Ctrl+. / Ctrl+Shift+.) | Optional | `Actions/Open/OpenLogFile{,Location}Action.cs` | Log under `$XDG_STATE_HOME/neodesk/files/`; also the journal | Adapted |
| WIN-13 | Help (F1) opens the Files documentation website | Optional | `Actions/Global/OpenHelpAction.cs` | Opens files.community docs in the browser; NeoDesk's own docs do not cover it (→ Q22) | Adapted |
| WIN-14 | Jump list: recent and pinned folders on the Windows taskbar icon | Optional | `Server/Catalogs/JumpListCatalog.cs`, `Server/Services/JumpListService.cs` | No taskbar jump lists; drop | Windows-only |

### 2. Tabs (TAB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TAB-01 | Tab strip: each tab shows the folder's icon and name and a close button; a + button adds a tab | Core | `App/UserControls/TabBar/TabBar.xaml`, `App/Styles/TabBarStyles.xaml` | GTK widgets styled from the XAML | Direct |
| TAB-02 | New tab (Ctrl+T), close tab (Ctrl+W, Ctrl+F4, middle click) | Core | `Actions/Navigation/{NewTab,CloseSelectedTab}Action.cs` | Same | Direct |
| TAB-03 | Next and previous tab (Ctrl+Tab, Ctrl+Shift+Tab); Ctrl+1 to Ctrl+9 jump to a tab | Core | `Actions/Navigation/{Next,Previous}TabAction.cs`, `App/ViewModels/MainPageViewModel.cs` | Same | Direct |
| TAB-04 | Reopen the last closed tab (Ctrl+Shift+T) | Core | `Actions/Navigation/ReopenClosedTabAction.cs` | Same | Direct |
| TAB-05 | Duplicate the current tab (Ctrl+Shift+K) | Optional | `Actions/Navigation/DuplicateSelectedTabAction.cs` | Same | Direct |
| TAB-06 | Tab right-click menu: close other tabs, close tabs to the left or right, move the tab to a new window | Optional | `TabBar.xaml`, `Actions/Navigation/Close*SelectedAction.cs` | Same | Direct |
| TAB-07 | Close all tabs (Ctrl+Shift+W) | Optional | `Actions/Navigation/CloseAllTabsAction.cs` | Same | Direct |
| TAB-08 | Drag tabs to reorder them; drag a tab out to make a new window; drop a tab on another window | Optional | `TabBar.xaml.cs` | GTK 4 drag and drop; all windows live in one process, so a tab moves between windows in-process | Adapted |
| TAB-09 | Hold dragged files over a tab to switch to it | Optional | `TabBar.xaml.cs` | GTK drop target with a hover timer | Direct |
| TAB-10 | Tab actions menu ("…"): new window, compact overlay, split pane, arrange panes, close pane (setting shows or hides it) | Optional | `TabBar.xaml`, `AppearanceSettingsService.ShowTabActions` | Same | Direct |
| TAB-11 | Scroll over the tab strip to switch tabs, with a "reverse direction" setting | Optional | `GeneralSettingsService.ReverseTabScrollDirection` | GTK scroll controller | Direct |

### 3. Navigation bar and Omnibar (NAV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| NAV-01 | Back and Forward buttons; right-click or hold shows the history list | Core | `App/UserControls/NavigationToolbar.xaml`, `Actions/Navigation/Navigate{Back,Forward}Action.cs` | Same | Direct |
| NAV-02 | Up one folder (Alt+Up) and Refresh (F5, Ctrl+R) | Core | `Navigate{Up}Action.cs`, `Actions/Content/RefreshItemsAction.cs` | Same | Direct |
| NAV-03 | Mouse back/forward buttons and Backspace go back and forward | Core | `NavigateBackAction.cs`, `NavigateForwardAction.cs` | GTK button 8/9 events | Direct |
| NAV-04 | The address bar shows the location as clickable steps ("breadcrumbs"); a chevron after each step lists its subfolders; long paths fold into "…" | Core | `Controls/BreadcrumbBar/`, `Controls/Omnibar/` | Translated control | Direct |
| NAV-05 | Click the address bar or press Ctrl+L / Alt+D to type a path, with folder suggestions and recent paths | Core | `Actions/Global/EditPathAction.cs`, `App/ViewModels/UserControls/NavigationToolbarViewModel.cs` | Same; paths are Linux paths and URIs (`~`, `smb://`, `sftp://`, `ftp://`, `trash:///`) | Adapted |
| NAV-06 | Typing a folder alias (e.g. "downloads") or a special page name (Home, Settings) goes there | Optional | `Actions/Global/GoToFolderAliasAction.cs`, `NavigationToolbarViewModel.cs` | Same; default aliases come from the XDG user directories | Direct |
| NAV-07 | Command palette (Ctrl+Shift+P): type to find and run any command, with its shortcut shown | Optional | `Actions/Open/OpenCommandPaletteAction.cs`, Omnibar command-palette mode | Same | Direct |
| NAV-08 | Search mode of the address bar (see SRCH) | Core | Omnibar search mode | See SRCH | Direct |
| NAV-09 | Status center button with a progress ring while files are copied (see STAT) | Core | `NavigationToolbar.xaml` | See STAT | Direct |
| NAV-10 | Button in the address bar that opens the Shelf (setting) | Optional | `AppearanceSettingsService.ShowShelfPaneToggleButton` | Same | Direct |
| NAV-11 | "Update Files" button when a new version is available | Optional | `NavigationToolbar.xaml` (`UpdateFiles`), `App/Services/App/AppUpdate*` | The brief forbids update checks; drop | Windows-only |
| NAV-12 | Show-sidebar button when the sidebar is collapsed | Core | `NavigationToolbar.xaml` (`ToggleSidebar`) | Same | Direct |
| NAV-13 | Windows network paths (`\\server\share`) and drive letters in the address bar | Core | `NavigationToolbarViewModel.cs` | Linux paths; `\\server\share` typed by habit is turned into `smb://server/share` | Adapted |

### 4. Command toolbar (TB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TB-01 | "New" menu: new folder, new file of a chosen type, new shortcut (Ctrl+Shift+I opens it) | Core | `Actions/FileSystem/AddItemAction.cs`, `App/Dialogs/AddItemDialog.xaml`, `Server/Caching/ShellNewRegistryMonitor.cs` | File types come from `~/Templates` (XDG templates folder) instead of the Windows "ShellNew" registry; shortcut → Q15 | Adapted |
| TB-02 | Buttons for Cut, Copy, Paste, Rename, Share, Delete, Properties | Core | `App/UserControls/Toolbar.xaml`, `App/Data/Items/ToolbarSections.cs` | Same (Share → Q17) | Direct |
| TB-03 | Extra buttons that appear for the selection: extract for archives, rotate and set-as-background for pictures, play all for media, install for fonts, run for PowerShell scripts, install for drivers and certificates, empty/restore in the Recycle Bin | Optional | `ToolbarSections.cs` (contexts ArchiveFiles, ImageFiles, MediaFiles, FontFiles, PowerShellFiles, DriverFiles, CertificateFiles, RecycleBin) | Same mechanism; each button follows its own row (ARC, OPS, TRASH) | Adapted |
| TB-04 | Sort menu: sort by, ascending/descending, folders first / files first / mixed | Core | `Toolbar.xaml`, `Actions/Display/Sort*.cs` | Same | Direct |
| TB-05 | Group menu: group by, direction, date unit | Optional | `Toolbar.xaml`, `Actions/Display/GroupAction.cs` | Same | Direct |
| TB-06 | Layout menu with a size slider | Core | `Toolbar.xaml`, `Actions/Display/LayoutAction.cs` | Same | Direct |
| TB-07 | Selection menu: select all, invert, clear | Core | `Toolbar.xaml`, `Actions/Content/Selection/` | Same | Direct |
| TB-08 | Filter button (shows the filter box, see SRCH-07) | Optional | `Actions/Show/ToggleFilterHeaderAction.cs` | Same | Direct |
| TB-09 | Button that shows the details/preview pane | Optional | `Actions/Show/ToggleInfoPaneAction.cs` | Same | Direct |
| TB-10 | Customise the toolbar: choose its buttons for each kind of selection; icons only or with labels | Optional | `App/Views/Settings/ToolbarCustomizationPage.xaml`, `Actions/Open/CustomizeToolbarAction.cs`, `AppearanceSettingsService.CustomToolbarItems` | Same | Direct |
| TB-11 | Hide or show the toolbar (Ctrl+Shift+B) | Optional | `Actions/Show/ToggleToolbarAction.cs` | Same | Direct |
| TB-12 | Alt shows letter hints ("key tips") on toolbar and address-bar buttons | Optional | `AccessKey` in `Toolbar.xaml`, `NavigationToolbar.xaml` | GTK has mnemonics but no key-tip overlay; draw Files' key tips ourselves | Adapted |

### 5. Sidebar (SB)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SB-01 | Sidebar with sections; drag its edge to resize (180–500 px); Ctrl+B hides it | Core | `Controls/Sidebar/`, `App/ViewModels/UserControls/SidebarViewModel.cs`, `Actions/Show/ToggleSidebarAction.cs` | Translated control | Direct |
| SB-02 | Sidebar shrinks to icons only, or becomes a pop-over, when the window is narrow | Core | `Controls/Sidebar/SidebarDisplayMode.cs` | Same breakpoints | Direct |
| SB-03 | "Home" entry at the top | Core | `SidebarViewModel.cs` | Same | Direct |
| SB-04 | "Pinned" section (Quick access): pin and unpin folders, drag to reorder | Core | `App/Utils/Global/QuickAccessManager.cs`, `Server/Services/PinnedFoldersService.cs` | GTK bookmarks (`$XDG_CONFIG_HOME/gtk-3.0/bookmarks`), shared with the GTK file chooser and Thunar (→ Q8) | Adapted |
| SB-05 | The Recycle Bin is pinned on first run | Core | `QuickAccessManager.cs` (`IsFirstRun`) | Trash (`trash:///`) pinned on first run | Adapted |
| SB-06 | "Libraries" section (hidden by default): Windows libraries that merge several folders | Optional | `SidebarViewModel.cs`, `App/Utils/Library/` | No libraries on Linux; propose drop (→ Q14) | Windows-only |
| SB-07 | "Drives" section: disks and USB sticks with an eject button | Core | `Server/Catalogs/DriveCatalog.cs`, `Server/Services/DriveService.cs` | GIO volume monitor (udisks2): volumes, mounts, eject | Adapted |
| SB-08 | "Cloud drives" section (see CLOUD) | Optional | `SidebarViewModel.cs` | See CLOUD | Adapted |
| SB-09 | "Network" section (see NET) | Optional | `SidebarViewModel.cs` | See NET | Adapted |
| SB-10 | "WSL" section: Linux distributions installed in Windows | Optional | `SidebarViewModel.cs`, `App/Utils/Global/WSLDistroManager.cs` | Meaningless on Linux; drop (→ Q14) | Windows-only |
| SB-11 | "Tags" section (see TAG) | Optional | `SidebarViewModel.cs` | See TAG | Adapted |
| SB-12 | Each section can be hidden from its right-click menu, and remembers whether it is expanded | Core | `GeneralSettingsService.{Show,Is…Expanded}*Section` | Same | Direct |
| SB-13 | Right-click menu on sidebar items: open in new tab/window/pane, copy, pin/unpin, properties, eject, open in terminal, format, storage sense, manage tags, empty/restore Recycle Bin | Core | `SidebarViewModel.cs`, `Actions/*FromSidebar*` | Same entries minus the Windows-only ones | Adapted |
| SB-14 | Drop files on a sidebar item to move, copy or link them; drop a folder on "Pinned" to pin it | Optional | `SidebarViewModel.cs` (`MoveToFolder`, `LinkToFolder`, `CopyToFolder` captions) | GTK drop targets | Direct |
| SB-15 | Settings button at the bottom | Core | `App/Views/MainPage.xaml` | Same | Direct |
| SB-16 | Middle click or Ctrl+click opens an item in a new tab | Core | `SidebarViewModel.cs` | Same | Direct |

### 6. Home page (HOME)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| HOME-01 | Home page made of widgets; each widget can be shown or hidden and folded | Core | `App/Views/HomePage.xaml`, `GeneralSettingsService.Show*Widget`, `*WidgetExpanded` | Same | Direct |
| HOME-02 | Quick access widget: pinned folders as cards | Core | `App/UserControls/Widgets/QuickAccessWidget.xaml` | Same data as SB-04 | Adapted |
| HOME-03 | Drives widget: each drive with a capacity bar; the bar turns red above 90 % full | Core | `App/UserControls/Widgets/DrivesWidget.xaml` | GIO filesystem info (`filesystem::size`, `::free`) | Direct |
| HOME-04 | Network locations widget, with "Map network drive" | Optional | `NetworkLocationsWidget.xaml` | See NET-02, NET-03 | Adapted |
| HOME-05 | Tags widget: tags and their files | Optional | `FileTagsWidget.xaml` | See TAG | Adapted |
| HOME-06 | Recent files widget: remove one, clear all | Optional | `RecentFilesWidget.xaml`, `RecentFilesWidgetViewModel.cs` | GTK recent files (`$XDG_DATA_HOME/recently-used.xbel`), shared with every GTK app | Adapted |
| HOME-07 | Right-click menus on widget cards: open in new tab/window/pane, pin, properties, eject, open file location | Core | `App/ViewModels/UserControls/Widgets/*.cs` | Same minus Windows-only entries | Adapted |

### 7. Layouts (VIEW)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| VIEW-01 | Details layout: rows with column headers | Core | `App/Views/Layouts/DetailsLayoutPage.xaml`, `DetailsLayoutRowPanel.cs` | `GtkColumnView` styled from the XAML | Direct |
| VIEW-02 | Details sizes: compact, small, medium, large, extra large (icons 16/16/20/24/32 px) | Core | `App/Helpers/Layout/LayoutSizeKindHelper.cs`, `DetailsViewSizeKind` | Same values | Direct |
| VIEW-03 | List layout, five sizes | Optional | `GridLayoutPage.xaml` (list mode), `ListViewSizeKind` | `GtkGridView` in list arrangement | Direct |
| VIEW-04 | Cards layout: icon with name and details beside it, four sizes | Optional | `GridLayoutPage.xaml` (cards mode), `CardsViewSizeKind` | `GtkGridView` | Direct |
| VIEW-05 | Grid layout (big icons), twelve sizes from small to extra large | Core | `GridLayoutPage.xaml`, `Controls/AdaptiveGridView/`, `GridViewSizeKind` | `GtkGridView` | Direct |
| VIEW-06 | Columns layout: each folder opens in a new column to the right (Miller columns), five sizes; one click opens folders | Optional | `App/Views/Layouts/ColumnsLayoutPage.xaml`, `ColumnLayoutPage.xaml`, `Controls/BladeView/` | A horizontal row of `GtkListView`s | Direct |
| VIEW-07 | Adaptive layout: picks grid for folders that are mostly pictures/videos (over 60 % of the first 200 items), details otherwise | Optional | `App/Helpers/Layout/AdaptiveLayoutHelpers.cs` | Same rule; the Windows `desktop.ini` hint is ignored | Adapted |
| VIEW-08 | Switch layouts with Ctrl+Shift+1…6; change size with Ctrl+plus/minus or Ctrl+mouse wheel | Core | `Actions/Display/LayoutAction.cs` | Same | Direct |
| VIEW-09 | Layout, sort and grouping remembered per folder, or one setting for all folders | Core | `App/Helpers/Layout/LayoutPreferencesManager.cs`, `LayoutSettingsService.SyncFolderPreferencesAcrossDirectories` | Per-folder preferences in SQLite under `$XDG_STATE_HOME/neodesk/files/` | Adapted |
| VIEW-10 | "Gallery" layout | — | not present | Files has no gallery layout at the pinned commit (the old Tiles layout became Cards); nothing to port | — |
| VIEW-11 | Messages for an empty folder, no search results, or a location that cannot be reached | Core | `App/UserControls/FolderEmptyIndicator.xaml`, `LocationUnavailableIndicator.xaml` | Same | Direct |
| VIEW-12 | Thumbnails for pictures, videos and documents (setting) | Core | `App/Services/Storage/StorageCacheService.cs`, `IconCacheService.cs`, `FoldersSettingsService.ShowThumbnails` | freedesktop thumbnail cache (`~/.cache/thumbnails`, shared with Thunar) filled by the installed thumbnailers (glycin for images, Papers for PDF; no video thumbnailer is installed: → Q12) | Adapted |
| VIEW-13 | Tick boxes on items when selecting (setting) | Optional | `FoldersSettingsService.ShowCheckboxesWhenSelectingItems` | Same | Direct |
| VIEW-14 | Hidden items drawn faded (40 % opacity) | Core | `Constants.UI.DimItemOpacity` | Same | Direct |
| VIEW-15 | Cloud sync status icons on items | Optional | `App/Utils/Cloud/CloudDriveSyncStatus*.cs` | No common Linux API for sync state; drop (→ Q14) | Windows-only |
| VIEW-16 | Type the start of a name to jump to that item | Core | `App/Views/Layouts/BaseLayoutPage.cs` | Same | Direct |
| VIEW-17 | Keyboard and mouse selection: arrows, Shift/Ctrl ranges, Ctrl+Space toggles, drag a rectangle to select | Core | `BaseGroupableLayoutPage.cs`, `Actions/Content/Selection/ToggleSelectAction.cs` | Same | Direct |
| VIEW-18 | Rename in place (F2, or click a selected name) with a warning when the extension changes | Core | `Actions/FileSystem/RenameAction.cs`, `FoldersSettingsService.ShowFileExtensionWarning` | Same | Direct |
| VIEW-19 | One or two clicks to open, separately for files and folders, mouse and touch (setting) | Core | `FoldersSettingsService.OpenFilesWithSingleClick` etc., `SingleClickOpenMode` | GTK tells pointer types apart (`GdkInputSource`) | Direct |
| VIEW-20 | Select items by hovering (setting) | Optional | `FoldersSettingsService.SelectFilesOnHover` | Same | Direct |
| VIEW-21 | Double-click empty space to go up a folder (setting) | Optional | `FoldersSettingsService.DoubleClickToGoUp` | Same | Direct |
| VIEW-22 | After going up, the folder you came from is selected and scrolled into view (setting) | Core | `FoldersSettingsService.ScrollToPreviousFolderWhenNavigatingUp` | Same | Direct |
| VIEW-23 | Smooth scrolling (setting) | Optional | `GeneralSettingsService.EnableSmoothScrolling` | GTK kinetic scrolling on or off | Adapted |
| VIEW-24 | Middle click on a folder opens it in a new tab; middle-button drag scrolls | Optional | `App/Extensions/ScrollViewerMiddleClickExtensions.cs` | Same | Direct |

### 8. Columns of the Details layout (COL)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| COL-01 | Name, Date modified, Type and Size columns | Core | `DetailsLayoutPage.xaml`, `LayoutSettingsService.*ColumnWidth`, `Show*Column` | GIO file info | Direct |
| COL-02 | Date created and Tags columns | Optional | same | Date created from `statx` (`time::created`); Tags see TAG | Direct |
| COL-03 | Show, hide, resize and drag columns to reorder; "Size all columns to fit"; "Set as default" | Core | `DetailsLayoutPage.xaml`, `Actions/Display/AutoFitColumnsAction.cs`, `App/UserControls/DataGridHeader.xaml` | Same | Direct |
| COL-04 | Recycle Bin columns: Original location, Date deleted | Core | same | `trash::orig-path`, `trash::deletion-date` | Direct |
| COL-05 | Search results column: Path | Core | same | Same | Direct |
| COL-06 | Sync status column | Optional | same | Drop with VIEW-15 (→ Q14) | Windows-only |
| COL-07 | "More columns" from the Windows property system (dimensions, duration, artist, camera …), sortable and groupable | Optional | `App/Utils/Shell/ShellFolderColumns.cs`, `ShellPropertyCatalog.cs`, `ShellPropertyReader.cs` | A fixed catalogue of properties Linux can read: media through GStreamer's discoverer, picture metadata (EXIF), audio tags (→ Q16) | Adapted |
| COL-08 | Auto-size columns setting | Optional | `LayoutSettingsService.AutoSizeColumnsInDetailsLayout` | Same | Direct |
| COL-09 | Git columns (status, last commit date/message/author/SHA) | — | `LayoutSettingsService.Git*` | Dropped by the owner (2026-11-23) | Dropped (owner) |

### 9. Sorting and grouping (SORT)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SORT-01 | Sort by name, date modified, size or type, ascending or descending, with "natural" number order (file2 before file10) | Core | `App/Utils/Storage/Collection/SortingHelper.cs`, `App/Helpers/NaturalStringComparer.cs` | Translated (the comparer is pure C#) | Direct |
| SORT-02 | Sort by date created, tag, original folder, date deleted, path, or a "more columns" property | Optional | `SortOption` | Same, with COL-07's catalogue | Direct |
| SORT-03 | Folders first, files first, or mixed | Core | `Actions/Display/Sort{Folders,Files}First*.cs` | Same | Direct |
| SORT-04 | Group by name, dates (year/month/day), size, type, tag, original folder, date deleted, folder path or a property; groups have headers | Optional | `App/Utils/Storage/Collection/GroupingHelper.cs`, `Actions/Display/GroupAction.cs` | Translated | Direct |
| SORT-05 | Default sort and grouping come from Settings › Layout | Core | `LayoutSettingsService.Default*` | Same | Direct |

### 10. Panes (PANE)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| PANE-01 | Two folders side by side or one above the other (Alt+Shift+V / Alt+Shift+H; Ctrl+Shift+S toggles); only when the window is at least 750 px wide | Optional | `App/Views/ShellPanesPage.xaml(.cs)`, `Actions/Navigation/SplitPane*.cs`, `Actions/Show/ToggleDualPaneAction.cs` | `GtkPaned` | Direct |
| PANE-02 | Arrange panes vertically or horizontally; close the active pane (Ctrl+Alt+W); jump to the other pane (Ctrl+Shift+Right) | Optional | `Actions/Navigation/{ArrangePanes*,CloseActivePane,FocusOtherPane}.cs` | Same | Direct |
| PANE-03 | Open an item in the other pane or a new pane; show the current folder in the other pane | Optional | `Actions/Navigation/OpenIn{Other,New}Pane/`, `OpenCurrentFolderInOtherPane/` | Same | Direct |
| PANE-04 | Settings: new tabs always open with two panes; default split direction | Optional | `GeneralSettingsService.{AlwaysOpenDualPaneInNewTab,ShellPaneArrangementOption}` | Same | Direct |

### 11. Details and preview pane (INFO, PREV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| INFO-01 | A pane at the right (or bottom when narrow), resizable, with "Details" and "Preview" tabs (Ctrl+Alt+I) | Optional | `App/UserControls/Pane/InfoPane.xaml`, `InfoPaneSettingsService` | Same | Direct |
| INFO-02 | Details tab: thumbnail, name, type, size, dates, properties, tags with an edit button, drive space, a Properties button | Optional | `InfoPane.xaml`, `App/ViewModels/UserControls/InfoPaneViewModel.cs`, `Assets/Resources/PreviewPanePropertiesInformation.json` | GIO file info plus the COL-07 catalogue | Adapted |
| PREV-01 | Picture preview | Optional | `App/UserControls/FilePreviews/ImagePreview.xaml` | `GdkTexture` via glycin (already installed) | Direct |
| PREV-02 | Video and audio preview with play controls; volume remembered | Optional | `MediaPreview.xaml`, `InfoPaneSettingsService.MediaVolume` | `GtkMediaFile` (GStreamer) | Direct |
| PREV-03 | Text preview (first 10 000 characters; files up to 500 KB are tried as text) | Optional | `TextPreview.xaml`, `Constants.PreviewPane` | Same limits | Direct |
| PREV-04 | Code preview with syntax colours | Optional | `CodePreview.xaml` | GtkSourceView 5 (installed); colours differ slightly from Files' ColorCode | Adapted |
| PREV-05 | Markdown preview | Optional | `MarkdownPreview.xaml`, `App/Styles/TransparentMarkdownTextBlock.xaml` | A Markdown parser rendered into a GTK text view | Adapted |
| PREV-06 | PDF preview (first 10 pages) | Optional | `PDFPreview.xaml` | poppler-glib (installed) | Direct |
| PREV-07 | HTML preview in a web view | Optional | `HtmlPreview.xaml` | Needs WebKitGTK 6 (not installed) or shows the source (→ Q18) | Adapted |
| PREV-08 | Rich text (RTF) preview | Optional | `RichTextPreview.xaml` | No light native renderer; show the text (→ Q18) | Adapted |
| PREV-09 | Folder preview: thumbnail and item counts | Optional | `FolderPreview.xaml` | Same | Direct |
| PREV-10 | Previews by Windows' installed preview handlers (Office documents and others) | Optional | `ShellPreview.xaml`, `App/Utils/Shell/PreviewHandler.cs` | Substitute: the largest freedesktop thumbnail (→ Q18) | Windows-only |
| PREV-11 | "Download cloud item to preview" button for online-only files | Optional | `InfoPane.xaml` (`PreviewPaneLoadCloudItemButton`) | Drop with VIEW-15 | Windows-only |
| PREV-12 | Space opens a quick-look window through QuickLook, PowerToys Peek or Seer (third-party Windows apps) | Optional | `Actions/Content/PreviewPopup/LaunchPreviewPopupAction.cs`, `App/Services/PreviewPopupProviders/` | Substitute: a built-in quick-look window that reuses PREV-01…09, and NeoDesk's viewer for pictures (→ Q18) | Windows-only |

### 12. Shelf (SHELF)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SHELF-01 | A side pane where you drop files from different folders to collect them, then copy, cut or delete them all; clear it | Optional | `App/UserControls/Pane/ShelfPane.xaml`, `Actions/Shelf/`, `Actions/Show/ToggleShelfPaneAction.cs` | Same | Direct |

### 13. Status bar and status center (STAT)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| STAT-01 | Status bar: number of items (total, or files and folders separately) and the selection's count and size | Core | `App/UserControls/StatusBar.xaml`, `AppearanceSettingsService.{ShowStatusBar,StatusBarItemCountFormat}` | Same | Direct |
| STAT-02 | Status bar encoding picker for zip files whose names are not UTF-8 | Optional | `StatusBar.xaml` (ZIP encoding selector) | Same through the archive back end (see ARC) | Direct |
| STAT-03 | Status bar git branch, pull, push and sync | — | `StatusBar.xaml` | Dropped by the owner (2026-11-23) | Dropped (owner) |
| STAT-04 | Status center: running and finished copy/move/delete/compress jobs with progress, speed graph, cancel and "clear completed"; a badge on the address bar button; shown always or only while jobs run (setting) | Core | `App/UserControls/StatusCenter/StatusCenter.xaml`, `App/Utils/StatusCenter/`, `AppearanceSettingsService.StatusCenterVisibility` | Same; progress comes from the operations engine (OPS-02) | Direct |
| STAT-05 | First-time tip pointing at the status center | Optional | `AppSettingsService.ShowStatusCenterTeachingTip` | Same | Direct |

### 14. File operations (OPS)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| OPS-01 | Cut, copy and paste through the clipboard; paste into the selected folder (Ctrl+Shift+V) | Core | `Actions/FileSystem/Transfer/`, `PasteItem*Action.cs` | GTK clipboard with `text/uri-list` and `x-special/gnome-copied-files`, so other apps (Thunar, terminals) understand it | Adapted |
| OPS-02 | Copy and move with progress and cancel; when a name exists: make a new name, replace or skip, with "apply to all" and per-item choices | Core | `App/Utils/Storage/Operations/FilesystemOperations.cs`, `FilesystemHelpers.cs`, `App/Dialogs/FilesystemOperationDialog.xaml` | GIO per-file copy/move with progress callbacks; the folder walk is ours (GIO does not copy trees); the dialog is translated | Adapted |
| OPS-03 | Default answer for name conflicts (setting) | Optional | `GeneralSettingsService.ConflictsResolveOption` | Same | Direct |
| OPS-04 | Delete to the Recycle Bin; Shift+Delete deletes for good; confirmation always / only for permanent / never (setting) | Core | `Actions/FileSystem/Delete*.cs`, `FoldersSettingsService.DeleteConfirmationPolicy` | GIO trash (freedesktop trash spec) | Adapted |
| OPS-05 | Undo and redo the last file operations (Ctrl+Z, Ctrl+Y) | Core | `Actions/Global/{Undo,Redo}Action.cs`, `App/Utils/Storage/History/` | Translated | Direct |
| OPS-06 | New folder (Ctrl+Shift+N) and new file | Core | `Actions/FileSystem/Create{Folder,File}Action.cs` | Same | Direct |
| OPS-07 | New folder from the selection (moves the selected items into it) | Optional | `CreateFolderWithSelectionAction.cs` | Same | Direct |
| OPS-08 | Shortcuts: create a shortcut, paste as shortcut, "new shortcut" dialog for a path or web address | Optional | `CreateShortcut*Action.cs`, `PasteItemAsShortcutAction.cs`, `App/Dialogs/CreateShortcutDialog.xaml` | Windows `.lnk` files become symbolic links; web addresses become `.desktop` links (→ Q15) | Adapted |
| OPS-09 | Copy the path of the selection or the folder, with or without quotes (Ctrl+Shift+C, Ctrl+Alt+C) | Core | `Copy{Item,}Path{WithQuotes,}Action.cs` | Same | Direct |
| OPS-10 | Flatten a folder: move everything inside it up into it and remove the empty subfolders | Optional | `FlattenFolderAction.cs` | Same | Direct |
| OPS-11 | Rename many items at once to "Name (1)", "Name (2)" … | Optional | `App/Dialogs/BulkRenameDialog.xaml` | Same | Direct |
| OPS-12 | Names are checked before renaming or creating | Core | `FilesystemHelpers.cs` | Linux forbids only `/` and NUL; FAT/exFAT/NTFS mounts keep Windows' rules (checked by filesystem type) | Adapted |
| OPS-13 | Ask for administrator rights when an operation needs them | Optional | `App/Dialogs/ElevateConfirmDialog.xaml` | GVfs `admin://` back end (installed) authorised by polkit (→ Q14) | Adapted |
| OPS-14 | "File too large for the destination" (FAT32's 4 GB limit) | Core | `App/Dialogs/FileTooLargeDialog.xaml` | Same, from the destination's filesystem type | Direct |
| OPS-15 | Show folder sizes (setting, with a speed warning) | Optional | `FoldersSettingsService.CalculateFolderSizes`, `App/Utils/Storage/Operations/FileSizeCalculator.cs` | Same | Direct |
| OPS-16 | Drag and drop between folders, panes, tabs, the sidebar and other apps; Shift moves, Ctrl copies, Alt links; hovering 1.3 s over a folder opens it | Core | `BaseLayoutPage.cs`, `Constants.DragAndDrop.HoverToOpenTimespan` | GTK 4 drag and drop with `text/uri-list` | Adapted |
| OPS-17 | Alternate data streams: show them, create one | Optional | `CreateAlternateDataStreamAction.cs`, `FoldersSettingsService.AreAlternateStreamsVisible` | NTFS only; drop (→ Q14) | Windows-only |
| OPS-18 | Open with the default app (Enter, double click); programs run | Core | `Actions/FileSystem/OpenItemAction.cs` | GIO default app, launched in a systemd scope by `neodesk-core::launching` | Adapted |
| OPS-19 | "Open with" list and "Choose another app" | Core | `App/Utils/Shell/OpenWithMenu.cs`, `OpenItemWithApplicationPickerAction` | Desktop entries for the content type (`neodesk-core::desktop_entries`), in a Files-styled picker | Adapted |
| OPS-20 | Open file location (from search results and recent files) | Core | `OpenFileLocationAction.cs` | Same | Direct |
| OPS-21 | Open in a new tab or new window (Ctrl+Alt+Enter) | Core | `Actions/Navigation/OpenInNew{Tab,Window}/` | Same | Direct |
| OPS-22 | Open a terminal in this folder (Ctrl+`) | Core | `Actions/Open/OpenTerminalAction.cs` | The default terminal (kitty) from desktop entries; replaces Thunar's only custom action, "Open Terminal Here" | Adapted |
| OPS-23 | Open a terminal as administrator (Ctrl+Shift+`) | Optional | `OpenTerminalAsAdminAction.cs` | No equivalent worth having; drop (→ Q14) | Windows-only |
| OPS-24 | Edit in Notepad | Optional | `Actions/Open/EditInNotepadAction.cs` | "Edit in text editor": the default `text/plain` app | Adapted |
| OPS-25 | Open the folder in your code editor (configured in Settings › Dev tools) | Optional | `Actions/Open/OpenInIDEAction.cs`, `DevToolsSettingsService.{IDEPath,IDEName,OpenInIDEOption}` | Same; the "git repositories only" option goes with git, so the button shows everywhere | Adapted |
| OPS-26 | Play all selected media in the default player | Optional | `Actions/Content/PlayAllAction.cs` | Same | Direct |
| OPS-27 | Rotate pictures left or right | Optional | `Actions/Content/ImageManipulation/` | Rewrites the file; JPEGs rotated losslessly where possible | Adapted |
| OPS-28 | Set a picture as desktop background, lock-screen background, background slideshow, or Files' own background | Optional | `Actions/Content/Background/` | NeoDesk `[wallpaper]` `image` and `slideshow_folder` (slideshow takes a folder, so the selection's folder is used), hyprlock's background, Files' background setting | Adapted |
| OPS-29 | Install a font | Optional | `Actions/Content/Install/InstallFontAction.cs` | Copy to `$XDG_DATA_HOME/fonts` and run `fc-cache` (→ Q14) | Adapted |
| OPS-30 | Install a driver (.inf) | Optional | `InstallInfDriverAction.cs` | Drop (→ Q14) | Windows-only |
| OPS-31 | Install a certificate | Optional | `InstallCertificateAction.cs` | Drop (→ Q14) | Windows-only |
| OPS-32 | Run as administrator; run as another user | Optional | `Actions/Content/Run/RunAs*.cs` | Drop (→ Q14) | Windows-only |
| OPS-33 | Run with PowerShell | Optional | `RunWithPowershellAction.cs` | Drop (→ Q14) | Windows-only |
| OPS-34 | Share with the Windows share sheet | Optional | `Actions/Content/Share/ShareItemAction.cs` | No Linux share sheet (→ Q17) | Windows-only |
| OPS-35 | "Send to" menu | Optional | `ContentPageContextFlyoutFactory.cs` (`SendTo`) | No Linux "Send to" folder (→ Q17) | Windows-only |
| OPS-36 | Pin to / unpin from Start | Optional | `Actions/Start/` | Drop; NeoDesk's dock pins apps, not folders (→ Q14) | Windows-only |
| OPS-37 | Open the classic Windows Properties dialog | Optional | `OpenClassicPropertiesAction.cs` | Drop (→ Q14) | Windows-only |
| OPS-38 | Format a drive | Optional | `Actions/FileSystem/FormatDrive*.cs` | udisks2 `Format` (polkit), or drop (→ Q14) | Windows-only |
| OPS-39 | Storage Sense / Disk Cleanup | Optional | `Actions/Open/OpenStorageSense*.cs` | Drop (→ Q14) | Windows-only |
| OPS-40 | Turn on / manage BitLocker | Optional | `ContentPageContextFlyoutFactory.cs` (`TurnOnBitLocker`) | Drop; unlocking encrypted (LUKS) drives is DRV-03 | Windows-only |
| OPS-41 | Select all (Ctrl+A), invert, clear, toggle (Ctrl+Space) | Core | `Actions/Content/Selection/` | Same | Direct |

### 15. Context menus (CTX)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| CTX-01 | Right-click on empty space: Layout, Sort by, Group by, Refresh, New, Paste, Open in terminal, Properties, Empty/restore Recycle Bin, close pane | Core | `App/Data/Factories/ContentPageContextFlyoutFactory.cs` | Same entries, Windows-only ones removed | Adapted |
| CTX-02 | Right-click on items: Open, Open with, Open file location, Open in new tab/window/pane/other pane, Set as, Rotate, Cut, Copy, Paste into folder, Paste as shortcut, Copy path, New folder with selection, Create shortcut, Rename, Share, Delete, Properties, Open parent folder, Pin/unpin, Edit tags, Compress, Extract, Flatten, Send to, Edit in text editor, Open in terminal | Core | same | Each entry follows its own OPS/ARC/TAG row | Adapted |
| CTX-03 | Entries added by other Windows programs (shell extensions), loaded after the menu opens ("Loading…"), and Shift+right-click extended entries | Optional | `App/Data/Factories/ShellContextFlyoutHelper.cs`, `App/Utils/Shell/ContextMenu.cs` | No shell-extension system on Linux; drop (→ Q14) | Windows-only |
| CTX-04 | Settings to show or hide 14 context-menu entries | Optional | `GeneralSettingsService.Show*` (OpenInNewTab, …, PinToStart) | Same, minus the toggles of dropped entries | Direct |

### 16. Search (SRCH)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SRCH-01 | Search box (Ctrl+F, F3) that searches the current folder and its subfolders; results appear as a list with a Path column and keep updating | Core | `Actions/Global/SearchAction.cs`, `App/Utils/Storage/Search/FolderSearch.cs`, Omnibar search mode | NeoDesk's file index (`neodesk-indexer`) for names under the indexed folders; a live walk elsewhere, as Files does without the Windows index | Adapted |
| SRCH-02 | Suggestions while typing: matching items and earlier searches | Optional | `GeneralSettingsService.PreviousSearchQueriesList` | Same | Direct |
| SRCH-03 | Search filters (Windows "Advanced Query Syntax"): `kind:`, `ext:`, `date:`, `size:` and others | Optional | `FolderSearch.cs` (AQS pass-through to the Windows index) | A parser for the same filters evaluated on file info; the subset Linux can answer, listed in Phase 3 | Adapted |
| SRCH-04 | Tag search: `tag:Work`, with AND, OR and NOT | Optional | `FolderSearch.cs` (`ParseTagQuery`), `App/Utils/Storage/Search/Tag{Term,QueryExpression}.cs` | Translated; tags from TAG-03 | Direct |
| SRCH-05 | "Natural language" search ("pdfs from last month over 5 MB") using Windows' on-device AI model | Optional | `App/Utils/Storage/Search/NaturalLanguageSearch.cs`, `FoldersSettingsService` (`EnableNaturalLanguageSearch`) | No local model; drop (→ Q14) | Windows-only |
| SRCH-06 | Filter box: narrow the current folder by name as you type (Ctrl+Shift+F) | Optional | `App/Views/Shells/ModernShellPage.xaml` (`FilteringFor`), `ToggleFilterHeaderAction.cs` | Same | Direct |
| SRCH-07 | Search inside Settings | Optional | `App/ViewModels/Settings/SettingsSearchIndexer.cs` | Same | Direct |

### 17. Tags (TAG)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TAG-01 | Tags with a name and colour; four to start with (Home, Work, Photos, Important); create, edit and delete them in Settings › Tags | Optional | `App/Services/Settings/FileTagsSettingsService.cs`, `App/Views/Settings/TagsPage.xaml` | Same | Direct |
| TAG-02 | Add or remove tags on files from the right-click menu or the details pane | Optional | `App/UserControls/Menus/`, `InfoPane.xaml` (`EditTags`), `Actions/Content/Tags/RemoveTagsAction.cs` | Same | Direct |
| TAG-03 | Where tags are kept: on the file itself (an NTFS stream named `files` holding tag ids, comma-separated) plus a database of tagged files by path and file id | Optional | `App/Utils/FileTags/FileTagsHelper.cs`, `FileTagsDatabase.cs`, `Server/Tags/TagCatalog.cs` | An extended attribute on the file (→ Q9) plus a tag table kept by `neodesk-indexer`; filesystems without user xattrs (FAT, exFAT, some network shares) refuse, as Files' error dialog already says | Adapted |
| TAG-04 | Tags column; sort and group by tag | Optional | COL/SORT rows | Same | Direct |
| TAG-05 | Tags section in the sidebar and tags widget on Home; a tag lists every file carrying it | Optional | `SidebarViewModel.cs`, `FileTagsWidget.xaml` | Same, answered by the index | Adapted |
| TAG-06 | Open all items with a tag | Optional | `Actions/Content/Tags/OpenAllTaggedActions.cs` | Same | Direct |
| TAG-07 | Tags are included when settings are exported and imported | Optional | `FileTagsDatabase.{Import,Export}` | Same | Direct |

### 18. Archives (ARC)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| ARC-01 | Quick "Compress to .zip" and "Compress to .7z" | Optional | `Actions/Content/Archives/Compress/` | libarchive (installed, BSD) (→ Q10) | Adapted |
| ARC-02 | "Create archive" dialog: name, format (zip, 7z, tar, gzip), compression level, split into parts, dictionary size, word size, CPU threads, password | Optional | `App/Dialogs/CreateArchiveDialog.xaml`, `App/Services/Storage/StorageArchiveService.cs`, `Archive*` enums | libarchive covers name, formats, level and zip passwords; parts, dictionary and word sizes and 7z passwords need 7-Zip's engine (→ Q10) | Adapted |
| ARC-03 | Extract: dialog (destination, password, name encoding, open when done), "Extract here", "Extract here (smart)" (one top folder → here, else a subfolder), "Extract to name/" (Ctrl+E, Ctrl+Shift+E) | Optional | `Actions/Content/Archives/Decompress/`, `App/Dialogs/DecompressArchiveDialog.xaml` | libarchive | Direct |
| ARC-04 | Open zip files like folders: browse, open and copy out items | Optional | `App/Utils/Storage/StorageItems/ZipStorageFolder.cs`, `ArchiveEntryHelpers.cs` | libarchive read; the archive is a virtual folder | Adapted |
| ARC-05 | Dialog listing items that could not be added to an archive | Optional | `App/Dialogs/CompressSkippedItemsDialog.xaml` | Same | Direct |
| ARC-06 | Recent extraction destinations remembered | Optional | `GeneralSettingsService.PreviousArchiveExtractionLocations` | Same | Direct |

### 19. Git (GIT): dropped by the owner

Dropped on 2026-11-23. Listed so the inventory is complete; no mapping, no phase.

| ID | What it is | Files source | Class |
|---|---|---|---|
| GIT-01 | Git columns in Details (status, last commit date, message, author, SHA) | `LayoutSettingsService.Git*`, `DetailsLayoutPage.xaml` | Dropped (owner) |
| GIT-02 | Branch picker in the status bar: switch, create, delete local and remote branches | `StatusBar.xaml`, `App/Dialogs/AddBranchDialog.xaml` | Dropped (owner) |
| GIT-03 | Pull, push, sync, fetch | `Actions/Git/Git{Pull,Push,Sync,Fetch}Action.cs` | Dropped (owner) |
| GIT-04 | Initialise a repository; clone a repository dialog | `Actions/Git/Git{Init,Clone}Action.cs`, `App/Dialogs/CloneRepoDialog.xaml` | Dropped (owner) |
| GIT-05 | GitHub sign-in (Settings › Dev tools) | `App/Dialogs/GitHubLoginDialog.xaml`, `App/Views/Settings/DevToolsPage.xaml` | Dropped (owner) |
| GIT-06 | Open the repository in the code editor; "git repositories only" option | `Actions/Open/OpenRepoInIDEAction.cs`, `OpenInIDEOption.GitRepos` | Dropped (owner) |
| GIT-07 | Git status-center operations and git icons | `App/Utils/Git/`, `Controls/ThemedIcon/Styles/Icons.Git.xaml` | Dropped (owner) |

### 20. Cloud drives (CLOUD)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| CLOUD-01 | Finds the folders of 25 cloud-sync apps (OneDrive, Google Drive, Dropbox, iCloud, Box, MEGA, Nextcloud, pCloud, Proton Drive, Synology …) and lists them under "Cloud drives" | Optional | `App/Utils/Cloud/`, `Server/Cloud/*CloudDetector.cs` | Detect what Linux has: the sync folders of Linux clients (Nextcloud, ownCloud, Dropbox, MEGA, pCloud, Synology Drive, Seafile …) from their config files, GVfs online-account mounts (Google Drive, OneDrive) and rclone mounts (→ Q12) | Adapted |
| CLOUD-02 | Sync status column and icons (online only, synced, syncing) | Optional | `CloudDriveSyncStatus*.cs` | Same as VIEW-15: drop | Windows-only |

### 21. Network, FTP and SFTP (NET)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| NET-01 | Network section: computers and shared folders on the local network | Optional | `SidebarViewModel.cs`, `App/Services/Storage/` (network) | GVfs `network:///` (installed), which needs `gvfs-smb` and `gvfs-wsdd` or `gvfs-dnssd` to find Windows and Mac shares (→ Q12) | Adapted |
| NET-02 | Mapped network drives; "Map network drive" and "Disconnect" | Optional | `NetworkLocationsWidgetViewModel.cs`, `DrivesWidgetViewModel.cs` | "Connect to server" (type a `smb://`, `sftp://`, `ftp://` or `dav://` address) mounts through GVfs; Disconnect unmounts | Adapted |
| NET-03 | Network locations widget (saved network places) | Optional | `NetworkLocationsWidget.xaml` | GTK bookmarks with remote addresses | Adapted |
| NET-04 | FTP and FTPS in the address bar (`ftp://host`), asking for a user name and password or anonymous login | Optional | `App/Utils/Storage/Helpers/{FtpHelpers,FtpManager}.cs`, `FtpStorage{File,Folder}.cs`, `App/Dialogs/CredentialDialog.xaml` | GVfs `ftp`/`ftps` back ends (installed) with a `GMountOperation` answered by Files' credential dialog | Adapted |
| NET-05 | Passwords remembered | Optional | `App/Helpers/CredentialsHelpers.cs` (Windows Credential Manager) | The GNOME keyring via libsecret, as GVfs stores them | Adapted |
| NET-06 | SFTP, SMB and WebDAV locations | Optional | not in Files (FTP only) | GVfs provides them; allowing them goes beyond Files (→ Q13) | Adapted |

### 22. Recycle Bin (TRASH)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| TRASH-01 | The Recycle Bin as a folder: deleted items with original location and date deleted | Core | `Server/Catalogs/RecycleBinCatalog.cs`, `Server/Services/RecycleBinService.cs` | GIO `trash:///`, which merges the home trash and each drive's `.Trash-UID` | Adapted |
| TRASH-02 | Restore the selection, or restore everything | Core | `Actions/FileSystem/Restore{,All}RecycleBinAction.cs` | Move back to `trash::orig-path` (GIO has no restore call; Nautilus does the same), with the conflict dialog if the place is taken | Adapted |
| TRASH-03 | Empty the Recycle Bin, with confirmation | Core | `Actions/FileSystem/EmptyRecycleBinAction.cs` | GIO deletes each `trash:///` child | Direct |
| TRASH-04 | Recycle Bin size and item count, and its right-click menu in the sidebar | Optional | `SidebarViewModel.cs`, `RecycleBinInfo` | Sizes from the trash directories (`directorysizes` cache where present) | Adapted |
| TRASH-05 | The view updates when something is deleted elsewhere | Core | `RecycleBinCatalog.cs` | `GFileMonitor` on `trash:///` | Direct |
| TRASH-06 | When an item cannot go to the bin (e.g. on some USB drives), ask to delete it for good | Core | `FilesystemOperations.cs` | GIO's "trash not supported" error leads to the same question | Adapted |

### 23. Drives and devices (DRV)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| DRV-01 | Eject / safely remove | Core | `DriveService.cs`, sidebar and widget menus | GIO `GMount` eject/unmount (udisks2) | Adapted |
| DRV-02 | A drive that is plugged in but not mounted opens on click | Core | — (Windows mounts everything) | GIO `GVolume` mount on demand | Adapted |
| DRV-03 | Encrypted drives ask for their password | Optional | BitLocker handled by Windows | LUKS password through `GMountOperation`, in a Files-styled dialog | Adapted |
| DRV-04 | Drives appear and disappear live | Core | `Server/Caching/DeviceRemovalMonitor.cs` | GIO volume monitor signals | Direct |

### 24. Properties (PROP)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| PROP-01 | Properties window (Alt+Enter) with a page list on the left; several selected items are combined; Save/Cancel; Esc closes | Core | `App/Views/Properties/MainPropertiesPage.xaml`, `App/ViewModels/Properties/` | A separate GTK window | Direct |
| PROP-02 | General page: name, type, location, size, size on disk, contents, created/modified/accessed dates | Core | `App/Views/Properties/GeneralPage.xaml` | GIO file info; size on disk from allocated blocks | Direct |
| PROP-03 | General page: read-only and hidden ticks | Core | `GeneralPage.xaml` | Read-only = the write permission bits; hidden = a leading dot or the folder's `.hidden` list (→ Q11) | Adapted |
| PROP-04 | General page for drives: used and free space chart, capacity, filesystem, "Clean up" and "Format" buttons | Core | `GeneralPage.xaml`, `App/ViewModels/Properties/Items/DriveProperties.cs` | GIO filesystem info; the buttons follow OPS-38 and OPS-39 | Adapted |
| PROP-05 | General page: "Unblock" for files downloaded from the internet | Optional | `GeneralPage.xaml` (`UnblockDownloadedFile`) | No "mark of the web" on Linux; drop | Windows-only |
| PROP-06 | General page: "Compress contents" (NTFS compression) | Optional | `GeneralPage.xaml` (`CompressContents`) | Drop | Windows-only |
| PROP-07 | General page: change or remove the album cover of a music file | Optional | `GeneralPage.xaml` (`ChangeAlbumCover`) | Audio-tag library writes the cover | Adapted |
| PROP-08 | Shortcut page: target, arguments, start folder, window state, run as administrator | Optional | `App/Views/Properties/ShortcutPage.xaml` | Link page: a symbolic link's target, "open target location" (→ Q15) | Adapted |
| PROP-09 | Library page | Optional | `LibraryPage.xaml` | Drop with SB-06 | Windows-only |
| PROP-10 | Details page: every property (media, picture, document) with editing and "Remove properties" | Optional | `App/Views/Properties/DetailsPage.xaml`, `Assets/Resources/PropertiesInformation.json` | Read the COL-07 catalogue; editing → Q16 | Adapted |
| PROP-11 | Security page and Advanced security: owner, users and groups, allow/deny permissions, inheritance | Optional | `SecurityPage.xaml`, `SecurityAdvancedPage.xaml`, `App/Services/Windows/WindowsSecurityService.cs` | Substitute: a Permissions page (owner, group, read/write/execute for owner, group and others, applied to contents) (→ Q14) | Windows-only |
| PROP-12 | Customisation page: choose a custom folder icon | Optional | `CustomizationPage.xaml` | GVfs metadata `metadata::custom-icon` (understood by Nautilus and others) | Adapted |
| PROP-13 | Compatibility page (run in compatibility mode, DPI overrides) | Optional | `CompatibilityPage.xaml` | Drop | Windows-only |
| PROP-14 | Hashes page: CRC32, MD5, SHA1, SHA256, SHA384, SHA512; choose which to show; compare with a pasted hash or another file | Optional | `HashesPage.xaml`, `App/ViewModels/Properties/HashesViewModel.cs` | Same | Direct |
| PROP-15 | Digital signatures page (Authenticode) | Optional | `SignaturesPage.xaml`, `App/Utils/Signatures/` | Drop | Windows-only |

### 25. Settings (SET)

Settings open as a tab with a page list and a search box (SET-00). Each option is one row; "Optional" options can
be cut with the feature they belong to.

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| SET-00 | Settings in a tab: page list (General, Appearance, Layout, Files & folders, Actions, Tags, Dev tools, Advanced, About), search, Ctrl+, opens it | Core | `App/Views/Settings/SettingsPage.xaml`, `Actions/Open/OpenSettingsAction.cs` | Same | Direct |
| SET-GEN-01 | Language | Optional | `GeneralPage.xaml` | English only (brief); drop | Windows-only |
| SET-GEN-02 | Date format: Files' own, system, or universal | Core | `GeneralSettingsService.DateTimeFormat` | "System" follows the locale | Adapted |
| SET-GEN-03 | On start-up: a new tab, continue where you left off, or open specific pages (list) | Core | `GeneralSettingsService.{OpenNewTabOnStartup,ContinueLastSessionOnStartUp,OpenSpecificPageOnStartup,TabsOnStartupList}` | Same | Direct |
| SET-GEN-04 | Open new folders as tabs in the existing window | Core | `OpenTabInExistingInstance` | Same (WIN-03) | Direct |
| SET-GEN-05 | Always switch to a newly opened tab | Optional | `AlwaysSwitchToNewlyOpenedTab` | Same | Direct |
| SET-GEN-06 | Which Home widgets to show (5 switches) | Core | `Show*Widget` | Same | Direct |
| SET-GEN-07 | Dual pane: always in new tabs; split direction | Optional | PANE-04 | Same | Direct |
| SET-GEN-08 | Context-menu entries to show (CTX-04) | Optional | `Show*` | Same | Direct |
| SET-GEN-09 | Smooth scrolling; reverse tab-scroll direction | Optional | `EnableSmoothScrolling`, `ReverseTabScrollDirection` | Same | Direct |
| SET-APP-01 | Theme: system default, light or dark | Core | `AppearanceSettingsService.AppThemeMode` | NeoDesk's brief has no light themes (→ Q2) | Adapted |
| SET-APP-02 | Backdrop: solid, Mica, Mica Alt, Acrylic, Thin Acrylic | Optional | `AppThemeBackdropMaterial` | Mapped to NeoDesk's glass (→ Q4) | Adapted |
| SET-APP-03 | Background colour | Optional | `AppThemeBackgroundColor` | Same | Direct |
| SET-APP-04 | Background picture, with opacity, fit and alignment | Optional | `AppThemeBackgroundImage*` | Same | Direct |
| SET-APP-05 | Font | Optional | `AppThemeFontFamily` | Same, with a different default (→ Q5) | Adapted |
| SET-APP-06 | Show the tab actions menu | Optional | `ShowTabActions` | Same | Direct |
| SET-APP-07 | Show the shelf button in the address bar | Optional | `ShowShelfPaneToggleButton` | Same | Direct |
| SET-APP-08 | Status center button: always, or only while jobs run | Optional | `StatusCenterVisibility` | Same | Direct |
| SET-APP-09 | Show the toolbar; customise it | Optional | `ShowToolbar`, `CustomToolbarItems` | Same | Direct |
| SET-APP-10 | Show the status bar; item-count format | Core | `ShowStatusBar`, `StatusBarItemCountFormat` | Same | Direct |
| SET-APP-11 | Per-area colours (address bar, toolbar, sidebar, file area, info pane), only in the settings file | Optional | `AppThemeAddressBarBackgroundColor` etc. | Same | Direct |
| SET-LAY-01 | One layout for all folders, or per folder | Core | `SyncFolderPreferencesAcrossDirectories` | Same | Direct |
| SET-LAY-02 | Default layout | Core | `DefaultLayoutMode` (default Adaptive) | Same; default follows whether VIEW-07 is kept | Direct |
| SET-LAY-03 | Default sort, direction and folders-first choice | Core | `DefaultSortOption` etc. | Same | Direct |
| SET-LAY-04 | Default grouping, direction and date unit | Optional | `DefaultGroupOption` etc. | Same | Direct |
| SET-LAY-05 | Details: auto-size columns; default columns | Core | `AutoSizeColumnsInDetailsLayout`, `Show*Column`, `DefaultPropertyColumns` | Same | Direct |
| SET-FLD-01 | Show hidden items (Ctrl+H) | Core | `ShowHiddenItems` | GIO `standard::is-hidden` (→ Q11) | Adapted |
| SET-FLD-02 | Show dot files (separately from hidden items) | Optional | `ShowDotFiles`, `Actions/Show/ToggleDotFilesSettingAction.cs` | On Linux dot files are the hidden items (→ Q11) | Adapted |
| SET-FLD-03 | Show protected operating-system files | Optional | `ShowProtectedSystemFiles` | Drop | Windows-only |
| SET-FLD-04 | Show alternate data streams | Optional | `AreAlternateStreamsVisible` | Drop with OPS-17 | Windows-only |
| SET-FLD-05 | Show file extensions | Core | `ShowFileExtensions` | Same | Direct |
| SET-FLD-06 | Show thumbnails | Core | `ShowThumbnails` | Same | Direct |
| SET-FLD-07 | Show tick boxes | Optional | VIEW-13 | Same | Direct |
| SET-FLD-08 | One-click open for files, folders, and folders in Columns (never / touch / mouse / always) | Core | VIEW-19 | Same | Direct |
| SET-FLD-09 | Open folders in a new tab | Optional | `OpenFoldersInNewTab` | Same | Direct |
| SET-FLD-10 | Delete confirmation | Core | OPS-04 | Same | Direct |
| SET-FLD-11 | Warn when changing an extension | Core | VIEW-18 | Same | Direct |
| SET-FLD-12 | Select on hover; double-click empty space goes up; scroll to the previous folder | Optional | VIEW-20/21/22 | Same | Direct |
| SET-FLD-13 | Size units: binary (KiB) or decimal (kB) | Core | `SizeUnitFormat` | Same | Direct |
| SET-FLD-14 | Calculate folder sizes | Optional | OPS-15 | Same | Direct |
| SET-FLD-15 | Natural-language search | Optional | SRCH-05 | Drop with SRCH-05 | Windows-only |
| SET-FLD-16 | Folder aliases: add, edit, delete, restore defaults | Optional | `FolderAliases`, `App/Dialogs/FolderAliasEditorDialog.xaml` | Same | Direct |
| SET-ACT-01 | Actions page: every command with its shortcuts; add a binding (with a parameter), edit, delete, restore defaults, search | Optional | `App/Views/Settings/ActionsPage.xaml`, `App/Dialogs/KeyBindingEditorDialog.xaml`, `ActionsSettingsService.ActionsV2` | Same | Direct |
| SET-TAG-01 | Tags page (TAG-01) | Optional | `TagsPage.xaml` | Same | Direct |
| SET-DEV-01 | Dev tools: code editor name and path, with a test button (OPS-25) | Optional | `DevToolsPage.xaml` | Same, without GitHub sign-in (GIT-05) | Adapted |
| SET-ADV-01 | Export and import settings; edit the settings file (Ctrl+Shift+,) | Optional | `AdvancedPage.xaml`, `Actions/Open/OpenSettingsFileAction.cs` | Export/import in Files' JSON format; where the settings live → Q7 | Adapted |
| SET-ADV-02 | Start with the computer; keep running when closed; tray icon | Optional | WIN-09 | → Q20 | Adapted |
| SET-ADV-03 | Make Files the default file manager | Core | WIN-10 | Done by `neodesk migrate`; the switch shows the state and can roll back | Adapted |
| SET-ADV-04 | Make Files the Open/Save dialog of other apps | Optional | WIN-11 | → Q21 | Adapted |
| SET-ADV-05 | Thumbnail cache on/off, size limit (512 MB), current size, clear | Optional | `EnableThumbnailCache`, `ThumbnailCacheSizeLimit` | The shared freedesktop cache; the limit prunes the oldest entries of the sizes Files wrote | Adapted |
| SET-ADV-06 | Show flatten options | Optional | `ShowFlattenOptions` | Same | Direct |
| SET-ABT-01 | About: version, system version, user id; links to sponsor, docs, discussions, feature requests, bug reports, the log folder, translations, third-party licences, the repository, the privacy policy | Optional | `AboutPage.xaml`, `Constants.ExternalUrl` | Version and licences kept, with Files' attribution; user id, sponsor, translation and bug links dropped (→ Q6) | Adapted |

### 26. Look, themes and accent (THEME)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| THEME-01 | Fluent look: WinUI 3 controls, corner radii, spacing, typography, hover/pressed states | Core | `App/App.xaml`, `App/Styles/`, `Controls/Themes/Generic.xaml`, WinUI's own styles | GTK CSS generated from the XAML and WinUI's resources (see [Look and verification](#look-and-verification)) | Adapted |
| THEME-02 | Light and dark themes, follow the system, Ctrl+Alt+T toggles; "set light/dark/default" commands | Core (dark) / Optional (light) | `Actions/Global/{Set*Theme,ToggleAppTheme}Action.cs` | → Q2 | Adapted |
| THEME-03 | Mica and Acrylic backdrops | Optional | `App/Helpers/UI/AppSystemBackdrop.cs` | → Q4 | Adapted |
| THEME-04 | Accent colour taken from Windows, live | Core | WinUI `SystemAccentColor*` | NeoDesk theme accent, live on theme change (`neodesk-services::theming`) (→ Q3) | Adapted |
| THEME-05 | Files' own icon set: outline, filled and two-colour layered icons tinted by the accent | Core | `Controls/ThemedIcon/` (path data in `Styles/Icons.*.xaml`, MIT) | Path data converted to SVG and drawn with the same layers | Direct |
| THEME-06 | Segoe Fluent Icons glyphs used by some commands and controls | Core | `RichGlyph` `baseGlyph` (about 30 uses), `SymbolThemeFontFamily` | The font is licensed for Windows only; substitute Fluent UI System Icons (MIT) (→ Q5) | Adapted |
| THEME-07 | File and folder icons from Windows | Core | `IconCacheService.cs`, `Server/Caching/IconCache.cs` | The desktop icon theme (NeoDesk's, Papirus-based, accent folders) via GIO content types | Adapted |
| THEME-08 | Animations (page transitions, flyouts, connected animations) | Core | WinUI | GTK CSS transitions with the same durations; NeoDesk's reduced-motion setting honoured | Adapted |
| THEME-09 | High-contrast themes | Optional | `App/App.xaml` (HighContrast dictionaries) | GTK's contrast preference with a high-contrast stylesheet | Adapted |

### 27. First run and what's new (FIRST)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| FIRST-01 | First run: Recycle Bin pinned, default pinned folders | Core | `QuickAccessManager.cs` | Trash pinned; the user folders already in GTK bookmarks are kept | Adapted |
| FIRST-02 | What's new: after an update a tab shows the release notes from files.community; "Release notes" command | Optional | `App/Views/ReleaseNotesPage.xaml`, `ReleaseNotesViewModel.cs`, `OpenReleaseNotesAction.cs` | → Q22 | Windows-only |
| FIRST-03 | Banners on Home asking for a store review or sponsorship | Optional | `App/Views/MainPage.xaml` (`RateUs`, `Sponsor`) | Drop | Windows-only |
| FIRST-04 | Warning when Files runs as administrator; prompt about hidden data streams | Optional | `ApplicationSettingsService.{ShowRunningAsAdminPrompt,ShowDataStreamsAreHiddenPrompt}` | Drop | Windows-only |
| FIRST-05 | Automatic updates (store and installer) | Optional | `Files.App.BackgroundTasks/UpdateTask.cs`, `App/Services/App/` | Brief: no update checks; drop | Windows-only |
| FIRST-06 | Crash reports and anonymous user id (Sentry) | Optional | `Constants.AutomatedWorkflowInjectionKeys.SentrySecret`, `GeneralSettingsService.UserId` | Brief: no telemetry; drop | Windows-only |

### 28. Accessibility (A11Y)

| ID | What it is | Tier | Files source | On Linux / in NeoDesk | Class |
|---|---|---|---|---|---|
| A11Y-01 | Every control has a name for screen readers (about 430 `AutomationProperties.Name`, list positions, automation ids) | Core | XAML across `App/` and `Controls/` | GTK accessible labels and roles over AT-SPI; tested as NeoDesk tests its surfaces | Direct |
| A11Y-02 | Everything works from the keyboard, with visible focus | Core | WinUI focus visuals, `KEY` | Same; Fluent focus rectangles in CSS | Direct |
| A11Y-03 | Text size follows the system setting | Core | WinUI text scaling | GTK font scaling | Adapted |
| A11Y-04 | Animations off when the system asks | Core | WinUI | NeoDesk reduced motion | Adapted |
| A11Y-05 | 49 languages | Optional | `App/Strings/*/Resources.resw` | Brief: English only; strings kept in one table so translation stays possible | Adapted |

## Keyboard shortcuts

Files' default bindings (`Actions/**`, `HotKey` properties), plus the few handled outside commands. Every binding
can be changed in Settings › Actions (SET-ACT-01). None clashes with the owner's Hyprland binds (which all use
Super or media keys). On the reference MacBook `hid_apple` `fnmode` is 3, so F1–F12 bindings need checking on
the real keyboard in Phase 1.

| ID | Keys | Does | Tier | Class |
|---|---|---|---|---|
| KEY-01 | Enter | Open | Core | Direct |
| KEY-02 | Ctrl+Alt+Enter | Open in new window | Core | Direct |
| KEY-03 | F2 | Rename | Core | Direct |
| KEY-04 | Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste | Core | Direct |
| KEY-05 | Ctrl+Shift+V | Paste into selected folder | Optional | Direct |
| KEY-06 | Ctrl+Shift+C / Ctrl+Alt+C | Copy path / copy path with quotes | Core | Direct |
| KEY-07 | Delete, Ctrl+D / Shift+Delete | Delete / delete for good | Core | Direct |
| KEY-08 | Ctrl+Z / Ctrl+Y | Undo / redo | Core | Direct |
| KEY-09 | Ctrl+A / Ctrl+Space | Select all / toggle item | Core | Direct (Ctrl+Space can be taken by an input method; none is running) |
| KEY-10 | Ctrl+Shift+N / Ctrl+Shift+I | New folder / New menu | Core | Direct |
| KEY-11 | Alt+Enter | Properties | Core | Direct |
| KEY-12 | Alt+Shift+Enter | Classic Windows properties | Optional | Windows-only: drop |
| KEY-13 | Ctrl+F, F3 | Search | Core | Direct |
| KEY-14 | Ctrl+Shift+F | Filter box | Optional | Direct |
| KEY-15 | Ctrl+L, Alt+D | Edit the path | Core | Direct |
| KEY-16 | Ctrl+Shift+P | Command palette | Optional | Direct |
| KEY-17 | Alt+Left, Backspace, mouse back / Alt+Right, mouse forward | Back / forward | Core | Direct |
| KEY-18 | Alt+Up | Up | Core | Direct |
| KEY-19 | F5, Ctrl+R | Refresh | Core | Direct |
| KEY-20 | Ctrl+T / Ctrl+W, Ctrl+F4 / Ctrl+Shift+W | New tab / close tab / close all tabs | Core (all-tabs optional) | Direct |
| KEY-21 | Ctrl+Tab / Ctrl+Shift+Tab; Ctrl+1…9 | Next / previous tab; tab N | Core | Direct |
| KEY-22 | Ctrl+Shift+T / Ctrl+Shift+K | Reopen closed tab / duplicate tab | Core / Optional | Direct |
| KEY-23 | Ctrl+N | New window | Core | Direct |
| KEY-24 | Ctrl+Shift+1…6 | Details, List, Cards, Grid, Columns, Adaptive | Core (1, 4) / Optional (2, 3, 5, 6) | Direct |
| KEY-25 | Ctrl+plus / Ctrl+minus (and keypad), Ctrl+wheel | Bigger / smaller items | Core | Direct |
| KEY-26 | Ctrl+H | Show hidden items | Core | Direct |
| KEY-27 | Ctrl+B / Ctrl+Shift+B | Sidebar / toolbar | Core / Optional | Direct |
| KEY-28 | Ctrl+Alt+I | Details/preview pane | Optional | Direct |
| KEY-29 | Ctrl+Shift+S; Alt+Shift+V / Alt+Shift+H | Dual pane; split vertically / horizontally | Optional | Direct |
| KEY-30 | Ctrl+Alt+W / Ctrl+Shift+Right | Close pane / other pane | Optional | Direct |
| KEY-31 | Space | Quick look | Optional | Windows-only → substitute (Q18) |
| KEY-32 | Ctrl+E / Ctrl+Shift+E | Extract / extract here (smart) | Optional | Direct |
| KEY-33 | Ctrl+` / Ctrl+Shift+` | Terminal here / as administrator | Core / Optional (drop) | Adapted / Windows-only |
| KEY-34 | Ctrl+, / Ctrl+Shift+, | Settings / settings file | Core / Optional | Direct |
| KEY-35 | Ctrl+. / Ctrl+Shift+. | Log file / its folder | Optional | Adapted |
| KEY-36 | Ctrl+Alt+T | Toggle light/dark | Optional | Follows Q2 |
| KEY-37 | F11 | Full screen | Optional | Direct |
| KEY-38 | F12; Ctrl+Alt+Up / Ctrl+Alt+Down | Compact overlay toggle / enter / leave | Optional | Adapted |
| KEY-39 | F1 | Help | Optional | Follows Q22 |
| KEY-40 | Typing a name; arrows, Home/End, Page keys, Shift/Ctrl ranges; Esc cancels rename and closes dialogs; Menu key / Shift+F10 open the context menu | Core | Direct |

## Back-end map

What the port uses, and what NeoDesk already has.

| Need | Linux / NeoDesk | State today |
|---|---|---|
| Listing, file info, copy/move/delete, monitoring, mounts | GIO (`gio` 0.22 crate, already a workspace dependency) | Installed; GVfs 1.62 running (`gvfs-daemon`, `gvfs-metadata`, `gvfs-udisks2-volume-monitor`) |
| Trash | GIO `trash:///`, freedesktop trash spec | GVfs `trash` back end installed |
| Remote locations | GVfs back ends | Installed: `ftp`, `ftps`, `sftp`, `network`, `admin`, `http`, `recent`, `computer`, `cdda`. Missing: `smb` (gvfs-smb), `wsdd`/`dnssd` discovery, `mtp` (phones), `dav`, `google`/`onedrive` (→ Q12) |
| Drives | udisks2 through GIO's volume monitor | Installed |
| Thumbnails | freedesktop thumbnail spec, `/usr/share/thumbnailers` | glycin (images, HEIF, JXL, SVG) and Papers (PDF); no video thumbnailer (`ffmpegthumbnailer` not installed) |
| Open with, default apps, launching | `neodesk-core::desktop_entries`, `neodesk-core::launching` (systemd scopes, `FileManager1` client) | Native, certified with the core |
| Search by name | `neodesk-indexer` (SQLite index of `indexed_folders`, hidden names excluded) | Native; schema `entries(path, name, lname, is_dir, mtime, depth)`; tags need a new table (Phase 3) |
| Tags on files | Linux user extended attributes (`user.*`) | Kernel support; not on FAT/exFAT |
| Archives | libarchive 3.8 (BSD) | Installed; 7-Zip 26.06 (`7z`) is also installed (→ Q10) |
| Theme, accent, glass | `neodesk-core::theme` tokens (accent, light, hi, deep, base, bg, glass), `neodesk-services::theming` (live theme changes), CSS `backdrop-filter` → `ext-background-effect` (GTK ≥ 4.24) | Native |
| Compositor (compact overlay, window rules) | `neodesk-services::compositor` | Native |
| Tray icon | StatusNotifierItem, shown by `neodesk-bar` | Native bar has an SNI tray |
| Media preview, metadata | GStreamer (`GtkMediaFile`, discoverer), taglib or a pure-Rust tag reader | gst-plugins-base and taglib installed |
| PDF, code preview | poppler-glib, GtkSourceView 5 | Installed |
| Picture viewer | NeoDesk's viewer (`neodesk view`, native step 7) | Python today, default app for pictures |
| Passwords | libsecret (through GVfs) | GNOME keyring as configured |
| Thunar | Default for `inode/directory` (`thunar.desktop`), Super+F, Hyprland rule `thunar-glass`, NeoDesk's GTK 3 "Glass" theme variant made for it, one custom action ("Open Terminal Here", `~/.config/Thunar/uca.xml`) | Replaced at the end of Phase 1 (see [Thunar](#when-thunar-is-replaced)) |

## Decisions needed

Each question has a recommendation. Ids are referenced from the inventory.

| # | Question | Recommendation |
|---|---|---|
| Q1 | The port adds a component and replaces Thunar. `AGENTS.md` asks for `PROJECT_BRIEF.md` to change first. May the brief be amended to add "Files (port of files-community/Files) replacing Thunar", with these brief rules applied to Files: English only, no telemetry, no update checks, no review/sponsor prompts? | Yes. Amend the brief before Phase 1; apply the four rules (drops SET-GEN-01, NAV-11, FIRST-03, FIRST-05, FIRST-06). |
| Q2 | Files has light and dark themes and "follow the system"; NeoDesk's brief lists light themes as a non-goal. Port the light theme too? | Port dark only, always (drops the Light/Default choice and Ctrl+Alt+T). The light palette can be added later from the same WinUI resources if wanted. |
| Q3 | Which colours: Files' own Fluent dark palette with NeoDesk's accent (as Files takes Windows' accent), or NeoDesk's theme colours everywhere (rose gold surfaces)? | Fluent dark neutrals with the NeoDesk theme's accent, live. This is how Files looks on a Windows machine with that accent, so it is the faithful choice, and it still changes with the NeoDesk theme. |
| Q4 | Backdrops: Files defaults to Mica Alt. Map Acrylic / Thin Acrylic to NeoDesk's frosted glass (blur of what is behind), Mica / Mica Alt to a wallpaper-only blur if Hyprland can do it per window (needs a spike), Solid to opaque. Which is the default? | Keep all five options with that mapping. Default Mica Alt as Files does, so long as the spike shows Hyprland can blur only the wallpaper for one window; otherwise default to Acrylic (NeoDesk's glass, like Thunar's today). |
| Q5 | Fonts and icons: Segoe UI Variable and Segoe Fluent Icons are licensed for Windows only. Use Selawik (Microsoft's open OFL font with Segoe UI's metrics) or the desktop's font? Use Fluent UI System Icons (Microsoft, MIT) for the Segoe glyphs? | Selawik by default (keeps Files' text widths and line breaks), bundled with its OFL licence; the font setting (SET-APP-05) still lets the owner pick another. Fluent UI System Icons for the glyphs. |
| Q6 | Name and logo: "Files" and its logo belong to Files Community (MPL-2.0 gives no trademark rights). What does the port call itself? | Display name "Files" (a generic word, also GNOME's name for Nautilus), command `neodesk files`, app id `org.neodesk.Files`, the icon theme's file-manager icon, not Files' logo. About page: "Based on Files by Files Community", with the licences. Revisit if the repository is ever made public. |
| Q7 | Where do Files' settings live? Files keeps a JSON file; NeoDesk's brief says "one config file for all of it". | User options in `config.toml` under `[files]` (validated like every other key, listed in `docs/config.md`); session, history, column widths and per-folder layouts in `$XDG_STATE_HOME/neodesk/files/`. Export and import use Files' JSON format, so settings exported from Files on Windows can be imported. "Edit settings file" opens `config.toml`. |
| Q8 | Pinned folders: use GTK bookmarks (shared with the GTK file chooser, Thunar and others) or a list of Files' own? | GTK bookmarks. |
| Q9 | Tags on Linux: Files stores tag ids (not names) on the file. Store the same ids in an extended attribute named `user.neodesk.tags` (renaming a tag touches no files), or tag names in `user.xdg.tags` (understood by KDE's Dolphin)? | Ids in `user.neodesk.tags`, as Files does. Nothing on this machine reads `user.xdg.tags`. |
| Q10 | Archives: libarchive (in-process, BSD; covers zip, 7z, tar, gzip, zip passwords) leaves out four of Files' options: split into parts, dictionary size, word size and 7z passwords. Those need 7-Zip's engine (the `7z` program is installed), and passing a password to it must not put it on the command line where other programs can read it. | libarchive for everything it covers. Drop the four options, unless the owner uses them; if so, a Phase 3 spike proves `7z` can take a password without the command line before they are added. |
| Q11 | Hidden items: Files has "hidden items" (Windows attribute) and "dot files" as two settings, plus a Hidden tick in Properties. On Linux they are one thing (a leading dot, or the folder's `.hidden` list). | One setting, "Show hidden items" (Ctrl+H); drop the dot-file setting and command. The Hidden tick adds or removes the name in the folder's `.hidden` list (renaming to a dot name would break links). |
| Q12 | Network and cloud: browsing Windows/Mac shares needs `gvfs-smb` plus `gvfs-wsdd` or `gvfs-dnssd`; phones need `gvfs-mtp`; video thumbnails need `ffmpegthumbnailer`; Google Drive/OneDrive need GNOME Online Accounts with `gvfs-google`/`gvfs-onedrive`. Which cloud services do you use, and may these packages be installed (`pacman -S`, no `-Syu`)? | Install `gvfs-smb`, `gvfs-wsdd`, `gvfs-mtp` and `ffmpegthumbnailer` when Phase 4 (and Phase 1 for thumbnails) starts. For the cloud, detect sync-app folders and rclone mounts; add online accounts only for a service you name. |
| Q13 | Files only does FTP. GVfs gives SFTP, SMB and WebDAV with no extra code. Allow them (a small addition beyond Files)? | Yes; they come through the same "Connect to server" and address bar. |
| Q14 | Windows-only features. Confirm these are dropped: Libraries, WSL, sync status, alternate data streams, protected system files, Storage Sense, BitLocker menus, classic properties, Compatibility and Signatures pages, Unblock, NTFS compression, run as administrator / another user, PowerShell, terminal as administrator, install driver, install certificate, Pin to Start, shell-extension menu entries, natural-language search, jump list. And confirm these substitutes: a Permissions page for the Security page; font install to the user font folder; administrator rights for file operations through GVfs `admin://`; Format drive through udisks2 (or drop). | Drop the list. Keep the Permissions page, font install and `admin://`. Drop Format (destructive and rarely used; GNOME Disks does it better). |
| Q15 | Windows shortcuts (`.lnk`): make symbolic links for "Create shortcut" and "Paste as shortcut", `.desktop` links for web addresses, and a Link page in Properties? | Yes. |
| Q16 | Extra columns and the Details page: read a fixed set of properties Linux can read (dimensions, duration, bit rate, artist, album, title, track, year, camera, exposure, GPS, page count). Allow editing them, and "Remove properties"? | Read-only. Editing metadata safely across formats is large and risky; add it later only for audio tags if wanted. |
| Q17 | Share and Send To: no Linux equivalents. Drop both, or make "Send to" list removable drives and "Compressed folder" as Windows does by default? | Drop Share (AirDrop/LocalSend is tabled). Send To: drop. |
| Q18 | Previews: Space's quick look relies on Windows apps; Office previews on Windows handlers; HTML needs WebKitGTK 6 (not installed, large). Build a quick-look window from the preview pane's viewers (pictures via NeoDesk's viewer), show Office files as their large thumbnail, show HTML and RTF as text? | Yes to all three. |
| Q19 | Window buttons: Hyprland has no minimise. Show Files' three caption buttons (minimise sends the window to a special workspace), only maximise and close, or none? | Maximise (Hyprland's fullscreen-keeping-gaps) and close, drawn exactly as Files draws them; no minimise. |
| Q20 | Keep a resident Files process (opens in well under 50 ms from Super+F; NeoDesk's warm-start model), with the "keep running", "start at login" and tray settings? | Resident process always (it is how NeoDesk meets its key-to-screen standard); the tray icon optional and off by default. |
| Q21 | Make Files the Open/Save dialog of other apps through `xdg-desktop-portal` (Files' experimental option)? | Not now; revisit after Phase 6. |
| Q22 | What's new and Help: Files shows release notes and docs from files.community. Drop, or show NeoDesk's own changelog entries for Files? | Drop what's-new; F1 opens Files' online documentation in the browser (it describes the same features). |
| Q23 | Verification tools: no Windows machine is available and a Windows VM is impractical here (8 GB RAM, 4 cores). Install `dotnet-sdk` (development only) so Files' own platform-neutral C# (sorting, grouping, sizes, unique names, tag queries) generates conformance cases, as NeoDesk did with its Python? | Yes, `dotnet-sdk` as a development tool only, never a runtime dependency. |
| Q24 | Thunar: switch to Files at the end of Phase 1 (with rollback), and remove the Thunar package and its glass theme variant only after Phase 6's sign-off? | Yes. |

Optional features are not questions here: the owner prunes them with the
[checklist](#optional-extras-the-pruning-checklist).

## Look and verification

### Reproducing the Fluent look in GTK 4

The look is derived from sources, not eyeballed:

- **Control metrics and colours.** Files styles WinUI 3 controls; their templates, sizes, corner radii (4 px for
  controls, 8 px for overlays and cards), typography ramp (Caption 12, Body 14, Subtitle 20, Title 28) and the
  dark-theme colour resources (fill, stroke, text, layer and card colours) are in WinUI's `generic.xaml` and theme
  resources in `microsoft/microsoft-ui-xaml` (MIT). Files' own overrides are in `App/App.xaml`, `App/Styles/` and
  `Controls/*/*.xaml`. A Phase 0 script reads both and writes a **layout and colour spec**
  (`tests/conformance/files_look_spec.json`): every named element's size, margins, padding, radius, font size and
  weight, and colour per state. A generator turns the spec into the port's GTK stylesheet, so values are copied,
  never retyped; the values above are to be confirmed by that script.
- **Layout.** Each XAML page is recreated as GTK widgets with the same structure (grid rows/columns, star sizes,
  minimum and maximum sizes, breakpoints such as the 750 px dual-pane threshold and the sidebar's 180–500 px).
- **Icons.** Files' ThemedIcon path data (MIT) becomes SVG with the same outline/filled/layered variants and accent
  tinting. The ~30 Segoe Fluent Icons glyphs and the WinUI symbol font uses are replaced by the matching Fluent UI
  System Icons (MIT), which share the same design source (Q5). File-type icons come from the icon theme.
- **Font.** Selawik, metric-compatible with Segoe UI, by default (Q5).
- **Backdrops.** Mica/Mica Alt/Acrylic/Thin Acrylic/Solid map onto NeoDesk's glass: translucent `glass` token,
  `backdrop-filter: blur()` requested from Hyprland through `ext-background-effect`, the tint and luminosity
  values taken from WinUI's backdrop definitions (Q4).
- **Accent.** The NeoDesk theme's accent and its lighter and darker tokens stand in for Windows'
  `SystemAccentColor` and its Light/Dark shades (Q3); a theme change restyles a running Files without a restart.
- **Motion.** Durations and easing from WinUI's resources; reduced motion turns them off.

### Certifying it against Files without Windows

There is no Windows machine, and a VM is impractical here (8 GB RAM, 4 cores, no hypervisor installed). The method
uses five layers, each catching what the others cannot:

1. **Spec tests (exact).** The headless Sway harness renders each surface at 1× and 2×; a test reads the widget
   tree's allocations and computed styles (through AT-SPI extents and the app's test socket) and compares them
   with `files_look_spec.json`: sizes, spacing, radii and colours must match exactly; text-dependent sizes within
   1 px. Red drills change a spec value and see the test fail.
2. **Behaviour conformance (exact).** Files' platform-neutral C# (`NaturalStringComparer`, `SortingHelper`,
   `GroupingHelper`, unique-name generation in `FilesystemHelpers`, size formatting, the tag-query parser, the
   adaptive-layout rule, path parsing in the Omnibar) is compiled with .NET on Linux (Q23) by a script in
   `tests/conformance/` that writes `files_*_cases.json`; Rust tests reproduce every case. This is the same
   approach as NeoDesk's Python-to-Rust conformance.
3. **Reference images (judged).** Files' own pictures: `.github/assets/FilesScreenshot.png` (1500×1000, light),
   the screenshots on files.community and its documentation, the Microsoft Store listing, and the control pages of
   `tests/Files.App.UITests` (Omnibar, BreadcrumbBar, Sidebar, ThemedIcon gallery, Toolbar) read as layout
   references. They are not pixel goldens (different font rasterisation, scale and content), but give proportions
   to measure and a side-by-side for the owner.
4. **Behaviour scenarios (outside-in).** Each acceptance criterion is driven through the binary: AT-SPI, simulated
   input, a temporary home with fixture trees, a private D-Bus with its own `gvfsd`, local FTP/SFTP servers started
   by the test, a trash on a temporary filesystem, failure injection (`gvfsd` killed, network dropped mid-copy,
   disk full, a USB stick removed mid-copy).
5. **Pixel goldens and the owner's side-by-side.** Once the owner accepts a surface against the references
   (`manual` AC), its native rendering with staged neutral content is frozen in `tests/golden/files/`, so later
   changes cannot drift. Every affected surface and state is screenshotted and inspected before a phase is
   called done.

If a Windows machine becomes available later, one scripted session captures Files at 100 % scale, dark theme, in
each listed state; those captures then become geometry references for layer 1.

## Licensing and attribution

Files' repository carries `LICENSE-MIT` ("Copyright (c) 2018 - present Files Community") and `LICENSE-MPL`
(Mozilla Public License 2.0). Each source file says which applies:

- **MPL-2.0**: 266 files under `src/` (`// SPDX-License-Identifier: MPL-2.0`), mostly newer code. Largest groups:
  `App/Data/Enums` (37), `App/Data/Contracts` (18), `App/Data/Items` (17), `App/Actions/Open` (11),
  `Files.Storage/Windows/Managers` (9), `App/Views/Settings` (8 code-behind files), `Controls/BreadcrumbBar` (8),
  `Controls/Omnibar` (7), `App/Utils/Shell` (7), `App/Actions/Global` (6), `App/ViewModels/Settings` (5),
  `App/Actions/Navigation` (5 plus 13 in its subfolders), `App/Dialogs` (5). Port-relevant examples: the Omnibar and
  BreadcrumbBar controls, `ThemedIconMarkup.cs`, `FlatSidebarItem.cs`, `DetailsLayoutRowPanel.cs`,
  `ShellPanesPage.xaml`, `SettingsPage.xaml(.cs)`, `ToolbarCustomizationPage.xaml(.cs)`, `TextBlockStyles.xaml`,
  `StatusCenterStyles.xaml`, `TagTerm.cs`, `ColumnValueHelper.cs`, `GroupableBulkConcurrentObservableCollection.cs`,
  `FileTypesHelper.cs`, `ArchiveEntryHelpers.cs`, `StorageArchiveService.cs`, `FolderAliasesViewModel.cs`,
  `SettingsSearchIndexer.cs`.
- **MIT**: 1 045 files with "Licensed under the MIT License", including all ThemedIcon path data.
- **No header**: 62 files (mostly the GridSplitter control from the Windows Community Toolkit, MIT, and small
  helpers); treated as MIT under `LICENSE-MIT` unless their origin says otherwise.
- **Third-party code inside Files** (`.github/NOTICE.md`) that a translation would carry: NaturalStringComparer
  (MIT, Mohammad Babayi) and ByteSize (MIT, Omar Khudeira). 7-Zip (LGPL), FluentFTP, SevenZipSharp, LiteDB,
  DiscUtils and libgit2sharp are not ported (replaced by libarchive, GVfs, SQLite; git dropped).

What a Rust translation carries:

- **MPL-2.0 is file-level copyleft.** A Rust file that translates any part of an MPL file is a modification of it
  and is MPL-2.0 as a whole: it keeps the MPL notice (Exhibit A), Files Community's copyright, the path of the
  source file at the pinned commit, and its source must be available to anyone the program is distributed to.
  New NeoDesk code in separate files stays MIT; MPL allows combining the two in one program (a "Larger Work").
  So MPL-derived code lives in its own files, never mixed into an MIT file.
- **MIT files**: the translated file keeps "Copyright (c) Files Community" and refers to the MIT licence text.
- **Every port file starts with** an SPDX line (`MIT` or `MPL-2.0`), the copyright line(s), and
  `Translated from files-community/Files 802ee68: src/<path>` for each source. A provenance table
  (`crates/neodesk-files/PROVENANCE.toml`, Rust file → source files and their licences) is generated and checked
  by a test: a file whose sources include an MPL file must say MPL-2.0. A red drill proves the check.
- **Crate licence files**: `crates/neodesk-files/LICENSE-MIT` (Files Community's notice), `LICENSE-MPL` (full MPL
  text), `NOTICE.md` (NaturalStringComparer, ByteSize, Fluent UI System Icons MIT, Selawik OFL-1.1 if bundled).
  `Cargo.toml` `license = "MIT AND MPL-2.0"`; cargo-deny's licence list allows MPL-2.0 for this crate.
- **Assets**: ThemedIcon SVGs (MIT, from Files); Files' logo and app tiles are **not** used (Q6). Segoe fonts and
  the Segoe Fluent Icons font are never copied (Windows-only licences).
- **Name and logo**: neither licence grants trademark rights (MPL-2.0 section 2.3 says so explicitly). Personal,
  private use is low risk; the recommendation in Q6 avoids presenting the port as Files Community's product if
  the repository is ever published.
- **Distribution**: while the repository and package stay private, MPL's source-availability duty is not
  triggered; the headers and notices are kept anyway so publishing later needs no rework.

## Architecture and crate layout

```
crates/neodesk-files-core   (lib, no GTK)  model, enumeration over GIO, sorting/grouping, search query parser and
                                           engine, tags (xattr + index client), operations engine (copy, move,
                                           delete, trash, restore, conflicts, progress, undo history), archives
                                           (libarchive), settings schema and state, per-folder layout store,
                                           cloud detection, Omnibar path parsing
crates/neodesk-files        (bin + lib)    the GTK 4 program: windows, tabs, panes, layouts, sidebar, Home,
                                           toolbar, Omnibar, dialogs, Properties, Settings, styles generated from
                                           the look spec, ThemedIcon SVGs; the org.freedesktop.FileManager1 service;
                                           `neodesk files` starts or reaches it
```

- Shared code stays where it is: paths, config, theme tokens, desktop entries and launching in `neodesk-core`;
  theme listening, D-Bus helpers and the compositor backend in `neodesk-services`; name search and the new tag
  table in `neodesk-indexer`.
- The process is resident (systemd user unit, like the bar), single-instance, with every window in it; heavy work
  (enumeration, thumbnails, copying, hashing, archives, search) runs off the GTK thread, as Settings does in
  `neodesk-shell`.
- Porting method, as for the Python rewrite: Files' platform-neutral logic is translated file by file; the platform
  layer (Win32, Shell, WinRT server) is re-implemented on GIO/udisks/xattr with the same observable behaviour;
  every difference from Files is recorded in this document.
- Gates: `just rust` (rustfmt, clippy pedantic `-D warnings`, `cargo test`), cargo-deny, cargo-mutants on the core
  crate, the provenance check, AT-SPI and pixel suites in the harness. Performance budgets (to be confirmed in
  Phase 0 on the reference machine): Super+F to a drawn window ≤ 50 ms; a 10 000-item folder shows its first
  screen ≤ 100 ms and is complete ≤ 1 s; scrolling at 60 fps with thumbnails loading; no wake-ups at idle.

## Phases

Sizes are rough: S ≈ 2 000 lines of Rust, M ≈ 5 000, L ≈ 10 000, XL ≈ 20 000 (tests included). Acceptance criteria
are written in the ledger's given/when/then form and are proposed for `PLAN.md`'s ledger as `REQ-FILES` with
`AC-FILES-*` entries (this document does not edit `PLAN.md`). Every phase also meets the common checklist: gates
green, red drills for its criteria, documentation of only what exists, and the
[certification standard](../../PLAN.md) for what it ships.

### Phase 0: foundations and spikes (size S–M)

Scope: brief amendment (Q1); the two crates, empty but gated; licence files, headers and the provenance check;
the look-spec extractor and the stylesheet generator; ThemedIcon → SVG conversion; the conformance-case generator
under .NET (Q23); spikes: per-window wallpaper-only blur on Hyprland (Q4), GIO copy progress and cancel on large
trees, xattr behaviour across copy/move/trash and on each filesystem in use, trash restore across devices,
`GtkColumnView` with 100 000 rows.

Acceptance:

- AC-FILES-0-1: given the pinned Files commit, when the extractor runs, then `files_look_spec.json` lists every
  element of MainPage, TabBar, NavigationToolbar, Toolbar, Sidebar, StatusBar and DetailsLayoutPage with sizes,
  spacing, radii, fonts and state colours, and regenerating it gives a byte-identical file (checks: integration).
- AC-FILES-0-2: given a port file that translates an MPL file but says MIT, when the provenance check runs, then it
  fails naming the file (checks: unit, red drill).
- AC-FILES-0-3: given Files' conformance helpers, when the case generator runs under .NET, then it writes cases for
  natural sort, grouping keys, size strings and unique names, and a test fails when the committed cases differ
  from a fresh run (checks: integration).
- AC-FILES-0-4: each spike's result is recorded in `reports/` with the decision it settles.

Risks: WinUI resources are spread over many dictionaries (the extractor may need manual mapping tables); Hyprland
may not allow per-window "xray" blur (then Q4's fallback applies); .NET may not build Files' helpers without
stubbing Windows types (then only the pure ones are used).

### Phase 1: a usable core, and Thunar replaced (size XL)

Scope (all Core rows): WIN-01…04, 08, 10; TAB-01…04; NAV-01…05, 08, 09, 12, 13; TB-01, 02, 04, 06, 07; SB-01…05,
07, 12, 13, 15, 16; HOME-01…03, 07; VIEW-01, 02, 05, 08, 09, 11, 12, 14, 16…19, 22; COL-01, 03…05; SORT-01, 03,
05; STAT-01, 04; OPS-01, 02, 04…06, 09, 12, 14, 16, 18…22, 41; CTX-01, 02 (core entries); SRCH-01; TRASH-01…03,
05, 06; DRV-01, 02, 04; PROP-01…04; SET-00 and the Core settings rows; THEME-01, 02 (dark), 04, 05…08; FIRST-01;
A11Y-01…04; KEY rows marked Core; the `FileManager1` service; `neodesk migrate --files`.

Acceptance:

- AC-FILES-1-1: given the reference machine, when Super+F is pressed, then a Files window shows the Home page in
  ≤ 50 ms (p95 over 50 presses, built-in timing).
- AC-FILES-1-2: given a folder of 10 000 files, when it is opened in Details and Grid, then the first screen is
  drawn in ≤ 100 ms, the list is complete in ≤ 1 s, and sorting by each core column matches the conformance cases
  (checks: integration, benchmark).
- AC-FILES-1-3: given 2 GB in 5 000 files, when it is copied to another folder and to a USB stick, then the status
  center shows progress and speed, cancel leaves no partial file, a name conflict offers new name / replace /
  skip with "apply to all", and Ctrl+Z undoes the copy (checks: integration, ui).
- AC-FILES-1-4: given selected files, when Delete is pressed, then they are in `trash:///` with original path and
  date; Restore puts them back; Shift+Delete asks and deletes for good; a stick without trash support asks to
  delete for good (checks: integration with a temporary filesystem).
- AC-FILES-1-5: given a search for part of a name, when typed in the address bar, then results from the index and
  the live walk appear with their paths, and a file created during the search appears in ≤ 1 s (checks:
  integration).
- AC-FILES-1-6: given every Core surface, when compared with `files_look_spec.json` at 1× and 2×, then every value
  matches (checks: ui, red drill); and side by side with Files' reference images the owner accepts it (checks:
  manual).
- AC-FILES-1-7: given the launcher's Ctrl+Enter or the viewer's "show in folder", when used, then Files opens the
  folder with the item selected through `org.freedesktop.FileManager1` (checks: integration on a private bus).
- AC-FILES-1-8: given `neodesk migrate --files`, when run and then rolled back, then `inode/directory`, the Super+F
  bind and the D-Bus service point to Files and afterwards back to Thunar, byte for byte (checks: integration).
- AC-FILES-1-9: every interactive element has an accessible name over AT-SPI; every Core action works from the
  keyboard (checks: ui).
- AC-FILES-1-10: killing `gvfsd`, unplugging a drive mid-copy, a full disk and a corrupted state file are each
  survived without a crash or frozen window (checks: integration, failure injection).

Risks: the copy engine (GIO copies files, not trees; cancellation and partial files must be exact); keeping the
GTK thread free during enumeration of huge or slow (network) folders; Fluent detail in `GtkColumnView` headers;
the title-bar tab strip and window dragging under Hyprland; trash restore across devices.

#### When Thunar is replaced

At the end of Phase 1, once its criteria pass on the reference machine and the owner agrees (Q24):
`neodesk migrate --files` makes Files the `inode/directory` default, registers the `FileManager1` service, points
Super+F at `neodesk files`, replaces the `thunar-glass` window rule if Files needs one, and keeps a rollback.
Thunar's one custom action ("Open Terminal Here") is OPS-22. Thunar stays installed, unused, until the Phase 6
sign-off; removing it and NeoDesk's GTK 3 glass variant for it is then the owner's call.

### Phase 2: views and panes (size L)

Scope: VIEW-03, 04, 06, 07, 13, 20, 21, 23, 24; COL-02, 08; SORT-02, 04; TB-03 (non-Windows parts), 05, 08…12;
TAB-05…11; PANE-01…04; INFO-01, 02; PREV-01…09, 12 (substitute); SHELF-01; SRCH-02, 06, 07; NAV-06, 07, 10;
OPS-07, 10, 11, 15, 20, 21; CTX-04; STAT-05; WIN-05, 06.

Acceptance:

- AC-FILES-2-1: given each layout and size, when shown, then it matches the look spec, and Ctrl+Shift+1…6 and
  Ctrl+wheel switch them (checks: ui).
- AC-FILES-2-2: given a folder that is 70 % pictures, when opened with Adaptive layout, then Grid is chosen; at
  50 % Details (checks: conformance cases).
- AC-FILES-2-3: given two panes, when files are dragged from one to the other, then Shift moves, Ctrl copies, Alt
  links, and hovering 1.3 s on a folder opens it (checks: ui).
- AC-FILES-2-4: given a picture, a video, a PDF, a Markdown file and a source file, when the preview pane or Space
  opens them, then each shows its preview within 200 ms of selection without blocking scrolling (checks: ui,
  benchmark).
- AC-FILES-2-5: given the command palette, when any command's name is typed, then it is listed with its shortcut
  and runs (checks: ui).

Risks: Miller columns' focus and scrolling; preview memory with large media; GTK drag-and-drop feedback matching
Files' captions.

### Phase 3: tags, search parity, archives, properties pages (size L)

Scope: TAG-01…07 (with Q9, a tag table in `neodesk-indexer`); SRCH-03, 04; ARC-01…06, STAT-02 (Q10); PROP-07, 08
(Q15), 10 (Q16), 11 (Permissions), 12, 14; COL-07; OPS-08 (Q15), 13 (`admin://`).

Acceptance:

- AC-FILES-3-1: given a tagged file, when it is copied, moved, renamed and trashed and restored, then it keeps its
  tags, and the Tags section lists it within 1 s of each change (checks: integration).
- AC-FILES-3-2: given `tag:Work OR tag:Home NOT tag:Photos`, when searched, then the results equal the conformance
  cases from Files' parser (checks: conformance, integration).
- AC-FILES-3-3: given zip, 7z, tar and gzip archives (one with a password), when created with each dialog option
  kept and extracted with each extract command, then the extracted trees equal the originals byte for byte, and a
  wrong password is reported (checks: integration).
- AC-FILES-3-4: given a zip file, when opened, then it browses like a folder and items can be copied out (checks:
  ui).
- AC-FILES-3-5: given the Hashes page, when each algorithm runs on fixture files, then values equal known digests
  (checks: unit).

Risks: xattr loss on filesystems or tools that drop them; index consistency for tags; archive name encodings.

### Phase 4: network, cloud and devices (size M)

Scope: SB-08, 09; HOME-04; NET-01…06 (Q12, Q13); CLOUD-01; DRV-03; TRASH-04; OPS-29.

Acceptance:

- AC-FILES-4-1: given local FTP and SFTP servers started by the test, when their addresses are typed, then the
  credential dialog appears, anonymous and password logins work, passwords can be remembered, and files copy both
  ways (checks: integration).
- AC-FILES-4-2: given an SMB share (a test container), when found in Network and opened, then it mounts and lists;
  Disconnect unmounts it (checks: integration).
- AC-FILES-4-3: given a LUKS-encrypted stick, when clicked, then the password dialog unlocks and mounts it (checks:
  manual on the reference machine).
- AC-FILES-4-4: given a sync app's folder or an rclone mount, when present, then it is listed under Cloud drives
  with its provider's name (checks: integration with fixture configs).
- AC-FILES-4-5: given a network folder that stops answering, when it is open, then the window stays responsive and
  shows the "location unavailable" message (checks: integration, failure injection).

Risks: GVfs mount operations asking questions in unusual orders; slow network enumeration; package installs (Q12).

### Phase 5: settings and appearance parity, and the remaining extras (size M)

Scope: every remaining SET row; SET-APP-02…11; THEME-03 (Q4), 09; SET-ACT-01; SET-ADV-01, 02, 05, 06; SET-ABT-01;
OPS-24…28; WIN-09 (Q20), 12, 13; NAV-06 aliases editor; A11Y-05 string table.

Acceptance:

- AC-FILES-5-1: given each settings option, when changed, then it takes effect at once, survives a restart, and
  appears in `config.toml` or the state folder as Q7 decides (checks: integration, red drill per page).
- AC-FILES-5-2: given a settings file exported from Files on Windows, when imported, then every option the port
  has takes that file's value and unknown keys are reported, not lost (checks: integration with a fixture).
- AC-FILES-5-3: given each backdrop option, when chosen, then the window shows the agreed material over a bright
  and a dark wallpaper with text contrast ≥ 4.5:1 (checks: ui, contrast measurement).
- AC-FILES-5-4: given a key binding changed in Settings › Actions, when pressed, then it runs the new command and
  the old binding no longer does (checks: ui).

Risks: settings import mapping; backdrop rendering cost on the reference GPU.

### Phase 6: certification (size M, mostly tests and measurements)

Scope: the definition of done for the whole program: 24-hour soak (memory, CPU, wake-ups), every failure
injection, performance with margin, mutation score ≥ 0.80 on `neodesk-files-core`, independent review, the
certification report, the owner's side-by-side sign-off of every surface; then the Thunar removal decision (Q24).

Acceptance:

- AC-FILES-6-1: a 24-hour soak with folders open, copies running and drives plugged and unplugged shows no memory
  growth, no rising CPU or wake-ups, and no Files errors in the journal (checks: soak report).
- AC-FILES-6-2: the certification report lists every AC-FILES result, measurement and failure-injection outcome
  (checks: report review).
- AC-FILES-6-3: the owner signs off the side-by-side comparison with Files' references (checks: manual).

Risks: long-tail bugs from real-world folders (huge, slow, permission-denied, broken links, odd encodings).

## Optional extras: the pruning checklist

Every **Optional** row, grouped by area. Untick what the owner does not want; dropping an item removes its row
from the phases. Windows-only items already proposed for dropping are marked "(drop proposed)"; git is already
gone. Keyboard shortcuts (KEY rows) follow the feature they trigger.

**Window and app lifetime**
- [ ] WIN-05 Full screen (F11)
- [ ] WIN-06 Compact overlay (small always-on-top window)
- [ ] WIN-07 Splash screen (drop proposed: not needed)
- [ ] WIN-09 Keep running in the background, tray icon, start at login
- [ ] WIN-11 Files as the Open/Save dialog of other apps
- [ ] WIN-12 Log file commands
- [ ] WIN-13 Help (F1) opens the online documentation
- [ ] WIN-14 Taskbar jump list (drop proposed)

**Tabs**
- [ ] TAB-05 Duplicate tab
- [ ] TAB-06 Tab menu: close others/left/right, move to new window
- [ ] TAB-07 Close all tabs
- [ ] TAB-08 Drag tabs to reorder, tear off, move between windows
- [ ] TAB-09 Hover dragged files over a tab to switch to it
- [ ] TAB-10 Tab actions "…" menu
- [ ] TAB-11 Scroll over tabs to switch, with reverse setting

**Navigation bar**
- [ ] NAV-06 Folder aliases ("downloads" → the folder) and their editor (SET-FLD-16)
- [ ] NAV-07 Command palette (Ctrl+Shift+P)
- [ ] NAV-10 Shelf button in the address bar
- [ ] NAV-11 "Update Files" button (drop proposed: brief)

**Toolbar**
- [ ] TB-03 Extra buttons for the selection type (extract, rotate, set background, play all, install font)
- [ ] TB-05 Group menu
- [ ] TB-08 Filter button
- [ ] TB-09 Details/preview pane button
- [ ] TB-10 Customise the toolbar
- [ ] TB-11 Hide/show the toolbar
- [ ] TB-12 Alt key tips

**Sidebar**
- [ ] SB-06 Libraries (drop proposed)
- [ ] SB-08 Cloud drives section
- [ ] SB-09 Network section
- [ ] SB-10 WSL section (drop proposed)
- [ ] SB-11 Tags section
- [ ] SB-14 Drop files on sidebar items; drop to pin

**Home**
- [ ] HOME-04 Network locations widget
- [ ] HOME-05 Tags widget
- [ ] HOME-06 Recent files widget

**Layouts and columns**
- [ ] VIEW-03 List layout
- [ ] VIEW-04 Cards layout
- [ ] VIEW-06 Columns (Miller) layout
- [ ] VIEW-07 Adaptive layout
- [ ] VIEW-13 Tick boxes on items
- [ ] VIEW-15 Cloud sync status icons (drop proposed)
- [ ] VIEW-20 Select on hover
- [ ] VIEW-21 Double-click empty space goes up
- [ ] VIEW-23 Smooth scrolling switch
- [ ] VIEW-24 Middle click opens in new tab; middle-drag scrolls
- [ ] COL-02 Date created and Tags columns
- [ ] COL-06 Sync status column (drop proposed)
- [ ] COL-07 "More columns" from file metadata
- [ ] COL-08 Auto-size columns setting

**Sorting and grouping**
- [ ] SORT-02 Sort by created, tag, original folder, date deleted, path, metadata
- [ ] SORT-04 Group by …

**Panes and side panels**
- [ ] PANE-01 Dual pane
- [ ] PANE-02 Arrange, close and switch panes
- [ ] PANE-03 Open in the other / a new pane
- [ ] PANE-04 Dual-pane settings
- [ ] INFO-01 Details/preview pane
- [ ] INFO-02 Details tab
- [ ] PREV-01 Picture preview
- [ ] PREV-02 Video and audio preview
- [ ] PREV-03 Text preview
- [ ] PREV-04 Code preview with colours
- [ ] PREV-05 Markdown preview
- [ ] PREV-06 PDF preview
- [ ] PREV-07 HTML preview
- [ ] PREV-08 Rich text preview
- [ ] PREV-09 Folder preview
- [ ] PREV-10 Office and other previews (substitute: big thumbnail)
- [ ] PREV-11 Download cloud item to preview (drop proposed)
- [ ] PREV-12 Quick look with Space (substitute)
- [ ] SHELF-01 Shelf

**Status**
- [ ] STAT-02 Zip name-encoding picker
- [ ] STAT-05 First-time status center tip

**File operations**
- [ ] OPS-03 Default conflict answer setting
- [ ] OPS-07 New folder from selection
- [ ] OPS-08 Shortcuts as links
- [ ] OPS-10 Flatten folder
- [ ] OPS-11 Bulk rename
- [ ] OPS-13 Administrator rights for file operations (`admin://`)
- [ ] OPS-15 Folder sizes
- [ ] OPS-17 Alternate data streams (drop proposed)
- [ ] OPS-23 Terminal as administrator (drop proposed)
- [ ] OPS-24 Edit in text editor
- [ ] OPS-25 Open in code editor
- [ ] OPS-26 Play all
- [ ] OPS-27 Rotate pictures
- [ ] OPS-28 Set as wallpaper / lock screen / slideshow / Files background
- [ ] OPS-29 Install font
- [ ] OPS-30 Install driver (drop proposed)
- [ ] OPS-31 Install certificate (drop proposed)
- [ ] OPS-32 Run as administrator / another user (drop proposed)
- [ ] OPS-33 Run with PowerShell (drop proposed)
- [ ] OPS-34 Share (drop proposed)
- [ ] OPS-35 Send to (drop proposed)
- [ ] OPS-36 Pin to Start (drop proposed)
- [ ] OPS-37 Classic properties (drop proposed)
- [ ] OPS-38 Format drive (drop proposed)
- [ ] OPS-39 Storage Sense (drop proposed)
- [ ] OPS-40 BitLocker menus (drop proposed)

**Context menus**
- [ ] CTX-03 Other programs' menu entries (drop proposed)
- [ ] CTX-04 Settings to hide context-menu entries

**Search**
- [ ] SRCH-02 Suggestions and earlier searches
- [ ] SRCH-03 Search filters (kind, type, date, size)
- [ ] SRCH-04 Tag search
- [ ] SRCH-05 Natural-language search (drop proposed)
- [ ] SRCH-06 Filter box
- [ ] SRCH-07 Search in Settings

**Tags** (all optional; dropping TAG-01 drops the area)
- [ ] TAG-01 Tags and the Tags settings page
- [ ] TAG-02 Edit tags on files
- [ ] TAG-03 Tags stored on files plus index
- [ ] TAG-04 Tags column, sort and group
- [ ] TAG-05 Tags in sidebar and Home
- [ ] TAG-06 Open all tagged
- [ ] TAG-07 Tags in settings export

**Archives** (all optional)
- [ ] ARC-01 Quick compress to zip / 7z
- [ ] ARC-02 Create-archive dialog
- [ ] ARC-03 Extract commands and dialog
- [ ] ARC-04 Browse zip files as folders
- [ ] ARC-05 Skipped-items dialog
- [ ] ARC-06 Recent extraction places

**Cloud and network**
- [ ] CLOUD-01 Cloud drives detection
- [ ] CLOUD-02 Sync status (drop proposed)
- [ ] NET-01 Network browsing
- [ ] NET-02 Connect to server / map network drive / disconnect
- [ ] NET-03 Saved network places
- [ ] NET-04 FTP and FTPS
- [ ] NET-05 Remembered passwords
- [ ] NET-06 SFTP, SMB and WebDAV

**Recycle Bin and drives**
- [ ] TRASH-04 Recycle Bin size and sidebar menu
- [ ] DRV-03 Unlock encrypted drives

**Properties**
- [ ] PROP-05 Unblock downloaded file (drop proposed)
- [ ] PROP-06 NTFS compression (drop proposed)
- [ ] PROP-07 Change album cover
- [ ] PROP-08 Link page (shortcut page)
- [ ] PROP-09 Library page (drop proposed)
- [ ] PROP-10 Details page (all metadata)
- [ ] PROP-11 Permissions page (substitute for Security)
- [ ] PROP-12 Custom folder icon
- [ ] PROP-13 Compatibility page (drop proposed)
- [ ] PROP-14 Hashes page
- [ ] PROP-15 Digital signatures page (drop proposed)

**Settings options**
- [ ] SET-GEN-01 Language (drop proposed: English only)
- [ ] SET-GEN-05 Always switch to new tab
- [ ] SET-GEN-07 Dual-pane settings
- [ ] SET-GEN-08 Context-menu entry switches
- [ ] SET-GEN-09 Smooth scrolling; reverse tab scrolling
- [ ] SET-APP-02 Backdrop choice
- [ ] SET-APP-03 Background colour
- [ ] SET-APP-04 Background picture
- [ ] SET-APP-05 Font choice
- [ ] SET-APP-06 Show tab actions
- [ ] SET-APP-07 Show shelf button
- [ ] SET-APP-08 Status center button visibility
- [ ] SET-APP-09 Toolbar visibility and customisation
- [ ] SET-APP-11 Per-area colours
- [ ] SET-LAY-04 Default grouping
- [ ] SET-FLD-02 Separate dot-file setting (merge proposed, Q11)
- [ ] SET-FLD-03 Protected system files (drop proposed)
- [ ] SET-FLD-04 Alternate streams (drop proposed)
- [ ] SET-FLD-07 Tick boxes
- [ ] SET-FLD-09 Open folders in new tab
- [ ] SET-FLD-12 Hover select; double-click to go up; scroll to previous folder
- [ ] SET-FLD-14 Folder sizes
- [ ] SET-FLD-15 Natural-language search (drop proposed)
- [ ] SET-FLD-16 Folder aliases
- [ ] SET-ACT-01 Actions page (change shortcuts)
- [ ] SET-TAG-01 Tags page
- [ ] SET-DEV-01 Code-editor settings
- [ ] SET-ADV-01 Export/import settings; edit settings file
- [ ] SET-ADV-02 Start at login, keep running, tray
- [ ] SET-ADV-04 Files as the Open/Save dialog
- [ ] SET-ADV-05 Thumbnail cache settings
- [ ] SET-ADV-06 Show flatten options
- [ ] SET-ABT-01 About page

**Look**
- [ ] THEME-02 Light theme (Q2 recommends dark only)
- [ ] THEME-03 Mica/Acrylic backdrops
- [ ] THEME-09 High-contrast theme

**First run and what's new**
- [ ] FIRST-02 What's new after updates (drop proposed)
- [ ] FIRST-03 Review and sponsor banners (drop proposed)
- [ ] FIRST-04 Administrator and data-stream prompts (drop proposed)
- [ ] FIRST-05 Automatic updates (drop proposed: brief)
- [ ] FIRST-06 Crash reports and user id (drop proposed: brief)

**Accessibility and language**
- [ ] A11Y-05 Translations (drop proposed: English only, translatable later)
