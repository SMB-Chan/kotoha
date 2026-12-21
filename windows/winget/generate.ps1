<#
.SYNOPSIS
    Generates ready-to-submit Winget (`microsoft/winget-pkgs`) manifests for `SMB-Chan.Kotoha`.
.EXAMPLE
    .\windows\winget\generate.ps1 -Version 0.1.0 -InstallerPath .\dist\KotohaSetup-x64-full.exe
#>
[CmdletBinding()]
param(
    [string]$Version = "0.1.0",
    [string]$InstallerPath = "",
    [string]$Sha256 = "",
    [string]$Repo = "SMB-Chan/kotoha"
)

$ErrorActionPreference = "Stop"

if (-not $Sha256) {
    if ($InstallerPath -and (Test-Path $InstallerPath)) {
        $Sha256 = (Get-FileHash -Algorithm SHA256 -Path $InstallerPath).Hash.ToUpperInvariant()
    } else {
        $Sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
    }
}

$OutDir = Join-Path $PSScriptRoot "manifests\s\SMB-Chan\Kotoha\$Version"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$InstallerUrl = "https://github.com/$Repo/releases/download/v$Version/KotohaSetup-x64-full.exe"

@"
PackageIdentifier: SMB-Chan.Kotoha
PackageVersion: $Version
DefaultLocale: ja-JP
ManifestType: version
ManifestVersion: 1.6.0
"@ | Set-Content -Encoding UTF8 (Join-Path $OutDir "SMB-Chan.Kotoha.yaml")

@"
PackageIdentifier: SMB-Chan.Kotoha
PackageVersion: $Version
InstallerType: exe
Scope: machine
InstallModes:
- interactive
- silent
InstallerSwitches:
  Silent: --silent
  SilentWithProgress: --silent
UpgradeBehavior: install
Installers:
- Architecture: x64
  InstallerUrl: $InstallerUrl
  InstallerSha256: $Sha256
ManifestType: installer
ManifestVersion: 1.6.0
"@ | Set-Content -Encoding UTF8 (Join-Path $OutDir "SMB-Chan.Kotoha.installer.yaml")

@"
PackageIdentifier: SMB-Chan.Kotoha
PackageVersion: $Version
PackageLocale: ja-JP
Publisher: Kotoha Project (SMB-Chan)
PublisherUrl: https://github.com/$Repo
PackageName: Kotoha (ことは) 日本語 IME
PackageUrl: https://github.com/$Repo
License: MIT OR Apache-2.0
ShortDescription: Mozc 128万語辞書と Zenz v3.2 ニューラル変換を統合した Windows ネイティブ日本語 IME
Tags:
- ime
- japanese
- neural
- tsf
- zenz
- mozc
ManifestType: defaultLocale
ManifestVersion: 1.6.0
"@ | Set-Content -Encoding UTF8 (Join-Path $OutDir "SMB-Chan.Kotoha.locale.ja-JP.yaml")

@"
PackageIdentifier: SMB-Chan.Kotoha
PackageVersion: $Version
PackageLocale: en-US
Publisher: Kotoha Project (SMB-Chan)
PublisherUrl: https://github.com/$Repo
PackageName: Kotoha Japanese IME
PackageUrl: https://github.com/$Repo
License: MIT OR Apache-2.0
ShortDescription: Native Windows TSF neural Japanese IME combining Mozc 1.28M dictionary and local Zenz v3.2 inference.
Tags:
- ime
- japanese
- neural
- tsf
ManifestType: locale
ManifestVersion: 1.6.0
"@ | Set-Content -Encoding UTF8 (Join-Path $OutDir "SMB-Chan.Kotoha.locale.en-US.yaml")

Write-Host "Generated Winget manifests in: $OutDir" -ForegroundColor Green
Write-Host "  InstallerUrl: $InstallerUrl"
Write-Host "  SHA256:       $Sha256"
