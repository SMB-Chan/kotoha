<#
.SYNOPSIS
    Installs and registers the Kotoha (ことは) native Windows TSF IME DLL.
.DESCRIPTION
    Copies `kotoha_tsf.dll` to `C:\Program Files\Kotoha` (or uses `-InPlace`),
    grants AppContainer (`ALL APPLICATION PACKAGES` / `LPAC`) Read+Execute ACLs
    so Windows 11 Notepad / UWP / Edge can load the IME DLL, and runs `regsvr32`.
    Requires Administrator privileges (prompts via UAC if run non-elevated).
#>
[CmdletBinding()]
param(
    [switch]$InPlace,
    [switch]$NoElevate
)

$ErrorActionPreference = "Stop"

$RepoDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$SrcDll = Join-Path $RepoDir "windows\target\release\kotoha_tsf.dll"
if (-not (Test-Path $SrcDll)) {
    throw "kotoha_tsf.dll not found at $SrcDll. Run `.\kotoha.cmd build` first."
}

$KotohaTip = "0411:{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1002}"

function Enable-KotohaUserTip {
    try {
        $langs = Get-WinUserLanguageList
        $ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
        if ($ja -and -not ($ja.InputMethodTips -contains $KotohaTip)) {
            $ja.InputMethodTips.Add($KotohaTip)
            Set-WinUserLanguageList $langs -Force
            Write-Host "Added Kotoha (ことは) to Windows input method list (Win+Space)." -ForegroundColor Green
        }
    } catch {
        Write-Warning "Could not automatically add Kotoha to user language list: $_"
    }
}

function New-KotohaStartMenuShortcuts {
    param([string]$SettingsExePath)
    if (-not $SettingsExePath -or -not (Test-Path $SettingsExePath)) { return }
    try {
        $menuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Kotoha"
        New-Item -ItemType Directory -Force -Path $menuDir | Out-Null
        $wsh = New-Object -ComObject WScript.Shell
        $sc1 = $wsh.CreateShortcut((Join-Path $menuDir "Kotoha 設定.lnk"))
        $sc1.TargetPath = $SettingsExePath
        $sc1.Description = "Kotoha (ことは) 日本語 IME の設定・ユーザー辞書・診断"
        $sc1.Save()

        $sc2 = $wsh.CreateShortcut((Join-Path $menuDir "Kotoha 単語登録.lnk"))
        $sc2.TargetPath = $SettingsExePath
        $sc2.Arguments = "--register"
        $sc2.Description = "Kotoha ユーザー辞書へ単語をすばやく登録"
        $sc2.Save()
    } catch {
        Write-Warning "Could not create Start Menu shortcuts: $_"
    }
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    if ($NoElevate) {
        throw "Administrator privileges are required to register a Windows TSF IME (HKLM COM + TSF Profile)."
    }
    Write-Host "Requesting Administrator elevation (UAC) to register Kotoha TSF IME..."
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    if ($InPlace) { $argList += "-InPlace" }
    $elevated = Start-Process -FilePath "powershell.exe" -Verb RunAs -ArgumentList $argList -PassThru -Wait
    if ($elevated.ExitCode -ne 0) {
        throw "Elevated installation failed with exit code $($elevated.ExitCode)."
    }
    $clsidKey = "HKLM:\SOFTWARE\Classes\CLSID\{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}\InprocServer32"
    if (-not (Test-Path $clsidKey)) {
        throw "Kotoha COM registration was not found after elevation."
    }
    $regDll = (Get-ItemProperty $clsidKey).'(default)'
    Enable-KotohaUserTip
    $installedSettings = Join-Path $env:ProgramFiles "Kotoha\kotoha-settings.exe"
    $devSettings = Join-Path $RepoDir "windows\target\release\kotoha-settings.exe"
    if (Test-Path $installedSettings) {
        New-KotohaStartMenuShortcuts -SettingsExePath $installedSettings
    } elseif (Test-Path $devSettings) {
        New-KotohaStartMenuShortcuts -SettingsExePath $devSettings
    }
    Write-Host "Kotoha (ことは) TSF IME registered successfully!" -ForegroundColor Green
    Write-Host "  DLL: $regDll"
    Write-Host "  Switch IME with Win+Space -> Kotoha (ことは)"
    exit 0
}

if ($InPlace) {
    $TargetDir = Split-Path -Parent $SrcDll
    $TargetDll = $SrcDll
} else {
    $TargetDir = Join-Path $env:ProgramFiles "Kotoha"
    New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
    $TargetDll = Join-Path $TargetDir "kotoha_tsf.dll"

    # Best-effort cleanup of previous hot-swapped DLL backups.
    Get-ChildItem -Path $TargetDir -Filter "kotoha_tsf.dll.old.*" -ErrorAction SilentlyContinue |
        Remove-Item -Force -ErrorAction SilentlyContinue

    # Hot-swap if an existing running app (e.g., Notepad/Electron) currently holds kotoha_tsf.dll mapped.
    if (Test-Path $TargetDll) {
        try {
            Copy-Item -Force $SrcDll $TargetDll -ErrorAction Stop
        } catch {
            $backup = Join-Path $TargetDir ("kotoha_tsf.dll.old." + (Get-Date -Format "yyyyMMddHHmmss"))
            Write-Host "kotoha_tsf.dll is in use by running apps; hot-swapping via rename to $(Split-Path -Leaf $backup)..."
            Move-Item -Force $TargetDll $backup
            Copy-Item -Force $SrcDll $TargetDll
        }
    } else {
        Copy-Item -Force $SrcDll $TargetDll
    }

    # Also copy tray helper and native Settings GUI if built.
    $TrayExe = Join-Path $RepoDir "windows\target\release\kotoha-tray.exe"
    if (Test-Path $TrayExe) {
        $dstTray = Join-Path $TargetDir "kotoha-tray.exe"
        Get-Process -Name "kotoha-tray" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 150
        Copy-Item -Force $TrayExe $dstTray -ErrorAction SilentlyContinue
    }
    $SettingsExe = Join-Path $RepoDir "windows\target\release\kotoha-settings.exe"
    if (Test-Path $SettingsExe) {
        $dstSettings = Join-Path $TargetDir "kotoha-settings.exe"
        Get-Process -Name "kotoha-settings" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 120
        Copy-Item -Force $SettingsExe $dstSettings -ErrorAction SilentlyContinue
    }
}

Write-Host "[1/3] Granting AppContainer (UWP / Win11 Notepad / Edge) Read+Execute permissions..."
& icacls $TargetDir /grant "*S-1-15-2-1:(OI)(CI)(RX)" /grant "*S-1-15-2-2:(OI)(CI)(RX)" /Q | Out-Null

Write-Host "[2/3] Recording Kotoha repository path in HKLM\SOFTWARE\Kotoha..."
New-Item -Path "HKLM:\SOFTWARE\Kotoha" -Force | Out-Null
Set-ItemProperty -Path "HKLM:\SOFTWARE\Kotoha" -Name "RepoDir" -Value $RepoDir
Set-ItemProperty -Path "HKLM:\SOFTWARE\Kotoha" -Name "InstallDir" -Value $TargetDir

Write-Host "[3/3] Registering COM & TSF profile via regsvr32..."
$p = Start-Process -FilePath "regsvr32.exe" -ArgumentList "/s", "`"$TargetDll`"" -PassThru -Wait
if ($p.ExitCode -ne 0) {
    throw "regsvr32 failed with exit code $($p.ExitCode)"
}

Enable-KotohaUserTip
$installedSettings = Join-Path $TargetDir "kotoha-settings.exe"
if (Test-Path $installedSettings) {
    New-KotohaStartMenuShortcuts -SettingsExePath $installedSettings
}

Write-Host ""
Write-Host "Kotoha (ことは) TSF IME registered successfully!" -ForegroundColor Green
Write-Host "  DLL: $TargetDll"
Write-Host "  Switch IME with Win+Space (Japanese -> Kotoha (ことは))."
Write-Host "  Start the neural daemon & tray with: .\kotoha.cmd start"
