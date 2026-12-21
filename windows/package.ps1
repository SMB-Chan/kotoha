<#
.SYNOPSIS
    Builds distributable Windows installers and release archives for Kotoha (ことは) into `dist/`.
.DESCRIPTION
    Produces:
      - dist/kotoha-windows-x64.zip        Complete portable/release archive
      - dist/KotohaSetup-x64-full.exe      Single-file offline double-click GUI installer (~120 MB)
      - dist/KotohaSetup-x64-online.exe    Lightweight online double-click GUI installer (~800 KB)
      - dist/KotohaSetup-x64-inno.exe      Optional Inno Setup installer (built if `iscc` is installed)
      - dist/SHA256SUMS.txt                SHA-256 checksums for GitHub Releases & Winget
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$IncludeVulkan,
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$RepoDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$DistDir = Join-Path $RepoDir "dist"
$StageDir = Join-Path $DistDir "kotoha-windows-x64"

if (Test-Path "$env:USERPROFILE\.cargo\bin") {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

if (-not $SkipBuild) {
    Write-Host "[1/5] Building Windows release binaries..." -ForegroundColor Cyan
    Push-Location $RepoDir
    try {
        # Build daemon (skip if locked by active running daemon and release binary is already up-to-date).
        & cargo build --release -p linuxime-daemon
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release -p linuxime-daemon failed (if linuxime-daemon.exe is running, run .\kotoha.cmd stop first)"
        }
        & cargo build --release --manifest-path (Join-Path $RepoDir "windows\Cargo.toml") --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --manifest-path windows\Cargo.toml failed"
        }
    } finally {
        Pop-Location
    }
}

$DaemonExe = Join-Path $RepoDir "target\release\linuxime-daemon.exe"
$TsfDll = Join-Path $RepoDir "windows\target\release\kotoha_tsf.dll"
$TrayExe = Join-Path $RepoDir "windows\target\release\kotoha-tray.exe"
$SettingsExe = Join-Path $RepoDir "windows\target\release\kotoha-settings.exe"
$SetupExe = Join-Path $RepoDir "windows\target\release\kotoha-setup.exe"

foreach ($f in @($DaemonExe, $TsfDll, $TrayExe, $SettingsExe, $SetupExe)) {
    if (-not (Test-Path $f)) {
        throw "Required release binary missing: $f"
    }
}

$LlamaSrc = Join-Path $RepoDir "bin\llama"
$ModelsSrc = Join-Path $RepoDir "models"
$MozcSrc = Join-Path $RepoDir "data\external\mozc"

# Ensure Mozc binary cache (.linuxime_dict.bin & .linuxime_conn.bin) is pre-built so end users start in 0.5s!
if (-not (Test-Path (Join-Path $MozcSrc ".linuxime_dict.bin")) -or -not (Test-Path (Join-Path $MozcSrc ".linuxime_conn.bin"))) {
    Write-Host "  Pre-building Mozc binary dictionary cache..." -ForegroundColor Cyan
    & $DaemonExe --build-cache --mozc $MozcSrc
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to build Mozc binary cache from $MozcSrc"
    }
}

Write-Host "[2/5] Staging minimal runtime layout in $StageDir..." -ForegroundColor Cyan
if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path `
    $StageDir,
    (Join-Path $StageDir "bin\llama"),
    (Join-Path $StageDir "models"),
    (Join-Path $StageDir "data\external\mozc"),
    (Join-Path $StageDir "notices") | Out-Null

# Core Kotoha binaries
Copy-Item -Force $DaemonExe $StageDir
Copy-Item -Force $TsfDll $StageDir
Copy-Item -Force $TrayExe $StageDir
Copy-Item -Force $SettingsExe $StageDir

# Minimal llama-server runtime DLLs (drops ~28 MB of unused CLI tools)
$llamaKeep = @(
    "llama-server.exe", "llama-server-impl.dll", "llama.dll", "llama-common.dll",
    "ggml.dll", "ggml-base.dll", "mtmd.dll", "libomp.dll"
)
if ($IncludeVulkan) { $llamaKeep += "ggml-vulkan.dll" }
Get-ChildItem -Path $LlamaSrc -File | Where-Object {
    $_.Name -in $llamaKeep -or $_.Name -like "ggml-cpu-*.dll" -or $_.Name -like "LICENSE*"
} | Copy-Item -Destination (Join-Path $StageDir "bin\llama") -Force

# Patched Zenz v3.2 GGUF models
foreach ($m in @("zenz-v3.2-small-patched.gguf", "zenz-v3.2-xsmall-patched.gguf")) {
    $src = Join-Path $ModelsSrc $m
    if (-not (Test-Path $src)) {
        throw "Model missing: $src. Run .\kotoha.cmd setup first."
    }
    Copy-Item -Force $src (Join-Path $StageDir "models")
}

# Pre-built Mozc binary dictionary + connection matrix (0.5s cold start, ~100 MB smaller than raw text)
foreach ($b in @(".linuxime_dict.bin", ".linuxime_conn.bin")) {
    $src = Join-Path $MozcSrc $b
    if (-not (Test-Path $src)) {
        throw "Mozc binary cache missing: $src"
    }
    Copy-Item -Force $src (Join-Path $StageDir "data\external\mozc")
}

# License notices (MIT / BSD-3-Clause / CC BY-SA 4.0)
$NoticesSrc = Join-Path $RepoDir "android\notices"
if (Test-Path $NoticesSrc) {
    Copy-Item -Force (Join-Path $NoticesSrc "*") (Join-Path $StageDir "notices")
}
if (Test-Path (Join-Path $RepoDir "README.md")) {
    Copy-Item -Force (Join-Path $RepoDir "README.md") (Join-Path $StageDir "notices\KOTOHA_README.md")
}

Write-Host "[3/5] Creating kotoha-windows-x64.zip..." -ForegroundColor Cyan
$ZipOut = Join-Path $DistDir "kotoha-windows-x64.zip"
if (Test-Path $ZipOut) { Remove-Item -Force $ZipOut }
Push-Location $StageDir
try {
    & tar.exe -a -c -f $ZipOut *
    if ($LASTEXITCODE -ne 0) {
        throw "tar.exe failed creating $ZipOut"
    }
} finally {
    Pop-Location
}

Write-Host "[4/5] Building single-file GUI installers (offline full + online lightweight)..." -ForegroundColor Cyan
$OnlineExe = Join-Path $DistDir "KotohaSetup-x64-online.exe"
$FullExe = Join-Path $DistDir "KotohaSetup-x64-full.exe"
Copy-Item -Force $SetupExe $OnlineExe

# Assemble self-extracting KotohaSetup-x64-full.exe:
# [kotoha-setup.exe][kotoha-windows-x64.zip][u64 LE zip_offset][u64 LE zip_len][b"KOTOHA_SFX_V1\0\0\0"]
$stubLen = [uint64](Get-Item $SetupExe).Length
$zipLen = [uint64](Get-Item $ZipOut).Length
$magic = [System.Text.Encoding]::ASCII.GetBytes("KOTOHA_SFX_V1") + [byte[]](0, 0, 0)

$outStream = [System.IO.File]::Create($FullExe)
try {
    $s1 = [System.IO.File]::OpenRead($SetupExe)
    try { $s1.CopyTo($outStream) } finally { $s1.Dispose() }
    $s2 = [System.IO.File]::OpenRead($ZipOut)
    try { $s2.CopyTo($outStream) } finally { $s2.Dispose() }
    $outStream.Write([BitConverter]::GetBytes($stubLen), 0, 8)
    $outStream.Write([BitConverter]::GetBytes($zipLen), 0, 8)
    $outStream.Write($magic, 0, 16)
} finally {
    $outStream.Dispose()
}

# Optional Inno Setup build when `iscc` is available (e.g. GitHub Actions windows-latest)
$iscc = Get-Command iscc -ErrorAction SilentlyContinue
if (-not $iscc -and (Test-Path "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe")) {
    $iscc = Get-Item "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
}
$IssFile = Join-Path $RepoDir "windows\installer\kotoha.iss"
if ($iscc -and (Test-Path $IssFile)) {
    Write-Host "  Found Inno Setup ($($iscc.FullName)); building KotohaSetup-x64-inno.exe..." -ForegroundColor Cyan
    & $iscc.FullName "/DMyAppVersion=$Version" "/DStageDir=$StageDir" "/DOutputDir=$DistDir" $IssFile
    if ($LASTEXITCODE -ne 0) {
        Write-Warning "Inno Setup build failed (exit=$LASTEXITCODE); native KotohaSetup-x64-full.exe is still ready."
    }
}

Write-Host "[5/5] Writing SHA256SUMS.txt..." -ForegroundColor Cyan
$artifacts = Get-ChildItem -Path $DistDir -File | Where-Object {
    $_.Name -like "KotohaSetup-*.exe" -or $_.Name -eq "kotoha-windows-x64.zip"
}
$sums = foreach ($a in $artifacts) {
    $h = (Get-FileHash -Algorithm SHA256 -Path $a.FullName).Hash.ToLowerInvariant()
    "$h  $($a.Name)"
}
$SumsPath = Join-Path $DistDir "SHA256SUMS.txt"
Set-Content -Encoding UTF8 -Path $SumsPath -Value $sums

Write-Host ""
Write-Host "Packaging complete!" -ForegroundColor Green
$artifacts | Select-Object Name, @{N='MB';E={[math]::Round($_.Length/1MB,2)}} | Format-Table -AutoSize
Write-Host "Checksums: $SumsPath"
