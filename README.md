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

## Why yex

- **Blazing fast:** cold start in `<361 ms` on large folders with zero UI-thread I/O.
- **Zero idle cost:** `0%` CPU at rest, including automatic folder refresh via OS filesystem events.
- **Titlebar-integrated tabs:** native Windows 11 tab strip in the title bar with Recycle Bin tab and virtual `.zip` browsing.
- **Power features built in:** contextual command palette (`Ctrl+K`) with 4 terminal profiles (`wt.exe` / Admin), bulk rename (`F2`), smart context menu, recursive search (`Ctrl+Shift+F`), streaming SHA-256 (`Alt+Enter`), persistent recent history (`recent.json`), and preview pane (`Alt+P`).
- **Native Windows 11 experience:** modern context menu, Windows Quick Access pin sync, Google Drive submenu, SMB/UNC network shares, and declarative `[[custom_integrations]]` in `config.toml`.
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

- **[User Guide](docs/guide.md)** — Navigation, `Ctrl+K` command palette, virtual `.zip` & Recycle Bin views, bulk rename, Properties + SHA-256, and full keyboard shortcuts.
- **[Configuration Reference](docs/configuration.md)** — Complete `config.toml` and `recent.json` reference with live reload.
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
