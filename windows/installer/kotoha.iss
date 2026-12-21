; Optional Inno Setup 6 script for Kotoha (ことは) Windows x64 Installer.
; Built automatically on GitHub Actions `windows-latest` (which includes ISCC)
; or locally when Inno Setup 6 is installed via `.\kotoha.cmd package`.

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\dist\kotoha-windows-x64"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
AppId={{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1099}
AppName=Kotoha (ことは) 日本語 IME
AppVersion={#MyAppVersion}
AppPublisher=Kotoha Project (SMB-Chan)
AppPublisherURL=https://github.com/SMB-Chan/kotoha
AppSupportURL=https://github.com/SMB-Chan/kotoha/issues
DefaultDirName={autopf}\Kotoha
DefaultGroupName=Kotoha
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir={#OutputDir}
OutputBaseFilename=KotohaSetup-x64-inno
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\kotoha-settings.exe

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Windows ログイン時に Kotoha を自動起動する（推奨）"; GroupDescription: "追加タスク:"
Name: "launch"; Description: "インストール完了後に Kotoha を起動する"; GroupDescription: "追加タスク:"

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Kotoha 設定"; Filename: "{app}\kotoha-settings.exe"
Name: "{group}\Kotoha 単語登録"; Filename: "{app}\kotoha-settings.exe"; Parameters: "--register"
Name: "{group}\Kotoha をアンインストール"; Filename: "{uninstallexe}"

[Registry]
Root: HKLM; Subkey: "SOFTWARE\Kotoha"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Kotoha"; ValueType: string; ValueName: "RepoDir"; ValueData: "{app}"
Root: HKLM; Subkey: "SOFTWARE\Kotoha"; ValueType: string; ValueName: "Version"; ValueData: "{#MyAppVersion}"
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Kotoha"; ValueData: """{app}\kotoha-tray.exe"""; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "icacls.exe"; Parameters: """{app}"" /grant *S-1-15-2-1:(OI)(CI)(RX) /grant *S-1-15-2-2:(OI)(CI)(RX) /Q"; Flags: runhidden waituntilterminated
Filename: "{sys}\regsvr32.exe"; Parameters: "/s ""{app}\kotoha_tsf.dll"""; Flags: runhidden waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""$t='0411:{{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}}{{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1002}}'; $l=Get-WinUserLanguageList; $j=$l|Where-Object{{$_.LanguageTag -like 'ja*'}}|Select-Object -First 1; if($j -and -not($j.InputMethodTips -contains $t)){{$j.InputMethodTips.Add($t); Set-WinUserLanguageList $l -Force}}"""; Flags: runhidden waituntilterminated runasoriginaluser
Filename: "{app}\kotoha-tray.exe"; WorkingDir: "{app}"; Tasks: launch; Flags: nowait postinstall runasoriginaluser skipifsilent

[UninstallRun]
Filename: "taskkill.exe"; Parameters: "/F /IM kotoha-tray.exe"; Flags: runhidden; RunOnceId: "KillTray"
Filename: "taskkill.exe"; Parameters: "/F /IM linuxime-daemon.exe"; Flags: runhidden; RunOnceId: "KillDaemon"
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""$t='0411:{{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}}{{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1002}}'; $l=Get-WinUserLanguageList; $j=$l|Where-Object{{$_.LanguageTag -like 'ja*'}}|Select-Object -First 1; if($j -and ($j.InputMethodTips -contains $t)){{[void]$j.InputMethodTips.Remove($t); Set-WinUserLanguageList $l -Force}}"""; Flags: runhidden waituntilterminated runasoriginaluser; RunOnceId: "RemoveTip"
Filename: "{sys}\regsvr32.exe"; Parameters: "/u /s ""{app}\kotoha_tsf.dll"""; Flags: runhidden waituntilterminated; RunOnceId: "UnregTsf"
