# Builds the Windows release files for Fuji (x86_64).
#
#   pwsh tools/release-windows.ps1      # into dist\<version>\
#
# Output in dist\<version>\, each with a .sha256 next to it:
#   Fuji-<version>-windows-x86_64-setup.exe  per-user installer with fuji.exe
#                                            and yama.exe (Start menu,
#                                            optional PATH entry)
#   Fuji-<version>-windows-x86_64.zip        fuji.exe and yama.exe; what
#                                            the in-app updater downloads
#   yama-<version>-windows-x86_64.zip        yama.exe, the terminal app
#
# yama was called fuji-tui up to 1.2. For one more release the installer
# and the updater zip also carry fuji-tui.exe, a copy of yama.exe (a 1.2
# updater only knows that name), so existing scripts keep working.
#
# Needs: Rust (MSVC toolchain), Inno Setup 6 (iscc.exe; the setup.exe is
# skipped without it).
#
# Code signing is optional and off unless these are set (docs/releasing.md):
#   WINDOWS_CERTIFICATE_PATH      a .pfx code signing certificate
#   WINDOWS_CERTIFICATE_PASSWORD  its password
#   WINDOWS_TIMESTAMP_URL         RFC 3161 timestamp server (default DigiCert's)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$arch = 'x86_64'
$base = "Fuji-$version-windows-$arch"
$dist = Join-Path $root "dist\$version"
New-Item -ItemType Directory -Force -Path $dist | Out-Null

# FUJI_RELEASE turns on the in-app updater for this build.
$env:FUJI_RELEASE = '1'
cargo build --release -p fuji
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
$exe = Join-Path $root 'target\release\fuji.exe'
cargo build --release -p yama
if ($LASTEXITCODE -ne 0) { throw 'cargo build -p yama failed' }
$tuiExe = Join-Path $root 'target\release\yama.exe'
$tuiBase = "yama-$version-windows-$arch"

function Find-Tool($name, $globs) {
    $cmd = Get-Command $name -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($g in $globs) {
        $hit = Get-ChildItem -Path $g -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    return $null
}

$signing = [bool]$env:WINDOWS_CERTIFICATE_PATH
function Sign-File($file) {
    if (-not $signing) { return }
    $signtool = Find-Tool 'signtool.exe' @("${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe")
    if (-not $signtool) { throw 'signtool.exe not found (Windows SDK)' }
    $ts = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
    & $signtool sign /fd SHA256 /td SHA256 /tr $ts /f $env:WINDOWS_CERTIFICATE_PATH /p $env:WINDOWS_CERTIFICATE_PASSWORD $file
    if ($LASTEXITCODE -ne 0) { throw "signing $file failed" }
}

if ($signing) { Write-Host 'Signing with WINDOWS_CERTIFICATE_PATH' } else { Write-Host 'No WINDOWS_CERTIFICATE_PATH: files stay unsigned' }
Sign-File $exe
Sign-File $tuiExe
# The old name, a copy of the signed yama.exe, for one more release.
$oldTuiDir = Join-Path $root 'target\release\old-name'
New-Item -ItemType Directory -Force -Path $oldTuiDir | Out-Null
$oldTuiExe = Join-Path $oldTuiDir 'fuji-tui.exe'
Copy-Item -Force $tuiExe $oldTuiExe

# 1. zip (fuji.exe, yama.exe and fuji-tui.exe at the top)
$zip = Join-Path $dist "$base.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $exe, $tuiExe, $oldTuiExe -DestinationPath $zip

# 2. yama zip (yama.exe at the top)
$tuiZip = Join-Path $dist "$tuiBase.zip"
if (Test-Path $tuiZip) { Remove-Item $tuiZip }
Compress-Archive -Path $tuiExe -DestinationPath $tuiZip

# 3. installer
$iscc = Find-Tool 'iscc.exe' @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe")
if ($iscc) {
    Push-Location (Join-Path $root 'tools\windows')
    & $iscc "/DAppVersion=$version" "/DSourceExe=$exe" "/DSourceTuiExe=$tuiExe" "/DOutputDir=$dist" "/DOutputBase=$base-setup" fuji.iss
    $code = $LASTEXITCODE
    Pop-Location
    if ($code -ne 0) { throw 'iscc failed' }
    Sign-File (Join-Path $dist "$base-setup.exe")
} else {
    Write-Warning 'Inno Setup (iscc.exe) not found: skipping the installer'
}

# 4. checksums, "<hex>  <name>" like sha256sum (the updater refuses a download without one)
@(Get-ChildItem -Path $dist -Filter "$base*") + @(Get-ChildItem -Path $dist -Filter "$tuiBase*") | Where-Object { $_.Extension -ne '.sha256' } | ForEach-Object {
    $hash = (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower()
    [System.IO.File]::WriteAllText("$($_.FullName).sha256", "$hash  $($_.Name)`n")
}
Write-Host "built $dist"
Get-ChildItem $dist | Format-Table Name, Length
