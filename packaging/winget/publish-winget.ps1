<#
.SYNOPSIS
    Genera o actualiza los manifiestos de Winget para yex mediante wingetcreate
    y opcionalmente abre el Pull Request en microsoft/winget-pkgs.

.DESCRIPTION
    Requiere wingetcreate (https://github.com/microsoft/winget-create):
      winget install Microsoft.WingetCreate

    La release de GitHub correspondiente debe estar publicada antes de ejecutar
    este script para que wingetcreate pueda descargar y calcular el SHA-256 de:
      https://github.com/haritzmedina/yex/releases/download/v<Version>/yex-setup.exe

    El instalador es Inno Setup 6 y admite instalación silenciosa con:
      /VERYSILENT /SUPPRESSMSGBOXES /NORESTART

.EXAMPLE
    # Primera publicación (genera los YAML en packaging\winget\manifests):
    .\packaging\winget\publish-winget.ps1 -Mode new -Version 1.0.0

.EXAMPLE
    # Actualizar una versión existente y abrir PR en microsoft/winget-pkgs:
    .\packaging\winget\publish-winget.ps1 -Mode update -Version 1.0.0 -Submit -Token $env:GITHUB_TOKEN
#>

[CmdletBinding()]
param(
    [ValidateSet("new", "update")]
    [string]$Mode = "new",

    [string]$Version = "1.4.2",

    [string]$PackageIdentifier = "hmsoft.yex",

    [string]$InstallerUrl = "",

    [string]$OutputDir = "",

    [string]$Token = $env:GITHUB_TOKEN,

    [switch]$Submit
)

$ErrorActionPreference = "Stop"

$wingetCreate = Get-Command wingetcreate -ErrorAction SilentlyContinue
if (-not $wingetCreate) {
    throw "No se encontró 'wingetcreate' en el PATH. Instálalo con: winget install Microsoft.WingetCreate"
}

if ([string]::IsNullOrWhiteSpace($InstallerUrl)) {
    $InstallerUrl = "https://github.com/haritzmedina/yex/releases/download/v$Version/yex-setup.exe"
}

if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $OutputDir = Join-Path $PSScriptRoot "manifests"
}
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

Write-Host "Paquete:        $PackageIdentifier"
Write-Host "Versión:        $Version"
Write-Host "Instalador URL: $InstallerUrl"
Write-Host "Modo:           $Mode"
Write-Host "Salida:         $OutputDir"
Write-Host "Switches Inno:  /VERYSILENT /SUPPRESSMSGBOXES /NORESTART"

if ($Mode -eq "new") {
    $wingetArgs = @(
        "new",
        $InstallerUrl,
        "--out", $OutputDir
    )
    if ($Submit) {
        if ([string]::IsNullOrWhiteSpace($Token)) {
            throw "Se requiere -Token o la variable de entorno GITHUB_TOKEN cuando se usa -Submit."
        }
        $wingetArgs += @("--token", $Token)
    }
    Write-Host "Ejecutando: wingetcreate $($wingetArgs -join ' ')"
    Write-Host "Nota: en modo interactivo 'new', indica:"
    Write-Host "  - PackageIdentifier: $PackageIdentifier"
    Write-Host "  - PackageName:       yex"
    Write-Host "  - Publisher:         hmsoft"
    Write-Host "  - License:           MIT"
    Write-Host "  - InstallerType:     inno"
    Write-Host "  - Silent switches:   /VERYSILENT /SUPPRESSMSGBOXES /NORESTART"
    & $wingetCreate.Source @wingetArgs
}
else {
    $wingetArgs = @(
        "update",
        $PackageIdentifier,
        "--version", $Version,
        "--urls", $InstallerUrl,
        "--out", $OutputDir
    )
    if ($Submit) {
        if ([string]::IsNullOrWhiteSpace($Token)) {
            throw "Se requiere -Token o la variable de entorno GITHUB_TOKEN cuando se usa -Submit."
        }
        $wingetArgs += @("--submit", "--token", $Token)
    }
    Write-Host "Ejecutando: wingetcreate $($wingetArgs -join ' ')"
    & $wingetCreate.Source @wingetArgs
}

if ($LASTEXITCODE -ne 0) {
    throw "wingetcreate falló con código $LASTEXITCODE"
}
