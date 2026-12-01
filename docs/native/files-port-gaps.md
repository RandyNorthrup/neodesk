# File Explorer: what Phase 1 still lacks

Phase 1 (`files-port.md`, "Phases") is every Core row. An audit of all 161 Core rows and Q1–Q28 on 2026-11-25 (by an
independent reader; about a dozen entries checked again by the author of the code, the rest not) found the rows below
not built or different. A row is struck from here only when it is built as written, tested, and seen working on the
owner's screen. The switch-over (`neodesk migrate --explorer`) waits until none is left or the owner says otherwise.

## Round 5A: files, views, menus, sidebar (daily use)

- Operations: OPS-16 (no drag and drop), OPS-18 (programs do not run), OPS-01 (paste into the selected folder), OPS-04
  (confirmation policy), OPS-09/KEY-06, OPS-12 (Windows' name rules on every drive; only FAT, exFAT and NTFS should),
  OPS-14, OPS-22 (fixed to kitty, not the default terminal).
- Views: VIEW-17 (selection, rubber band), VIEW-18 (no rename by click), VIEW-19, VIEW-12 (made in bubblewrap now;
  videos wait for `ffmpegthumbnailer`, Q14; not yet seen on the owner's screen), VIEW-02/05 (one size each),
  VIEW-08/KEY-25, VIEW-09 (layout per folder), VIEW-25 (no arrow drawn), COL-03, COL-04 (named "Original path"),
  SORT-05, STAT-01, STAT-04.
- Menus: CTX-02 lacks Paste and Open in Terminal; Cut, Copy, Rename, Delete and Properties are rows, where Files has
  its primary row of icons (`IsPrimary`); TB-01/KEY-10 (thin New menu), TB-04/06 (no check marks, no size slider).
- Sidebar and Home: SB-02, SB-04 (no reordering), SB-05 (the Recycle Bin cannot be unpinned), SB-12, SB-13, HOME-01,
  HOME-07, FIRST-01; chevrons on the right with no indent and no 12 px section gap (Files: left); Home's cards do not
  stretch and go 12 in a row (Files: `ItemsStretch=Fill`, 6).
- Navigation and windows: NAV-05 (no suggestions or history), WIN-08 (session restore), WIN-02/Q17 (dock and switcher
  cannot bring a minimised window back), WIN-03 (opens a window, not a tab), KEY-20.
- Properties: PROP-01/02, PROP-03/Q12, PROP-04 (built and tested in the test session on 2026-11-29, not yet seen on
  the owner's screen: see below); DRV-01 (Eject where it does nothing).
- Pictures Files shows and this does not: EmptySidebar, EmptyShelf, `error.png`, `ExtensionIcon`, `FolderIcon.png`.

## Round 5B: Settings and look

- Settings: SET-00, KEY-34, SB-15 (no Settings at all); Q8 (three keys only); SET-GEN-02/03/04/06, SET-APP-02/10,
  SET-LAY-01/02/03/05, SET-FLD-05/06/08/10/11/13, SET-ADV-03.
- Look: Q5/THEME-10 (the text face), Q4/SET-APP-02/THEME-03 (Mica Alt only; Mica wrong on a second monitor; Acrylic a
  solid tint), THEME-02/Q2 (no "System default"), THEME-04 (accent not live), THEME-05 (layered icons in menus only),
  THEME-08 (no animations), A11Y-03 (sizes in pixels).
- A home without `user-dirs.dirs` (the owner's): Downloads, Pictures and the others have a plain folder's icon, where
  Windows has their own.
- Small: the sort arrow touches "Name"; a dot above the waiting status ring.
- Licence: no Selawik OFL in NOTICE, `chrome.rs` says "translated" without a source line, the crate says MIT where it
  is "MIT AND MPL-2.0"; no cargo-deny or mutants set-up.

Round 5B's work (2026-11-25, agent; tested in the test session, not yet seen on the owner's screen, so nothing above
is struck):

- Built and tested: SET-00 (Settings in a tab: General, Appearance, Layout, Files & folders, Advanced; Settings'
  search), KEY-34 (Ctrl+, and Ctrl+Shift+, for the settings file), SB-15, Q8 (27 keys of `[explorer]`, both schemas),
  SET-GEN-02/03/04/06, SET-APP-01/02/10, SET-LAY-02/03/05, SET-FLD-05/06/08/10/11/13, SET-ADV-03 (the state, read-only;
  the migration sets it), Q5/THEME-10 (Selawik shipped and given to the process's font map), Q4/THEME-03 (five
  backdrops; Mica takes its monitor's origin, picture and fit; Acrylic asks the compositor's blur), THEME-02/Q2,
  THEME-04, THEME-05 (the command bar's and status center's icons layered), the special folders, the sort caret, the
  waiting ring, the licence items and the cargo-deny/cargo-mutants configuration (the tools themselves are not
  installed).
- Not built: SET-LAY-01 (one layout for all folders or per folder) waits for VIEW-09 (per-folder layouts, round 5A);
  Settings' Actions, Tags and Developer tools pages hold only optional rows whose features are not built, so they are
  not shown; the Adaptive layout (`FolderLayoutModes.Adaptive`, Files' default) is not offered (no adaptive layout
  yet: Details is the default); A11Y-03 (sizes in the text scale) needs the generated stylesheet in text-relative
  units (`make_files_style.py`), not done; THEME-08 only in part: WinUI's 83 ms brush transitions, the sort caret's
  0.2 s turn, the expander's 333/167 ms, the switch's, and reduced motion; menus' and pages' transitions are in WinUI's
  C++ (not in the fetched sources) and are not built. Mica on a second monitor is tested by its arithmetic only (no
  two-monitor nested Hyprland yet).

Properties' work (2026-11-29, agent; tested in the test session, not yet seen on the owner's screen, so nothing above is
struck):

- Built and tested: PROP-01 (Files' window: the title row with Back, the page list, the page on its card, Save and
  Cancel; Save applies the page and closes), PROP-02 (the name changed by Save through OPS-12's rules, Files' invalid
  name message; "More details"; the count under the name), PROP-03/Q12 (tri-state Read-only and Hidden written only when
  changed to a decided value; Hidden is FAT's and exFAT's attribute through the kernel's FAT ioctls and NTFS's through
  `system.ntfs_attrib`, elsewhere the folder's `.hidden`, which the list now reads itself), PROP-04 (the drive's ring
  and legend with Bytes flyouts, "Cleanup your drive contents", "Format drive"; the drive's label set by Save through
  udisks2), OPS-38's dialog (refuses the system drive and any drive holding a system place, the home or swap; asks
  naming the drive; udisks2 `Block.Format` with polkit) and OPS-39's Disk Cleanup for one drive (its Recycle Bin,
  thumbnails, week-old temporary files, the cache; the user's own files only).
- Not built: the pages other than General (Security PROP-11, Hashes PROP-14, Details PROP-10, Customization PROP-12,
  Shortcut PROP-08, Library PROP-09: optional rows of later phases), so Back stays disabled; Compress contents
  (PROP-06). OPS-39's old Downloads and package cache (the package cache needs `neodesk-helper`).
- Not testable here: the real attribute on a FAT, exFAT or NTFS drive (mounting one needs root; the unit tests check
  the ioctl numbers, the bit, and that a Linux filesystem says "no attribute" rather than failing); udisks2 itself
  (the test session has no system bus: the `Block.Format` and `ResolveDevice` arguments are unit tests, and the dialog
  is tested up to the call); whether exFAT's kernel driver answers the FAT ioctls (if not, `.hidden` is used there).
- Needs packages for Format: `dosfstools` (FAT32) and `ntfs-3g` (NTFS) are not installed; exFAT and ext4 are.

COL-03's work (2026-11-30, agent; tested in the test session, not yet seen on the owner's screen, so nothing above is
struck):

- Built and tested (`tests/ui/test_explorer_round6.py`, both palettes): every column the place has is made in the
  folder's order and shown or hidden; the header's menu (`HeaderGridMenuFlyout`: "Size all columns to fit", a check
  item per column but Name, "Set as default"); a divider dragged stops at Files' 50 and 800 (Name 1000, Path and
  Original path 500); a double click on a divider fits the column by `ResizeColumnToFit`; a header dragged to another
  place moves its column and does not sort; a click on a title sorts, the other way at a second click; each folder
  keeps its columns' order, widths and hidden ones (or Settings' defaults, under "sync folder preferences");
  "Set as default" writes the defaults, a hidden column's width left as it was (`LayoutSettingsService`).
- A workaround, for a GTK 4.24 defect: GTK's column title claims every press (`click_pressed_cb` is one call to
  `gtk_gesture_set_state (…, CLAIMED)`; read from the GTK 4.24.1 debug information), which denies the header's own
  drag before it can move a column, so no column of any GTK 4.24 column view can be dragged elsewhere while its title
  takes clicks. Seen in the test session: the header's drag began, the title claimed at the press, the drag was
  denied before the first motion. `views.rs` turns the title's own click off and sorts at the release with a click
  that claims nothing (`titles_sort_on_click`). To be dropped once GTK no longer claims at the press.
- Different from Files: the Icon column is part of the Name cell here, so the icon moves with Name when Name is
  dragged elsewhere; "More" (columns of other properties) is COL-07's, an optional row.

SB-02's work (2026-12-01, agent; tested in the test session, not yet seen on the owner's screen, so nothing above is
struck):

- Built and tested (`tests/ui/test_explorer_round6.py`, both palettes; `neodesk-explorer-core`'s `sidebar_mode`):
  Files' three display modes. From 641 px the sidebar is Expanded or Compact as the user chose (`[explorer]
  sidebar_expanded`, Files' `IsSidebarOpen`); Ctrl+B and a double click on the divider switch them
  (`ToggleSidebarAction`, `SidebarResizer_DoubleTapped`), the divider dragged below 200 makes it Compact and past 200
  Expanded at that width, at most 480 (`UpdateDisplayModeForPaneWidth`). Compact is 60 wide (56 and the floating
  pane's 4) with the floating pane's margin, border and corners; only Home and the sections' headers, each its icon
  with its name as the tooltip; a header opens a flyout beside it (at least 200 wide, padding 0,4) with the
  section's items at full size, closed once one of them is where the window is; a section's header is marked when
  its item is the current place and not shown (compact, or the section folded: `ShouldShowSelectionIndicator`); no
  empty-sidebar picture. Below 641 the sidebar is Minimal: the toolbar's toggle (36×32, the GlobalNavigationButton
  glyph 14 wide, checked in the accent while the pane is open) opens the pane over the content, 300 wide
  (`SidebarOpenPaneLength`), on Acrylic with the floating chrome and a shadow; it slides in and out over 0.35 s on
  `KeySpline` 0.1,0.9 0.2,1.0, at once when animations are off; it stays open while it is used, and only the button
  or a press beside it closes it (Escape, choosing an item and Ctrl+B no longer do: Files has none of them; Ctrl+B is
  disabled while Minimal).
- Kept different from Files: the opened pane takes the keyboard (Files leaves it on the button), so that it can be
  used from the keyboard without tabbing through the page (AC-FILES-1-10).
- Made here: the paned's drag claims each press on the divider, which ends a click gesture's count there, so the
  second press of a double click is told by GTK's own double-click time and distance (`follow_sidebar_width`).
- Built since (2026-12-01): Files draws the pane as a card on `App.Theme.Sidebar.BackgroundBrush` (MainPage's
  `PaneBackgroundBrush`) in every mode, over `LayerOnMicaBaseAltFillColorDefaultBrush` behind the pane and the
  content (`PaneChromeFloating`, which `UseFloatingPaneStyle` gives Expanded, Compact and Minimal alike;
  `PaneBackground`); Expanded and Compact now both have the card's margin, border, corners and background, and
  Minimal its Acrylic. The sidebar items' backgrounds are the same in every mode (`SidebarStyles.xaml`: only the
  pointer and selection states set `ElementGrid.Background`).
- Not built: the file area's own background (`App.Theme.FileArea.BackgroundBrush`). The content's
  margins (2,0,8,0 beside the sidebar, 8,0,8,0 while Minimal) are not the port's either. The slides between the
  docked modes and Minimal as the window crosses 641 (`Compact`/`Expanded` ↔ `MinimalCollapsed`); only the pane's own
  opening and closing slide. The toggle's animation (`AnimatedGlobalNavigationButtonVisualSource`, a Lottie
  animation in WinUI's C++ sources, not fetched): the glyph is still. The divider's keys (Space and Enter switch,
  Left and Right resize, on the focused resizer): GTK's paned takes its handle's keys only after F8, and then its own
  steps move it through the same 200 rule, without Space and Enter. Dragging items onto a flyout's items. The
  Expanded width is not kept for the next start (`SidebarWidth`, SB-01's).

HOME-07's work (2026-12-01, agent; tested in the test session, not yet seen on the owner's screen, so nothing above
is struck):

- Built and tested (`tests/ui/test_explorer_round6.py`, both palettes): a card's right click (or the menu key on a
  card) opens its widget's own menu, as `BaseWidgetViewModel.BuildItemContextMenu` builds it, no longer the sidebar's.
  `IsPrimary` Copy and Properties are the `FastContextFlyout` row of icons on top. Quick access
  (`QuickAccessWidgetViewModel.GetItemMenuItems`): Open in new tab, Open in new window, Unpin from Sidebar, then Open
  in Terminal (not for the Recycle Bin). Drives (`DrivesWidgetViewModel.GetItemMenuItems`): Open in new tab, Open in
  new window, Pin to Sidebar or Unpin from Sidebar, Eject (no icon, as in Files) for a removable drive, then Open in
  Terminal, "Cleanup" (not a network drive) and "Format" (`FormatDriveFromHomeAction`, with the owner's rule of
  2026-11-30: not the system drive nor any drive on the system's disk), which open OPS-39's and OPS-38's dialogs. The
  rules are Properties' own (`general_page::cleanup_offered`, `format_offered`). Copy puts the card's item on the
  clipboard as a file to paste (`CopyItemFromHomeAction`), not for the Recycle Bin, Network or This PC. Favorites
  (HOME-08, not in Files) have the same row over their own items (Open file location, Remove from Favorites). The
  sidebar's menus are unchanged.
- Not built: Open in new pane and Open in other pane (PANE-01…04 are optional Phase 2 rows, not built); Send to (the
  port has no Send to); BitLocker and "Show more options" (Windows' own, no Linux meaning); Pin to Start, which is Pin
  to dock here (the owner's decision), is in no Files widget menu at 802ee68 (only `ContentPageContextFlyoutFactory`)
  and the dock takes apps only (`neodesk-shell` `dock/pins.rs`; folder pins are Q16's, Phase 5), so Home has none.
  The widget menus of Recent files, File tags and Network locations wait for HOME-04/05/06.
- Not testable here: Eject (the test session has no removable drive; the fuse stick is a fixed disk).
- Seen, left as it was: the sidebar's own Eject carries Files' Eject icon, which `SidebarViewModel`'s menu item does
  not have.

STAT-04's work (2026-12-01, agent; tested in the test session, not yet seen on the owner's screen, so nothing above is
struck):

- Built and tested (`tests/ui/test_explorer_round6.py`, both palettes): the flyout is 400 wide whatever its headers
  say (they wrap, at most 2 lines with an ellipsis and the header as tooltip), at most 500 high, "Clear completed"
  enabled only with something listed (`HasAnyItem`), "No ongoing file operations" centred when empty. A card has its
  32 px state circle with a 16 px glyph (Files' PathIcons: the operation's while running or cancelled, a tick on
  success, the info mark on failure; accent, `SystemFillColorSuccess`/`Critical` on their backgrounds, secondary text
  for a cancel; the circle at 0.1 opacity running or cancelled), "Discovered N items" and "Discovering items..." until
  the plan is made, then "Processing items...", the header with " (NN%)", "{done} of {total} processed" (copy, move)
  or "{done}/{total} items processed" (delete), the speed "{size}/s", "{n} items/s" or "N/A" sampled every 100 ms
  without smoothing, as `StatusCenterItemProgressModel` does. The chevron (cards start collapsed) swaps the bar for
  the speed graph (`SpeedGraph`: 88 high, the accent's area chart, the background and area cut at the progress, the
  line at the latest speed, both moving over 72 ms, at once with animations off), the "Speed:" overlay and "Name:
  {item}" over the message. "More options..." holds Cancel: "Canceling - {header}", an indeterminate bar, the card
  collapsed, no chevron nor menu. A finished job's card replaces the running one at the top, with only its icon,
  header and a Clear button; a clash dialog cancelled takes the card away (Files does both). The toolbar keeps the
  ring after the jobs end until the status center is opened (`ShowProgressRing`): running, the attention-coloured arc
  on a `SubtleFillColorSecondary` track and the count; all succeeded, a green track and tick badge; one failed or
  cancelled, a red track and cross badge, kept on opening until it is cleared. `[explorer] status_center_visibility`
  ("always", "during-operations": while anything is listed, finished cards included) is the Appearance page's "Show
  status center button" under "Address bar".
- Failures: Files' card shows only its "Error …" header (`HeaderTooltip` is the header too, `SubHeader` is never
  shown), and Files tells a missing item and a name taken in its own dialogs (`FileNotFoundDialog…`,
  `ItemAlreadyExistsDialog…`); the port does the same, and tells any other failure in "This action cannot be done"
  with the message, which Files (with `FOF_NOERRORUI`) does not show anywhere, because AC-FILES-1-11 wants a full or
  pulled drive told. The " — {error}" the port appended to the header is gone.
- Different from Files: the header counts the items chosen, where Files counts the files its size calculator finds
  (`TotalItemsCount`), and "Discovered N items" does not grow while the plan is made (the plan reports nothing until
  it is done). The chevron is a glyph swapped, not WinUI's animated `AnimatedChevronUpDownSmall`, and is named "Speed
  graph" for a screen reader (Files' has no name). The graph is one GTK drawing, not composition visuals; its fill's
  gradient spans the graph's height. Cards do not slide when the list changes (`RepositionThemeTransition`).
- Not built: the first-run teaching tip (STAT-05, an optional row of its own) and the button's access key (T): File
  Explorer has no access keys yet. Files' "Preparing the operation..." card (a paste of more than 50 items while
  Files prepares it): File Explorer has no such step, and the port's unused "Preparing…" header is removed. The
  taskbar's progress is Windows' own.

A11Y-03's and THEME-08's work (2026-12-01, agent; tested in the test session, not yet seen on the owner's screen, so
nothing above is struck). WinUI's C++ was read at the revision Files builds on (microsoft-ui-xaml 1b5b1a0,
`winui3/release/2.7.0`), fetched file by file into `~/.cache/neodesk-tests/winui-cpp-src` (data only); GTK 4.24.1's
sources into `~/.cache/neodesk-tests/gtk-src-4.24.1-css`.

- A11Y-03, built and tested (`tests/ui/test_explorer_text_scale.py`, both palettes; `tests/unit/test_files_style.py`;
  `style.rs`'s tests): WinUI grows only the font size of text, by `TextFormatting::GetScaledFontSize`
  (`src/dxaml/xcp/core/text/common/TextFormatting.cpp` 181-203: s + max(18 - e ln s, 0) (f - 1), s at least 1); every
  length keeps its value, and icons never grow (`FontIcon` and `SymbolIcon` draw their glyph with
  `IsTextScaleFactorEnabled` off, `icon.cpp` 383-384 and 816-817; Files' own opt-outs are glyphs too). GTK 4.24 gives
  Pango a `px` font size as an absolute size (`gtkcssstyle.c` 855), so text written in pixels did not grow at all.
  Now `make_files_style.py` gives every font size token a `-scaled` companion, WinUI's scaled size as
  `calc(s + g × var(--TextScaleFactor) - g)` (g, each size's growth, is a constant); `explorer.css` and `settings.css`
  give `font-size` only those (a test fails on any other), never `-gtk-icon-size`; File Explorer sets
  `--TextScaleFactor` from GTK's `gtk-xft-dpi` (96 × 1024 × the desktop's `text-scaling-factor`,
  `gdksettings-wayland.c` 166-175) and follows it live. Rows, buttons and boxes sized to their text grow with it
  because they were already minimums; no text is cut at 100, 150 or 200 % (Home, a folder, a menu, Settings).
- GTK 4.24's Wayland back end takes the text scale from the settings portal only (`gdksettings-wayland.c` 440-540): on
  a desktop whose portal has no Settings back end for `org.gnome.desktop.interface`, File Explorer stays at 100 %
  whatever NeoDesk's Settings writes. Not checked on the owner's machine.
- THEME-08's menus, built and tested (`tests/ui/test_explorer_motion.py`, both palettes;
  `neodesk-explorer-core`'s `motion`): a `MenuFlyout` with `AreOpenCloseAnimationsEnabled` (WinUI's default) opens with
  `MenuPopupThemeTransition`, `ClosedRatio` 0.5 (`MenuFlyout_Partial.cpp` 234-263): the presenter comes from half its
  height above its place (below it when the menu opens upward: placement Top, `AnimationDirection_Bottom`) in 250 ms
  on the cubic Bézier (0, 0, 0, 1) (`LayoutTransition_partial.cpp` 441-473; `MenuPopupThemeTransition_Partial.h`:
  `s_OpenDuration` 250). A submenu always does so from 0.67 of its height (`MenuFlyoutSubItem_Partial.cpp` 726-751),
  up when it does not fit below (`CascadingMenuHelper.cpp` 1142-1166). A menu's popup is always windowed
  (`FlyoutBase_partial.cpp` 972): its window clips the presenter (the clip's animation is skipped, `Popup.cpp`
  1797-1821) and the unload fade (83 ms, `s_OpacityChangeDuration`) is cancelled, so a menu closes at once (`Popup.cpp`
  748-755). The border's ScaleY of the same transition targets `MenuFlyoutPresenterBorder`, which the port's menu has
  no border to stand for (`explorer.css`: `border: none`). Here `menu_popover.rs` draws the popover's contents moved by
  that offset inside its own surface. Files' `FastContextFlyout` (the menus of items, the folder, Home's cards, the
  sidebar) and the Back and Forward history set `AreOpenCloseAnimationsEnabled` off: those open at once. With NeoDesk's
  reduced motion nothing moves (`LayoutTransition.cpp` 228-235: no transition with the system's animations off).
- THEME-08's pages: nothing to build. Files has no page or tab transition: WinUI's `Frame` style sets no
  `ContentTransitions` (`generic.xaml`) and `Frame_Partial.cpp` adds none, every navigation of a tab's shell, Settings
  and the tab's first page passes `SuppressNavigationTransitionInfo`, the tab's `ContentPresenter` (`MainPage.xaml`)
  has none, and the layouts' lists set `ItemContainerTransitions` to none; the Properties window's
  `EntranceNavigationTransitionInfo` has no `NavigationThemeTransition` to play it. Pages appear at once, as here.
- Not built: the other flyouts' `PopupThemeTransition` (the Layout flyout, the status center, the compact sidebar's
  flyouts): its timings are Windows' own (`ThemeGenerator::AddTimelinesForThemeAnimation` asks uxtheme's "Animations"
  data, `OpenThemeData(NULL, L"Animations")`), not in WinUI's sources, so they open at once; the command bar's "See
  more" (`CommandBarOverflowPresenter`, storyboards of its own in `CommandBar_themeresources.xaml` bound to template
  settings), at once; the status center's `RepositionThemeTransition` (also uxtheme's).
- Seen, not fixed (placement, older than this work): the command bar's menus are centred under their button, where
  Files places New and Open with `BottomEdgeAlignedLeft` and the others `Bottom` (`Toolbar.xaml.cs` 231-236); a
  submenu is centred on its item by GTK, where WinUI puts its top level with the item's
  (`CascadingMenuHelper.cpp` 1142-1166). The opening's direction follows where each one actually is.

The owner's decision on PROP-04/OPS-38 (2026-11-30, from the review of 66a151c): this Mac's disk holds the macOS
partition (APFS, listed as "35 GB Volume (D:)"), and on a T2 Mac macOS installs the firmware updates, so a drive on
the running system's physical disk is shown and never formatted nor relabelled. Built and unit-tested (a fake block
tree: the system disk's other partition, mounted or not, is refused; a USB stick is offered; checked read-only on
this machine, where `/dev/nvme0n1p2` is found on the system's disk): `drives::on_system_disk` walks from the partition
to its whole disk and compares it with the disks of the system's places, the home and swap; "Format drive" is not
offered for such a drive and its name box does not take a new label; `Refusal::SystemDisk` and its message if Format
is asked anyway; `udisks.rs` refuses `SetLabel` and `Format` for it, and for a path that cannot be read as a device,
whatever the page did. Removable and other disks are unchanged.

Found in the live check of 30c2697 (2026-12-01, coordinator) and fixed (agent; tested in the test session, not yet
seen on the owner's screen): on "35 GB Volume (D:)" the name box still took a click, dropped the letter and showed a
caret (only `set_editable(false)` was set, and the letter's focus handler was still attached), so it looked editable.
Now the name box of the system drive or of a drive on the system's disk takes no keyboard (`can_focus` off), keeps
its letter and has no pointer-over look; Save gives no label for it. "Cleanup your drive contents" (and Home's
Cleanup) is offered only for a mounted drive: Files' `CleanupVisibility` and `OpenStorageSenseAction` test the drive's
type alone, because Windows lists no drive without a mounted volume; a volume not mounted has nothing to clean, so
that condition is made here. Tested with a fstab volume on the root's own disk (`LIBMOUNT_FSTAB`) and on C:.

Open hardening item (not built): the thumbnailers' bubblewrap sandbox (VIEW-12, `thumbnailing.rs`) has no seccomp
filter, which gnome-desktop's has (`gnome-desktop-thumbnail-script.c` refuses a list of system calls a thumbnailer
never needs); here only the sandbox's own namespaces stand in for it.

## Found in the live check of 7ad5d56 (2026-11-27)

- Fixed in the commit after it: the command toolbar showed on Home and Settings (Files: `ShowToolbar` hides it); the
  Settings page was cut off in a half-screen window (Files' cards wrap below 476 px and its sidebar is compact below
  600 px: `card_layout.rs`).
- Given to round 5A part 2: the file list shows the plain folder icon for Downloads, Pictures and the others.
- Test driver: on a sway output other than 1280x800, `origin()` puts clicks about one row off (the narrow Settings test
  chooses its page at 1280x800, then narrows the screen).

## Where the rows stand (2026-11-29, m0-foundation 636f1ac)

Seen working on the owner's screen (live check of 636f1ac), so struck: the command toolbar hidden on Home and
Settings; Settings in a half-screen window; the special folders' icons in the file list, the sidebar and Home
(item 3 of Round 5B).

Built and tested in the test session, not yet seen on the owner's screen:

- Round 5A part 1 (aa05da6, f319f96): OPS-01, OPS-09/KEY-06, OPS-12, OPS-14, OPS-18 (programs and launchers run only
  with their execute bit, on a filesystem that keeps it; plain text never), OPS-22, KEY-20, CTX-02 (its icon row stays
  on top when the menu opens upward), TB-01/KEY-10 (no Shortcut entry: OPS-08 is not built), VIEW-17 (selection
  applied on release), STAT-01, WIN-03, SB-05, SB-12, SB-13, DRV-01, FIRST-01, the sidebar's chevrons and gap, Home's
  cards; COL-04 was already right.
- Round 5A part 2 (b8554c1): VIEW-19, VIEW-18, OPS-04, VIEW-02/05, VIEW-08/KEY-25 (Ctrl+Shift+2/3/5/6 do nothing:
  List, Cards, Columns and Adaptive are optional rows), TB-04, TB-06, VIEW-09 and SET-LAY-01, VIEW-25, EmptySidebar,
  HOME-01, WIN-08 (a logout is not taken for a crash; the last session's tabs do not yet go on the reopen stack),
  NAV-05; SORT-05 was already built.
- Round 5B: as listed above.

Round 5C (2026-11-30/12-01): OPS-16, SB-04, PROP-01/02/03/04, VIEW-12, WIN-08's reopen stack, COL-03, SB-02, HOME-07
and STAT-04 are built and tested in the test session (above), none yet seen on the owner's screen. Decided by the owner (2026-11-29), no longer waiting: WIN-02/Q17 is the desktop's minimise into the dock (61fbfa9:
a minimised window's dock tile brings it back onto the workspace shown; Alt+Tab leaves minimised windows out), checked
live on the dock in 317dbe5, File Explorer's own Minimise button still to be seen there; the Layout flyout has Files'
"File extensions" (round 5C), not "Show dot files". Not to build: EmptyShelf waits for the Shelf (SHELF-01, Phase 2); `error.png` and
`FolderIcon.png` are not used by Files' code at 802ee68; `ExtensionIcon` waits for the archive rows.

Fixed after the live check of bd744e5 (2026-12-01, 39bec4b): a name typed the moment a menu closed (Escape, then
letters) selected nothing, or left the keyboard on the items' scrolled area: GTK's popdown gives the keyboard to the
menu's parent just after `closed`, and it was given back from an idle callback. It now goes back in the same call.
Seen working on the owner's screen; the macOS partition's Properties (name read-only, no Clean up) too.

## Phase 1's own checks still open

- AC-FILES-1-6: the owner's acceptance side by side. AC-FILES-1-1, 1-2, 1-5: timings on an idle machine.
- The file icons' contrast on light: decided by the owner (2026-11-29): Windows' own colours are accepted; the strict
  expected failure is replaced by `test_file_icons_are_the_large_drawings_at_every_size` (the list draws the theme's
  largest drawings at every size, as Windows does).