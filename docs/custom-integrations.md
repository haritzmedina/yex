# Custom Integrations & AI Setup

`yex` keeps its core fast and dependency-free by separating **built-in native integrations** from **declarative custom integrations** defined in `%APPDATA%\yex\config.toml`.

**Jump to:** [Built-in Integrations](#built-in-integrations-zero-setup) · [Option A: AI-assisted setup](#option-a-recommended-configure-with-your-ai-agent-in-10-seconds) · [Option B: Manual configuration](#option-b-manual-configuration-custom_integrations) · [Ready-to-Use Recipes](#ready-to-use-recipes)

**Related documentation:** [User Guide](guide.md) · [Configuration Reference](configuration.md) · [CLI Reference](cli.md)

### Built-in Integrations (Zero Setup)
Auto-detected once in the background after startup:
- **7-Zip** (open, extract here, extract to folder, add to archive)
- **Visual Studio Code** (folders and code/text files)
- **Notepad++** (with automatic fallback to Windows `notepad.exe`)
- **VLC** (play and enqueue media files)
- **Terminal** (CMD, CMD Admin, PowerShell, PowerShell Admin, with `wt.exe` support)
- **Windows Defender** (scan files/folders with `MpCmdRun.exe`)
- **Google Drive for Desktop** (grouped under `Google Drive ▸` with *Open with Google Drive* and *Copy Google Drive link* when inside a mounted Drive root)

---

## Option A (Recommended): Configure with Your AI Agent in 10 Seconds

`yex` ships an AI-optimized specification at [`llms.txt`](../llms.txt). Copy and paste this prompt into Claude Code, Codex, OpenCode, Gemini, or ChatGPT:

> Read `https://raw.githubusercontent.com/haritzmedina/yex/main/llms.txt` and add integrations to my `%APPDATA%\yex\config.toml` for **[OpenCode / Claude / Codex / Antigravity / ...]**, checking first what is actually installed on my PC.

Once your agent updates `config.toml`, open **Settings → Integrations** in `yex` and click **Reload configuration** — your new integrations appear immediately without restarting.

---

## Option B: Manual Configuration (`[[custom_integrations]]`)

Add one or more `[[custom_integrations]]` blocks to `%APPDATA%\yex\config.toml`.

> **Important (Windows paths):** Always wrap Windows paths in **single quotes** (`'C:\Tools\app.exe'`) so TOML treats backslashes literally.

### Schema Reference

| Field | Type | Default | Description |
|---|---|---|---|
| `name` | string | *(required)* | Label shown in the context menu and `Ctrl+K` |
| `enabled` | bool | `true` | Toggle on/off without deleting the block |
| `group` | string | *(none)* | Integrations sharing the same `group` (case-insensitive) are grouped into a single `<group> ▸` submenu in the context menu |
| `kind` | string | `"executable"` | `"executable"`, `"terminal"`, or `"uri"` |
| `command` | string | *(required)* | Executable path/command in `PATH` (`executable`/`terminal`), or URI template (`uri`) |
| `args` | `string[]` | `[]` | Argument list passed directly without shell concatenation |
| `target` | string | `"both"` | `"file"`, `"folder"`, `"background"` (folder empty space only), `"folder_or_background"` (1 selected folder or folder background), or `"both"` |
| `allow_multiple` | bool | `false` | If `false`, hidden when multiple items are selected |
| `extensions` | `string[]` | `[]` | Allowed file extensions (e.g. `["md", "txt"]`, leading `.` optional); empty matches any file |
| `show_in_context_menu` | bool | `true` | Display in right-click menu |
| `show_in_palette` | bool | `true` | Display in `Ctrl+K` command palette |

### Execution Kinds (`kind`)
- **`"executable"`:** Launches `command` directly with `args` and working directory `{dir}` on a background thread (no intermediate shell).
- **`"terminal"`:** Opens a terminal in `{dir}` (using `wt.exe` if enabled and installed, otherwise `cmd.exe /K`) and runs `command` + `args`.
- **`"uri"`:** Expands placeholders in `command` and opens the resulting URL/deep link via Windows Shell (`ShellExecuteExW`).

### Placeholders

Placeholders expand in `args` (all kinds) and in `command` (when `kind = "uri"`). All paths are normalized (no `\\?\` prefix).

| Placeholder | Expanded value |
|---|---|
| `{path}` | Target file or folder path (`D:\Projects\acme-studio\README.md`) |
| `{dir}` | Target folder (or parent folder when target is a file) (`D:\Projects\acme-studio`) |
| `{name}` | File or folder name (`README.md`) |
| `{path_unix}` | `{path}` using forward slashes (`D:/Projects/acme-studio/README.md`) |
| `{dir_unix}` | `{dir}` using forward slashes (`D:/Projects/acme-studio`) |
| `{path_url}` | Percent-encoded `{path}` for URI query parameters |
| `{dir_url}` | Percent-encoded `{dir}` for URI query parameters |

### Managing Defined Integrations in Settings
When `config.toml` contains at least one `[[custom_integrations]]` entry, **Settings → Integrations** displays a compact card where you can toggle **Enabled**, **Context menu**, and **Ctrl+K**, edit the command, or update the executable path with **Browse…** (for `executable` and `terminal` entries). When `custom_integrations` is empty, Settings stays clean and only shows **Open `config.toml`** and **Reload configuration**.

![yex Settings — Integrations managing custom integrations](screenshots/settings-integrations.png)

> **Tip:** After editing `config.toml` manually, click **Reload configuration** to apply the changes immediately — no restart required.

### Finding Custom Integrations in `Ctrl+K`
Integrations with `show_in_palette = true` appear in the command palette alongside built-in actions. Press `Ctrl+K` and start typing the integration name or group (for example `Open with AI` or `Typora`) to filter the list; contextual matches for the current selection are shown with their target subtitle.

![Filtering custom integrations in Ctrl+K](screenshots/ctrl-k-filter.png)

---

## Ready-to-Use Recipes

### AI Coding Tools (Grouped under `Open with AI ▸`)

```toml
[[custom_integrations]]
name = "OpenCode"
group = "Open with AI"
kind = "executable"
command = 'C:\Users\USERNAME\AppData\Local\Programs\@opencode-aidesktop\OpenCode.exe'
args = ["opencode://open-project?directory={dir_url}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "OpenCode CLI"
group = "Open with AI"
kind = "terminal"
command = "opencode"
args = ["{dir}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Claude Code"
group = "Open with AI"
kind = "terminal"
command = "claude"
args = []
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Claude Desktop"
group = "Open with AI"
kind = "uri"
command = "claude://code/new?folder={dir_url}"
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Codex CLI"
group = "Open with AI"
kind = "terminal"
command = "codex"
args = ["--cd", "{dir}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Codex Desktop"
group = "Open with AI"
kind = "uri"
command = "codex://threads/new?path={dir_url}"
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Antigravity (agy)"
group = "Open with AI"
kind = "terminal"
command = "agy"
args = []
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true
```

### Git Bash & WSL

```toml
[[custom_integrations]]
name = "Git Bash"
group = "Shells"
kind = "executable"
command = 'C:\Program Files\Git\git-bash.exe'
args = ["--cd={dir}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "WSL"
group = "Shells"
kind = "terminal"
command = "wsl.exe"
args = ["--cd", "{dir}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true
```

### Extension-Specific Tools (Audio / Video / Images / Markdown / PDF)

```toml
[[custom_integrations]]
name = "Edit audio metadata with Mp3tag"
enabled = true
kind = "executable"
command = 'C:\Program Files (x86)\Mp3tag\Mp3tag.exe'
args = ["/fn:{path}"]
target = "file"
allow_multiple = false
extensions = ["mp3", "flac", "m4a", "aac", "ogg", "opus", "wav", "wma", "aiff", "ape", "mpc"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Open folder in Mp3tag"
kind = "executable"
command = 'C:\Program Files (x86)\Mp3tag\Mp3tag.exe'
args = ["/fp:{dir}"]
target = "folder_or_background"
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Inspect Media Info (FFprobe)"
kind = "terminal"
command = "ffprobe"
args = ["-hide_banner", "{path}"]
target = "file"
extensions = ["mp4", "mkv", "mov", "avi", "webm", "mp3", "flac", "wav"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Open Markdown in Typora"
kind = "executable"
command = 'C:\Program Files\Typora\Typora.exe'
args = ["{path}"]
target = "file"
extensions = ["md", "markdown"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Inspect Image Metadata (ExifTool)"
kind = "terminal"
command = "exiftool"
args = ["{path}"]
target = "file"
extensions = ["jpg", "jpeg", "png", "webp"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Open PDF in SumatraPDF"
kind = "executable"
command = 'C:\Users\USERNAME\AppData\Local\SumatraPDF\SumatraPDF.exe'
args = ["{path}"]
target = "file"
extensions = ["pdf"]
show_in_context_menu = true
show_in_palette = true
```
