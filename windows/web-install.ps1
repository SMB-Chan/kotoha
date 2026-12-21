<#
.SYNOPSIS
    One-liner Windows installer for Kotoha (ことは) Neural Japanese IME.
    Zero prerequisites (no Git, Rust, or Python required).
.EXAMPLE
    irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-install.ps1 | iex
.EXAMPLE
    $env:KOTOHA_GUI = "1"; irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-install.ps1 | iex
#>
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Repo = if ($env:KOTOHA_REPO) { $env:KOTOHA_REPO } else { "SMB-Chan/kotoha" }
$Version = $env:KOTOHA_VERSION
$UseGui = $env:KOTOHA_GUI -eq "1"
$UseOnline = $env:KOTOHA_ONLINE -eq "1"
$InstallDir = if ($env:KOTOHA_DIR) { $env:KOTOHA_DIR } else { Join-Path $env:ProgramFiles "Kotoha" }

if ([Environment]::Is64BitOperatingSystem -eq $false) {
    throw "Kotoha requires 64-bit Windows (x64)."
}

$BaseUrl = if ($Version) {
    "https://github.com/$Repo/releases/download/$Version"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

Write-Host ""
Write-Host "  ==============================================" -ForegroundColor Cyan
Write-Host "   Kotoha (ことは) — Neural Japanese IME Setup" -ForegroundColor Cyan
Write-Host "  ==============================================" -ForegroundColor Cyan
Write-Host ""

$TmpDir = Join-Path $env:TEMP ("kotoha-webinstall-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

function Get-RemoteFile {
    param([string]$Url, [string]$OutFile)
    if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
        & curl.exe -fSL --retry 3 --retry-delay 2 --progress-bar -o $OutFile $Url
        return ($LASTEXITCODE -eq 0 -and (Test-Path $OutFile) -and (Get-Item $OutFile).Length -gt 0)
    } else {
        try {
            Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing
            return (Test-Path $OutFile)
        } catch {
            return $false
        }
    }
}

try {
    $SetupExe = Join-Path $TmpDir "KotohaSetup.exe"
    $PrimaryAsset = if ($UseOnline) { "KotohaSetup-x64-online.exe" } else { "KotohaSetup-x64-full.exe" }
    $FallbackAsset = if ($UseOnline) { "KotohaSetup-x64-full.exe" } else { "KotohaSetup-x64-online.exe" }

    Write-Host "[1/2] インストーラを取得中 ($PrimaryAsset)..." -ForegroundColor White
    $ok = Get-RemoteFile -Url "$BaseUrl/$PrimaryAsset" -OutFile $SetupExe
    if (-not $ok) {
        Write-Host "  $PrimaryAsset が見つからないため $FallbackAsset を試行します..." -ForegroundColor Yellow
        $ok = Get-RemoteFile -Url "$BaseUrl/$FallbackAsset" -OutFile $SetupExe
    }
    if (-not $ok) {
        throw "GitHub Releases ($BaseUrl) からインストーラを取得できませんでした。リリースが公開されているか確認してください。"
    }

    $argList = @("--install-dir", "`"$InstallDir`"")
    if (-not $UseGui) {
        $argList += "--silent"
    }
    if ($env:KOTOHA_NO_AUTOSTART -eq "1") {
        $argList += "--no-autostart"
    }
    if ($env:KOTOHA_NO_LAUNCH -eq "1") {
        $argList += "--no-launch"
    }

    Write-Host "[2/2] Kotoha をインストールしています（UAC 確認が表示されたら「はい」を選択してください）..." -ForegroundColor White
    $proc = Start-Process -FilePath $SetupExe -ArgumentList $argList -PassThru -Wait
    if ($proc.ExitCode -ne 0) {
        throw "インストールが終了コード $($proc.ExitCode) で中断されました。"
    }

    Write-Host ""
    Write-Host "  Kotoha (ことは) のインストールが完了しました！" -ForegroundColor Green
    Write-Host "  1. Win + Space で「Kotoha (ことは)」に切り替えてすぐ入力できます。"
    Write-Host "  2. タスクバーの「あ」または通知領域の「言」から設定・単語登録を開けます。"
    Write-Host "  3. アンインストールは Windows「設定 → アプリ」から行えます。"
    Write-Host ""
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
