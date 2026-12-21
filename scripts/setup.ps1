<#
.SYNOPSIS
    Idempotent one-command setup script for Kotoha (ことは) on Windows x64.
.DESCRIPTION
    Downloads llama.cpp b13555 Windows binaries, Zenz v3.2 small & xsmall GGUF models
    (patched for upstream llama.cpp), Mozc OSS dictionary & connection matrix,
    AJIMEE-Bench v1, and builds release binaries.
#>
[CmdletBinding()]
param(
    [ValidateSet("cpu", "vulkan")]
    [string]$Backend = "cpu",
    [switch]$SkipBuild,
    [switch]$ForceLlama
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RepoDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RepoDir

$MozcDir = Join-Path $RepoDir "data\external\mozc"
$ModelsDir = Join-Path $RepoDir "models"
$LlamaDir = Join-Path $RepoDir "bin\llama"

New-Item -ItemType Directory -Force -Path $MozcDir, $ModelsDir, $LlamaDir | Out-Null

function Download-File {
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$Dest
    )
    $tmp = "$Dest.part"
    if (Test-Path $tmp) { Remove-Item -Force $tmp }
    Write-Host "  GET $Url"
    if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
        & curl.exe -sSL --fail --retry 3 --retry-delay 2 -o $tmp $Url
        if ($LASTEXITCODE -ne 0) {
            throw "curl.exe failed ($LASTEXITCODE) downloading $Url"
        }
    } else {
        Invoke-WebRequest -Uri $Url -OutFile $tmp -UseBasicParsing
    }
    Move-Item -Force $tmp $Dest
}

function Find-Python {
    foreach ($cand in @("python", "python3", "py")) {
        $cmd = Get-Command $cand -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }
    }
    throw "Python 3 is required to patch Zenz GGUF metadata (scripts/patch_zenz_gguf.py)."
}

# Default to CPU AVX2 backend (fastest tail latency for 21MB/74MB Zenz models).

$LlamaServerExe = Join-Path $LlamaDir "llama-server.exe"
Write-Host "[1/5] Checking llama.cpp b13555 (win-$Backend-x64)..."
if ($ForceLlama -or -not (Test-Path $LlamaServerExe)) {
    $zipName = "llama-b13555-bin-win-$Backend-x64.zip"
    $zipUrl = "https://github.com/ggml-org/llama.cpp/releases/download/b13555/$zipName"
    $zipPath = Join-Path $env:TEMP $zipName
    Download-File -Url $zipUrl -Dest $zipPath
    if (Test-Path $LlamaDir) {
        Get-ChildItem -Path $LlamaDir -Force | Remove-Item -Recurse -Force
    }
    Expand-Archive -Path $zipPath -DestinationPath $LlamaDir -Force
    Remove-Item -Force $zipPath -ErrorAction SilentlyContinue
    # Flatten if the zip unpacked into a single nested folder.
    if (-not (Test-Path $LlamaServerExe)) {
        $found = Get-ChildItem -Path $LlamaDir -Recurse -Filter "llama-server.exe" | Select-Object -First 1
        if ($found) {
            $parent = $found.Directory.FullName
            Get-ChildItem -Path $parent -Force | Move-Item -Destination $LlamaDir -Force
        }
    }
    if (-not (Test-Path $LlamaServerExe)) {
        throw "llama-server.exe was not found after extracting $zipName"
    }
    Write-Host "  Installed llama-server.exe ($Backend)"
} else {
    Write-Host "  Already installed: $LlamaServerExe"
}

Write-Host "[2/5] Checking zenz-v3.2-small & xsmall GGUF models..."
$Python = Find-Python
$PatchScript = Join-Path $RepoDir "scripts\patch_zenz_gguf.py"

$SmallPatched = Join-Path $ModelsDir "zenz-v3.2-small-patched.gguf"
if (-not (Test-Path $SmallPatched)) {
    $raw = Join-Path $env:TEMP "zenz-small.gguf"
    Download-File -Url "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf" -Dest $raw
    & $Python $PatchScript $raw $SmallPatched default
    if ($LASTEXITCODE -ne 0) { throw "Failed to patch zenz-v3.2-small GGUF" }
    Remove-Item -Force $raw -ErrorAction SilentlyContinue
} else {
    Write-Host "  Already present: $SmallPatched"
}

$XSmallPatched = Join-Path $ModelsDir "zenz-v3.2-xsmall-patched.gguf"
if (-not (Test-Path $XSmallPatched)) {
    $raw = Join-Path $env:TEMP "zenz-xsmall.gguf"
    Download-File -Url "https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/main/ggml-model-Q5_K_M.gguf" -Dest $raw
    & $Python $PatchScript $raw $XSmallPatched default
    if ($LASTEXITCODE -ne 0) { throw "Failed to patch zenz-v3.2-xsmall GGUF" }
    Remove-Item -Force $raw -ErrorAction SilentlyContinue
} else {
    Write-Host "  Already present: $XSmallPatched"
}

Write-Host "[3/5] Checking Mozc OSS dictionary & connection matrix..."
$MozcBase = "https://raw.githubusercontent.com/google/mozc/master/src/data/dictionary_oss"
foreach ($i in @("00","01","02","03","04","05","06","07","08","09")) {
    $dst = Join-Path $MozcDir "dictionary$i.txt"
    if (-not (Test-Path $dst)) {
        Download-File -Url "$MozcBase/dictionary$i.txt" -Dest $dst
    }
}
foreach ($name in @("id.def", "connection_single_column.txt")) {
    $dst = Join-Path $MozcDir $name
    if (-not (Test-Path $dst)) {
        Download-File -Url "$MozcBase/$name" -Dest $dst
    }
}
Write-Host "  Mozc OSS dictionary ready."

Write-Host "[4/5] Checking AJIMEE-Bench v1..."
$AjimeePath = Join-Path $RepoDir "data\external\ajimee_v1.json"
if (-not (Test-Path $AjimeePath)) {
    Download-File -Url "https://raw.githubusercontent.com/azooKey/AJIMEE-Bench/main/JWTD_v2/v1/evaluation_items.json" -Dest $AjimeePath
} else {
    Write-Host "  Already present: $AjimeePath"
}

if (-not $SkipBuild) {
    Write-Host "[5/5] Building Windows release binaries..."
    if (Test-Path "$env:USERPROFILE\.cargo\bin") {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    & cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release --workspace failed" }
    $WinManifest = Join-Path $RepoDir "windows\Cargo.toml"
    if (Test-Path $WinManifest) {
        & cargo build --release --manifest-path $WinManifest
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release --manifest-path windows/Cargo.toml failed" }
    }
    Write-Host ""
    Write-Host "Setup complete!"
    Write-Host "  Install TSF IME (Admin): .\kotoha.ps1 install"
    Write-Host "  Start Daemon & Tray:     .\kotoha.ps1 start"
    Write-Host "  Open Settings GUI:       .\kotoha.ps1 settings"
} else {
    Write-Host "[5/5] Skipping cargo build (-SkipBuild)."
}
