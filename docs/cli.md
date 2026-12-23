# Command-Line Interface (CLI) Reference

`yex.exe` works both as a native GUI launcher and as a fast, headless CLI tool for PowerShell, CMD, scripts, and AI agents.

When installed via the Microsoft Store (MSIX) or the per-user installer, `yex` is available directly on your `PATH`.

**Quick navigation:** [Opening the GUI](#opening-the-gui) · [Headless Subcommands](#headless-subcommands) · [`yex ls`](#yex-ls--list-directory-contents) · [`yex search`](#yex-search--recursive-search) · [`yex info`](#yex-info--file-or-folder-metadata) · [Automation Examples](#practical-automation-examples)

**Related documentation:** [User Guide](guide.md) · [Configuration Reference](configuration.md) · [Custom Integrations & AI Setup](custom-integrations.md)

> **Quick start:** Run `yex <path>` to open a folder in the GUI, or use `yex ls`, `yex search`, and `yex info` (add `--json` for scripts) for fast headless output. All paths in the examples are synthetic placeholders (`D:\Projects\acme-studio`, `C:\Users\demo\...`).

---

## Exit Codes

- `0` — Command succeeded.
- `1` — Invalid arguments or runtime error (error message printed to `stderr`).

---

## Opening the GUI

```powershell
# Open in your home folder (or restore last session if restore_session = true)
yex

# Open a specific folder (relative, absolute, UNC, or smb://)
yex .
yex 'D:\Projects\acme-studio'
yex '\\fileserver\shared'
yex 'smb://fileserver/shared'

# Pass a file path to open its parent folder with the file selected
yex '.\README.md'

# Explorer-compatible /select,<path> syntax
yex '/select,D:\Projects\acme-studio\README.md'

# Explicit open subcommand with optional --select
yex open 'D:\Projects\acme-studio'
yex open 'D:\Projects\acme-studio' --select 'D:\Projects\acme-studio\README.md'
yex open 'D:\Projects\acme-studio' --select='D:\Projects\acme-studio\README.md'
```

> Each GUI invocation opens a fresh native `yex` window at the requested target without touching other open windows.

---

## Headless Subcommands

Headless commands attach to the parent console on Windows, write clean text or JSON to `stdout`, and exit immediately without creating a window.

### `yex ls` — List Directory Contents

```powershell
yex ls [path] [--json] [--hidden] [--sort name|size|date]
```

| Flag | Default | Description |
|---|---|---|
| `[path]` | `.` | Target directory (supports local, UNC, and `smb://` paths) |
| `--json` | `false` | Emit structured JSON (`{ path, count, entries: [{ name, path, kind, size, modified, created, relative_location }] }`; `kind` is `"file"` or `"directory"`) |
| `--hidden` | `false` | Include hidden and system entries |
| `--sort <key>` / `--sort=<key>` | `name` | `name` (`nombre`), `size` (`tamano`/`tamaño`), or `date` (`fecha`/`modified`); folders are sorted before files |

### `yex search` — Recursive Search

```powershell
yex search <root> <pattern> [--json] [--max-results N]
```

| Flag | Default | Description |
|---|---|---|
| `<root>` | *(required)* | Starting folder |
| `<pattern>` | *(required)* | Filename pattern: case-insensitive substring, or case-insensitive glob when it contains `*` or `?` (e.g. `"*.rs"`). Hidden and system entries are skipped |
| `--json` | `false` | Emit structured JSON (`{ root, pattern, count, truncated, errors, entries }`; `errors` is the unreadable-entry count and each entry includes `relative_location`) |
| `--max-results N` / `--max-results=N` | `50000` | Maximum number of results (`N > 0`) |

### `yex info` — File or Folder Metadata

```powershell
yex info <path> [--json]
```

Reports path, name, kind (`"file"` / `"directory"` in JSON), volume (`"local"` / `"network"` in JSON), size, timestamps (`created`, `modified`, `accessed` as RFC 3339 UTC in JSON), attributes (`readonly`, `hidden`, `system`), recursive `files`/`folders` counts for directories, and `disk` (`total`, `available`) capacity when available. With `--json` the full record is emitted as a single JSON object; without it, a human-readable summary is printed.

### `yex --help`

```powershell
yex --help
yex -h
yex help
```

---

## Practical Automation Examples

### PowerShell: Find Largest Files in a Folder

```powershell
(yex ls . --json --sort size | ConvertFrom-Json).entries |
    Where-Object kind -eq 'file' |
    Select-Object -Last 10 name, size
```

### PowerShell: Recursive Search into JSON Pipeline

```powershell
$res = yex search 'D:\Projects\acme-studio' '*.rs' --max-results 50 --json | ConvertFrom-Json
$res.entries | ForEach-Object { $_.path }
```

### PowerShell Alias to Open Current Directory

```powershell
# Add to $PROFILE
function e { param([string]$Path = ".") yex $Path }
```
