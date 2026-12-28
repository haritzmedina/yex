[CmdletBinding()]
param(
    [switch]$Desktop,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'

$AppName = 'yex'
$ExeName = 'yex.exe'
$ShellExtName = 'yex_shell_ext.dll'
$SparsePackageName = 'hmsoft.yex.LocalShell'
$StorePackageName = 'hmsoft.yex'
$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\$AppName"
$TargetExe = Join-Path $InstallDir $ExeName
$TargetDll = Join-Path $InstallDir $ShellExtName
$StartMenuDir = [Environment]::GetFolderPath('Programs')
$StartMenuLink = Join-Path $StartMenuDir "$AppName.lnk"
$DesktopDir = [Environment]::GetFolderPath('DesktopDirectory')
$DesktopLink = Join-Path $DesktopDir "$AppName.lnk"
$Hotkey = 'CTRL+ALT+H'

function Get-OpenWithYexLabel {
    $twoLetter = [System.Globalization.CultureInfo]::CurrentUICulture.TwoLetterISOLanguageName.ToLowerInvariant()
    switch ($twoLetter) {
        'es' { 'Abrir con yex' }
        'eu' { 'Ireki yex-ekin' }
        'fr' { 'Ouvrir avec yex' }
        'de' { 'Mit yex öffnen' }
        'pt' { 'Abrir com yex' }
        'it' { 'Apri con yex' }
        default { 'Open with yex' }
    }
}

function Add-ToUserPath {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if ($null -eq $key) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    }
    try {
        $current = [string]$key.GetValue(
            'Path',
            '',
            [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
        )
        $segments = @($current -split ';' | Where-Object { $_ -and $_.Trim() })
        $normalized = $Directory.TrimEnd('\')
        $exists = $segments | Where-Object { $_.TrimEnd('\') -ieq $normalized }
        if (-not $exists) {
            $segments += $Directory
            $key.SetValue(
                'Path',
                ($segments -join ';'),
                [Microsoft.Win32.RegistryValueKind]::ExpandString
            )
        }
    } finally {
        $key.Close()
    }
}

function Send-EnvironmentChanged {
    $signature = @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
    try {
        $type = Add-Type -MemberDefinition $signature -Name 'YexEnvBroadcast' -Namespace 'YexInstall' -PassThru
        [UIntPtr]$result = [UIntPtr]::Zero
        $null = $type::SendMessageTimeout(
            [IntPtr]0xffff,
            0x1A,
            [UIntPtr]::Zero,
            'Environment',
            2,
            5000,
            [ref]$result
        )
    } catch {
        Write-Warning "No se pudo notificar el cambio de PATH a Windows: $_"
    }
}

$repoRoot = Split-Path $PSScriptRoot -Parent
$candidates = @(
    (Join-Path $PSScriptRoot $ExeName),
    (Join-Path $repoRoot "target\release\$ExeName")
)
$SourceExe = $candidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1

if (-not $SourceExe) {
    throw "No se encontró $ExeName. Copia el ejecutable junto a este script o compílalo con 'cargo build --release'."
}

$dllCandidates = @(
    (Join-Path $PSScriptRoot $ShellExtName),
    (Join-Path $repoRoot "target\release\$ShellExtName")
)
$SourceDll = $dllCandidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1

$manifestCandidates = @(
    (Join-Path $PSScriptRoot 'SparseAppxManifest.xml'),
    (Join-Path $repoRoot 'packaging\msix\SparseAppxManifest.xml')
)
$SourceSparseManifest = $manifestCandidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1

$assetsCandidates = @(
    (Join-Path $PSScriptRoot 'Assets'),
    (Join-Path $repoRoot 'packaging\msix\Assets')
)
$SourceAssetsDir = $assetsCandidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Container } |
    Select-Object -First 1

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
    throw "No se pudo copiar $ExeName a '$InstallDir'. Cierra yex y vuelve a intentarlo. Detalle: $_"
}

if ($SourceDll) {
    try {
        Copy-Item -LiteralPath $SourceDll -Destination $TargetDll -Force
    } catch {
        Write-Warning "No se pudo actualizar $ShellExtName (puede estar cargado por Explorer/dllhost): $_"
    }
}

function New-YexShortcut {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [string]$ShortcutHotkey = ''
    )

    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($Path)
    $shortcut.TargetPath = $TargetExe
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$TargetExe,0"
    $shortcut.Description = 'yex'
    if ($ShortcutHotkey) {
        $shortcut.Hotkey = $ShortcutHotkey
    }
    $shortcut.Save()
}

New-Item -ItemType Directory -Path $StartMenuDir -Force | Out-Null
New-YexShortcut -Path $StartMenuLink -ShortcutHotkey $Hotkey

$Classes = 'HKCU:\Software\Classes'
foreach ($legacyKey in @(
    "$Classes\Directory\shell\OpenInHexplorer",
    "$Classes\Directory\Background\shell\OpenInHexplorer"
)) {
    if (Test-Path -LiteralPath $legacyKey) {
        Remove-Item -LiteralPath $legacyKey -Recurse -Force
    }
}
foreach ($legacyLink in @(
    (Join-Path $StartMenuDir 'hexplorer.lnk'),
    (Join-Path $DesktopDir 'hexplorer.lnk')
)) {
    if (Test-Path -LiteralPath $legacyLink) {
        Remove-Item -LiteralPath $legacyLink -Force
    }
}

Add-ToUserPath -Directory $InstallDir
Send-EnvironmentChanged

function Set-YexContextMenu {
    param(
        [Parameter(Mandatory = $true)][string]$Key,
        [Parameter(Mandatory = $true)][string]$Command,
        [Parameter(Mandatory = $true)][string]$Label
    )

    New-Item -Path $Key -Force | Out-Null
    Set-ItemProperty -Path $Key -Name '(default)' -Value $Label
    Set-ItemProperty -Path $Key -Name 'Icon' -Value "$TargetExe,0"
    New-Item -Path "$Key\command" -Force | Out-Null
    Set-ItemProperty -Path "$Key\command" -Name '(default)' -Value $Command
}

$ContextMenuLabel = Get-OpenWithYexLabel
Set-YexContextMenu `
    -Key "$Classes\Directory\shell\OpenInYex" `
    -Command "`"$TargetExe`" `"%1`"" `
    -Label $ContextMenuLabel
Set-YexContextMenu `
    -Key "$Classes\Directory\Background\shell\OpenInYex" `
    -Command "`"$TargetExe`" `"%V`"" `
    -Label $ContextMenuLabel
Set-YexContextMenu `
    -Key "$Classes\Drive\shell\OpenInYex" `
    -Command "`"$TargetExe`" `"%1`"" `
    -Label $ContextMenuLabel

$Win11ModernRegistered = $false
if ($SourceDll -and (Test-Path -LiteralPath $TargetDll -PathType Leaf) -and $SourceSparseManifest -and $SourceAssetsDir) {
    $hasStoreMsix = $null -ne (Get-AppxPackage -Name $StorePackageName -ErrorAction SilentlyContinue)
    if ($hasStoreMsix) {
        Write-Host "Menú contextual moderno de Windows 11 ya gestionado por el paquete MSIX ($StorePackageName)."
    } else {
        $devMode = $false
        try {
            $unlock = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock' -ErrorAction SilentlyContinue
            if ($unlock -and ($unlock.AllowDevelopmentWithoutDevLicense -eq 1)) {
                $devMode = $true
            }
        } catch {
            $devMode = $false
        }

        $targetManifest = Join-Path $InstallDir 'AppxManifest.xml'
        $targetAssets = Join-Path $InstallDir 'Assets'
        Copy-Item -LiteralPath $SourceSparseManifest -Destination $targetManifest -Force
        New-Item -ItemType Directory -Path $targetAssets -Force | Out-Null
        Copy-Item -Path (Join-Path $SourceAssetsDir '*') -Destination $targetAssets -Recurse -Force

        if ($devMode) {
            try {
                Get-AppxPackage -Name $SparsePackageName -ErrorAction SilentlyContinue |
                    Remove-AppxPackage -ErrorAction SilentlyContinue
                Add-AppxPackage -Register $targetManifest -ExternalLocation $InstallDir -ErrorAction Stop
                $Win11ModernRegistered = $true
            } catch {
                Write-Warning "No se pudo registrar el paquete Sparse para el menú moderno de Windows 11 (el menú clásico HKCU sigue activo en 'Mostrar más opciones'): $_"
            }
        } else {
            Write-Host "Nota Windows 11: el menú contextual clásico está registrado en HKCU ('Mostrar más opciones'). Para mostrarlo también en el menú principal moderno de Windows 11 en instalación local, activa el Modo para desarrolladores o instala el paquete MSIX de Microsoft Store."
        }
    }
}

Write-Host "Instalado en: $TargetExe"
Write-Host "PATH de usuario: $InstallDir"
Write-Host "Acceso directo en el Menú Inicio: $StartMenuLink"
Write-Host "Menú contextual clásico (HKCU): $ContextMenuLabel (carpetas, fondo de carpeta y unidades)"
if ($Win11ModernRegistered) {
    Write-Host "Menú contextual moderno de Windows 11: registrado ($SparsePackageName -> yex_shell_ext.dll)"
}
Write-Host "Atajo global: Ctrl+Alt+H (sin procesos en segundo plano)"

if ($Desktop) {
    New-YexShortcut -Path $DesktopLink
    Write-Host "Acceso directo en el Escritorio: $DesktopLink"
}

Write-Host 'La configuración se guarda en %APPDATA%\yex\config.toml.'
