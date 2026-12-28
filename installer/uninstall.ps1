[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$AppName = 'yex'
$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\$AppName"
$StartMenuDir = [Environment]::GetFolderPath('Programs')
$StartMenuLink = Join-Path $StartMenuDir "$AppName.lnk"
$DesktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$AppName.lnk"

function Remove-FromUserPath {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if ($null -eq $key) {
        return
    }
    try {
        $current = [string]$key.GetValue(
            'Path',
            '',
            [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
        )
        if ([string]::IsNullOrEmpty($current)) {
            return
        }
        $normalized = $Directory.TrimEnd('\')
        $segments = @(
            $current -split ';' |
                Where-Object { $_ -and $_.Trim() -and $_.TrimEnd('\') -ine $normalized }
        )
        $newPath = $segments -join ';'
        if ($newPath -ne $current) {
            $key.SetValue(
                'Path',
                $newPath,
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
        $type = Add-Type -MemberDefinition $signature -Name 'YexEnvBroadcast' -Namespace 'YexUninstall' -PassThru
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
    "$Classes\Directory\shell\OpenInYex",
    "$Classes\Directory\Background\shell\OpenInYex",
    "$Classes\Drive\shell\OpenInYex",
    "$Classes\Directory\shell\yex_default",
    "$Classes\Drive\shell\yex_default",
    "$Classes\Directory\shell\OpenInHexplorer",
    "$Classes\Directory\Background\shell\OpenInHexplorer"
)) {
    if (Test-Path -LiteralPath $key) {
        Remove-Item -LiteralPath $key -Recurse -Force
        Write-Host "Eliminada la entrada del menú contextual: $key"
    }
}

foreach ($rootKey in @(
    "$Classes\Directory\shell",
    "$Classes\Drive\shell"
)) {
    if (Test-Path -LiteralPath $rootKey) {
        $currentDefault = (Get-ItemProperty -LiteralPath $rootKey -ErrorAction SilentlyContinue).'(default)'
        if ($currentDefault -ieq 'yex_default') {
            Remove-ItemProperty -LiteralPath $rootKey -Name '(default)' -ErrorAction SilentlyContinue
        }
    }
}

try {
    $sparsePkg = Get-AppxPackage -Name 'hmsoft.yex.LocalShell' -ErrorAction SilentlyContinue
    if ($sparsePkg) {
        $sparsePkg | Remove-AppxPackage -ErrorAction Stop
        Write-Host 'Eliminado paquete Sparse del menú contextual moderno de Windows 11 (hmsoft.yex.LocalShell).'
    }
} catch {
    Write-Warning "No se pudo eliminar el paquete Sparse hmsoft.yex.LocalShell: $_"
}

Remove-FromUserPath -Directory $InstallDir
Send-EnvironmentChanged

if (Test-Path -LiteralPath $InstallDir) {
    Remove-Item -LiteralPath $InstallDir -Recurse -Force
    Write-Host "Eliminado: $InstallDir"
}

Write-Host 'yex desinstalado.'
Write-Host 'La configuración de %APPDATA%\yex se conserva por si vuelves a instalarlo.'
Write-Host 'El directorio de instalación se ha retirado del PATH del usuario.'
