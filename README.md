<div align="center">

<img src="assets/yex.svg" width="64" height="64" alt="yex icon" />

# yex

**Fast, native, lightweight file explorer for Windows written in Rust**

[![GitHub Release](https://img.shields.io/github/v/release/haritzmedina/yex?style=flat-square&color=0a84ff)](https://github.com/haritzmedina/yex/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-green?style=flat-square)](LICENSE)
[![Windows x64](https://img.shields.io/badge/platform-Windows%20x64-0078d4?style=flat-square&logo=windows)](https://github.com/haritzmedina/yex/releases/latest)

[Website](https://haritzmedina.com/yex/) · [Releases](https://github.com/haritzmedina/yex/releases) · [Privacy](PRIVACY.md)

</div>

<div align="center">

![yex in dark mode](docs/screenshots/yex-dark.png)

</div>

## Why yex

- **Blazing fast:** cold start in `<361 ms` on large folders.
- **Zero idle cost:** `0%` CPU at rest.
- **Built for real work:** tabs, split view and integrated Recycle Bin.
- **Native Windows 11 experience:** modern context menu, SMB/UNC support and system icons.
- **100% local:** no telemetry, no accounts, no background services.

## Installation

### Installer (`.exe`)

Download [`yex-setup.exe`](https://github.com/haritzmedina/yex/releases/latest/download/yex-setup.exe) and run it. Per-user install, no administrator rights required.

### Portable (`.zip`)

Download [`yex-portable.zip`](https://github.com/haritzmedina/yex/releases/latest/download/yex-portable.zip), extract it and run `yex.exe`.

### Winget

```powershell
winget install hmsoft.yex
```

### Microsoft Store

Coming soon — the MSIX package will also register the modern Windows 11 context menu and the `yex` terminal alias.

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
- [Website](https://haritzmedina.com/yex/)
- [Releases](https://github.com/haritzmedina/yex/releases)
