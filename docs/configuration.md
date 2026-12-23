# Configuration Reference

`yex` stores all user settings and history locally in plain text under `%APPDATA%\yex\`:

- `%APPDATA%\yex\config.toml` — Application preferences, columns, column widths, built-in integrations, and declarative `[[custom_integrations]]`.
- `%APPDATA%\yex\recent.json` — Persistent recent folders and files history.

Writes are atomic (written to a `.tmp` file, synced, and renamed) on a dedicated background writer thread.

**Quick navigation:** [General Settings](#general-settings-configtoml) · [Details Columns](#details-view-columns-columns) · [Column Widths](#details-column-widths-column_widths) · [Built-in Integrations](#built-in-integrations-integrations) · [Complete Example](#complete-example-configtoml) · [Recent History](#recent-history-recentjson)

**Related documentation:** [User Guide](guide.md) · [Custom Integrations & AI Setup](custom-integrations.md) · [CLI Reference](cli.md)

> **Quick start:** Most users only need to change `theme`, `language`, or `view_mode` (or use `Ctrl+K` to toggle them). Edit `config.toml` in **Settings → Integrations**, then click **Reload configuration** to apply changes live. All example paths below are placeholders (`D:\Projects\acme-studio`, `C:\Users\demo\...`).

> **Tip:** You can open `config.toml` directly from **Settings → Integrations → Open `config.toml`** and apply manual edits live without restarting by clicking **Reload configuration**.

---

## General Settings (`config.toml`)

All keys are optional; omitted keys fall back to their defaults.

| Key | Type | Default | Allowed values / Description |
|---|---|---|---|
| `theme` | string | `"dark"` | `"dark"`, `"light"`, `"system"` |
| `language` | string | `"system"` | `"system"`, `"en"`, `"es"`, `"eu"`, `"fr"`, `"de"`, `"pt"`, `"it"` |
| `favorites` | `string[]` | `[]` | Pinned Quick Access folder paths |
| `show_hidden` | bool | `false` | Show hidden files and folders |
| `show_system` | bool | `false` | Show protected operating system files |
| `hide_known_extensions` | bool | `false` | Hide common file extensions in file views |
| `folders_first` | bool | `true` | Sort folders before files |
| `view_mode` | string | `"details"` | `"details"` (*Detalles*), `"list"` (*Lista*), `"small_icons"` (*Iconos pequeños*), `"large_icons"` (*Iconos grandes*), `"giant_icons"` (*Iconos gigantes*). The legacy alias `"extra_large_icons"` is accepted for `"giant_icons"` |
| `hidden_quick_access` | `string[]` | `[]` | Quick Access sidebar items to hide. Allowed values: `"home"`, `"desktop"`, `"downloads"`, `"documents"`, `"pictures"`, `"music"`, `"videos"`, `"recycle_bin"` |
| `network_links` | `string[]` | `[]` | Saved UNC/SMB paths shown in the sidebar |
| `transfer_details` | bool | `false` | Show speed, ETA, and throughput graph in the transfer panel |
| `auto_check_updates` | bool | `true` | Check GitHub releases on startup (disabled automatically on MSIX) |
| `restore_session` | bool | `false` | Reopen tabs from the previous session when launched without path arguments |
| `last_session_tabs` | `string[]` | `[]` | Managed automatically on exit |
| `persist_recent` | bool | `true` | Save and restore recent folders/files in `recent.json` |
| `persist_recent_network` | bool | `false` | Include UNC (`\\server\...`) and mapped network drive (`DRIVE_REMOTE`) paths in recent history |
| `recent_retention` | string | `"week"` | `"day"` (24 h), `"week"` (7 days), `"month"` (30 days) |

---

## Details View Columns (`[columns]`)

| Key | Type | Default |
|---|---|---|
| `size` | bool | `true` |
| `modified` | bool | `true` |
| `created` | bool | `false` |
| `kind` | bool | `false` |

---

## Details Column Widths (`[column_widths]`)

Widths are stored as floating-point numbers in logical pixels. Dragging a column separator saves the clamped width automatically; double-clicking a separator auto-fits that column (Name and Kind measure visible entries; Size, Modified, and Created reset to their defaults). Reset all widths from **Settings → Files & views**, from the column header menu, or from `Ctrl+K` → **Reset column widths**.

| Key | Type | Default | Clamp range |
|---|---|---|---|
| `name` | number (float) | `340.0` | `120.0`–`960.0` |
| `size` | number (float) | `110.0` | `70.0`–`260.0` |
| `modified` | number (float) | `190.0` | `110.0`–`340.0` |
| `created` | number (float) | `190.0` | `110.0`–`340.0` |
| `kind` | number (float) | `130.0` | `80.0`–`320.0` |

---

## Built-in Integrations (`[integrations]`)

`yex` auto-detects supported native tools asynchronously in the background after the window appears.

| Key | Type | Default | Description |
|---|---|---|---|
| `terminal` | bool | `true` | Show CMD & PowerShell actions in context menu and `Ctrl+K` |
| `use_windows_terminal` | bool | `true` | Launch CMD/PowerShell (and `kind = "terminal"` custom integrations) inside `wt.exe` when installed |

Each native tool has its own sub-table with `enabled` (`bool`, default `false`) and `path` (`string`, default `""`):
- `[integrations.seven_zip]` — `7zFM.exe` / `7zG.exe`
- `[integrations.notepad_plus_plus]` — `notepad++.exe` (if absent, `yex` automatically falls back to Windows `notepad.exe`)
- `[integrations.vlc]` — `vlc.exe`
- `[integrations.windows_defender]` — `MpCmdRun.exe`
- `[integrations.vscode]` — `Code.exe` or `code.cmd`

> **Windows paths in TOML:** Always use **single quotes** (`'C:\Program Files\...'`) for Windows paths so backslashes are treated literally without TOML escape errors.

---

## Complete Example `config.toml`

```toml
theme = "dark"
language = "system"
favorites = [
    'C:\Users\demo\Documents',
    'D:\Projects\acme-studio',
]
show_hidden = false
show_system = false
hide_known_extensions = false
folders_first = true
view_mode = "details"
hidden_quick_access = ["music"]
network_links = []
transfer_details = true
auto_check_updates = true
restore_session = false
last_session_tabs = ['C:\Users\demo']
persist_recent = true
persist_recent_network = false
recent_retention = "week"

[columns]
size = true
modified = true
created = false
kind = false

[column_widths]
name = 340.0
size = 110.0
modified = 190.0
created = 190.0
kind = 130.0

[integrations]
terminal = true
use_windows_terminal = true

[integrations.seven_zip]
enabled = true
path = 'C:\Program Files\7-Zip\7zFM.exe'

[integrations.notepad_plus_plus]
enabled = true
path = 'C:\Program Files\Notepad++\notepad++.exe'

[integrations.vlc]
enabled = true
path = 'C:\Program Files\VideoLAN\VLC\vlc.exe'

[integrations.windows_defender]
enabled = true
path = 'C:\Program Files\Windows Defender\MpCmdRun.exe'

[integrations.vscode]
enabled = true
path = 'C:\Users\demo\AppData\Local\Programs\Microsoft VS Code\Code.exe'

[[custom_integrations]]
name = "Claude Code"
group = "Open with AI"
kind = "terminal"
command = "claude"
args = []
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true
```

For full documentation of `[[custom_integrations]]`, see [Custom Integrations & AI Setup](custom-integrations.md).

---

## Recent History (`recent.json`)

Stored separately at `%APPDATA%\yex\recent.json` as a JSON array:

```json
[
  {
    "path": "D:\\Projects\\acme-studio",
    "last_used": 1765980000,
    "is_dir": true
  },
  {
    "path": "D:\\Projects\\acme-studio\\README.md",
    "last_used": 1765980120,
    "is_dir": false
  }
]
```

- **Cap:** Maximum `500` entries, deduplicated case-insensitively.
- **Zero UI blocking:** Read once in the background at startup, pruned purely by `last_used` timestamp against `recent_retention` (no disk/network probing), and written atomically on exit or when clicking **Clear recent**.
- **Network exclusion:** When `persist_recent_network = false` (default), UNC paths and mapped network drives (`DRIVE_REMOTE`) are neither recorded nor displayed in `Ctrl+K`.
