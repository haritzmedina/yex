# yex User Guide

A practical guide to navigating, searching, and working faster in **yex**.

## Contents

- [What's New in v1.4.2](#whats-new-in-v142)
- [Navigation & Titlebar Tabs](#navigation--titlebar-tabs)
- [Views, Zoom & Columns](#views-zoom--columns)
- [Filtering & Recursive Search](#filtering--recursive-search)
- [Quick Command Palette (`Ctrl+K`)](#quick-command-palette-ctrlk)
- [Context Menus](#context-menus)
- [Settings & Default Folder Explorer](#settings--default-folder-explorer)
- [Windows Clipboard, DPI & Background Sync](#windows-clipboard-dpi--background-sync)
- [Keyboard Shortcuts](#keyboard-shortcuts)

**Related documentation:** [Configuration Reference (`config.toml` & `recent.json`)](configuration.md) · [Custom Integrations & AI Setup](custom-integrations.md) · [Command-Line Interface (CLI)](cli.md)

---

## What's New in v1.4.2

### Smart Address Bar with File Paths

- Type or paste an existing file path into the address bar — with or without surrounding double quotes (for example `"C:\Users\me\report.txt"`) — and `yex` navigates to the file's parent folder, selects it, and opens it with its default application.
- If the file does not exist but its parent folder does, `yex` opens the parent folder and shows a clean **Path not found** modal explaining that the item does not exist and that its containing folder has been opened. Closing the modal (`OK`, `Enter`, or `Esc`) leaves the folder view intact with no error state.
- If neither the path nor its parent folder exists, the current folder and view stay untouched and the modal cleanly reports that the path and its containing folder do not exist.
- Resolution runs off the UI thread; quoted paths are unquoted, `%VARIABLE%` environment variables are expanded, and relative paths resolve against the current folder.

### Windows Explorer-Style Navigation & Selection

- **Page navigation:** `Page Up` / `Page Down` (*RePág* / *AvPág*) move focus by one visible page according to the current view layout.
- **Range selection:** `Shift` + any movement key (`Arrow` keys, `Home`, `End`, `Page Up`, `Page Down`) extends the selection from the anchor, and crossing the anchor reverses the range.
- **Discontinuous selection:** `Ctrl` + movement moves focus without clearing the current selection; `Space` or `Ctrl+Space` toggles the focused item in or out of the selection.
- **Type-ahead:** typing while the file list is focused selects the first item starting with the typed prefix; repeated identical letters cycle through matching items, and the buffer resets after a short pause.
- **Marquee selection:** drag on empty space to select every item intersecting the rectangle. A plain drag replaces the selection, `Ctrl` toggles the intersected items against the existing selection, and `Shift` adds them. Dragging near a viewport edge auto-scrolls.
- **Middle click:** middle-click a folder in any view, or a folder/drive/network/Recycle Bin entry in the sidebar, to open it in a new tab.
- **Mouse side buttons:** `XButton1` navigates back and `XButton2` navigates forward.

### Native Drag & Drop (Win32 OLE)

- `yex` implements native Win32 OLE drag-and-drop (`IDropSource` / `IDropTarget` with `IDragSourceHelper` / `IDropTargetHelper` and Shell `IDataObject`), so files can be dragged between `yex` windows and other applications, with `Alt+Tab` available while dragging.
- While dragging, a high-contrast badge shows the number of dragged items (`99+` above 99) in a blue-and-white pill rendered for light and dark themes.
- Drop targets include folder rows and folder background, breadcrumbs, sidebar folders and the Recycle Bin, and tabs. Hovering an inactive tab for 500 ms spring-loads and switches to that tab so you can keep dragging into it.
- During a drag, `Ctrl` forces copy, `Shift` forces move, same-volume drops default to move, and cross-volume drops default to copy.
- Press `Esc` or the right mouse button to cancel a drag silently without starting an operation or showing an error.

### Mouse-Wheel Scrolling

- In **List** (*Lista*) view, the mouse wheel scrolls horizontally through the multi-column list.
- In **Details** (*Detalles*) view, the mouse wheel scrolls vertically through rows; hold `Shift` while turning the wheel to scroll the columns horizontally.
- `Ctrl` + mouse wheel continues to zoom across the five view modes.

### Unified Undo/Redo

- A single history of up to 50 actions backs both Undo and Redo:
  - `Ctrl+Z` — Undo
  - `Ctrl+Y` or `Ctrl+Shift+Z` — Redo
  - `Ctrl+K` — contextual **Undo** / **Redo** palette actions (shown when available, with the action description and `Ctrl+Z` shortcut hint)
- The unified history covers **Drag & Drop** moves/copies, **Cut/Paste** moves and **Copy/Paste** copies (including pasted virtual files), **Rename** (`F2` single rename, bulk rename, and case-only renames), **Create** (new folder and new text file), and **Recycle Bin** actions (Undo restores from the Recycle Bin; Redo sends back).
- When a text field or modal has focus, `Ctrl+Z` stays with the text input and does not modify the file undo history.

### Long Paths, Junctions & Symlinks

- **Long paths:** paths longer than 260 characters are supported through the `longPathAware` application manifest and automatic internal `\\?\` / `\\?\UNC\` extended prefixes for long absolute paths. The extended prefix is stripped for display, so the address bar and tabs show clean paths. Directory listing, Properties, copy, rename, move, permanent delete, and Undo work with long paths.
- **Safe junctions and symlinks:** removing a junction or symbolic link (for example with permanent delete or internal cleanup) deletes only the link itself and never the contents of its target.
- **Cycle protection:** Properties (single and multi-selection), copy/transfer operations, and recursive search skip directory junctions and symbolic links instead of following them, so reparse-point cycles cannot hang the operation or inflate folder totals.

---

## Navigation & Titlebar Tabs

> **Quick tip:** Use `Ctrl+T` for a new tab, `Ctrl+L` (or `Alt+D` / `F4`) to type a path, and `Ctrl+W` to close the current tab.

### Everyday Use

- **Titlebar-integrated tabs:** Open multiple folders in the same window (`Ctrl+T`), cycle with `Ctrl+Tab` / `Ctrl+Shift+Tab`, and close with `Ctrl+W`. You can also detach a tab into a new window or drag files between tabs.
- **Address bar & breadcrumbs:** Click any breadcrumb segment to jump up the tree, or press `Ctrl+L` / `Alt+D` / `F4` (or click the bar) to edit the path directly. Supports local paths, UNC paths (`\\server\share`), `smb://` URLs, and existing file paths (with or without surrounding quotes), which navigate to their parent folder and select the file.
- **Type-ahead selection:** Start typing characters while the file list is focused to jump directly to matching items; repeated letters cycle through matches.
- **Quick deselect:** Press `Esc` when no modal, command palette, popup menu, inline input, or filter box is active to clear the current selection.

---

## Views, Zoom & Columns

![yex Large icons view with native thumbnails](screenshots/views-large-icons.png)

> **Quick tip:** Switch view modes with `Ctrl++` / `Ctrl+-` or `Ctrl` + mouse wheel over the file list; your choice is saved automatically.

### Five View Modes

Switch views from the toolbar, **Settings → Appearance → Default view mode**, or `Ctrl+K`:

| Mode | Spanish label | Thumbnail size |
|---|---|---|
| Details | **Detalles** | Icons only (full row metadata) |
| List | **Lista** | Icons only (compact multi-column list) |
| Small icons | **Iconos pequeños** | `96 px` |
| Large icons | **Iconos grandes** | `160 px` |
| Giant icons | **Iconos gigantes** | `256 px` |

- **View zoom:** Move through the ordered scale (`Detalles` → `Lista` → `Iconos pequeños` → `Iconos grandes` → `Iconos gigantes`) with `Ctrl` + mouse wheel over the file list, or with `Ctrl++` / `Ctrl+-`. Zoom applies to normal folder tabs (not to Recycle Bin or virtual `.zip` tabs), is blocked while a modal or palette overlay is open, and keyboard zoom is ignored while a text input is focused.
- **Mouse-wheel scrolling:** In **Lista** view the wheel scrolls horizontally through the multi-column list; in **Detalles** view it scrolls vertically, and `Shift` + wheel scrolls the columns horizontally.
- The selected mode is saved immediately to `view_mode` in `config.toml`.

### Resizable Columns in Details View (`Detalles`)

- Drag the separator on the right edge of any column header to resize it. Widths are clamped to safe ranges and persisted in `[column_widths]` (`name`, `size`, `modified`, `created`, `kind`).
- **Double-click a column separator to auto-fit:** Name and Kind are measured against the visible entries (up to the first 120 rows); Size, Modified, and Created reset to their default widths.
- **Reset widths:** Use the column header menu (**Reset column widths**), **Settings → Files & views → Reset column widths**, or `Ctrl+K` → **Reset column widths** (available while `view_mode = "details"`).
- Show/hide the optional Size, Modified, Created, and Kind columns from the column header menu or **Settings → Files & views → Columns in Details mode** (`[columns]`).

### Native Video & Document Thumbnails

> **In short:** Icon modes show real thumbnails for images, videos, PDFs, Office documents, and more — loaded in the background without blocking navigation.

**Technical details:**

- Icon modes load thumbnails asynchronously on two dedicated COM STA worker threads and keep a bounded GPU LRU cache (up to `220` thumbnails).
- Standard images (`png`, `jpg`, `jpeg`, `webp`) are decoded directly in memory. Videos, documents, and additional image formats use Windows Shell's native thumbnail provider via **`IShellItemImageFactory::GetImage`**, up to **`256 px`** (requested at `96`, `160`, or `256 px` depending on the view mode), reusing the Windows thumbnail cache.
- Supported Shell thumbnail extensions include video (`mp4`, `mkv`, `avi`, `mov`, `webm`, `wmv`, `m4v`, `flv`, `mpg`, `mpeg`, `ts`, `m2ts`, `3gp`, `ogv`), documents (`pdf`, `docx`, `xlsx`, `pptx`, `odt`), and extra images (`bmp`, `gif`, `tif`, `tiff`, `heic`, `avif`, `svg`, `psd`). Network thumbnails use cached Shell images only.
- Pending thumbnail jobs are canceled immediately when changing folder or view mode.

---

## Filtering & Recursive Search

> **Quick tip:** Use `Ctrl+F` (`F3`) to filter only what is already visible in the current folder; press `Ctrl+Shift+F` when you need to search subfolders recursively.

- **Instant folder filter (`Ctrl+F` or `F3`):** Filters visible entries in the current folder in real time with zero disk I/O.
- **Recursive search (`Ctrl+Shift+F`):** Toggles recursive search across subfolders and automatically focuses the search box (selecting any previous query) so you can type immediately. Searches run on a background worker thread and can be canceled at any time.

---

## Quick Command Palette (`Ctrl+K`)

Press `Ctrl+K` from anywhere to open the Spotlight-style command palette (100% in-memory, accent-insensitive fuzzy matching).

### Typical Workflow

1. Press `Ctrl+K` to open the palette. Contextual actions for the current selection or folder appear alongside global commands and integrations.
2. Start typing to filter commands and integrations (for example `term`, `theme`, or the name of a custom integration), then press `Enter` to run the highlighted action.

![yex Ctrl+K command palette showing contextual actions](screenshots/ctrl-k-palette.png)

![Filtering commands and integrations in Ctrl+K](screenshots/ctrl-k-filter.png)

> **Quick tip:** The subtitle shows the current target (`On: file.rs`, `On: 3 items`, or `On: current folder`) so you always know what an action will affect.

### Explicit Commands (No Ambiguous Toggles)
Settings and options are exposed as explicit commands, so the action you pick is always unambiguous:
- **Theme:** *Theme: Light*, *Theme: Dark*, *Theme: System*
- **View:** *View: Details*, *View: List*, *View: Small icons*, *View: Large icons*, *View: Giant icons*
- **Hidden files:** *Show hidden files* / *Hide hidden files*
- **Extensions:** *Show file extensions* / *Hide file extensions*
- **Recent history:** *Recent history: Enable* / *Recent history: Disable*
- **Network recent paths:** *Network paths in recent: Include* / *Network paths in recent: Exclude*
- **Windows Terminal:** *Windows Terminal (wt.exe): Enable* / *Windows Terminal (wt.exe): Disable*

### Settings Section Shortcuts
Direct shortcuts open the requested section of Settings:
- **Settings: Appearance** (*Ajustes: Apariencia*)
- **Settings: Files & views** (*Ajustes: Archivos y vistas*)
- **Settings: Integrations** (*Ajustes: Integraciones*)
- **Settings: Quick access** (*Ajustes: Accesos rápidos*)
- **Settings: Updates** (*Ajustes: Actualizaciones*)
- **Settings: Language** (*Ajustes: Idioma*) opens the Appearance section where the language selector lives.

Other palette actions include *Open Settings*, *Toggle preview panel*, *New tab*, *New window*, *Connect network drive*, *Refresh folder*, *New text file*, *New folder*, *Sort by Name / Size / Date modified / Creation date / Type*, *Reload configuration (config.toml)*, *Open config.toml*, *Clear recent history*, *Reset column widths*, *Check for updates now*, and *Empty Recycle Bin*.

### Contextual Target Detection
The palette automatically inspects your current selection and displays the target in the subtitle (`On: file.rs`, `On: 3 items`, or `On: current folder`):
- **Quick actions:** Open in new tab / new window, Pin / Unpin folder, Copy path (`Ctrl+Shift+C`), Copy name only, Copy Unix/WSL path (`/`), Properties (`Alt+Enter`), Open in Windows Explorer (single selected item uses `explorer.exe /select,<path>`; current folder opens normally).
- **On-demand SHA-256:** Available when **exactly 1 file** is selected; opens yex Properties and starts the streaming SHA-256 calculation immediately.
- **Applicable integrations:** Automatically surfaces matching built-in tools (7-Zip, VS Code, Notepad++/Notepad, VLC, Defender, Google Drive) and your `[[custom_integrations]]`.

### Terminal Commands & Ranking
Four dedicated terminal actions are available in `Ctrl+K` (and in the *Open in Terminal* context submenu):
1. **Open in CMD**
2. **Open in CMD (Administrator)** — UAC-elevated via `ShellExecuteExW` (`runas`)
3. **Open in PowerShell**
4. **Open in PowerShell (Administrator)** — UAC-elevated via `ShellExecuteExW` (`runas`)

If **Use Windows Terminal (`wt.exe`)** is enabled in *Settings → Integrations* and `wt.exe` is installed, `yex` launches the exact profile inside Windows Terminal; otherwise it falls back cleanly to `cmd.exe` / `powershell.exe`.

Search ranking in `Ctrl+K` prioritizes:
- `cm` / `cmd` → **CMD** and **CMD (Administrator)** first.
- `power` / `powe` / `ps` → **PowerShell** and **PowerShell (Administrator)** first.
- `terminal` → **PowerShell** options first, followed by **CMD**.

---

## Context Menus

> **Quick tip:** Right-click a folder (or empty space in a folder) to open it in Windows Explorer, or use `Ctrl+K` on a single item to reveal it with `/select,<path>`.

### Open in Windows Explorer (*Abrir en Explorador de Windows*)
- In a normal folder tab, the context menu includes **Open in Windows Explorer** / **Abrir en Explorador de Windows** when **exactly one folder is selected** and in the **empty-space (background) context menu** of the folder.
- It launches the system `explorer.exe` resolved from `SystemRoot` (avoiding loops when `yex` is set as the default folder explorer).
- The entry is not shown for file selections or multi-selection context menus; use `Ctrl+K` on a single item to reveal it in Explorer with `/select,<path>`.

### Built-in Views & Tools

#### Virtual `.zip` Browser
Double-click or press `Enter` on a `.zip` file to browse its contents inside a read-only tab without extracting first. You can preview files, copy entries, or extract selected/all files to a chosen destination.

#### Built-in Recycle Bin
Open the Recycle Bin from the sidebar or `Ctrl+K` to sort, filter, **Restore**, **Copy original location**, **Delete permanently**, or **Empty Recycle Bin**.

#### Bulk Rename (`F2` on 2+ items)
Select 2 or more items and press `F2` to open the live-preview bulk rename dialog:

![yex bulk rename dialog with live preview](screenshots/bulk-rename.png)

- **Find & Replace** mode (with collision detection)
- **Rename all** mode with sequential numbering formats and padding
- Single-step **Undo (`Ctrl+Z`)** restores the entire renamed batch atomically.

> **Quick tip:** Check the live preview before confirming — collisions are highlighted, and `Ctrl+Z` restores the entire batch in one step.

#### yex Properties & Streaming SHA-256 (`Alt+Enter`)
Press `Alt+Enter` (or choose *Properties* in the context menu) on a single file, folder, or multi-selection to open the built-in Properties dialog:

![yex Properties dialog with computed SHA-256 hash](screenshots/properties-sha256.png)

- Aggregates total size, file/folder counts, attributes, timestamps, and disk capacity asynchronously.
- For **1 single file**, click **Compute SHA-256** to stream-hash the file on a background thread with constant RAM usage and a one-click **Copy** button. Close the dialog to cancel an in-progress calculation.

---

## Settings & Default Folder Explorer

Settings is organized into five sections: **Appearance**, **Files & views**, **Integrations**, **Quick access**, and **Updates**.

![yex Settings — Integrations panel](screenshots/settings-integrations.png)

> **Quick tip:** Manage built-in and custom integrations from **Settings → Integrations**; use **Reload configuration** after editing `config.toml` to apply changes without restarting.

### Default Folder Explorer (Opt-in, Installer & Portable Only)

> **Summary:** Optional toggle for the current Windows user only; it writes per-user `HKCU` registry keys and can be reverted at any time. Not available in the Microsoft Store / MSIX build.

- **Settings → Integrations → Set yex as default folder explorer** lets you make `yex` open folders and drives for your Windows user account.
- Enabling asks for confirmation first and writes **only per-user `HKCU` registry keys** (`HKCU\Software\Classes\Directory\shell` and `HKCU\Software\Classes\Drive\shell`, verb `yex_default`). No administrator rights are required.
- You can revert to Windows Explorer at any time with the same toggle in Settings; the installer's uninstaller also removes the per-user default-explorer entries if they belong to `yex`.
- **Availability:** available in the standard per-user installer and portable builds. **Disabled in Microsoft Store / MSIX packages**, where the toggle is shown only as an informational note.

---

## Windows Clipboard, DPI & Background Sync

> **Quick tip:** `Ctrl+C` / `Ctrl+X` / `Ctrl+V` interoperate with Windows Explorer and Remote Desktop, and folders refresh automatically as files change on disk.

### Bidirectional OLE Clipboard (Windows Explorer + RDP)

**Technical details:**

- **Copy / Cut / Paste** interoperates with Windows Explorer, Remote Desktop clipboard redirection (`rdpclip.exe`), and other Shell-aware applications.
- Copy and Cut write the file list as a native Shell OLE `IDataObject` through `OleSetClipboard` (with `Preferred DropEffect` set to copy or move) on a dedicated STA worker thread; if OLE is unavailable, `yex` falls back to `CF_HDROP`. The worker pumps Win32 messages so cross-process consumers can read the data while `yex` is open, and `OleFlushClipboard` is called on exit so copied files remain pasteable after closing `yex`.
- Paste supports both native `CF_HDROP` file lists and virtual files exposed via `FileGroupDescriptorW` + `FileContents` (for example from Remote Desktop or email clients). Virtual files are validated and extracted into the target folder, preserving timestamps when the descriptor provides them.
- **Delete-on-paste / cut semantics:** `yex` honors `Preferred DropEffect` (`DROPEFFECT_MOVE`) and writes the Windows Shell clipboard notifications `Performed DropEffect` and `Paste Succeeded`. After completing an optimized move from a native clipboard file list, it notifies the source and clears the clipboard only if the clipboard sequence number has not changed.

### Multi-Monitor & Per-Monitor V2 DPI
- `yex` declares **Per-Monitor V2 DPI awareness** (`SetProcessDpiAwarenessContext` plus the application manifest).
- Titlebar hit-testing, top-edge/corner resize zones, minimum window size, maximize/restore bounds, and off-screen window recovery are scaled per monitor DPI, including mixed-DPI and offset secondary monitors.
- The native Windows 11 frame keeps rounded corners, shadow, Aero Snap, resizable borders, and dark-mode border synchronization.

### Background Sync, Pins & Recent History
- **Event-driven auto-refresh:** Local folders refresh automatically via OS filesystem events (`0%` idle CPU). Network/SMB folders use lightweight polling only while the window is focused and visible.
- **Bidirectional Quick Access pin sync:** Pinning or unpinning folders in `yex` syncs with Windows Explorer Quick Access (and you can import existing Windows pins from *Settings → Quick Access*).
- **Persistent recent history (`recent.json`):** Remembers opened folders and interacted files (up to `500` entries, case-insensitive deduplication) with configurable retention (**1 day / 1 week / 1 month**, default **1 week**) and an optional toggle to include or exclude network/UNC paths (excluded by default). See [Configuration Reference](configuration.md#recent-history-recentjson).

---

## Keyboard Shortcuts

All shortcuts below are verified against the `src/` source code:

| Shortcut | Action |
|---|---|
| `Ctrl+K` | Open / close Quick Command Palette |
| `Ctrl+T` | New tab |
| `Ctrl+W` | Close current tab (closes window on last tab) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+N` | New window in current folder |
| `Ctrl+L` / `Alt+D` / `F4` | Focus and edit address bar |
| `Ctrl+F` / `F3` | Focus instant folder filter |
| `Ctrl+Shift+F` | Toggle recursive search and focus search input |
| `Ctrl++` / `Ctrl+-` | Zoom view mode across the 5 views (normal folder tabs) |
| `Ctrl` + `Mouse wheel` | Zoom view mode over the file list (normal folder tabs) |
| `Alt+P` | Toggle preview pane |
| `Alt+Left` / `XButton1` (Mouse Back) | Navigate back |
| `Alt+Right` / `XButton2` (Mouse Forward) | Navigate forward |
| `Alt+Up` / `Backspace` | Go to parent folder |
| `F5` | Reload current folder |
| `Enter` | Open selected file, folder, or `.zip` archive |
| `Alt+Enter` | Open yex Properties for selection (or current folder) |
| `F2` | Rename (1 item) or Bulk Rename (2+ items) |
| `Ctrl+Shift+N` | Create new folder |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / Cut / Paste (native Windows OLE clipboard) |
| `Ctrl+Shift+C` | Copy selected path(s) (or current folder path) as text |
| `Ctrl+A` | Select all visible items |
| `Esc` | Close active modal/popup/input, or clear selection |
| `Delete` | Move selection to Recycle Bin |
| `Shift+Delete` | Permanently delete selection (with confirmation) |
| `Ctrl+Z` | Undo last action (Drag & Drop, cut/paste, copy, rename, create, or Recycle Bin) |
| `Ctrl+Y` / `Ctrl+Shift+Z` | Redo last undone action |
| `Arrow` keys / `Home` / `End` | Move selection |
| `Page Up` / `Page Down` (*RePág* / *AvPág*) | Move focus by one visible page |
| `Shift` + movement | Extend selection range from the anchor |
| `Ctrl` + movement | Move focus without clearing the current selection |
| `Space` / `Ctrl+Space` | Toggle focused item in or out of the selection |
| `Ctrl` + marquee drag / `Shift` + marquee drag | Toggle / add items with marquee selection over empty space |
| Middle click | Open the clicked folder (file list or sidebar) in a new tab |
| `Ctrl` + `Mouse wheel` | Zoom view mode over the file list (normal folder tabs) |
| `Shift` + `Mouse wheel` (Details view) | Scroll Details columns horizontally |
