[CmdletBinding()]
param(
    [switch]$Desktop,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'

$AppName = 'hexplorer'
$ExeName = 'hexplorer.exe'
$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\$AppName"
$TargetExe = Join-Path $InstallDir $ExeName
$StartMenuDir = [Environment]::GetFolderPath('Programs')
$StartMenuLink = Join-Path $StartMenuDir "$AppName.lnk"
$DesktopDir = [Environment]::GetFolderPath('DesktopDirectory')
$DesktopLink = Join-Path $DesktopDir "$AppName.lnk"
$Hotkey = 'CTRL+ALT+H'

$candidates = @(
    (Join-Path $PSScriptRoot $ExeName),
    (Join-Path (Split-Path $PSScriptRoot -Parent) "target\release\$ExeName")
)
$SourceExe = $candidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1

if (-not $SourceExe) {
    throw "No se encontró $ExeName. Copia el ejecutable junto a este script o compílalo con 'cargo build --release'."
}

if (-not $Quiet -and -not $Desktop) {
    $answer = Read-Host '¿Crear también un acceso directo en el Escritorio? (s/N)'
    if ($answer -match '^(s|si|sí|y|yes)$') {
        $Desktop = $true
    }
}

if (Get-Process -Name $AppName -ErrorAction SilentlyContinue) {
    Write-Warning "$AppName está en ejecución. Ciérralo si la copia del ejecutable falla."
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
try {
    Copy-Item -LiteralPath $SourceExe -Destination $TargetExe -Force
} catch {
    throw "No se pudo copiar $ExeName a '$InstallDir'. Cierra hexplorer y vuelve a intentarlo. Detalle: $_"
}

function New-HexplorerShortcut {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [string]$ShortcutHotkey = ''
    )

    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($Path)
    $shortcut.TargetPath = $TargetExe
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$TargetExe,0"
    $shortcut.Description = 'hexplorer'
    if ($ShortcutHotkey) {
        $shortcut.Hotkey = $ShortcutHotkey
    }
    $shortcut.Save()
}

New-Item -ItemType Directory -Path $StartMenuDir -Force | Out-Null
New-HexplorerShortcut -Path $StartMenuLink -ShortcutHotkey $Hotkey

function Set-HexplorerContextMenu {
    param(
        [Parameter(Mandatory = $true)][string]$Key,
        [Parameter(Mandatory = $true)][string]$Command
    )

    New-Item -Path $Key -Force | Out-Null
    Set-ItemProperty -Path $Key -Name '(default)' -Value 'Abrir en hexplorer'
    Set-ItemProperty -Path $Key -Name 'Icon' -Value "$TargetExe,0"
    New-Item -Path "$Key\command" -Force | Out-Null
    Set-ItemProperty -Path "$Key\command" -Name '(default)' -Value $Command
}

$Classes = 'HKCU:\Software\Classes'
Set-HexplorerContextMenu `
    -Key "$Classes\Directory\shell\OpenInHexplorer" `
    -Command "`"$TargetExe`" `"%1`""
Set-HexplorerContextMenu `
    -Key "$Classes\Directory\Background\shell\OpenInHexplorer" `
    -Command "`"$TargetExe`" `"%V`""

Write-Host "Instalado en: $TargetExe"
Write-Host "Acceso directo en el Menú Inicio: $StartMenuLink"
Write-Host "Menú contextual: Abrir en hexplorer (carpetas y fondo de carpeta)"
Write-Host "Atajo global: Ctrl+Alt+H (sin procesos en segundo plano)"

if ($Desktop) {
    New-HexplorerShortcut -Path $DesktopLink
    Write-Host "Acceso directo en el Escritorio: $DesktopLink"
}

Write-Host 'La configuración se guarda en %APPDATA%\hexplorer\config.toml.'
