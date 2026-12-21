<#
.SYNOPSIS
    Unified Windows CLI for Kotoha (ことは) Neural Japanese IME.
#>
$ErrorActionPreference = "Stop"

$Command = if ($args.Count -ge 1) { [string]$args[0] } else { "help" }
[string[]]$Rest = if ($args.Count -ge 2) { [string[]]$args[1..($args.Count - 1)] } else { @() }

$RepoDir = $PSScriptRoot
if (Test-Path "$env:USERPROFILE\.cargo\bin") {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

$PipeName = if ($env:KOTOHA_PIPE) { $env:KOTOHA_PIPE } else { "\\.\pipe\kotoha-ime" }
$DaemonExe = Join-Path $RepoDir "target\release\linuxime-daemon.exe"
$EvalExe = Join-Path $RepoDir "target\release\linuxime-eval.exe"
$TsfDll = Join-Path $RepoDir "windows\target\release\kotoha_tsf.dll"
$TrayExe = Join-Path $RepoDir "windows\target\release\kotoha-tray.exe"
$SettingsExe = Join-Path $RepoDir "windows\target\release\kotoha-settings.exe"
$SetupExe = Join-Path $RepoDir "windows\target\release\kotoha-setup.exe"
$SettingsPy = Join-Path $RepoDir "windows\gui\kotoha_settings.py"
$AppDataDir = Join-Path $env:APPDATA "kotoha"
$LocalDataDir = Join-Path $env:LOCALAPPDATA "kotoha"

function Show-Usage {
    @"
Kotoha (ことは) — Neural Japanese IME for Windows (Rust + TSF + Mozc + Zenz v3.2)

Usage:
  .\kotoha.cmd setup                     Download llama.cpp, Zenz v3.2 models, Mozc dict & build
  .\kotoha.cmd build                     Build release binaries (daemon, eval, TSF DLL, tray, settings, setup)
  .\kotoha.cmd package                   Build distributable KotohaSetup-x64-(full|online).exe & ZIP in dist/
  .\kotoha.cmd install                   Register Kotoha TSF IME with Windows (Admin / UAC)
  .\kotoha.cmd uninstall                 Unregister Kotoha TSF IME from Windows (Admin / UAC)
  .\kotoha.cmd start                     Start neural daemon + Windows system tray
  .\kotoha.cmd restart                   Restart neural daemon + tray cleanly
  .\kotoha.cmd stop                      Stop daemon & tray cleanly
  .\kotoha.cmd status                    Show live daemon, dictionary, learning & session status
  .\kotoha.cmd doctor                    Run full Windows environment, TSF & latency diagnostics
  .\kotoha.cmd reload                    Hot-reload %APPDATA%\kotoha\config.toml & user_dict.tsv
  .\kotoha.cmd settings [--page <name>]  Open native Windows 11 Settings, Dictionary & Diagnostics GUI
  .\kotoha.cmd register                  Open standalone Quick Word Registration dialog (単語登録)
  .\kotoha.cmd add <reading> <surface>   Add a word to user dictionary live
  .\kotoha.cmd import-dict <file.tsv>    Import Mozc / Google IME user dictionary TSV
  .\kotoha.cmd convert [--ctx <L>] <R>   One-shot neural conversion via running daemon
  .\kotoha.cmd autostart <on|off>        Enable/disable Kotoha tray+daemon on Windows login
  .\kotoha.cmd bench                     Run 200-item AJIMEE-Bench accuracy & latency suite
  .\kotoha.cmd test                      Run all Rust & Python tests on Windows
"@ | Write-Host
}

function Invoke-DaemonJson {
    param(
        [Parameter(Mandatory)][hashtable]$Payload,
        [int]$TimeoutMs = 3000
    )
    $shortName = $PipeName -replace '^\\\\\.\\pipe\\', ''
    $client = New-Object System.IO.Pipes.NamedPipeClientStream(".", $shortName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect($TimeoutMs)
        $json = ($Payload | ConvertTo-Json -Compress) + "`n"
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($json)
        $client.Write($bytes, 0, $bytes.Length)
        $client.Flush()
        $reader = New-Object System.IO.StreamReader($client, [System.Text.Encoding]::UTF8, $false, 4096, $true)
        $line = $reader.ReadLine()
        $reader.Dispose()
        if ($line) { return ($line | ConvertFrom-Json) }
        return $null
    } catch {
        return $null
    } finally {
        $client.Dispose()
    }
}

function Start-Kotoha {
    param([switch]$NoTray)
    if (-not (Test-Path $DaemonExe)) {
        throw "Daemon binary missing ($DaemonExe). Run .\kotoha.cmd build first."
    }
    $alive = Invoke-DaemonJson -Payload @{ op = "ping" } -TimeoutMs 250
    if (-not ($alive -and $alive.pong)) {
        New-Item -ItemType Directory -Force -Path $LocalDataDir | Out-Null
        $logOut = Join-Path $LocalDataDir "daemon.out.log"
        $logErr = Join-Path $LocalDataDir "daemon.err.log"
        Write-Host "Starting Kotoha neural daemon (Mozc 1.28M + Zenz v3.2 Cascade)..."
        Start-Process -FilePath $DaemonExe `
            -WorkingDirectory $RepoDir `
            -WindowStyle Hidden `
            -RedirectStandardOutput $logOut `
            -RedirectStandardError $logErr | Out-Null

        $ready = $false
        for ($i = 0; $i -lt 60; $i++) {
            Start-Sleep -Milliseconds 250
            $pong = Invoke-DaemonJson -Payload @{ op = "ping" } -TimeoutMs 250
            if ($pong -and $pong.pong) {
                $ready = $true
                break
            }
        }
        if (-not $ready) {
            throw "Timed out waiting for Kotoha daemon on $PipeName. Check $logErr"
        }
        Write-Host "Daemon ready on $PipeName" -ForegroundColor Green
    } else {
        Write-Host "Kotoha daemon is already running on $PipeName"
    }

    if (-not $NoTray -and (Test-Path $TrayExe)) {
        $existingTray = Get-Process -Name "kotoha-tray" -ErrorAction SilentlyContinue
        if (-not $existingTray) {
            Start-Process -FilePath $TrayExe -WorkingDirectory $RepoDir | Out-Null
            Write-Host "Started Kotoha tray supervisor."
        }
    }
}

function Stop-Kotoha {
    $resp = Invoke-DaemonJson -Payload @{ op = "shutdown" } -TimeoutMs 500
    if ($resp -and $resp.bye) {
        Write-Host "Sent clean shutdown to Kotoha daemon."
    }
    Start-Sleep -Milliseconds 300
    Get-Process -Name "kotoha-tray" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-Process -Name "linuxime-daemon" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Write-Host "Kotoha stopped."
}

switch ($Command.ToLowerInvariant()) {
    "setup" {
        $script = Join-Path $RepoDir "scripts\setup.ps1"
        $splat = @{}
        for ($i = 0; $i -lt $Rest.Count; $i++) {
            switch ($Rest[$i].ToLowerInvariant()) {
                { $_ -in "-backend", "--backend" } {
                    if ($i + 1 -lt $Rest.Count) { $splat["Backend"] = $Rest[$i + 1]; $i++ }
                }
                { $_ -in "-skipbuild", "--skip-build" } { $splat["SkipBuild"] = $true }
                { $_ -in "-forcellama", "--force-llama" } { $splat["ForceLlama"] = $true }
            }
        }
        & $script @splat
    }
    "build" {
        Push-Location $RepoDir
        try {
            & cargo build --release --workspace
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            & cargo build --release --manifest-path (Join-Path $RepoDir "windows\Cargo.toml")
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            Write-Host "Build complete:" -ForegroundColor Green
            Write-Host "  Daemon:  $DaemonExe"
            Write-Host "  Eval:    $EvalExe"
            Write-Host "  TSF DLL: $TsfDll"
            Write-Host "  Tray:    $TrayExe"
            Write-Host "  Settings:$SettingsExe"
            Write-Host "  Setup:   $SetupExe"
        } finally { Pop-Location }
    }
    "package" {
        $script = Join-Path $RepoDir "windows\package.ps1"
        $splat = @{}
        for ($i = 0; $i -lt $Rest.Count; $i++) {
            switch ($Rest[$i].ToLowerInvariant()) {
                { $_ -in "-skipbuild", "--skip-build" } { $splat["SkipBuild"] = $true }
                { $_ -in "-includevulkan", "--include-vulkan" } { $splat["IncludeVulkan"] = $true }
                { $_ -in "-version", "--version" } {
                    if ($i + 1 -lt $Rest.Count) { $splat["Version"] = $Rest[$i + 1]; $i++ }
                }
            }
        }
        & $script @splat
    }
    "install" {
        $script = Join-Path $RepoDir "windows\install.ps1"
        $splat = @{}
        foreach ($arg in $Rest) {
            switch ($arg.ToLowerInvariant()) {
                { $_ -in "-inplace", "--in-place" } { $splat["InPlace"] = $true }
                { $_ -in "-noelevate", "--no-elevate" } { $splat["NoElevate"] = $true }
            }
        }
        & $script @splat
    }
    "uninstall" {
        Stop-Kotoha
        $script = Join-Path $RepoDir "windows\uninstall.ps1"
        $splat = @{}
        foreach ($arg in $Rest) {
            switch ($arg.ToLowerInvariant()) {
                { $_ -in "-noelevate", "--no-elevate" } { $splat["NoElevate"] = $true }
            }
        }
        & $script @splat
    }
    "start" {
        $noTray = $Rest -contains "--no-tray"
        Start-Kotoha -NoTray:$noTray
    }
    "restart" {
        Stop-Kotoha
        Start-Sleep -Milliseconds 300
        Start-Kotoha
    }
    "stop" {
        Stop-Kotoha
    }
    "status" {
        $st = Invoke-DaemonJson -Payload @{ op = "status" } -TimeoutMs 1000
        if ($st -and $st.ok) {
            Write-Host "Kotoha Daemon: RUNNING ($PipeName)" -ForegroundColor Green
            Write-Host ("  Entries:          {0:N0}" -f $st.entries)
            Write-Host "  Learned readings: $($st.learned_readings)"
            Write-Host "  Corrections:      $($st.corrections)"
            Write-Host "  Active sessions:  $($st.sessions) (active=$($st.active_session))"
            Write-Host "  CascadeZenz:      $($st.cascade) | Live: $($st.live) | Direct: $($st.direct)"
        } else {
            Write-Host "Kotoha Daemon: STOPPED ($PipeName)" -ForegroundColor Yellow
        }
    }
    "doctor" {
        Write-Host "=== Kotoha Windows Doctor ===" -ForegroundColor Cyan
        $checks = @(
            @{ Name = "Daemon binary"; Path = $DaemonExe },
            @{ Name = "Eval binary"; Path = $EvalExe },
            @{ Name = "TSF IME DLL"; Path = $TsfDll },
            @{ Name = "Tray supervisor"; Path = $TrayExe },
            @{ Name = "Settings GUI"; Path = $SettingsExe },
            @{ Name = "Setup Installer"; Path = $SetupExe },
            @{ Name = "llama-server.exe"; Path = (Join-Path $RepoDir "bin\llama\llama-server.exe") },
            @{ Name = "zenz-v3.2-small GGUF"; Path = (Join-Path $RepoDir "models\zenz-v3.2-small-patched.gguf") },
            @{ Name = "zenz-v3.2-xsmall GGUF"; Path = (Join-Path $RepoDir "models\zenz-v3.2-xsmall-patched.gguf") },
            @{ Name = "Mozc dictionary"; Path = (Join-Path $RepoDir "data\external\mozc\dictionary00.txt") },
            @{ Name = "Mozc connection matrix"; Path = (Join-Path $RepoDir "data\external\mozc\connection_single_column.txt") }
        )
        foreach ($c in $checks) {
            if (Test-Path $c.Path) {
                Write-Host "  [OK]   $($c.Name): $($c.Path)" -ForegroundColor Green
            } else {
                Write-Host "  [MISS] $($c.Name): $($c.Path)" -ForegroundColor Yellow
            }
        }
        $clsidKey = "HKLM:\SOFTWARE\Classes\CLSID\{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}\InprocServer32"
        if (Test-Path $clsidKey) {
            $regDll = (Get-ItemProperty $clsidKey).'(default)'
            Write-Host "  [OK]   TSF COM Registered: $regDll" -ForegroundColor Green
        } else {
            Write-Host "  [INFO] TSF COM not registered yet (run .\kotoha.cmd install as Admin)" -ForegroundColor Yellow
        }
        $st = Invoke-DaemonJson -Payload @{ op = "status" } -TimeoutMs 800
        if ($st -and $st.ok) {
            Write-Host "  [OK]   Daemon live ($($st.entries) entries, cascade=$($st.cascade))" -ForegroundColor Green
            $conv = Invoke-DaemonJson -Payload @{ op = "convert_preview"; context = "かわを"; reading = "はしをわたる" } -TimeoutMs 4000
            if ($conv -and $conv.ok -and $conv.candidates.Count -gt 0) {
                Write-Host ("  [OK]   Live test 'かわを + はしをわたる' => {0} ({1:N1} ms)" -f $conv.candidates[0], $conv.ms) -ForegroundColor Green
            }
        } else {
            Write-Host "  [INFO] Daemon currently stopped (run .\kotoha.cmd start)" -ForegroundColor Yellow
        }
    }
    "reload" {
        $resp = Invoke-DaemonJson -Payload @{ op = "reload" } -TimeoutMs 2000
        if ($resp -and $resp.ok) {
            Write-Host "Reloaded: config=$($resp.reloaded_config), merged_user_words=$($resp.merged_user_words), live=$($resp.live)" -ForegroundColor Green
        } else {
            Write-Host "Daemon not running." -ForegroundColor Yellow
        }
    }
    "settings" {
        $installedSettings = Join-Path $env:ProgramFiles "Kotoha\kotoha-settings.exe"
        $nativeExe = if (Test-Path $SettingsExe) { $SettingsExe } elseif (Test-Path $installedSettings) { $installedSettings } else { $null }
        if ($nativeExe) {
            if ($Rest.Count -gt 0) {
                Start-Process -FilePath $nativeExe -ArgumentList $Rest | Out-Null
            } else {
                Start-Process -FilePath $nativeExe | Out-Null
            }
        } else {
            $pyw = Get-Command pythonw -ErrorAction SilentlyContinue
            if ($pyw) {
                Start-Process -FilePath $pyw.Source -ArgumentList "`"$SettingsPy`"" | Out-Null
            } else {
                & python $SettingsPy
            }
        }
    }
    "register" {
        $installedSettings = Join-Path $env:ProgramFiles "Kotoha\kotoha-settings.exe"
        $nativeExe = if (Test-Path $SettingsExe) { $SettingsExe } elseif (Test-Path $installedSettings) { $installedSettings } else { $null }
        if ($nativeExe) {
            $regArgs = @("--register") + $Rest
            Start-Process -FilePath $nativeExe -ArgumentList $regArgs | Out-Null
        } else {
            throw "kotoha-settings.exe not found. Run .\kotoha.cmd build first."
        }
    }
    "add" {
        if ($Rest.Count -lt 2) {
            Write-Error "Usage: .\kotoha.cmd add <reading> <surface>"
            exit 1
        }
        $reading = $Rest[0]
        $surface = $Rest[1]
        $resp = Invoke-DaemonJson -Payload @{ op = "add_word"; reading = $reading; surface = $surface } -TimeoutMs 2000
        if ($resp -and $resp.ok) {
            Write-Host "Added live: $reading -> $surface" -ForegroundColor Green
        } else {
            New-Item -ItemType Directory -Force -Path $AppDataDir | Out-Null
            $ud = Join-Path $AppDataDir "user_dict.tsv"
            Add-Content -Encoding UTF8 -Path $ud -Value "$reading`t$surface`tnoun`t1500"
            Write-Host "Added offline to ${ud}: $reading -> $surface"
        }
    }
    "import-dict" {
        if ($Rest.Count -lt 1 -or -not (Test-Path $Rest[0])) {
            Write-Error "Usage: .\kotoha.cmd import-dict <mozc_or_google_ime.tsv>"
            exit 1
        }
        $src = $Rest[0]
        New-Item -ItemType Directory -Force -Path $AppDataDir | Out-Null
        $dst = Join-Path $AppDataDir "user_dict.tsv"
        $seen = @{}
        $rows = New-Object System.Collections.Generic.List[string]
        if (Test-Path $dst) {
            foreach ($raw in (Get-Content -Encoding UTF8 $dst)) {
                $line = $raw.Trim()
                if (-not $line -or $line.StartsWith("#")) { continue }
                $p = $line -split "`t"
                if ($p.Length -ge 2) {
                    $k = "$($p[0].Trim())`t$($p[1].Trim())"
                    if (-not $seen.ContainsKey($k)) { $seen[$k] = $true; $rows.Add($k) }
                }
            }
        }
        $added = 0
        foreach ($raw in (Get-Content -Encoding UTF8 $src)) {
            $line = $raw.Trim()
            if (-not $line -or $line.StartsWith("#") -or $line.StartsWith("!")) { continue }
            $p = $line -split "`t"
            if ($p.Length -ge 2 -and $p[0].Trim() -and $p[1].Trim()) {
                $k = "$($p[0].Trim())`t$($p[1].Trim())"
                if (-not $seen.ContainsKey($k)) { $seen[$k] = $true; $rows.Add($k); $added++ }
            }
        }
        $outLines = @("# reading`tsurface`tpos`tcost") + ($rows | ForEach-Object { "$_`tnoun`t1500" })
        Set-Content -Encoding UTF8 -Path $dst -Value $outLines
        Write-Host "Imported $added entries into $dst (total=$($rows.Count))." -ForegroundColor Green
        $r = Invoke-DaemonJson -Payload @{ op = "reload" } -TimeoutMs 2000
        if ($r -and $r.ok) { Write-Host "Hot-reloaded running daemon." }
    }
    "convert" {
        $ctx = ""
        $idx = 0
        if ($Rest.Count -ge 2 -and ($Rest[0] -eq "--ctx" -or $Rest[0] -eq "-ctx")) {
            if ($Rest.Count -ge 3) {
                $ctx = $Rest[1]
                $idx = 2
            } else {
                $ctx = ""
                $idx = 1
            }
        }
        if ($idx -ge $Rest.Count) {
            Write-Error "Usage: .\kotoha.cmd convert [--ctx <left_context>] <hiragana_reading>"
            exit 1
        }
        $reading = $Rest[$idx]
        $resp = Invoke-DaemonJson -Payload @{ op = "convert_preview"; context = $ctx; reading = $reading } -TimeoutMs 5000
        if (-not ($resp -and $resp.ok)) {
            Write-Error "Could not reach Kotoha daemon on $PipeName. Start it with .\kotoha.cmd start"
            exit 1
        }
        if ($resp.candidates.Count -gt 0) {
            Write-Host ("{0}  ({1:N1} ms)" -f $resp.candidates[0], $resp.ms)
            if ($resp.candidates.Count -gt 1) {
                $alts = ($resp.candidates | Select-Object -Skip 1 -First 5) -join " / "
                Write-Host "  alts: $alts"
            }
        } else {
            Write-Host "(no candidates)"
        }
    }
    "autostart" {
        $runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
        $mode = if ($Rest.Count -ge 1) { $Rest[0].ToLowerInvariant() } else { "" }
        if ($mode -eq "on") {
            if (-not (Test-Path $TrayExe)) { throw "Build first: .\kotoha.cmd build" }
            Set-ItemProperty -Path $runKey -Name "Kotoha" -Value "`"$TrayExe`""
            Write-Host "Enabled Kotoha login autostart ($TrayExe)." -ForegroundColor Green
        } elseif ($mode -eq "off") {
            Remove-ItemProperty -Path $runKey -Name "Kotoha" -ErrorAction SilentlyContinue
            Write-Host "Disabled Kotoha login autostart."
        } else {
            Write-Error "Usage: .\kotoha.cmd autostart <on|off>"
            exit 1
        }
    }
    "bench" {
        Push-Location $RepoDir
        try {
            & $EvalExe --ajimee data/external/ajimee_v1.json data/external/mozc models/zenz-v3.2-small-patched.gguf
        } finally { Pop-Location }
    }
    "test" {
        Push-Location $RepoDir
        try {
            & cargo test --workspace
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            & cargo test --manifest-path (Join-Path $RepoDir "windows\Cargo.toml") --workspace
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            & python -m py_compile $SettingsPy scripts/patch_zenz_gguf.py
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            Write-Host "All Windows tests passed!" -ForegroundColor Green
        } finally { Pop-Location }
    }
    default {
        Show-Usage
    }
}
