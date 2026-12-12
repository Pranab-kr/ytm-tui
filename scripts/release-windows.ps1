<#
.SYNOPSIS
    Build and package native Windows release artifacts for ytm-tui.
.DESCRIPTION
    Runs the fmt/clippy/test quality gate (unless -SkipChecks is given), builds
    target\release\ytm-tui.exe, creates a portable .zip + .sha256, and compiles
    the Inno Setup installer (.exe + .sha256) when ISCC.exe is installed.
#>
param(
    [switch]$SkipChecks
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

if (Test-Path "$env:USERPROFILE\.cargo\bin") {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

$CargoToml = Get-Content "crates\ytm-app\Cargo.toml" -Raw
if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Could not read version from crates\ytm-app\Cargo.toml"
}

$Name = "ytm-tui-v$Version-x86_64-windows"
$DistDir = Join-Path $RepoRoot "dist"
$StageDir = Join-Path $DistDir $Name

if (-not $SkipChecks) {
    Write-Host "==> Quality gate (fmt, clippy, test)"
    cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo clippy --locked --all-targets --workspace -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo test --locked --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "==> Building release binary (ytm-tui.exe)"
cargo build --locked --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "==> Packaging portable zip ($Name.zip)"
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item "target\release\ytm-tui.exe" $StageDir
Copy-Item "README.md", "config.example.toml", "LICENSE", "THIRD_PARTY_NOTICES.txt" $StageDir

@"
ytm-tui v$Version — YouTube Music for the terminal (Native Windows)

Audio playback is built in. Press ? for shortcuts, y for lyrics and T for cover colors.

Runtime requirement (not bundled):
  yt-dlp   stream extraction — install once with:
           winget install yt-dlp.yt-dlp

Quick start:
  - Double-click ytm-tui.exe (opens in Windows Terminal / Console), OR
  - Put ytm-tui.exe on your PATH and run:
      ytm-tui config     create config.toml and open it in Notepad / `$EDITOR
      ytm-tui playlists  verify cookie auth
      ytm-tui            launch the TUI

Config location on Windows:
  %APPDATA%\ytm-tui\config\config.toml
"@ | Set-Content -Encoding UTF8 (Join-Path $StageDir "INSTALL.txt")

$ZipPath = Join-Path $DistDir "$Name.zip"
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $StageDir, $ZipPath, [System.IO.Compression.CompressionLevel]::Optimal, $true
)
Remove-Item -Recurse -Force $StageDir

$ZipHash = (Get-FileHash -Algorithm SHA256 $ZipPath).Hash.ToLowerInvariant()
"$ZipHash  $Name.zip" | Set-Content -Encoding ASCII "$ZipPath.sha256"

Write-Host "Built: $ZipPath ($([math]::Round((Get-Item $ZipPath).Length / 1MB, 2)) MB)"
Write-Host "SHA256: $ZipHash"

# Compile Inno Setup installer if ISCC.exe is available.
$Iscc = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $Iscc) {
    $Candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    )
    $Iscc = $Candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}

if ($Iscc) {
    Write-Host "==> Building Windows installer via Inno Setup"
    & $Iscc "/DMyAppVersion=$Version" "packaging\windows\ytm-tui.iss"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $SetupName = "$Name-setup.exe"
    $SetupPath = Join-Path $DistDir $SetupName
    $SetupHash = (Get-FileHash -Algorithm SHA256 $SetupPath).Hash.ToLowerInvariant()
    "$SetupHash  $SetupName" | Set-Content -Encoding ASCII "$SetupPath.sha256"
    Write-Host "Built: $SetupPath ($([math]::Round((Get-Item $SetupPath).Length / 1MB, 2)) MB)"
    Write-Host "SHA256: $SetupHash"
} else {
    Write-Host "Note: Inno Setup (ISCC.exe) not found locally; skipped setup .exe (built automatically in GitHub Actions)."
}
