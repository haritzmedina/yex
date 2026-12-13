[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$AppName = 'hexplorer'
$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\$AppName"
$StartMenuDir = [Environment]::GetFolderPath('Programs')
$StartMenuLink = Join-Path $StartMenuDir "$AppName.lnk"
$DesktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$AppName.lnk"

Get-Process -Name $AppName -ErrorAction SilentlyContinue |
    Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

foreach ($link in @($StartMenuLink, $DesktopLink)) {
    if (Test-Path -LiteralPath $link) {
        Remove-Item -LiteralPath $link -Force
        Write-Host "Eliminado: $link"
    }
}

$Classes = 'HKCU:\Software\Classes'
foreach ($key in @(
    "$Classes\Directory\shell\OpenInHexplorer",
    "$Classes\Directory\Background\shell\OpenInHexplorer"
)) {
    if (Test-Path -LiteralPath $key) {
        Remove-Item -LiteralPath $key -Recurse -Force
        Write-Host "Eliminada la entrada del menú contextual: $key"
    }
}

if (Test-Path -LiteralPath $InstallDir) {
    Remove-Item -LiteralPath $InstallDir -Recurse -Force
    Write-Host "Eliminado: $InstallDir"
}

Write-Host 'hexplorer desinstalado.'
Write-Host 'La configuración de %APPDATA%\hexplorer se conserva por si vuelves a instalarlo.'
