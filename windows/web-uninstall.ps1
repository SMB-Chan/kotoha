<#
.SYNOPSIS
    One-liner Windows uninstaller for Kotoha (ことは) Neural Japanese IME.
.EXAMPLE
    irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-uninstall.ps1 | iex
#>
$ErrorActionPreference = "Stop"

$InstallDir = $null
try {
    $InstallDir = (Get-ItemProperty "HKLM:\SOFTWARE\Kotoha" -ErrorAction Stop).InstallDir
} catch {}
if (-not $InstallDir) {
    $InstallDir = Join-Path $env:ProgramFiles "Kotoha"
}

$UninstExe = Join-Path $InstallDir "kotoha-uninstall.exe"
if (Test-Path $UninstExe) {
    Write-Host "Kotoha をアンインストールしています（UAC 確認が表示されたら「はい」を選択してください）..." -ForegroundColor Cyan
    $argList = @("--uninstall")
    if ($env:KOTOHA_GUI -ne "1") {
        $argList += "--silent"
    }
    if ($env:KOTOHA_REMOVE_USER_DATA -eq "1") {
        $argList += "--remove-user-data"
    }
    $proc = Start-Process -FilePath $UninstExe -ArgumentList $argList -PassThru -Wait
    if ($proc.ExitCode -ne 0) {
        throw "アンインストールが失敗しました (exit=$($proc.ExitCode))"
    }
    Write-Host "Kotoha (ことは) のアンインストールが完了しました。" -ForegroundColor Green
} else {
    Write-Host "インストール済みの Kotoha ($UninstExe) は見つかりませんでした。" -ForegroundColor Yellow
}
