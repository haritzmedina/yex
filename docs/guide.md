# yex User Guide

A practical guide to navigating, searching, and working faster in **yex**.

- [Configuration Reference (`config.toml` & `recent.json`)](configuration.md)
- [Custom Integrations & AI Setup](custom-integrations.md)
- [Command-Line Interface (CLI)](cli.md)

---

## Navigation & Titlebar Tabs

- **Titlebar-integrated tabs:** Open multiple folders in the same window (`Ctrl+T`), cycle with `Ctrl+Tab` / `Ctrl+Shift+Tab`, and close with `Ctrl+W`. You can also detach a tab into a new window or drag files between tabs.
- **Address bar & breadcrumbs:** Click any breadcrumb segment to jump up the tree, or press `Ctrl+L` / `Alt+D` / `F4` (or click the bar) to edit the path directly. Supports local paths, UNC paths (`\\server\share`), and `smb://` URLs.
- **Type-ahead selection:** Start typing characters while the file list is focused to jump directly to matching items.
- **Quick deselect:** Press `Esc` when no modal, command palette, popup menu, inline input, or filter box is active to clear the current selection.

---

## Filtering & Recursive Search

- **Instant folder filter (`Ctrl+F` or `F3`):** Filters visible entries in the current folder in real time with zero disk I/O.
- **Recursive search (`Ctrl+Shift+F`):** Toggles recursive search across subfolders and automatically focuses the search box (selecting any previous query) so you can type immediately. Searches run on a background worker thread and can be canceled at any time.

---

## Quick Command Palette (`Ctrl+K`)

Press `Ctrl+K` from anywhere to open the Spotlight-style command palette (100% in-memory, accent-insensitive fuzzy matching).

### Contextual Target Detection
The palette automatically inspects your current selection and displays the target in the subtitle (`On: file.rs`, `On: 3 items`, or `On: current folder`):
- **Quick actions:** Open in new tab / new window, Pin / Unpin folder, Copy path (`Ctrl+Shift+C`), Copy name only, Copy Unix/WSL path (`/`), Properties (`Alt+Enter`), Open in Windows Explorer (`explorer.exe /select,<path>`).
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

## Built-in Views & Tools

### Virtual `.zip` Browser
Double-click or press `Enter` on a `.zip` file to browse its contents inside a read-only tab without extracting first. You can preview files, copy entries, or extract selected/all files to a chosen destination.

### Built-in Recycle Bin
Open the Recycle Bin from the sidebar or `Ctrl+K` to sort, filter, **Restore**, **Copy original location**, **Delete permanently**, or **Empty Recycle Bin**.

### Bulk Rename (`F2` on 2+ items)
Select 2 or more items and press `F2` to open the live-preview bulk rename dialog:
- **Find & Replace** mode (with collision detection)
- **Rename all** mode with sequential numbering formats and padding
- Single-step **Undo (`Ctrl+Z`)** restores the entire renamed batch atomically.

### yex Properties & Streaming SHA-256 (`Alt+Enter`)
Press `Alt+Enter` (or choose *Properties* in the context menu) on a single file, folder, or multi-selection to open the built-in Properties dialog:
- Aggregates total size, file/folder counts, attributes, timestamps, and disk capacity asynchronously.
- For **1 single file**, click **Compute SHA-256** to stream-hash the file on a background thread (constant RAM usage, cancelable by closing the dialog) with a one-click **Copy** button.

---

## Background Sync, Pins & Recent History

- **Event-driven auto-refresh:** Local folders refresh automatically via OS filesystem events (`0%` idle CPU). Network/SMB folders use lightweight polling only while the window is focused and visible.
- **Bidirectional Quick Access pin sync:** Pinning or unpinning folders in `yex` syncs with Windows Explorer Quick Access (and you can import existing Windows pins from *Settings → Quick Access*).
- **Persistent recent history (`recent.json`):** Remembers opened folders and interacted files (up to `500` entries, case-insensitive deduplication) with configurable retention (**1 day / 1 week / 1 month**, default **1 week**) and an optional toggle to include or exclude network/UNC paths (excluded by default). See [Configuration Reference](configuration.md#recent-history-recentjson).

---

## Keyboard Shortcuts

All shortcuts below are verified against `src/app.rs`:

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
| `Alt+P` | Toggle preview pane |
| `Alt+Left` / `Mouse Back` | Navigate back |
| `Alt+Right` / `Mouse Forward` | Navigate forward |
| `Alt+Up` / `Backspace` | Go to parent folder |
| `F5` | Reload current folder |
| `Enter` | Open selected file, folder, or `.zip` archive |
| `Alt+Enter` | Open yex Properties for selection (or current folder) |
| `F2` | Rename (1 item) or Bulk Rename (2+ items) |
| `Ctrl+Shift+N` | Create new folder |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / Cut / Paste (native Windows clipboard) |
| `Ctrl+Shift+C` | Copy selected path(s) (or current folder path) as text |
| `Ctrl+A` | Select all visible items |
| `Esc` | Close active modal/popup/input, or clear selection |
| `Delete` | Move selection to Recycle Bin |
| `Shift+Delete` | Permanently delete selection (with confirmation) |
| `Ctrl+Z` | Undo last create, rename, batch rename, move, or trash action |
| `Arrow Up` / `Arrow Down` | Move selection |
| `Home` / `End` | Select first / last item |
