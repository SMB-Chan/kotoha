<#
.SYNOPSIS
    Unregisters the Kotoha (ことは) Windows TSF IME DLL and stops background processes.
#>
[CmdletBinding()]
param(
    [switch]$NoElevate
)

$ErrorActionPreference = "Stop"

$KotohaTip = "0411:{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1002}"

function Remove-KotohaUserTip {
    try {
        $langs = Get-WinUserLanguageList
        $ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
        if ($ja -and ($ja.InputMethodTips -contains $KotohaTip)) {
            [void]$ja.InputMethodTips.Remove($KotohaTip)
            Set-WinUserLanguageList $langs -Force
            Write-Host "Removed Kotoha (ことは) from Windows input method list."
        }
    } catch {}
    $menuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Kotoha"
    if (Test-Path $menuDir) {
        Remove-Item -Path $menuDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    if ($NoElevate) {
        throw "Administrator privileges are required to unregister Kotoha TSF IME."
    }
    Remove-KotohaUserTip
    Write-Host "Requesting Administrator elevation (UAC) to unregister Kotoha TSF IME..."
    $elevated = Start-Process -FilePath "powershell.exe" -Verb RunAs -ArgumentList "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"" -PassThru -Wait
    exit $elevated.ExitCode
}

Remove-KotohaUserTip

$RepoDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Candidates = @(
    (Join-Path $env:ProgramFiles "Kotoha\kotoha_tsf.dll"),
    (Join-Path $RepoDir "windows\target\release\kotoha_tsf.dll")
)

foreach ($dll in $Candidates) {
    if (Test-Path $dll) {
        Write-Host "Unregistering $dll ..."
        Start-Process -FilePath "regsvr32.exe" -ArgumentList "/u", "/s", "`"$dll`"" -Wait
    }
}

Remove-Item -Path "HKLM:\SOFTWARE\Kotoha" -Recurse -Force -ErrorAction SilentlyContinue
Write-Host "Kotoha (ことは) TSF IME unregistered." -ForegroundColor Green
Write-Host "Note: If any app still holds kotoha_tsf.dll loaded, sign out and back in before deleting C:\Program Files\Kotoha."
