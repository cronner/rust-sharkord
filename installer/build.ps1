param(
    [switch]$SkipBuild,
    [string]$Iscc = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root "dist"
$exe = Join-Path $dist "Sharkord.exe"
$iss = Join-Path $PSScriptRoot "Sharkord.iss"

# Keep the installer version in step with the Cargo workspace version.
$cargoToml = Get-Content (Join-Path $root "Cargo.toml") -Raw
if ($cargoToml -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw "Could not read the workspace version from Cargo.toml"
}
$version = $Matches[1]

if (-not $SkipBuild) {
    Push-Location $root
    try {
        & cargo build --release -p sharkord-app
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }
    finally {
        Pop-Location
    }
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    Copy-Item (Join-Path $root "target\release\sharkord-app.exe") $exe -Force
}

if (-not (Test-Path $exe)) {
    throw "Missing $exe. Run the script without -SkipBuild first."
}

# -SkipBuild must not package an exe built for another version under the new name.
$exeVersion = (Get-Item $exe).VersionInfo.FileVersion
if ($exeVersion -and $exeVersion.Trim() -ne $version) {
    throw "$exe is version $exeVersion, but Cargo.toml says $version. Run the script without -SkipBuild to rebuild it."
}

$candidates = @()
if ($Iscc) {
    $candidates += $Iscc
}
if ($env:ISCC_PATH) {
    $candidates += $env:ISCC_PATH
}
$candidates += (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
$candidates += (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe")
$candidates += (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
$command = Get-Command iscc -ErrorAction SilentlyContinue
if ($command) {
    $candidates += $command.Source
}

$isccExe = $candidates | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $isccExe) {
    throw "Inno Setup 6.3 or newer was not found. Install it with: winget install --id JRSoftware.InnoSetup -e --scope user"
}

& $isccExe "/DMyAppVersion=$version" $iss
if ($LASTEXITCODE -ne 0) {
    throw "Inno Setup failed with exit code $LASTEXITCODE"
}

$setup = Join-Path $dist "Sharkord-Setup-$version.exe"
if (-not (Test-Path $setup)) {
    throw "Expected installer was not created: $setup"
}
$setupName = "Sharkord-Setup-$version.exe"
Get-ChildItem -Path $dist -Filter "Sharkord-Setup-*.exe" |
    Where-Object { $_.Name -ne $setupName } |
    Remove-Item -Force -ErrorAction SilentlyContinue
Write-Host "Installer ready: $setup"

# Releases are not code signed, so write SHA-256 checksums that users can
# compare with the release notes before they run the files.
$checksumFile = Join-Path $dist "SHA256SUMS.txt"
$lines = @("Sharkord-Setup-$version.exe", "Sharkord.exe") | ForEach-Object {
    $hash = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $dist $_)).Hash.ToLowerInvariant()
    "$hash  $_"
}
# LF line endings, the format sha256sum expects on WSL, Linux and macOS.
$text = ($lines -join "`n") + "`n"
[System.IO.File]::WriteAllText($checksumFile, $text, [System.Text.Encoding]::ASCII)
Write-Host "Checksums ready: $checksumFile"
$lines | ForEach-Object { Write-Host "  $_" }
