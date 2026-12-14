[CmdletBinding()]
param(
    [string]$IdentityName = "hmsoft.yex",
    [string]$Publisher = "CN=BEE21EFA-9821-444E-BB39-44BBABD1C84B",
    [string]$PublisherDisplayName = "hmsoft",
    [string]$Version = "1.1.0",
    [switch]$SkipBuild,
    [switch]$SelfSign
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$msixRoot = $PSScriptRoot
$assetsDir = Join-Path $msixRoot "Assets"
$manifestTemplate = Join-Path $msixRoot "AppxManifest.xml"
$distDir = Join-Path $repoRoot "dist"
$stagingDir = Join-Path $repoRoot "target\msix-staging"

function Find-SdkTool {
    param([Parameter(Mandatory = $true)][string]$ToolName)

    $fromPath = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($fromPath) {
        return $fromPath.Source
    }

    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "${env:ProgramFiles}\Windows Kits\10\bin"
    )
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        $candidates = Get-ChildItem -Path (Join-Path $root "*\x64\$ToolName") -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending
        if ($candidates) {
            return $candidates[0].FullName
        }
    }

    throw "No se encontró $ToolName en el PATH ni en Windows Kits 10 SDK."
}

$makeAppx = Find-SdkTool -ToolName "makeappx.exe"
$signTool = if ($SelfSign) { Find-SdkTool -ToolName "signtool.exe" } else { $null }

if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        Write-Host "Compilando yex y yex-shell-ext en modo release..."
        cargo build --workspace --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --workspace --release falló con código $LASTEXITCODE"
        }
    }
    finally {
        Pop-Location
    }
}

$exePath = Join-Path $repoRoot "target\release\yex.exe"
$dllPath = Join-Path $repoRoot "target\release\yex_shell_ext.dll"

if (-not (Test-Path $exePath)) {
    throw "No se encontró $exePath. Compila primero con cargo build --workspace --release."
}
if (-not (Test-Path $dllPath)) {
    throw "No se encontró $dllPath. Compila primero con cargo build --workspace --release."
}

if (Test-Path $stagingDir) {
    Remove-Item -Path $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null
New-Item -ItemType Directory -Path $distDir -Force | Out-Null

Copy-Item -Path $exePath -Destination (Join-Path $stagingDir "yex.exe")
Copy-Item -Path $dllPath -Destination (Join-Path $stagingDir "yex_shell_ext.dll")
Copy-Item -Path $assetsDir -Destination (Join-Path $stagingDir "Assets") -Recurse

$manifestVersion = if ($Version -match '^\d+\.\d+\.\d+\.\d+$') { $Version } else { "$Version.0" }
[xml]$manifest = Get-Content -Path $manifestTemplate -Raw -Encoding UTF8
$manifest.Package.Identity.Name = $IdentityName
$manifest.Package.Identity.Publisher = $Publisher
$manifest.Package.Identity.Version = $manifestVersion
$manifest.Package.Properties.PublisherDisplayName = $PublisherDisplayName

$stagedManifest = Join-Path $stagingDir "AppxManifest.xml"
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$xmlSettings = New-Object System.Xml.XmlWriterSettings
$xmlSettings.Indent = $true
$xmlSettings.Encoding = $utf8NoBom
$writer = [System.Xml.XmlWriter]::Create($stagedManifest, $xmlSettings)
try {
    $manifest.Save($writer)
}
finally {
    $writer.Close()
}

$outputMsix = Join-Path $distDir "yex-$Version-x64.msix"
if (Test-Path $outputMsix) {
    Remove-Item -Path $outputMsix -Force
}

Write-Host "Empaquetando $outputMsix con $makeAppx..."
& $makeAppx pack /d $stagingDir /p $outputMsix /o
if ($LASTEXITCODE -ne 0) {
    throw "makeappx.exe falló con código $LASTEXITCODE"
}

if ($SelfSign) {
    Write-Host "Firmando $outputMsix con certificado local de prueba ($Publisher)..."
    $cert = Get-ChildItem -Path Cert:\CurrentUser\My |
        Where-Object { $_.Subject -eq $Publisher -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1

    if (-not $cert) {
        $cert = New-SelfSignedCertificate `
            -Type Custom `
            -Subject $Publisher `
            -KeyUsage DigitalSignature `
            -FriendlyName "yex MSIX Dev Self-Sign" `
            -CertStoreLocation "Cert:\CurrentUser\My" `
            -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
        Write-Host "Certificado autofirmado creado: $($cert.Thumbprint)"
        Write-Host "Para instalar localmente el MSIX firmado, importa este certificado en TrustedPeople o TrustedRoot."
    }

    & $signTool sign /fd SHA256 /sha1 $cert.Thumbprint $outputMsix
    if ($LASTEXITCODE -ne 0) {
        throw "signtool.exe falló con código $LASTEXITCODE"
    }
}

Write-Host "MSIX generado correctamente: $outputMsix"
