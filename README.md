<div align="center">

<img src="assets/yex.svg" width="64" height="64" alt="yex icon" />

# yex

**Fast, native, lightweight file explorer for Windows written in Rust**

**Current release: v1.4.0**

[![GitHub Release](https://img.shields.io/github/v/release/haritzmedina/yex?style=flat-square&color=0a84ff)](https://github.com/haritzmedina/yex/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-green?style=flat-square)](LICENSE)
[![Windows x64](https://img.shields.io/badge/platform-Windows%20x64-0078d4?style=flat-square&logo=windows)](https://github.com/haritzmedina/yex/releases/latest)

[Website](https://haritzmedina.com/yex/) · [Microsoft Store](https://apps.microsoft.com/detail/9p3xm8bprh5q) · [Releases](https://github.com/haritzmedina/yex/releases) · [Privacy](PRIVACY.md)

</div>

<div align="center">

![yex in dark mode](docs/screenshots/yex-dark.png)

</div>

## What's New in v1.4.0

- **Five view modes:** **Detalles** (Details), **Lista** (List), **Iconos pequeños** (Small icons), **Iconos grandes** (Large icons), and **Iconos gigantes** (Giant icons), with zoom via `Ctrl` + mouse wheel, `Ctrl++`, and `Ctrl+-`.
- **Resizable Details columns:** drag column borders to resize, double-click a separator to auto-fit, and persist widths in `[column_widths]`; reset from Settings, the column menu, or `Ctrl+K`.
- **Native thumbnails:** Windows Shell `IShellItemImageFactory` thumbnails for videos, documents, and extra image formats up to `256 px`, alongside fast direct decoding for PNG/JPEG/WebP.
- **Revamped `Ctrl+K` palette:** explicit, non-ambiguous commands (show/hide, enable/disable) plus direct shortcuts to the five Settings sections.
- **Bidirectional OLE clipboard:** compatible with Windows Explorer and Remote Desktop (RDP), including virtual files and the delete-on-paste protocol (`Preferred DropEffect` / `Performed DropEffect` / `Paste Succeeded`), with clipboard flushed on exit.
- **Windows integration & DPI:** *Open in Windows Explorer* context action for a selected folder or folder background, Per-Monitor V2 DPI support across multi-monitor setups, and an opt-in default folder explorer using per-user `HKCU` keys only (available in the standard installer and portable builds; **disabled in Microsoft Store / MSIX**).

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
