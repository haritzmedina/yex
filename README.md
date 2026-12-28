<div align="center">

<img src="assets/yex.svg" width="64" height="64" alt="yex icon" />

# yex

**Fast, native, lightweight file explorer for Windows written in Rust**

[![GitHub Release](https://img.shields.io/github/v/release/haritzmedina/yex?style=flat-square&color=0a84ff)](https://github.com/haritzmedina/yex/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-green?style=flat-square)](LICENSE)
[![Windows x64](https://img.shields.io/badge/platform-Windows%20x64-0078d4?style=flat-square&logo=windows)](https://github.com/haritzmedina/yex/releases/latest)

[Website](https://haritzmedina.com/yex/) · [Microsoft Store](https://apps.microsoft.com/detail/9p3xm8bprh5q) · [Releases](https://github.com/haritzmedina/yex/releases) · [Privacy](PRIVACY.md)

</div>

<div align="center">

![yex in dark mode](docs/screenshots/yex-dark.png)

</div>

## What's new in v1.4.3

- **Instant startup with sleeping HDDs & offline network drives:** known folders use `SHGetKnownFolderPath(..., KF_FLAG_DONT_VERIFY)`, drive enumeration is progressive (`GetLogicalDrives` + `GetDriveTypeW` + atomic `%APPDATA%\yex\drives_cache.json`) with per-drive threads and `GetDevicePowerState` spin-down detection, and Google Drive / Quick Access pin checks skip sleeping or remote drives.
- **Low-space red drive bars:** sidebar drive usage bars automatically turn Explorer-style red when used space is `>= 90%` (`<= 10%` free) in both dark and light themes.
- **Windows 11 & classic Explorer context menu («Open with yex»):** registers folders, folder background, and drives in `HKCU`, installs `yex_shell_ext.dll` with a Windows 11 Sparse Package manifest when Developer Mode is enabled, and fixes drive-root quoting (`"C:\"`).
- **Responsive Bulk Rename modal:** adapts width and preview scroll height cleanly on compact and high-DPI windows.

## What's new in v1.4.2

- **Smart address bar for file paths:** paste or type an existing file path (with or without surrounding quotes) to open its parent folder and select the file; missing files open their existing parent folder with a clean **Path not found** modal, and missing paths show a clean notice without disturbing the current view.
- **Windows Explorer-style navigation & selection:** `Page Up` / `Page Down` (*RePág* / *AvPág*), `Shift` + movement range selection, `Ctrl` + movement with `Space` discontinuous selection, type-ahead, marquee selection with `Ctrl` (toggle) / `Shift` (add) and edge auto-scroll, middle-click to open folders in a new tab, and `XButton1` / `XButton2` for Back / Forward.
- **Native Win32 OLE drag & drop:** drag files between windows and applications with `Alt+Tab` support, a high-contrast numeric drag badge, drop targets on breadcrumbs, sidebar and tabs (with 500 ms spring-loaded tabs), and silent cancel with `Esc` or right-click.
- **Mouse-wheel scrolling:** horizontal in List (*Lista*) view, vertical in Details (*Detalles*) view, and `Shift` + wheel for Details columns.
- **Unified Undo/Redo:** `Ctrl+Z`, `Ctrl+Y` / `Ctrl+Shift+Z`, and contextual `Ctrl+K` actions cover Drag & Drop, Cut/Paste, Copy, Rename (including case-only), Create and Recycle Bin operations (up to 50 actions).
- **Long paths & safe junctions/symlinks:** paths longer than 260 characters are supported cleanly, while deleting a junction/symlink removes only the link and Properties, copy and recursive search are protected against cycles.

## Capabilities & Integrations

- **Views & navigation:** five view modes (**Detalles**, **Lista**, **Iconos pequeños**, **Iconos grandes**, **Iconos gigantes**), zoom with `Ctrl` + mouse wheel or `Ctrl++` / `Ctrl+-`, resizable and auto-fit Details columns, titlebar tabs, and native video/document thumbnails up to `256 px`. See the [Views, Zoom & Columns](docs/guide.md#views-zoom--columns) guide.
- **Fast everyday workflows:** `Ctrl+K` command palette with explicit commands, Settings shortcuts, and contextual actions; filtering (`Ctrl+F` / `F3`) and recursive search (`Ctrl+Shift+F`); bulk rename with live preview (`F2`); built-in Properties with streaming SHA-256 (`Alt+Enter`); preview pane (`Alt+P`); virtual `.zip` browsing; and Recycle Bin management.
- **Windows-first integration:** native Win32 OLE drag & drop across windows and apps, Windows Explorer-style keyboard/mouse selection, PowerShell/CMD and Windows Terminal profiles, bidirectional OLE clipboard with Windows Explorer and Remote Desktop (RDP), Quick Access pin sync, SMB/UNC network shares, Per-Monitor V2 DPI support, and an opt-in default folder explorer for the standard installer and portable builds (per-user `HKCU` keys only; **disabled in Microsoft Store / MSIX**).
- **Built-in app integrations (zero setup):** auto-detected 7-Zip, Visual Studio Code, Notepad++ (with `notepad.exe` fallback), VLC, Windows Defender, Google Drive, and terminals.
- **Custom integrations in `config.toml`:** declare `[[custom_integrations]]` (`executable`, `terminal`, or `uri`) for your own tools and AI agents, group them into context submenus, surface them in `Ctrl+K`, and manage them from **Settings → Integrations**. See [Custom Integrations & AI Setup](docs/custom-integrations.md) and the full [User Guide](docs/guide.md).

## Why yex

- **Blazing fast:** cold start in `<361 ms` on large folders with zero UI-thread I/O.
- **Zero idle cost:** `0%` CPU at rest, including automatic folder refresh via OS filesystem events.
- **Titlebar-integrated tabs:** native Windows 11 tab strip in the title bar with Recycle Bin tab and virtual `.zip` browsing.
- **Flexible views & columns:** 5 view modes, zoomable icon scales, resizable Details columns with auto-fit, and native video/document thumbnails up to `256 px`.
- **Power features built in:** contextual command palette (`Ctrl+K`) with explicit commands, Settings shortcuts, and 4 terminal profiles (`wt.exe` / Admin), bulk rename (`F2`), smart context menu, recursive search (`Ctrl+Shift+F`), streaming SHA-256 (`Alt+Enter`), persistent recent history (`recent.json`), and preview pane (`Alt+P`).
- **Native Windows experience:** Windows 11 frame and modern context menu, OLE clipboard interoperability with Explorer and RDP, Windows Quick Access pin sync, Google Drive submenu, SMB/UNC network shares, Per-Monitor V2 DPI support, and declarative `[[custom_integrations]]` in `config.toml`.
- **7 languages & 100% local:** English, Spanish, Basque, French, German, Portuguese, and Italian — no telemetry, no accounts, no background services.

## Installation

### Microsoft Store

[![Get it from Microsoft](https://img.shields.io/badge/Microsoft%20Store-Get%20yex-0078d4?style=flat-square&logo=microsoft)](https://apps.microsoft.com/detail/9p3xm8bprh5q)

The MSIX package also registers the modern Windows 11 context menu (*Open with yex*) and the `yex` terminal alias.

### Installer (`.exe`)

Download [`yex-setup.exe`](https://github.com/haritzmedina/yex/releases/latest/download/yex-setup.exe) and run it. Per-user install, no administrator rights required.

### Portable (`.zip`)

Download [`yex-portable.zip`](https://github.com/haritzmedina/yex/releases/latest/download/yex-portable.zip), extract it and run `yex.exe`.

### Winget

```powershell
winget install hmsoft.yex
```

## Documentation & Customization

- **[User Guide](docs/guide.md)** — Navigation, 5 view modes and zoom, resizable columns, `Ctrl+K` command palette, OLE clipboard and RDP, default folder explorer, virtual `.zip` & Recycle Bin views, bulk rename, Properties + SHA-256, and full keyboard shortcuts.
- **[Configuration Reference](docs/configuration.md)** — Complete `config.toml` and `recent.json` reference (including `view_mode`, `[column_widths]`, `hidden_quick_access`) with live reload.
- **[Custom Integrations & AI Setup](docs/custom-integrations.md)** — Add declarative `[[custom_integrations]]` (`executable`, `terminal`, `uri`) grouped into submenus, or let your AI agent configure them in one step.
- **[CLI Reference](docs/cli.md)** — Headless `ls`, `search`, `info` (JSON/text) and GUI launch flags.
- **[`llms.txt`](llms.txt)** — Compact AI-ready specification so Claude, Codex, OpenCode, or Gemini can customize your `%APPDATA%\yex\config.toml` accurately on the first try.

## Quick CLI

Headless, script-friendly output:

```powershell
yex .
yex ls . --json
yex search . "*.rs" --json
yex info .\Cargo.toml --json
```

## Build from source

Requires stable Rust and the Windows SDK (`rc.exe`).

```powershell
cargo build --workspace --release
```

The binary lands in `target\release\yex.exe`.

## Links

- [Privacy policy](PRIVACY.md)
- [MIT License](LICENSE)
- [Microsoft Store](https://apps.microsoft.com/detail/9p3xm8bprh5q)
- [Website](https://haritzmedina.com/yex/)
- [Releases](https://github.com/haritzmedina/yex/releases)
