# Build the Windows package spike: portable ZIP with both executables and an NSIS installer.
# Outputs under dist\windows:
#   Vigil\ (staged app folder with icons)
#   vigil-<version>-windows-x86_64-portable.zip
#   vigil-<version>-windows-x86_64-setup.exe (when makensis is available)
param(
    [string]$Version = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if (-not $Version) {
    $manifest = Get-Content (Join-Path $Root "Cargo.toml")
    $inSection = $false
    foreach ($line in $manifest) {
        if ($line -match '^\[workspace\.package\]') { $inSection = $true; continue }
        if ($line -match '^\[') { $inSection = $false; continue }
        if ($inSection -and $line -match '^version\s*=\s*"([^"]+)"') { $Version = $Matches[1]; break }
    }
}
if (-not $Version) { throw "Could not read workspace version from Cargo.toml" }

$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "target" }
$Dist = Join-Path $Root "dist\windows"
$Stage = Join-Path $Dist "Vigil"
$IconSrc = Join-Path $Root "assets\logo\chosen\app-b-smooth"

if (-not $SkipBuild) {
    Write-Host "==> Building release binaries (locked)"
    Push-Location $Root
    try { cargo build --release --locked -p vigil -p vigil-backtest; if ($LASTEXITCODE -ne 0) { throw "cargo build failed" } }
    finally { Pop-Location }
}

$VigilExe = Join-Path $TargetDir "release\vigil.exe"
$CliExe = Join-Path $TargetDir "release\vigil-backtest.exe"
if (-not (Test-Path $VigilExe) -or -not (Test-Path $CliExe)) { throw "Missing release executables under $TargetDir\release" }

Write-Host "==> Staging portable folder"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
Copy-Item $VigilExe (Join-Path $Stage "vigil.exe")
Copy-Item $CliExe (Join-Path $Stage "vigil-backtest.exe")

$Icons = Join-Path $Stage "icons"
foreach ($sub in @("app", "tray\color", "mono\black", "mono\white")) {
    New-Item -ItemType Directory -Force -Path (Join-Path $Icons $sub) | Out-Null
}
Copy-Item (Join-Path $IconSrc "icon-*.png") (Join-Path $Icons "app")
Copy-Item (Join-Path $IconSrc "icon.ico") (Join-Path $Icons "app")
Copy-Item (Join-Path $IconSrc "tray\color\*.png") (Join-Path $Icons "tray\color")
Copy-Item (Join-Path $IconSrc "mono\black\*.png") (Join-Path $Icons "mono\black")
Copy-Item (Join-Path $IconSrc "mono\white\*.png") (Join-Path $Icons "mono\white")
# Root icon.ico for shortcut creation and Explorer.
Copy-Item (Join-Path $IconSrc "icon.ico") (Join-Path $Stage "icon.ico")
foreach ($doc in @("README.md", "LICENSE", "SECURITY.md")) {
    $src = Join-Path $Root $doc
    if (Test-Path $src) { Copy-Item $src (Join-Path $Stage $doc) }
}
# OFL 1.1 license for the embedded IBM Plex fonts.
$LicenseDir = Join-Path $Stage "licenses"
New-Item -ItemType Directory -Force -Path $LicenseDir | Out-Null
Copy-Item (Join-Path $Root "assets\fonts\OFL.txt") (Join-Path $LicenseDir "IBM-Plex-OFL.txt")
Copy-Item (Join-Path $Root "assets\logos\NOTICE") (Join-Path $LicenseDir "asset-logos-NOTICE.txt")

Write-Host "==> Building portable ZIP"
$Zip = Join-Path $Dist "vigil-$Version-windows-x86_64-portable.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path (Join-Path $Stage "*") -DestinationPath $Zip
Write-Host "Portable ZIP: $Zip"

$MakeNsis = Get-Command makensis -ErrorAction SilentlyContinue
if (-not $MakeNsis) {
    $candidates = @("C:\Program Files (x86)\NSIS\makensis.exe", "C:\Program Files\NSIS\makensis.exe")
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) { $MakeNsis = Get-Command $candidate; break }
    }
}
if ($MakeNsis) {
    Write-Host "==> Building NSIS installer"
    $Setup = Join-Path $Dist "vigil-$Version-windows-x86_64-setup.exe"
    & $MakeNsis.Source "/DVERSION=$Version" "/DSOURCE_DIR=$Stage" "/DOUTFILE=$Setup" (Join-Path $Root "packaging\windows\vigil.nsi")
    if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
    Write-Host "Installer: $Setup"
} else {
    Write-Warning "makensis not found; portable ZIP built without the NSIS installer"
}
