// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)

//! The words File Explorer shows, from Files' English string table. Each line names the resource it comes from
//! (`resw: Key`), and `tests/integration/test_explorer_strings.py` checks every one against Files' table at the
//! pinned commit. Lines marked `explorer:` are File Explorer's own: a feature Files lacks (Favorites, OPS-36 dock
//! pins, decision Q9) or a Files string that names the product and is reworded by the branding rule.

pub const APP_NAME: &str = "File Explorer"; // explorer: the branding rule
pub const HOME: &str = "Home"; // resw: Home
pub const PINNED: &str = "Pinned"; // resw: Pinned
pub const QUICK_ACCESS: &str = "Quick access"; // resw: QuickAccess
pub const FAVORITES: &str = "Favorites"; // resw: Key.BrowserFavorites
pub const DRIVES: &str = "Drives"; // resw: Drives
pub const NETWORK: &str = "Network"; // resw: Network
pub const MAP_NETWORK_DRIVE: &str = "Map Network Drive…"; // explorer: native SMB/SFTP/WebDAV network drive mapping
pub const DISCONNECT_NETWORK_DRIVE: &str = "Disconnect Network Drive"; // explorer: native SMB/SFTP/WebDAV network drive disconnect
pub const RECYCLE_BIN: &str = "Recycle Bin"; // resw: RecycleBin
pub const BACK: &str = "Back"; // resw: Back
pub const FORWARD: &str = "Forward"; // resw: Forward
pub const UP: &str = "Up"; // resw: Up
pub const REFRESH: &str = "Refresh"; // resw: Refresh
pub const SEARCH: &str = "Search"; // resw: Search
pub const SEARCH_PLACEHOLDER: &str = "Search for files and folders..."; // resw: OmnibarSearchModeTextPlaceholder
pub const PATH_PLACEHOLDER: &str = "Enter a path to navigate to..."; // resw: OmnibarPathModeTextPlaceholder
pub const EDIT_PATH: &str = "Edit path"; // resw: EditPath
pub const STATUS_CENTER: &str = "Status center"; // resw: StatusCenter
/// The status center button's ring, for a screen reader.
pub const STATUS_RING: &str = "Status center progress ring"; // resw: StatusCenterProgressRing
pub const KEY_ALT: &str = "Alt"; // resw: Key.Menu
pub const KEY_CTRL: &str = "Ctrl"; // resw: Key.Control
pub const KEY_SHIFT: &str = "Shift"; // resw: Key.Shift
pub const KEY_ENTER: &str = "Enter"; // resw: Key.Enter
pub const KEY_DELETE: &str = "Del"; // resw: Key.Delete
pub const KEY_BACK: &str = "Backspace"; // resw: Key.Back
pub const KEY_SPACE: &str = "Space"; // resw: Key.Space
pub const KEY_ESCAPE: &str = "Esc"; // resw: Key.Escape
pub const KEY_TAB: &str = "Tab"; // resw: Key.Tab
pub const KEY_INSERT: &str = "Ins"; // resw: Key.Insert
pub const KEY_LEFT: &str = "Left"; // resw: Key.Left
pub const KEY_RIGHT: &str = "Right"; // resw: Key.Right
pub const KEY_DOWN: &str = "Down"; // resw: Key.Down
pub const KEY_UP: &str = "Up"; // resw: Key.Up
pub const KEY_HOME: &str = "Home"; // resw: Key.Home
pub const KEY_END: &str = "End"; // resw: Key.End
pub const KEY_PAGE_DOWN: &str = "PageDown"; // resw: Key.PageDown
pub const KEY_PAGE_UP: &str = "PageUp"; // resw: Key.PageUp
pub const TOGGLE_SIDEBAR: &str = "Toggle the sidebar"; // resw: ToggleSidebar
pub const SEE_MORE: &str = "See more"; // resw: SeeMore
pub const CUSTOM: &str = "Custom"; // resw: Custom
pub const NEW_TAB: &str = "New tab"; // resw: NewTab
pub const CLOSE_TAB: &str = "Close tab"; // resw: CloseTab
pub const NEW_FOLDER: &str = "New folder"; // resw: NewFolder
pub const NEW_FILE: &str = "New file"; // resw: NewFile
pub const FOLDER: &str = "Folder"; // resw: Folder
pub const NEW: &str = "New"; // explorer: Files' "New" group label comes from CommandGroups (no resw key)
pub const CUT: &str = "Cut"; // resw: Cut
pub const COPY: &str = "Copy"; // resw: Copy
pub const PASTE: &str = "Paste"; // resw: Paste
pub const RENAME: &str = "Rename"; // resw: Rename
pub const DELETE: &str = "Delete"; // resw: Delete
pub const PROPERTIES: &str = "Properties"; // resw: Properties
pub const OPEN: &str = "Open"; // resw: Open
pub const OPEN_WITH: &str = "Open with"; // resw: OpenWith
pub const CHOOSE_ANOTHER_APP: &str = "Choose another app"; // resw: ChooseAnotherApp
pub const OPEN_IN_NEW_TAB: &str = "Open in new tab"; // resw: OpenInNewTab
pub const OPEN_IN_NEW_WINDOW: &str = "Open in new window"; // resw: OpenInNewWindow
pub const OPEN_FILE_LOCATION: &str = "Open file location"; // resw: OpenFileLocation
pub const COPY_PATH: &str = "Copy path"; // resw: CopyPath
pub const PIN_TO_SIDEBAR: &str = "Pin to Sidebar"; // resw: PinFolderToSidebar
pub const UNPIN_FROM_SIDEBAR: &str = "Unpin from Sidebar"; // resw: UnpinFolderFromSidebar
pub const ADD_TO_FAVORITES: &str = "Add to Favorites"; // explorer: SB-17, Files pins folders only
pub const REMOVE_FROM_FAVORITES: &str = "Remove from Favorites"; // explorer: SB-17, the undo of Add to Favorites
pub const UNDO: &str = "Undo"; // resw: Undo
pub const REDO: &str = "Redo"; // resw: Redo
pub const SELECTION: &str = "Selection"; // resw: Selection
pub const SELECT_ALL: &str = "Select all"; // resw: SelectAll
pub const INVERT_SELECTION: &str = "Invert selection"; // resw: InvertSelection
pub const CLEAR_SELECTION: &str = "Clear selection"; // resw: ClearSelection
pub const SORT: &str = "Sort"; // resw: Sort
pub const SIZE_COMPACT: &str = "Compact"; // resw: Compact
pub const SIZE_SMALL: &str = "Small"; // resw: Small
pub const SIZE_MEDIUM: &str = "Medium"; // resw: Medium
pub const SIZE_LARGE: &str = "Large"; // resw: Large
pub const SIZE_EXTRA_LARGE: &str = "Extra large"; // resw: ExtraLarge
pub const ASCENDING: &str = "Ascending"; // resw: Ascending
pub const DESCENDING: &str = "Descending"; // resw: Descending
pub const SORT_FOLDERS_FIRST: &str = "Sort folders first"; // resw: SortFoldersFirst
pub const SORT_FILES_FIRST: &str = "Sort files first"; // resw: SortFilesFirst
pub const SORT_TOGETHER: &str = "Sort files and folders together"; // resw: SortFilesAndFoldersTogether
pub const LAYOUT: &str = "Layout"; // resw: Layout
pub const DETAILS: &str = "Details"; // resw: Details
pub const GRID: &str = "Grid"; // resw: Grid
pub const HIDDEN_ITEMS: &str = "Hidden items"; // resw: HiddenItems
pub const SHOW_DOT_FILES: &str = "Show dot files"; // resw: ShowDotFiles
pub const FILE_EXTENSIONS: &str = "File extensions"; // resw: ShowFileExtensions
pub const NAME: &str = "Name"; // resw: Name
pub const DATE_MODIFIED: &str = "Date modified"; // resw: DateModifiedLowerCase
pub const DATE_CREATED: &str = "Date created"; // resw: DateCreated
pub const TYPE: &str = "Type"; // resw: Type
pub const SIZE: &str = "Size"; // resw: Size
pub const SIZE_ALL_COLUMNS_TO_FIT: &str = "Size all columns to fit"; // resw: SizeAllColumnsToFit
pub const SET_AS_DEFAULT: &str = "Set as default"; // resw: SetAsDefault
pub const PATH: &str = "Path"; // resw: Path
pub const ORIGINAL_PATH: &str = "Original path"; // resw: OriginalPath
pub const DATE_DELETED: &str = "Date deleted"; // resw: DateDeleted
pub const EMPTY_FOLDER: &str = "This folder is empty."; // resw: EmptyFolder.Text
pub const NO_SEARCH_RESULTS: &str = "No items found"; // resw: NoSearchResultsFound
pub const SEARCH_RESULTS_FOR: &str = "Search results for `{0}`"; // resw: SearchResultsFor
pub const INVALID_LOCATION: &str = "Invalid location"; // resw: InvalidLocation
pub const EMPTY_RECYCLE_BIN: &str = "Empty Recycle Bin"; // resw: EmptyRecycleBin
pub const EMPTY_BIN_TITLE: &str = "Empty recycle bin"; // resw: ConfirmEmptyBinDialogTitle
pub const EMPTY_BIN_CONTENT: &str = "Are you sure you want to permanently delete all these items?"; // resw: ConfirmEmptyBinDialogContent
pub const RESTORE: &str = "Restore"; // resw: Restore
pub const RESTORE_ALL: &str = "Restore All Items"; // resw: RestoreAllItems
pub const DELETE_PERMANENTLY: &str = "Delete permanently"; // resw: DeletePermanently
pub const PERMANENTLY_DELETE: &str = "Permanently delete"; // resw: DeleteItemsDialogPermanentlyDeleteCheckBox.Content
pub const DELETE_ITEMS_TITLE: &str = "Delete {0, plural, one {item} other {items}}"; // resw: DeleteItemsDialogTitle
pub const CONFLICTS_TITLE: &str = "Conflicting {0, plural, one {file name} other {file names}}"; // resw: ConflictingItemsDialogTitle
pub const CONFLICTS_SUBTITLE: &str =
    "{0, plural, one {There is one conflicting file name} other {There are # conflicting file names}}"; // resw: ConflictingItemsDialogSubtitleConflicts
pub const GENERATE_NEW_NAME: &str = "Generate new name"; // resw: GenerateNewName
pub const REPLACE_EXISTING: &str = "Replace existing"; // resw: ReplaceExisting
pub const SKIP: &str = "Skip"; // resw: Skip
pub const APPLY_TO_ALL: &str = "Apply this action to all conflicting items"; // resw: ApplyToAllConflictingItems
pub const CONTINUE: &str = "Continue"; // resw: ConflictingItemsDialogPrimaryButtonText
pub const CANCEL: &str = "Cancel"; // resw: Cancel
pub const OK: &str = "OK"; // resw: OK
pub const SELECTED_ITEMS: &str = "{0, plural, one {# item selected} other {# items selected}}"; // resw: SelectedItems
pub const ITEMS: &str = "{0, plural, one {item} other {items}}"; // resw: Items
pub const CLEAR_COMPLETED: &str = "Clear completed"; // resw: ClearCompleted
pub const SPEED: &str = "Speed:"; // resw: SpeedWithColon
pub const PROCESSED_SIZE: &str = "{0} of {1} processed"; // resw: StatusCenter_ProcessedSize_Header
pub const PROCESSED_ITEMS: &str = "{0}/{1, plural, one {# item} other {# items}} processed"; // resw: StatusCenter_ProcessedItems_Header
pub const DISCOVERED: &str = "Discovered {0, plural, one {# item} other {# items}}"; // resw: StatusCenter_CopyDiscovery_Header
pub const DISCOVERING_ITEMS: &str = "Discovering items..."; // resw: DiscoveringItems
pub const PROCESSING_ITEMS: &str = "Processing items..."; // resw: ProcessingItems
pub const NAME_WITH_COLON: &str = "Name:"; // resw: NameWithColon
pub const CANCELING: &str = "Canceling"; // resw: Canceling
pub const CLEAR: &str = "Clear"; // resw: Clear
pub const MORE_OPTIONS: &str = "More options..."; // resw: MoreOptions
pub const NO_FILE_OPERATIONS: &str = "No ongoing file operations"; // resw: NoFileOperations
pub const SIZE_PER_SECOND: &str = "{0}/s"; // explorer: STAT-04, StatusCenterItem.cs's $"{…ToSizeString()}/s"
pub const ITEMS_PER_SECOND: &str = "{0} items/s"; // explorer: STAT-04, StatusCenterItem.cs's $"{…:0} items/s"
pub const NO_SPEED: &str = "N/A"; // explorer: STAT-04, StatusCenterItem.cs's "N/A"
pub const SPEED_GRAPH: &str = "Speed graph"; // explorer: STAT-04, the card's chevron (Files' has no name; a screen reader needs one, AC-FILES-1-10)
pub const FILE_NOT_FOUND_TITLE: &str = "File Not Found"; // resw: FileNotFoundDialogTitle
pub const FILE_NOT_FOUND_TEXT: &str = "The file you are attempting to access may have been moved or deleted."; // resw: FileNotFoundDialogText
pub const ITEM_EXISTS_TITLE: &str = "Item already exists"; // resw: ItemAlreadyExistsDialogTitle
pub const ITEM_EXISTS_TEXT: &str = "An item with this name already exists in this directory."; // resw: ItemAlreadyExistsDialogContent
pub const COPY_IN_PROGRESS: &str = "Copying {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CopyInProgress_Header
pub const COPY_COMPLETE: &str = "Copied {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CopyComplete_Header
pub const COPY_CANCELED: &str = "Canceled copying {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CopyCanceled_Header
pub const COPY_FAILED: &str = "Error copying {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CopyFailed_Header
pub const MOVE_IN_PROGRESS: &str = "Moving {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_MoveInProgress_Header
pub const MOVE_COMPLETE: &str = "Moved {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_MoveComplete_Header
pub const MOVE_CANCELED: &str = "Canceled moving {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_MoveCanceled_Header
pub const MOVE_FAILED: &str = "Error moving {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_MoveFailed_Header
pub const DELETE_IN_PROGRESS: &str = "Deleting {0, plural, one {# item} other {# items}} from \"{1}\""; // resw: StatusCenter_DeleteInProgress_Header
pub const DELETE_COMPLETE: &str = "Deleted {0, plural, one {# item} other {# items}} from \"{1}\""; // resw: StatusCenter_DeleteComplete_Header
pub const DELETE_CANCELED: &str = "Canceled deleting {0, plural, one {# item} other {# items}} from \"{1}\""; // resw: StatusCenter_DeleteCanceled_Header
pub const DELETE_FAILED: &str = "Error deleting {0, plural, one {# item} other {# items}} from \"{1}\""; // resw: StatusCenter_DeleteFailed_Header
pub const COMPRESS_IN_PROGRESS: &str = "Compressing {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CompressInProgress_Header
pub const COMPRESS_COMPLETE: &str = "Compressed {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CompressComplete_Header
pub const COMPRESS_CANCELED: &str = "Canceled compressing {0} items to \"{1}\""; // resw: StatusCenter_CompressCanceled_Header
pub const COMPRESS_FAILED: &str = "Error compressing {0, plural, one {# item} other {# items}} to \"{1}\""; // resw: StatusCenter_CompressFailed_Header
pub const DECOMPRESS_IN_PROGRESS: &str = "Extracting \"{0}\" to \"{1}\""; // resw: StatusCenter_DecompressInProgress_Header
pub const DECOMPRESS_COMPLETE: &str = "Extracted \"{0}\" to \"{1}\""; // resw: StatusCenter_DecompressComplete_Header
pub const DECOMPRESS_CANCELED: &str = "Canceled extracting \"{0}\" to \"{1}\""; // resw: StatusCenter_DecompressCanceled_Header
pub const DECOMPRESS_FAILED: &str = "Error extracting \"{0}\" to \"{1}\""; // resw: StatusCenter_DecompressFailed_Header
pub const GENERAL: &str = "General"; // resw: General
pub const PERMISSIONS: &str = "Permissions"; // explorer: PROP-11 POSIX permissions page
pub const HASHES: &str = "Hashes"; // explorer: PROP-14 file checksums page
pub const LOCATION: &str = "Location:"; // resw: Location
pub const SIZE_ON_DISK: &str = "Size on disk:"; // resw: SizeOnDiskLabel
pub const ACCESSED: &str = "Accessed:"; // resw: Accessed
pub const CREATED: &str = "Created:"; // resw: PropertiesCreated.Text
pub const MODIFIED: &str = "Modified:"; // resw: PropertiesModified.Text
pub const SIZE_LABEL: &str = "Size:"; // resw: SizeLabel
pub const ITEM_TYPE: &str = "Type:"; // resw: ItemType
pub const ATTRIBUTES: &str = "Attributes"; // resw: Attributes
pub const READ_ONLY: &str = "Read-only"; // resw: PropertiesDialogReadOnly.Text
pub const HIDDEN: &str = "Hidden"; // resw: Hidden
pub const FILES_AND_FOLDERS: &str =
    "{0, number} {0, plural, one {file} other {files}}, {1, number} {1, plural, one {folder} other {folders}}"; // resw: PropertiesFilesAndFoldersCountString
pub const ALL_IN: &str = "All in {0}"; // resw: PropertiesCombinedItemLocation
pub const USED_SPACE: &str = "Used space:"; // resw: PropertiesDriveUsedSpace.Text
pub const FREE_SPACE: &str = "Free space:"; // resw: PropertiesDriveFreeSpace.Text
pub const CAPACITY: &str = "Capacity:"; // resw: PropertiesDriveCapacity.Text
pub const DRIVE_FILE_SYSTEM: &str = "File system:"; // resw: PropertiesDriveFileSystem.Text
pub const SAVE: &str = "Save"; // resw: Save
pub const ITEM_NAME: &str = "Item Name"; // resw: PropertyItemName
pub const MORE_DETAILS: &str = "More details"; // resw: MoreDetails
pub const BYTES: &str = "Bytes"; // resw: Bytes
/// The Read-only check box, for a screen reader (its text beside it is `READ_ONLY`).
pub const READ_ONLY_NAME: &str = "Read only"; // resw: ReadOnly
pub const ALL_TYPE_OF: &str = "All type of {0}"; // resw: PropertiesDriveItemTypesEquals
pub const DIFFERENT_TYPES: &str = "Different types"; // resw: PropertiesDriveItemTypeDifferent
pub const DRIVE_TYPE_FIXED: &str = "Fixed Disk Drive"; // resw: DriveTypeFixed
pub const DRIVE_TYPE_REMOVABLE: &str = "Removable Storage Device"; // resw: DriveTypeRemovable
pub const DRIVE_TYPE_NETWORK: &str = "Network Drive"; // resw: DriveTypeNetwork
pub const DRIVE_TYPE_UNMOUNTED: &str = "Unmounted Drive"; // resw: DriveTypeNoRootDirectory
pub const CLEANUP_DRIVE: &str = "Cleanup your drive contents"; // resw: CleanupDrive
pub const FORMAT_DRIVE: &str = "Format drive"; // resw: FormatDrive
pub const CLEANUP: &str = "Cleanup"; // resw: Cleanup
pub const FORMAT: &str = "Format"; // resw: FormatDriveText
pub const CANNOT_BE_DONE: &str = "This action cannot be done"; // resw: ErrorDialogThisActionCannotBeDone
pub const NAME_NOT_ALLOWED: &str = "The specified item name is invalid"; // resw: ErrorDialogNameNotAllowed
// Windows' Format dialog (OPS-38; shell32's, not Files'): its title, fields, warning and messages.
pub const FORMAT_TITLE: &str = "Format {0}"; // explorer: OPS-38, Windows' Format dialog (no resw key)
pub const FORMAT_CAPACITY: &str = "Capacity:"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_FILE_SYSTEM: &str = "File system"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_DEFAULT: &str = "{0} (Default)"; // explorer: OPS-38, Windows' Format dialog marks the default file system
pub const FORMAT_UNIT: &str = "Allocation unit size"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_DEFAULT_UNIT: &str = "Default allocation size"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_UNIT_BYTES: &str = "{0} bytes"; // explorer: OPS-38, Windows' Format dialog's sizes below 16 KB
pub const FORMAT_UNIT_KILOBYTES: &str = "{0} kilobytes"; // explorer: OPS-38, Windows' Format dialog's larger sizes
pub const FORMAT_LABEL: &str = "Volume label"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_OPTIONS: &str = "Format options"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_QUICK: &str = "Quick Format"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_START: &str = "Start"; // explorer: OPS-38, Windows' Format dialog
pub const FORMAT_WARNING: &str =
    "WARNING: Formatting will erase ALL data on this disk.\nTo format the disk, click OK. To quit, click CANCEL."; // explorer: OPS-38, Windows' confirmation
pub const FORMAT_COMPLETE: &str = "Format Complete."; // explorer: OPS-38, Windows' message
pub const FORMAT_SYSTEM: &str = "You can't format this volume. It contains the system that you are using. Formatting this volume could cause your computer to stop working."; // explorer: OPS-38, Windows' refusal, which names Windows (the branding rule)
pub const FORMAT_SYSTEM_DISK: &str = "You can't format this volume. It is on the same disk as the system that you are using. Formatting this volume could cause your computer to stop working."; // explorer: OPS-38, the owner's rule (2026-11-30), in Windows' words for the system drive
pub const LABEL_SYSTEM_DISK: &str =
    "You can't change the label of this volume. It is on the same disk as the system that you are using."; // explorer: PROP-04, the owner's rule (2026-11-30), in the words of Windows' refusal to format
pub const FORMAT_FAILED: &str = "File Explorer was unable to complete the format."; // explorer: OPS-38, Windows' "Windows was unable to complete the format." (the branding rule)
pub const FORMAT_NEEDS: &str = "This file system needs {0}, which is not installed."; // explorer: OPS-38, udisks2 makes it with a program Windows does not need
// Windows' Disk Cleanup (OPS-39; cleanmgr's, not Files'): what it lists and asks.
pub const CLEANUP_TITLE: &str = "Disk Cleanup for {0}"; // explorer: OPS-39, Windows' Disk Cleanup (no resw key)
pub const CLEANUP_NAME: &str = "Disk Cleanup"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_INTRO: &str = "You can use Disk Cleanup to free up to {0} of disk space on {1}."; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_FILES: &str = "Files to delete:"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_TOTAL: &str = "Total amount of disk space you gain:"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_DESCRIPTION: &str = "Description"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_CALCULATING: &str = "Calculating..."; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_CONFIRM: &str = "Are you sure you want to permanently delete these files?"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_DELETE: &str = "Delete Files"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_RECYCLE_BIN: &str = "The Recycle Bin contains files you have deleted from your computer. These files are not permanently removed until you empty the Recycle Bin."; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_THUMBNAILS: &str = "Thumbnails"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_THUMBNAILS_ABOUT: &str = "Your computer keeps a copy of all of your picture, video, and document thumbnails so they can be displayed quickly when you open a folder. If you delete these thumbnails, they will be automatically recreated as needed."; // explorer: OPS-39, Windows' text, which names Windows (the branding rule)
pub const CLEANUP_TEMPORARY: &str = "Temporary files"; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_TEMPORARY_ABOUT: &str = "Programs sometimes store temporary information in the TEMP folder. Before a program closes, it usually deletes this information. You can safely delete temporary files that have not been modified in over a week."; // explorer: OPS-39, Windows' Disk Cleanup
pub const CLEANUP_CACHE: &str = "Cache files"; // explorer: OPS-39, the user's cache folder, which Windows' Disk Cleanup does not list
pub const CLEANUP_CACHE_ABOUT: &str = "Programs keep copies of what they have downloaded or worked out in your cache folder so they can show it again quickly. If you delete these files, programs make them again as needed."; // explorer: OPS-39, the user's cache folder (no Windows text)
pub const FREE_OF: &str = "{0} free of {1}"; // resw: DriveFreeSpaceAndCapacity
pub const EJECT: &str = "Eject"; // resw: Eject
pub const RENAME_FAILED: &str = "Failed to rename item"; // resw: ItemRenameFailed
pub const EXTENSION_CHANGE: &str =
    "If you change a file extension, the file might become unusable. Are you sure you want to change it?"; // resw: RenameFileDialogText
pub const YES: &str = "Yes"; // resw: Yes
pub const NO: &str = "No"; // resw: No
pub const MINIMIZE: &str = "Minimize"; // explorer: Windows' caption button tooltip (WinUI draws it, no resw key)
pub const MAXIMIZE: &str = "Maximize"; // explorer: Windows' caption button tooltip (WinUI)
pub const RESTORE_DOWN: &str = "Restore Down"; // explorer: Windows' caption button tooltip (WinUI)
pub const CLOSE_WINDOW: &str = "Close"; // explorer: Windows' caption button tooltip (WinUI)
pub const CANNOT_RECYCLE: &str = "These items can't be moved to the Recycle Bin. Delete them permanently?"; // explorer: TRASH-06, Windows' wording (no resw key)
pub const OPEN_IN_TERMINAL: &str = "Open in Terminal"; // explorer: resw OpenTerminal says "Open in Windows Terminal"; OPS-22 opens the desktop's terminal
pub const OPEN_IN_POWERSHELL: &str = "Open in PowerShell"; // explorer: H149 opens NeoDesk PowerShell 7 in the active folder
pub const RUN_WITH_POWERSHELL: &str = "Run with PowerShell"; // explorer: H149 executes a .ps1 script in NeoDesk PowerShell 7
pub const FILE: &str = "File"; // resw: File
pub const HIDE_SECTION: &str = "Hide {0} section"; // resw: SideBarHideSectionFromSideBarText
pub const CREATE_A_NEW_ITEM: &str = "Create a new item"; // resw: AddDialog.Title
pub const CHOOSE_A_TYPE: &str = "Choose a type for this new item below"; // resw: AddDialogDescription.Text
pub const CREATES_AN_EMPTY_FOLDER: &str = "Creates an empty folder"; // resw: AddDialogListFolderSubHeader
pub const CREATES_AN_EMPTY_FILE: &str = "Creates an empty file"; // resw: AddDialogListFileSubHeader
pub const CREATE_NEW_ITEM: &str = "Create new {0}"; // resw: CreateNewItemTitle
pub const ENTER_AN_ITEM_NAME: &str = "Enter an item name"; // resw: EnterAnItemName
pub const INVALID_FILENAME: &str = "The item name specified is invalid"; // resw: InvalidFilename.Text
pub const CREATE: &str = "Create"; // resw: Create
pub const PASTE_TO_SELECTED_FOLDER: &str = "Paste to selected folder"; // resw: PasteToSelectedFolder
pub const FILE_TOO_LARGE: &str = "The following items are too large to be copied to this drive"; // resw: CopyFailureFileToLarge
pub const NO_TERMINAL: &str = "No terminal is installed."; // explorer: Windows always has one (cmd.exe)
pub const CANNOT_FIND: &str = "File Explorer can't find '{0}'. Check the spelling and try again."; // explorer: Windows' "Windows can't find …" (explorer.exe given a path that is not there)
pub const ALWAYS_USE: &str = "Always use this app"; // explorer: OPS-19, Windows' "Open with" picker wording

// Settings (SET-00…SET-ADV): its pages, their cards and their choices.
pub const SETTINGS: &str = "Settings"; // resw: Settings
pub const APPEARANCE: &str = "Appearance"; // resw: Appearance
pub const FILES_AND_FOLDERS_PAGE: &str = "Files & folders"; // resw: FilesAndFolders
pub const ADVANCED: &str = "Advanced"; // resw: Advanced
pub const SEARCH_SETTINGS: &str = "Search settings..."; // resw: SearchSettings
pub const NO_SETTINGS_FOUND: &str = "No settings match your search."; // resw: NoSearchResults
pub const DATE_FORMAT: &str = "Date format"; // resw: DateFormat
pub const DATE_FORMAT_SAMPLE: &str = "ex: {0}, {1}"; // resw: DateFormatSample
pub const DATE_APPLICATION: &str = "Application"; // resw: Application
pub const DATE_SYSTEM: &str = "System"; // resw: SystemTimeStyle
pub const DATE_UNIVERSAL: &str = "Universal"; // resw: Universal
pub const STARTUP_SETTINGS: &str = "Startup settings"; // resw: StartupSettings
pub const STARTUP_NEW_TAB: &str = "Open a new tab"; // resw: SettingsOnStartupOpenANewTab.Content
pub const STARTUP_CONTINUE: &str = "Continue where you left off"; // resw: SettingsOnStartupContinueWhereYouLeftOff.Content
pub const STARTUP_PAGES: &str = "Open a specific page or pages"; // resw: SettingsOnStartupOpenASpecificPage.Content
pub const ADD_PAGE: &str = "Add page"; // resw: AddPage
pub const BROWSE: &str = "Browse"; // resw: Browse
pub const REMOVE: &str = "Remove"; // resw: Remove
pub const OPEN_TAB_IN_EXISTING: &str = "Open tab in existing instance when opening File Explorer from another app"; // explorer: resw OpenTabInExistingInstance, which names the product (the branding rule)
pub const WIDGETS: &str = "Widgets"; // resw: Widgets
pub const THEME: &str = "Theme"; // resw: SettingsAppearanceTheme
pub const USE_SYSTEM_SETTING: &str = "Use system setting"; // resw: UseSystemSetting
pub const LIGHT_THEME: &str = "Light"; // resw: LightTheme
pub const DARK_THEME: &str = "Dark"; // resw: DarkTheme
pub const BACKDROP: &str = "Backdrop"; // resw: BackdropMaterial
pub const BACKDROP_NONE: &str = "None"; // resw: None
pub const ACRYLIC: &str = "Acrylic"; // resw: Acrylic
pub const THIN_ACRYLIC: &str = "Thin Acrylic"; // resw: ThinAcrylic
pub const MICA: &str = "Mica"; // resw: Mica
pub const MICA_ALT: &str = "Mica Alt"; // resw: MicaAlt
pub const SHOW_STATUS_BAR: &str = "Show status bar"; // resw: ShowStatusBar
pub const ITEM_COUNT_FORMAT: &str = "Item count format"; // resw: ItemCountFormat
pub const TOTAL_COUNT: &str = "Total count"; // resw: TotalCount
pub const SEPARATE_COUNTS: &str = "Separate file and folder counts"; // resw: SeparateFileAndFolderCounts
pub const SYNC_FOLDER_PREFERENCES: &str = "Sync layout and sorting preferences across directories"; // resw: SyncFolderPreferencesAcrossDirectories
pub const SECTIONS_HIDDEN_MESSAGE: &str =
    "You can add sections to the sidebar by right-clicking and selecting the sections you want to add"; // resw: SectionsHiddenMessage
pub const LAYOUT_TYPE: &str = "Layout type"; // resw: LayoutType
pub const SORTING_AND_GROUPING: &str = "Sorting and grouping"; // resw: SortingAndGrouping
pub const SORT_BY: &str = "Sort by"; // resw: SortBy
pub const SORT_IN_DESCENDING_ORDER: &str = "Sort in descending order"; // resw: SortInDescendingOrder
pub const SORT_PRIORITY: &str = "Sort priority"; // resw: SortPriority
pub const SORT_FOLDERS_FIRST_LONG: &str = "Sort folders first"; // resw: SortFoldersFirst
pub const SORT_FILES_FIRST_LONG: &str = "Sort files first"; // resw: SortFilesFirst
pub const SORT_TOGETHER_LONG: &str = "Sort files and folders together"; // resw: SortFilesAndFoldersTogether
pub const DETAILS_VIEW: &str = "Details view"; // resw: DetailsView
pub const AUTO_SIZE_COLUMNS: &str = "Automatically fit columns to content"; // resw: AutoSizeColumnsInDetailsLayout
pub const COLUMNS: &str = "Columns"; // resw: Columns
pub const SIZE_COLUMN: &str = "Size column"; // resw: SizeColumn
pub const TYPE_COLUMN: &str = "Type column"; // resw: TypeColumn
pub const DATE_COLUMN: &str = "Date column"; // resw: DateColumn
pub const DISPLAY: &str = "Display"; // resw: Display
pub const SHOW_HIDDEN_ITEMS: &str = "Show hidden files and folders"; // resw: SettingsFilesAndFoldersShowHiddenItems
pub const SHOW_FILE_EXTENSIONS: &str = "Show extensions for known file types"; // resw: SettingsFilesAndFoldersShowFileExtensions
pub const SHOW_THUMBNAILS: &str = "Show thumbnails"; // resw: SettingsFilesAndFoldersShowThumbnails
pub const BEHAVIORS: &str = "Behaviors"; // resw: Behaviors
pub const SINGLE_CLICK_TO_OPEN: &str = "Open items with a single click"; // resw: SingleClickToOpen
pub const OPEN_FILES_WITH_ONE_CLICK: &str = "Open files with a single click"; // resw: OpenFilesWithOneClick
pub const OPEN_FOLDERS_WITH_ONE_CLICK: &str = "Open folders with a single click"; // resw: OpenFolderWithOneClick
pub const NEVER: &str = "Never"; // resw: Never
pub const ONLY_FOR_TOUCH: &str = "When using touch"; // resw: OnlyForTouch
pub const ONLY_FOR_MOUSE: &str = "When using mouse"; // resw: OnlyForMouse
pub const ALWAYS: &str = "Always"; // resw: Always
pub const DURING_FILE_OPERATIONS: &str = "During file operations"; // resw: DuringOngoingFileOperations
pub const SHOW_STATUS_CENTER_BUTTON: &str = "Show status center button"; // resw: ShowStatusCenterButton
pub const ADDRESS_BAR: &str = "Address bar"; // resw: AddressBar
pub const DELETE_CONFIRMATION: &str = "Show confirmation dialog when deleting items"; // resw: ShowConfirmationWhenDeletingItems
pub const PERMANENT_DELETION_ONLY: &str = "Permanent deletion only"; // resw: PermanentDeletionOnly
pub const EXTENSION_WARNING: &str = "Show warning when changing file extensions"; // resw: ShowFileExtensionWarning
pub const SIZE_FORMAT: &str = "Size format"; // resw: SizeFormat
pub const BINARY: &str = "Binary"; // resw: Binary
pub const DECIMAL: &str = "Decimal"; // resw: Decimal
pub const EXPERIMENTAL: &str = "Experimental feature flags"; // resw: ExperimentalFeatureFlags
pub const DEFAULT_FILE_MANAGER: &str = "Set File Explorer as the default file manager"; // explorer: resw SettingsSetAsDefaultFileManager, which names the product (the branding rule)
pub const DEFAULT_FILE_MANAGER_STATE: &str = "File Explorer opens folders when neodesk migrate --explorer has made it the default, and stops when the migration is rolled back."; // explorer: SET-ADV-03, Files' registry warning has no meaning here; the switch is the migration's
pub const TOGGLE_ON: &str = "On"; // explorer: WinUI's ToggleSwitch OnContent (no resw key)
pub const TOGGLE_OFF: &str = "Off"; // explorer: WinUI's ToggleSwitch OffContent (no resw key)

/// One ICU `MessageFormat` argument (`{0}`, `{0, number}` or `{0, plural, one {…} other {…}}`) filled in, as Files'
/// `GetLocalizedFormatResource` does for English: "one" for exactly 1, "other" otherwise, `#` the count.
#[must_use]
pub fn format(template: &str, values: &[i64]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some((argument, after)) = balanced(&rest[open..]) else {
            out.push_str(&rest[open..]);
            return out;
        };
        out.push_str(&fill(argument, values));
        rest = after;
    }
    out.push_str(rest);
    out
}

/// An archive that was cut off or changed.
pub const EXTRACT_DAMAGED: &str =
    "\u{201c}{0}\u{201d} is damaged or incomplete. If you downloaded it, download it again."; // explorer: Files says only that extracting failed (#215)
/// An archive packed in a way nothing here can unpack.
pub const EXTRACT_UNKNOWN_METHOD: &str =
    "\u{201c}{0}\u{201d} is compressed in a way that File Explorer does not support."; // explorer: Files says only that extracting failed (#215)
/// The disk is full.
pub const EXTRACT_NO_SPACE: &str = "There is not enough space on this disk to extract \u{201c}{0}\u{201d}."; // explorer: Files says only that extracting failed (#215)
/// A folder the user may not change.
pub const EXTRACT_NOT_ALLOWED: &str =
    "You do not have permission to extract \u{201c}{0}\u{201d} into this folder. Copy it to another folder first."; // explorer: Files says only that extracting failed (#215)
/// The title of the question for an archive's password.
pub const ARCHIVE_PASSWORD_TITLE: &str = "Archive password"; // resw: ArchivePassword
/// The question itself.
pub const ARCHIVE_PASSWORD: &str = "\u{201c}{0}\u{201d} is protected with a password."; // explorer: Files' dialog does not say which archive it asks for (#215)
/// The question after a password that did not fit.
pub const ARCHIVE_PASSWORD_WRONG: &str = "The password is incorrect. Try again."; // resw: CredentialDialogIncorrectPassword
/// The box for the password.
pub const PASSWORD: &str = "Password"; // resw: Password

/// `template` with `{0}`, `{1}` … replaced by the texts (for arguments that are names, not counts).
#[must_use]
pub fn with_texts(template: &str, texts: &[&str]) -> String {
    texts.iter().enumerate().fold(template.to_owned(), |t, (i, text)| t.replace(&format!("{{{i}}}"), text))
}

/// The `{…}` at the start of `text` (without its braces) and what follows it.
fn balanced(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..at], &text[at + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn fill(argument: &str, values: &[i64]) -> String {
    let mut parts = argument.splitn(3, ',').map(str::trim);
    let index: Option<usize> = parts.next().and_then(|i| i.parse().ok());
    let Some(value) = index.and_then(|i| values.get(i)).copied() else {
        return format!("{{{argument}}}"); // a text argument: left for `with_texts`
    };
    match (parts.next(), parts.next()) {
        (Some("plural"), Some(cases)) => {
            let wanted = if value == 1 { "one" } else { "other" };
            plural_case(cases, wanted)
                .or_else(|| plural_case(cases, "other"))
                .unwrap_or_default()
                .replace('#', &grouped(value))
        }
        (Some("number"), _) => grouped(value),
        _ => value.to_string(),
    }
}

fn plural_case(cases: &str, wanted: &str) -> Option<String> {
    let mut rest = cases.trim();
    while !rest.is_empty() {
        let open = rest.find('{')?;
        let name = rest[..open].trim();
        let (body, after) = balanced(&rest[open..])?;
        if name == wanted {
            return Some(body.to_owned());
        }
        rest = after.trim_start();
    }
    None
}

/// "1,234": .NET's `{0:N0}` for English.
#[must_use]
pub fn grouped(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    if value < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plurals_and_numbers_are_filled_as_files_fills_them() {
        assert_eq!(format(SELECTED_ITEMS, &[1]), "1 item selected");
        assert_eq!(format(SELECTED_ITEMS, &[12]), "12 items selected");
        assert_eq!(format(FILES_AND_FOLDERS, &[1234, 1]), "1,234 files, 1 folder");
        assert_eq!(format(DELETE_ITEMS_TITLE, &[2]), "Delete items");
        assert_eq!(format(CONFLICTS_SUBTITLE, &[1]), "There is one conflicting file name");
        assert_eq!(format(CONFLICTS_SUBTITLE, &[3]), "There are 3 conflicting file names");
        let copying = with_texts(&format(COPY_IN_PROGRESS, &[5]), &["", "Documents"]);
        assert_eq!(copying, "Copying 5 items to \"Documents\"");
        assert_eq!(with_texts(SEARCH_RESULTS_FOR, &["cat"]), "Search results for `cat`");
        assert_eq!(grouped(-1_000_000), "-1,000,000");
        assert_eq!(format("unbalanced {0", &[1]), "unbalanced {0");
    }
}
