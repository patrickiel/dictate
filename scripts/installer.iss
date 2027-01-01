; Called by build.ps1; external resources download on first launch.
#ifndef BuildVersion
  #error Build using scripts\build.ps1
#endif
[Setup]
AppId={{A8C5F841-87F9-437C-9472-29D38148C768}
AppName=Dictate
AppVersion={#BuildVersion}
VersionInfoVersion={#BuildVersion}
DefaultDirName={localappdata}\Programs\Dictate
DefaultGroupName=Dictate
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#ProjectRoot}\releases
OutputBaseFilename=Dictate-{#BuildVersion}-Setup
SetupIconFile={#ProjectRoot}\assets\icon-window.ico
UninstallDisplayIcon={app}\dictate.exe
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
DisableProgramGroupPage=yes

[Files]
Source: "{#ProjectRoot}\dist\dictate.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\dist\dictate-engine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\MODEL-NOTICE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\dist\version.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Dictate"; Filename: "{app}\dictate.exe"

[Run]
Filename: "{app}\dictate.exe"; Description: "Launch Dictate and download required resources"; Flags: nowait postinstall skipifsilent

; Dictate usually runs, and Windows does not delete programs that run.
[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/f /im dictate.exe /im dictate-engine.exe"; Flags: runhidden; RunOnceId: "Quit"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Dictate"; Flags: uninsdeletevalue
